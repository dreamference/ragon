//! `ragon uninstall --node` on a Mac: takes back what `install.sh --role node` put there.
//!
//! Before anything: the folders must be real ones and the registered daemons this install's own
//! ([`Mac::refusals`]). Then in the order that keeps a second run possible: the daemons first (while
//! one still runs, nothing else goes), the root-owned files, the role account, the node's own `ragon`,
//! and the user's own client last, only when the rest went. Files go by the list of what the installer,
//! `ragon update` and the daemons write, folders only once they are empty; anything else in them is the
//! person's and is named as kept. The model stays unless `--purge` asks for it too.
//!
//! The installer turns on no automatic login and adds no firewall rule, so neither is touched here.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::Options;

const NODE_LABEL: &str = "ai.dreamference.ragon-node";
/// The three daemons of `dreamference/chat/mac_sidecars.py`, each with its data folder and its log.
const SIDECARS: [(&str, &str, &str); 3] = [
    ("ai.dreamference.ragon-searxng", "searxng", "searxng.log"),
    ("ai.dreamference.ragon.images", "images", "images.log"),
    ("ai.dreamference.ragon.speech", "speech", "speech.log"),
];
const ACCOUNT: &str = "_ragon";
/// `launchctl print` for a service launchd does not know.
const NOT_FOUND: i32 = 113;
const RECEIPT: &str = "remote-login-enabled";
/// What the pairing and the daemon keep in a `.config/dreamference` of the node.
const NODE_CONFIG: [&str; 6] =
    ["node-id", "node-advertise.json", "node-power.json", "joins-cluster", "primary-jwt.pub.pem", "service-key"];
const SSH_SETTINGS: &str = "System Settings > General > Sharing > Remote Login";

/// Where the node is and how its tools are called; a test names its own folders and stand-ins.
pub struct Mac {
    /// `/usr/local/lib/ragon`
    pub prefix: PathBuf,
    /// `/Library/Application Support/Ragon`
    pub state: PathBuf,
    /// `/Library`: the LaunchDaemons and the sidecars' logs.
    pub library: PathBuf,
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
/// `engine-0.9.12`, and `.engine-0.9.12.new` or `.old` while it is replaced. Not `engine-2-notes`.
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

/// What an engine's tarball holds (`scripts/mac_engine_tarball.py`), by its path in the folder.
fn is_engine_file(file: &str) -> bool {
    file == "bin/ragon-serve"
        || file == "sidecars/platform.json"
        || file.starts_with("sidecars/python/")
        || file.strip_prefix("lib/").is_some_and(|name| !name.contains('/') && name.ends_with(".dylib"))
}

/// What the supervisor, its engine and the pairing write in the node's folder, by the path in it.
fn is_node_file(file: &str) -> bool {
    use ragon_supervisor::{cli, macos_power, sidecar_run};
    matches!(file, "launchd.log" | cli::ENGINE_LOG | cli::SUPERVISOR_LOG | cli::STATUS_FILE | "status.txt.tmp" | cli::STOP_FILE)
        || file == sidecar_run::STATUS_LINES
        || file == macos_power::SAVED_FILE
        || file.strip_prefix(".config/dreamference/").is_some_and(|name| NODE_CONFIG.contains(&name))
        || file.strip_prefix(".local/share/dreamference/cluster-tls/").is_some_and(|name| matches!(name, "node.pem" | "primary.pem" | "trust.pem"))
}

/// What the sidecars keep in their data folders, by the folder and the path in it.
fn is_sidecar_file(data: &str, file: &str) -> bool {
    match data {
        "searxng" => file == "settings.yml",
        // dreamference/chat/siglip_onnx_server.py, MODEL_FILE_NAMES
        "images" => matches!(file, "text_model.onnx" | "text.onnx" | "vision_model.onnx" | "vision.onnx" | "tokenizer.json"),
        // faster-whisper's model, itself or as the Hugging Face cache of an older install.
        "speech" => {
            matches!(file, "model.bin" | "config.json" | "tokenizer.json" | "preprocessor_config.json" | "vocabulary.txt" | "vocabulary.json")
                || file.starts_with("models--Systran--faster-whisper-")
        }
        _ => false,
    }
}

/// The text of `<key>…</key><string>…</string>` in a property list, or of the first of an array.
fn plist_text(plist: &str, key: &str) -> Option<String> {
    let (_, rest) = plist.split_once(&format!("<key>{key}</key>"))?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("<array>").unwrap_or(rest).trim_start();
    let (text, _) = rest.strip_prefix("<string>")?.split_once("</string>")?;
    let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    Some(text.replace("&amp;", "&"))
}

const NODE_BINARIES: [&str; 3] = ["ragon", "ragon.previous", ".ragon.new"];
/// The locks of the installer's Remote Login step in the prefix; the second is an older one's folder.
const LOCKS: [&str; 2] = ["remote-login.flock", "remote-login.lock"];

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
            tools: None,
            over_ssh: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].iter().any(|name| named(name).is_some()),
            // SAFETY: geteuid only reads this process's own user id.
            sudo: unsafe { libc::geteuid() } != 0,
            owner: 0,
        })
    }

    fn command(&self, words: &[&str]) -> std::process::Command {
        let Some(tools) = &self.tools else { return std::process::Command::new(words[0]) };
        let mut command = std::process::Command::new(tools.join(words[0]));
        command.env("PATH", format!("{}:/usr/bin:/bin", tools.display()));
        command
    }

    /// Runs a command; its exit code (`None`: it did not start) and what it said.
    fn run(&self, words: &[&str]) -> (Option<i32>, String) {
        match self.command(words).args(&words[1..]).stdin(Stdio::null()).output() {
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
            || (!yes && self.command(&["sudo"]).arg("-v").status().is_ok_and(|status| status.success()))
    }

    fn plist(&self, label: &str) -> PathBuf {
        self.library.join("LaunchDaemons").join(format!("{label}.plist"))
    }

    fn logs(&self) -> PathBuf {
        self.library.join("Logs").join("Ragon")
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
    fn record(&self, kind: &str) -> Result<bool, String> {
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
        let daemons = std::iter::once(NODE_LABEL).chain(SIDECARS.map(|(label, ..)| label));
        let mut links: Vec<PathBuf> = [self.prefix.join("bin"), self.node(), self.state.join(".config").join("dreamference"), self.logs(), agent.clone()]
            .into_iter()
            .chain(daemons.clone().map(|label| self.plist(label)))
            .flat_map(|path| path.ancestors().map(Path::to_path_buf).collect::<Vec<_>>())
            .filter(|path| is(path) == Is::Link)
            .collect();
        links.sort();
        links.dedup();
        refused.extend(links.iter().map(|link| format!("{}: a link, which the installer does not make; look where it leads", link.display())));
        if !refused.is_empty() {
            return refused;
        }
        for label in daemons {
            refused.extend(self.not_ours(label, &self.plist(label)));
        }
        if is(&agent) != Is::Absent {
            refused.extend(self.not_ours(NODE_LABEL, &agent));
        }
        // It is run as root below, so it must be the file root put there.
        let own = self.own_ragon();
        if is(&own) != Is::Absent {
            use std::os::unix::fs::MetadataExt;
            for (path, wanted) in [(&self.prefix, Is::Folder), (&self.prefix.join("bin"), Is::Folder), (&own, Is::File)] {
                let sound = |meta: std::fs::Metadata| meta.uid() == self.owner && meta.mode() & 0o022 == 0;
                if is(path) != wanted || !std::fs::symlink_metadata(path).is_ok_and(sound) {
                    refused.push(format!("{}: not as the installer makes it (root's, and nobody else can write it)", path.display()));
                }
            }
        }
        refused
    }

    /// Why the registered daemon is not this install's: the program and the folder that its plist and
    /// launchd itself name. `None`: it is this install's, or there is none.
    fn not_ours(&self, label: &str, plist: &Path) -> Option<String> {
        let node = label == NODE_LABEL;
        let ours = |program: Option<String>, folder: Option<String>| {
            let Some(program) = program else { return Err("a program that could not be read".to_string()) };
            let own = Path::new(&program).strip_prefix(&self.prefix).is_ok_and(|inside| {
                let inside = inside.to_string_lossy();
                if node {
                    inside == "bin/ragon"
                } else {
                    inside.strip_suffix("/sidecars/python/bin/python3").is_some_and(|engine| engine == "engine" || is_engine(engine))
                }
            });
            if !own {
                return Err(program);
            }
            match folder {
                Some(folder) if node && Path::new(&folder) != self.node() => Err(format!("{program} in {folder}")),
                None if node => Err(format!("{program} in a folder that could not be read")),
                _ => Ok(()),
            }
        };
        let found = if is(plist) == Is::Absent {
            Ok(())
        } else {
            let text = std::fs::read_to_string(plist).unwrap_or_default();
            ours(plist_text(&text, "ProgramArguments"), plist_text(&text, "WorkingDirectory"))
        };
        let loaded = || match self.run(&["launchctl", "print", &format!("system/{label}")]) {
            (Some(0), said) => {
                let named = |key: &str| said.lines().find_map(|line| Some(line.trim().strip_prefix(key)?.strip_prefix(" = ")?.to_string()));
                ours(named("program"), named("working directory"))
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

    /// Whether the account is the installer's: its home is the node's folder, which the installer sets
    /// before it hides the account (its last step, so a half-made one may not be hidden yet).
    fn is_our_user(&self) -> bool {
        let user = format!("/Users/{ACCOUNT}");
        self.value(&user, "NFSHomeDirectory").is_some_and(|home| Path::new(&home) == self.node())
            && self.value(&user, "IsHidden").is_none_or(|hidden| hidden == "1")
    }

    /// Whether the group is the installer's: made with the account, of the same number, with no members.
    fn is_our_group(&self) -> bool {
        let (user, group) = (format!("/Users/{ACCOUNT}"), format!("/Groups/{ACCOUNT}"));
        let id = self.value(&group, "PrimaryGroupID");
        id.is_some()
            && self.is_our_user()
            && self.value(&user, "UniqueID") == id
            && self.value(&user, "PrimaryGroupID") == id
            && self.value(&group, "GroupMembership").is_none()
    }

    /// The parts of a node this Mac has, one line each: the plan. Empty: no node.
    pub fn plan(&self, purge: bool) -> Vec<String> {
        let mut plan = Vec::new();
        let shown = |path: PathBuf, what: &str, plan: &mut Vec<String>| {
            if is(&path) != Is::Absent {
                plan.push(format!("{} ({what})", path.display()));
            }
        };
        for label in std::iter::once(NODE_LABEL).chain(SIDECARS.map(|(label, ..)| label)) {
            let plist = self.plist(label);
            if is(&plist) != Is::Absent || self.loaded(label) == Ok(true) {
                plan.push(format!("the daemon {label} ({})", plist.display()));
            }
        }
        if is(&self.saved_power()) != Is::Absent {
            plan.push("the node's power settings (those from before the install come back)".into());
        }
        shown(self.prefix.join("engine"), "the link to the engine", &mut plan);
        for name in names(&self.prefix) {
            let path = self.prefix.join(&name);
            if LOCKS.contains(&name.as_str()) || is_engine(&name) && self.has_any(&path, is_engine_file) {
                shown(path, "the engine and the installer's files", &mut plan);
            }
        }
        for name in NODE_BINARIES {
            shown(self.prefix.join("bin").join(name), "the node's own ragon", &mut plan);
        }
        if self.has_receipt() {
            plan.push(if self.over_ssh {
                "the record that the installer switched Remote Login on".into()
            } else {
                "Remote Login (SSH), which the installer switched on: it is switched off".into()
            });
        }
        for (_, data, log) in SIDECARS {
            if self.has_any(&self.state.join(data), |file| is_sidecar_file(data, file)) {
                shown(self.state.join(data), "a sidecar's data", &mut plan);
            }
            shown(self.logs().join(log), "its log", &mut plan);
        }
        for name in NODE_CONFIG {
            shown(self.state.join(".config").join("dreamference").join(name), "the node id and the daemon's settings", &mut plan);
        }
        if purge && names(&self.node()).iter().any(|name| is_weights(name)) {
            plan.push(format!("{} (--purge: the node's folder with the model)", self.node().display()));
        } else if self.has_any(&self.node(), is_node_file) {
            plan.push(format!("{} (the node's folder{})", self.node().display(), if purge { "" } else { ", without the model" }));
        }
        if self.record("Users").is_err() || self.is_our_user() {
            plan.push(format!("the hidden account {ACCOUNT} and its group"));
        }
        plan
    }

    /// Whether a folder is empty, cannot be read before sudo, or holds something the installer placed.
    fn has_any(&self, dir: &Path, ours: impl Fn(&str) -> bool) -> bool {
        fn any(dir: &Path, base: &Path, ours: &dyn Fn(&str) -> bool) -> bool {
            let Ok(entries) = std::fs::read_dir(dir) else { return dir == base };
            entries.flatten().any(|entry| {
                let path = entry.path();
                if is(&path) == Is::Folder { any(&path, base, ours) } else { path.strip_prefix(base).is_ok_and(|file| ours(&file.to_string_lossy())) }
            })
        }
        match is(dir) {
            Is::Folder => names(dir).is_empty() || any(dir, dir, &ours),
            Is::Link => true,
            Is::Absent | Is::File => false,
        }
    }

    /// Takes the node down. Call only after the plan was agreed to and [`Self::authorised`].
    pub fn remove(&self, exe: &Path, purge: bool) -> Report {
        let mut report = Report { left: self.refusals(), ..Report::default() };
        if !report.left.is_empty() {
            return report;
        }
        self.daemons(exe, &mut report);
        if !report.left.is_empty() {
            report.left.push("everything else of the node: it stays while a daemon could not be taken down".into());
            return report;
        }
        self.remote_login(&mut report);
        self.prefix_files(&mut report);
        self.state_files(purge, &mut report);
        self.account(&mut report);
        // Whoever has no other ragon runs the next try with the node's own, so it goes when the rest went.
        if report.left.is_empty() {
            self.delete(&self.own_ragon(), &mut report);
            self.close(&self.prefix.join("bin"), &mut report);
            self.close(&self.prefix, &mut report);
        }
        report
    }

    fn daemons(&self, exe: &Path, report: &mut Report) {
        let mine = std::iter::once(NODE_LABEL).chain(SIDECARS.map(|(label, ..)| label)).map(|label| (label, self.plist(label)));
        let installed = is(&self.plist(NODE_LABEL)) != Is::Absent
            || self.loaded(NODE_LABEL) != Ok(false)
            || is(&self.saved_power()) != Is::Absent;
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
        for (label, plist) in mine {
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
            Is::Folder => report.kept.push(format!("{} (not the installer's)", path.display())),
            Is::File => {
                let removed = self.root(&["rm", "-f", &path.to_string_lossy()]);
                if is(path) != Is::Absent {
                    report.left.push(format!("{}: {}", path.display(), removed.err().unwrap_or_else(|| "it is still there".into())));
                }
            }
        }
    }

    /// Removes what `ours` knows below a folder of the installer's, by the path in it, then the folders
    /// that are empty; the other files are named as kept. `aside` are its entries that nobody touches.
    fn clear(&self, dir: &Path, aside: &[&str], ours: impl Fn(&str) -> bool, report: &mut Report) {
        if !self.is_folder(dir, report) {
            return;
        }
        let path = dir.to_string_lossy();
        // As root: the daemon's folders are closed to the user.
        let found = match self.root(&["find", &path, "!", "-type", "d", "-print0"]) {
            Ok(found) => found,
            Err(why) => return report.left.push(format!("{path}: {why}")),
        };
        let (mut mine, mut others) = (Vec::new(), Vec::new());
        for file in found.split('\0').filter(|file| !file.is_empty()) {
            let inside = file.strip_prefix(&*path).unwrap_or(file).trim_start_matches('/');
            if aside.iter().any(|name| inside.split('/').next() == Some(name)) {
                continue;
            }
            if ours(inside) { mine.push(file) } else { others.push(file) }
        }
        let mut failed = None;
        for some in mine.chunks(500) {
            failed = failed.or(self.root(&[&["rm", "-f"], some].concat()).err());
        }
        // Deepest first, so a folder whose folders went is empty in its turn.
        failed = failed.or(self.root(&["find", &path, "-depth", "-type", "d", "-empty", "-exec", "rmdir", "{}", ";"]).err());
        if let Some(why) = failed {
            report.left.push(format!("{path}: {why}"));
        }
        const SHOWN: usize = 10;
        report.kept.extend(others.iter().take(SHOWN).map(|file| format!("{file} (not the installer's)")));
        if others.len() > SHOWN {
            report.kept.push(format!("{path}: {} more files (not the installer's)", others.len() - SHOWN));
        }
    }

    /// Removes a folder once it is empty; what else is in it is somebody's and is named.
    fn close(&self, dir: &Path, report: &mut Report) {
        if is(dir) != Is::Folder {
            return;
        }
        let others: Vec<String> = names(dir)
            .into_iter()
            .map(|name| dir.join(name))
            // Named already, as left or as kept.
            .filter(|path| !report.left.iter().chain(&report.kept).any(|line| names_path(line, path)))
            .map(|path| format!("{} (not the installer's)", path.display()))
            .collect();
        report.kept.extend(others);
        if names(dir).is_empty()
            && let Err(why) = self.root(&["rmdir", &dir.to_string_lossy()])
        {
            report.left.push(format!("{}: {why}", dir.display()));
        }
    }

    /// Whether `dir` may be worked in; a link in its place is named.
    fn is_folder(&self, dir: &Path, report: &mut Report) -> bool {
        if is(dir) == Is::Link {
            report.left.push(format!("{}: a link, which the installer does not make; look where it leads and remove it by hand", dir.display()));
        }
        is(dir) == Is::Folder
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
                report.kept.push(format!("{} (not the installer's record); Remote Login (SSH) stays as it is", receipt.display()));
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

    /// The prefix without the node's own `ragon`, which goes last.
    fn prefix_files(&self, report: &mut Report) {
        if !self.is_folder(&self.prefix, report) {
            return;
        }
        // The installer's own link, and the one the updater renames over it: to `engine-<version>`, beside it.
        for link in ["engine", ".engine.link.new"].map(|name| self.prefix.join(name)) {
            match std::fs::read_link(&link) {
                Ok(target) if target.to_str().is_some_and(is_engine) => {
                    if let Err(why) = self.root(&["rm", "-f", &link.to_string_lossy()]) {
                        report.left.push(format!("{}: {why}", link.display()));
                    }
                }
                Ok(_) => self.delete(&link, report),
                Err(_) => {}
            }
        }
        for name in names(&self.prefix).iter().filter(|name| is_engine(name)) {
            self.clear(&self.prefix.join(name), &[], is_engine_file, report);
        }
        self.delete(&self.prefix.join(LOCKS[0]), report);
        self.close(&self.prefix.join(LOCKS[1]), report);
        for name in &NODE_BINARIES[1..] {
            self.delete(&self.prefix.join("bin").join(name), report);
        }
    }

    fn state_files(&self, purge: bool, report: &mut Report) {
        let logs = self.logs();
        if self.is_folder(&logs, report) {
            for (_, _, log) in SIDECARS {
                self.delete(&logs.join(log), report);
            }
            self.close(&logs, report);
        }
        if !self.is_folder(&self.state, report) {
            return;
        }
        for (_, data, _) in SIDECARS {
            self.clear(&self.state.join(data), &[], |file| is_sidecar_file(data, file), report);
        }
        let config = self.state.join(".config");
        for name in NODE_CONFIG {
            self.delete(&config.join("dreamference").join(name), report);
        }
        self.close(&config.join("dreamference"), report);
        self.close(&config, report);
        if purge {
            self.clear(&self.node(), &[], |file| is_node_file(file) || file.split_once('/').is_some_and(|(top, _)| is_weights(top)), report);
        } else {
            self.node_without_weights(report);
        }
        self.close(&self.state, report);
    }

    /// The node's folder without the model, which stays as root's: its account goes, and the number
    /// of a deleted account can be given to a new one.
    fn node_without_weights(&self, report: &mut Report) {
        let node = self.node();
        self.clear(&node, &WEIGHTS, is_node_file, report);
        if is(&node) != Is::Folder {
            return;
        }
        let path = node.to_string_lossy();
        let [model, drafter] = WEIGHTS;
        let given = self
            .root(&["find", &path, "-mindepth", "1", "-maxdepth", "1", "-type", "d", "(", "-name", model, "-o", "-name", drafter, ")", "-exec", "chown", "-R", "-h", "0:0", "{}", "+"])
            .and_then(|_| self.root(&["chown", "0:0", &path]))
            .and_then(|_| self.root(&["chmod", "0755", &path]));
        if let Err(why) = given {
            report.left.push(format!("{path}: {why}"));
        } else if names(&node).iter().any(|name| is_weights(name)) {
            report.kept.push(format!("{path} (the model; --node --purge removes it too)"));
        }
    }

    fn account(&self, report: &mut Report) {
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
        for (kind, what, ours) in [("Groups", "group", self.is_our_group()), ("Users", "account", self.is_our_user())] {
            let record = format!("/{kind}/{ACCOUNT}");
            let gone = self.record(kind).and_then(|there| {
                if there && !ours {
                    report.kept.push(format!("the {what} {ACCOUNT}: nothing shows that this install made it; if it is the node's: sudo dscl . -delete {record}"));
                }
                if !there || !ours {
                    return Ok(());
                }
                self.root(&["dscl", ".", "-delete", &record])?;
                if self.record(kind)? { Err("the record is still there".into()) } else { Ok(()) }
            });
            if let Err(why) = gone {
                return report.left.push(format!("{record}: {why}"));
            }
        }
    }
}

/// Whether a report's line is about `path` or something in it, not about a longer name.
fn names_path(line: &str, path: &Path) -> bool {
    let path = path.to_string_lossy();
    line.match_indices(&*path).any(|(at, _)| line[at + path.len()..].starts_with(['/', ':', ' ', ')']))
}

const WEIGHTS: [&str; 2] = ["model", "drafter"];

fn is_weights(name: &str) -> bool {
    WEIGHTS.contains(&name)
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
    if !options.purge && names(&mac.node()).iter().any(|name| is_weights(name)) {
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
    let report = mac.remove(exe, options.purge);
    for line in &report.kept {
        println!("Kept: {line}");
    }
    if report.left.is_empty() {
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
