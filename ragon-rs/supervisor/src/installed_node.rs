//! Which node is installed on this machine, judged from what the system starts: the plists of a Mac
//! ([`crate::macos_launchd::daemon_node`]), the services of Windows ([`among`]).

use std::fmt;
use std::path::PathBuf;

/// A node's service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundNode {
    pub name: String,
    /// The program it runs.
    pub program: PathBuf,
    pub state: PathBuf,
}

/// Why it is not known which node is installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsure {
    /// This account may not look, so nothing is known, not even whether there is one.
    Unread(String),
    /// There are several, or one that does not say where its state folder is or may not be read. Nothing
    /// that is said elsewhere, as in the usual folder, is known to be about it.
    Several {
        reason: String,
        /// All of them; None when one of them does not say it, or may not be read.
        nodes: Option<Vec<FoundNode>>,
    },
}

impl fmt::Display for Unsure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Unsure::Unread(reason) | Unsure::Several { reason, .. }) = self;
        f.write_str(reason)
    }
}

impl From<Unsure> for String {
    fn from(unsure: Unsure) -> String {
        unsure.to_string()
    }
}

/// What one entry of the system says.
#[derive(Clone, Debug)]
pub enum Entry {
    Node(FoundNode),
    /// It may be a node, and this account may not read it.
    Unread(String),
    /// It does not say what it runs, or where.
    Unclear(String),
}

/// The one node among `entries`, None without any; `two` says that there are these two.
///
/// # Errors
/// It is not known which one it is.
pub fn the_one(entries: Vec<Entry>, two: impl Fn(&FoundNode, &FoundNode) -> String) -> Result<Option<FoundNode>, Unsure> {
    let (mut nodes, mut unknown) = (Vec::new(), None);
    for entry in entries {
        match entry {
            Entry::Node(node) => nodes.push(node),
            Entry::Unread(reason) | Entry::Unclear(reason) => unknown = unknown.or(Some(reason)),
        }
    }
    match (unknown, &nodes[..]) {
        (Some(reason), _) => Err(Unsure::Several { reason, nodes: None }),
        (None, [one, other, ..]) => Err(Unsure::Several { reason: two(one, other), nodes: Some(nodes) }),
        (None, _) => Ok(nodes.pop()),
    }
}

/// The installed node on this machine whose service has an account of its own, looked up in what the
/// system starts, whatever its `--name` and `--state-dir`. None when there is none, and on a system
/// whose node runs as the paired account.
///
/// # Errors
/// It cannot be found out, or two nodes are installed.
pub fn find() -> Result<Option<FoundNode>, Unsure> {
    #[cfg(target_os = "macos")]
    return crate::macos_launchd::daemon_node(std::path::Path::new(crate::macos_launchd::DAEMONS_DIR));
    #[cfg(windows)]
    return among(&services::command_lines().map_err(Unsure::Unread)?);
    #[cfg(not(any(target_os = "macos", windows)))]
    Ok(None)
}

/// A Windows service: its name, and its command line or what is known without that.
pub type Service = (String, Result<String, Closed>);

/// A Windows service whose command line this account cannot read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Closed {
    pub reason: String,
    /// What `services.msc` calls it, or why that cannot be read. The service manager tells it without
    /// asking the service's own access list.
    pub display: Result<String, String>,
}

/// What `server install` has every node's service called in `services.msc`, whatever its `--name`.
pub const DISPLAY_NAME: &str = "Ragon node model server";

/// Find the installed node by its service command line. If a command line is unreadable,
/// ownership is unknown: both the service key and the display name can be custom.
pub fn among(services: &[Service]) -> Result<Option<FoundNode>, Unsure> {
    among_guarded(&crate::start_guard::rescue(), services)
}

pub(crate) fn among_guarded(rescue: &str, services: &[Service]) -> Result<Option<FoundNode>, Unsure> {
    let entry = |(name, line): &Service| {
        let line = match line {
            Ok(line) => line,
            Err(Closed { reason, .. }) => return Some(Entry::Unread(format!("the service {name} cannot be read: {reason}"))),
        };
        let words = split_windows(crate::start_guard::read(rescue, name, line).own);
        let at = words.windows(3).position(|three| three == ["server", "run", "--service"])?;
        Some(match crate::cli::parse(&words[at + 1..]) {
            Ok(options) => Entry::Node(FoundNode { name: name.clone(), program: PathBuf::from(&words[0]), state: options.state_dir }),
            Err(error) => Entry::Unclear(format!("the service {name}: {error}")),
        })
    };
    the_one(services.iter().filter_map(entry).collect(), |one, other| {
        format!("two nodes are installed on this PC, the services {} and {}; keep one", one.name, other.name)
    })
}

/// What is registered under the name `server uninstall` was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Registered {
    Nothing,
    /// Another program's service, or one that cannot be told: not to be stopped or removed.
    Foreign,
    /// A node's. `own_account`: it runs as `NT SERVICE\<name>`, which no other service has.
    Node { own_account: bool },
}

/// Judges the service `service` by its command line and account (None: not installed). A node's line
/// is the one `server install` writes: ragon, then `server run --service --name <service>
/// --state-dir`. Where that ragon lies is not asked: the folder on PATH is a link, and an update
/// moves the program. `own_program` is the file name of the program that asks (a drill's, or a
/// renamed one), `rescue` that of the guard that may stand before the line (src/start_guard.rs).
/// Capitals make no difference to Windows.
pub fn registered(service: &str, own_program: &str, rescue: &str, line: Option<&str>, account: Option<&str>) -> Registered {
    let (Some(line), Some(account)) = (line, account) else {
        return if line.is_none() && account.is_none() { Registered::Nothing } else { Registered::Foreign };
    };
    let line = crate::start_guard::read(rescue, service, line).own.trim_start().to_lowercase();
    let words = split_windows(&line);
    let service = service.to_lowercase();
    let [exe, rest @ ..] = words.as_slice() else { return Registered::Foreign };
    let file = exe.rsplit(['\\', '/']).next().unwrap_or_default();
    let ours = (["ragon.exe", "ragon-supervisor.exe"].contains(&file) || file == own_program.to_lowercase())
        && exe.contains('\\')
        && !exe.split(['\\', '/']).any(|part| part == "..")
        // Quotes that end inside the path make Windows start another program.
        && (line.starts_with(&format!("\"{exe}\" ")) || (!exe.contains(' ') && line.starts_with(&format!("{exe} "))))
        && rest.len() > 6
        && rest[..6] == ["server", "run", "--service", "--name", service.as_str(), "--state-dir"];
    if ours { Registered::Node { own_account: account.to_lowercase() == format!(r"nt service\{service}") } } else { Registered::Foreign }
}

/// The file name of this program, for [`registered`].
pub fn own_program() -> String {
    std::env::current_exe().ok().and_then(|exe| Some(exe.file_name()?.to_string_lossy().into_owned())).unwrap_or_default()
}

/// The words of a Windows command line, as `CommandLineToArgvW` reads what
/// `crate::cli::quote_windows_arg` wrote.
pub fn split_windows(line: &str) -> Vec<String> {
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
/// there, while the service manager lists its services to nobody who came over SSH. It tells everybody
/// about a node's service that is asked for by name (`windows_service::service_sddl`), and so is asked
/// about one whose entry in the registry is closed to this account (tracker #1970).
#[cfg(windows)]
pub mod services {
    use std::ffi::c_void;
    use std::io;
    use std::ptr::{null, null_mut};

    use super::{Closed, Service};
    use crate::windows_service;

    pub(super) type Key = isize;
    const LOCAL_MACHINE: Key = 0x8000_0002_u32 as i32 as Key;
    const READ: u32 = 0x0002_0019;
    /// A plain or an expandable text, given as it is written.
    const TEXT: u32 = 0x1000_0000 | 0x2 | 0x4;
    const DONE: i32 = 0;
    const NOT_THERE: i32 = 2;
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

    /// Each service that has a command line.
    pub fn command_lines() -> Result<Vec<Service>, String> {
        command_lines_in(LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Services", told)
    }

    /// What the service manager says about the service `name`; None when it has no such service.
    pub(super) fn told(name: &str) -> Result<Option<String>, Closed> {
        let error = match windows_service::command_line(name) {
            Ok(line) => return Ok(line),
            Err(error) => error,
        };
        let display = match windows_service::display_name(name) {
            Ok(None) => return Ok(None),
            Ok(Some(display)) => Ok(display),
            Err(error) => Err(error.to_string()),
        };
        Err(Closed { reason: error.to_string(), display })
    }

    /// Those under `path`; `manager` says the command line of one that cannot be read there.
    pub(super) fn command_lines_in(root: Key, path: &str, manager: impl Fn(&str) -> Result<Option<String>, Closed>) -> Result<Vec<Service>, String> {
        let failed = |code: i32| format!("the installed services cannot be read: {}", io::Error::from_raw_os_error(code));
        let (path, value) = (wide(path), wide("ImagePath"));
        let mut services: Key = 0;
        // SAFETY: the path ends in a NUL; the key is written before it is used and closed once.
        let opened = unsafe { RegOpenKeyExW(root, path.as_ptr(), 0, READ, &mut services) };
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
            let name = String::from_utf16_lossy(&name[..length as usize]);
            let said = match read {
                DONE => Some(Ok(String::from_utf16_lossy(&line[..size as usize / 2]).trim_end_matches('\0').to_string())),
                NOT_THERE => None,
                _ => manager(&name).transpose(),
            };
            lines.extend(said.map(|said| (name, said)));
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

#[cfg(test)]
mod tests {
    use super::*;

    const RESCUE: &str = r"C:\Program Files\Ragon-Generations\ragon-rescue.exe";

    #[test]
    fn one_node_is_known_only_when_nothing_else_may_be_one() {
        let node = |name: &str| FoundNode { name: name.into(), program: "/x/ragon".into(), state: format!("/{name}").into() };
        let one = |entries: Vec<Entry>| the_one(entries, |one, other| format!("{} and {}", one.name, other.name));
        let (a, b, c) = (|| Entry::Node(node("a")), || Entry::Node(node("b")), || Entry::Node(node("c")));
        let (unread, unclear) = (|| Entry::Unread("closed".into()), || Entry::Unclear("damaged".into()));
        assert_eq!(one(vec![]), Ok(None));
        assert_eq!(one(vec![a()]), Ok(Some(node("a"))));
        let all = Some(vec![node("a"), node("b"), node("c")]);
        assert_eq!(one(vec![a(), b(), c()]), Err(Unsure::Several { reason: "a and b".into(), nodes: all }));
        for (entries, reason) in [
            (vec![unclear()], "damaged"),
            (vec![unread()], "closed"),
            (vec![a(), unread()], "closed"),
            (vec![unread(), unread()], "closed"),
            (vec![unclear(), a(), b()], "damaged"),
        ] {
            assert_eq!(one(entries), Err(Unsure::Several { reason: reason.into(), nodes: None }));
        }
    }

    fn node(name: &str) -> Service {
        (name.to_string(), Ok(format!(r#""C:\Ragon\ragon.exe" server run --service --name {name} --state-dir C:\{name} -- e.exe"#)))
    }

    fn closed(name: &str, display: Result<&str, &str>) -> Service {
        (name.to_string(), Err(Closed { reason: "access is denied".into(), display: display.map(String::from).map_err(String::from) }))
    }

    /// Tracker #1970: a node's service that this account may not read was left out, and the other one
    /// taken for the only one. Its name says nothing: `server install --name` takes any.
    #[test]
    fn a_node_that_cannot_be_read_makes_the_answer_unknown_and_a_foreign_service_does_not() {
        let found = |services: &[Service]| among(services).map(|node| node.map(|node| node.name));
        let foreign = ["AntiVirus", "ragon-page", "dragonfly"].map(|name| (name.into(), Ok("vendor.exe".into())));
        assert_eq!(found(&foreign), Ok(None), "other programs' services");
        assert_eq!(found(&[&foreign[..], &[node("ragon-node")]].concat()), Ok(Some("ragon-node".into())));
        for hidden in [
            closed("models", Ok(DISPLAY_NAME)),
            closed("ragon-two", Ok(DISPLAY_NAME)),
            closed("models", Err("no answer")),
            closed("ragon-node", Ok("Local models")),
            closed("AntiVirus", Ok("Vendor guard")),
            closed("ragon-page", Ok("Ragon public web page")),
            closed("dragonfly", Ok("Dragonfly")),
        ] {
            for services in [vec![hidden.clone()], vec![node("ragon-node"), hidden.clone()], vec![hidden, node("custom")]] {
                let Err(Unsure::Several { reason, nodes: None }) = among(&services) else { panic!("{services:?}: {:?}", among(&services)) };
                assert!(reason.contains("cannot be read: access is denied"), "{reason}");
            }
        }
    }

    /// Tracker #1970, the whole decision: what the usual folder says is not about a node that is there and
    /// cannot be read, so this machine is not one that follows nobody, nor one without a node.
    #[test]
    fn nobody_is_followed_on_the_word_of_another_folder_than_the_closed_nodes() {
        use crate::followed_primary::{FACT_FILE, Places, service_primary_in};
        let usual = std::env::temp_dir().join(format!("ragon-closed-node-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&usual);
        let follows = |services: &[Service]| {
            let installed = among(services).map(|node| node.map(|node| Places::only(&node.state)));
            service_primary_in(installed, &Places::only(&usual))
        };
        let not_known = Some(Some(String::new()));
        let hidden = [closed("models", Ok(DISPLAY_NAME))];
        assert_eq!(follows(&hidden), not_known, "no usual folder");
        std::fs::create_dir_all(&usual).unwrap();
        assert_eq!(follows(&hidden), not_known, "an empty one");
        for said in [r#"{"primary": null}"#, r#"{"primary": "node-7c1e0c7a"}"#] {
            std::fs::write(usual.join(FACT_FILE), said).unwrap();
            assert_eq!(follows(&hidden), not_known, "{said}");
        }
        assert_eq!(follows(&[closed("AntiVirus", Ok("Vendor guard"))]), not_known);
        assert_eq!(follows(&[("AntiVirus".into(), Ok("vendor.exe".into()))]), None, "no node");
        std::fs::remove_dir_all(&usual).unwrap();
    }

    /// Needs no administrator: the services are in this account's own part of the registry. A value of
    /// another kind cannot be read there, like one in a closed entry.
    #[cfg(windows)]
    #[test]
    fn the_service_manager_is_asked_about_a_service_whose_registry_entry_cannot_be_read() {
        const CURRENT_USER: services::Key = 0x8000_0001_u32 as i32 as services::Key;
        let path = format!(r"Software\ragon-test-services-{}", std::process::id());
        let reg = |words: &[&str]| assert!(std::process::Command::new("reg").args(words).output().unwrap().status.success(), "{words:?}");
        let key = |name: &str| format!(r"HKCU\{path}\{name}");
        reg(&["add", &key("a-plain"), "/v", "ImagePath", "/t", "REG_SZ", "/d", "plain.exe", "/f"]);
        reg(&["add", &key("b-none"), "/f"]);
        for name in ["c-told", "d-gone", "e-closed"] {
            reg(&["add", &key(name), "/v", "ImagePath", "/t", "REG_DWORD", "/d", "1", "/f"]);
        }
        let denied = || Closed { reason: "denied".into(), display: Ok("Vendor guard".into()) };
        let found = services::command_lines_in(CURRENT_USER, &path, |name| match name {
            "c-told" => Ok(Some("told.exe".into())),
            "d-gone" => Ok(None),
            "e-closed" => Err(denied()),
            _ => panic!("asked about {name}"),
        });
        reg(&["delete", &format!(r"HKCU\{path}"), "/f"]);
        let wanted = [("a-plain", Ok("plain.exe")), ("c-told", Ok("told.exe")), ("e-closed", Err(denied()))];
        let found = found.unwrap();
        assert!(matches!(among(&found), Err(Unsure::Several { nodes: None, .. })));
        assert_eq!(found, wanted.map(|(name, line)| (name.to_string(), line.map(String::from))));
    }

    /// A real service whose access list tells this account nothing: what it is called is still told.
    #[cfg(windows)]
    #[test]
    #[ignore = "installs a Windows service and removes it: needs an administrator"]
    fn a_service_that_is_closed_to_this_account_still_says_what_it_is_called() {
        let name = format!("ragon-test-closed-{}", std::process::id());
        let sc = |words: &[&str]| std::process::Command::new("sc.exe").args(words).output().unwrap();
        let made = sc(&["create", &name, "binPath=", r"C:\none.exe", "start=", "demand", "DisplayName=", "Ragon closed test"]);
        // Administrators may remove it and give it another list, and read nothing.
        let shut = sc(&["sdset", &name, "D:(A;;GA;;;SY)(A;;SDRCWDWO;;;BA)"]);
        let (closed, absent) = (services::told(&name), services::told("ragon-test-no-such-service"));
        let removed = sc(&["delete", &name]);
        assert!([&made, &shut, &removed].iter().all(|done| done.status.success()), "{made:?} {shut:?} {removed:?}");
        let Err(Closed { reason, display }) = closed else { panic!("it was read: {closed:?}") };
        assert_eq!(display.as_deref(), Ok("Ragon closed test"), "{reason}");
        assert_eq!(absent, Ok(None));
    }

    #[test]
    fn only_what_server_install_made_is_a_node_to_uninstall() {
        let options = crate::cli::parse(&["install", "--name", "ragon-node", "--state-dir", r"C:\Program Data\R", "--", "e.exe"].map(String::from)).unwrap();
        let mut words = vec![r"C:\Program Files\Ragon\current\bin\ragon.exe".to_string()];
        words.extend(crate::cli::run_args(&options, true));
        let made = crate::cli::windows_command_line(&words);
        let own = r"NT SERVICE\ragon-node";
        let judge = |line: &str, account: &str| registered("ragon-node", "ragon.exe", RESCUE, Some(line), Some(account));
        let node = |own_account| Registered::Node { own_account };

        assert_eq!(judge(&made, own), node(true));
        assert_eq!(registered("RAGON-Node", "ragon.exe", RESCUE, Some(&made), Some("nt service\\Ragon-NODE")), node(true));
        assert_eq!(judge(&made.replace("Program Files\\Ragon", "PATH link"), own), node(true), "through the link on PATH");
        assert_eq!(judge(&made.replace("ragon.exe", "ragon-supervisor.exe"), own), node(true));
        assert_eq!(registered("ragon-node", "Drill.exe", RESCUE, Some(&made.replace("ragon.exe", "drill.exe")), Some(own)), node(true));
        for account in ["LocalSystem", r"NT AUTHORITY\LocalService", r"DOMAIN\shared$", r"NT SERVICE\ragon-node-2", ""] {
            assert_eq!(judge(&made, account), node(false), "{account}");
        }

        // Tracker #3882: the guard of update rollback changes nothing about whose service it is.
        let guarded = format!("{}{made}", crate::start_guard::before(RESCUE, "ragon-node"));
        assert_eq!(judge(&guarded, own), node(true));
        assert_eq!(judge(&guarded, "LocalSystem"), node(false));
        assert_eq!(judge(&guarded.replace("ragon-rescue.exe", "wrap.exe"), own), Registered::Foreign);
        assert_eq!(judge(&guarded.replace("--start=ragon-node ", "--start=other "), own), Registered::Foreign);
        let found = among_guarded(RESCUE, &[("ragon-node".into(), Ok(guarded))]).unwrap().unwrap();
        assert_eq!((found.program, found.state), (PathBuf::from(&words[0]), PathBuf::from(r"C:\Program Data\R")));

        let tail = made.split_once("\" ").unwrap().1;
        for line in [
            String::new(),
            r"C:\Windows\system32\svchost.exe -k netsvcs".into(),
            made.replace("ragon.exe", "agent.exe"),
            made.replace("ragon-node", "ragon-node-2"),
            made.replace("--service ", ""),
            made.replace(" run ", " job "),
            made.replace(r"Ragon\current", r"Ragon\..\Other"),
            made.replace("Ragon\\current\\bin\\ragon.exe\"", "Ragon\"\\current\\bin\\ragon.exe"),
            format!(r"C:\Program Files\Ragon\ragon.exe {tail}"),
            format!("ragon.exe {tail}"),
            format!("C:\\tools\\wrap.exe {made}"),
        ] {
            assert_eq!(judge(&line, own), Registered::Foreign, "{line}");
        }
        assert_eq!(registered("ragon-node", "ragon.exe", RESCUE, None, None), Registered::Nothing);
        assert_eq!(registered("ragon-node", "ragon.exe", RESCUE, Some(&made), None), Registered::Foreign, "half read");
    }
}
