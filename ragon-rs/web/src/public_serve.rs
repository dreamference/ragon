//! Serves the public listeners within the time and count limits of the spec
//! (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §8, PW-46): a visitor who is slow, silent or many holds
//! nothing for long.
//!
//! A request head has `header` to arrive, which also bounds a connection waiting for its next
//! request; a request body has `body`, in total from a stranger and between two pieces from a
//! signed-in visitor, whose upload may take as long as it keeps arriving; an answer the visitor does not take has `stall` between two
//! steps of progress. A handler that thinks for long is not cut, nor is an open WebSocket or a
//! streaming answer that is quiet. Connections are counted per address and, while nobody has signed
//! in on them, in total (`public_limits::Limiter`); one too many is closed unanswered. A stop gives
//! the running requests `grace` and then closes what is left, WebSockets included.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{ConnectInfo, Request};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::serve::Listener;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::watch;
use tokio::time::{Instant, Sleep};
use tower::ServiceExt;

use crate::public::ClientAddr;
use crate::public_limits::{Config, Limiter};

#[derive(Clone, Debug)]
pub struct ServeLimits {
    /// From the moment a connection waits for a request to the end of that request's head.
    pub header: Duration,
    /// For a request's body, then the answer is 408 and the connection closes: for the whole of it
    /// from a stranger, without a further piece of it from a signed-in visitor.
    pub body: Duration,
    /// How long an answer may wait for a visitor who takes none of it.
    pub stall: Duration,
    /// How long running requests may finish after a stop.
    pub grace: Duration,
    /// The connection counts (`conns_per_addr`, `unauth_conns_total`).
    pub counts: Config,
}

impl Default for ServeLimits {
    fn default() -> Self {
        Config::default().into()
    }
}

impl From<Config> for ServeLimits {
    fn from(counts: Config) -> Self {
        Self {
            header: Duration::from_secs(counts.header_secs),
            body: Duration::from_secs(counts.body_secs),
            stall: Duration::from_secs(60),
            grace: Duration::from_secs(2),
            counts,
        }
    }
}

/// One connection's place in the counts, given back when the last holder drops it.
struct Place {
    table: Arc<Mutex<Limiter>>,
    addr: IpAddr,
    signed_in: AtomicBool,
}

impl Place {
    fn take(table: &Arc<Mutex<Limiter>>, addr: IpAddr) -> Option<Arc<Self>> {
        let open = table.lock().unwrap_or_else(PoisonError::into_inner).conn_open(addr);
        open.then(|| Arc::new(Self { table: table.clone(), addr, signed_in: AtomicBool::new(false) }))
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        table.conn_close(self.addr, *self.signed_in.get_mut());
    }
}

/// On every request of a counted connection: the sign-in check calls `mark` once it has let a
/// request in, and the connection stops counting as one of a stranger.
#[derive(Clone)]
pub(crate) struct Connection(Arc<Place>);

impl Connection {
    pub(crate) fn mark(&self) {
        if !self.0.signed_in.swap(true, Ordering::AcqRel) {
            self.0.table.lock().unwrap_or_else(PoisonError::into_inner).conn_authenticated();
        }
    }

    fn signed_in(&self) -> bool {
        self.0.signed_in.load(Ordering::Acquire)
    }
}

/// The connection's stream. It fails when a write makes no progress for `stall`, and when `cut`
/// resolves; it keeps the connection's place for as long as it exists, so an upgraded one counts.
struct Bounded<S> {
    inner: S,
    stall: Duration,
    deadline: Option<Pin<Box<Sleep>>>,
    cut: Pin<Box<dyn Future<Output = ()> + Send>>,
    is_cut: bool,
    _place: Arc<Place>,
}

impl<S> Bounded<S> {
    fn cut(&mut self, cx: &mut Context<'_>) -> bool {
        self.is_cut = self.is_cut || self.cut.as_mut().poll(cx).is_ready();
        self.is_cut
    }

    /// `step` is one write or flush: progress clears the deadline, none for `stall` is an error.
    fn within<T>(&mut self, cx: &mut Context<'_>, step: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        if step.is_ready() {
            self.deadline = None;
            return step;
        }
        let stall = self.stall;
        let deadline = self.deadline.get_or_insert_with(|| Box::pin(tokio::time::sleep(stall)));
        match deadline.as_mut().poll(cx) {
            Poll::Ready(()) => Poll::Ready(Err(io::ErrorKind::TimedOut.into())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Bounded<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.cut(cx) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Bounded<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if this.cut(cx) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        let step = Pin::new(&mut this.inner).poll_write(cx, data);
        this.within(cx, step)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.cut(cx) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        let step = Pin::new(&mut this.inner).poll_flush(cx);
        this.within(cx, step)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.cut(cx) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        let step = Pin::new(&mut this.inner).poll_shutdown(cx);
        this.within(cx, step)
    }
}

/// How far a request's body has come.
#[derive(Default)]
struct Arrival {
    /// Read to its end, failed, or dropped.
    over: bool,
    /// Since when its reader waits for the visitor's next piece; none while the node works on one.
    waiting: Option<Instant>,
}

/// A request body that notes its arrival.
struct Watched {
    inner: Body,
    arrival: Arc<Mutex<Arrival>>,
}

impl HttpBody for Watched {
    type Data = <Body as HttpBody>::Data;
    type Error = <Body as HttpBody>::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let step = Pin::new(&mut self.inner).poll_frame(cx);
        let mut arrival = self.arrival.lock().unwrap_or_else(PoisonError::into_inner);
        if step.is_pending() {
            arrival.waiting.get_or_insert_with(Instant::now);
        } else {
            arrival.waiting = None;
        }
        if matches!(step, Poll::Ready(None | Some(Err(_)))) || self.inner.is_end_stream() {
            arrival.over = true;
        }
        drop(arrival);
        step
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.arrival.lock().unwrap_or_else(PoisonError::into_inner).over = true;
    }
}

/// Answers `request` with `app`; 408 when its body takes longer than `limit` (`ServeLimits::body`).
async fn answer(app: Router, request: Request, limit: Duration, connection: Connection) -> Response {
    if request.body().is_end_stream() {
        return served(app.oneshot(request).await);
    }
    let arrival = Arc::new(Mutex::new(Arrival::default()));
    let request = request.map(|inner| Body::new(Watched { inner, arrival: arrival.clone() }));
    let work = app.oneshot(request);
    tokio::pin!(work);
    let mut deadline = Instant::now() + limit;
    loop {
        tokio::select! {
            answer = &mut work => return served(answer),
            () = tokio::time::sleep_until(deadline) => {}
        }
        let (over, waiting) = {
            let arrival = arrival.lock().unwrap_or_else(PoisonError::into_inner);
            (arrival.over, arrival.waiting)
        };
        if over {
            return served(work.await);
        }
        if !connection.signed_in() {
            return too_slow(Body::empty());
        }
        let now = Instant::now();
        deadline = waiting.unwrap_or(now) + limit;
        if deadline <= now {
            return too_slow(Body::from(format!("The upload broke off: nothing arrived for {} seconds.\n", limit.as_secs())));
        }
    }
}

fn too_slow(why: Body) -> Response {
    let mut response = Response::new(why);
    *response.status_mut() = StatusCode::REQUEST_TIMEOUT;
    let headers = response.headers_mut();
    headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    response
}

fn served(answer: Result<Response, Infallible>) -> Response {
    match answer {
        Ok(response) => response,
        Err(never) => match never {},
    }
}

/// Serves `app` on `listener` within `limits` until `shutdown` resolves. HTTP/1.1 only.
pub async fn serve<L>(
    mut listener: L,
    app: Router,
    limits: ServeLimits,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()>
where
    L: Listener<Addr = SocketAddr>,
{
    let table = Limiter::new(limits.counts).map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why))?;
    let table = Arc::new(Mutex::new(table));
    let (stop, stopped) = watch::channel(false);
    // Ends every stream still open: sent after the grace, or dropped with this future.
    let (cut, cut_off) = watch::channel(false);
    let mut connections = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        let (stream, client) = tokio::select! {
            () = &mut shutdown => break,
            Some(_) = connections.join_next(), if !connections.is_empty() => continue,
            accepted = listener.accept() => accepted,
        };
        let Some(place) = Place::take(&table, client.ip()) else { continue };
        let connection = Connection(place.clone());
        let mut cut_off = cut_off.clone();
        let stream = Bounded {
            inner: stream,
            stall: limits.stall,
            deadline: None,
            cut: Box::pin(async move {
                let _ = cut_off.wait_for(|cut| *cut).await;
            }),
            is_cut: false,
            _place: place,
        };
        let (app, body) = (app.clone(), limits.body);
        let service = hyper::service::service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
            let mut request = request.map(Body::new);
            request.extensions_mut().insert(ConnectInfo(ClientAddr(client)));
            request.extensions_mut().insert(connection.clone());
            let (app, connection) = (app.clone(), connection.clone());
            async move { Ok::<_, Infallible>(answer(app, request, body, connection).await) }
        });
        let mut http = hyper::server::conn::http1::Builder::new();
        http.timer(TokioTimer::new()).header_read_timeout(limits.header);
        let mut stopped = stopped.clone();
        connections.spawn(async move {
            let connection = http.serve_connection(TokioIo::new(stream), service).with_upgrades();
            tokio::pin!(connection);
            tokio::select! {
                _ = connection.as_mut() => return,
                _ = stopped.wait_for(|stop| *stop) => {}
            }
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        });
    }
    drop(listener);
    let _ = stop.send(true);
    let _ = tokio::time::timeout(limits.grace, async { while connections.join_next().await.is_some() {} }).await;
    let _ = cut.send(true);
    connections.shutdown().await;
    Ok(())
}

/// A connection of a stranger and the counts it is in, for the test of the sign-in check.
#[cfg(test)]
pub(crate) fn stranger() -> (Connection, Arc<Mutex<Limiter>>) {
    let table = Arc::new(Mutex::new(Limiter::new(Config::default()).unwrap()));
    let place = Place::take(&table, IpAddr::from([203, 0, 113, 9])).unwrap();
    (Connection(place), table)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(per_addr: u32, strangers: u32) -> Arc<Mutex<Limiter>> {
        let cfg = Config { conns_per_addr: per_addr, unauth_conns_total: strangers, ..Config::default() };
        Arc::new(Mutex::new(Limiter::new(cfg).unwrap()))
    }

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([203, 0, 113, last])
    }

    #[test]
    fn a_signed_in_connection_leaves_room_for_strangers_and_keeps_its_place_at_its_address() {
        let table = table(1, 2);
        let first = Place::take(&table, ip(1)).unwrap();
        let _second = Place::take(&table, ip(2)).unwrap();
        assert!(Place::take(&table, ip(3)).is_none(), "the cap on strangers");
        let connection = Connection(first.clone());
        connection.mark();
        connection.mark();
        assert_eq!(table.lock().unwrap().unauthenticated_open(), 1, "marked twice, counted once");
        assert!(Place::take(&table, ip(1)).is_none(), "its address is still full");
        let third = Place::take(&table, ip(3)).unwrap();
        drop((first, connection));
        assert_eq!(table.lock().unwrap().unauthenticated_open(), 2, "a signed-in close frees no stranger's place");
        assert!(Place::take(&table, ip(1)).is_none(), "the cap on strangers again");
        drop(third);
        assert!(Place::take(&table, ip(1)).is_some());
    }
}
