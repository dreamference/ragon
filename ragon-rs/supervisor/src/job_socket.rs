//! The supervisor's local Unix socket for node jobs (specs/DREAMFERENCE_MAC_NODE.md §4.5):
//! `ragon node serve-job` (started by sshd as the job user) hands requests over this socket to the
//! running supervisor instead of writing into the node's state folder itself. Only connections from
//! the configured job user's uid (or the supervisor's own uid when none is named) are served,
//! checked by peer credentials whatever the file's mode.
//!
//! Every request is one line (`submit`, `list`, `status`, `logs`, `fetched`, `cancel`); the answer
//! starts with `ok` or `error <percent-encoded reason>`, backed by the shared [`Store`].

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::job_cli;
use crate::job_exec;
use crate::jobs::{self, NodePolicy, OUTPUT_LOG, Store};
use crate::json::{self, Value};
pub use crate::line_word::{decode, encode};

/// The default socket file name inside the jobs folder.
pub const SOCKET_NAME: &str = "supervisor.sock";

/// Maximum unix domain socket path length with margin (`sun_path` is 104 bytes on macOS).
pub const MAX_SOCKET_PATH_LEN: usize = 100;

fn answer_error(reason: &str) -> Vec<u8> {
    format!("error {}\n", encode(reason)).into_bytes()
}

/// The installed daemon owns both the binding and the queue. A new primary
/// pairing establishes the SSH account's uid.
pub fn binding_path(state: &Path) -> PathBuf {
    crate::followed_primary::pin_path(state).with_file_name("paired-job-user")
}

fn bound_uid(state: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    let path = binding_path(state);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.uid() != current_uid() || meta.mode() & 0o077 != 0 { return None; }
    let binding = fs::read_to_string(path).ok()?;
    let (uid, saved_pin) = binding.split_once('\n')?;
    let pin = fs::read_to_string(crate::followed_primary::pin_path(state)).ok()?;
    if pin.is_empty() || pin != saved_pin { return None; }
    uid.parse().ok()
}

pub fn bind_uid(state: &Path, uid: u32) -> io::Result<()> {
    let pin = fs::read_to_string(crate::followed_primary::pin_path(state))?;
    if pin.is_empty() || bound_uid(state).is_some_and(|held| held != uid) {
        return Err(io::Error::other("the node is bound to another job user; unpair it first"));
    }
    crate::private_file::write(&binding_path(state), format!("{uid}\n{pin}").as_bytes())
}

/// Wakes the job runner as soon as a submission or cancel arrives on the socket.
#[derive(Default)]
pub struct Wake {
    state: Mutex<bool>,
    cvar: Condvar,
}

impl Wake {
    pub fn notify(&self) {
        let mut pending = self.state.lock().unwrap_or_else(|e| e.into_inner());
        *pending = true;
        self.cvar.notify_all();
    }

    /// Waits up to `timeout`; true when a [`Wake::notify`] came (before or during the wait).
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let mut pending = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !*pending {
            let (guard, _) = self.cvar.wait_timeout(pending, timeout).unwrap_or_else(|e| e.into_inner());
            pending = guard;
        }
        std::mem::take(&mut *pending)
    }
}

/// Serves the job store over a Unix domain socket.
pub struct SocketServer {
    pub store: Store,
    /// The only uid served on the socket; None serves the supervisor's own uid.
    pub job_uid: Option<u32>,
    pub installed_state: Option<PathBuf>,
    /// `xcode-select` checked before accepting a job; defaults to [`NodePolicy::default`]'s.
    pub xcode_select: Option<PathBuf>,
    pub wake: Arc<Wake>,
}

impl SocketServer {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            job_uid: None,
            installed_state: None,
            xcode_select: NodePolicy::default().xcode_select,
            wake: Arc::new(Wake::default()),
        }
    }

    /// Answers one request line (without its trailing newline).
    pub fn handle(&self, line: &str) -> Vec<u8> {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["submit", airgap, encoded] => self.submit(airgap, encoded),
            ["list"] => self.list(),
            ["status", id] if jobs::is_job_id(id) => match self.store.read(id) {
                Some(record) => format!("ok\n{}\n", record.to_json()).into_bytes(),
                None => answer_error("no such job"),
            },
            ["fetched", id] if jobs::is_job_id(id) => {
                if self.store.read(id).is_none() {
                    return answer_error("no such job");
                }
                match self.store.mark_fetched(id, &job_exec::now()) {
                    Ok(true) => b"ok\n".to_vec(),
                    Ok(false) => answer_error("the job has not finished"),
                    Err(e) => answer_error(&e),
                }
            }
            ["cancel", id] if jobs::is_job_id(id) => {
                if self.store.read(id).is_none() {
                    return answer_error("no such job");
                }
                match self.store.cancel(id, &job_exec::now()) {
                    Ok(true) => {
                        self.wake.notify();
                        b"ok\n".to_vec()
                    }
                    Ok(false) => answer_error("the job is not running"),
                    Err(e) => answer_error(&e),
                }
            }
            ["logs", id] if jobs::is_job_id(id) => self.logs(id, 0),
            ["logs", id, offset] if jobs::is_job_id(id) => match offset.parse::<u64>() {
                Ok(off) => self.logs(id, off),
                Err(_) => answer_error("offset must be a number"),
            },
            ["status" | "fetched" | "cancel" | "logs", ..] => answer_error("no such job"),
            [] => answer_error("empty request"),
            _ => answer_error("the job socket takes submit, status, logs, list, cancel and fetched"),
        }
    }

    fn submit(&self, airgap: &str, encoded: &str) -> Vec<u8> {
        let parsed = job_cli::base64_url_decode(encoded)
            .and_then(|bytes| String::from_utf8(bytes).map_err(|_| "the request is not UTF-8".to_string()))
            .and_then(|text| json::parse(&text).map_err(|e| format!("the request is not JSON: {e}")));
        let request = match parsed {
            Ok(request) => request,
            Err(reason) => return answer_error(&reason),
        };
        let policy = NodePolicy {
            airgap: if airgap == "off" { "off".into() } else { "on".into() },
            can_airgap: true,
            xcode_select: self.xcode_select.clone(),
        };
        match self.store.submit(&request, &policy, &job_exec::now()) {
            Ok(record) => {
                self.wake.notify();
                format!("ok\n{}\n", record.to_json()).into_bytes()
            }
            Err(reason) => answer_error(&reason),
        }
    }

    fn list(&self) -> Vec<u8> {
        job_exec::prune(&self.store, job_exec::unix_now());
        let mut records = self.store.records();
        records.sort_by(|a, b| {
            let key = |r: &Value| r.get("submitted").and_then(Value::as_str).unwrap_or("").to_string();
            key(a).cmp(&key(b))
        });
        let mut out = b"ok\n".to_vec();
        for record in records {
            out.extend(job_cli::list_entry(&record).to_json().into_bytes());
            out.push(b'\n');
        }
        out
    }

    fn logs(&self, id: &str, offset: u64) -> Vec<u8> {
        if self.store.read(id).is_none() {
            return answer_error("no such job");
        }
        let Ok(dir) = self.store.job_dir(id) else { return answer_error("no such job") };
        let bytes = match File::open(dir.join(OUTPUT_LOG)) {
            Ok(mut file) => {
                if let Err(e) = file.seek(SeekFrom::Start(offset)) {
                    return answer_error(&e.to_string());
                }
                let mut buf = Vec::new();
                if let Err(e) = file.take(1 << 20).read_to_end(&mut buf) {
                    return answer_error(&e.to_string());
                }
                buf
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return answer_error(&e.to_string()),
        };
        let mut out = format!("ok {}\n", bytes.len()).into_bytes();
        out.extend(bytes);
        out
    }

    /// The installed socket is reachable from the SSH account. Every request still requires its peer UID.
    pub fn serve(self: &Arc<Self>, socket: &Path, stop: &AtomicBool) -> io::Result<()> {
        if let Some(parent) = socket.parent() {
            fs::create_dir_all(parent)?;
        }
        let _ = fs::remove_file(socket);
        let listener = UnixListener::bind(socket)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(socket, fs::Permissions::from_mode(if self.installed_state.is_some() { 0o666 } else { 0o660 }))?;
        listener.set_nonblocking(true)?;

        while !stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if let Err(reason) = self.authorize(&stream) {
                        let _ = stream.write_all(&answer_error(reason));
                        continue;
                    }
                    let server = Arc::clone(self);
                    std::thread::spawn(move || {
                        let _ = server.serve_one(stream);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(e) => {
                    let _ = fs::remove_file(socket);
                    return Err(e);
                }
            }
        }
        let _ = fs::remove_file(socket);
        Ok(())
    }

    fn authorize(&self, stream: &UnixStream) -> Result<(), &'static str> {
        const DENIED: &str = "this socket serves the node's job user only";
        let peer = peer_uid(stream).ok_or(DENIED)?;
        let expected = if let Some(state) = &self.installed_state {
            let tls = state.join(".local/share/dreamference/cluster-tls");
            if !tls.join("node.pem").is_file() || !tls.join("trust.pem").is_file() {
                return Err(DENIED);
            }
            bound_uid(state).ok_or("no verified local job account; remove the node from the primary and pair it again from the intended Mac account")?
        } else {
            self.job_uid.unwrap_or_else(current_uid)
        };
        (expected == peer).then_some(()).ok_or(DENIED)
    }

    fn serve_one(&self, mut stream: UnixStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        let mut line = String::new();
        BufReader::new(stream.try_clone()?).take(1 << 20).read_line(&mut line)?;
        // The pairing can be removed between connecting and sending a request.
        if self.installed_state.is_some() && let Err(reason) = self.authorize(&stream) {
            return stream.write_all(&answer_error(reason));
        }
        if self.installed_state.is_some() && line.starts_with("git-") {
            return self.git(&line, stream);
        }
        stream.write_all(&self.handle(line.trim_end()))
    }
    // The SSH account has no file access to the daemon's queue or bare repositories.
    // Wait for the ready line before sending git bytes so the header reader cannot buffer them.
    fn git(&self, line: &str, mut stream: UnixStream) -> io::Result<()> {
        use std::os::fd::OwnedFd;
        let Some((service, name)) = line.trim_end().split_once(' ') else {
            return stream.write_all(&answer_error("invalid git request"));
        };
        let subcommand = match service {
            "git-receive-pack" => "receive-pack",
            "git-upload-pack" => "upload-pack",
            _ => return stream.write_all(&answer_error("invalid git request")),
        };
        let Ok(repo) = self.store.repo_path(name) else {
            return stream.write_all(&answer_error("invalid job repository"));
        };
        if subcommand == "receive-pack" && !repo.is_dir() {
            fs::create_dir_all(&repo)?;
            if !job_exec::git_command().args(["init", "--quiet", "--bare"]).arg(&repo).status()?.success() {
                return stream.write_all(&answer_error("could not create the job repository"));
            }
        }
        let mut git = job_exec::git_command();
        git.arg(subcommand).arg(&repo).stdin(OwnedFd::from(stream.try_clone()?)).stdout(std::process::Stdio::piped());
        let mut child = git.spawn()?;
        let mut output = child.stdout.take().ok_or_else(|| io::Error::other("no git output"))?;
        let sent = (|| {
            stream.write_all(b"ok\n")?;
            let mut chunk = [0; 32 * 1024];
            loop {
                let n = output.read(&mut chunk)?;
                if n == 0 { return Ok::<(), io::Error>(()); }
                stream.write_all(&(n as u32).to_be_bytes())?;
                stream.write_all(&chunk[..n])?;
            }
        })();
        drop(output);
        if sent.is_err() { let _ = child.kill(); }
        let status = child.wait()?;
        sent?;
        stream.write_all(&0u32.to_be_bytes())?;
        stream.write_all(&status.code().unwrap_or(1).to_be_bytes())
    }

}

/// Relay git's full-duplex protocol after the daemon has checked the peer.
pub fn relay_git(socket: &Path, service: &str, name: &str, mut input: impl Read + Send + 'static, mut output: impl Write) -> std::io::Result<i32> {
    let mut stream = UnixStream::connect(socket)?;
    let sent = writeln!(stream, "{service} {name}");
    let mut ready = String::new();
    let mut reader = BufReader::new(stream.try_clone()?);
    reader.read_line(&mut ready)?;
    if ready.is_empty() { sent?; }
    if let Some(reason) = ready.trim_end().strip_prefix("error ") {
        return Err(io::Error::other(decode(reason)));
    }
    if ready != "ok\n" {
        return Err(std::io::Error::other(format!("job repository refused: {}", ready.trim_end())));
    }
    // sshd may keep stdin open after upload-pack exits. The forced-command process
    // returns with git's output EOF, even if this input thread still waits on sshd.
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut input, &mut stream);
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });
    let mut word = [0; 4];
    loop {
        reader.read_exact(&mut word)?;
        let size = u32::from_be_bytes(word) as u64;
        if size == 0 {
            reader.read_exact(&mut word)?;
            return Ok(i32::from_be_bytes(word));
        }
        if std::io::copy(&mut reader.by_ref().take(size), &mut output)? != size {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        output.flush()?;
    }
}

/// Sends one line over `socket` and reads the full answer.
pub fn request(socket: &Path, line: &str) -> io::Result<Vec<u8>> {
    let mut stream = UnixStream::connect(socket)?;
    let sent = writeln!(stream, "{line}").and_then(|_| stream.shutdown(std::net::Shutdown::Write));
    let mut out = Vec::new();
    let mut reader = BufReader::new(stream);
    reader.read_until(b'\n', &mut out)?;
    if out.is_empty() { sent?; }
    // A denial is one line. Closing with unread request bytes may reset the socket
    // after that line has arrived; only a successful answer has a trailing body.
    if !(out.starts_with(b"error ") && out.ends_with(b"\n")) {
        reader.read_to_end(&mut out)?;
    }
    Ok(out)
}

fn split_header(answer: &[u8]) -> Result<(&str, &[u8]), String> {
    let newline = answer.iter().position(|&b| b == b'\n').unwrap_or(answer.len());
    let first = std::str::from_utf8(&answer[..newline]).map_err(|_| "non-UTF-8 socket header".to_string())?;
    let rest = if newline < answer.len() { &answer[newline + 1..] } else { &[][..] };
    if let Some(reason) = first.strip_prefix("error ") {
        return Err(decode(reason));
    }
    Ok((first, rest))
}

/// Parses an `ok\n<json>` answer.
pub fn parse_json_answer(answer: &[u8]) -> Result<Value, String> {
    let (first, rest) = split_header(answer)?;
    if first != "ok" {
        return Err(format!("unexpected answer: {first}"));
    }
    let text = std::str::from_utf8(rest).map_err(|_| "non-UTF-8 record".to_string())?;
    json::parse(text.trim()).map_err(|e| format!("bad JSON answer: {e}"))
}

/// Parses an `ok\n` answer with no payload.
pub fn parse_unit_answer(answer: &[u8]) -> Result<(), String> {
    let (first, _) = split_header(answer)?;
    if first == "ok" { Ok(()) } else { Err(format!("unexpected answer: {first}")) }
}

/// Parses an `ok\n<line>\n...` answer (`list`).
pub fn parse_lines_answer(answer: &[u8]) -> Result<Vec<String>, String> {
    let (first, rest) = split_header(answer)?;
    if first != "ok" {
        return Err(format!("unexpected answer: {first}"));
    }
    let text = std::str::from_utf8(rest).map_err(|_| "non-UTF-8 list".to_string())?;
    Ok(text.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect())
}

/// Parses an `ok <len>\n<bytes>` answer (`logs`).
pub fn parse_logs_answer(answer: &[u8]) -> Result<&[u8], String> {
    let (first, rest) = split_header(answer)?;
    let Some(size_str) = first.strip_prefix("ok ") else {
        return Err(format!("unexpected logs answer: {first}"));
    };
    let size: usize = size_str.parse().map_err(|_| format!("bad logs size: {size_str}"))?;
    Ok(&rest[..size.min(rest.len())])
}

unsafe extern "C" {
    fn getuid() -> u32;
}

pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { getuid() }
}

#[cfg(any(target_os = "macos", target_os = "freebsd"))]
pub fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn getpeereid(fd: i32, uid: *mut u32, gid: *mut u32) -> i32;
    }
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    // SAFETY: valid socket descriptor and out-pointers.
    (unsafe { getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0).then_some(uid)
}

#[cfg(target_os = "linux")]
pub fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    struct Ucred {
        pid: i32,
        uid: u32,
        gid: u32,
    }
    unsafe extern "C" {
        fn getsockopt(fd: i32, level: i32, name: i32, value: *mut std::ffi::c_void, len: *mut u32) -> i32;
    }
    const SOL_SOCKET: i32 = 1;
    const SO_PEERCRED: i32 = 17;
    let mut cred = Ucred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = std::mem::size_of::<Ucred>() as u32;
    // SAFETY: valid descriptor, out-pointer sized as stated.
    let rc = unsafe {
        getsockopt(stream.as_raw_fd(), SOL_SOCKET, SO_PEERCRED, (&mut cred as *mut Ucred).cast(), &mut len)
    };
    (rc == 0).then_some(cred.uid)
}

#[cfg(not(any(target_os = "macos", target_os = "freebsd", target_os = "linux")))]
pub fn peer_uid(_stream: &UnixStream) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding_round_trips() {
        for sample in ["plain", "two words\nand %25", "run `xcode-select --install`"] {
            assert_eq!(decode(&encode(sample)), sample);
        }
        assert_eq!(decode("bad%ZZescape"), "bad%ZZescape");
    }

    #[test]
    fn peer_credentials_refuse_another_uid() {
        let dir = PathBuf::from("/tmp").join(format!("rsj-sock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join(SOCKET_NAME);
        let mut server = SocketServer::new(Store::new(dir.join("jobs")));
        server.job_uid = Some(current_uid().wrapping_add(1));
        let server = Arc::new(server);
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let (server, socket, stop) = (Arc::clone(&server), socket.clone(), Arc::clone(&stop));
            std::thread::spawn(move || server.serve(&socket, &stop))
        };
        while !socket.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let err = parse_lines_answer(&request(&socket, "list").unwrap()).unwrap_err();
        assert!(err.contains("job user only"), "{err}");
        stop.store(true, Ordering::SeqCst);
        handle.join().unwrap().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_error_answer_round_trips_through_every_parser() {
        let wire = answer_error("no such job\n100%");
        assert!(wire.starts_with(b"error ") && wire.ends_with(b"\n"));
        let want = "no such job\n100%";
        assert_eq!(parse_json_answer(&wire).unwrap_err(), want);
        assert_eq!(parse_unit_answer(&wire).unwrap_err(), want);
        assert_eq!(parse_lines_answer(&wire).unwrap_err(), want);
        assert_eq!(parse_logs_answer(&wire).unwrap_err(), want);
    }

    #[test]
    fn answer_parsers_refuse_a_wrong_or_non_utf8_header() {
        assert_eq!(parse_unit_answer(b"ok\n"), Ok(()));
        assert_eq!(parse_unit_answer(b"ok"), Ok(()));
        assert!(parse_unit_answer(b"maybe\n").unwrap_err().contains("unexpected answer: maybe"));
        assert!(parse_json_answer(b"\xff\xfe\n").unwrap_err().contains("non-UTF-8 socket header"));
        assert!(parse_json_answer(b"ok\n{not json").unwrap_err().contains("bad JSON answer"));
        assert!(parse_json_answer(b"ok\n\xff").unwrap_err().contains("non-UTF-8 record"));
        assert!(parse_lines_answer(b"ok\n\xff").unwrap_err().contains("non-UTF-8 list"));
    }

    #[test]
    fn a_list_answer_drops_blank_lines_and_a_logs_answer_is_clamped() {
        assert_eq!(parse_lines_answer(b"ok\nj1\n\n  \nj2\n").unwrap(), ["j1", "j2"]);
        assert!(parse_lines_answer(b"ok\n").unwrap().is_empty());
        assert_eq!(parse_logs_answer(b"ok 3\nabcdef").unwrap(), b"abc");
        assert_eq!(parse_logs_answer(b"ok 99\nabc").unwrap(), b"abc");
        assert!(parse_logs_answer(b"ok\nabc").unwrap_err().contains("unexpected logs answer"));
        assert!(parse_logs_answer(b"ok x\nabc").unwrap_err().contains("bad logs size: x"));
    }

    fn temp_server(name: &str) -> (SocketServer, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rsj-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        (SocketServer::new(Store::new(dir.join("jobs"))), dir)
    }

    fn record(id: &str, status: &str) -> Value {
        Value::Object(vec![
            ("id".into(), Value::str(id)),
            ("status".into(), Value::str(status)),
            ("submitted".into(), Value::str("2026-12-01T00:00:00Z")),
        ])
    }

    #[test]
    fn bad_requests_get_a_one_line_error() {
        let (server, dir) = temp_server("bad");
        let err = |line: &str| parse_unit_answer(&server.handle(line)).unwrap_err();
        assert_eq!(err(""), "empty request");
        assert!(err("frobnicate").contains("takes submit, status, logs, list, cancel and fetched"));
        // A verb with a malformed or missing id is "no such job", never a panic or a path lookup.
        for line in ["status", "status ../etc", "cancel x", "fetched", "logs 1 2 3"] {
            assert_eq!(err(line), "no such job", "{line}");
        }
        assert_eq!(err("status 20261201-0000-0000"), "no such job");
        assert_eq!(err("logs 20261201-0000-001 abc"), "offset must be a number");
        assert!(!err("submit on !!not-base64!!").is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn submit_refuses_bad_payloads_without_recording_or_waking() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("rsj-submit-{}-{nanos}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let server = SocketServer::new(Store::new(dir.join("jobs")));
        let bad_base64 = parse_unit_answer(&server.handle("submit on !!!")).unwrap_err();
        assert_eq!(bad_base64, "the request is not URL-safe base64");
        // Valid base64url for "not json" and for two non-UTF-8 bytes.
        let bad_json = parse_unit_answer(&server.handle("submit off bm90IGpzb24")).unwrap_err();
        assert!(bad_json.starts_with("the request is not JSON:"), "{bad_json}");
        let bad_utf8 = parse_unit_answer(&server.handle("submit on __4")).unwrap_err();
        assert_eq!(bad_utf8, "the request is not UTF-8");
        assert!(!server.wake.wait_timeout(Duration::ZERO));
        assert!(server.store.records().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wake_consumes_the_notification_before_a_timeout() {
        let wake = Wake::default();
        wake.notify();
        assert!(wake.wait_timeout(Duration::ZERO));
        assert!(!wake.wait_timeout(Duration::ZERO));
    }

    #[test]
    fn decode_preserves_truncated_escapes_and_encode_escapes_percent() {
        assert_eq!(decode("a%4"), "a%4");
        assert_eq!(encode("100%"), "100%25");
    }

    #[test]
    fn fetched_and_cancel_refuse_the_wrong_state() {
        let (server, dir) = temp_server("state");
        let id = "20261201-0000-001";
        assert_eq!(parse_unit_answer(&server.handle(&format!("cancel {id}"))).unwrap_err(), "no such job");
        server.store.write(&record(id, "running")).unwrap();
        assert_eq!(
            parse_unit_answer(&server.handle(&format!("fetched {id}"))).unwrap_err(),
            "the job has not finished"
        );
        server.store.write(&record(id, "done")).unwrap();
        assert_eq!(
            parse_unit_answer(&server.handle(&format!("cancel {id}"))).unwrap_err(),
            "the job is not running"
        );
        parse_unit_answer(&server.handle(&format!("fetched {id}"))).unwrap();
        let read = server.store.read(id).unwrap();
        assert!(read.get("fetched").and_then(Value::as_str).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_answer_from_an_offset_and_cap_at_the_file() {
        let (server, dir) = temp_server("logs");
        let id = "20261201-0000-002";
        server.store.write(&record(id, "running")).unwrap();
        // No output file yet: an empty, successful answer.
        assert_eq!(parse_logs_answer(&server.handle(&format!("logs {id}"))).unwrap(), b"");
        fs::write(server.store.job_dir(id).unwrap().join(OUTPUT_LOG), b"hello world").unwrap();
        assert_eq!(parse_logs_answer(&server.handle(&format!("logs {id}"))).unwrap(), b"hello world");
        let offset_answer = server.handle(&format!("logs {id} 6"));
        assert_eq!(offset_answer, b"ok 5\nworld");
        assert_eq!(parse_logs_answer(&offset_answer).unwrap(), b"world");
        assert_eq!(parse_logs_answer(&server.handle(&format!("logs {id} 999"))).unwrap(), b"");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn answer_parsers_reject_malformed_answers() {
        assert_eq!(parse_unit_answer(b"error two%20words\n").unwrap_err(), "two words");
        assert!(parse_unit_answer(b"nope\n").unwrap_err().contains("unexpected answer"));
        assert!(parse_unit_answer(&[0xff, b'\n']).unwrap_err().contains("non-UTF-8"));
        assert!(parse_json_answer(b"ok\n{not json}\n").unwrap_err().contains("bad JSON answer"));
        assert!(parse_json_answer(b"ok 5\n{}\n").unwrap_err().contains("unexpected answer"));
        assert_eq!(parse_lines_answer(b"ok\na\n\n  \nb\n").unwrap(), ["a", "b"]);
        assert!(parse_lines_answer(b"ok 3\nabc").is_err());
        assert!(parse_logs_answer(b"ok\n").unwrap_err().contains("unexpected logs answer"));
        assert!(parse_logs_answer(b"ok x\n").unwrap_err().contains("bad logs size"));
        // A declared size larger than the payload is cut to the payload; a smaller one truncates.
        assert_eq!(parse_logs_answer(b"ok 99\nabc").unwrap(), b"abc");
        assert_eq!(parse_logs_answer(b"ok 2\nabc").unwrap(), b"ab");
    }

    #[test]
    fn list_answers_oldest_submission_first() {
        let (server, dir) = temp_server("list");
        let mut late = record("20261201-0000-00b", "queued");
        late.set("submitted", Value::str("2026-12-02T00:00:00Z"));
        server.store.write(&late).unwrap();
        server.store.write(&record("20261201-0000-00a", "queued")).unwrap();
        let lines = parse_lines_answer(&server.handle("list")).unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("20261201-0000-00a") && lines[1].contains("20261201-0000-00b"), "{lines:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A private, freshly created directory: `create_dir` is atomic and fails on an existing path, so
    /// nothing pre-planted in /tmp is ever reused or deleted; the caller removes only what it made.
    fn scratch(name: &str) -> PathBuf {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::AtomicUsize;
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::SeqCst);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let dir = PathBuf::from("/tmp").join(format!("rsj-{name}-{}-{n}-{nanos}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create {}: {e}", dir.display()),
            }
        }
    }

    fn text(answer: &[u8]) -> String {
        String::from_utf8_lossy(answer).into_owned()
    }

    #[test]
    fn handle_refuses_unknown_empty_and_unidentified_requests() {
        let dir = scratch("handle");
        let server = SocketServer::new(Store::new(dir.join("jobs")));
        assert_eq!(text(&server.handle("")), "error empty%20request\n");
        assert!(text(&server.handle("reboot now")).starts_with("error the%20job%20socket%20takes%20submit"));
        // A verb with a malformed id falls to the "no such job" arm, never to the store.
        for line in ["status ../../etc", "fetched nope", "cancel 1", "logs x", "logs x 3"] {
            assert_eq!(text(&server.handle(line)), "error no%20such%20job\n", "{line}");
        }
        // A well-formed id with no record is also unknown.
        for verb in ["status", "fetched", "cancel", "logs"] {
            assert_eq!(text(&server.handle(&format!("{verb} 20261125-1130-abc"))), "error no%20such%20job\n", "{verb}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn submit_rejects_bad_base64_and_non_json_without_waking_the_runner() {
        let dir = scratch("submit");
        let server = SocketServer::new(Store::new(dir.join("jobs")));
        let bad_b64 = text(&server.handle("submit on !!!"));
        assert_eq!(bad_b64, format!("error {}\n", encode("the request is not URL-safe base64")));
        // "not json" in base64url.
        let not_json = text(&server.handle("submit off bm90IGpzb24"));
        assert!(not_json.starts_with("error the%20request%20is%20not%20JSON"), "{not_json}");
        // 0xff 0xfe is not UTF-8.
        let not_utf8 = text(&server.handle("submit on __4"));
        assert_eq!(not_utf8, "error the%20request%20is%20not%20UTF-8\n");
        assert!(
            !*server.wake.state.lock().unwrap_or_else(|e| e.into_inner()),
            "a refused submit must not notify the runner"
        );
        assert!(server.store.records().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_reads_from_an_offset_and_answers_empty_when_the_log_is_missing() {
        let dir = scratch("logs");
        let store = Store::new(dir.join("jobs"));
        let id = "20261125-1130-abc";
        store.write(&json::parse(&format!("{{\"id\":\"{id}\"}}")).unwrap()).unwrap();
        let server = SocketServer::new(store);
        assert_eq!(server.handle(&format!("logs {id}")), b"ok 0\n");
        fs::write(server.store.job_dir(id).unwrap().join(OUTPUT_LOG), b"hello world").unwrap();
        assert_eq!(server.handle(&format!("logs {id}")), b"ok 11\nhello world");
        assert_eq!(server.handle(&format!("logs {id} 6")), b"ok 5\nworld");
        assert_eq!(server.handle(&format!("logs {id} 99")), b"ok 0\n");
        assert_eq!(text(&server.handle(&format!("logs {id} minus"))), "error offset%20must%20be%20a%20number\n");
        let _ = fs::remove_dir_all(&dir);
    }
}
