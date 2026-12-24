//! The account that keeps an installed node's key, certificate and pin, on a node without Python
//! (macOS, Windows): the service's own.
//!
//! The service runs as an account that nobody logs in to, and the pairing's SSH reaches the node as
//! another one. So the service makes and keeps these files ([`NodeKeeper`]), and what `ragon node
//! authorize`, `ragon node request` and `ragon node serve-job` need of them goes to it over a local
//! socket, or on Windows a named pipe ([`ServiceNode`]). The key never leaves the service's
//! account. A node whose service runs as the paired account needs none of this; [`NodeFiles`] is
//! either. [`InstalledNode`] says which service it is and where it keeps them, whatever its name.
//!
//! One request is one line, a word and what came on standard input ([`encode`]); the answer is one
//! line with the exit code and what the caller prints on standard output and on standard error.
//! The caller is known by its account, before a byte of it is read.
//!
//! On a Mac: root, the service itself, and whoever administers this machine, whatever the socket's
//! mode. They could change the files with `sudo` anyway; any other account could make the node
//! follow a primary of its own.
//!
//! On Windows: SYSTEM, the administrators, the service itself, and [`PAIRED_ACCOUNT`], the one
//! account a primary can log in to; it administers nothing. The pipe's access list holds them
//! (`ragon_supervisor::named_pipe`).

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ragon_supervisor::cli::{DEFAULT_SERVICE_NAME, default_state_dir};
pub use ragon_supervisor::installed_node::{FoundNode, Unsure};
#[cfg(any(windows, test))]
use ragon_supervisor::installed_node::{Entry, the_one};
#[cfg(unix)]
use ragon_supervisor::job_socket::{current_uid, peer_uid};
use ragon_supervisor::json::{self, Value};
use ragon_supervisor::line_word::{decode, encode};
use ragon_supervisor::macos_launchd::STATE_DIR;

use crate::box_deploy::shell_quote;
use crate::cluster_certificate::{ClusterNode, MAX_BYTES, NODE_FILE, OPERATIONS, PENDING_KEY, READ_OPERATION, TRUST_FILE, directory};
use crate::pairing_request::CERTIFICATE_COMES;
use crate::primary_only::{LOOKUP, Places, certified, primary, tell, turn};
use crate::primary_pin::{self, Pin};

/// The socket in the service's state folder.
#[cfg(unix)]
pub const SOCKET_NAME: &str = "cluster.sock";
/// The account sshd lets a primary into on a Windows node (install.ps1 `$NodeJobAccount`).
pub const PAIRED_ACCOUNT: &str = "RagonJob";
const FOLLOW: &str = "follow";
const UNFOLLOW: &str = "unfollow";
/// Which primary the node follows.
const FOLLOWS: &str = "follows";
/// Whether the node may follow the primary whose key this is.
const ADMISSIBLE: &str = "admissible";
/// Ends the pairing with the primary that is removing the node ([`primary_pin::leave`]).
const LEAVE: &str = "leave";
/// Takes in the pairing that the asking account kept itself ([`ServiceNode::take_over`]).
const TAKE_OVER: &str = "take-over";
/// What [`FOLLOW`] answers when the node had no pin before.
const NEW: &str = "new";
/// [`encode`] makes three characters of one at most.
const LINE_MAX: u64 = 3 * MAX_BYTES + 64;
const REQUEST: Duration = Duration::from_secs(10);
/// Two installs wait for each other.
const ANSWER: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(100);
#[cfg(unix)]
const STRANGER: &str = "this account does not administer this machine, so it cannot pair it; use one that does";
#[cfg(windows)]
const STRANGER: &str = "this account cannot pair this machine; a primary logs in to it as RagonJob";

/// The systems on which the installed node's service has an account of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    Mac,
    Windows,
}

impl System {
    const HERE: System = if cfg!(windows) { System::Windows } else { System::Mac };
}

/// The word as PowerShell reads it back: only between quotes unless every character is plain. It ends
/// such a text at a typographic quote too, and takes any two of them for one. A folder with a blank goes
/// without its last backslash: Windows PowerShell puts `"` behind it, and the program reads `\"` as a
/// quote. Without a blank it adds none, and the root of a volume is another folder without its last one.
fn quote_powershell(word: &str) -> String {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || r"-_.:\/".contains(c)) {
        return word.to_string();
    }
    let mut quoted = String::from("'");
    let word = if word.contains(char::is_whitespace) { word.trim_end_matches('\\') } else { word };
    for c in word.chars() {
        quoted.push(c);
        if is_powershell_quote(c) {
            quoted.push(c);
        }
    }
    quoted + "'"
}

fn is_powershell_quote(c: char) -> bool {
    matches!(c, '\'' | '\u{2018}'..='\u{201b}')
}

/// How the person at an ordinary login starts the installed service `name` whose files are in
/// `state`: the command names what differs from an installation without `--name` and `--state-dir`.
pub fn how_to_start(system: System, name: &str, state: &Path) -> String {
    // Only root starts a LaunchDaemon, and only an administrator a Windows service.
    let (whose, start, usual, quote): (_, _, PathBuf, fn(&str) -> String) = match system {
        System::Mac => ("", "sudo ragon server start", STATE_DIR.into(), shell_quote),
        System::Windows => (" in PowerShell opened as administrator", "ragon server start", default_state_dir(), quote_powershell),
    };
    let mut command = start.to_string();
    if name != DEFAULT_SERVICE_NAME {
        command += &format!(" --name {}", quote(name));
    }
    if state != usual {
        command += &format!(" --state-dir {}", quote(&state.to_string_lossy()));
    }
    format!("Start it{whose} with `{command}` and pair again; after an update, restart it")
}

/// Whether the account `uid` may pair this machine.
#[cfg(unix)]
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
#[cfg(all(unix, not(target_os = "macos")))]
fn in_admin_group(_uid: u32) -> bool {
    false
}

/// The service's side.
pub struct NodeKeeper {
    home: PathBuf,
    /// Where it says whom the node serves alone.
    told: Places,
    /// From when on every program here knows that this service is installed, and reads `told`.
    known_from: Option<Instant>,
    id_file: PathBuf,
    #[cfg(unix)]
    admits: fn(u32) -> bool,
}

impl NodeKeeper {
    /// Keeps the files below `home`, a folder of the service's, for the node whose id is in
    /// `id_file`; `admits` says which accounts may ask ([`administers`]).
    #[cfg(unix)]
    pub fn new(home: &Path, id_file: &Path, admits: fn(u32) -> bool) -> NodeKeeper {
        NodeKeeper { home: home.into(), told: Places::only(home), known_from: None, id_file: id_file.into(), admits }
    }

    /// Keeps the files below `home`, a folder of the service's, for the node whose id is in
    /// `id_file`.
    #[cfg(windows)]
    pub fn new(home: &Path, id_file: &Path) -> NodeKeeper {
        NodeKeeper { home: home.into(), told: Places::only(home), known_from: None, id_file: id_file.into() }
    }

    /// Says whom the node serves alone in `places`, to programs that look up only every [`LOOKUP`]
    /// which service is installed. This one starts now, so a pairing right after the installation
    /// is answered when they have looked again.
    pub fn told_in(self, places: Places) -> NodeKeeper {
        let known_from = Instant::now() + LOOKUP + Duration::from_secs(1); // The lookup takes a moment itself.
        NodeKeeper { told: places, known_from: Some(known_from), ..self }
    }

    /// Serves the pipe of the service `service` in a thread of its own, for as long as the process
    /// runs. Beside SYSTEM and the administrators it admits `accounts` (SIDs, [`paired_accounts`]).
    ///
    /// # Errors
    /// The pipe cannot be made.
    #[cfg(windows)]
    pub fn open(self, service: &str, accounts: &[String]) -> io::Result<()> {
        use ragon_supervisor::named_pipe::{Listener, access_list, name};
        let listener = Listener::open(&name(service), &access_list(accounts).map_err(io::Error::other)?)?;
        let accept = move || {
            loop {
                // One at a time: a pairing asks one thing after the other.
                if listener.serve_next(REQUEST, |caller| self.reply(caller)).is_err() {
                    std::thread::sleep(PAUSE);
                }
            }
        };
        std::thread::Builder::new().name("node-account".into()).spawn(accept).map(|_| ())
    }

    /// Serves `socket` in a thread of its own, for as long as the process runs.
    ///
    /// # Errors
    /// The socket cannot be made.
    #[cfg(unix)]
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

    #[cfg(unix)]
    fn serve(&self, mut stream: &UnixStream) -> io::Result<()> {
        stream.set_read_timeout(Some(REQUEST))?;
        stream.set_write_timeout(Some(REQUEST))?;
        // Asked before a byte is read: a stranger holds nobody up.
        if peer_uid(stream).is_some_and(self.admits) {
            return self.reply(&mut stream);
        }
        writeln!(stream, "1 {} {}", encode(""), encode(STRANGER))
    }

    /// Reads one request and answers it.
    fn reply(&self, stream: &mut (impl Read + Write)) -> io::Result<()> {
        let mut line = String::new();
        BufReader::new((&mut *stream).take(LINE_MAX)).read_line(&mut line)?;
        let (what, input) = line.trim_end_matches('\n').split_once(' ').unwrap_or_default();
        let (code, out, err) = self.answer(what, &decode(input));
        stream.write_all(format!("{code} {} {}\n", encode(&out), encode(&err)).as_bytes())
    }

    /// What the other accounts read of the pairing ([`crate::primary_only::published`]) is said
    /// before this answers. A certificate is written only once that file says that the node is
    /// closed ([`ClusterNode::told_in`]), so whatever fails here leaves at most a node that is
    /// closed until the service's next look.
    fn answer(&self, what: &str, input: &str) -> (i32, String, String) {
        let held = turn();
        let was_open = primary(&self.home).is_none();
        let answer = self.done(what, input);
        let _ = tell(&self.home, &self.told);
        let closes = was_open && primary(&self.home).is_some();
        drop(held);
        if let Some(from) = self.known_from.filter(|_| closes) {
            std::thread::sleep(from.saturating_duration_since(Instant::now()));
        }
        answer
    }

    fn done(&self, what: &str, input: &str) -> (i32, String, String) {
        let id = fs::read_to_string(&self.id_file).ok().map(|id| id.trim().to_string());
        let pin = primary_pin::path(&self.home);
        let done = match what {
            FOLLOW => primary_pin::follow(&pin, input, id.as_deref()).map(|new| if new { NEW.to_string() } else { String::new() }),
            UNFOLLOW => primary_pin::unfollow(&pin, input, id.as_deref()).map(|()| String::new()),
            FOLLOWS => Ok(follows(&pin).map(|primary| format!("={primary}")).unwrap_or_default()),
            LEAVE => primary_pin::leave(&pin).map(|()| String::new()),
            TAKE_OVER => self.take_over(&pin, input, id),
            ADMISSIBLE => primary_pin::admissible(&pin, input, id.as_deref()).map(|pin| pin.primary),
            _ => {
                let (mut out, mut err) = (Vec::new(), Vec::new());
                let code = ClusterNode::new(&self.home, id).told_in(&self.told).serve(what, &mut input.as_bytes(), &mut out, &mut err);
                let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
                return (code, text(out), text(err));
            }
        };
        done.map_or_else(|error| (1, String::new(), error), |out| (0, out, String::new()))
    }
}

impl NodeKeeper {
    /// Takes in the pin and the certificate that the paired account kept itself, when this service
    /// has no pin. The account could pin any primary then, so it decides nothing more by this. What
    /// is printed: why the certificate was refused; the primary sends another one.
    fn take_over(&self, pin: &Path, input: &str, id: Option<String>) -> Result<String, String> {
        let sent = json::parse(input)?;
        let field = |name: &str| sent.get(name).and_then(Value::as_str).unwrap_or_default();
        let mut said = String::new();
        primary_pin::take_over(pin, field("pin"), id.as_deref(), || {
            if !field("own").is_empty() {
                said = ClusterNode::new(&self.home, id.clone()).told_in(&self.told).take_over(field("own"), field("trust")).err().unwrap_or_default();
            }
        })?;
        Ok(said)
    }
}

/// The id of the primary the pin at `pin` names, empty for a pin that names none or cannot be read;
/// None without a pin.
fn follows(pin: &Path) -> Option<String> {
    Pin::read(pin).map_or_else(|_| Some(String::new()), |pin| pin.map(|pin| pin.primary))
}

/// The accounts (SIDs) that may ask this process, the service, beside SYSTEM and the administrators:
/// its own, and [`PAIRED_ACCOUNT`] where this machine has it.
///
/// # Errors
/// This process does not know its own account.
#[cfg(windows)]
pub fn paired_accounts() -> io::Result<Vec<String>> {
    let own = ragon_supervisor::windows_service::current_user_sid()?;
    // With the machine's name: never the account of that name in a domain.
    let machine = std::env::var("COMPUTERNAME").unwrap_or_default();
    let paired = ragon_supervisor::sidecar_run::account_sid(&format!(r"{machine}\{PAIRED_ACCOUNT}")).ok();
    Ok([own].into_iter().chain(paired).collect())
}

/// The installed node on this machine whose service has an account of its own.
#[derive(Clone, Debug)]
pub struct InstalledNode {
    /// How the paired account asks the service.
    pub service: ServiceNode,
    /// The service's state folder, which holds the key, the certificate and the pin.
    pub state: PathBuf,
    /// The program it runs.
    pub program: PathBuf,
}

impl InstalledNode {
    /// Looks it up in what the system starts, whatever its `--name` and `--state-dir`. None when
    /// there is none, and on a system whose node runs as the paired account.
    ///
    /// # Errors
    /// It cannot be found out, or two nodes are installed.
    pub fn find() -> Result<Option<InstalledNode>, Unsure> {
        #[cfg(target_os = "macos")]
        return InstalledNode::in_plists(Path::new(ragon_supervisor::macos_launchd::DAEMONS_DIR));
        #[cfg(windows)]
        return Ok(among(&services::command_lines().map_err(Unsure::Unread)?)?.map(|FoundNode { name, program, state }| InstalledNode {
            service: ServiceNode::new(&name).in_folder(&state),
            state,
            program,
        }));
        #[cfg(not(any(target_os = "macos", windows)))]
        Ok(None)
    }

    /// The state folder of a service that was installed without `--state-dir`.
    pub fn usual_state() -> PathBuf {
        ragon_supervisor::cli::default_state_dir()
    }

    /// The node among the services of a Mac, whose files are in `daemons`.
    ///
    /// # Errors
    /// As [`InstalledNode::find`].
    #[cfg(unix)]
    pub fn in_plists(daemons: &Path) -> Result<Option<InstalledNode>, Unsure> {
        let node = ragon_supervisor::macos_launchd::daemon_node(daemons)?;
        Ok(node.map(|FoundNode { name, program, state }| InstalledNode { service: ServiceNode::new(&state).named(&name), state, program }))
    }
}

/// The node among Windows services (name, command line): the one that `server install` made.
#[cfg(any(windows, test))]
fn among(services: &[(String, String)]) -> Result<Option<FoundNode>, Unsure> {
    let entry = |(name, line): &(String, String)| {
        let words = split_windows(line);
        let at = words.windows(3).position(|three| three == ["server", "run", "--service"])?;
        Some(match ragon_supervisor::cli::parse(&words[at + 1..]) {
            Ok(options) => Entry::Node(FoundNode { name: name.clone(), program: PathBuf::from(&words[0]), state: options.state_dir }),
            Err(error) => Entry::Unclear(format!("the service {name}: {error}")),
        })
    };
    the_one(services.iter().filter_map(entry).collect(), |one, other| {
        format!("two nodes are installed on this PC, the services {} and {}; keep one", one.name, other.name)
    })
}

/// The words of a Windows command line, as `CommandLineToArgvW` reads what
/// `ragon_supervisor::cli::quote_windows_arg` wrote.
#[cfg(any(windows, test))]
fn split_windows(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut slashes) = (Vec::new(), None::<String>, false, 0);
    for c in line.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        let before = std::mem::take(&mut slashes);
        if before > 0 {
            // Before a quote, two are one.
            word.get_or_insert_default().push_str(&"\\".repeat(if c == '"' { before / 2 } else { before }));
        }
        match c {
            '"' if before % 2 == 1 => word.get_or_insert_default().push('"'),
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            ' ' | '\t' if !quoted => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    if slashes > 0 {
        word.get_or_insert_default().push_str(&"\\".repeat(slashes));
    }
    words.extend(word);
    words
}

/// The command lines of the installed services, from the registry: every account may read them
/// there, while the service manager lists its services to nobody who came over SSH.
#[cfg(windows)]
mod services {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    type Key = isize;
    const LOCAL_MACHINE: Key = 0x8000_0002_u32 as i32 as Key;
    const READ: u32 = 0x0002_0019;
    /// A plain or an expandable text, given as it is written.
    const TEXT: u32 = 0x1000_0000 | 0x2 | 0x4;
    const DONE: i32 = 0;
    const NO_MORE: i32 = 259;
    const NAME_MAX: usize = 256;
    /// Characters of the longest command line Windows takes.
    const LINE_MAX: usize = 32_768;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(key: Key, path: *const u16, options: u32, access: u32, opened: *mut Key) -> i32;
        fn RegEnumKeyExW(key: Key, index: u32, name: *mut u16, length: *mut u32, reserved: *const u32, class: *mut u16, class_length: *mut u32, written: *mut c_void) -> i32;
        fn RegGetValueW(key: Key, path: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, size: *mut u32) -> i32;
        fn RegCloseKey(key: Key) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// (name, command line) of each service that has one this account may read.
    pub fn command_lines() -> Result<Vec<(String, String)>, String> {
        let failed = |code: i32| format!("the installed services cannot be read: {}", std::io::Error::from_raw_os_error(code));
        let (path, value) = (wide(r"SYSTEM\CurrentControlSet\Services"), wide("ImagePath"));
        let mut services: Key = 0;
        // SAFETY: the path ends in a NUL; the key is written before it is used and closed once.
        let opened = unsafe { RegOpenKeyExW(LOCAL_MACHINE, path.as_ptr(), 0, READ, &mut services) };
        if opened != DONE {
            return Err(failed(opened));
        }
        let (mut lines, mut line) = (Vec::new(), vec![0u16; LINE_MAX]);
        let ended = (0u32..).find_map(|index| {
            let mut name = [0u16; NAME_MAX];
            let (mut length, mut size) = (NAME_MAX as u32, (LINE_MAX * 2) as u32);
            // SAFETY: each buffer lives through the call, which gets its true size and keeps to it;
            // the name ends in a NUL.
            let read = unsafe {
                let listed = RegEnumKeyExW(services, index, name.as_mut_ptr(), &mut length, null(), null_mut(), null_mut(), null_mut());
                if listed != DONE {
                    return Some(listed);
                }
                RegGetValueW(services, name.as_ptr(), value.as_ptr(), TEXT, null_mut(), line.as_mut_ptr().cast(), &mut size)
            };
            if read == DONE {
                let text = String::from_utf16_lossy(&line[..size as usize / 2]);
                lines.push((String::from_utf16_lossy(&name[..length as usize]), text.trim_end_matches('\0').to_string()));
            }
            None
        });
        // SAFETY: opened above.
        unsafe { RegCloseKey(services) };
        match ended {
            Some(NO_MORE) => Ok(lines),
            other => Err(failed(other.unwrap_or_default())),
        }
    }
}

/// The paired account's side: the node whose files the service keeps.
#[derive(Clone, Debug)]
pub struct ServiceNode {
    /// The service's name and state folder, by which it is started.
    name: String,
    state: PathBuf,
    /// The process to find at the pipe's other end; None: the installed service's.
    #[cfg(windows)]
    process: Option<u32>,
}

impl ServiceNode {
    /// The node whose service has this name.
    #[cfg(windows)]
    pub fn new(service: &str) -> ServiceNode {
        ServiceNode { name: service.into(), state: default_state_dir(), process: None }
    }

    /// The same, with its files in `state`.
    #[cfg(windows)]
    pub fn in_folder(self, state: &Path) -> ServiceNode {
        ServiceNode { state: state.into(), ..self }
    }

    /// The same, served by the process `process` instead of an installed service.
    #[cfg(windows)]
    pub fn served_by(self, process: u32) -> ServiceNode {
        ServiceNode { process: Some(process), ..self }
    }

    /// The node whose service keeps its socket in `state`.
    #[cfg(unix)]
    pub fn new(state: &Path) -> ServiceNode {
        ServiceNode { name: DEFAULT_SERVICE_NAME.into(), state: state.into() }
    }

    /// The same, installed under the name `name`.
    #[cfg(unix)]
    pub fn named(self, name: &str) -> ServiceNode {
        ServiceNode { name: name.into(), ..self }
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
        let new = self.said(FOLLOW, public_key)? == NEW;
        grant().inspect_err(|_| {
            if new {
                let _ = self.ask(UNFOLLOW, public_key);
            }
        })
    }

    /// Hands the service the pairing that this account, whose home is `home`, kept itself before
    /// the service did: the pin, when it names its primary, and the key with its certificate. The
    /// service takes them only while it has no pin; either way nothing of them stays here, so a
    /// pairing that ended does not come back. Returns why the certificate was not taken, if so.
    ///
    /// # Errors
    /// The service did not take the pairing, and it stays here; or it could not be deleted here.
    pub fn take_over(&self, home: &Path) -> Result<String, String> {
        let (pin, folder) = (primary_pin::path(home), directory(home));
        if follows(&pin).is_none_or(|primary| primary.is_empty()) {
            return Ok(String::new());
        }
        let read = |path: &Path| fs::read_to_string(path).unwrap_or_default();
        let fields = [("pin", read(&pin)), ("own", read(&folder.join(NODE_FILE))), ("trust", read(&folder.join(TRUST_FILE)))];
        let sent = Value::Object(fields.into_iter().map(|(name, text)| (name.to_string(), Value::str(text))).collect());
        let said = self.said(TAKE_OVER, &sent.to_json())?;
        // The pin last: while it is here, the next call goes on.
        for file in [folder.join(NODE_FILE), folder.join(PENDING_KEY), pin] {
            match fs::remove_file(&file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(format!("could not delete {}: {error}", file.display())),
                _ => {}
            }
        }
        Ok(said)
    }

    /// What the service answers, when it does what it is asked.
    fn said(&self, what: &str, input: &str) -> Result<String, String> {
        match self.ask(what, input)? {
            (0, said, _) => Ok(said),
            (_, _, reason) => Err(reason),
        }
    }

    fn ask(&self, what: &str, input: &str) -> Result<(i32, String, String), String> {
        let answer = self
            .send(&format!("{what} {}\n", encode(input)))
            .map_err(|error| format!("the node's service does not answer ({error}). {}", how_to_start(System::HERE, &self.name, &self.state)))?;
        let parts: Vec<&str> = answer.trim_end_matches('\n').split(' ').collect();
        match parts[..] {
            [code, out, err] => code.parse().ok().map(|code| (code, decode(out), decode(err))),
            _ => None,
        }
        .ok_or_else(|| "the node's service gave no answer that can be read".to_string())
    }

    #[cfg(windows)]
    fn send(&self, line: &str) -> io::Result<String> {
        use ragon_supervisor::{named_pipe, windows_service};
        let process = match self.process {
            Some(process) => process,
            None => windows_service::query(&self.name)?.map(|service| service.pid).filter(|pid| *pid != 0).ok_or(io::ErrorKind::NotConnected)?,
        };
        match named_pipe::call(&named_pipe::name(&self.name), process, line, ANSWER) {
            // Windows lets a stranger write nothing at all.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(format!("1 {} {}\n", encode(""), encode(STRANGER))),
            answer => answer,
        }
    }

    #[cfg(unix)]
    fn send(&self, line: &str) -> io::Result<String> {
        let mut stream = UnixStream::connect(self.state.join(SOCKET_NAME))?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(REQUEST))?;
        // A service that refuses this account answers without reading the request.
        let sent = stream.write_all(line.as_bytes());
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        if answer.is_empty() { sent.and(Err(io::ErrorKind::UnexpectedEof.into())) } else { Ok(answer) }
    }
}

/// A node's key, certificate and pin, wherever they are kept.
#[derive(Clone, Debug)]
pub enum NodeFiles {
    /// In the home of the account this runs as; the node's id.
    Own(PathBuf, Option<String>),
    /// By the node's service.
    Service(ServiceNode),
}

impl NodeFiles {
    fn own(home: &Path, id: &Option<String>) -> ClusterNode {
        ClusterNode::new(home, id.clone())
    }

    /// Answers a certificate operation of `serve-job` ([`ClusterNode::serve`]).
    pub fn serve(&self, operation: &str, source: &mut dyn Read, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
        match self {
            NodeFiles::Own(home, id) => NodeFiles::own(home, id).serve(operation, source, out, err),
            NodeFiles::Service(service) => service.serve(operation, source, out, err),
        }
    }

    /// Pins the primary whose pairing key this is, and authorises the key with `grant`
    /// ([`primary_pin::keep`]).
    ///
    /// # Errors
    /// Why the key must not be authorised, or what `grant` answered.
    pub fn keep(&self, public_key: &str, grant: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        match self {
            NodeFiles::Own(home, id) => primary_pin::keep(&primary_pin::path(home), public_key, id.as_deref(), grant),
            NodeFiles::Service(service) => service.keep(public_key, grant),
        }
    }

    /// Stops following this primary, whose key is no longer here ([`primary_pin::unfollow`]). A node
    /// that follows another one stays as it is.
    ///
    /// # Errors
    /// The pin could not be deleted, or the service does not answer.
    pub fn unfollow(&self, primary: &str) -> Result<(), String> {
        match self {
            NodeFiles::Own(home, id) => primary_pin::unfollow(&primary_pin::path(home), primary, id.as_deref()),
            NodeFiles::Service(service) => service.said(UNFOLLOW, primary).map(|_| ()),
        }
    }

    /// The primary this node follows, empty when its pin names none; None when it follows nobody.
    ///
    /// # Errors
    /// The service does not say.
    pub fn follows(&self) -> Result<Option<String>, String> {
        match self {
            NodeFiles::Own(home, _) => Ok(follows(&primary_pin::path(home))),
            NodeFiles::Service(service) => Ok(service.said(FOLLOWS, "")?.strip_prefix('=').map(str::to_string)),
        }
    }

    /// Whether this node holds its cluster's certificate. Without it the primary does not reach it,
    /// and its ports stay open to the network.
    ///
    /// # Errors
    /// The service does not say.
    pub fn certified(&self) -> Result<bool, String> {
        match self {
            NodeFiles::Own(home, _) => Ok(certified(home)),
            NodeFiles::Service(service) => {
                let held = json::parse(&service.said(READ_OPERATION, "")?)?;
                Ok(held.get("certificate").and_then(Value::as_str).is_some_and(|certificate| !certificate.is_empty()))
            }
        }
    }

    /// Ends the pairing with the primary that is removing this node ([`primary_pin::leave`]).
    ///
    /// # Errors
    /// The pin could not be deleted, or the service does not answer.
    pub fn leave(&self) -> Result<(), String> {
        match self {
            NodeFiles::Own(home, _) => primary_pin::leave(&primary_pin::path(home)),
            NodeFiles::Service(service) => service.said(LEAVE, "").map(|_| ()),
        }
    }

    /// The primary whose pairing key this is, when this node may follow it
    /// ([`primary_pin::admissible`]).
    ///
    /// # Errors
    /// Why it may not.
    pub fn admissible(&self, public_key: &str) -> Result<String, String> {
        match self {
            NodeFiles::Own(home, id) => primary_pin::admissible(&primary_pin::path(home), public_key, id.as_deref()).map(|pin| pin.primary),
            NodeFiles::Service(service) => service.said(ADMISSIBLE, public_key),
        }
    }

    /// The request for a certificate that a pairing sends along with its proof.
    ///
    /// # Errors
    /// The key could not be made or kept, or the service does not answer.
    pub fn certificate_request(&self) -> Result<String, String> {
        match self {
            NodeFiles::Own(home, id) => NodeFiles::own(home, id).certificate_request(),
            NodeFiles::Service(service) => {
                let held = json::parse(&service.said(READ_OPERATION, "")?)?;
                held.get("request").and_then(Value::as_str).map(str::to_string).ok_or_else(|| "the node's service sent no request".into())
            }
        }
    }

    /// Installs the certificate that a primary answered a pairing with.
    ///
    /// # Errors
    /// It is refused or could not be written. The service takes no certificate this way: this one
    /// carries no signature of the primary, so the service would have to believe whoever asks.
    pub fn install_paired(&self, certificate: &str, trust: &str) -> Result<(), String> {
        match self {
            NodeFiles::Own(home, id) => NodeFiles::own(home, id).install_paired(certificate, trust),
            NodeFiles::Service(_) => Err(format!("the node's service takes it from the primary only; {CERTIFICATE_COMES}")),
        }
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

#[cfg(test)]
mod files_tests {
    use super::*;

    const PRIMARY: &str = "0123abcd-0123-4abc-8abc-0123456789ab";

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("ragon-node-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn pin(home: &Path, text: &str) {
        let file = primary_pin::path(home);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    #[test]
    fn a_pin_that_names_nobody_is_not_the_same_as_no_pin() {
        let home = folder("own");
        let files = NodeFiles::Own(home.clone(), None);
        assert_eq!(files.follows(), Ok(None));
        pin(&home, "not a pin");
        assert_eq!(files.follows(), Ok(Some(String::new())), "it follows somebody, so no other may take it");
        fs::remove_dir_all(home).unwrap();
    }

    /// What the service answers, without a socket or a pipe between.
    #[test]
    fn the_service_answers_what_the_account_would_find_itself() {
        let home = folder("service");
        #[cfg(unix)]
        let keeper = NodeKeeper::new(&home, &home.join("node-id"), administers);
        #[cfg(windows)]
        let keeper = NodeKeeper::new(&home, &home.join("node-id"));
        let ask = |line: String| {
            let mut stream = Both(io::Cursor::new(line.into_bytes()), Vec::new());
            keeper.reply(&mut stream).unwrap();
            String::from_utf8(stream.1).unwrap()
        };
        assert_eq!(ask(format!("{FOLLOWS} \n")), "0  \n");
        pin(&home, "not a pin");
        assert_eq!(ask(format!("{FOLLOWS} \n")), format!("0 {} \n", encode("=")));
        assert!(ask(format!("{ADMISSIBLE} {}\n", encode(PRIMARY))).starts_with("1 "), "no key of a primary");
        assert!(ask(format!("{FOLLOW} {}\n", encode("ssh-ed25519 AAAA somebody"))).starts_with("1 "));
        assert!(!ask("delete-everything \n".into()).starts_with("0 "));
        fs::remove_dir_all(home).unwrap();
    }

    /// A look of the service that began before a pairing must not say afterwards what it found, so
    /// each waits for the other's [`turn`], held here.
    #[test]
    fn a_look_and_a_pairing_each_wait_until_the_other_has_said_what_is_so() {
        use crate::link_report::Identity;
        use crate::node_doors::{NodeDoors, Ports};
        use std::sync::mpsc::channel;
        let home = folder("turn");
        #[cfg(unix)]
        let keeper = NodeKeeper::new(&home, &home.join("node-id"), administers);
        #[cfg(windows)]
        let keeper = NodeKeeper::new(&home, &home.join("node-id"));
        let identity = Identity { node_id: None, version: String::new(), build: None };
        let doors = NodeDoors::new(&home, Ports::of(1), identity, Box::new(|_| ()));
        let (done, ended) = channel();
        let look = done.clone();
        let held = turn();
        let places = Places::only(&home);
        let threads = [
            std::thread::spawn(move || look.send(drop(doors.told_in(places))).unwrap()),
            std::thread::spawn(move || done.send(drop(keeper.answer(FOLLOWS, ""))).unwrap()),
        ];
        assert!(ended.recv_timeout(Duration::from_millis(300)).is_err(), "one of them did not wait");
        assert!(!home.join(crate::primary_only::FACT_FILE).exists());
        drop(held);
        threads.into_iter().for_each(|thread| thread.join().unwrap());
        assert!(home.join(crate::primary_only::FACT_FILE).exists());
        fs::remove_dir_all(home).unwrap();
    }

    /// Tracker #1559: its key is gone, so it can pair again only once the node follows it no more.
    #[test]
    fn a_primary_is_unfollowed_by_its_id_and_no_other_is() {
        let home = folder("unfollow");
        let held = format!("Primary-Node: {PRIMARY}\n-----BEGIN PUBLIC KEY-----\n");
        let files = NodeFiles::Own(home.clone(), None);
        assert_eq!(files.unfollow(PRIMARY), Ok(()), "it follows nobody");
        #[cfg(unix)]
        let keeper = NodeKeeper::new(&home, &home.join("node-id"), administers);
        #[cfg(windows)]
        let keeper = NodeKeeper::new(&home, &home.join("node-id"));
        let own = |id: &str| files.unfollow(id).unwrap();
        let service = |id: &str| assert_eq!(keeper.answer(UNFOLLOW, id).0, 0);
        for unfollow in [&own as &dyn Fn(&str), &service] {
            pin(&home, &held);
            unfollow("another-primary");
            assert_eq!(files.follows(), Ok(Some(PRIMARY.to_string())));
            unfollow(PRIMARY);
            assert_eq!(files.follows(), Ok(None));
        }
        fs::remove_dir_all(home).unwrap();
    }

    /// As `server install` registers the service.
    fn service_line(name: &str, state: &str) -> String {
        let run = ["run", "--service", "--name", name, "--state-dir", state, "--", r"C:\x y\ragon-serve.exe", "--state-dir", "no"];
        let opts = ragon_supervisor::cli::parse(&run.map(String::from)).unwrap();
        let words = ragon_supervisor::cli::run_args(&opts, true);
        let words = std::iter::once(r"C:\Program Files\Ragon\ragon.exe".to_string()).chain(words);
        words.map(|word| ragon_supervisor::cli::quote_windows_arg(&word)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_installed_service_is_found_by_what_it_runs_whatever_its_name() {
        let other = |name: &str, line: &str| (name.to_string(), line.to_string());
        let others = [
            other("EventLog", r"%SystemRoot%\System32\svchost.exe -k LocalServiceNetworkRestricted -p"),
            other("db", r#""C:\db\db.exe" server run --config C:\db"#),
        ];
        assert_eq!(among(&others), Ok(None));
        let node = |name: &str, state: &str| (name.to_string(), service_line(name, state));
        for (name, state) in [("ragon-node", r"C:\ProgramData\Ragon\node"), ("custom-node", r"D:\my nodes\one\")] {
            let services = [&others[..], &[node(name, state)]].concat();
            let node = FoundNode { name: name.into(), program: r"C:\Program Files\Ragon\ragon.exe".into(), state: state.into() };
            assert_eq!(among(&services), Ok(Some(node)));
        }
        let two = [node("ragon-node", r"C:\a"), node("custom-node", r"C:\b")];
        let Err(Unsure::Several { reason, nodes: Some(nodes) }) = among(&two) else { panic!("two") };
        assert!(reason.contains("ragon-node") && reason.contains("custom-node"), "{reason}");
        assert_eq!(nodes.iter().map(|node| node.state.to_str().unwrap()).collect::<Vec<_>>(), [r"C:\a", r"C:\b"]);
        let newer = [other("ragon-node", "ragon.exe server run --service --unheard-of")];
        let unclear = |found| matches!(found, Err(Unsure::Several { nodes: None, .. }));
        assert!(unclear(among(&newer)), "never the login account instead");
        assert!(unclear(among(&[&newer[..], &two].concat())));
    }

    /// The words of a command line as PowerShell reads them; it may use nothing that this does not know.
    #[cfg(unix)]
    fn powershell_words(line: &str) -> Vec<String> {
        let (mut words, mut chars) = (Vec::new(), line.chars().peekable());
        while let Some(first) = chars.next() {
            let mut word = String::new();
            if is_powershell_quote(first) {
                loop {
                    let c = chars.next().expect("PowerShell waits for the closing quote");
                    if is_powershell_quote(c) && chars.next_if(|c| is_powershell_quote(*c)).is_none() {
                        break;
                    }
                    word.push(c);
                }
                assert!(chars.next().is_none_or(|c| c == ' '), "{line}");
                assert!(!word.contains(char::is_whitespace) || !word.ends_with('\\'), "{line}");
            } else {
                word.push(first);
                word.extend(std::iter::from_fn(|| chars.next_if(|c| *c != ' ')));
                chars.next();
                assert!(word.chars().all(|c| c.is_ascii_alphanumeric() || r"-_.:\/".contains(c)), "{word} in {line}");
            }
            words.push(word);
        }
        words
    }

    /// Folders that a person can give a node on Windows.
    const WINDOWS_FOLDERS: [&str; 7] = [
        r"D:\nodes\one",
        r"D:\my nodes\one\",
        r"D:\O'Brien\node",
        r"D:\O'Brien's nodes\",
        r"D:\$home (x)\node",
        r"D:\a;b,c\node",
        r"\\?\Volume{26a21bda-a627-11d7-9931-806e6f6e6963}\",
    ];

    /// The folder as the program gets it: a last backslash behind a blank is left out.
    fn as_given(folder: &str) -> &str {
        if folder.contains(' ') { folder.trim_end_matches('\\') } else { folder }
    }

    /// The command between the backticks, as the words its shell reads.
    #[cfg(unix)]
    fn typed(system: System, said: &str) -> Vec<String> {
        let command = said.split('`').nth(1).expect("a command");
        if system == System::Windows {
            return powershell_words(command);
        }
        let read = std::process::Command::new("sh").args(["-c", &format!("printf '%s\\n' {command}")]).output().unwrap();
        String::from_utf8(read.stdout).unwrap().lines().map(str::to_string).collect()
    }

    /// Tracker #1559: it named the service and the folder of an installation without `--name` and
    /// `--state-dir`, whichever was installed.
    #[cfg(unix)]
    #[test]
    fn the_start_that_is_named_starts_the_installed_service() {
        let usual = default_state_dir();
        let cases = [
            (System::Mac, "ragon-node", Path::new(STATE_DIR)),
            (System::Mac, "my-node", Path::new("/a & b's <c>")),
            (System::Windows, "ragon-node", usual.as_path()),
            (System::Windows, "custom-node", Path::new("D:\\O\u{2019}Brien\\node")),
        ];
        let folders = WINDOWS_FOLDERS.map(|folder| (System::Windows, "custom-node", Path::new(folder)));
        for (system, name, state) in cases.into_iter().chain(folders) {
            let said = how_to_start(system, name, state);
            let mut words = typed(system, &said);
            // The login it is shown to is not root, and no administrator on Windows.
            match system {
                System::Mac => assert_eq!(words.remove(0), "sudo", "{said}"),
                System::Windows => assert!(said.contains("in PowerShell opened as administrator"), "{said}"),
            }
            assert_eq!(words[..2], ["ragon", "server"], "{said}");
            let read = ragon_supervisor::cli::parse(&words[2..]).unwrap();
            assert_eq!((read.command.as_str(), read.name.as_str()), ("start", name), "{said}");
            let own = words.iter().any(|word| word == "--state-dir");
            let state = if system == System::Windows { Path::new(as_given(state.to_str().unwrap())) } else { state };
            assert!(if own { read.state_dir.as_os_str() == state.as_os_str() } else { name == "ragon-node" }, "{said}");
        }
    }

    /// The same, read by the real PowerShell and given to a program: `cmd` shows the line it gets.
    #[cfg(windows)]
    #[test]
    fn powershell_gives_the_start_that_is_named_whole() {
        let answers = WINDOWS_FOLDERS.map(|folder| {
            let said = how_to_start(System::Windows, "custom-node", Path::new(folder));
            let command = said.split('`').nth(1).unwrap().replacen("ragon ", "cmd.exe /d /c echo ", 1);
            std::thread::spawn(move || {
                let args = ["-NoProfile", "-NonInteractive", "-Command", &command];
                let out = std::process::Command::new("powershell.exe").args(args).output().unwrap();
                (said, String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
            })
        });
        for (folder, answer) in WINDOWS_FOLDERS.iter().zip(answers) {
            let (said, line) = answer.join().unwrap();
            let expected = ["server", "start", "--name", "custom-node", "--state-dir", as_given(folder)];
            assert_eq!(split_windows(line.trim_end()), expected, "{said}\n{line}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_service_is_started_by_its_own_name() {
        use ragon_supervisor::macos_launchd::{Daemon, label_for, plist};
        let (daemons, state) = (folder("daemons"), folder("own state"));
        let words = ["ragon", "server", "run", "--name", "my-node", "--state-dir", state.to_str().unwrap(), "--", "engine"].map(String::from);
        let job = Daemon::new("my-node", words.to_vec(), "/x");
        fs::write(daemons.join(format!("{}.plist", label_for("my-node"))), plist(&job)).unwrap();
        let files = NodeFiles::Service(InstalledNode::in_plists(&daemons).unwrap().unwrap().service);
        let said = files.follows().unwrap_err();
        let expected = ["sudo", "ragon", "server", "start", "--name", "my-node", "--state-dir", state.to_str().unwrap()];
        assert_eq!(typed(System::Mac, &said), expected, "{said}");
        fs::remove_dir_all(daemons).unwrap();
        fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn a_windows_command_line_is_split_as_it_was_quoted() {
        let words = ["plain", "", "two words", r"C:\end\", r"C:\an end\", r#"a "quoted" word"#, r#"slash\"quote"#, r"\\host\share", "tab\there"];
        let line = words.map(ragon_supervisor::cli::quote_windows_arg).join(" ");
        assert_eq!(split_windows(&line), words);
        assert_eq!(split_windows("  a   b  "), ["a", "b"]);
    }

    /// Needs no administrator: any account may read them.
    #[cfg(windows)]
    #[test]
    fn the_command_lines_of_this_pcs_services_are_read() {
        let services = services::command_lines().unwrap();
        let log = services.iter().find(|(name, _)| name.eq_ignore_ascii_case("EventLog")).expect("every Windows has it");
        assert!(log.1.to_ascii_lowercase().contains("svchost.exe"), "{log:?}");
        assert_eq!(InstalledNode::find().unwrap().is_some(), services.iter().any(|(_, line)| line.contains("server run --service")));
    }

    struct Both(io::Cursor<Vec<u8>>, Vec<u8>);

    impl Read for Both {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            self.0.read(bytes)
        }
    }

    impl Write for Both {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.1.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Needs no administrator and no service: this account asks this process.
    #[cfg(windows)]
    #[test]
    fn the_paired_account_asks_the_service_over_its_pipe() {
        let home = folder("pipe");
        let service = format!("test-node-{}", std::process::id());
        NodeKeeper::new(&home, &home.join("node-id")).open(&service, &paired_accounts().unwrap()).unwrap();
        let files = NodeFiles::Service(ServiceNode::new(&service).served_by(std::process::id()));
        assert_eq!(files.follows(), Ok(None));
        assert!(files.certificate_request().unwrap().contains("CERTIFICATE REQUEST"));
        assert!(crate::cluster_certificate::directory(&home).join("node.key").is_file());
        assert!(files.install_paired("", "").is_err());
        let stranger = NodeFiles::Service(ServiceNode::new(&service).served_by(std::process::id() + 1));
        assert!(stranger.follows().is_err(), "another process holds the pipe");
    }
}
