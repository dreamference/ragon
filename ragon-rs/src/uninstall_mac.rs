//! `ragon uninstall --node` on a Mac: takes back what `install.sh --role node` put there.
//!
//! What that is, the install record says (`install_record.rs`), and nothing else is removed: a file whose
//! content is not the noted one, a file without a line, a link that leads elsewhere, all stay and are named.
//! A node of a release that kept no record loses its daemons, which are known by their fixed places and by the
//! program and the folder they run with, and what an engine folder's own record names; the rest stays and is named.
//!
//! Before anything: the folders must be real ones that only root can write, the record this node's, and
//! the registered daemons this install's own ([`Mac::refusals`]). Then in the order that keeps a second run
//! possible: the daemons first (while one still runs, nothing else goes), the files, the role account, the
//! node's own `ragon`, and the user's own client last, only when the rest went. The model stays unless
//! `--purge` asks for it too, and with it the lines of the record that name it.
//!
//! The installer turns on no automatic login and adds no firewall rule, so neither is touched here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::Options;
use crate::install_record::{self, Made, Record};

const NODE_LABEL: &str = "ai.dreamference.ragon-node";
/// The node's daemon and the three of `dreamference/chat/mac_sidecars.py`, each with the name of its data
/// folder in the state folder.
const DAEMONS: [(&str, &str); 4] = [
    (NODE_LABEL, "node"),
    ("ai.dreamference.ragon-searxng", "searxng"),
    ("ai.dreamference.ragon.images", "images"),
    ("ai.dreamference.ragon.speech", "speech"),
];
const ACCOUNT: &str = "_ragon";
/// `launchctl print` for a service launchd does not know.
const NOT_FOUND: i32 = 113;
const RECEIPT: &str = "remote-login-enabled";
const INSTALL_LOCK: &str = "install.flock";
/// `ragon_primary_watchdog::service`: `PROGRAM` is this name in the default prefix, and its launchd label.
pub const WATCHDOG: &str = "ragon-primary-watchdog";
pub const WATCHDOG_LABEL: &str = "ai.dreamference.ragon-primary-watchdog";
pub const WATCHDOG_DATA: &str = "/Library/Application Support/ragon-primary-watchdog";
const SSH_SETTINGS: &str = "System Settings > General > Sharing > Remote Login";

/// Where the node is and how its tools are called; a test names its own folders and stand-ins.
pub struct Mac {
    /// `/usr/local/lib/ragon`
    pub prefix: PathBuf,
    /// `/Library/Application Support/Ragon`
    pub state: PathBuf,
    /// `/Library`: the LaunchDaemons and the sidecars' logs.
    pub library: PathBuf,
    /// Root's copy of the primary's watchdog. A Mac has one, whatever the prefix of its node: its own `install`
    /// puts it at `ragon_primary_watchdog::service::PROGRAM`.
    pub watchdog: PathBuf,
    /// Its key, its recipients and the record of its repairs, which `--purge` removes: at a fixed place too.
    pub watchdog_data: PathBuf,
    /// The folder of the test's `sudo`, `launchctl` and `dscl`; `None` finds them on the PATH.
    pub tools: Option<PathBuf>,
    /// Someone signed in over SSH: Remote Login is not taken from under them.
    pub over_ssh: bool,
    /// Whether commands go through sudo (false for root itself).
    pub sudo: bool,
    /// The user id the installer's files belong to: root's, or a test's own.
    pub owner: u32,
}

/// What a run could not take back, and what it left on purpose.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub left: Vec<String>,
    pub kept: Vec<String>,
    /// The paths of `kept` in the node's folders that no later run takes.
    pub by_hand: Vec<PathBuf>,
}

impl Report {
    fn keep(&mut self, path: &Path, why: &str) {
        self.kept.push(format!("{}{why}", path.display()));
        self.by_hand.push(path.to_path_buf());
    }
}

/// The installer's kernel lock and the exact file it was taken on.
struct InstallLock {
    path: PathBuf,
    file: std::fs::File,
    created: bool,
    new_folders: Vec<PathBuf>,
}

impl InstallLock {
    fn in_place(&self) -> bool {
        use std::os::unix::fs::MetadataExt;

        self.file.metadata().ok().zip(std::fs::symlink_metadata(&self.path).ok())
            .is_some_and(|(held, there)| there.is_file() && held.dev() == there.dev() && held.ino() == there.ino())
    }
}

/// A path as it is, links not followed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Is {
    Absent,
    Link,
    Folder,
    File,
}

fn is(path: &Path) -> Is {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Is::Absent,
        Ok(meta) if meta.is_symlink() => Is::Link,
        Ok(meta) if meta.is_dir() => Is::Folder,
        // Also a path that cannot be read: there is something, and removing it says what is wrong.
        _ => Is::File,
    }
}

/// The names in a folder, sorted; none for a folder that is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// An engine's folder in the prefix as the installer and the updater name it (`mac_node_update.rs`):
/// `engine-0.9.12`, and `.engine-0.9.12.new` or `.old` while it is replaced.
fn is_engine(name: &str) -> bool {
    let name = match name.strip_prefix('.') {
        Some(staged) => staged.strip_suffix(".new").or_else(|| staged.strip_suffix(".old")),
        None => Some(name),
    };
    name.and_then(|name| name.strip_prefix("engine-")).is_some_and(|version| {
        let numbers: Vec<&str> = version.split(['-', '+']).next().unwrap_or_default().split('.').collect();
        numbers.len() > 1 && numbers.iter().all(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// The texts of `<key>…</key><string>…</string>` in a property list, or of the array of them there.
fn plist_texts(plist: &str, key: &str) -> Vec<String> {
    let Some((_, rest)) = plist.split_once(&format!("<key>{key}</key>")) else { return Vec::new() };
    let mut rest = rest.trim_start();
    let array = rest.starts_with("<array>");
    if array {
        rest = rest["<array>".len()..].trim_start();
    }
    let mut texts = Vec::new();
    while let Some((text, after)) = rest.strip_prefix("<string>").and_then(|rest| rest.split_once("</string>")) {
        let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
        texts.push(text.replace("&amp;", "&"));
        rest = after.trim_start();
        if !array {
            break;
        }
    }
    texts
}

/// Where a daemon keeps its data: the argument that says so, or the folder it works in.
fn data_of(arguments: &[String], working: Option<String>) -> Option<String> {
    let named = arguments.iter().position(|word| word == "--model-dir").and_then(|at| arguments.get(at + 1)).cloned();
    named.or(working)
}

/// What the installer's account has besides its number and its home (`mac_account` in install.sh).
const ACCOUNT_MARKS: [(&str, &str); 3] = [("UserShell", "/usr/bin/false"), ("RealName", "Ragon node"), ("IsHidden", "1")];

impl Mac {
    /// This Mac's node folders, or the ones `RAGON_MAC_PREFIX` and its two companions name, as
    /// `install.sh` and `ragon update` read them. `None` elsewhere.
    pub fn here() -> Option<Self> {
        let named = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        let prefix = named("RAGON_MAC_PREFIX")
            .or_else(|| cfg!(target_os = "macos").then(|| crate::mac_node_update::DEFAULT_PREFIX.into()))?;
        Some(Self {
            prefix,
            state: named("RAGON_MAC_STATE").unwrap_or_else(|| "/Library/Application Support/Ragon".into()),
            library: named("RAGON_MAC_LIBRARY").unwrap_or_else(|| "/Library".into()),
            watchdog: Path::new(crate::mac_node_update::DEFAULT_PREFIX).join(WATCHDOG),
            watchdog_data: WATCHDOG_DATA.into(),
            tools: None,
            over_ssh: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].iter().any(|name| named(name).is_some()),
            // SAFETY: geteuid only reads this process's own user id.
            sudo: unsafe { libc::geteuid() } != 0,
            owner: 0,
        })
    }

    fn command(&self, words: &[&str]) -> std::io::Result<std::process::Command> {
        let Some(tools) = &self.tools else { return ragon_safegit::programs::start(words[0]).into_program() };
        let mut command = std::process::Command::new(tools.join(words[0]));
        command.env("PATH", format!("{}:/usr/bin:/bin", tools.display()));
        Ok(command)
    }

    /// Runs a command; its exit code (`None`: it did not start) and what it said.
    fn run(&self, words: &[&str]) -> (Option<i32>, String) {
        match self.command(words).and_then(|mut command| command.args(&words[1..]).stdin(Stdio::null()).output()) {
            Ok(out) => {
                let mut said = String::from_utf8_lossy(&out.stdout).into_owned();
                said.push_str(&String::from_utf8_lossy(&out.stderr));
                (out.status.code(), said.trim().to_string())
            }
            Err(error) => (None, format!("{}: {error}", words[0])),
        }
    }

    /// The same as root. Never waits for a password: [`Self::authorised`] asked for it.
    fn root(&self, words: &[&str]) -> Result<String, String> {
        let words: Vec<&str> = if self.sudo { ["sudo", "-n"].iter().chain(words).copied().collect() } else { words.to_vec() };
        match self.run(&words) {
            (Some(0), said) => Ok(said),
            (code, said) if said.is_empty() => Err(format!("exit {}", code.map_or_else(|| "by a signal".into(), |code| code.to_string()))),
            (_, said) => Err(said),
        }
    }

    /// sudo's password, asked once at this terminal; with `--yes` nothing is asked.
    fn authorised(&self, yes: bool) -> bool {
        // `sudo -v` wants a password even where a rule asks none for commands, so that comes first.
        self.root(&["true"]).is_ok()
            || (!yes && self.command(&["sudo"]).and_then(|mut sudo| sudo.arg("-v").status()).is_ok_and(|status| status.success()))
    }

    fn install_lock(&self) -> Result<InstallLock, String> {
        use std::fs::TryLockError;
        use std::os::unix::fs::OpenOptionsExt;

        let path = self.prefix.join(INSTALL_LOCK);
        let mut missing: Vec<_> = self.prefix.ancestors().take_while(|dir| is(dir) == Is::Absent).collect();
        let mut new_folders = Vec::new();
        let result = (|| {
            while let Some(dir) = missing.pop() {
                self.root(&["mkdir", "-m", "0755", &dir.to_string_lossy()])?;
                new_folders.push(dir.to_path_buf());
            }
            if let Some(why) = self.unsound(&self.prefix, Is::Folder) {
                return Err(why);
            }
            let name = path.to_string_lossy();
            let created = is(&path) == Is::Absent
                && self.root(&["sh", "-c", "umask 022; set -C; : > \"$1\"", "sh", &name]).is_ok();
            if let Some(why) = self.unsound(&path, Is::File) {
                return Err(why);
            }
            let fail = |error| format!("{name}: {error}");
            let file = std::fs::OpenOptions::new().read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&path).map_err(fail)?;
            if !file.metadata().map_err(fail)?.is_file() {
                return Err(format!("{name}: the installer lock is not a regular file"));
            }
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Err("another installer is changing the node on this Mac; run this again when it is done".into()),
                Err(TryLockError::Error(error)) => return Err(fail(error)),
            }
            let lock = InstallLock { path: path.clone(), file, created, new_folders: std::mem::take(&mut new_folders) };
            if !lock.in_place() {
                return Err(format!("{name}: the installer lock changed; run this again"));
            }
            Ok(lock)
        })();
        if result.is_err() {
            self.remove_lock_folders(&new_folders);
        }
        result
    }

    fn remove_lock_folders(&self, folders: &[PathBuf]) {
        for dir in folders.iter().rev() {
            let _ = self.root(&["rmdir", &dir.to_string_lossy()]);
        }
    }

    fn remove_install_lock(&self, lock: &InstallLock) -> Result<(), String> {
        if !lock.in_place() {
            return Err("the installer lock changed; run this again".into());
        }
        self.root(&["rm", "-f", &lock.path.to_string_lossy()])?;
        self.remove_lock_folders(&lock.new_folders);
        Ok(())
    }

    fn plist(&self, label: &str) -> PathBuf {
        self.library.join("LaunchDaemons").join(format!("{label}.plist"))
    }

    fn logs(&self) -> PathBuf {
        self.library.join("Logs").join("Ragon")
    }

    /// Where every release's sidecars keep their data, whatever the node's state folder (`mac_sidecars.py`).
    fn sidecars(&self) -> PathBuf {
        self.library.join("Application Support").join("Ragon")
    }

    /// The folders with the node's files: the two that were chosen, and the sidecars' own two.
    fn roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.prefix.clone(), self.state.clone(), self.sidecars(), self.logs()];
        roots.sort();
        roots.dedup();
        roots
    }

    /// Why `path` is not as the installer made it: root's, and nobody else can write it.
    fn unsound(&self, path: &Path, wanted: Is) -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let sound = |meta: std::fs::Metadata| meta.uid() == self.owner && meta.mode() & 0o022 == 0;
        (is(path) != wanted || !std::fs::symlink_metadata(path).is_ok_and(sound))
            .then(|| format!("{}: not as the installer makes it (root's, and nobody else can write it)", path.display()))
    }

    fn record_path(&self) -> PathBuf {
        self.prefix.join(install_record::NAME)
    }

    /// The install record; `None` for a node of before it. One that cannot be trusted is an error.
    fn record(&self) -> Result<Option<Record>, String> {
        let path = self.record_path();
        if is(&path) == Is::Absent {
            return Ok(None);
        }
        if let Some(why) = self.unsound(&path, Is::File) {
            return Err(why);
        }
        let text = std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        Record::parse(&text).map(Some).map_err(|why| format!("{}: {why}", path.display()))
    }

    /// What this install made, by path: the record's, and each engine folder's own.
    fn made(&self, record: Option<&Record>) -> BTreeMap<PathBuf, Made> {
        let mut made = record.map(|record| record.made(Path::new("/"))).unwrap_or_default();
        let roots = self.roots();
        made.retain(|path, _| roots.iter().any(|root| path.starts_with(root)));
        let pending = self.prefix.join(crate::mac_node_update::PENDING_UPDATE);
        if self.unsound(&pending, Is::File).is_none() {
            made.insert(pending, Made::Data);
            for name in ["bin/ragon.previous", "bin/ragon-telemetry-export.previous"] {
                let backup = self.prefix.join(name);
                if self.unsound(&backup, Is::File).is_none() {
                    made.insert(backup, Made::Data);
                }
            }
        }
        for name in names(&self.prefix).iter().filter(|name| is_engine(name)) {
            let folder = self.prefix.join(name);
            let noted = folder.join(install_record::ENGINE_NAME);
            if self.unsound(&folder, Is::Folder).or_else(|| self.unsound(&noted, Is::File)).is_some() {
                continue;
            }
            let Some(record) = std::fs::read_to_string(&noted).ok().and_then(|text| Record::parse(&text).ok()) else { continue };
            made.extend(record.made(&folder).into_iter().filter(|(path, _)| path.starts_with(&folder)));
            made.extend([(folder, Made::Folder), (noted, Made::Data)]);
        }
        made
    }

    /// Whether `path` is in the folders of the model.
    fn is_weights(&self, path: &Path) -> bool {
        WEIGHTS.iter().any(|name| path.starts_with(self.node().join(name)))
    }

    /// The part of the node that `path` is in, as the plan and the report name it: what is directly in
    /// one of its folders.
    fn part(&self, path: &Path) -> PathBuf {
        let root = self.roots().into_iter().filter(|root| path.starts_with(root)).max_by_key(|root| root.as_os_str().len());
        let first = root.as_ref().and_then(|root| Some(root.join(path.strip_prefix(root).ok()?.components().next()?)));
        first.unwrap_or_else(|| path.to_path_buf())
    }

    fn node(&self) -> PathBuf {
        self.state.join("node")
    }

    /// The power settings from before the install, which `ragon server uninstall` puts back.
    fn saved_power(&self) -> PathBuf {
        self.node().join(ragon_supervisor::macos_power::SAVED_FILE)
    }

    /// Whether launchd has the daemon; an answer that says neither is an error.
    fn loaded(&self, label: &str) -> Result<bool, String> {
        match self.run(&["launchctl", "print", &format!("system/{label}")]) {
            (Some(0), _) => Ok(true),
            (Some(NOT_FOUND), _) => Ok(false),
            (_, said) => Err(format!("launchctl print: {said}")),
        }
    }

    /// Whether the directory has the record (`Users` or `Groups`).
    fn listed(&self, kind: &str) -> Result<bool, String> {
        match self.run(&["dscl", ".", "-list", &format!("/{kind}")]) {
            (Some(0), list) => Ok(list.lines().any(|line| line.trim() == ACCOUNT)),
            (_, said) => Err(format!("dscl: {said}")),
        }
    }

    /// Why nothing may be removed: a folder that leads elsewhere, or a daemon, or the node's own
    /// `ragon`, that is not provably this install's. Asked before anything is stopped or changed.
    fn refusals(&self) -> Vec<String> {
        let mut refused = Vec::new();
        for (what, root) in [("the node's prefix", &self.prefix), ("the node's state folder", &self.state), ("the Library folder", &self.library)] {
            let mut parts = root.components();
            if !root.is_absolute() || parts.clone().any(|part| part.as_os_str() == "..") || parts.nth(1).is_none() {
                refused.push(format!("{what}, {}: not a full path of a folder", root.display()));
            }
        }
        if self.prefix.starts_with(&self.state) || self.state.starts_with(&self.prefix) {
            refused.push(format!("{} and {}: one of the node's two folders is in the other", self.prefix.display(), self.state.display()));
        }
        if !refused.is_empty() {
            return refused;
        }
        let agent = self.library.join("LaunchAgents").join(format!("{NODE_LABEL}.plist"));
        // What goes in the system's own Application Support, or where the watchdog keeps its data, is removed
        // as root too: a link on the way there leads out of the node just as one in its own folders does.
        let watchdog_data = (self.watchdog.parent() == Some(&self.prefix)).then(|| self.watchdog_data.clone());
        let mut links: Vec<PathBuf> = [self.prefix.join("bin"), self.node(), self.state.join(".config").join("dreamference"), self.logs(), self.sidecars(), agent.clone()]
            .into_iter()
            .chain(watchdog_data)
            .chain(DAEMONS.map(|(label, _)| self.plist(label)))
            .flat_map(|path| path.ancestors().map(Path::to_path_buf).collect::<Vec<_>>())
            .filter(|path| is(path) == Is::Link)
            .collect();
        links.sort();
        links.dedup();
        refused.extend(links.iter().map(|link| format!("{}: a link, which the installer does not make; look where it leads", link.display())));
        if !refused.is_empty() {
            return refused;
        }
        refused.extend(self.open_above());
        let record = match self.record() {
            Ok(record) => record,
            Err(why) => {
                refused.push(why);
                None
            }
        };
        let noted = |name: &str| record.as_ref().and_then(|record| record.path_of("root", name)).map(PathBuf::from);
        for (name, chosen, variable) in [("prefix", &self.prefix, "RAGON_MAC_PREFIX"), ("state", &self.state, "RAGON_MAC_STATE"), ("library", &self.library, "RAGON_MAC_LIBRARY")] {
            if let Some(noted) = noted(name).filter(|noted| noted != chosen) {
                refused.push(format!("{}: the node was installed with {variable}={}; run this again with that", chosen.display(), noted.display()));
            }
        }
        for (label, name) in DAEMONS {
            let data = record.as_ref().and_then(|record| record.path_of("daemon", label)).map_or_else(|| if label == NODE_LABEL { self.node() } else { self.sidecars().join(name) }, PathBuf::from);
            refused.extend(self.not_ours(label, &self.plist(label), &data));
        }
        if is(&agent) != Is::Absent {
            refused.extend(self.not_ours(NODE_LABEL, &agent, &self.node()));
        }
        // It is run as root below, so it must be the file root put there.
        let own = self.own_ragon();
        if is(&own) != Is::Absent {
            refused.extend([(&self.prefix, Is::Folder), (&self.prefix.join("bin"), Is::Folder), (&own, Is::File)].iter().filter_map(|(path, wanted)| self.unsound(path, *wanted)));
        }
        if self.has_watchdog(false) && is(&self.watchdog) != Is::Absent {
            refused.extend([(&self.prefix, Is::Folder), (&self.watchdog, Is::File)].iter().filter_map(|(path, wanted)| self.unsound(path, *wanted)));
            refused.dedup();
        }
        refused
    }

    /// The folders above the prefix that others than root can write: they could put another program where
    /// the node's is. In one like `/tmp` (sticky) they cannot move what is root's.
    fn open_above(&self) -> Vec<String> {
        use std::os::unix::fs::MetadataExt;
        let sound = |meta: std::fs::Metadata| {
            (meta.uid() == 0 || meta.uid() == self.owner) && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0)
        };
        let above = self.prefix.ancestors().skip(1);
        above
            .filter(|path| is(path) != Is::Absent && !std::fs::symlink_metadata(path).is_ok_and(sound))
            .map(|path| {
                let path = path.display();
                format!("{path}: others than root can write it, and the node's program is in it; look what else is there, then: sudo chown root \"{path}\" && sudo chmod go-w \"{path}\"")
            })
            .collect()
    }

    /// Why the registered daemon is not this install's: the program and the data folder that its plist and
    /// launchd itself name. `None`: it is this install's, or there is none.
    fn not_ours(&self, label: &str, plist: &Path, data: &Path) -> Option<String> {
        let ours = |program: Option<String>, folder: Option<String>| {
            let Some(program) = program else { return Err("a program that could not be read".to_string()) };
            let own = Path::new(&program).strip_prefix(&self.prefix).is_ok_and(|inside| {
                let inside = inside.to_string_lossy();
                if label == NODE_LABEL {
                    inside == "bin/ragon"
                } else {
                    inside.strip_suffix("/sidecars/python/bin/python3").is_some_and(|engine| engine == "engine" || is_engine(engine))
                }
            });
            match folder {
                _ if !own => Err(program),
                Some(folder) if Path::new(&folder) == data => Ok(()),
                Some(folder) => Err(format!("{program} with {folder}")),
                None => Err(format!("{program} with a folder that could not be read")),
            }
        };
        let found = if is(plist) == Is::Absent {
            Ok(())
        } else {
            let text = std::fs::read_to_string(plist).unwrap_or_default();
            let arguments = plist_texts(&text, "ProgramArguments");
            ours(arguments.first().cloned(), data_of(&arguments, plist_texts(&text, "WorkingDirectory").pop()))
        };
        let loaded = || match self.run(&["launchctl", "print", &format!("system/{label}")]) {
            (Some(0), said) => {
                let named = |key: &str| said.lines().find_map(|line| Some(line.trim().strip_prefix(key)?.strip_prefix(" = ")?.to_string()));
                let arguments = said.lines().skip_while(|line| line.trim() != "arguments = {").skip(1);
                let arguments: Vec<String> = arguments.take_while(|line| line.trim() != "}").map(|line| line.trim().to_string()).collect();
                ours(named("program"), data_of(&arguments, named("working directory")))
            }
            (Some(NOT_FOUND), _) => Ok(()),
            (_, said) => Err(format!("what launchctl does not tell ({said})")),
        };
        let other = found.and_then(|()| loaded()).err()?;
        Some(format!("the daemon {label} runs {other}, which is not of this install ({} and {})", self.prefix.display(), self.state.display()))
    }

    /// The node's own `ragon`, which the daemon runs.
    fn own_ragon(&self) -> PathBuf {
        self.prefix.join("bin").join("ragon")
    }

    /// Whether this node has the primary's watchdog, or what an uninstall of it left; its own folder counts when
    /// that goes too (`purge`). It is one a Mac, at its fixed place, and watches a node of the default prefix
    /// only; a copy in another prefix is a file like any other.
    fn has_watchdog(&self, purge: bool) -> bool {
        self.watchdog.parent() == Some(&self.prefix)
            && (is(&self.watchdog) != Is::Absent
                || is(&self.plist(WATCHDOG_LABEL)) != Is::Absent
                || self.loaded(WATCHDOG_LABEL) != Ok(false)
                || purge && is(&self.watchdog_data) != Is::Absent)
    }

    /// The installer's record that it switched Remote Login on: an empty folder of root's.
    fn has_receipt(&self) -> bool {
        use std::os::unix::fs::MetadataExt;
        let receipt = self.prefix.join(RECEIPT);
        is(&receipt) == Is::Folder
            && std::fs::symlink_metadata(&receipt).is_ok_and(|meta| meta.uid() == self.owner)
            && std::fs::read_dir(&receipt).is_ok_and(|mut entries| entries.next().is_none())
    }

    /// One value of a record of the directory; `dscl` puts one with a space in it on its own line.
    fn value(&self, record: &str, key: &str) -> Option<String> {
        let (Some(0), said) = self.run(&["dscl", ".", "-read", record, key]) else { return None };
        let said = said.strip_prefix("dsAttrTypeNative:").unwrap_or(&said);
        Some(said.strip_prefix(key)?.strip_prefix(':')?.trim().to_string()).filter(|value| !value.is_empty())
    }

    /// Whether the account is the installer's: the number is the noted one, and nothing of it says otherwise
    /// (an install that was cut short set only some of the rest). Its marks alone say nothing: install.sh
    /// gives them to an account that was there before it too.
    fn is_our_user(&self, record: Option<&Record>) -> bool {
        let Some(noted) = record.and_then(|record| record.value_of("account")) else { return false };
        let user = format!("/Users/{ACCOUNT}");
        self.value(&user, "UniqueID").as_deref() == Some(noted)
            && self.value(&user, "NFSHomeDirectory").is_none_or(|home| Path::new(&home) == self.node())
            && ACCOUNT_MARKS.iter().all(|(key, wanted)| self.value(&user, key).is_none_or(|found| found == *wanted))
    }

    /// Whether the group is the installer's: of the noted number, with no members,
    /// and not the group of an account that stays.
    fn is_our_group(&self, record: Option<&Record>) -> bool {
        let Some(noted) = record.and_then(|record| record.value_of("group")) else { return false };
        let group = format!("/Groups/{ACCOUNT}");
        self.value(&group, "PrimaryGroupID").as_deref() == Some(noted)
            && (self.value(&format!("/Users/{ACCOUNT}"), "UniqueID").is_none() || self.is_our_user(record))
            && self.value(&group, "GroupMembership").is_none()
    }

    /// Whether the record names the model, and it is there or cannot be seen before sudo.
    fn has_model(&self, made: &BTreeMap<PathBuf, Made>) -> bool {
        made.iter().any(|(path, made)| *made != Made::Folder && self.is_weights(path) && is(path) != Is::Absent)
    }

    /// The parts of a node this Mac has, one line each: the plan. Empty: no node.
    pub fn plan(&self, purge: bool) -> Vec<String> {
        // One that cannot be trusted is refused before the plan is asked for.
        let record = self.record().unwrap_or_default();
        let made = self.made(record.as_ref());
        let mut plan = Vec::new();
        if self.has_watchdog(false) {
            plan.push(if is(&self.watchdog) == Is::Absent {
                format!("the service of the primary's watchdog, whose program is gone ({WATCHDOG_LABEL})")
            } else {
                format!("the primary's watchdog and its service ({} uninstall)", self.watchdog.display())
            });
        }
        if purge && self.has_watchdog(true) && is(&self.watchdog_data) != Is::Absent {
            plan.push(format!("--purge: the key and the records of the primary's watchdog ({})", self.watchdog_data.display()));
        }
        for (label, _) in DAEMONS {
            let plist = self.plist(label);
            if is(&plist) != Is::Absent || self.loaded(label) == Ok(true) {
                plan.push(format!("the daemon {label} ({})", plist.display()));
            }
        }
        if record.is_some() && is(&self.saved_power()) != Is::Absent {
            plan.push("the node's power settings (those from before the install come back)".into());
        }
        if self.has_receipt() {
            plan.push(if self.over_ssh {
                "the record that the installer switched Remote Login on".into()
            } else {
                "Remote Login (SSH), which the installer switched on: it is switched off".into()
            });
        }
        let there = |path: &Path, made: &Made| match (made, is(path)) {
            (_, Is::Absent) => false,
            // The folders go when they are empty; one that is already is what an install that was cut short left.
            (Made::Folder, _) => std::fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none()),
            _ => true,
        };
        let parts: BTreeSet<PathBuf> = made
            .iter()
            .filter(|(path, one)| (purge || !self.is_weights(path)) && there(path, one))
            .map(|(path, _)| self.part(path))
            .collect();
        for part in parts {
            let what = match is(&part) {
                Is::Link => "the link to the engine",
                Is::Folder if part == self.node() && purge && self.has_model(&made) => "--purge: the node's files in it, with the model",
                Is::Folder => "the node's files in it",
                _ => "the node's",
            };
            plan.push(format!("{} ({what})", part.display()));
        }
        if self.listed("Users").is_err() || self.is_our_user(record.as_ref()) || self.is_our_group(record.as_ref()) {
            plan.push(format!("the hidden account {ACCOUNT} and its group"));
        }
        plan
    }

    /// Takes the node down. Call only after the plan was agreed to and [`Self::authorised`].
    #[cfg(test)]
    fn remove(&self, exe: &Path, purge: bool) -> Report {
        self.remove_held(exe, purge, None)
    }

    fn remove_held(&self, exe: &Path, purge: bool, lock: Option<&InstallLock>) -> Report {
        let mut report = Report { left: self.refusals(), ..Report::default() };
        if !report.left.is_empty() {
            return report;
        }
        let _prefix_lock = match std::fs::File::open(&self.prefix) {
            Ok(directory) => {
                if let Err(error) = crate::mac_node_update::lock_prefix(&directory) {
                    report.left.push(format!("{error:#}"));
                    return report;
                }
                Some(directory)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                report.left.push(format!("could not open {}: {error}", self.prefix.display()));
                return report;
            }
        };
        let record = self.record().unwrap_or_default();
        let made = self.made(record.as_ref());
        // First: it would start the daemons again.
        self.unwatch(purge, &mut report);
        if report.left.is_empty() {
            self.daemons(exe, record.is_some(), &mut report);
        }
        if !report.left.is_empty() {
            report.left.push("everything else of the node: it stays until that is gone".into());
            return report;
        }
        self.remote_login(&mut report);
        self.files(&made, !older(record.as_ref()), purge, lock, &mut report);
        self.account(record.as_ref(), &mut report);
        // Whoever has no other ragon runs the next try with the node's own, so it goes when the rest went.
        if report.left.is_empty() {
            self.last(record.as_ref(), &made, lock, &mut report);
        }
        // Only what is in one of the node's folders is for a command: a folder of a person's choice may be
        // shared, and one above it is the Mac's.
        let roots = self.roots();
        report.by_hand.retain(|path| {
            roots.iter().any(|root| path != root && path.starts_with(root)) && !roots.iter().any(|root| root.starts_with(path))
        });
        report
    }

    /// The watchdog removes its own service and program, and its own folder with `--purge`; no record names them.
    /// The program of an older copy goes also when the rest could not, so what is left is looked for afterwards,
    /// and by a next run without the program. While any of it is there, this run has failed.
    fn unwatch(&self, purge: bool, report: &mut Report) {
        if !self.has_watchdog(purge) {
            return;
        }
        if is(&self.watchdog) != Is::Absent {
            let program = self.watchdog.to_string_lossy();
            let words: Vec<&str> = [&*program, "uninstall"].into_iter().chain(purge.then_some("--purge")).collect();
            if let Err(why) = self.root(&words)
                && is(&self.watchdog) != Is::Absent
            {
                return report.left.push(format!("the primary's watchdog: {why}; remove it with: sudo {}", words.join(" ")));
            }
        }
        if let Err(why) = self.unload(WATCHDOG_LABEL) {
            return report.left.push(format!("the service of the primary's watchdog, {WATCHDOG_LABEL}: {why}"));
        }
        self.delete(&self.plist(WATCHDOG_LABEL), report);
        if purge && is(&self.watchdog_data) != Is::Absent {
            let data = self.watchdog_data.to_string_lossy();
            // The watchdog's own folder is a real folder. A link or a file there is somebody's: it stays, named.
            if is(&self.watchdog_data) != Is::Folder {
                return report.left.push(format!("the key and the records of the primary's watchdog, {data}: it is not a folder, so it may not be Ragon's; it stays"));
            }
            let removed = self.root(&["rm", "-rf", &data]);
            if is(&self.watchdog_data) != Is::Absent {
                let why = removed.err().unwrap_or_else(|| "it is still there".into());
                report.left.push(format!("the key and the records of the primary's watchdog, {data}: {why}"));
            }
        }
    }

    fn daemons(&self, exe: &Path, recorded: bool, report: &mut Report) {
        let installed = is(&self.plist(NODE_LABEL)) != Is::Absent
            || self.loaded(NODE_LABEL) != Ok(false)
            || recorded && is(&self.saved_power()) != Is::Absent;
        if installed {
            // It waits until the engine is gone and puts the power settings back. The node's own copy
            // is the version that installed it.
            let own = self.own_ragon();
            let ragon = if is(&own) == Is::File { own } else { exe.to_path_buf() };
            let (ragon, node) = (ragon.to_string_lossy(), self.node());
            if let Err(why) = self.root(&[&ragon, "server", "uninstall", "--state-dir", &node.to_string_lossy()]) {
                report.left.push(format!("the daemon {NODE_LABEL}: {why}"));
            }
        }
        for (label, plist) in DAEMONS.map(|(label, _)| (label, self.plist(label))) {
            if let Err(why) = self.unload(label) {
                report.left.push(format!("the daemon {label}: {why}"));
            } else {
                self.delete(&plist, report);
            }
        }
    }

    /// `bootout` answers before the process is gone, so launchd is asked until it no longer knows it.
    fn unload(&self, label: &str) -> Result<(), String> {
        if !self.loaded(label)? {
            return Ok(());
        }
        let said = self.root(&["launchctl", "bootout", &format!("system/{label}")]);
        for _ in 0..100 {
            if !self.loaded(label)? {
                return Ok(());
            }
            if said.is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err(format!("it is still loaded{}", said.err().map(|why| format!(": {why}")).unwrap_or_default()))
    }

    /// Removes one file of the installer's; a link in its place is left and named, and a folder is kept.
    fn delete(&self, path: &Path, report: &mut Report) {
        match is(path) {
            Is::Absent => {}
            Is::Link => report.left.push(format!("{}: a link, which the installer does not make; look where it leads and remove it by hand", path.display())),
            Is::Folder => report.keep(path, " (not the installer's)"),
            Is::File => {
                let removed = self.root(&["rm", "-f", &path.to_string_lossy()]);
                if is(path) != Is::Absent {
                    report.left.push(format!("{}: {}", path.display(), removed.err().unwrap_or_else(|| "it is still there".into())));
                }
            }
        }
    }

    /// The entries of one kind (find's `-type`) in the node's folders, as root: the daemon's are closed to
    /// the user. Links are not followed.
    fn find(&self, kind: &[&str]) -> Result<BTreeSet<PathBuf>, String> {
        let roots: Vec<String> = self.roots().iter().filter(|root| is(root) == Is::Folder).map(|root| root.to_string_lossy().into_owned()).collect();
        if roots.is_empty() {
            return Ok(BTreeSet::new());
        }
        let words: Vec<&str> = std::iter::once("find").chain(roots.iter().map(String::as_str)).chain(kind.iter().copied()).chain(["-print0"]).collect();
        Ok(self.root(&words)?.split('\0').filter(|path| path.starts_with('/')).map(PathBuf::from).collect())
    }

    /// Which of these files have a noted sha256, computed as root.
    fn unchanged(&self, files: &[(&Path, &[String])]) -> Result<BTreeSet<PathBuf>, String> {
        let mut same = BTreeSet::new();
        for some in files.chunks(200) {
            let paths: Vec<String> = some.iter().map(|(path, _)| path.to_string_lossy().into_owned()).collect();
            let words: Vec<&str> = ["shasum", "-a", "256"].into_iter().chain(paths.iter().map(String::as_str)).collect();
            let said = self.root(&words)?;
            let sums: BTreeMap<&str, &str> = said.lines().filter_map(|line| line.split_once("  ")).map(|(sum, path)| (path, sum)).collect();
            let noted = some.iter().zip(&paths).filter(|((_, noted), path)| sums.get(path.as_str()).is_some_and(|sum| noted.iter().any(|one| one == sum)));
            same.extend(noted.map(|((path, _), _)| path.to_path_buf()));
        }
        Ok(same)
    }

    /// Removes what the install made and is still as it was; everything else in the node's folders stays
    /// and is named. The node's own `ragon`, the record and their folders go last ([`Self::last`]).
    fn files(&self, made: &BTreeMap<PathBuf, Made>, recorded: bool, purge: bool, lock: Option<&InstallLock>, report: &mut Report) {
        if let Err(why) = self.take(made, recorded, purge, lock, report) {
            report.left.push(format!("the node's files: {why}"));
        }
    }

    fn take(&self, made: &BTreeMap<PathBuf, Made>, recorded: bool, purge: bool, lock: Option<&InstallLock>, report: &mut Report) -> Result<(), String> {
        let mut last = vec![self.own_ragon(), self.record_path(), self.prefix.join("bin"), self.prefix.clone()];
        last.extend(lock.map(|lock| lock.path.clone()));
        let model = |path: &Path| !purge && self.is_weights(path);
        let goes = |path: &PathBuf| !last.contains(path) && !model(path);

        let files = self.find(&["-type", "f"])?;
        let mut noted: Vec<(&Path, &[String])> = Vec::new();
        let mut doomed: BTreeSet<PathBuf> = BTreeSet::new();
        for path in files.iter().filter(|path| goes(path)) {
            match made.get(path) {
                Some(Made::File(sums)) => noted.push((path, sums)),
                Some(Made::Data) => _ = doomed.insert(path.clone()),
                _ => {}
            }
        }
        if purge && self.has_model(made) {
            println!("Comparing the model's files with the install record; this takes a minute or two.");
        }
        doomed.extend(self.unchanged(&noted)?);
        let links = self.find(&["-type", "l"])?;
        let leads = |link: &PathBuf| std::fs::read_link(link).ok().and_then(|target| target.to_str().map(str::to_string));
        doomed.extend(links.into_iter().filter(|link| goes(link) && matches!(made.get(link), Some(Made::Link(targets)) if leads(link).is_some_and(|target| targets.contains(&target)))));

        let mut parts: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
        for path in &doomed {
            parts.entry(self.part(path)).or_default().push(path.to_string_lossy().into_owned());
        }
        let mut failed: BTreeMap<PathBuf, String> = BTreeMap::new();
        for (part, files) in &parts {
            for some in files.chunks(200) {
                let words: Vec<&str> = ["rm", "-f"].into_iter().chain(some.iter().map(String::as_str)).collect();
                if let Err(why) = self.root(&words) {
                    failed.entry(part.clone()).or_insert(why);
                }
            }
        }
        // Deepest first, so a folder whose folders went is empty in its turn.
        let folders: Vec<String> =
            made.iter().rev().filter(|(path, one)| **one == Made::Folder && goes(path) && is(path) != Is::Absent).map(|(path, _)| path.to_string_lossy().into_owned()).collect();
        let present = self.find(&["-type", "d"])?;
        let folders: Vec<&str> = folders.iter().map(String::as_str).filter(|path| present.contains(Path::new(path))).collect();
        for some in folders.chunks(200) {
            let words: Vec<&str> =
                std::iter::once("find").chain(some.iter().copied()).chain(["-maxdepth", "0", "-type", "d", "-empty", "-exec", "rmdir", "{}", ";"]).collect();
            if let Err(why) = self.root(&words) {
                failed.entry(self.part(Path::new(some[0]))).or_insert(why);
            }
        }

        // What is there now: what should have gone is left, the rest is somebody's.
        let folders = self.find(&["-type", "d"])?;
        let others = self.find(&["!", "-type", "d"])?;
        let full: BTreeSet<&Path> = folders.iter().chain(&others).filter_map(|path| path.parent()).collect();
        let empty = folders.iter().filter(|path| !full.contains(path.as_path()));
        let stuck = others.iter().filter(|path| doomed.contains(*path)).chain(empty.clone().filter(|path| goes(path) && made.get(*path) == Some(&Made::Folder)));
        for path in stuck {
            let part = self.part(path);
            failed.entry(part).or_insert_with(|| format!("{} is still there", path.display()));
        }
        report.left.extend(failed.iter().map(|(part, why)| format!("{}: {why}", part.display())));

        let roots = self.roots();
        let mut kept: BTreeMap<PathBuf, &str> = BTreeMap::new();
        for path in others.iter().filter(|path| !doomed.contains(*path)).chain(empty.filter(|path| made.get(*path) != Some(&Made::Folder))) {
            if last.contains(path) || model(path) && matches!(made.get(path), Some(Made::File(_) | Made::Data)) {
                continue;
            }
            // The highest folder that nobody noted says it for all that is in it; never one of the node's
            // folders, or one above them.
            let mut top = path.as_path();
            for dir in path.ancestors().skip(1).take_while(|dir| !roots.iter().any(|root| root.starts_with(dir)) && made.get(*dir) != Some(&Made::Folder) && !last.iter().any(|one| one == dir)) {
                top = dir;
            }
            let why = match (made.contains_key(top), recorded) {
                (true, _) => "changed since the install",
                (false, true) => "not the installer's",
                (false, false) => "no install record says that it is the node's",
            };
            kept.insert(top.to_path_buf(), why);
        }
        // Not what an earlier step named already.
        kept.retain(|path, _| !report.left.iter().chain(&report.kept).any(|line| names_path(line, path)));
        for (path, why) in &kept {
            report.keep(path, &format!(" ({why})"));
        }
        Ok(())
    }

    /// The node's own `ragon`, then the record and the two folders. Once that `ragon` is gone nothing can be
    /// run again, so what stays after it is an empty folder or a list, which are named and harm nobody.
    fn last(&self, record: Option<&Record>, made: &BTreeMap<PathBuf, Made>, lock: Option<&InstallLock>, report: &mut Report) {
        if let Some(lock) = lock.filter(|lock| !lock.in_place()) {
            report.left.push(format!("{}: the installer lock changed; run this again", lock.path.display()));
            return;
        }
        let own = self.own_ragon();
        if is(&own) == Is::File {
            let sums = match made.get(&own) {
                Some(Made::File(sums)) => Some(sums),
                _ => None,
            };
            let ours = sums.is_some_and(|sums| self.unchanged(&[(&own, sums)]).is_ok_and(|same| !same.is_empty()));
            if !ours {
                report.keep(&own, if sums.is_some() { " (not the ragon that the installer put there)" } else { " (no install record says that it is the node's)" });
            } else {
                self.delete(&own, report);
                if !report.left.is_empty() {
                    return;
                }
            }
        }
        let path = self.record_path();
        if let Some(record) = record {
            let model = self.has_model(made) && self.find(&["-type", "f"]).is_ok_and(|files| files.iter().any(|file| self.is_weights(file) && made.contains_key(file)));
            let account = self.is_our_user(Some(record)) || self.is_our_group(Some(record));
            let done = if model || account {
                // What is still there goes with a later run: the model with --purge, the account when nobody uses it.
                let text = record.only(|kind, path| {
                    let path = Path::new(path);
                    match kind {
                        "root" | "older" => true,
                        "account" | "group" => account,
                        "dir" => path == self.prefix || model && WEIGHTS.iter().any(|name| self.node().join(name).starts_with(path)) || model && self.is_weights(path),
                        _ => model && self.is_weights(path),
                    }
                });
                if model {
                    report.kept.push(format!("{} (the model, and {} that names it; --node --purge removes both)", self.node().display(), path.display()));
                }
                let put = format!("printf %s \"$2\" | {{ {}; }}", install_record::PUT);
                self.root(&["sh", "-c", &put, "sh", &path.to_string_lossy(), &text])
            } else {
                self.root(&["rm", "-f", &path.to_string_lossy()])
            };
            if let Err(why) = done {
                report.keep(&path, &format!(": {why}"));
            }
        }
        if let Some(lock) = lock {
            if lock.created || made.get(&lock.path) == Some(&Made::Data) {
                if let Err(why) = self.remove_install_lock(lock) {
                    report.keep(&lock.path, &format!(": {why}"));
                }
            } else {
                report.keep(&lock.path, " (no install record says that it is the node's)");
            }
        }
        for dir in [self.prefix.join("bin"), self.prefix.clone()] {
            if is(&dir) != Is::Folder || !names(&dir).is_empty() {
                continue;
            }
            let why = match made.get(&dir) {
                Some(Made::Folder) => self.root(&["rmdir", &dir.to_string_lossy()]).err(),
                _ => Some("no install record says that it is the node's".into()),
            };
            if let Some(why) = why {
                report.keep(&dir, &format!(", an empty folder: {why}"));
            }
        }
    }

    /// Whether Remote Login is on, as `install.sh` reads it.
    fn remote_login_on(&self) -> Option<bool> {
        let (Some(0), jobs) = self.run(&["launchctl", "print-disabled", "system"]) else { return None };
        jobs.lines().find_map(|line| match line.trim().strip_prefix("\"com.openssh.sshd\" => ")? {
            "disabled" | "true" => Some(false),
            "enabled" | "false" => Some(true),
            _ => None,
        })
    }

    /// Takes back Remote Login when the installer's receipt says that it switched it on.
    fn remote_login(&self, report: &mut Report) {
        let receipt = self.prefix.join(RECEIPT);
        if !self.has_receipt() {
            // Something else of that name says nothing about Remote Login, which is then the person's.
            if is(&receipt) != Is::Absent {
                report.keep(&receipt, " (not the installer's record); Remote Login (SSH) stays as it is");
            }
            return;
        }
        if self.over_ssh {
            report.kept.push(format!("Remote Login (SSH) stays on, since you are signed in over it; to switch it off: {SSH_SETTINGS}"));
        } else if self.remote_login_on() != Some(false) {
            // As the installer does: a state that cannot be read is never written.
            let said = match self.remote_login_on() {
                Some(_) => self.root(&["/usr/sbin/systemsetup", "-f", "-setremotelogin", "off"]),
                None => Err("its state could not be read".into()),
            };
            if self.remote_login_on() != Some(false) {
                // The receipt stays, so the next run tries again. macOS refuses a terminal without Full Disk Access.
                report.left.push(format!(
                    "Remote Login (SSH), which the installer switched on ({}): {}; switch it off in {SSH_SETTINGS}, then run this again",
                    receipt.display(),
                    said.err().unwrap_or_else(|| "macOS does not say that it is off".into())
                ));
                return;
            }
        }
        if let Err(why) = self.root(&["rmdir", &receipt.to_string_lossy()]) {
            report.left.push(format!("{}: {why}", receipt.display()));
        }
    }

    /// What stays in the node's folders becomes root's before the account goes: the number of a deleted
    /// account can be given to a new one.
    fn hand_over(&self) -> Result<(), String> {
        let Some(id) = self.value(&format!("/Users/{ACCOUNT}"), "UniqueID") else { return Ok(()) };
        let roots: Vec<String> = self.roots().iter().filter(|root| is(root) == Is::Folder).map(|root| root.to_string_lossy().into_owned()).collect();
        if roots.is_empty() {
            return Ok(());
        }
        let words: Vec<&str> =
            std::iter::once("find").chain(roots.iter().map(String::as_str)).chain(["-user", &id, "-exec", "chown", "-h", "0:0", "{}", "+"]).collect();
        self.root(&words).map(|_| ())
    }

    fn account(&self, record: Option<&Record>, report: &mut Report) {
        // The forge's daemons, for one, run as the same account.
        let daemons = self.library.join("LaunchDaemons");
        let users: Vec<String> = names(&daemons)
            .into_iter()
            .filter(|name| std::fs::read(daemons.join(name)).is_ok_and(|text| text.windows(ACCOUNT.len()).any(|part| part == ACCOUNT.as_bytes())))
            .collect();
        if !users.is_empty() {
            report.kept.push(format!("the account {ACCOUNT}: {} in {} still runs as it", users.join(", "), daemons.display()));
            return;
        }
        // The group first: the account's own entries are what tells whose both are, also on the next run.
        for (kind, what, ours) in [("Groups", "group", self.is_our_group(record)), ("Users", "account", self.is_our_user(record))] {
            let entry = format!("/{kind}/{ACCOUNT}");
            let gone = self.listed(kind).and_then(|there| {
                if there && !ours {
                    report.kept.push(format!("the {what} {ACCOUNT}: nothing shows that this install made it; if it is the node's: sudo dscl . -delete {entry}"));
                }
                if !there || !ours {
                    return Ok(());
                }
                if kind == "Users" {
                    self.hand_over()?;
                }
                self.root(&["dscl", ".", "-delete", &entry])?;
                if self.listed(kind)? { Err("the record is still there".into()) } else { Ok(()) }
            });
            if let Err(why) = gone {
                return report.left.push(format!("{entry}: {why}"));
            }
        }
    }
}

/// Whether a report's line is about `path` or something in it, not about a longer name.
fn names_path(line: &str, path: &Path) -> bool {
    let path = path.to_string_lossy();
    line.match_indices(&*path).any(|(at, _)| line[at + path.len()..].starts_with(['/', ':', ' ', ')']))
}

/// The folders of the model in the node's.
const WEIGHTS: [&str; 2] = ["model", "drafter"];

/// Whether (a part of) this node was there before installs kept a record.
fn older(record: Option<&Record>) -> bool {
    record.is_none_or(|record| record.value_of("older").is_some())
}

/// `ragon uninstall --node` on a Mac: the exit code when the run ends here, or `None` when the
/// user's client, whose files `client` names one a line, goes next.
pub fn run(mac: &Mac, options: &Options, exe: &Path, client: Option<&str>) -> Option<i32> {
    let refused = mac.refusals();
    if !refused.is_empty() {
        eprintln!("❌ Nothing removed: this is not a node as `install.sh --role node` leaves it.");
        for line in &refused {
            eprintln!("   - {line}");
        }
        return Some(1);
    }
    let mut plan = mac.plan(options.purge);
    if plan.is_empty() {
        println!("Nothing removed: no Ragon node is left on this Mac. `ragon uninstall` removes the client.");
        return Some(0);
    }
    if !options.purge && mac.has_model(&mac.made(mac.record().unwrap_or_default().as_ref())) {
        println!("Kept: the model in {} (--purge removes it too).", mac.node().display());
    }
    plan.extend(client.into_iter().flat_map(str::lines).map(str::to_string));
    if let Some(code) = super::go_ahead(&plan, options.yes) {
        return Some(code);
    }
    if !mac.authorised(options.yes) {
        eprintln!("❌ Nothing removed: the node's files are root's and sudo refused. {}", if options.yes { "Run `sudo -v` first, or leave out --yes and sudo asks." } else { "Run it again as an administrator of this Mac." });
        return Some(1);
    }
    let lock = match mac.install_lock() {
        Ok(lock) => lock,
        Err(why) => {
            eprintln!("❌ Nothing removed: {why}.");
            return Some(1);
        }
    };
    let report = mac.remove_held(exe, options.purge, Some(&lock));
    if lock.created && !report.left.is_empty() {
        let _ = mac.remove_install_lock(&lock);
    }
    drop(lock);
    for line in &report.kept {
        println!("Kept: {line}");
    }
    if report.left.is_empty() {
        if let Some(line) = super::by_hand("sudo rm -rf", &report.by_hand) {
            println!("{line}");
        }
        println!("✅ The Ragon node is removed from this Mac.");
        return client.is_none().then_some(0);
    }
    eprintln!("❌ The Ragon node is not all removed. Left:");
    for line in &report.left {
        eprintln!("   - {line}");
    }
    if client.is_some() {
        eprintln!("This user's ragon stays, so you can run `ragon uninstall --node` again.");
    } else if is(&mac.own_ragon()) == Is::File {
        eprintln!("The node's ragon stays, so you can run this again: {} uninstall --node", mac.own_ragon().display());
    }
    Some(1)
}

#[cfg(test)]
#[path = "uninstall_mac_tests.rs"]
mod tests;
