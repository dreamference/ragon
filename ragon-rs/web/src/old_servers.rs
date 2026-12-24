//! Web servers on this machine that an update left behind (#1486). A program that runs goes on with
//! the file it was started from, so a `ragon web` started before an update does not read what the
//! node's service says to the other accounts, and stays open when the node is paired.
//!
//! On a Mac node the new program restarts them when the updater starts the node with it, and once more
//! at the end of `ragon update` ([`restart_replaced`]). Some cannot be restarted, so a pairing also
//! asks every server whether it is closed and names each one that is not ([`open_here`]).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use crate::cli::{LAUNCHD_LABEL, probe, running_port, server_pid};
use crate::primary_only::PRIMARY_ONLY_CODE;
use crate::server::DEFAULT_PORT;

const CONNECT: Duration = Duration::from_secs(1);
/// A closed server looks for its primary on the network before it answers.
const ANSWER: Duration = Duration::from_secs(10);
/// What `ps` prints of a process, the command last.
const COLUMNS: &str = "uid=,pid=,ppid=,etime=,user=,command=";

/// A running `ragon web serve`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebServer {
    pub uid: u32,
    pub account: String,
    pub pid: u32,
    /// Whether launchd started it: the agent that `ragon web start` writes.
    pub agent: bool,
    /// How long it runs, in whole seconds.
    pub age: Duration,
    pub program: PathBuf,
    pub port: u16,
}

/// Those of every account, on a system whose `ps` shows them.
pub fn running() -> Vec<WebServer> {
    let listing = Command::new("ps").args(["-axww", "-o", COLUMNS]).stdin(Stdio::null()).stderr(Stdio::null()).output();
    listing.map(|listing| String::from_utf8_lossy(&listing.stdout).lines().filter_map(server_in).collect()).unwrap_or_default()
}

/// The server in one line of `ps`; None for any other program.
fn server_in(line: &str) -> Option<WebServer> {
    let mut rest = line;
    let mut word = || {
        let (word, after) = rest.trim_start().split_once(char::is_whitespace)?;
        rest = after;
        Some(word)
    };
    let (uid, pid, parent, age, account) = (word()?, word()?, word()?, word()?, word()?);
    let (program, options) = rest.trim().split_once(" web serve")?;
    let named = Path::new(program).file_name().is_some_and(|name| name == "ragon");
    if !named || !(options.is_empty() || options.starts_with(' ')) {
        return None;
    }
    let mut options = options.split_whitespace().skip_while(|option| *option != "--port");
    Some(WebServer {
        uid: uid.parse().ok()?,
        account: account.into(),
        pid: pid.parse().ok()?,
        agent: parent == "1",
        age: elapsed(age)?,
        program: program.into(),
        port: options.nth(1).and_then(|port| port.parse().ok()).unwrap_or(DEFAULT_PORT),
    })
}

/// `[[days-]hours:]minutes:seconds`, as `ps` prints a time.
fn elapsed(text: &str) -> Option<Duration> {
    let (days, clock) = text.split_once('-').unwrap_or(("0", text));
    let seconds = clock.split(':').try_fold(0, |sum: u64, part| Some(sum * 60 + part.parse::<u64>().ok()?))?;
    Some(Duration::from_secs(days.parse::<u64>().ok()? * 86_400 + seconds))
}

impl WebServer {
    /// Whether its program was replaced after it was started.
    fn replaced(&self) -> bool {
        // `ps` leaves out the part of a second that has begun.
        let began = SystemTime::now() - self.age - Duration::from_secs(1);
        std::fs::metadata(&self.program).and_then(|file| file.modified()).is_ok_and(|written| written > began)
    }

    /// Whether it answers other than a server that is closed to all but the node's primary. One that
    /// takes the request and says nothing is not known to be closed.
    fn open(&self) -> bool {
        let address = SocketAddr::from(([127, 0, 0, 1], self.port));
        let Ok(mut stream) = TcpStream::connect_timeout(&address, CONNECT) else { return false };
        let _ = stream.set_read_timeout(Some(ANSWER));
        let _ = write!(stream, "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", self.port);
        let mut answer = Vec::new();
        let _ = stream.take(1 << 16).read_to_end(&mut answer);
        let answer = String::from_utf8_lossy(&answer);
        !(answer.starts_with("HTTP/1.1 403") && answer.contains(&format!("\"{PRIMARY_ONLY_CODE}\"")))
    }

    /// How an administrator starts it again.
    fn again(&self) -> String {
        if self.agent {
            format!("sudo launchctl kickstart -k {}", target(self.uid))
        } else {
            format!("end process {} and start it again", self.pid)
        }
    }
}

fn target(uid: u32) -> String {
    format!("gui/{uid}/{LAUNCHD_LABEL}")
}

/// Starts each server again whose program was replaced since it began: this account's, and with root
/// everybody's. Returns a line for the person about each.
pub fn restart_replaced() -> Vec<String> {
    restarted(&running(), |uid| {
        let done = Command::new("launchctl").args(["kickstart", "-k", &target(uid)]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        done.is_ok_and(|status| status.success())
    })
}

fn restarted(servers: &[WebServer], restart: impl Fn(u32) -> bool) -> Vec<String> {
    let old = servers.iter().filter(|server| server.replaced());
    old.map(|server| {
        let WebServer { account, pid, .. } = server;
        if server.agent && restart(server.uid) {
            format!("✅ restarted the web server of {account}")
        } else {
            format!("⚠️  The web server of {account} (process {pid}) still runs the version before this update. To restart it: {}", server.again())
        }
    })
    .collect()
}

/// A line for each web server of this machine that still answers after the node was paired: which one
/// it is, and how to start it again. The first character is one the primary passes on to the person
/// (`NODE_SAYS`, dreamference/node/node_certificate.py). `state` is the folder of this account's own
/// server, the only one that can be asked about on Windows.
pub fn open_here(state: &Path) -> Vec<String> {
    if cfg!(windows) {
        let ours = probe(state, running_port(state)).and(server_pid(state));
        return ours.map(|pid| still_open("this account", pid, running_port(state), "ragon web stop, then ragon web start with the options it had")).into_iter().collect();
    }
    named(&running())
}

fn named(servers: &[WebServer]) -> Vec<String> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = servers.iter().map(|server| (server, scope.spawn(|| server.open()))).collect();
        asked
            .into_iter()
            .filter_map(|(server, open)| open.join().unwrap_or(true).then(|| still_open(&server.account, server.pid, server.port, &server.again())))
            .collect()
    })
}

fn still_open(account: &str, pid: u32, port: u16, again: &str) -> String {
    format!(
        "⚠️ This node is paired, but the web server of {account} there (process {pid}, port {port}) is not closed to other machines: \
         it runs an older version. Update that account's ragon if it is older too, then restart the server: {again}"
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn server(line: &str) -> WebServer {
        server_in(line).unwrap_or_else(|| panic!("{line}"))
    }

    #[test]
    fn a_web_server_is_found_among_the_processes() {
        let agent = server("  501   812     1 02-03:04:05 anna  /Applications/My Tools/ragon web serve --lan --port 8790");
        let age = Duration::from_secs(((2 * 24 + 3) * 60 + 4) * 60 + 5);
        let program = "/Applications/My Tools/ragon".into();
        assert_eq!(agent, WebServer { uid: 501, account: "anna".into(), pid: 812, agent: true, age, program, port: 8790 });
        let by_hand = server("502 90 77 00:07 bert ragon web serve");
        assert!(!by_hand.agent && by_hand.port == DEFAULT_PORT && by_hand.age == Duration::from_secs(7));
        for other in ["501 1 1 00:07 anna /bin/ragon web status", "501 1 1 00:07 anna grep ragon web serve", "501 1 1 00:07 anna /bin/ragon web server", ""] {
            assert_eq!(server_in(other), None, "{other}");
        }
    }

    /// The real `ps`, a real process and a file that is replaced under it.
    #[test]
    fn an_update_starts_the_web_servers_again_that_run_a_replaced_program() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("ragon");
        std::fs::write(&program, "old").unwrap();
        let written = std::fs::metadata(&program).unwrap().modified().unwrap();
        let ago = |seconds| std::fs::File::options().write(true).open(&program).unwrap().set_modified(written - Duration::from_secs(seconds)).unwrap();
        ago(3600);
        let mut child = Command::new("bash")
            .args(["-c", "exec -a \"$0 web serve --lan --port 8791\" sleep 60", program.to_str().unwrap()])
            .spawn()
            .unwrap();
        let find = || running().into_iter().find(|server| server.program == program);
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while find().is_none() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        let before = find().map(|server| server.replaced());
        ago(0);
        std::fs::write(&program, "new").unwrap();
        let after = find();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(before, Some(false), "it runs the file that is there");
        let mut old = after.expect("it is listed");
        assert_eq!((old.pid, old.port), (child.id(), 8791));
        assert!(old.replaced(), "the file is newer than the process");

        old.agent = true;
        let asked = std::cell::RefCell::new(Vec::new());
        let lines = restarted(std::slice::from_ref(&old), |uid| {
            asked.borrow_mut().push(uid);
            true
        });
        assert_eq!(*asked.borrow(), [old.uid]);
        assert!(lines.len() == 1 && lines[0].contains(&old.account), "{lines:?}");
        // Another account's without root, and one that a person started: named, with the way to do it.
        let refused = restarted(std::slice::from_ref(&old), |_| false);
        assert!(refused[0].contains(&format!("sudo launchctl kickstart -k gui/{}/ai.dreamference.ragon-web", old.uid)), "{refused:?}");
        old.agent = false;
        let by_hand = restarted(std::slice::from_ref(&old), |_| panic!("launchd does not know it"));
        assert!(by_hand[0].contains(&format!("end process {}", old.pid)), "{by_hand:?}");
        // One that was started after the update is left alone.
        ago(3600);
        assert!(restarted(&[old], |_| panic!("not replaced")).is_empty());
    }

    /// A server that gives every request `answer`.
    fn answering(answer: &'static str) -> WebServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 1024]);
                let _ = write!(stream, "HTTP/1.1 {answer}");
            }
        });
        WebServer { port, ..server("501 812 1 00:07 anna /usr/local/bin/ragon web serve --lan") }
    }

    #[test]
    fn a_pairing_names_every_web_server_that_does_not_close() {
        let closed = answering("403 Forbidden\r\n\r\n{\"error\":{\"code\":\"primary_only\"}}");
        let old = answering("401 Unauthorized\r\n\r\nsign in");
        let nobody = WebServer { port: std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(), ..old.clone() };
        let other_refusal = answering("403 Forbidden\r\n\r\nthis host name is not served");
        let lines = named(&[closed, old.clone(), nobody, other_refusal.clone()]);
        assert_eq!(lines.len(), 2, "{lines:?}");
        for (line, server) in lines.iter().zip([old, other_refusal]) {
            assert!(line.starts_with("⚠️"), "the primary passes it on: {line}");
            for part in ["anna", &format!("port {}", server.port), "sudo launchctl kickstart -k gui/501/ai.dreamference.ragon-web"] {
                assert!(line.contains(part), "{part}: {line}");
            }
            assert!(!line.contains('\n'));
        }
    }
}
