//! Browser calls subscribe to a live turn owned by the Codex lifecycle extension.

use serde_json::Value;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Per-launch channel shared by Codex and its managed browser server.
pub const CHANNEL_ENV: &str = "RAGON_BROWSER_TURN_CHANNEL";
/// Request an acknowledgement and hold the connection open until the turn ends.
pub const WATCH: u8 = 1;
/// Check liveness on a fresh connection, without subscribing.
pub const CHECK: u8 = 2;
/// End a turn on user interruption.
pub const INTERRUPT: u8 = 3;
pub const SOCKET_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_ACTIVE_TURNS: usize = 16;

/// Raises Darwin's 256-descriptor soft `RLIMIT_NOFILE` ceiling so concurrent browser pipes,
/// turn sockets, and `O_NOFOLLOW` directory walks do not fail closed with `EMFILE`.
#[cfg(target_os = "macos")]
pub(crate) fn ensure_macos_fd_headroom() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `lim` is a valid out-pointer for `getrlimit`, and `rlim_cur <= rlim_max`.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) == 0 && lim.rlim_cur < 4096 {
                lim.rlim_cur = lim.rlim_max.min(4096);
                let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &lim);
            }
        }
    });
}

/// Resolve a turn socket without allowing either identifier to select a path.
pub fn socket_path(channel: &str, turn_id: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    ensure_macos_fd_headroom();
    let channel = Path::new(channel);
    let nonce = channel.file_name()?.to_str()?;
    if !channel.is_absolute() || nonce.len() != 24 || !nonce.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    if turn_id.is_empty()
        || turn_id.len() > 48
        || !turn_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return None;
    }
    let mut hash = DefaultHasher::new();
    (nonce, turn_id).hash(&mut hash);
    Some(channel.parent()?.join(format!("{:016x}", hash.finish())))
}

type EndHandler = Box<dyn FnOnce() + Send>;

struct State {
    handlers: Mutex<Option<Vec<EndHandler>>>,
    ended: Condvar,
}

impl State {
    fn end(&self) {
        let handlers = self.handlers.lock().unwrap().take();
        self.ended.notify_all();
        for handler in handlers.into_iter().flatten() {
            handler();
        }
    }
}

/// Owned by browser dispatch and shared with pending work and turn-scoped approvals.
/// The lifecycle closes even when stdio is busy executing a tool.
pub struct TurnLifecycle {
    id: String,
    socket: PathBuf,
    state: Arc<State>,
    connection: UnixStream,
}

impl TurnLifecycle {
    fn watch(id: &str, socket: &Path) -> io::Result<Self> {
        let connection = request(socket, WATCH)?;
        connection.set_read_timeout(None)?;
        let mut reader = connection.try_clone()?;
        let state = Arc::new(State {
            handlers: Mutex::new(Some(Vec::new())),
            ended: Condvar::new(),
        });
        let watcher = Arc::clone(&state);
        std::thread::Builder::new()
            .name("browser-turn".into())
            .spawn(move || {
                // The host closes this connection at completion or cancellation.
                let _ = reader.read(&mut [0]);
                watcher.end();
            })?;
        Ok(Self {
            id: id.into(),
            socket: socket.to_path_buf(),
            state,
            connection,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_active(&self) -> bool {
        self.state.handlers.lock().unwrap().is_some()
    }

    /// Re-check the host's turn socket so an answer arriving right after `turn_ended`
    /// cannot be accepted before the background reader observes EOF.
    pub fn check_live(&self) -> bool {
        if !self.is_active() {
            return false;
        }
        if request(&self.socket, CHECK).is_ok() {
            true
        } else {
            self.state.end();
            false
        }
    }

    /// Wait for cancellation or completion, returning true if the turn ended.
    pub fn wait_for_end(&self, timeout: Duration) -> bool {
        let handlers = self.state.handlers.lock().unwrap();
        let (handlers, _) = self
            .state
            .ended
            .wait_timeout_while(handlers, timeout, |value| value.is_some())
            .unwrap();
        handlers.is_none()
    }

    /// Register a callback that cancels pending work or expires approvals. A callback registered
    /// after termination runs immediately. Callbacks run outside the lifecycle lock.
    pub fn on_end(&self, callback: impl FnOnce() + Send + 'static) {
        {
            let mut handlers = self.state.handlers.lock().unwrap();
            if let Some(handlers) = handlers.as_mut() {
                handlers.push(Box::new(callback));
                return;
            }
        }
        callback();
    }
}

impl Drop for TurnLifecycle {
    fn drop(&mut self) {
        let _ = self.connection.shutdown(Shutdown::Both);
    }
}

pub(crate) struct Session {
    channel: Option<String>,
    active: HashMap<String, Arc<TurnLifecycle>>,
}

impl Session {
    pub(crate) fn new(channel: Option<String>) -> Self {
        Self {
            channel,
            active: HashMap::new(),
        }
    }

    pub(crate) fn before_call(&mut self, params: &Value) -> io::Result<Arc<TurnLifecycle>> {
        let scope_required = || io::Error::other("browser tools require a live Codex turn");
        let channel = self.channel.as_deref().ok_or_else(scope_required)?;
        let id = params["_meta"]["x-codex-turn-metadata"]["turn_id"]
            .as_str()
            .ok_or_else(scope_required)?;
        let socket = socket_path(channel, id).ok_or_else(scope_required)?;
        self.active.retain(|_, turn| turn.is_active());
        if let Some(turn) = self.active.get(id) {
            // Never authorize from a cached subscription alone. EOF may still be in flight.
            request(&socket, CHECK)?;
            return Ok(Arc::clone(turn));
        }
        if self.active.len() == MAX_ACTIVE_TURNS {
            return Err(io::Error::other("too many live browser turns"));
        }
        let turn = Arc::new(TurnLifecycle::watch(id, &socket)?);
        self.active.insert(id.into(), Arc::clone(&turn));
        Ok(turn)
    }
}

fn request(socket: &Path, signal: u8) -> io::Result<UnixStream> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(&[signal])?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    if reply == [signal] {
        Ok(stream)
    } else {
        Err(io::Error::other(
            "browser turn owner did not acknowledge the request",
        ))
    }
}

fn notify(channel: &str, input: impl Read) -> io::Result<()> {
    let hook: Value = serde_json::from_reader(input)?;
    if hook["hook_event_name"].as_str() != Some("Interrupt") {
        return Err(io::Error::other("expected a browser Interrupt hook"));
    }
    let socket = hook["turn_id"]
        .as_str()
        .and_then(|id| socket_path(channel, id))
        .ok_or_else(|| io::Error::other("invalid browser hook turn metadata"))?;
    match request(&socket, INTERRUPT) {
        Ok(_) => Ok(()),
        // The lifecycle already ended or this turn had no managed browser.
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(())
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn run_hook(channel: &str) -> i32 {
    match notify(channel, io::stdin().lock()) {
        Ok(()) => {
            println!("{{}}");
            0
        }
        Err(err) => {
            eprintln!("ragon browser turn-ended: {err}");
            1
        }
    }
}

#[cfg(test)]
mod darwin_sun_len_tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn darwin_var_folders_turn_socket_fits_xnu_sun_len() {
        let sun_cap = std::mem::size_of_val(&unsafe { std::mem::zeroed::<libc::sockaddr_un>() }.sun_path);
        assert_eq!(sun_cap, 104);
        for base in [
            tempfile::tempdir().unwrap().path().to_path_buf(),
            tempfile::Builder::new()
                .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
                .unwrap()
                .keep(),
        ] {
            let ch = base.join("0123456789abcdef01234567");
            let sock = socket_path(ch.to_str().unwrap(), "turn-max-length-check-0123456789abcdef").unwrap();
            let len = sock.as_os_str().len();
            assert!(len < sun_cap, "turn socket len {len} >= SUN_LEN {sun_cap}: {}", sock.display());
            let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
            let _client = std::os::unix::net::UnixStream::connect(&sock).unwrap();
            drop(listener);
            let _ = std::fs::remove_dir_all(&base);
        }
    }
}
