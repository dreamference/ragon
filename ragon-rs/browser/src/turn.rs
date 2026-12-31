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

/// Raises a low soft `RLIMIT_NOFILE` ceiling (256 on a Mac) so concurrent browser pipes, turn
/// sockets, the pairing's servers and `O_NOFOLLOW` directory walks do not fail closed with `EMFILE`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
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

/// The folder every account can write to and that is never a link itself.
const SHORT_BASE: &str = if cfg!(target_os = "macos") { "/private/tmp" } else { "/tmp" };
/// The room for a socket's path and the zero byte after it.
const SOCKET_PATH_ROOM: usize = if cfg!(target_os = "macos") { 104 } else { 108 };

/// Resolve a turn socket without allowing either identifier to select a path. A home folder too
/// long for a socket gets its sockets in a short folder that only this account can enter.
pub fn socket_path(channel: &str, turn_id: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    ensure_macos_fd_headroom();
    // SAFETY: `geteuid` has no preconditions.
    socket_path_below(channel, turn_id, Path::new(SHORT_BASE), unsafe { libc::geteuid() })
}

/// [`socket_path`], with the folder that holds the short paths and the account that owns them.
fn socket_path_below(channel: &str, turn_id: &str, base: &Path, uid: u32) -> Option<PathBuf> {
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
    let name = format!("{:016x}", hash.finish());
    let path = channel.parent()?.join(&name);
    if path.as_os_str().len() < SOCKET_PATH_ROOM {
        return Some(path);
    }
    // Two homes of one account can hold the same nonce only by chance: it is random.
    Some(private_folder(base, uid)?.join(name))
}

/// `<base>/ragon-turns-<uid>`, made when missing. `None` unless it is a real folder of this
/// account that nobody else can enter, in a base where nobody else can swap it.
fn private_folder(base: &Path, uid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let above = std::fs::symlink_metadata(base).ok()?;
    let others_write = above.mode() & 0o022 != 0;
    let sticky = above.mode() & 0o1000 != 0;
    if !above.is_dir() || !(above.uid() == 0 || above.uid() == uid) || (others_write && !sticky) {
        return None;
    }
    let folder = base.join(format!("ragon-turns-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return None,
        _ => {}
    }
    // Looked at after the creation and without following a link.
    let found = std::fs::symlink_metadata(&folder).ok()?;
    (found.is_dir() && found.uid() == uid && found.mode() & 0o7777 == 0o700).then_some(folder)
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
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const NONCE: &str = "0123456789abcdef01234567";

    /// A stand-in for the Codex lifecycle extension: acknowledges every request by echoing
    /// its signal byte, holds WATCH connections open until `release` and records signals.
    struct Owner {
        dir: tempfile::TempDir,
        channel: String,
        held: Arc<Mutex<Vec<UnixStream>>>,
        seen: Arc<Mutex<Vec<u8>>>,
    }

    fn owner(turn: &str, reply: Option<u8>) -> Owner {
        let dir = tempfile::tempdir().unwrap();
        let channel = dir.path().join(NONCE).to_string_lossy().into_owned();
        let socket = socket_path(&channel, turn).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let held = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (h, s) = (Arc::clone(&held), Arc::clone(&seen));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut signal = [0];
                if stream.read_exact(&mut signal).is_err() {
                    continue;
                }
                s.lock().unwrap().push(signal[0]);
                let _ = stream.write_all(&[reply.unwrap_or(signal[0])]);
                if signal[0] == WATCH {
                    h.lock().unwrap().push(stream);
                }
            }
        });
        Owner {
            dir,
            channel,
            held,
            seen,
        }
    }

    impl Owner {
        fn release(&self) {
            for stream in self.held.lock().unwrap().drain(..) {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    fn params(turn: &str) -> Value {
        json!({"_meta": {"x-codex-turn-metadata": {"turn_id": turn}}})
    }

    fn mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_turn_in_a_long_home_folder_gets_a_socket_that_can_be_opened() {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: `geteuid` has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let base = tempfile::Builder::new().prefix("rb").tempdir_in("/tmp").unwrap();
        mode(base.path(), 0o700);
        let home = |name: &str| format!("{}/{}/browser/turns/{NONCE}", base.path().display(), name.repeat(120));
        let short = socket_path_below(&home("a"), "turn-1", base.path(), uid).unwrap();
        let listener = UnixListener::bind(&short).expect("the turn's socket cannot be made");
        UnixStream::connect(&short).unwrap();
        // The server and the hook find the same socket, in a folder only this account can enter.
        assert_eq!(socket_path_below(&home("a"), "turn-1", base.path(), uid).unwrap(), short);
        let folder = std::fs::symlink_metadata(short.parent().unwrap()).unwrap();
        assert!(folder.is_dir());
        assert_eq!((folder.mode() & 0o7777, folder.uid()), (0o700, uid));
        drop(listener);
        // Another turn has another socket, and a path that fits stays where it was.
        assert_ne!(socket_path_below(&home("a"), "turn-2", base.path(), uid).unwrap(), short);
        let fits = format!("/run/x/{NONCE}");
        assert_eq!(socket_path_below(&fits, "turn-1", base.path(), uid), socket_path(&fits, "turn-1"));
        assert_eq!(socket_path_below(&home("a"), "../x", base.path(), uid), None);
    }

    #[test]
    fn a_short_socket_folder_that_is_not_only_this_accounts_is_refused() {
        // SAFETY: `geteuid` has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let base = tempfile::Builder::new().prefix("rb").tempdir_in("/tmp").unwrap();
        mode(base.path(), 0o700);
        let long = format!("/{}/{NONCE}", "a".repeat(120));
        let path = |uid: u32| socket_path_below(&long, "turn-1", base.path(), uid);
        let folder = |uid: u32| base.path().join(format!("ragon-turns-{uid}"));
        // Made by somebody else: this account's folder stands where another account looks.
        std::fs::create_dir(folder(uid + 1)).unwrap();
        mode(&folder(uid + 1), 0o700);
        assert_eq!(path(uid + 1), None, "a foreign folder");
        // A link, even to a private folder of this account.
        let private = base.path().join("private");
        std::fs::create_dir(&private).unwrap();
        mode(&private, 0o700);
        std::os::unix::fs::symlink(&private, folder(uid)).unwrap();
        assert_eq!(path(uid), None, "a link");
        std::fs::remove_file(folder(uid)).unwrap();
        // A folder others can enter, and a base where others could swap the folder.
        std::fs::create_dir(folder(uid)).unwrap();
        mode(&folder(uid), 0o755);
        assert_eq!(path(uid), None, "an open folder");
        mode(&folder(uid), 0o700);
        assert!(path(uid).is_some());
        mode(base.path(), 0o777);
        assert_eq!(path(uid), None, "a base without the sticky bit");
        mode(base.path(), 0o1777);
        let expected = path(uid).expect("a sticky base is what /tmp is");
        assert_eq!(expected.parent(), Some(folder(uid).as_path()));
    }

    #[test]
    fn socket_path_refuses_any_identifier_that_could_pick_a_path() {
        let ok = format!("/run/x/{NONCE}");
        let path = socket_path(&ok, "turn-1_a").unwrap();
        assert_eq!(path.parent().unwrap(), Path::new("/run/x"));
        assert_eq!(path, socket_path(&ok, "turn-1_a").unwrap());
        assert_ne!(path, socket_path(&ok, "turn-2_a").unwrap());
        // A different channel nonce gives a different socket for the same turn.
        let other = "/run/x/ffffffffffffffffffffffff";
        assert_ne!(path, socket_path(other, "turn-1_a").unwrap());

        assert!(socket_path(NONCE, "t").is_none(), "relative channel");
        assert!(socket_path("/run/x/0123", "t").is_none(), "short nonce");
        assert!(
            socket_path("/run/x/0123456789abcdef0123456g", "t").is_none(),
            "non-hex nonce"
        );
        assert!(socket_path(&format!("/run/x/{NONCE}0"), "t").is_none());
        assert!(socket_path("/", "t").is_none(), "no file name");
        assert!(socket_path(&ok, "").is_none());
        assert!(socket_path(&ok, &"a".repeat(49)).is_none());
        assert!(socket_path(&ok, &"a".repeat(48)).is_some());
        for bad in ["../x", "a/b", "a.b", "a b", "tür", "a\0b"] {
            assert!(socket_path(&ok, bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn before_call_needs_a_channel_and_a_valid_turn_id() {
        let mut none = Session::new(None);
        let err = none.before_call(&params("t1")).err().unwrap();
        assert!(err.to_string().contains("live Codex turn"));

        let mut session = Session::new(Some(format!("/tmp/{NONCE}")));
        for bad in [json!({}), json!({"_meta": {}}), params("../x"), params("")] {
            let err = session.before_call(&bad).err().unwrap();
            assert!(err.to_string().contains("live Codex turn"), "{bad}");
        }
        // A valid id whose owner is not listening is a connection error, not a live turn.
        assert!(session.before_call(&params("t1")).is_err());
        assert!(session.active.is_empty());
    }

    #[test]
    fn the_host_closing_the_watch_ends_the_turn_and_runs_every_callback_once() {
        let owner = owner("t1", None);
        let mut session = Session::new(Some(owner.channel.clone()));
        let turn = session.before_call(&params("t1")).unwrap();
        assert_eq!(turn.id(), "t1");
        assert!(turn.is_active() && turn.check_live());
        // The same turn id reuses the subscription instead of opening another watch.
        let again = session.before_call(&params("t1")).unwrap();
        assert!(Arc::ptr_eq(&turn, &again));
        assert_eq!(
            owner.seen.lock().unwrap().iter().filter(|s| **s == WATCH).count(),
            1
        );

        let fired = Arc::new(AtomicUsize::new(0));
        for _ in 0..2 {
            let fired = Arc::clone(&fired);
            turn.on_end(move || {
                fired.fetch_add(1, Ordering::SeqCst);
            });
        }
        assert!(!turn.wait_for_end(Duration::from_millis(30)), "still live");
        owner.release();
        assert!(turn.wait_for_end(Duration::from_secs(5)));
        assert!(!turn.is_active() && !turn.check_live());
        // `end` publishes before the callbacks run: give the watcher thread a moment.
        for _ in 0..100 {
            if fired.load(Ordering::SeqCst) == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fired.load(Ordering::SeqCst), 2);

        // A callback registered after the end runs at once, on the caller's thread.
        let late = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&late);
        turn.on_end(move || flag.store(true, Ordering::SeqCst));
        assert!(late.load(Ordering::SeqCst));
        assert_eq!(fired.load(Ordering::SeqCst), 2, "no callback runs twice");
    }

    #[test]
    fn a_vanished_owner_socket_fails_check_live_and_ends_the_turn() {
        let owner = owner("t1", None);
        let mut session = Session::new(Some(owner.channel.clone()));
        let turn = session.before_call(&params("t1")).unwrap();
        let ended = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ended);
        turn.on_end(move || flag.store(true, Ordering::SeqCst));

        // The socket is gone but the watch connection has not shown EOF yet.
        std::fs::remove_file(socket_path(&owner.channel, "t1").unwrap()).unwrap();
        assert!(!turn.check_live());
        assert!(!turn.is_active());
        assert!(ended.load(Ordering::SeqCst), "callbacks ran inside check_live");
        // before_call drops the dead entry and refuses to authorise from the cache.
        assert!(session.before_call(&params("t1")).is_err());
        drop(owner.dir);
    }

    #[test]
    fn a_new_turn_is_refused_once_sixteen_are_live_and_a_ended_one_frees_a_slot() {
        let dir = tempfile::tempdir().unwrap();
        let channel = dir.path().join(NONCE).to_string_lossy().into_owned();
        let held = Arc::new(Mutex::new(Vec::new()));
        let mut session = Session::new(Some(channel.clone()));
        let mut turns = Vec::new();
        for n in 0..=MAX_ACTIVE_TURNS {
            let id = format!("turn-{n}");
            let listener = UnixListener::bind(socket_path(&channel, &id).unwrap()).unwrap();
            let held = Arc::clone(&held);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut signal = [0];
                    if stream.read_exact(&mut signal).is_ok() {
                        let _ = stream.write_all(&signal);
                        held.lock().unwrap().push((signal[0], stream));
                    }
                }
            });
            turns.push(id);
        }
        let mut live = Vec::new();
        for id in &turns[..MAX_ACTIVE_TURNS] {
            live.push(session.before_call(&params(id)).unwrap());
        }
        let err = session
            .before_call(&params(&turns[MAX_ACTIVE_TURNS]))
            .err()
            .unwrap();
        assert!(err.to_string().contains("too many live browser turns"));
        // An already-live turn is still served at the cap.
        assert!(session.before_call(&params(&turns[0])).is_ok());

        // Ending one turn (the host closes its watch) frees a slot.
        let mut guard = held.lock().unwrap();
        let at = guard.iter().position(|(s, _)| *s == WATCH).unwrap();
        let _ = guard.remove(at).1.shutdown(Shutdown::Both);
        drop(guard);
        // Which listener's stream was closed is not known; end whichever turn it was.
        std::thread::sleep(Duration::from_millis(200));
        let ended = live.iter().filter(|t| !t.is_active()).count();
        assert_eq!(ended, 1);
        assert!(session.before_call(&params(&turns[MAX_ACTIVE_TURNS])).is_ok());
    }

    #[test]
    fn the_interrupt_hook_signals_the_owner_and_tolerates_a_finished_turn() {
        let owner = owner("t1", None);
        let hook = |event: &str, turn: &str| {
            let body = json!({"hook_event_name": event, "turn_id": turn}).to_string();
            notify(&owner.channel, body.as_bytes())
        };
        hook("Interrupt", "t1").unwrap();
        assert_eq!(*owner.seen.lock().unwrap(), vec![INTERRUPT]);

        // No socket for this turn: it already ended or never had a managed browser.
        hook("Interrupt", "t2").unwrap();
        // Anything else is a hook misconfiguration and must surface.
        assert!(hook("Stop", "t1").is_err());
        assert!(hook("Interrupt", "../t1").is_err());
        assert!(notify(&owner.channel, &b"{}"[..]).is_err());
        assert!(notify(&owner.channel, &b"not json"[..]).is_err());
        assert!(notify(&owner.channel, &b"{\"hook_event_name\":\"Interrupt\"}"[..]).is_err());
        assert_eq!(owner.seen.lock().unwrap().len(), 1, "bad hooks send nothing");
    }

    #[test]
    fn an_owner_that_acknowledges_the_wrong_signal_is_an_error() {
        let owner = owner("t1", Some(0xff));
        let body = br#"{"hook_event_name":"Interrupt","turn_id":"t1"}"#;
        let err = notify(&owner.channel, &body[..]).unwrap_err();
        assert!(err.to_string().contains("did not acknowledge"));
        let mut session = Session::new(Some(owner.channel.clone()));
        assert!(session.before_call(&params("t1")).is_err());
        assert!(session.active.is_empty(), "a refused watch is not cached");
    }
}

