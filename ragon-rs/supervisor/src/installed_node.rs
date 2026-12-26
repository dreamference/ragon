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
    /// This account may not look, so nothing is known.
    Unread(String),
    /// There are several, or one that does not say where its state folder is.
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
    if let [Entry::Unread(reason)] = &entries[..] {
        return Err(Unsure::Unread(reason.clone()));
    }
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

/// The node among Windows services (name, command line): the one that `server install` made.
pub fn among(services: &[(String, String)]) -> Result<Option<FoundNode>, Unsure> {
    among_guarded(&crate::start_guard::rescue(), services)
}

/// [`among`] where the guard of update rollback is the program `rescue`.
fn among_guarded(rescue: &str, services: &[(String, String)]) -> Result<Option<FoundNode>, Unsure> {
    let entry = |(name, line): &(String, String)| {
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
/// there, while the service manager lists its services to nobody who came over SSH.
#[cfg(windows)]
pub mod services {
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
        assert_eq!(one(vec![unread()]), Err(Unsure::Unread("closed".into())), "nothing is known");
        let all = Some(vec![node("a"), node("b"), node("c")]);
        assert_eq!(one(vec![a(), b(), c()]), Err(Unsure::Several { reason: "a and b".into(), nodes: all }));
        for (entries, reason) in [
            (vec![unclear()], "damaged"),
            (vec![a(), unread()], "closed"),
            (vec![unread(), unread()], "closed"),
            (vec![unclear(), a(), b()], "damaged"),
        ] {
            assert_eq!(one(entries), Err(Unsure::Several { reason: reason.into(), nodes: None }));
        }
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
        let found = among_guarded(RESCUE, &[("ragon-node".into(), guarded)]).unwrap().unwrap();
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
