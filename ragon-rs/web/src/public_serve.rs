//! `ragon web` wiring of the public listener (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-8, PW-10,
//! PW-30, PW-31, PW-43 to PW-47): builds the sign-in service from `web-public.toml`, puts the
//! pages and the session layer behind the public checks, counts connections, and runs the timer
//! that sweeps sessions, retries revocations and reads the admin's control files.
//!
//! Nothing here changes `ragon web` when `web-public.toml` is absent or `enabled = false`
//! ([`start`] returns `Ok(None)` before it touches anything).
//!
//! Fail closed: a configuration, journal, log directory, deny list or certificate that cannot be
//! loaded keeps the public listener closed (the LAN listeners are not affected) and says why on
//! stderr. What this build does not have yet and the listener therefore cannot open without: the
//! live account store over the primary's password grant ([`live_accounts`]) and the certificate
//! the issuance row (PW3) writes; the signed-in application behind the session (the
//! `protected` router) is a later row too.

use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::serve::IncomingStream;
use axum::serve::Listener;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::PrivateKeyDer;
use rustls::pki_types::pem::PemObject;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::ReadBuf;
use tokio::net::TcpStream;
use tokio_rustls::server::TlsStream;

use crate::public;
use crate::public::PublicListener;
use crate::public_config::Loaded;
use crate::public_config::Settings;
use crate::public_control::Control;
use crate::public_control::Deny;
use crate::public_control::DenyAccounts;
use crate::public_journal::FileJournal;
use crate::public_journal::Journal;
use crate::public_limits::Size;
use crate::public_log::AccessLog;
use crate::public_log::FileLog;
use crate::public_signin::Accounts;
use crate::public_signin::Conn;
use crate::public_signin::ConnGuard;
use crate::public_signin::Service;
use crate::public_signin::SystemTiming;
use crate::public_signin::Timing;
use crate::public_signin::system_clock;

/// How often the control files are read (a `deny` or `unlock` acts within about this long).
pub const CONTROL_TICK: Duration = Duration::from_secs(2);
/// Every this many seconds: sweep the sessions and retry the revocations (PW-30).
pub const SWEEP_SECS: u64 = 30;
/// The certificate and key the issuance row writes (PW-23), under the node's config directory.
pub const CERT_DIR: &str = "web-public";
pub const CERT_FILE: &str = "fullchain.pem";
pub const KEY_FILE: &str = "key.pem";

/// The state directory of the public listener's files (log, journal, control).
pub fn state_dir_for(state_root: &Path) -> PathBuf {
    crate::public_log::dir_for(state_root)
}

/// The live account store: the primary's password grant, refresh revoke and standing (PW6 later
/// row 1). It needs a live primary, so this build has none: the caller keeps the listener closed.
pub fn live_accounts() -> Option<Arc<dyn Accounts>> {
    None
}

/// What `start` builds.
pub struct Runtime {
    pub service: Arc<Service>,
    /// The public router: pages and session layer behind the Host/Origin checks and the headers.
    pub router: Router,
    pub settings: Settings,
    control: Control,
    log: Arc<FileLog>,
}

/// Builds the service and the router from validated settings and an account store. `web_public_dir`
/// is the state directory of the listener (log, journal, control). Starts nothing.
pub fn build(
    settings: &Settings,
    web_public_dir: &Path,
    accounts: Arc<dyn Accounts>,
    protected: Router,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    timing: Arc<dyn Timing>,
) -> Result<Runtime, String> {
    let log = Arc::new(FileLog::open(web_public_dir, settings.log.retention_days, settings.log.max_file_bytes).map_err(|e| format!("the access log: {e}"))?);
    let journal: Arc<dyn Journal> = Arc::new(FileJournal::open(web_public_dir).map_err(|e| format!("the revocation journal: {e}"))?);
    let deny = Deny::open(web_public_dir).map_err(|e| format!("the deny list: {e}"))?;
    let control = Control::new(web_public_dir, deny.clone()).map_err(|e| format!("the control directory: {e}"))?;
    let accounts: Arc<dyn Accounts> = Arc::new(DenyAccounts { inner: accounts, deny });
    let service = Service::with_parts(
        accounts,
        settings.limits.clone(),
        settings.sessions.clone(),
        settings.signin.clone(),
        clock,
        timing,
        Some(journal),
        log.clone() as Arc<dyn AccessLog>,
    )?;
    service.recover_journal();
    let inner = crate::public_signin::router(service.clone(), protected);
    let body_limit = service.clone();
    let inner = inner.layer(axum::middleware::from_fn(move |request: Request, next: Next| {
        let service = body_limit.clone();
        async move { body_size(service, request, next).await }
    }));
    let router = public::public_router(settings.public.clone(), inner);
    Ok(Runtime { service, router, settings: settings.clone(), control, log })
}

/// A declared body over the limit is refused with 413 before any handler reads it (PW-39, §8).
async fn body_size(service: Arc<Service>, request: Request, next: Next) -> Response {
    let declared = request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if let Some(len) = declared
        && service.limiter().check_body(len) != Size::Ok
    {
        service.log_refusal(None, request.uri().path(), 413, None, "body_too_large");
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    }
    next.run(request).await
}

impl Runtime {
    /// One timer step: read the control files; every [`SWEEP_SECS`] also sweep the sessions and
    /// retry the revocations. Returns what the control files did.
    pub async fn tick(&self, sweep: bool) -> crate::public_control::Report {
        let report = self.control.poll(&self.service).await;
        if sweep {
            self.service.sweep().await;
            let dropped = self.log.dropped();
            if dropped > 0 {
                eprintln!("The public listener's access log dropped {dropped} line(s): check the disk of its state directory.");
            }
        } else {
            self.service.flush_revocations().await;
        }
        report
    }

    /// The timer: until `stop`.
    pub fn spawn_timer(self: &Arc<Self>, mut stop: tokio::sync::broadcast::Receiver<()>) -> tokio::task::JoinHandle<()> {
        let rt = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(CONTROL_TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let per_sweep = (SWEEP_SECS / CONTROL_TICK.as_secs()).max(1);
            let mut n = 0u64;
            loop {
                tokio::select! {
                    _ = stop.recv() => break,
                    _ = interval.tick() => {
                        n += 1;
                        rt.tick(n % per_sweep == 0).await;
                    }
                }
            }
        })
    }
}

/// The connection of the counted listener.
pub struct Counted {
    io: TlsStream<TcpStream>,
    guard: Arc<ConnGuard>,
}

impl AsyncRead for Counted {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Counted {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// The public listener with the connection counts of §8 and PW-46: a connection over the
/// per-address count or the global cap of unauthenticated ones is closed at once, signed-in
/// connections are never closed for the cap.
pub struct Counting {
    inner: PublicListener,
    service: Arc<Service>,
}

impl Counting {
    pub fn new(inner: PublicListener, service: Arc<Service>) -> Counting {
        Counting { inner, service }
    }
}

impl Listener for Counting {
    type Io = Counted;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (io, addr) = self.inner.accept().await;
            let open = self.service.limiter().conn_open(addr.ip());
            if !open {
                self.service.log_refusal(Some(addr.ip()), "-", 0, None, "connection_refused");
                drop(io);
                continue;
            }
            let guard = Arc::new(ConnGuard::new(self.service.clone(), addr.ip()));
            return (Counted { io, guard }, addr);
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(self.inner.local_addr())
    }
}

impl axum::extract::connect_info::Connected<IncomingStream<'_, Counting>> for Conn {
    fn connect_info(stream: IncomingStream<'_, Counting>) -> Self {
        Conn { client: *stream.remote_addr(), guard: stream.io().guard.clone() }
    }
}

/// A listener that is running.
pub struct Running {
    pub addr: SocketAddr,
    stop: tokio::sync::broadcast::Sender<()>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Running {
    /// Closes the listener, stops the timer and revokes what can be revoked now.
    pub async fn stop(self, rt: &Runtime) {
        let _ = self.stop.send(());
        for t in self.tasks {
            let _ = t.await;
        }
        rt.service.flush_revocations().await;
    }
}

/// Opens the loopback listener at the configured port with `tls` and starts the server and the
/// timer. `sources` is the set of addresses the route may connect from ([`public::is_route_source`]
/// in production).
pub async fn launch(
    rt: Arc<Runtime>,
    tls: Arc<rustls::ServerConfig>,
    sources: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
    route_secret: Vec<u8>,
    port: u16,
) -> std::io::Result<Running> {
    let tcp = public::bind_loopback(SocketAddr::from(([127, 0, 0, 1], port)))?;
    let addr = tcp.local_addr()?;
    let listener = Counting::new(PublicListener::with_sources(tcp, tls, route_secret, sources)?, rt.service.clone());
    let (stop, _) = tokio::sync::broadcast::channel::<()>(1);
    let mut stopped = stop.subscribe();
    let app = rt.router.clone().into_make_service_with_connect_info::<Conn>();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stopped.recv().await;
            })
            .await;
    });
    let timer = rt.spawn_timer(stop.subscribe());
    Ok(Running { addr, stop, tasks: vec![server, timer] })
}

/// The certificate and key of the public name, from `dir` (PW-23: 0600, in the node's config
/// directory). A key readable by others, a link, or a file that does not parse is an error;
/// `Ok(None)` is no certificate yet.
pub fn load_tls(dir: &Path) -> Result<Option<Arc<rustls::ServerConfig>>, String> {
    let (cert, key) = (dir.join(CERT_FILE), dir.join(KEY_FILE));
    for p in [&cert, &key] {
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_file() => {}
            Ok(_) => return Err(format!("{} is not a regular file", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", p.display())),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key).map_err(|e| e.to_string())?.permissions().mode();
        if mode & 0o077 != 0 {
            return Err(format!("{} must be readable by its owner only", key.display()));
        }
    }
    let chain = CertificateDer::pem_file_iter(&cert).map_err(|e| e.to_string())?.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    if chain.is_empty() {
        return Err("the certificate file holds no certificate".into());
    }
    let key = PrivateKeyDer::from_pem_file(&key).map_err(|e| e.to_string())?;
    public::tls_config(chain, key).map(Some).map_err(|e| e.to_string())
}

/// `ragon web serve`'s step: reads `web-public.toml`, and if it enables the listener builds and
/// opens it. `Ok(None)`: not enabled (nothing was touched). `Err`: enabled but it cannot open, and
/// why (the caller prints it and goes on serving the LAN).
pub async fn start(home: &Path, state_root: &Path) -> Result<Option<(Arc<Runtime>, Running)>, String> {
    let settings = match crate::public_config::load(&crate::public_config::path_for(home))? {
        Loaded::Disabled => return Ok(None),
        Loaded::Enabled(s) => *s,
    };
    let accounts = live_accounts().ok_or("the node's account bridge for the internet page is not in this build")?;
    let tls = load_tls(&home.join(".config").join("dreamference").join(CERT_DIR))?.ok_or("no certificate for the public name yet")?;
    let rt = Arc::new(build(&settings, &state_dir_for(state_root), accounts, Router::new(), system_clock(), Arc::new(SystemTiming::new()))?);
    let route_secret = public::load_route_secret(&home.join(".config").join("dreamference").join("remote").join("public"))
        .map_err(|e| format!("cannot read the tunnel credential: {e}"))?;
    let running = launch(rt.clone(), tls, Arc::new(public::is_route_source), route_secret, settings.port).await.map_err(|e| format!("cannot listen: {e}"))?;
    Ok(Some((rt, running)))
}
