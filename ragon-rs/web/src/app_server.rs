//! The user's `ragon app-server`, reached over its Unix socket (specs/DREAMFERENCE_RAGON_ASK.md
//! §2.1). In `--listen unix://PATH` mode the server takes any number of clients, one WebSocket
//! each, so every browser tab gets a connection of its own and none of them owns the server.
//!
//! On a node the server is always on (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.1 A3): the
//! gate's start writes and starts a user unit that runs [`server_args`] on this socket, one per node
//! and per OS user, as the gate's user (A4: the socket and its folder are private to that user).
//! `ragon web` reaches the same server and sees the same threads; the front door on port 8000 will
//! reach it for remote clients (A1).
//!
//! On Windows, which tokio gives no Unix socket, the server listens on loopback instead
//! (`--listen ws://127.0.0.1:PORT`) and takes only clients that bring its capability token
//! (`--ws-auth capability-token`): `socket` then names an endpoint file holding the port, with the
//! token in a private file beside it, so another user on the machine cannot reach the server.
//!
//! When nothing answers on the socket (a client with no gate, a machine without systemd), `ragon
//! web` starts the server itself, as its child, with the same arguments and the model server named
//! in `DREAMFERENCE_VLLM_HOST` so the child never browses for a node (an mDNS query is egress). Its
//! stderr, where the launcher says it is waiting for a model server, goes to every tab and to
//! `app-server.log`.

use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::sync::broadcast;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

// A complete saved thread can arrive in one frame. Use the existing message budget
// for single-frame and fragmented replies on the local app-server connection.
const APP_SERVER_REPLY_MAX_BYTES: usize = 64 * 1024 * 1024;

fn app_server_websocket_config() -> WebSocketConfig {
    WebSocketConfig::default().max_frame_size(Some(APP_SERVER_REPLY_MAX_BYTES)).max_message_size(Some(APP_SERVER_REPLY_MAX_BYTES))
}

/// The byte stream under a connection to the app-server: its Unix socket.
#[cfg(unix)]
pub type Stream = UnixStream;
/// The byte stream under a connection to the app-server: its loopback port, with the token.
#[cfg(not(unix))]
pub type Stream = tokio::net::TcpStream;

/// A connection to the app-server.
pub type Upstream = WebSocketStream<Stream>;

/// A stand-in app-server's listener for tests: on the socket, or on loopback with the endpoint
/// file written, as the real server would be reached on this platform.
pub struct TestListener {
    #[cfg(unix)]
    inner: tokio::net::UnixListener,
    #[cfg(not(unix))]
    inner: tokio::net::TcpListener,
}

impl TestListener {
    pub fn bind(socket: &Path) -> std::io::Result<TestListener> {
        prepare_socket_dir(socket)?;
        #[cfg(unix)]
        let inner = tokio::net::UnixListener::bind(socket)?;
        #[cfg(not(unix))]
        let inner = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            listener.set_nonblocking(true)?;
            write_endpoint(socket, listener.local_addr()?.port())?;
            tokio::net::TcpListener::from_std(listener)?
        };
        Ok(TestListener { inner })
    }

    pub async fn accept(&self) -> std::io::Result<Stream> {
        Ok(self.inner.accept().await?.0)
    }
}

/// How long a start may take: the launcher first waits for a model server that may still be loading.
pub const START_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// The `-c` settings of the shared server, before `app-server` (§6.4, A7). `code_mode_host` is the
/// desktop app's. The gate's unit (`dreamference/vllm_server/model_gate.py`,
/// `APP_SERVER_SETTINGS`) passes the same list and can configure a local realtime provider.
pub const SHARED_SETTINGS: [&str; 3] =
    ["features.code_mode_host=true", "feedback.enabled=false", "features.realtime_conversation=false"];

/// The arguments after `ragon` that run the shared server listening on `listen`.
pub fn server_args(socket: &Path, listen: &str) -> Vec<String> {
    let mut args = Vec::new();
    for setting in SHARED_SETTINGS {
        args.extend(["-c".to_string(), setting.to_string()]);
    }
    args.extend(["app-server".to_string(), "--listen".to_string(), listen.to_string()]);
    #[cfg(not(unix))]
    args.extend([
        "--ws-auth".to_string(),
        "capability-token".to_string(),
        "--ws-token-file".to_string(),
        token_file(socket).display().to_string(),
    ]);
    #[cfg(unix)]
    let _ = socket;
    args
}

/// What `--listen` names for `socket`: the Unix socket itself.
#[cfg(unix)]
fn listen_url(socket: &Path) -> std::io::Result<String> {
    Ok(format!("unix://{}", socket.display()))
}

/// What `--listen` names for `socket`: a free loopback port, written to the endpoint file.
#[cfg(not(unix))]
fn listen_url(socket: &Path) -> std::io::Result<String> {
    free_loopback_port().and_then(|port| write_endpoint(socket, port))
}

/// What starts `ragon app-server` and where it listens.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The `ragon` binary.
    pub ragon: PathBuf,
    /// Environment added to the child's.
    pub env: Vec<(String, String)>,
    /// Where its stderr is kept; an empty path is this process's own stderr (under a node's
    /// supervisor, which keeps it in its rotated log; cli.rs `app_server_log`).
    pub log: PathBuf,
}

/// A server this process started, and the task copying its stderr, which ends with its last line.
struct Running {
    child: Child,
    stderr: Option<JoinHandle<Option<String>>>,
}

pub struct AppServer {
    socket: PathBuf,
    launch: Launch,
    child: Mutex<Option<Running>>,
    stderr: broadcast::Sender<String>,
    /// The `config.toml` of the served home, whose telemetry switch the child's stderr follows;
    /// none: the process's own default.
    config: Option<PathBuf>,
    /// True once this process is stopping: nothing waits for a server, or starts one, any more.
    stopping: watch::Sender<bool>,
}

/// Creates the socket's folder, private to the user: the app-server refuses a parent others could
/// write to.
pub fn prepare_socket_dir(socket: &Path) -> std::io::Result<()> {
    match socket.parent() {
        Some(parent) => crate::auth::private_dir(parent),
        None => Ok(()),
    }
}

/// The socket to use: `$XDG_RUNTIME_DIR/ragon/app-server.sock`, else one in the state folder.
#[cfg(unix)]
pub fn default_socket(state_dir: &Path) -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("ragon").join("app-server.sock"),
        None => state_dir.join("run").join("app-server.sock"),
    }
}

/// The socket of the app-server serving `codex_home`: the shared one ([`default_socket`]) for the
/// user's own home (`~/.ragon`, the one the gate's app-server unit serves), else one in the state
/// folder. A second home on the node (a person's root, served by a `ragon web` of its own) must
/// never reach the owner's app-server through the shared socket: it starts its own.
pub fn socket_for(codex_home: &Path, home: &Path, state_dir: &Path) -> PathBuf {
    if ragon_automations_sched::host::is_owner_home(codex_home, home) {
        default_socket(state_dir)
    } else if cfg!(unix) {
        state_dir.join("run").join("app-server.sock")
    } else {
        state_dir.join("run").join("app-server.endpoint")
    }
}

/// The endpoint file to use on Windows: the loopback port, in the state folder.
#[cfg(not(unix))]
pub fn default_socket(state_dir: &Path) -> PathBuf {
    state_dir.join("run").join("app-server.endpoint")
}

/// The capability token's file, beside the endpoint file.
pub fn token_file(endpoint: &Path) -> PathBuf {
    endpoint.with_extension("token")
}

/// Writes a fresh token and the port the server is to listen on, both private to the user, and
/// returns the `--listen` URL.
pub fn write_endpoint(endpoint: &Path, port: u16) -> std::io::Result<String> {
    crate::auth::write_private(&token_file(endpoint), &crate::auth::random_hex(32))?;
    crate::auth::write_private(endpoint, &port.to_string())?;
    Ok(format!("ws://127.0.0.1:{port}"))
}

/// A free loopback port, for a server about to be started.
pub fn free_loopback_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

/// Connects to the server the endpoint file names, on loopback, with its token.
pub async fn connect_loopback(endpoint: &Path) -> std::io::Result<WebSocketStream<tokio::net::TcpStream>> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let port: u16 = std::fs::read_to_string(endpoint)?
        .trim()
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "no port in the endpoint file"))?;
    let token = std::fs::read_to_string(token_file(endpoint))?;
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let mut request = format!("ws://127.0.0.1:{port}/")
        .into_client_request()
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    let bearer = format!("Bearer {}", token.trim())
        .parse()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "the token is not a header value"))?;
    request.headers_mut().insert("Authorization", bearer);
    let (upstream, _) = tokio_tungstenite::client_async_with_config(request, stream, Some(app_server_websocket_config()))
        .await
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(upstream)
}

impl AppServer {
    pub fn new(socket: PathBuf, launch: Launch) -> AppServer {
        let (stderr, _) = broadcast::channel(256);
        AppServer { socket, launch, child: Mutex::new(None), stderr, config: None, stopping: watch::Sender::new(false) }
    }

    /// Follows the telemetry switch of this `config.toml` (the served home's), not the process's.
    pub fn with_config(mut self, config: PathBuf) -> AppServer {
        self.config = Some(config);
        self
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The launcher's lines from a server this process started, for the tabs' start-up screen.
    pub fn stderr(&self) -> broadcast::Receiver<String> {
        self.stderr.subscribe()
    }

    /// One attempt to connect.
    #[cfg(not(unix))]
    pub async fn connect_once(&self) -> std::io::Result<Upstream> {
        connect_loopback(&self.socket).await
    }

    /// One attempt to connect.
    #[cfg(unix)]
    pub async fn connect_once(&self) -> std::io::Result<Upstream> {
        let stream = UnixStream::connect(&self.socket).await?;
        let (upstream, _) = tokio_tungstenite::client_async_with_config("ws://localhost/", stream, Some(app_server_websocket_config()))
            .await
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        Ok(upstream)
    }

    /// A failed connection proves nothing about an independently started server. For one
    /// started here, the child handle can confirm an exit without waiting on a concurrent start.
    pub(crate) fn child_has_exited(&self) -> bool {
        self.child.try_lock().ok().is_some_and(|mut child| {
            child.as_mut().is_some_and(|running| matches!(running.child.try_wait(), Ok(Some(_))))
        })
    }

    /// Tests: this process's app-server child, already exited.
    #[cfg(all(test, unix))]
    pub(crate) async fn adopt_exited_child(&self) {
        let mut child = tokio::process::Command::new("/bin/true").spawn().expect("spawn /bin/true");
        child.wait().await.expect("wait for /bin/true");
        *self.child.lock().await = Some(Running { child, stderr: None });
    }

    /// Connects, starting the server first when nothing answers. Returns the connection and
    /// whether this call started the server. Ends at once when [`Self::stop_child`] is called.
    pub async fn connect(&self) -> Result<(Upstream, bool), String> {
        let mut stopping = self.stopping.subscribe();
        tokio::select! {
            biased;
            _ = async { let _ = stopping.wait_for(|stopping| *stopping).await; } => Err("ragon web is stopping".to_string()),
            answer = self.connect_or_start() => answer,
        }
    }

    async fn connect_or_start(&self) -> Result<(Upstream, bool), String> {
        if let Ok(upstream) = self.connect_once().await {
            return Ok((upstream, false));
        }
        let mut child = self.child.lock().await;
        // Another tab may have started it while this one waited for the lock.
        if let Ok(upstream) = self.connect_once().await {
            return Ok((upstream, false));
        }
        let running = match child.as_mut() {
            Some(running) => matches!(running.child.try_wait(), Ok(None)),
            None => false,
        };
        if !running {
            *child = Some(self.spawn().await?);
        }
        let deadline = tokio::time::Instant::now() + START_TIMEOUT;
        loop {
            if let Ok(upstream) = self.connect_once().await {
                return Ok((upstream, true));
            }
            if let Some(running) = child.as_mut()
                && let Ok(Some(status)) = running.child.try_wait()
            {
                // Its last words say why; the copy ends with the pipe, soon after the exit.
                let last = match running.stderr.take() {
                    Some(task) => tokio::time::timeout(Duration::from_secs(5), task).await.ok().and_then(Result::ok).flatten(),
                    None => None,
                };
                *child = None;
                let last = last.map(|line| format!(": {line}")).unwrap_or_default();
                return Err(format!(
                    "ragon app-server exited ({status}) before it listened{last} (see {})",
                    self.launch.log.display()
                ));
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("ragon app-server did not start listening in time".to_string());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn spawn(&self) -> Result<Running, String> {
        prepare_socket_dir(&self.socket).map_err(|err| format!("could not prepare {}: {err}", self.socket.display()))?;
        let mut command = Command::new(&self.launch.ragon);
        let listen = listen_url(&self.socket).map_err(|err| format!("could not prepare {}: {err}", self.socket.display()))?;
        command
            .args(server_args(&self.socket, &listen))
            .envs(self.launch.env.iter().map(|(key, value)| (key.as_str(), value.as_str())))
            .env("RAGON_SHARED_REALTIME_PORT", "0")
            .env("RUST_LOG", "warn")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // A `ragon` just replaced by an update can be briefly "text file busy".
        let mut child = crate::admin::warm_worker::retry_text_file_busy(|| command.spawn())
            .await
            .map_err(|err| format!("could not start {} app-server: {err}", self.launch.ragon.display()))?;
        let stderr = child.stderr.take().map(|stderr| tokio::spawn(keep_stderr_for(stderr, self.launch.log.clone(), self.stderr.clone(), self.config.clone())));
        Ok(Running { child, stderr })
    }

    /// Stops a server this process started; one started elsewhere is left alone. A server still
    /// waiting for its model holds `child` for up to [`START_TIMEOUT`], so the wait is ended first.
    pub async fn stop_child(&self) {
        self.stopping.send_replace(true);
        if let Some(mut running) = self.child.lock().await.take() {
            let _ = running.child.kill().await;
        }
    }
}

/// Keeps the child's stderr, redacted at the writer (specs/DREAMFERENCE_LOGGING.md §7: the file,
/// every tab and the exit message only ever see the masked line): appended to `log`, or written to
/// this process's stderr when `log` is empty (supervised). Returns the last line.
///
/// With `[features] telemetry` on, read when the child starts, neither place gets the text
/// (specs/DREAMFERENCE_OBSERVABILITY.md O4): one line with its size stands for each of the child's.
/// The tabs and the exit message are shown, not stored, and stay as they are.
pub async fn keep_stderr<R: tokio::io::AsyncRead + Unpin>(stderr: R, log: PathBuf, sender: broadcast::Sender<String>) -> Option<String> {
    keep_stderr_for(stderr, log, sender, None).await
}

/// [`keep_stderr`] following the telemetry switch in `config`; none: the process's default one.
pub async fn keep_stderr_for<R: tokio::io::AsyncRead + Unpin>(
    stderr: R,
    log: PathBuf,
    sender: broadcast::Sender<String>,
    config: Option<PathBuf>,
) -> Option<String> {
    let content_free = config
        .or_else(ragon_log::telemetry::default_config)
        .is_some_and(|config| ragon_log::telemetry::enabled_in(&config));
    keep_stderr_as(stderr, log, sender, content_free).await
}

async fn keep_stderr_as<R: tokio::io::AsyncRead + Unpin>(
    stderr: R,
    log: PathBuf,
    sender: broadcast::Sender<String>,
    content_free: bool,
) -> Option<String> {
    let to_stderr = log.as_os_str().is_empty();
    let mut sizes = content_free.then(|| size_sink(&log));
    let mut file = if to_stderr || content_free { None } else { tokio::fs::OpenOptions::new().create(true).append(true).open(&log).await.ok() };
    let redactor = ragon_log::Redactor::new(ragon_log::SECRETS_TXT, ragon_log::Env::from_system());
    let mut lines = tokio::io::BufReader::new(stderr).lines();
    let mut last = None;
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(sink) = sizes.as_mut() {
            use ragon_log::Sink as _;
            let now = ragon_log::now_ms();
            sink.write(ragon_log::Level::Info, &ragon_log::output_line(now, "app-server", line.len()), now);
        }
        let line = redactor.redact(&line, true);
        if content_free {
            // Written above, as its size.
        } else if to_stderr {
            eprintln!("app-server: {line}");
        } else if let Some(file) = file.as_mut() {
            let _ = file.write_all(format!("{line}\n").as_bytes()).await;
        }
        let _ = sender.send(line.clone());
        last = Some(line);
    }
    if let Some(file) = file.as_mut() {
        let _ = file.flush().await;
    }
    last
}

/// Where the sizes of the child's lines go: the file `log` names, rotated, or this process's stderr.
fn size_sink(log: &Path) -> ragon_log::ContentFree {
    use ragon_log::{ContentFree, FileSink, JournaldSink, Rotation, Sink, StderrSink, under_journald};
    let sink: Box<dyn Sink> = match (log.parent(), log.file_stem().and_then(|stem| stem.to_str())) {
        (Some(dir), Some(stem)) => Box::new(FileSink::new(dir, stem, Rotation::default())),
        _ if under_journald() => Box::new(JournaldSink),
        _ => Box::new(StderrSink),
    };
    ContentFree::new("app-server", sink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    /// Tracker #181: a child that prints the prompt, the code and the file of the shared vectors.
    /// With telemetry on `app-server.log` has their sizes; off, the default, it is today's file.
    #[tokio::test]
    async fn the_childs_lines_are_kept_as_sizes_while_telemetry_is_on() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../vectors/logging/telemetry-v1.json")).unwrap();
        let texts: Vec<&str> = vectors["content"].as_array().unwrap().iter().map(|c| c["input"].as_str().unwrap()).collect();
        let printed = texts.join("\n") + "\n";
        let words = ["marigold", "maple", "sequoia"];
        for content_free in [true, false] {
            let state = scratch(if content_free { "sizes" } else { "text" });
            let log = state.join("app-server.log");
            let (sender, mut tabs) = broadcast::channel(16);
            let last = keep_stderr_as(printed.as_bytes(), log.clone(), sender, content_free).await;
            assert_eq!(last.as_deref(), Some("\u{3c0}"));
            assert_eq!(tabs.recv().await.unwrap(), printed.lines().next().unwrap());
            let kept = std::fs::read_to_string(&log).unwrap();
            let held: Vec<&str> = words.into_iter().filter(|word| kept.contains(word)).collect();
            if content_free {
                assert_eq!(held, Vec::<&str>::new(), "{kept}");
                let sizes: Vec<&str> = kept.lines().filter_map(|line| line.split_once(" bytes=")).map(|(_, n)| n).collect();
                assert_eq!(sizes, ["32", "9", "34", "27", "2"], "{kept}");
                assert!(kept.lines().all(ragon_log::content_free), "{kept}");
            } else {
                assert_eq!((held, kept), (words.to_vec(), printed.clone()));
            }
            let _ = std::fs::remove_dir_all(state);
        }
    }

    static ENV: StdMutex<()> = StdMutex::new(());

    /// Tracker #2530: the server `ragon web` builds keeps its app-server child's stderr by the
    /// telemetry switch of the served home's config.toml, whatever CODEX_HOME the process has.
    /// Each case runs in its own process, so that CODEX_HOME says the opposite of the served home.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_childs_stderr_follows_the_served_homes_telemetry_switch() {
        const NAME: &str = "app_server::tests::the_childs_stderr_follows_the_served_homes_telemetry_switch";
        const CASE: &str = "RAGON_TEST_SERVED_TELEMETRY";
        let switch = |home: &Path, on: bool| {
            std::fs::create_dir_all(home).unwrap();
            std::fs::write(home.join("config.toml"), format!("[features]\ntelemetry = {on}\n")).unwrap();
        };
        let Ok(case) = std::env::var(CASE) else {
            for on in [true, false] {
                let root = scratch(if on { "served-on" } else { "served-off" });
                switch(&root.join("ambient"), !on);
                let run = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", NAME, "--nocapture"])
                    .env("CODEX_HOME", root.join("ambient"))
                    .env("HOME", &root)
                    .env(CASE, on.to_string())
                    .output()
                    .unwrap();
                let said = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
                assert!(run.status.success() && said.contains("1 passed"), "served telemetry {on}: {said}");
                let _ = std::fs::remove_dir_all(root);
            }
            return;
        };
        let on = case == "true";
        let root = scratch("served-home-switch");
        let served = root.join("served");
        switch(&served, on);
        let script = root.join("fake-ragon");
        std::fs::write(&script, "#!/bin/sh\necho marigold >&2\nexit 3\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = root.join("app-server.log");
        let server = crate::server::Server::new(crate::server::Config {
            socket: root.join("run").join("s.sock"),
            launch: launch(script.to_str().unwrap(), log.clone()),
            ..crate::server::Config::for_test(&root, served, 0)
        })
        .unwrap();
        let err = server.app_server.connect().await.err().expect("the script exits");
        assert!(err.contains("marigold"), "the exit message is shown, not stored: {err}");
        let kept = std::fs::read_to_string(&log).unwrap();
        if on {
            assert!(kept.contains(" bytes=") && !kept.contains("marigold"), "sizes only: {kept}");
        } else {
            assert_eq!(kept, "marigold\n");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// rel11-rv3-x-webui (I2): a real child's stderr under a node's supervisor goes to this
    /// server's stderr, which the supervisor keeps in its rotated log; no app-server.log is made.
    /// Unsupervised it is appended to app-server.log as before.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_supervised_child_writes_its_stderr_to_no_file_of_its_own() {
        let state = std::env::temp_dir().join(format!("ragon-web-stderr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).unwrap();
        for supervised in [true, false] {
            let mut child = Command::new("/bin/sh")
                .args(["-c", "echo first line >&2; echo last line >&2"])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let (sender, mut tab) = broadcast::channel(8);
            let log = crate::cli::app_server_log(&state, supervised);
            let last = keep_stderr(child.stderr.take().unwrap(), log, sender).await;
            let _ = child.wait().await;
            assert_eq!(last.as_deref(), Some("last line"));
            assert_eq!(tab.recv().await.unwrap(), "first line", "the tabs see it either way");
            let files: Vec<_> = std::fs::read_dir(&state).unwrap().map(|entry| entry.unwrap().file_name()).collect();
            if supervised {
                assert!(files.is_empty(), "supervised: no log file of its own, {files:?}");
            } else {
                assert_eq!(std::fs::read_to_string(state.join("app-server.log")).unwrap(), "first line\nlast line\n");
            }
        }
        let _ = std::fs::remove_dir_all(&state);
    }

    #[test]
    fn a_second_home_never_shares_the_owners_socket() {
        let _env = ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let home = Path::new("/home/user");
        let own = home.join(".ragon");
        let other = home.join(".local/share/dreamference/users/7");
        assert_eq!(socket_for(&own, home, &own.join("web")), default_socket(&own.join("web")));
        let theirs = socket_for(&other, home, &other.join("web"));
        assert!(theirs.starts_with(other.join("web").join("run")), "{theirs:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_home_reached_through_a_link_uses_the_shared_socket() {
        let _env = ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let (home, link) = (dir.path().join("user"), dir.path().join("link"));
        std::fs::create_dir_all(home.join(".ragon")).unwrap();
        std::os::unix::fs::symlink(&home, &link).unwrap();
        let before = std::env::var_os("XDG_RUNTIME_DIR");
        // SAFETY: `ENV` keeps the other tests that read this variable away.
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", dir.path().join("run")) };
        let (own, linked) = (home.join(".ragon"), link.join(".ragon"));
        let sockets = [(&own, &link), (&linked, &home), (&own, &home)].map(|(codex_home, home)| socket_for(codex_home, home, &codex_home.join("web")));
        unsafe {
            match before {
                Some(value) => std::env::set_var("XDG_RUNTIME_DIR", value),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
        for socket in sockets {
            assert_eq!(socket, dir.path().join("run/ragon/app-server.sock"));
        }
    }

    fn scratch_base_for(windows: bool, short_exists: bool, platform_tmp: PathBuf) -> PathBuf {
        if !windows && short_exists { PathBuf::from("/tmp") } else { platform_tmp }
    }

    #[test]
    fn scratch_base_falls_back_to_the_platform_temp_dir() {
        let platform = PathBuf::from("platform-temp");
        assert_eq!(scratch_base_for(true, true, platform.clone()), platform);
        assert_eq!(scratch_base_for(false, false, platform.clone()), platform);
        assert_eq!(scratch_base_for(false, true, platform), PathBuf::from("/tmp"));
    }

    fn scratch(tag: &str) -> PathBuf {
        // A UNIX socket path may hold 103 bytes on macOS, which a per-user TMPDIR under /var/folders
        // (canonicalised to /private/var) leaves too little room for, so the scratch sits in /tmp.
        let base = scratch_base_for(cfg!(windows), Path::new("/tmp").is_dir(), std::env::temp_dir());
        let dir = base.join(format!("ragon-as-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn launch(ragon: &str, log: PathBuf) -> Launch {
        Launch { ragon: PathBuf::from(ragon), env: Vec::new(), log }
    }

    #[cfg(unix)]
    fn with_runtime_dir<T>(value: Option<&str>, body: impl FnOnce() -> T) -> T {
        let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let before = std::env::var_os("XDG_RUNTIME_DIR");
        // SAFETY: serialised by ENV; no other test in this module reads the variable.
        unsafe {
            match value {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
        let out = body();
        unsafe {
            match before {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
        }
        out
    }

    #[cfg(unix)]
    #[test]
    fn default_socket_prefers_the_runtime_dir() {
        let socket = with_runtime_dir(Some("/run/user/1"), || default_socket(Path::new("/state")));
        assert_eq!(socket, PathBuf::from("/run/user/1/ragon/app-server.sock"));
    }

    #[cfg(unix)]
    #[test]
    fn default_socket_falls_back_to_the_state_dir_when_unset_or_empty() {
        let unset = with_runtime_dir(None, || default_socket(Path::new("/state")));
        let empty = with_runtime_dir(Some(""), || default_socket(Path::new("/state")));
        assert_eq!(unset, PathBuf::from("/state/run/app-server.sock"));
        assert_eq!(empty, unset);
    }

    #[test]
    fn prepare_socket_dir_creates_a_private_parent() {
        let root = scratch("prepare");
        let socket = root.join("a").join("b").join("s.sock");
        prepare_socket_dir(&socket).unwrap();
        let meta = std::fs::metadata(root.join("a").join("b")).unwrap();
        assert!(meta.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(not(unix))]
    #[test]
    fn default_socket_on_windows_is_an_endpoint_file_in_the_state_dir() {
        let endpoint = default_socket(Path::new("state"));
        assert_eq!(endpoint, Path::new("state").join("run").join("app-server.endpoint"));
        assert_eq!(token_file(&endpoint), Path::new("state").join("run").join("app-server.token"));
    }

    #[test]
    fn write_endpoint_keeps_the_port_and_a_fresh_private_token() {
        let root = scratch("endpoint");
        let endpoint = root.join("run").join("app-server.endpoint");
        assert_eq!(write_endpoint(&endpoint, 4321).unwrap(), "ws://127.0.0.1:4321");
        assert_eq!(std::fs::read_to_string(&endpoint).unwrap(), "4321");
        let first = std::fs::read_to_string(token_file(&endpoint)).unwrap();
        assert_eq!(first.len(), 64, "{first}");
        write_endpoint(&endpoint, 4321).unwrap();
        assert_ne!(std::fs::read_to_string(token_file(&endpoint)).unwrap(), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(token_file(&endpoint)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_free_loopback_port_is_not_zero() {
        assert_ne!(free_loopback_port().unwrap(), 0);
    }

    #[tokio::test]
    async fn connect_loopback_without_an_endpoint_fails() {
        let root = scratch("noendpoint");
        assert!(connect_loopback(&root.join("app-server.endpoint")).await.is_err());
        std::fs::write(root.join("app-server.endpoint"), "not a port").unwrap();
        assert!(connect_loopback(&root.join("app-server.endpoint")).await.is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn connect_loopback_brings_the_token() {
        use tokio_tungstenite::tungstenite::handshake::server::Request;
        use tokio_tungstenite::tungstenite::handshake::server::Response;
        let root = scratch("token");
        let endpoint = root.join("app-server.endpoint");
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        write_endpoint(&endpoint, listener.local_addr().unwrap().port()).unwrap();
        let token = std::fs::read_to_string(token_file(&endpoint)).unwrap();
        let seen = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut header = None;
            let _ = tokio_tungstenite::accept_hdr_async(stream, |request: &Request, response: Response| {
                header = request.headers().get("Authorization").and_then(|value| value.to_str().ok()).map(str::to_string);
                Ok(response)
            })
            .await;
            header
        });
        assert!(connect_loopback(&endpoint).await.is_ok());
        assert_eq!(seen.await.unwrap(), Some(format!("Bearer {token}")));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_once_on_unix_uses_the_socket_not_an_endpoint_file() {
        let root = scratch("unixonly");
        let socket = root.join("s.sock");
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        write_endpoint(&socket, listener.local_addr().unwrap().port()).unwrap();
        let server = AppServer::new(socket, launch("/bin/true", root.join("log")));
        assert!(server.connect_once().await.is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn prepare_socket_dir_with_no_parent_is_a_no_op() {
        assert!(prepare_socket_dir(Path::new("/")).is_ok());
    }

    #[tokio::test]
    async fn connect_once_to_a_missing_socket_fails() {
        let root = scratch("missing");
        let server = AppServer::new(root.join("none.sock"), launch("/bin/true", root.join("log")));
        assert!(server.connect_once().await.is_err());
        assert_eq!(server.socket(), root.join("none.sock"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn connect_once_to_a_non_websocket_listener_fails() {
        let root = scratch("plain");
        let path = root.join("s.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
            }
        });
        let server = AppServer::new(path, launch("/bin/true", root.join("log")));
        assert!(server.connect_once().await.is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn a_ragon_that_cannot_be_started_is_reported() {
        let root = scratch("nospawn");
        let server = AppServer::new(root.join("run").join("s.sock"), launch("/nonexistent/ragon", root.join("log")));
        let err = server.connect().await.err().expect("must fail");
        assert!(err.contains("could not start"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_that_exits_early_reports_its_last_line_and_the_log() {
        let root = scratch("exits");
        let script = root.join("fake-ragon");
        std::fs::write(&script, "#!/bin/sh\necho 'model server missing' >&2\nexit 3\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = root.join("app-server.log");
        let server = AppServer::new(root.join("run").join("s.sock"), launch(script.to_str().unwrap(), log.clone()));
        let err = server.connect().await.err().expect("must fail");
        assert!(err.contains("exited"), "{err}");
        assert!(err.contains("model server missing"), "{err}");
        assert!(err.contains(log.to_str().unwrap()), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Linux refuses to run a file somebody still holds open for writing: an update that has just
    /// replaced `ragon`, or another thread's fork that inherited the writer of a test's script.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_ragon_still_open_for_writing_is_started_once_it_is_closed() {
        let root = scratch("busy");
        let script = root.join("ragon");
        std::fs::write(&script, "#!/bin/sh\necho 'it ran' >&2\nexit 3\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let writer = std::fs::OpenOptions::new().append(true).open(&script).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(writer);
        });
        let server = AppServer::new(root.join("run").join("s.sock"), launch(script.to_str().unwrap(), root.join("log")));
        let err = server.connect().await.err().expect("the script exits");
        assert!(err.contains("it ran"), "{err}");
        release.join().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stderr_lines_are_redacted_before_they_are_written() {
        let root = scratch("redact");
        let script = root.join("ragon");
        // A token of the `github` shape in vectors/logging/secrets.txt.
        let token = format!("ghp_{}", "a1".repeat(18));
        std::fs::write(&script, format!("#!/bin/sh\necho \"saw {token} here\" >&2\nexit 1\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let log = root.join("app-server.log");
        let server = AppServer::new(root.join("run").join("s.sock"), launch(script.to_str().unwrap(), log.clone()));
        let err = server.connect().await.err().expect("must fail");
        let kept = std::fs::read_to_string(&log).unwrap();
        assert!(!kept.contains(&token), "{kept}");
        assert!(kept.contains("saw [secret] here"), "{kept}");
        assert!(!err.contains(&token), "{err}");
        assert!(ragon_log::SECRETS_TXT.contains("github|gh|"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn the_shared_server_closes_feedback_and_realtime_before_the_subcommand() {
        let args = server_args(Path::new("/run/user/1/ragon/app-server.sock"), "unix:///run/user/1/ragon/app-server.sock");
        let at = args.iter().position(|arg| arg == "app-server").unwrap();
        let settings: Vec<&str> =
            args[..at].chunks(2).map(|pair| {
                assert_eq!(pair[0], "-c");
                pair[1].as_str()
            }).collect();
        assert!(settings.contains(&"feedback.enabled=false"), "{args:?}");
        assert!(settings.contains(&"features.realtime_conversation=false"), "{args:?}");
        assert!(settings.contains(&"features.code_mode_host=true"), "{args:?}");
        assert_eq!(&args[at..], ["app-server", "--listen", "unix:///run/user/1/ragon/app-server.sock"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_child_gets_the_shared_settings() {
        let root = scratch("args");
        let script = root.join("ragon");
        let seen = root.join("argv");
        std::fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n", seen.display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let socket = root.join("run").join("s.sock");
        let server = AppServer::new(socket.clone(), launch(script.to_str().unwrap(), root.join("log")));
        assert!(server.connect().await.is_err());
        let argv: Vec<String> = std::fs::read_to_string(&seen).unwrap().lines().map(String::from).collect();
        assert_eq!(argv, server_args(&socket, &format!("unix://{}", socket.display())));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A4: a server started by the gate's unit is reused, not replaced: `ragon web` connects to
    /// whatever answers on the socket, as the same user, and starts nothing.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_running_shared_server_is_reused() {
        let root = scratch("reuse");
        let path = root.join("s.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let _ws = tokio_tungstenite::accept_async(stream).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
        let server = AppServer::new(path, launch("/nonexistent/ragon", root.join("log")));
        let (_upstream, started) = server.connect().await.expect("connects to the running server");
        assert!(!started);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[ignore = "bug #7308"]
    #[tokio::test]
    async fn a_child_exit_is_confirmed_by_its_handle() {
        let root = scratch("confirmed-exit");
        let server = AppServer::new(root.join("s.sock"), launch("/bin/true", root.join("log")));
        assert!(!server.child_has_exited());
        let mut running = server.spawn().await.unwrap();
        running.child.wait().await.unwrap();
        *server.child.lock().await = Some(running);
        assert!(server.child_has_exited());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn stop_child_without_a_child_is_harmless() {
        let root = scratch("stop");
        let server = AppServer::new(root.join("s.sock"), launch("/bin/true", root.join("log")));
        server.stop_child().await;
        let _rx = server.stderr();
        let _ = std::fs::remove_dir_all(root);
    }

    /// #1014: a server that waits for a loading model listens only minutes later. Stopping `ragon
    /// web` meanwhile must not wait for it, and must take the server with it.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_does_not_wait_for_a_server_that_is_still_starting() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("stopping");
        let (script, pid_file) = (root.join("ragon"), root.join("pid"));
        std::fs::write(&script, format!("#!/bin/sh\necho $$ > '{0}.new'\nmv '{0}.new' '{0}'\nexec sleep 600\n", pid_file.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let server = std::sync::Arc::new(AppServer::new(root.join("run").join("s.sock"), launch(script.to_str().unwrap(), root.join("log"))));
        let tab = tokio::spawn({
            let server = server.clone();
            async move { server.connect().await.map(|_| ()) }
        });
        let started = tokio::time::timeout(Duration::from_secs(20), async {
            while !pid_file.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        started.await.expect("the server was started");
        tokio::time::timeout(Duration::from_secs(10), server.stop_child()).await.expect("stops while the server is starting");
        assert_eq!(tab.await.unwrap(), Err("ragon web is stopping".to_string()));
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let alive = std::process::Command::new("kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap();
        assert!(!alive.success(), "the server ended with it");
        // A tab that reconnects while the process ends does not start another.
        std::fs::remove_file(&pid_file).unwrap();
        assert!(server.connect().await.is_err());
        assert!(!pid_file.exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
