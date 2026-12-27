//! Web servers on this machine that an update left behind (#1486). A program that runs goes on with
//! the file it was started from, so a `ragon web` started before an update does not read what the
//! node's service says to the other accounts, and stays open when the node is paired.
//!
//! On a Mac node the new program restarts them when the updater starts the node with it, and once more
//! at the end of `ragon update` ([`restart_replaced`]). Some cannot be restarted, so a pairing also
//! asks every server whether it is closed and names each one that is not, or that cannot be asked
//! ([`open_here`]).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use crate::cli::LAUNCHD_LABEL;
#[cfg(any(windows, test))]
use crate::cli::{running_port, server_pid};
use crate::primary_only::PRIMARY_ONLY_CODE;
use crate::server::DEFAULT_PORT;

const CONNECT: Duration = Duration::from_secs(1);
/// For everything a pairing asks here, together: the certificate is installed by then, and the primary
/// gives the whole command 60 s. A closed server looks for its primary on the network before it answers.
const LOOK: Duration = Duration::from_secs(12);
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
    /// When it was started, at most a second and a moment too early.
    pub began: SystemTime,
    pub program: PathBuf,
    pub port: u16,
}

/// Those of every account, on a system whose `ps` shows them; None when it cannot be asked.
fn running() -> Option<Vec<WebServer>> {
    let asked = SystemTime::now();
    let listing = ragon_safegit::programs::start("ps").args(["-axww", "-o", COLUMNS]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let servers = String::from_utf8_lossy(&listing.stdout).lines().filter_map(|line| server_in(line, asked)).collect();
    listing.status.success().then_some(servers)
}

/// The server in one line of `ps`; None for any other program.
fn server_in(line: &str, asked: SystemTime) -> Option<WebServer> {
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
        // `ps` leaves out the part of a second that has begun.
        began: asked.checked_sub(elapsed(age)? + Duration::from_secs(1))?,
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
    /// Whether its program was put there after it was started. The time of the file's content may be
    /// that of the build: an app keeps it when it is unpacked. Nothing sets the time of its entry back.
    #[cfg(unix)]
    fn replaced(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        let since = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        std::fs::metadata(&self.program).is_ok_and(|file| {
            let (seconds, nanos) = (u64::try_from(file.ctime()), u32::try_from(file.ctime_nsec()));
            seconds.is_ok_and(|seconds| Duration::new(seconds, nanos.unwrap_or_default()) > since(self.began))
        })
    }

    /// Only a Mac node's update restarts web servers.
    #[cfg(not(unix))]
    fn replaced(&self) -> bool {
        false
    }

    /// Whether it answers other than a server that is closed to all but the node's primary; None when
    /// it runs and that cannot be found out. One without a listener may be about to open it.
    fn open(&self, alive: Alive, until: Instant) -> Option<bool> {
        let address = SocketAddr::from(([127, 0, 0, 1], self.port));
        let mut stream = loop {
            match TcpStream::connect_timeout(&address, CONNECT) {
                Ok(stream) => break stream,
                Err(_) if !alive(self.pid) => return Some(false),
                // With 0 the system picks a port, which the command line does not say.
                Err(_) if self.port == 0 || Instant::now() >= until => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        };
        let _ = stream.set_read_timeout(Some(LOOK));
        // In one piece: a server that answers the first of several and hangs up resets the connection.
        let request = format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", self.port);
        let _ = stream.write_all(request.as_bytes());
        let mut answer = Vec::new();
        let _ = stream.take(1 << 16).read_to_end(&mut answer);
        let answer = String::from_utf8_lossy(&answer);
        let closed = answer.starts_with("HTTP/1.1 403") && answer.contains(&format!("\"{PRIMARY_ONLY_CODE}\""));
        answer.starts_with("HTTP/1.1 ").then_some(!closed)
    }

    /// How an administrator starts it again.
    fn again(&self) -> String {
        if cfg!(windows) {
            "ragon web stop, then ragon web start with the options it had".into()
        } else if self.agent {
            format!("sudo launchctl kickstart -k {}", target(self.uid))
        } else {
            format!("end process {} and start it again", self.pid)
        }
    }
}

/// Whether the process with this number is still there.
type Alive = fn(u32) -> bool;

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 is sent to nobody; the call only says whether it could be.
    let there = unsafe { libc::kill(pid, 0) } == 0;
    there || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// A server that was ended by force leaves its number in the state folder and Windows gives it out
/// again, so a process that is known to run another program is not the server.
#[cfg(windows)]
fn alive(pid: u32) -> bool {
    program_of(pid).is_some_and(|program| program.is_none_or(|path| path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("ragon.exe"))))
}

/// The program of a process that runs, None inside when Windows does not say it; None when there is
/// no such process.
#[cfg(windows)]
fn program_of(pid: u32) -> Option<Option<PathBuf>> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    let (mut code, mut path) = (0, [0u16; 1024]);
    let mut length = path.len() as u32;
    // SAFETY: the handle is checked before it is used and closed once; the calls write into locals,
    // the path at most `length` characters.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process == 0 {
            return (GetLastError() == ERROR_ACCESS_DENIED).then_some(None);
        }
        let ended = GetExitCodeProcess(process, &mut code) != 0 && code != STILL_ACTIVE as u32;
        let named = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut length) != 0;
        CloseHandle(process);
        (!ended).then(|| named.then(|| String::from_utf16_lossy(&path[..length as usize]).into()))
    }
}

fn target(uid: u32) -> String {
    format!("gui/{uid}/{LAUNCHD_LABEL}")
}

/// Starts each server again whose program was replaced since it began: this account's, and with root
/// everybody's. Returns a line for the person about each.
pub fn restart_replaced() -> Vec<String> {
    restarted(&running().unwrap_or_default(), |uid| {
        let done = ragon_safegit::programs::start("launchctl").args(["kickstart", "-k", &target(uid)]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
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

/// A line for each web server of this machine that is not closed after the node was paired, or may not
/// be: which one it is, and how to start it again. The first character is one the primary passes on to
/// the person (`NODE_SAYS`, dreamference/node/node_certificate.py). `state` is the folder of this
/// account's own server, the only one that can be asked about on Windows. It ends within [`LOOK`], or `within`.
pub fn open_here(state: &Path, within: Duration) -> Vec<String> {
    let state = state.to_owned();
    // The folder may lie on a network share, so reading it can hang as `ps` can.
    #[cfg(windows)]
    let look = move || Some(own(&state, &crate::page_process::windows::Windows).into_iter().collect());
    #[cfg(not(windows))]
    let look = move || {
        drop(state);
        running()
    };
    not_closed(look, alive, Instant::now() + LOOK.min(within))
}

/// The lines about the servers that `look` finds; one line when it finds out nothing until then.
fn not_closed(look: impl FnOnce() -> Option<Vec<WebServer>> + Send + 'static, alive: Alive, until: Instant) -> Vec<String> {
    by(until, &beside(look)).flatten().map_or_else(
        || vec!["⚠️ This node is paired, but the web servers that run there could not be listed. Restart each `ragon web` that was started before the last update.".into()],
        |servers| named(servers, alive, until),
    )
}

/// The server that this account's state folder tells of; None when the page's rule proves that it has
/// ended, also when Windows gave its number to another process.
#[cfg(any(windows, test))]
fn own(state: &Path, machine: &dyn crate::page_process::Machine) -> Option<WebServer> {
    if let Ok(crate::page_process::Found::Stale(_)) = crate::page_process::find(state, machine) {
        return None;
    }
    let (pid, port) = (server_pid(state)?, running_port(state));
    Some(WebServer { uid: 0, account: "this account".into(), pid, agent: false, began: SystemTime::UNIX_EPOCH, program: PathBuf::new(), port })
}

/// Runs `work` in a thread that is not waited for: one that hangs ends with the command.
fn beside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tell, told) = channel();
    std::thread::spawn(move || tell.send(work()));
    told
}

fn by<T>(until: Instant, told: &Receiver<T>) -> Option<T> {
    told.recv_timeout(until.saturating_duration_since(Instant::now())).ok()
}

fn named(servers: Vec<WebServer>, alive: Alive, until: Instant) -> Vec<String> {
    let ask = |server: WebServer| {
        let asked = server.clone();
        (server, beside(move || asked.open(alive, until)))
    };
    let asked: Vec<_> = servers.into_iter().map(ask).collect();
    asked.into_iter().filter_map(|(server, told)| line(&server, by(until, &told).flatten())).collect()
}

fn line(server: &WebServer, open: Option<bool>) -> Option<String> {
    let WebServer { account, pid, port, .. } = server;
    let again = server.again();
    match open {
        Some(false) => None,
        Some(true) => Some(format!(
            "⚠️ This node is paired, but the web server of {account} there (process {pid}, port {port}) is not closed to other machines: \
             it runs an older version. Update that account's ragon if it is older too, then restart the server: {again}"
        )),
        None => Some(format!(
            "⚠️ This node is paired, but it could not be checked whether the web server of {account} there (process {pid}) is closed to other machines. \
             If it was started before the last update, restart it: {again}"
        )),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    fn server(line: &str) -> WebServer {
        server_in(line, SystemTime::UNIX_EPOCH + Duration::from_secs(1 << 30)).unwrap_or_else(|| panic!("{line}"))
    }

    #[test]
    fn a_web_server_is_found_among_the_processes() {
        let agent = server("  501   812     1 02-03:04:05 anna  /Applications/My Tools/ragon web serve --lan --port 8790");
        let began = |age: u64| SystemTime::UNIX_EPOCH + Duration::from_secs((1 << 30) - 1 - age);
        let program = "/Applications/My Tools/ragon".into();
        assert_eq!(agent, WebServer { uid: 501, account: "anna".into(), pid: 812, agent: true, began: began(((2 * 24 + 3) * 60 + 4) * 60 + 5), program, port: 8790 });
        let by_hand = server("502 90 77 00:07 bert ragon web serve");
        assert!(!by_hand.agent && by_hand.port == DEFAULT_PORT && by_hand.began == began(7));
        for other in ["501 1 1 00:07 anna /bin/ragon web status", "501 1 1 00:07 anna grep ragon web serve", "501 1 1 00:07 anna /bin/ragon web server", ""] {
            assert_eq!(server_in(other, SystemTime::now()), None, "{other}");
        }
    }

    /// The real `ps`, a real process and a file that is replaced under it.
    #[test]
    fn an_update_starts_the_web_servers_again_that_run_a_replaced_program() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("ragon");
        std::fs::write(&program, "old").unwrap();
        // Longer than `ps` rounds, so that the process is younger than its file.
        std::thread::sleep(Duration::from_secs(2));
        let mut child = Command::new("bash")
            .args(["-c", "exec -a \"$0 web serve --lan --port 8791\" sleep 60", program.to_str().unwrap()])
            .spawn()
            .unwrap();
        let find = || running().unwrap().into_iter().find(|server| server.program == program);
        let end = Instant::now() + Duration::from_secs(10);
        while find().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        let before = find();
        // An archive's file keeps the time of the build, long before the process began.
        let unpacked = folder.path().join("unpacked");
        std::fs::write(&unpacked, "new").unwrap();
        let built = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&unpacked).unwrap().set_modified(built).unwrap();
        let untouched = before.map(|server| restarted(&[server], |_| panic!("it runs the file that is there")));
        std::fs::rename(&unpacked, &program).unwrap();
        let after = find();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(untouched, Some(Vec::new()), "it is listed and left alone");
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
    }

    fn answer_at(listener: std::net::TcpListener, answer: &str) {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 1024]);
            if !answer.is_empty() {
                let _ = write!(stream, "HTTP/1.1 {answer}");
            }
        }
    }

    /// A server that gives every request `answer`.
    fn answering(answer: &'static str) -> WebServer {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || answer_at(listener, answer));
        WebServer { port, ..server("501 812 1 00:07 anna /usr/local/bin/ragon web serve --lan") }
    }

    #[test]
    fn a_pairing_names_every_web_server_that_does_not_close() {
        let closed = answering("403 Forbidden\r\n\r\n{\"error\":{\"code\":\"primary_only\"}}");
        let old = answering("401 Unauthorized\r\n\r\nsign in");
        let mut ended = Command::new("true").spawn().unwrap();
        ended.wait().unwrap();
        let (_held, port) = silent_port();
        let nobody = WebServer { port, pid: ended.id(), ..old.clone() };
        let other_refusal = answering("403 Forbidden\r\n\r\nthis host name is not served");
        let lines = named(vec![closed, old.clone(), nobody, other_refusal.clone()], alive, Instant::now() + LOOK);
        assert_eq!(lines.len(), 2, "{lines:?}");
        for (line, server) in lines.iter().zip([old, other_refusal]) {
            assert!(line.starts_with("⚠️"), "the primary passes it on: {line}");
            for part in ["anna", &format!("port {}", server.port), "sudo launchctl kickstart -k gui/501/ai.dreamference.ragon-web"] {
                assert!(line.contains(part), "{part}: {line}");
            }
            assert!(!line.contains('\n'));
        }
    }

    /// A port on which nobody answers, for as long as the socket is held: a port that is only free can go
    /// to a server of another test before it is asked.
    fn silent_port() -> (tokio::net::TcpSocket, u16) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = socket.local_addr().unwrap().port();
        (socket, port)
    }

    /// The held port opens.
    fn opened(socket: tokio::net::TcpSocket) -> std::net::TcpListener {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
        let listener = runtime.block_on(async { socket.listen(8).unwrap().into_std().unwrap() });
        listener.set_nonblocking(false).unwrap();
        listener
    }

    /// A server that runs and cannot be asked may be an old one that is open.
    #[test]
    fn a_pairing_names_a_running_server_whose_door_it_cannot_check() {
        let here = WebServer { pid: std::process::id(), ..answering("") };
        let any_port = WebServer { port: 0, ..here.clone() };
        let (_held, port) = silent_port();
        let not_yet = WebServer { port, ..here.clone() };
        for (server, what) in [(any_port, "a port that the system picked"), (not_yet, "no listener yet"), (here, "an answer without a word")] {
            let lines = named(vec![server], alive, Instant::now() + Duration::from_secs(1));
            assert!(lines.len() == 1 && lines[0].starts_with("⚠️") && lines[0].contains("could not be checked"), "{what}: {lines:?}");
            assert!(lines[0].contains("sudo launchctl kickstart -k gui/501/ai.dreamference.ragon-web"), "{what}: {lines:?}");
        }
    }

    #[test]
    fn a_pairing_waits_for_a_server_that_is_starting() {
        let (held, port) = silent_port();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            answer_at(opened(held), "401 Unauthorized\r\n\r\nsign in");
        });
        let starting = WebServer { port, pid: std::process::id(), ..answering("") };
        let lines = named(vec![starting], alive, Instant::now() + LOOK);
        assert!(lines.len() == 1 && lines[0].contains("is not closed"), "{lines:?}");
    }

    /// The primary gives the whole command 60 s, and the certificate is installed by then.
    #[test]
    fn a_slow_answer_does_not_hold_the_pairing_up() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = WebServer { port: listener.local_addr().unwrap().port(), ..answering("") };
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            // A byte now and then: no single wait is long.
            while stream.write_all(b"H").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let closed = answering("403 Forbidden\r\n\r\n{\"error\":{\"code\":\"primary_only\"}}");
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || tell.send(named(vec![slow.clone(), closed, slow], alive, Instant::now() + Duration::from_secs(1))));
        let lines = told.recv_timeout(Duration::from_secs(4)).expect("it ends at its limit");
        assert!(lines.len() == 2 && lines.iter().all(|line| line.contains("could not be checked")), "{lines:?}");
    }
}

/// What does not depend on how the system lists its processes, so on Windows too.
#[cfg(test)]
mod everywhere {
    use super::*;
    use crate::page_process::tests::{Fake, ME, NODE};
    use std::process::Command;

    /// A state folder with what a server on `port` wrote there.
    fn state(pid: u32, port: u16) -> tempfile::TempDir {
        let state = tempfile::tempdir().unwrap();
        std::fs::write(state.path().join("server.json"), format!("{{\"pid\": {pid}, \"port\": {port}}}")).unwrap();
        state
    }

    fn lines_of(state: &Path, alive: Alive) -> Vec<String> {
        lines_on(state, || {
            let machine = Fake::default();
            machine.add(4711, 1, NODE, ME, 500);
            machine
        }, alive)
    }

    /// The lines on the machine that `machine` makes in the thread that looks.
    fn lines_on(state: &Path, machine: fn() -> Fake, alive: Alive) -> Vec<String> {
        let state = state.to_owned();
        not_closed(move || Some(own(&state, &machine()).into_iter().collect()), alive, Instant::now() + Duration::from_secs(1))
    }

    /// The record names process 10, which started at 500.
    #[test]
    fn a_pairing_does_not_name_a_process_that_has_the_number_of_a_server_that_ended() {
        let state = crate::page_process::tests::state(10, Some(500));
        let on = |machine| lines_on(state.path(), machine, |_| true);
        let ours = on(|| {
            let machine = Fake::default();
            machine.add(10, 1, NODE, ME, 500);
            machine
        });
        assert!(ours.len() == 1 && ours[0].contains("process 10"), "{ours:?}");
        // The same program, started later: another server, which has a record of its own.
        let others = on(|| {
            let machine = Fake::default();
            machine.add(10, 1, NODE, ME, 900);
            machine
        });
        assert_eq!(others, Vec::<String>::new());
        // One that nobody can look at may be the server.
        let unread = on(|| {
            let machine = Fake::default();
            machine.add(10, 1, NODE, ME, 500);
            machine.change(10, |program| program.closed = true);
            machine
        });
        assert_eq!(unread.len(), 1, "{unread:?}");
    }

    /// It writes the port it was asked for, and with 0 that is not the one it listens on.
    #[test]
    fn a_pairing_names_this_accounts_server_on_a_port_the_system_picked() {
        let state = state(4711, 0);
        let lines = lines_of(state.path(), |pid| pid == 4711);
        assert!(lines.len() == 1 && lines[0].contains("could not be checked") && lines[0].contains("process 4711"), "{lines:?}");
        assert_eq!(lines_of(state.path(), |_| false), Vec::<String>::new(), "it has ended");
        assert_eq!(lines_of(&state.path().join("none"), |_| true), Vec::<String>::new(), "there never was one");
    }

    /// The state folder may lie on a network share that does not answer.
    #[test]
    fn a_state_folder_that_does_not_answer_does_not_hold_the_pairing_up() {
        let (tell, told) = channel();
        std::thread::spawn(move || {
            let stalled = || {
                std::thread::sleep(Duration::from_secs(30));
                None
            };
            tell.send(not_closed(stalled, |_| true, Instant::now() + Duration::from_millis(500)))
        });
        let lines = told.recv_timeout(Duration::from_secs(10)).expect("it ends at its limit");
        assert!(lines.len() == 1 && lines[0].contains("could not be listed"), "{lines:?}");
    }

    /// Asked of the real system.
    #[test]
    fn a_process_is_there_until_it_ends() {
        let mut child = Command::new(std::env::current_exe().unwrap()).arg("--list").stdout(Stdio::null()).spawn().unwrap();
        child.wait().unwrap();
        #[cfg(unix)]
        assert!(alive(std::process::id()) && !alive(child.id()));
        #[cfg(windows)]
        {
            assert_eq!(program_of(std::process::id()), Some(std::env::current_exe().ok()));
            assert_eq!(program_of(child.id()), None);
            assert!(!alive(std::process::id()), "another program has the number now");
        }
    }
}
