//! The hand-over between `ragon browser pair` and `ragon browser serve` (BX1b/BX1c).
//!
//! The pairing process owns the live `ExtensionLink`: the user runs it, sees the code, pastes it
//! into the extension. The MCP server is a different process, started by the agent. They meet on
//! a Unix socket in a private directory (owner only, mode 0700, the socket 0600, checked on both
//! ends, no symlinks). The wire is one JSON line each way, the same closed command schema the
//! extension link uses (`Command::from_wire` re-validates on the pairing side), answers marked
//! untrusted as the link marks them. Dropping the pairing process removes the socket, which ends
//! the route: the server never reaches another browser in its place for a conversation that
//! used this one.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::ext_bridge::{Answer, Command, LinkError, valid_thread};
use crate::ext_tools::ExtTransport;

const MAX_LINE: usize = 2 * 1024 * 1024;
const MAX_CLIENTS: usize = 16;
const CLIENT_WAIT: Duration = Duration::from_secs(40);

pub fn broker_dir(home: &Path) -> PathBuf {
    home.join("browser").join("ext")
}

pub fn socket_path(home: &Path) -> PathBuf {
    broker_dir(home).join("link.sock")
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Open each component beneath the trusted home without following a link. The verified
/// directory handle anchors socket operations even if the directory is moved.
fn socket_directory(home: &Path, create: bool) -> io::Result<fs::File> {
    use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut fd = openat(CWD, home, flags, Mode::empty())?;
    for name in ["browser", "ext"] {
        if create {
            match mkdirat(&fd, name, Mode::RWXU) {
                Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(e.into()),
            }
        }
        fd = openat(&fd, name, flags, Mode::empty())?;
    }
    let dir = fs::File::from(fd);
    let meta = dir.metadata()?;
    if meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pairing directory is not private to this user"));
    }
    Ok(dir)
}

fn descriptor_path(fd: &impl std::os::fd::AsRawFd) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

fn check_socket(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pairing socket is not private to this user"));
    }
    Ok(())
}

fn read_line_bounded(reader: &mut BufReader<UnixStream>) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return if line.is_empty() { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
        }
        let (take, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        if take > MAX_LINE - line.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        line.extend_from_slice(&buf[..take]);
        reader.consume(take);
        if done {
            return String::from_utf8(line).map(Some).map_err(|_| io::ErrorKind::InvalidData.into());
        }
    }
}

/// The trust decision, kept apart from the OS calls so it can be tested. The peer must be this
/// user AND be proven the trusted server: `same_exe` is `Some(true)` only when the peer's
/// executable is this one, and `None` when the platform cannot say (the route stays closed).
fn peer_trusted(peer_uid: u32, own_uid: u32, same_exe: Option<bool>) -> bool {
    peer_uid == own_uid && same_exe == Some(true)
}

/// Whether the process on the other end of `stream` is this user's own `ragon` (the same
/// executable as this one). Any process of the same user can open the socket file; only the
/// server's own gates make a command safe, so a connection from anything else is dropped.
#[cfg(target_os = "linux")]
fn peer_is_ragon(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid for the call and sized as SO_PEERCRED expects.
    let rc = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut cred as *mut libc::ucred).cast(), &mut len) };
    if rc != 0 || cred.pid <= 0 {
        return false;
    }
    let same = |a: &str, b: &str| match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    };
    peer_trusted(cred.uid, euid(), Some(same(&format!("/proc/{}/exe", cred.pid), "/proc/self/exe")))
}

type PeerVerifier = fn(&UnixStream) -> bool;

fn native_verifier() -> Option<PeerVerifier> {
    #[cfg(target_os = "linux")]
    { Some(peer_is_ragon) }
    #[cfg(target_os = "macos")]
    { None }
}

const NO_VERIFIER: &str = "extension pairing requires authenticated broker peers on this platform";

#[cfg(target_os = "linux")]
fn socket_handle(path: &Path) -> io::Result<fs::File> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    let file = fs::File::from(openat(CWD, path, OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.file_type().is_socket() || meta.uid() != euid() {
        return Err(io::Error::other("pairing socket was replaced"));
    }
    Ok(file)
}

#[cfg(target_os = "macos")]
fn socket_handle(_path: &Path) -> io::Result<fs::File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, NO_VERIFIER))
}

/// The pairing side: listens on the socket and relays validated commands to the link.
pub struct Broker {
    verify_peer: PeerVerifier,
    listener: UnixListener,
    directory: fs::File,
    socket: fs::File,
}

impl Broker {
    /// Binds the socket. Refuses while another pairing process answers on it; removes a dead
    /// socket of this user's.
    pub fn bind(home: &Path) -> io::Result<Self> {
        Self::bind_with(home, native_verifier())
    }

    fn bind_with(home: &Path, verifier: Option<PeerVerifier>) -> io::Result<Self> {
        let verify_peer = verifier.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, NO_VERIFIER))?;
        let directory = socket_directory(home, true)?;
        use rustix::fs::{FlockOperation, flock};
        if let Err(e) = flock(&directory, FlockOperation::NonBlockingLockExclusive) {
            return if e == rustix::io::Errno::WOULDBLOCK {
                Err(io::Error::new(io::ErrorKind::AddrInUse, "another pairing process holds the directory"))
            } else { Err(e.into()) };
        }
        let path = descriptor_path(&directory).join("link.sock");
        if fs::symlink_metadata(&path).is_ok() {
            check_socket(&path)?;
            match UnixStream::connect(&path) {
                Ok(_) => return Err(io::Error::new(io::ErrorKind::AddrInUse, "another pairing process is running")),
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(&path)?,
                Err(e) => return Err(e),
            }
        }
        let listener = UnixListener::bind(&path)?;
        let socket = socket_handle(&path)?;
        fs::set_permissions(descriptor_path(&socket), fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self { verify_peer, listener, directory, socket })
    }

    /// Serves clients, each on its own thread, until the link closes or `stop` says so. Requests
    /// reach the link one at a time.
    pub fn serve(&self, link: &mut dyn ExtTransport, stop: &(dyn Fn() -> bool + Sync)) -> io::Result<()> {
        self.serve_with(link, stop, &peer_is_ragon)
    }

    /// `serve` with the peer check named. Production passes `peer_is_ragon`; the transport tests
    /// pass a stand-in so they hold on every platform, and the authentication has its own tests.
    pub(crate) fn serve_with(&self, link: &mut dyn ExtTransport, stop: &(dyn Fn() -> bool + Sync), peer_ok: &(dyn Fn(&UnixStream) -> bool + Sync)) -> io::Result<()> {
        let link = Mutex::new(link);
        let slots = std::sync::atomic::AtomicUsize::new(0);
        let alive = || !stop() && link.lock().unwrap_or_else(|p| p.into_inner()).is_open();
        std::thread::scope(|scope| {
            while alive() {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false)?;
                        if !(self.verify_peer)(&stream) {
                            continue; // dropped: not this user's ragon
                        }
                        use std::sync::atomic::Ordering;
                        if slots.fetch_add(1, Ordering::Relaxed) >= MAX_CLIENTS {
                            slots.fetch_sub(1, Ordering::Relaxed);
                            continue;
                        }
                        scope.spawn(|| {
                            let _ = Self::client(stream, &link, &alive);
                            slots.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(25)),
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })
    }

    fn client(stream: UnixStream, link: &Mutex<&mut dyn ExtTransport>, alive: &(dyn Fn() -> bool + Sync)) -> io::Result<()> {
        let idle = Duration::from_millis(200);
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        stream.set_read_timeout(Some(idle))?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        loop {
            match reader.fill_buf() {
                Ok(b) if b.is_empty() => return Ok(()),
                Ok(_) => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if alive() {
                        continue;
                    }
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
            // a request has started: give the rest of the line time to arrive
            reader.get_ref().set_read_timeout(Some(Duration::from_secs(30)))?;
            let line = read_line_bounded(&mut reader)?;
            reader.get_ref().set_read_timeout(Some(idle))?;
            let Some(line) = line else { return Ok(()) };
            let reply = Self::relay(&line, &mut **link.lock().unwrap_or_else(|p| p.into_inner()));
            writer.write_all(reply.to_string().as_bytes())?;
            writer.write_all(b"\n")?;
        }
    }

    fn relay(line: &str, link: &mut dyn ExtTransport) -> Value {
        let bad = |why: &str| json!({"ok": false, "kind": "bad", "error": why});
        let Ok(request) = serde_json::from_str::<Value>(line) else {
            return bad("not json");
        };
        let (Some(thread), Some(cmd), Some(args)) =
            (request.get("thread").and_then(Value::as_str), request.get("cmd").and_then(Value::as_str), request.get("args"))
        else {
            return bad("missing field");
        };
        if request.as_object().is_none_or(|o| o.len() != 3) {
            return bad("unknown field");
        }
        if !valid_thread(thread) {
            return bad("bad thread id");
        }
        let command = match Command::from_wire(cmd, args) {
            Ok(c) => c,
            Err(LinkError::BadCommand(why)) => return bad(why),
            Err(_) => return bad("bad command"),
        };
        let result = link.call(thread, &command, Instant::now() + Duration::from_secs(30));
        let events = link.take_events();
        match result {
            Ok(a) => json!({"ok": true, "result": a.result, "untrusted": a.untrusted, "events": events}),
            Err(LinkError::Refused(why)) => json!({"ok": false, "kind": "refused", "error": why, "events": events}),
            Err(LinkError::BadCommand(why)) => bad(why),
            Err(_) => json!({"ok": false, "kind": "closed", "error": "link closed", "events": events}),
        }
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        let path = descriptor_path(&self.directory).join("link.sock");
        if let (Ok(owned), Ok(current)) = (self.socket.metadata(), fs::symlink_metadata(&path))
            && owned.dev() == current.dev() && owned.ino() == current.ino()
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// Why the server could not reach a pairing process.
#[derive(Debug)]
pub enum Reach {
    /// No pairing socket: the user has not run `ragon browser pair`.
    Absent,
    /// A socket file is left but nobody answers (the pairing process ended).
    Stale,
    /// The directory or the socket is not private to this user; never used.
    Unsafe(&'static str),
}

/// The serving side's transport: one connection to the pairing process.
pub struct BrokerClient {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    events: VecDeque<Value>,
    open: bool,
}

impl BrokerClient {
    pub fn connect(home: &Path) -> Result<Self, Reach> {
        let Some(verify_peer) = native_verifier() else { return Err(Reach::Absent) };
        let dir = match socket_directory(home, false) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Reach::Absent),
            Err(_) => return Err(Reach::Unsafe("the pairing directory is not private to this user")),
        };
        let path = descriptor_path(&dir).join("link.sock");
        match check_socket(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Reach::Absent),
            Err(_) => return Err(Reach::Unsafe("the pairing socket is not private to this user")),
        }
        let stream = UnixStream::connect(&path).map_err(|_| Reach::Stale)?;
        if !verify_peer(&stream) { return Err(Reach::Unsafe("unverified pairing process")); }
        stream.set_read_timeout(Some(CLIENT_WAIT)).map_err(|_| Reach::Stale)?;
        stream.set_write_timeout(Some(Duration::from_secs(10))).map_err(|_| Reach::Stale)?;
        let reader = BufReader::new(stream.try_clone().map_err(|_| Reach::Stale)?);
        Ok(Self { writer: stream, reader, events: VecDeque::new(), open: true })
    }

    fn shut(&mut self, why: &'static str) -> LinkError {
        self.open = false;
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
        LinkError::Closed(why)
    }
}

impl ExtTransport for BrokerClient {
    fn call(&mut self, thread: &str, command: &Command, _deadline: Instant) -> Result<Answer, LinkError> {
        if !self.open {
            return Err(LinkError::Closed("link is closed"));
        }
        let (name, args) = command.to_wire()?;
        let line = json!({"thread": thread, "cmd": name, "args": args}).to_string();
        if self.writer.write_all(line.as_bytes()).and_then(|_| self.writer.write_all(b"\n")).is_err() {
            return Err(self.shut("pairing process gone"));
        }
        let reply = match read_line_bounded(&mut self.reader) {
            Ok(Some(l)) => l,
            _ => return Err(self.shut("pairing process gone")),
        };
        let Ok(v) = serde_json::from_str::<Value>(&reply) else {
            return Err(self.shut("bad reply"));
        };
        if let Some(events) = v.get("events").and_then(Value::as_array) {
            if events.len() > 64 - self.events.len() {
                return Err(self.shut("too many extension events"));
            }
            self.events.extend(events.iter().cloned());
        }
        match v.get("ok").and_then(Value::as_bool) {
            Some(true) => Ok(Answer {
                result: v.get("result").cloned().unwrap_or(Value::Null),
                untrusted: v.get("untrusted").and_then(Value::as_bool) == Some(true),
            }),
            Some(false) => match v.get("kind").and_then(Value::as_str) {
                Some("refused") => Err(LinkError::Refused(v.get("error").and_then(Value::as_str).unwrap_or("refused").chars().take(300).collect())),
                Some("bad") => Err(LinkError::BadCommand("the pairing process refused the command")),
                _ => Err(self.shut("link closed")),
            },
            None => Err(self.shut("bad reply")),
        }
    }

    fn take_events(&mut self) -> Vec<Value> {
        self.events.drain(..).collect()
    }

    fn is_open(&self) -> bool {
        self.open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext_tools::tests::{Fake, page};
    use std::os::unix::fs::symlink;

    type Served = (std::thread::JoinHandle<()>, std::sync::Arc<std::sync::atomic::AtomicBool>);

    /// The transport under test: any peer is let in, so these tests hold on every platform.
    fn serve_in_thread(home: &Path, fake: Fake) -> Served {
        serve_checked(home, fake, false)
    }

    /// The production peer authentication (`Broker::serve`), whatever the platform decides.
    fn serve_authenticated(home: &Path, fake: Fake) -> Served {
        serve_checked(home, fake, true)
    }

    fn serve_checked(home: &Path, fake: Fake, production_auth: bool) -> Served {
        let broker = Broker::bind(home).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut fake = fake;
            let stop = || stop2.load(std::sync::atomic::Ordering::SeqCst);
            if production_auth {
                broker.serve(&mut fake, &stop).unwrap();
            } else {
                broker.serve_with(&mut fake, &stop, &|_| true).unwrap();
            }
        });
        (handle, stop)
    }

    fn raw(home: &Path, line: &str) -> Value {
        let mut s = UnixStream::connect(socket_path(home)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(line.as_bytes()).unwrap();
        s.write_all(b"\n").unwrap();
        let mut r = BufReader::new(s);
        let mut reply = String::new();
        r.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    #[test]
    fn same_user_without_an_executable_verifier_cannot_start_the_relay() {
        let home = tempfile::tempdir().unwrap();
        let err = Broker::bind_with(home.path(), None).err().expect("a user ID alone cannot authenticate a client");
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        assert!(!socket_path(home.path()).exists());
        assert!(!broker_dir(home.path()).exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_never_exposes_a_uid_only_relay() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(Broker::bind(home.path()).err().unwrap().kind(), io::ErrorKind::Unsupported);
        assert!(!socket_path(home.path()).exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn excess_clients_get_no_reply_or_link_command() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let (served, stop) = serve_in_thread(home.path(), fake.clone());
        let mut clients = Vec::new();
        for _ in 0..MAX_CLIENTS {
            let mut client = BrokerClient::connect(home.path()).unwrap();
            client.call("t1", &Command::Tabs, Instant::now()).unwrap();
            clients.push(client);
        }
        let mut extra = BrokerClient::connect(home.path()).unwrap();
        assert!(extra.call("t1", &Command::Tabs, Instant::now()).is_err());
        assert_eq!(fake.log().len(), MAX_CLIENTS);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(clients);
        served.join().unwrap();
    }

    #[test]
    fn oversized_broker_line_is_rejected_across_buffer_boundaries() {
        let (mut tx, rx) = UnixStream::pair().unwrap();
        let sender = std::thread::spawn(move || {
            let _ = tx.write_all(&vec![b'x'; MAX_LINE + 1]);
        });
        let mut reader = BufReader::with_capacity(257, rx);
        assert_eq!(read_line_bounded(&mut reader).unwrap_err().kind(), io::ErrorKind::InvalidData);
        drop(reader);
        sender.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_oversized_broker_event_batch_cannot_deliver_a_tab_list() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        fake.0.lock().unwrap().events = vec![json!({"event": "window_closed"}); 65];
        let (served, stop) = serve_in_thread(home.path(), fake);
        let mut client = BrokerClient::connect(home.path()).unwrap();
        assert!(client.call("t1", &Command::Tabs, Instant::now()).is_err());
        assert!(!client.is_open());
        assert!(client.take_events().is_empty());
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        served.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_directory_and_the_socket_are_private_to_the_user() {
        let home = tempfile::tempdir().unwrap();
        let b = Broker::bind(home.path()).unwrap();
        let dir = fs::metadata(broker_dir(home.path())).unwrap();
        let sock = fs::metadata(socket_path(home.path())).unwrap();
        assert_eq!(dir.mode() & 0o777, 0o700);
        assert_eq!(sock.mode() & 0o777, 0o600);
        drop(b);
        assert!(fs::symlink_metadata(socket_path(home.path())).is_err(), "dropping removes the socket");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_second_pairing_is_refused_while_the_first_answers_and_a_dead_socket_is_replaced() {
        let home = tempfile::tempdir().unwrap();
        let first = Broker::bind(home.path()).unwrap();
        let e = Broker::bind(home.path()).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
        drop(first);
        // a socket file with no listener: what a killed pairing process leaves behind
        let path = socket_path(home.path());
        drop(UnixListener::bind(&path).unwrap());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(BrokerClient::connect(home.path()), Err(Reach::Stale)));
        Broker::bind(home.path()).expect("a stale socket of this user is replaced");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn no_socket_means_absent_and_an_open_directory_or_a_link_is_never_used() {
        let home = tempfile::tempdir().unwrap();
        assert!(matches!(BrokerClient::connect(home.path()), Err(Reach::Absent)));
        let b = Broker::bind(home.path()).unwrap();
        fs::set_permissions(broker_dir(home.path()), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(BrokerClient::connect(home.path()), Err(Reach::Unsafe(_))));
        assert!(Broker::bind(home.path()).is_err());
        fs::set_permissions(broker_dir(home.path()), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(socket_path(home.path()), fs::Permissions::from_mode(0o666)).unwrap();
        assert!(matches!(BrokerClient::connect(home.path()), Err(Reach::Unsafe(_))));
        drop(b);
        // a symbolic link in the socket's place
        let target = home.path().join("elsewhere.sock");
        let _l = UnixListener::bind(&target).unwrap();
        fs::create_dir_all(broker_dir(home.path())).unwrap();
        fs::set_permissions(broker_dir(home.path()), fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&target, socket_path(home.path())).unwrap();
        assert!(matches!(BrokerClient::connect(home.path()), Err(Reach::Unsafe(_))));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn broker_creation_refuses_a_redirected_parent_and_drop_preserves_a_replaced_entry() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let browser = home.path().join("browser");
        symlink(other.path(), &browser).unwrap();
        assert!(Broker::bind(home.path()).is_err());
        assert!(!other.path().join("ext").exists());
        fs::remove_file(&browser).unwrap();
        let broker = Broker::bind(home.path()).unwrap();
        let path = socket_path(home.path());
        fs::rename(&path, path.with_extension("old")).unwrap();
        fs::write(&path, b"preserve").unwrap();
        drop(broker);
        assert_eq!(fs::read(path).unwrap(), b"preserve");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn commands_cross_the_socket_and_answers_keep_their_untrusted_mark() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default().with_page(page("https://a.example/", "A", "t", &[]));
        let (handle, stop) = serve_in_thread(home.path(), fake.clone());
        let mut client = BrokerClient::connect(home.path()).unwrap();
        let a = client.call("thr-1", &Command::OpenScope { url: Some("https://a.example/".into()) }, Instant::now()).unwrap();
        assert!(!a.untrusted);
        let tab = a.result["tabs"][0].as_u64().unwrap();
        let s = client.call("thr-1", &Command::Snapshot { tab }, Instant::now()).unwrap();
        assert!(s.untrusted && s.result["title"] == "A");
        assert_eq!(fake.log().len(), 2);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(client);
        handle.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_pairing_side_refuses_anything_outside_the_closed_schema() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let (handle, stop) = serve_in_thread(home.path(), fake.clone());
        for line in [
            "not json",
            r#"{"thread":"thr-1","cmd":"eval","args":{}}"#,
            r#"{"thread":"thr-1","cmd":"click","args":{"tab":1,"ref":"e1","x":1}}"#,
            r#"{"thread":"thr-1","cmd":"click","args":{"tab":1,"ref":"e1; rm"}}"#,
            r#"{"thread":"thr-1","cmd":"navigate","args":{"tab":1,"url":"file:///etc/passwd"}}"#,
            r#"{"thread":"thr-1","cmd":"navigate","args":{"tab":1,"url":"javascript:1"}}"#,
            r#"{"thread":"thr-1","cmd":"tabs","args":{},"extra":true}"#,
            r#"{"cmd":"tabs","args":{}}"#,
            r#"{"thread":"../x","cmd":"tabs","args":{}}"#,
        ] {
            let v = raw(home.path(), line);
            assert_eq!(v["ok"], false, "{line}: {v}");
        }
        assert!(fake.log().is_empty(), "nothing reached the link: {:?}", fake.log());
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        handle.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn two_servers_share_one_link_and_stop_ends_the_relay_with_clients_connected() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let (handle, stop) = serve_in_thread(home.path(), fake.clone());
        let mut a = BrokerClient::connect(home.path()).unwrap();
        let mut b = BrokerClient::connect(home.path()).unwrap();
        a.call("thr-a", &Command::Tabs, Instant::now()).unwrap();
        b.call("thr-b", &Command::Tabs, Instant::now()).unwrap();
        a.call("thr-a", &Command::Tabs, Instant::now()).unwrap();
        assert_eq!(fake.log().len(), 3);
        let started = Instant::now();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        handle.join().unwrap(); // both clients are still connected
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(b.call("thr-b", &Command::Tabs, Instant::now()).is_err(), "the relay is gone");
        assert!(!b.is_open());
    }

    /// Another program of the same user (here a shell and python) can open the socket file but
    /// is dropped before it can send a command.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_is_not_ragon_gets_nothing_through() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let (handle, stop) = serve_authenticated(home.path(), fake.clone());
        let script = "import socket,sys\ns=socket.socket(socket.AF_UNIX)\ns.connect(sys.argv[1])\ns.settimeout(3)\ntry:\n    s.sendall(b'{\"thread\":\"thr-1\",\"cmd\":\"tabs\",\"args\":{}}\\n')\n    print(len(s.recv(100)))\nexcept Exception:\n    print(0)\n";
        let out = std::process::Command::new("python3").arg("-c").arg(script).arg(socket_path(home.path())).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0", "{out:?}");
        assert!(fake.log().is_empty());
        // this process is the same executable, so it is served
        let mut own = BrokerClient::connect(home.path()).unwrap();
        own.call("thr-1", &Command::Tabs, Instant::now()).unwrap();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        handle.join().unwrap();
    }

    #[test]
    fn a_wire_command_round_trips_and_a_bad_one_does_not() {
        for c in [
            Command::OpenScope { url: None },
            Command::OpenScope { url: Some("https://a.example/".into()) },
            Command::CloseScope,
            Command::Tabs,
            Command::OpenTab { url: "about:blank".into() },
            Command::CloseTab { tab: 3 },
            Command::Navigate { tab: 3, url: "https://a.example/x".into() },
            Command::Snapshot { tab: 3 },
            Command::Click { tab: 3, element: "e12".into() },
            Command::Type { tab: 3, element: "e12".into(), text: "hi".into() },
        ] {
            let (n, a) = c.to_wire().unwrap();
            assert_eq!(Command::from_wire(n, &a).unwrap(), c);
        }
        assert!(Command::from_wire("snapshot", &json!({"tab": "1"})).is_err());
        assert!(Command::from_wire("snapshot", &json!([])).is_err());
        assert!(Command::from_wire("type", &json!({"tab": 1, "ref": "e1"})).is_err());
    }

    #[test]
    fn a_same_user_peer_that_is_not_proven_the_server_is_denied() {
        assert!(peer_trusted(1000, 1000, Some(true)));
        assert!(!peer_trusted(1000, 1000, Some(false)), "same user, other program");
        assert!(!peer_trusted(1000, 1000, None), "same user, executable unknown (macOS today)");
        assert!(!peer_trusted(1001, 1000, Some(true)), "other user");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_same_user_other_program_gets_no_answer_from_the_broker() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let log = fake.clone();
        let (handle, stop) = serve_authenticated(home.path(), fake);
        // another executable of the same user connects and sends a valid command
        let sock = socket_path(home.path());
        let out = std::process::Command::new("python3")
            .args(["-c", "import socket,sys\ns=socket.socket(socket.AF_UNIX);s.settimeout(3);s.connect(sys.argv[1])\ns.sendall(b'{\"thread\":\"thr-1\",\"cmd\":\"tabs\",\"args\":{}}\\n')\ntry:\n print(repr(s.recv(100)))\nexcept Exception as e:\n print('none')"])
            .arg(&sock)
            .output();
        let Ok(out) = out else {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            handle.join().unwrap();
            panic!("python3 is needed for the wrong-client test");
        };
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(said.trim() == "b''" || said.trim() == "none", "the wrong client got {said}");
        assert!(log.log().is_empty(), "nothing reached the link");
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        handle.join().unwrap();
    }

    /// The production check against this very process, which is the same executable and user:
    /// Linux proves that and serves it; macOS cannot yet prove the peer and serves nobody.
    #[test]
    fn the_production_peer_check_serves_the_own_executable_only_where_it_can_prove_it() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let log = fake.clone();
        let (handle, stop) = serve_authenticated(home.path(), fake);
        let mut own = BrokerClient::connect(home.path()).unwrap();
        let answer = own.call("thr-1", &Command::Tabs, Instant::now());
        if cfg!(target_os = "linux") {
            answer.expect("the same executable is served on Linux");
            assert_eq!(log.log().len(), 1);
        } else {
            assert!(answer.is_err(), "no peer is proven the server on this platform: denied");
            assert!(log.log().is_empty(), "nothing reached the link");
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(own);
        handle.join().unwrap();
    }
}
