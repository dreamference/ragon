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

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, TryLockError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::ext_bridge::{Answer, Command, LinkError, valid_thread};
use crate::ext_tools::ExtTransport;

const MAX_LINE: usize = 2 * 1024 * 1024;
const CLIENT_WAIT: Duration = Duration::from_secs(40);
/// How long a server waits to hear whether the extension has connected.
const READY_WAIT: Duration = Duration::from_secs(5);
/// The question a server asks first, before a conversation picks this route.
const READY: &str = r#"{"ready":true}"#;
/// How many conversations one pairing serves at a time.
const MAX_THREADS: usize = 64;
const TOO_MANY: &str = "this pairing already serves 64 conversations, the most it can. End one \
    (close its Ragon session), or start `ragon browser pair` again";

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

/// The directory must be ours, not a link, and closed to everyone else.
fn check_dir(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the pairing directory is not private to this user",
        ));
    }
    Ok(())
}

fn check_socket(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the pairing socket is not private to this user",
        ));
    }
    Ok(())
}

fn read_line_bounded(reader: &mut BufReader<UnixStream>) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        let (take, done) = match buf.iter().position(|b| *b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        line.extend_from_slice(&buf[..take]);
        reader.consume(take);
        if line.len() > MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
        }
        if done {
            return String::from_utf8(line)
                .map(Some)
                .map_err(|_| io::ErrorKind::InvalidData.into());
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
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid for the call and sized as SO_PEERCRED expects.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 || cred.pid <= 0 {
        return false;
    }
    let same = |a: &str, b: &str| match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    };
    peer_trusted(
        cred.uid,
        euid(),
        Some(same(&format!("/proc/{}/exe", cred.pid), "/proc/self/exe")),
    )
}

/// macOS: only the peer's user can be read here, which does not show that the peer is the trusted
/// server, so the route stays closed there until the peer's executable is authenticated (a later
/// row on the Mac box: audit token and code signature).
#[cfg(target_os = "macos")]
fn peer_is_ragon(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let (mut uid, mut gid): (libc::uid_t, libc::gid_t) = (0, 0);
    // SAFETY: both out-pointers are valid for the call.
    let ok = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) == 0 };
    ok && peer_trusted(uid, euid(), None)
}

fn pairing_in_use() -> io::Error {
    io::Error::new(io::ErrorKind::AddrInUse, "another `ragon browser pair` is running")
}

/// The pairing side: listens on the socket and relays validated commands to the link.
pub struct Broker {
    listener: UnixListener,
    path: PathBuf,
    _lock: fs::File,
}

impl Broker {
    /// Binds the socket. Refuses while another pairing process answers on it; removes a dead
    /// socket of this user's.
    pub fn bind(home: &Path) -> io::Result<Self> {
        // Every server of every conversation holds a connection here, two files each, and an
        // accept that finds none left ends the pairing.
        crate::turn::ensure_macos_fd_headroom();
        let dir = broker_dir(home);
        if let Some(parent) = dir.parent() {
            // Private from the start: the saved site rules live here too, and they are not read
            // from a folder others can write to.
            fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
        }
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        check_dir(&dir)?;
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join("link.lock"))?;
        let meta = lock.metadata()?;
        if !meta.is_file() || meta.uid() != euid() || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the pairing lock is not private to this user"));
        }
        lock.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => pairing_in_use(),
            fs::TryLockError::Error(error) => error,
        })?;
        let path = socket_path(home);
        if fs::symlink_metadata(&path).is_ok() {
            check_socket(&path)?;
            if UnixStream::connect(&path).is_ok() {
                return Err(pairing_in_use());
            }
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener, path, _lock: lock })
    }

    /// Tells every server that asks that the extension has not connected yet, until `done`: the
    /// socket exists from the start of `ragon browser pair`, the browser only once the code is
    /// pasted.
    pub fn answer_waiting(&self, done: &(dyn Fn() -> bool + Sync)) {
        self.answer_waiting_with(done, &peer_is_ragon);
    }

    fn answer_waiting_with(
        &self,
        done: &(dyn Fn() -> bool + Sync),
        peer_ok: &(dyn Fn(&UnixStream) -> bool + Sync),
    ) {
        while !done() {
            let Ok((stream, _)) = self.listener.accept() else {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            };
            if peer_ok(&stream) {
                let _ = Self::say_waiting(stream);
            }
        }
    }

    fn say_waiting(mut stream: UnixStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(1)))?;
        stream.set_write_timeout(Some(Duration::from_secs(1)))?;
        read_line_bounded(&mut BufReader::new(stream.try_clone()?))?;
        writeln!(stream, "{}", json!({"paired": false}))
    }

    /// Serves clients, each on its own thread, until the link closes or `stop` says so. Requests
    /// reach the link one at a time.
    pub fn serve(
        &self,
        link: &mut dyn ExtTransport,
        stop: &(dyn Fn() -> bool + Sync),
        thread_allowed: &(dyn Fn(&str) -> bool + Sync),
    ) -> io::Result<()> {
        self.serve_with_policy(link, stop, &peer_is_ragon, thread_allowed)
    }

    /// `serve` with the peer check named. Production passes `peer_is_ragon`; the transport tests
    /// pass a stand-in so they hold on every platform, and the authentication has its own tests.
    pub(crate) fn serve_with(
        &self,
        link: &mut dyn ExtTransport,
        stop: &(dyn Fn() -> bool + Sync),
        peer_ok: &(dyn Fn(&UnixStream) -> bool + Sync),
    ) -> io::Result<()> {
        self.serve_with_policy(link, stop, peer_ok, &|_| true)
    }

    fn serve_with_policy(
        &self,
        link: &mut dyn ExtTransport,
        stop: &(dyn Fn() -> bool + Sync),
        peer_ok: &(dyn Fn(&UnixStream) -> bool + Sync),
        thread_allowed: &(dyn Fn(&str) -> bool + Sync),
    ) -> io::Result<()> {
        let link = Mutex::new(link);
        // Each conversation with the number of connections that use it. One with none left makes
        // room for a new one, so a pairing left open for long keeps serving; until then the air
        // gap of an ended conversation still ends the pairing.
        let threads = Mutex::new(BTreeMap::<String, usize>::new());
        let revoked = AtomicBool::new(false);
        let allowed = |thread: &str, mine: &mut BTreeSet<String>| {
            let mut seen = threads.lock().unwrap_or_else(|p| p.into_inner());
            if !mine.contains(thread) {
                if seen.len() >= MAX_THREADS && !seen.contains_key(thread) {
                    let ended = seen.iter().find(|(_, users)| **users == 0);
                    let Some(ended) = ended.map(|(id, _)| id.clone()) else {
                        return Admission::Full;
                    };
                    seen.remove(&ended);
                }
                *seen.entry(thread.to_owned()).or_default() += 1;
                mine.insert(thread.to_owned());
            }
            if !thread_allowed(thread) {
                revoked.store(true, Ordering::SeqCst);
            }
            if stop() || revoked.load(Ordering::SeqCst) {
                Admission::Ended
            } else {
                Admission::Served
            }
        };
        let disconnected = |mine: BTreeSet<String>| {
            let users_left = || threads.lock().unwrap_or_else(|p| p.into_inner());
            let mut ended = Vec::new();
            {
                let mut seen = users_left();
                for thread in mine {
                    if let Some(users) = seen.get_mut(&thread) {
                        *users -= 1;
                        if *users == 0 {
                            ended.push(thread);
                        }
                    }
                }
            }
            // At a session's end its window closes (spec 5.2). A pairing that ends itself takes
            // its windows with it.
            if ended.is_empty() || stop() || revoked.load(Ordering::SeqCst) {
                return;
            }
            let mut link = link.lock().unwrap_or_else(|p| p.into_inner());
            for thread in ended {
                // A server of the conversation may have come back meanwhile. No entry means it
                // ended and a new conversation took its place, so its window is still to close.
                if users_left().get(&thread).is_some_and(|users| *users > 0) {
                    continue;
                }
                // A conversation that never opened a window is refused, which changes nothing.
                let _ = link.call(&thread, &Command::CloseScope, Instant::now() + Duration::from_secs(30));
            }
        };
        let alive = || {
            if threads
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .keys()
                .any(|id| !thread_allowed(id))
            {
                revoked.store(true, Ordering::SeqCst);
            }
            !stop()
                && !revoked.load(Ordering::SeqCst)
                // A link in use by a call counts as open; waiting for it here would keep a new
                // server waiting for as long as that call takes.
                && match link.try_lock() {
                    Ok(link) => link.is_open(),
                    Err(TryLockError::Poisoned(link)) => link.into_inner().is_open(),
                    Err(TryLockError::WouldBlock) => true,
                }
        };
        std::thread::scope(|scope| {
            while alive() {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false)?;
                        if !peer_ok(&stream) {
                            continue; // dropped: not this user's ragon
                        }
                        scope.spawn(|| {
                            let mut mine = BTreeSet::new();
                            let _ = Self::client(stream, &link, &alive, &mut |thread| {
                                allowed(thread, &mut mine)
                            });
                            disconnected(mine);
                        });
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(25))
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })
    }

    fn client(
        stream: UnixStream,
        link: &Mutex<&mut dyn ExtTransport>,
        alive: &(dyn Fn() -> bool + Sync),
        allowed: &mut dyn FnMut(&str) -> Admission,
    ) -> io::Result<()> {
        let idle = Duration::from_millis(200);
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        stream.set_read_timeout(Some(idle))?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        loop {
            match reader.fill_buf() {
                Ok(b) if b.is_empty() => return Ok(()),
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if alive() {
                        continue;
                    }
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
            // a request has started: give the rest of the line time to arrive
            reader
                .get_ref()
                .set_read_timeout(Some(Duration::from_secs(30)))?;
            let line = read_line_bounded(&mut reader)?;
            reader.get_ref().set_read_timeout(Some(idle))?;
            let Some(line) = line else { return Ok(()) };
            if line.trim_end() == READY {
                writeln!(writer, "{}", json!({"paired": true}))?;
                continue;
            }
            let reply = Self::relay(
                &line,
                &mut **link.lock().unwrap_or_else(|p| p.into_inner()),
                allowed,
            );
            writer.write_all(reply.to_string().as_bytes())?;
            writer.write_all(b"\n")?;
        }
    }

    fn relay(line: &str, link: &mut dyn ExtTransport, allowed: &mut dyn FnMut(&str) -> Admission) -> Value {
        let bad = |why: &str| json!({"ok": false, "kind": "bad", "error": why});
        let Ok(request) = serde_json::from_str::<Value>(line) else {
            return bad("not json");
        };
        let (Some(thread), Some(cmd), Some(args)) = (
            request.get("thread").and_then(Value::as_str),
            request.get("cmd").and_then(Value::as_str),
            request.get("args"),
        ) else {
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
        match allowed(thread) {
            Admission::Served => {}
            Admission::Full => return json!({"ok": false, "kind": "full"}),
            Admission::Ended => {
                return json!({"ok": false, "kind": "closed", "error": "browser pairing is unavailable"});
            }
        }
        let result = link.call(thread, &command, Instant::now() + Duration::from_secs(30));
        let events = link.take_events();
        match result {
            Ok(a) => {
                json!({"ok": true, "result": a.result, "untrusted": a.untrusted, "events": events})
            }
            Err(LinkError::Refused(why)) => {
                json!({"ok": false, "kind": "refused", "error": why, "events": events})
            }
            Err(LinkError::BadCommand(why)) => bad(why),
            Err(_) => {
                json!({"ok": false, "kind": "closed", "error": "link closed", "events": events})
            }
        }
    }
}

/// Whether a conversation may use the link.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Admission {
    Served,
    /// The pairing serves as many conversations as it can; those go on.
    Full,
    /// The pairing ended or its conversation may no longer use it.
    Ended,
}

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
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
        let dir = broker_dir(home);
        let path = socket_path(home);
        if fs::symlink_metadata(&path).is_err() {
            return Err(Reach::Absent);
        }
        if check_dir(&dir).is_err() {
            return Err(Reach::Unsafe(
                "the pairing directory is not private to this user",
            ));
        }
        if check_socket(&path).is_err() {
            return Err(Reach::Unsafe(
                "the pairing socket is not private to this user",
            ));
        }
        let stream = UnixStream::connect(&path).map_err(|_| Reach::Stale)?;
        stream
            .set_read_timeout(Some(CLIENT_WAIT))
            .map_err(|_| Reach::Stale)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .map_err(|_| Reach::Stale)?;
        let reader = BufReader::new(stream.try_clone().map_err(|_| Reach::Stale)?);
        Ok(Self {
            writer: stream,
            reader,
            events: VecDeque::new(),
            open: true,
        })
    }

    /// Asks the pairing process whether the extension has connected: `false` while the code still
    /// waits to be pasted. An error is a process that said nothing.
    pub fn paired(&mut self) -> io::Result<bool> {
        let stream = self.writer.try_clone()?;
        stream.set_read_timeout(Some(READY_WAIT))?;
        writeln!(self.writer, "{READY}")?;
        let line = read_line_bounded(&mut self.reader)?.ok_or(io::ErrorKind::UnexpectedEof)?;
        stream.set_read_timeout(Some(CLIENT_WAIT))?;
        serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|reply| reply.get("paired").and_then(Value::as_bool))
            .ok_or_else(|| io::ErrorKind::InvalidData.into())
    }

    fn shut(&mut self, why: &'static str) -> LinkError {
        self.open = false;
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
        LinkError::Closed(why)
    }
}

impl ExtTransport for BrokerClient {
    fn call(
        &mut self,
        thread: &str,
        command: &Command,
        _deadline: Instant,
    ) -> Result<Answer, LinkError> {
        if !self.open {
            return Err(LinkError::Closed("link is closed"));
        }
        let (name, args) = command.to_wire()?;
        let line = json!({"thread": thread, "cmd": name, "args": args}).to_string();
        if self
            .writer
            .write_all(line.as_bytes())
            .and_then(|_| self.writer.write_all(b"\n"))
            .is_err()
        {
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
            for e in events.iter().take(64) {
                if self.events.len() < 64 {
                    self.events.push_back(e.clone());
                }
            }
        }
        match v.get("ok").and_then(Value::as_bool) {
            Some(true) => Ok(Answer {
                result: v.get("result").cloned().unwrap_or(Value::Null),
                untrusted: v.get("untrusted").and_then(Value::as_bool) == Some(true),
            }),
            Some(false) => match v.get("kind").and_then(Value::as_str) {
                Some("refused") => Err(LinkError::Refused(
                    v.get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("refused")
                        .chars()
                        .take(300)
                        .collect(),
                )),
                Some("bad") => Err(LinkError::BadCommand(
                    "the pairing process refused the command",
                )),
                Some("full") => Err(LinkError::BadCommand(TOO_MANY)),
                _ => Err(self.shut("link closed")),
            },
            None => Err(self.shut("bad reply")),
        }
    }

    fn take_events(&mut self) -> Vec<Value> {
        self.events.drain(..).collect()
    }

    fn is_open(&self) -> bool {
        if !self.open {
            return false;
        }
        let mut descriptor = libc::pollfd {
            fd: self.writer.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the single descriptor is valid while borrowed; a zero timeout never waits.
        let ready = unsafe { libc::poll(&mut descriptor, 1, 0) };
        ready != 1 || descriptor.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext_tools::tests::{Fake, page};
    use std::os::unix::fs::symlink;

    type Served = (
        std::thread::JoinHandle<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    );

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
                broker.serve(&mut fake, &stop, &|_| true).unwrap();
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
    fn only_one_pairing_recovers_a_stale_socket() {
        let home = tempfile::tempdir().unwrap();
        let dir = broker_dir(home.path());
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).unwrap();
        let path = socket_path(home.path());
        drop(UnixListener::bind(&path).unwrap());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        // Model another pairing between taking ownership and binding the new listener.
        let lock = fs::OpenOptions::new().write(true).create_new(true).mode(0o600)
            .open(dir.join("link.lock")).unwrap();
        lock.try_lock().unwrap();
        let error = Broker::bind(home.path()).err().expect("another pairing already owns recovery");
        assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
        assert!(path.exists(), "contender changed the socket path");
        drop(lock);

        let broker = Broker::bind(home.path()).unwrap();
        assert!(UnixStream::connect(&path).is_ok());
        drop(broker);
        assert!(!path.exists());
    }

    #[test]
    fn an_airgapped_conversation_ends_the_pairing_while_idle() {
        let home = tempfile::tempdir().unwrap();
        let broker = Broker::bind(home.path()).unwrap();
        let airgapped = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let (ended_tx, ended_rx) = std::sync::mpsc::channel();

        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut fake = Fake::default();
                broker
                    .serve_with_policy(
                        &mut fake,
                        &|| stop.load(Ordering::SeqCst),
                        &|_| true,
                        &|thread| thread != "thread-1" || !airgapped.load(Ordering::SeqCst),
                    )
                    .unwrap();
                ended_tx.send(()).unwrap();
            });

            let reply = raw(
                home.path(),
                r#"{"thread":"thread-1","cmd":"open_scope","args":{}}"#,
            );
            airgapped.store(true, Ordering::SeqCst);
            let ended = ended_rx.recv_timeout(Duration::from_secs(2));
            stop.store(true, Ordering::SeqCst);
            assert_eq!(reply["ok"], true);
            assert!(
                ended.is_ok(),
                "the pairing stayed open after the air gap went on"
            );
        });
    }

    /// The 65th conversation is told the limit, the 64 go on, and a conversation whose server
    /// closed makes room: a pairing left open for long keeps serving new ones.
    #[test]
    fn closed_conversations_make_room_and_one_too_many_is_told_the_limit() {
        let home = tempfile::tempdir().unwrap();
        let (handle, stop) = serve_in_thread(home.path(), Fake::default());
        let open = |thread: &str| {
            let mut client = BrokerClient::connect(home.path()).unwrap();
            let answer = client.call(thread, &Command::Tabs, Instant::now());
            (client, answer.map(drop))
        };
        // Two hundred conversations, one after the other.
        for n in 0..200 {
            let end = Instant::now() + Duration::from_secs(5);
            while let (_, Err(error)) = open(&format!("past-{n}")) {
                assert!(Instant::now() < end, "past-{n}: {error:?}");
            }
        }
        let end = Instant::now() + Duration::from_secs(5);
        let mut held = Vec::new();
        while held.len() < 64 {
            let (client, answer) = open(&format!("now-{}", held.len()));
            match answer {
                Ok(()) => held.push(client),
                Err(error) => assert!(Instant::now() < end, "{error:?}"),
            }
        }
        // A second connection of a conversation it knows is not another conversation.
        let (again, answer) = open("now-0");
        answer.unwrap();
        drop(again);
        let (mut extra, answer) = open("one-more");
        let error = answer.unwrap_err();
        assert!(matches!(error, LinkError::BadCommand(why) if why.contains("64 conversations")), "{error:?}");
        assert!(extra.is_open(), "the link did not end");
        for (n, client) in held.iter_mut().enumerate() {
            client.call(&format!("now-{n}"), &Command::Tabs, Instant::now()).unwrap();
        }
        held.pop();
        let end = Instant::now() + Duration::from_secs(5);
        while extra.call("one-more", &Command::Tabs, Instant::now()).is_err() {
            assert!(Instant::now() < end, "a closed conversation did not make room");
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::SeqCst);
        handle.join().unwrap();
    }

    #[test]
    fn the_directory_and_the_socket_are_private_to_the_user() {
        let home = tempfile::tempdir().unwrap();
        let b = Broker::bind(home.path()).unwrap();
        let dir = fs::metadata(broker_dir(home.path())).unwrap();
        let sock = fs::metadata(socket_path(home.path())).unwrap();
        assert_eq!(dir.mode() & 0o777, 0o700);
        assert_eq!(sock.mode() & 0o777, 0o600);
        drop(b);
        assert!(
            fs::symlink_metadata(socket_path(home.path())).is_err(),
            "dropping removes the socket"
        );
        let browser = fs::metadata(home.path().join("browser")).unwrap();
        assert_eq!(browser.mode() & 0o077, 0, "the folder of the saved site rules");
    }

    /// Creates a socket file at `path` without calling `listen`, so even if a concurrent `fork`
    /// on macOS inherits the descriptor before `FD_CLOEXEC` is set, nobody listens on it.
    fn bind_dead_socket(path: &Path) -> std::os::fd::OwnedFd {
        use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, bind, socket};
        let sock = socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
        bind(&sock, &SocketAddrUnix::new(path).unwrap()).unwrap();
        sock
    }

    #[test]
    fn a_second_pairing_is_refused_while_the_first_answers_and_a_dead_socket_is_replaced() {
        let home = tempfile::tempdir().unwrap();
        let first = Broker::bind(home.path()).unwrap();
        let e = Broker::bind(home.path()).err().unwrap();
        assert_eq!(e.kind(), io::ErrorKind::AddrInUse);
        drop(first);
        // a socket file with no listener: what a killed pairing process leaves behind
        let path = socket_path(home.path());
        drop(bind_dead_socket(&path));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            BrokerClient::connect(home.path()),
            Err(Reach::Stale)
        ));
        Broker::bind(home.path()).expect("a stale socket of this user is replaced");
    }

    #[test]
    fn a_dead_socket_inherited_across_a_fork_is_still_stale_and_replaced() {
        let home = tempfile::tempdir().unwrap();
        // Create the stale socket directly. A setup broker would hold a lock
        // that a concurrent fork could keep after dropping that broker.
        fs::DirBuilder::new().recursive(true).mode(0o700).create(broker_dir(home.path())).unwrap();
        let path = socket_path(home.path());
        let sock = bind_dead_socket(&path);
        let _inherited_by_concurrent_fork = sock.try_clone().unwrap();
        drop(sock);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            BrokerClient::connect(home.path()),
            Err(Reach::Stale)
        ));
        Broker::bind(home.path()).expect("a stale socket of this user is replaced");
    }

    #[test]
    fn no_socket_means_absent_and_an_open_directory_or_a_link_is_never_used() {
        let home = tempfile::tempdir().unwrap();
        assert!(matches!(
            BrokerClient::connect(home.path()),
            Err(Reach::Absent)
        ));
        let b = Broker::bind(home.path()).unwrap();
        fs::set_permissions(broker_dir(home.path()), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            BrokerClient::connect(home.path()),
            Err(Reach::Unsafe(_))
        ));
        assert!(Broker::bind(home.path()).is_err());
        fs::set_permissions(broker_dir(home.path()), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(socket_path(home.path()), fs::Permissions::from_mode(0o666)).unwrap();
        assert!(matches!(
            BrokerClient::connect(home.path()),
            Err(Reach::Unsafe(_))
        ));
        drop(b);
        // a symbolic link in the socket's place
        let target = home.path().join("elsewhere.sock");
        let _l = UnixListener::bind(&target).unwrap();
        fs::create_dir_all(broker_dir(home.path())).unwrap();
        fs::set_permissions(broker_dir(home.path()), fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&target, socket_path(home.path())).unwrap();
        assert!(matches!(
            BrokerClient::connect(home.path()),
            Err(Reach::Unsafe(_))
        ));
    }

    #[test]
    fn commands_cross_the_socket_and_answers_keep_their_untrusted_mark() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default().with_page(page("https://a.example/", "A", "t", &[]));
        let (handle, stop) = serve_in_thread(home.path(), fake.clone());
        let mut client = BrokerClient::connect(home.path()).unwrap();
        let a = client
            .call(
                "thr-1",
                &Command::OpenScope {
                    url: Some("https://a.example/".into()),
                },
                Instant::now(),
            )
            .unwrap();
        assert!(!a.untrusted);
        let tab = a.result["tabs"][0].as_u64().unwrap();
        let s = client
            .call("thr-1", &Command::Snapshot { tab }, Instant::now())
            .unwrap();
        assert!(s.untrusted && s.result["title"] == "A");
        assert_eq!(fake.log().len(), 2);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(client);
        handle.join().unwrap();
    }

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
        assert!(
            fake.log().is_empty(),
            "nothing reached the link: {:?}",
            fake.log()
        );
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        handle.join().unwrap();
    }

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
        assert!(
            b.call("thr-b", &Command::Tabs, Instant::now()).is_err(),
            "the relay is gone"
        );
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
        let out = std::process::Command::new("python3")
            .arg("-c")
            .arg(script)
            .arg(socket_path(home.path()))
            .output();
        if let Ok(out) = out {
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "0", "{out:?}");
            assert!(fake.log().is_empty());
        }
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
            Command::OpenScope {
                url: Some("https://a.example/".into()),
            },
            Command::CloseScope,
            Command::Tabs,
            Command::OpenTab {
                url: "about:blank".into(),
            },
            Command::CloseTab { tab: 3 },
            Command::Navigate {
                tab: 3,
                url: "https://a.example/x".into(),
            },
            Command::Snapshot { tab: 3 },
            Command::Click {
                tab: 3,
                element: "e12".into(),
            },
            Command::Type {
                tab: 3,
                element: "e12".into(),
                text: "hi".into(),
            },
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
        assert!(
            !peer_trusted(1000, 1000, Some(false)),
            "same user, other program"
        );
        assert!(
            !peer_trusted(1000, 1000, None),
            "same user, executable unknown (macOS today)"
        );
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
        assert!(
            said.trim() == "b''" || said.trim() == "none",
            "the wrong client got {said}"
        );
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
            assert!(
                answer.is_err(),
                "no peer is proven the server on this platform: denied"
            );
            assert!(log.log().is_empty(), "nothing reached the link");
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(own);
        handle.join().unwrap();
    }

    #[test]
    fn a_conversation_whose_server_ended_loses_its_window() {
        let home = tempfile::tempdir().unwrap();
        let fake = Fake::default();
        let (handle, stop) = serve_in_thread(home.path(), fake.clone());
        let connect = || BrokerClient::connect(home.path()).unwrap();
        let (mut a, mut b, mut c) = (connect(), connect(), connect());
        a.call("thr-a", &Command::OpenScope { url: None }, Instant::now()).unwrap();
        b.call("thr-b", &Command::OpenScope { url: None }, Instant::now()).unwrap();
        c.call("thr-b", &Command::Tabs, Instant::now()).unwrap();
        let closed = |expected: &[&str]| {
            let until = Instant::now() + Duration::from_secs(5);
            while fake.0.lock().unwrap().closed_windows.len() < expected.len() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(fake.0.lock().unwrap().closed_windows, expected);
        };
        // thr-b still has a server
        drop(b);
        drop(a);
        closed(&["thr-a"]);
        drop(c);
        closed(&["thr-a", "thr-b"]);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        handle.join().unwrap();
    }

    /// More servers than a low file limit holds, against a pairing process started under it. The
    /// limit is the whole process's, so the scenario runs in a child of its own.
    #[test]
    fn a_pairing_started_with_a_low_file_limit_still_serves_its_servers() {
        const CHILD: &str = "RAGON_TEST_LOW_FILE_LIMIT";
        // The child ends with this once every server was answered; a run of no tests ends with 0.
        const SERVED: i32 = 7;
        if std::env::var_os(CHILD).is_none() {
            let name = "ext_broker::tests::a_pairing_started_with_a_low_file_limit_still_serves_its_servers";
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(SERVED),
                "bug #6709: a pairing started with a low file limit ran out of files\n{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: `limit` is a valid rlimit buffer; only the soft limit of this child is lowered.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
            limit.rlim_cur = 64;
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
        }
        let home = tempfile::tempdir().unwrap();
        let (handle, stop) = serve_in_thread(home.path(), Fake::default());
        let servers: Vec<_> = (0..40)
            .map(|i| {
                let mut client = BrokerClient::connect(home.path()).unwrap();
                client.call(&format!("thr-{i}"), &Command::OpenScope { url: None }, Instant::now()).unwrap();
                client
            })
            .collect();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(servers);
        handle.join().unwrap();
        drop(home);
        std::process::exit(SERVED);
    }

    /// The connection of an ended conversation is stopped between counting it out and closing its
    /// window, and a new conversation takes its place in the full table meanwhile.
    #[test]
    fn an_evicted_conversation_still_loses_its_window() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc;
        // Both ends of a full table are in this process: more files than a Mac's default limit of 256.
        #[cfg(target_os = "macos")]
        crate::turn::ensure_macos_fd_headroom();
        let home = tempfile::tempdir().unwrap();
        let broker = Broker::bind(home.path()).unwrap();
        let fake = Fake::default();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (held_tx, held) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let (mut link, stop2) = (fake.clone(), stop.clone());
        let handle = std::thread::spawn(move || {
            // The thread that serves the watched conversation; its first `stop` call is the one
            // that admits its request, the second the one of its disconnect.
            let watched = Mutex::new(None);
            let calls = AtomicUsize::new(0);
            let released = Mutex::new(released);
            let allowed = |thread: &str| {
                if thread == "watched" {
                    watched.lock().unwrap().get_or_insert(std::thread::current().id());
                }
                true
            };
            let stop = || {
                if *watched.lock().unwrap() == Some(std::thread::current().id())
                    && calls.fetch_add(1, Ordering::SeqCst) == 1
                {
                    held_tx.send(()).unwrap();
                    let _ = released.lock().unwrap().recv_timeout(Duration::from_secs(20));
                }
                stop2.load(Ordering::SeqCst)
            };
            broker.serve_with_policy(&mut link, &stop, &|_| true, &allowed).unwrap();
        });
        let others: Vec<_> = (1..MAX_THREADS)
            .map(|n| {
                let mut client = BrokerClient::connect(home.path()).unwrap();
                client.call(&format!("other-{n}"), &Command::Tabs, Instant::now()).unwrap();
                client
            })
            .collect();
        // One request and nothing more: its connection ends as soon as it is answered.
        let mut last = UnixStream::connect(socket_path(home.path())).unwrap();
        let line = json!({"thread": "watched", "cmd": "open_scope", "args": Command::OpenScope { url: None }.to_wire().unwrap().1});
        writeln!(last, "{line}").unwrap();
        last.shutdown(std::net::Shutdown::Write).unwrap();
        held.recv_timeout(Duration::from_secs(10)).expect("the disconnect was not reached");
        let mut new = BrokerClient::connect(home.path()).unwrap();
        new.call("new", &Command::Tabs, Instant::now()).unwrap();
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let closed = || fake.0.lock().unwrap().closed_windows.clone();
        while closed().is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(closed(), ["watched"], "the evicted conversation's window was never closed");
        stop.store(true, Ordering::SeqCst);
        drop((others, new));
        handle.join().unwrap();
    }
}
