//! The account that keeps an installed Mac node's key, certificate and pin: the service's own.
//!
//! The service runs as a hidden account that nobody logs in to, and the pairing's SSH reaches the
//! node as one of its people. So the service makes and keeps these files ([`NodeKeeper`]), and what
//! `ragon node authorize` and `ragon node serve-job` are asked goes to it over a local socket
//! ([`ServiceNode`]). The key never leaves the service's account. A node whose service runs as the
//! paired account needs none of this, and the service of a Windows node does not do it yet.
//!
//! One request is one line, a word and what came on standard input ([`encode`]); the answer is one
//! line with the exit code and what the caller prints on standard output and on standard error.
//! The caller is known by its account, whatever the socket's mode: root, the service itself, and
//! whoever administers this machine. They could change the files with `sudo` anyway; any other
//! account could make the node follow a primary of its own.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ragon_supervisor::job_socket::{current_uid, decode, encode, peer_uid};

use crate::cluster_certificate::{ClusterNode, MAX_BYTES, OPERATIONS};
use crate::primary_pin;

/// The socket in the service's state folder.
pub const SOCKET_NAME: &str = "cluster.sock";
const FOLLOW: &str = "follow";
const UNFOLLOW: &str = "unfollow";
/// What [`FOLLOW`] answers when the node had no pin before.
const NEW: &str = "new";
/// [`encode`] makes three characters of one at most.
const LINE_MAX: u64 = 3 * MAX_BYTES + 64;
const REQUEST: Duration = Duration::from_secs(10);
/// Two installs wait for each other.
const ANSWER: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(100);
const STRANGER: &str = "this account does not administer this machine, so it cannot pair it; use one that does";

/// Whether the account `uid` may pair this machine.
pub fn administers(uid: u32) -> bool {
    uid == 0 || uid == current_uid() || in_admin_group(uid)
}

#[cfg(target_os = "macos")]
fn in_admin_group(uid: u32) -> bool {
    const ADMIN_GROUP: u32 = 80;
    type Uuid = [u8; 16];
    unsafe extern "C" {
        fn mbr_uid_to_uuid(uid: u32, uuid: *mut Uuid) -> i32;
        fn mbr_gid_to_uuid(gid: u32, uuid: *mut Uuid) -> i32;
        fn mbr_check_membership(user: *const Uuid, group: *const Uuid, member: *mut i32) -> i32;
    }
    let (mut user, mut group, mut member) = ([0; 16], [0; 16], 0);
    // SAFETY: each call gets pointers to values of its types that live until it returns.
    let answered = unsafe {
        mbr_uid_to_uuid(uid, &mut user) == 0
            && mbr_gid_to_uuid(ADMIN_GROUP, &mut group) == 0
            && mbr_check_membership(&user, &group, &mut member) == 0
    };
    answered && member == 1
}

/// The services of the other platforms run as the account that is paired.
#[cfg(not(target_os = "macos"))]
fn in_admin_group(_uid: u32) -> bool {
    false
}

/// The service's side.
pub struct NodeKeeper {
    home: PathBuf,
    id_file: PathBuf,
    admits: fn(u32) -> bool,
}

impl NodeKeeper {
    /// Keeps the files below `home`, a folder of the service's, for the node whose id is in
    /// `id_file`; `admits` says which accounts may ask ([`administers`]).
    pub fn new(home: &Path, id_file: &Path, admits: fn(u32) -> bool) -> NodeKeeper {
        NodeKeeper { home: home.into(), id_file: id_file.into(), admits }
    }

    /// Serves `socket` in a thread of its own, for as long as the process runs.
    ///
    /// # Errors
    /// The socket cannot be made.
    pub fn open(self, socket: &Path) -> io::Result<()> {
        match fs::remove_file(socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(socket)?;
        fs::set_permissions(socket, fs::Permissions::from_mode(0o666))?;
        let accept = move || {
            for stream in listener.incoming() {
                // One at a time: a pairing asks one thing after the other.
                if stream.and_then(|stream| self.serve(&stream)).is_err() {
                    std::thread::sleep(PAUSE);
                }
            }
        };
        std::thread::Builder::new().name("node-account".into()).spawn(accept).map(|_| ())
    }

    fn serve(&self, mut stream: &UnixStream) -> io::Result<()> {
        stream.set_read_timeout(Some(REQUEST))?;
        stream.set_write_timeout(Some(REQUEST))?;
        // Asked before a byte is read: a stranger holds nobody up.
        let (code, out, err) = if peer_uid(stream).is_some_and(self.admits) {
            let mut line = String::new();
            BufReader::new(stream.take(LINE_MAX)).read_line(&mut line)?;
            let (what, input) = line.trim_end_matches('\n').split_once(' ').unwrap_or_default();
            self.answer(what, &decode(input))
        } else {
            (1, String::new(), STRANGER.to_string())
        };
        writeln!(stream, "{code} {} {}", encode(&out), encode(&err))
    }

    fn answer(&self, what: &str, input: &str) -> (i32, String, String) {
        let id = fs::read_to_string(&self.id_file).ok().map(|id| id.trim().to_string());
        let pin = primary_pin::path(&self.home);
        let done = match what {
            FOLLOW => primary_pin::follow(&pin, input, id.as_deref()).map(|new| if new { NEW.to_string() } else { String::new() }),
            UNFOLLOW => primary_pin::unfollow(&pin, input, id.as_deref()).map(|()| String::new()),
            _ => {
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let code = ClusterNode::new(&self.home, id).serve(what, &mut input.as_bytes(), &mut out, &mut err);
                let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
                return (code, text(out), text(err));
            }
        };
        done.map_or_else(|error| (1, String::new(), error), |out| (0, out, String::new()))
    }
}

/// The paired account's side: the node whose files the service keeps.
pub struct ServiceNode {
    socket: PathBuf,
}

impl ServiceNode {
    /// The node whose service keeps its socket in `state`.
    pub fn new(state: &Path) -> ServiceNode {
        ServiceNode { socket: state.join(SOCKET_NAME) }
    }

    /// [`ClusterNode::serve`], by the service.
    pub fn serve(&self, operation: &str, source: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
        if !OPERATIONS.contains(&operation) {
            return 2;
        }
        let mut input = Vec::new();
        let answer = match source.take(MAX_BYTES).read_to_end(&mut input) {
            Ok(_) => self.ask(operation, &String::from_utf8_lossy(&input)),
            Err(error) => Err(error.to_string()),
        };
        let (code, said, refused) = answer.unwrap_or_else(|reason| (1, String::new(), format!("The certificate was not installed: {reason}\n")));
        let written = out.write_all(said.as_bytes()).and_then(|()| out.flush()).and_then(|()| err.write_all(refused.as_bytes()));
        if written.is_ok() { code } else { 1 }
    }

    /// [`primary_pin::keep`], with the pin in the service's account.
    ///
    /// # Errors
    /// Why the key must not be authorised, or what `grant` answered.
    pub fn keep(&self, public_key: &str, grant: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        if !primary_pin::is_primarys(public_key) {
            return grant();
        }
        let new = match self.ask(FOLLOW, public_key)? {
            (0, said, _) => said == NEW,
            (_, _, reason) => return Err(reason),
        };
        grant().inspect_err(|_| {
            if new {
                let _ = self.ask(UNFOLLOW, public_key);
            }
        })
    }

    fn ask(&self, what: &str, input: &str) -> Result<(i32, String, String), String> {
        let answer = self.send(&format!("{what} {}\n", encode(input))).map_err(|error| {
            format!("the node's service does not answer ({error}). Start it with `sudo ragon server start` and pair again; after an update, restart it")
        })?;
        let parts: Vec<&str> = answer.trim_end_matches('\n').split(' ').collect();
        match parts[..] {
            [code, out, err] => code.parse().ok().map(|code| (code, decode(out), decode(err))),
            _ => None,
        }
        .ok_or_else(|| "the node's service gave no answer that can be read".to_string())
    }

    fn send(&self, line: &str) -> io::Result<String> {
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(REQUEST))?;
        // A service that refuses this account answers without reading the request.
        let sent = stream.write_all(line.as_bytes());
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        if answer.is_empty() { sent.and(Err(io::ErrorKind::UnexpectedEof.into())) } else { Ok(answer) }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn the_admin_group_is_the_systems() {
        let uid = super::current_uid();
        let groups = std::process::Command::new("/usr/bin/id").args(["-Gn", &uid.to_string()]).output().unwrap();
        let groups = String::from_utf8(groups.stdout).unwrap();
        assert_eq!(super::in_admin_group(uid), groups.split_whitespace().any(|name| name == "admin"));
        const WWW: u32 = 70;
        assert!(!super::in_admin_group(WWW) && !super::administers(WWW));
    }
}
