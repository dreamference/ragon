//! The time and count limits of the public listeners (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §8,
//! PW-46) over plain loopback TCP, with short limits. The same limits behind the PROXY header and
//! TLS, with their real values, are in `public.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::routing::{get, post};
use ragon_web_server::public_limits::Config;
use ragon_web_server::public_serve::{ServeLimits, serve};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SHORT: Duration = Duration::from_millis(400);
const LONG: Duration = Duration::from_secs(60);
/// What a test waits for something that must happen.
const PATIENCE: Duration = Duration::from_secs(20);

fn long() -> ServeLimits {
    ServeLimits { header: LONG, body: LONG, stall: LONG, grace: SHORT, counts: Config::default() }
}

struct Page {
    port: u16,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Page {
    async fn start(app: Router, limits: ServeLimits) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(serve(listener, app, limits, async move {
            let _ = stopped.await;
        }));
        Self { port, stop, task }
    }

    async fn send(&self, text: &str) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
        stream
    }

    /// Stops the page; how long that took.
    async fn stop(self) -> Duration {
        let started = Instant::now();
        self.stop.send(()).unwrap();
        tokio::time::timeout(PATIENCE, self.task).await.expect("the stop hung").unwrap().unwrap();
        started.elapsed()
    }
}

/// Everything until the page closes the connection.
async fn rest(stream: &mut TcpStream) -> String {
    let mut got = Vec::new();
    let _ = tokio::time::timeout(PATIENCE, stream.read_to_end(&mut got)).await.expect("the page held the connection open");
    String::from_utf8_lossy(&got).into_owned()
}

/// The next bytes the page sends.
async fn some(stream: &mut TcpStream) -> String {
    let mut buf = [0u8; 1024];
    let n = tokio::time::timeout(PATIENCE, stream.read(&mut buf)).await.expect("no answer").unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// Whether the connection is still open and quiet after `wait`.
async fn quiet_for(stream: &mut TcpStream, wait: Duration) -> bool {
    tokio::time::timeout(wait, stream.read(&mut [0u8; 64])).await.is_err()
}

fn app() -> Router {
    Router::new()
        .route("/", get(|| async { "hello" }))
        .route("/up", post(|body: Bytes| async move { format!("got {}", body.len()) }))
        .route(
            "/think",
            post(|body: Bytes| async move {
                tokio::time::sleep(SHORT * 4).await;
                format!("thought {}", body.len())
            }),
        )
        .route(
            "/ws",
            get(|ws: WebSocketUpgrade| async { ws.on_upgrade(|mut socket| async move { while let Some(Ok(_)) = socket.recv().await {} }) }),
        )
}

const GET: &str = "GET / HTTP/1.1\r\nHost: a\r\n\r\n";
const UPGRADE: &str = "GET /ws HTTP/1.1\r\nHost: a\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
    Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";

#[tokio::test]
async fn a_head_that_never_ends_and_a_silent_connection_are_closed() {
    let page = Page::start(app(), ServeLimits { header: SHORT, ..long() }).await;
    let mut half = page.send("GET / HTTP/1.1\r\nHost: a\r\nX-Slow: a").await;
    let mut silent = page.send("").await;
    let mut waiting = page.send(GET).await;
    assert!(some(&mut waiting).await.contains("hello"));
    assert!(!rest(&mut half).await.contains("hello"));
    assert_eq!(rest(&mut silent).await, "");
    assert_eq!(rest(&mut waiting).await, "", "a connection that sends no further request is closed too");
    page.stop().await;
}

#[tokio::test]
async fn a_body_that_never_ends_is_answered_408() {
    let page = Page::start(app(), ServeLimits { body: SHORT, ..long() }).await;
    let mut stalled = page.send("POST /up HTTP/1.1\r\nHost: a\r\nContent-Length: 100\r\n\r\nab").await;
    let mut dripping = page.send("POST /up HTTP/1.1\r\nHost: a\r\nContent-Length: 1000\r\n\r\n").await;
    let drip = async {
        for _ in 0..200 {
            tokio::time::sleep(SHORT / 8).await;
            if dripping.write_all(b"x").await.is_err() {
                return;
            }
        }
        panic!("a body that comes a byte at a time was taken for as long as it lasted");
    };
    let (answer, ()) = tokio::join!(rest(&mut stalled), drip);
    assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
    page.stop().await;
}

#[tokio::test]
async fn a_handler_that_thinks_longer_than_the_body_limit_is_not_cut() {
    let page = Page::start(app(), ServeLimits { header: SHORT, body: SHORT, stall: SHORT, ..long() }).await;
    let mut stream = page.send("POST /think HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nConnection: close\r\n\r\nab").await;
    assert!(rest(&mut stream).await.ends_with("thought 2"));
    page.stop().await;
}

#[tokio::test]
async fn an_answer_with_long_pauses_arrives_whole() {
    let ticks = || async {
        Body::from_stream(futures::stream::unfold(0u8, |n| async move {
            if n == 3 {
                return None;
            }
            tokio::time::sleep(SHORT * 2).await;
            Some((Ok::<_, std::io::Error>(Bytes::from_static(b"tick")), n + 1))
        }))
    };
    let page = Page::start(Router::new().route("/", get(ticks)), ServeLimits { header: SHORT, body: SHORT, stall: SHORT, ..long() }).await;
    let mut stream = page.send("GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n").await;
    assert_eq!(rest(&mut stream).await.matches("tick").count(), 3);
    page.stop().await;
}

/// Says when the answer it feeds was given up.
struct GivenUp(Arc<AtomicBool>);

impl Drop for GivenUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[tokio::test]
async fn an_answer_nobody_takes_is_given_up() {
    let gone = Arc::new(AtomicBool::new(false));
    let flag = gone.clone();
    let endless = move || {
        let held = GivenUp(flag.clone());
        async move {
            Body::from_stream(futures::stream::unfold(held, |held| async move {
                Some((Ok::<_, std::io::Error>(Bytes::from(vec![0u8; 1 << 16])), held))
            }))
        }
    };
    let page = Page::start(Router::new().route("/", get(endless)), ServeLimits { stall: SHORT, ..long() }).await;
    let _never_read = page.send(GET).await;
    let started = Instant::now();
    while !gone.load(Ordering::Acquire) {
        assert!(started.elapsed() < PATIENCE, "the answer was held for a visitor who takes nothing");
        tokio::time::sleep(SHORT / 8).await;
    }
    page.stop().await;
}

#[tokio::test]
async fn one_address_has_its_number_of_connections_and_gets_a_place_back() {
    let counts = Config { conns_per_addr: 2, ..Config::default() };
    let page = Page::start(app(), ServeLimits { counts, ..long() }).await;
    let mut first = page.send(GET).await;
    assert!(some(&mut first).await.contains("hello"));
    let mut second = page.send(GET).await;
    assert!(some(&mut second).await.contains("hello"));
    let mut third = TcpStream::connect(("127.0.0.1", page.port)).await.unwrap();
    let _ = third.write_all(GET.as_bytes()).await;
    assert_eq!(rest(&mut third).await, "", "one too many is closed unanswered");
    first.write_all(GET.as_bytes()).await.unwrap();
    assert!(some(&mut first).await.contains("hello"), "the open ones are kept");
    drop(second);
    let started = Instant::now();
    loop {
        let mut again = TcpStream::connect(("127.0.0.1", page.port)).await.unwrap();
        let _ = again.write_all(b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n").await;
        if rest(&mut again).await.contains("hello") {
            break;
        }
        assert!(started.elapsed() < PATIENCE, "a closed connection gave no place back");
        tokio::time::sleep(SHORT / 8).await;
    }
    page.stop().await;
}

#[tokio::test]
async fn a_quiet_websocket_stays_open_and_counts() {
    let counts = Config { conns_per_addr: 1, ..Config::default() };
    let page = Page::start(app(), ServeLimits { header: SHORT, body: SHORT, stall: SHORT, counts, ..long() }).await;
    let mut socket = page.send(UPGRADE).await;
    assert!(some(&mut socket).await.starts_with("HTTP/1.1 101"));
    assert!(quiet_for(&mut socket, SHORT * 4).await, "a quiet WebSocket was closed");
    let mut second = TcpStream::connect(("127.0.0.1", page.port)).await.unwrap();
    let _ = second.write_all(GET.as_bytes()).await;
    assert_eq!(rest(&mut second).await, "", "an open WebSocket is a connection of its address");
    page.stop().await;
    assert_eq!(rest(&mut socket).await, "", "the stop left the WebSocket open");
}

#[tokio::test]
async fn a_stop_lets_a_running_request_finish_and_waits_for_nobody_else() {
    let page = Page::start(app(), ServeLimits { grace: Duration::from_secs(10), ..long() }).await;
    let mut thinking = page.send("POST /think HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\nab").await;
    tokio::time::sleep(SHORT).await;
    let (took, answer) = tokio::join!(page.stop(), rest(&mut thinking));
    assert!(answer.ends_with("thought 2"), "{answer}");
    assert!(took < Duration::from_secs(9), "{took:?}");

    let page = Page::start(app(), long()).await;
    let mut half = page.send("POST /up HTTP/1.1\r\nHost: a\r\nContent-Length: 100\r\n\r\nab").await;
    tokio::time::sleep(SHORT).await;
    let took = page.stop().await;
    assert!(took < Duration::from_secs(9), "a half-sent request held the stop for {took:?}");
    assert_eq!(rest(&mut half).await, "");
}
