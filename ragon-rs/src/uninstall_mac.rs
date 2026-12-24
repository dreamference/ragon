//! `ragon uninstall --node` on a Mac: takes back what `install.sh --role node` put there.
//!
//! In the order that keeps a second run possible: the daemons first (while one still runs, nothing
//! else goes), then the root-owned files, the role account, and the user's own client last, only when
//! the rest went. Every path is one the installer or `ragon update` names; anything else in those
//! folders is the person's and is named as kept. A link where the installer makes a folder or a file
//! is left and named: it may lead anywhere. The model stays unless `--purge` asks for it too.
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

/// The installer's and the updater's own entries of the prefix (`install.sh`, `mac_node_update.rs`).
/// The Remote Login receipt is not one of them: [`Mac::remote_login`] settles it first.
fn is_prefix_entry(name: &str) -> bool {
    let engine = |name: &str| name.strip_prefix("engine-").is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()));
    matches!(name, "remote-login.flock" | "remote-login.lock" | ".engine.link.new")
        || engine(name)
        || name.strip_prefix('.').and_then(|name| name.strip_suffix(".new").or_else(|| name.strip_suffix(".old"))).is_some_and(engine)
}

const NODE_BINARIES: [&str; 3] = ["ragon", "ragon.previous", ".ragon.new"];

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
        for name in names(&self.prefix).iter().filter(|name| is_prefix_entry(name)) {
            shown(self.prefix.join(name), "the engine and the installer's files", &mut plan);
        }
        for name in NODE_BINARIES {
            shown(self.prefix.join("bin").join(name), "the node's own ragon", &mut plan);
        }
        if is(&self.prefix.join(RECEIPT)) != Is::Absent {
            plan.push(if self.over_ssh {
                "the record that the installer switched Remote Login on".into()
            } else {
                "Remote Login (SSH), which the installer switched on: it is switched off".into()
            });
        }
        for (_, data, log) in SIDECARS {
            shown(self.state.join(data), "a sidecar's data", &mut plan);
            shown(self.logs().join(log), "its log", &mut plan);
        }
        shown(self.state.join(".config").join("dreamference"), "the node id and the daemon's settings", &mut plan);
        match std::fs::read_dir(self.node()) {
            Ok(_) if purge => shown(self.node(), "--purge: the node's folder with the model", &mut plan),
            Ok(_) => {
                if names(&self.node()).iter().any(|name| !is_weights(name)) || names(&self.node()).is_empty() {
                    plan.push(format!("{} (the node's folder, without the model)", self.node().display()));
                }
            }
            Err(_) => shown(self.node(), if purge { "--purge: the node's folder with the model" } else { "the node's folder, without the model" }, &mut plan),
        }
        if self.record("Users") != Ok(false) || self.record("Groups") != Ok(false) {
            plan.push(format!("the hidden account and group {ACCOUNT}"));
        }
        plan
    }

    /// Takes the node down. Call only after the plan was agreed to and [`Self::authorised`].
    pub fn remove(&self, exe: &Path, purge: bool) -> Report {
        let mut report = Report::default();
        self.daemons(exe, &mut report);
        if !report.left.is_empty() {
            report.left.push("everything else of the node: it stays while a daemon could not be taken down".into());
            return report;
        }
        self.remote_login(&mut report);
        self.prefix_files(&mut report);
        self.state_files(purge, &mut report);
        self.account(&mut report);
        report
    }

    fn daemons(&self, exe: &Path, report: &mut Report) {
        let mut mine = Vec::new();
        for label in std::iter::once(NODE_LABEL).chain(SIDECARS.map(|(label, ..)| label)) {
            let plist = self.plist(label);
            if is(&plist) == Is::Link {
                report.left.push(format!("the daemon {label}: {} is a link, not the installer's file", plist.display()));
            } else {
                mine.push((label, plist));
            }
        }
        let installed = is(&self.plist(NODE_LABEL)) != Is::Absent
            || self.loaded(NODE_LABEL) != Ok(false)
            || is(&self.saved_power()) != Is::Absent;
        if installed && mine.first().is_some_and(|(label, _)| *label == NODE_LABEL) {
            // It waits until the engine is gone and puts the power settings back. The node's own copy
            // is the version that installed it.
            let own = self.prefix.join("bin").join("ragon");
            let linked = is(&self.prefix) == Is::Link || is(&self.prefix.join("bin")) == Is::Link;
            let ragon = if !linked && is(&own) == Is::File { own } else { exe.to_path_buf() };
            if let Err(why) = self.root(&[&ragon.to_string_lossy(), "server", "uninstall"]) {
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

    /// Removes one file or folder of the installer's; a link in its place is left and named.
    fn delete(&self, path: &Path, report: &mut Report) {
        match is(path) {
            Is::Absent => {}
            Is::Link => report.left.push(format!("{}: a link, which the installer does not make; look where it leads and remove it by hand", path.display())),
            Is::Folder | Is::File => {
                let removed = self.root(&["rm", "-rf", &path.to_string_lossy()]);
                if is(path) != Is::Absent {
                    report.left.push(format!("{}: {}", path.display(), removed.err().unwrap_or_else(|| "it is still there".into())));
                }
            }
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
        if is(&self.prefix) == Is::Link || is(&receipt) == Is::Absent {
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
        self.delete(&receipt, report);
    }

    fn prefix_files(&self, report: &mut Report) {
        if !self.is_folder(&self.prefix, report) {
            return;
        }
        let engine = self.prefix.join("engine");
        match std::fs::read_link(&engine) {
            // The installer's own link: `engine-<version>`, beside it.
            Ok(target) if target.to_str().is_some_and(is_prefix_entry) => {
                if let Err(why) = self.root(&["rm", "-f", &engine.to_string_lossy()]) {
                    report.left.push(format!("{}: {why}", engine.display()));
                }
            }
            Ok(_) => self.delete(&engine, report),
            Err(_) => {}
        }
        for name in names(&self.prefix).iter().filter(|name| is_prefix_entry(name)) {
            self.delete(&self.prefix.join(name), report);
        }
        let bin = self.prefix.join("bin");
        if self.is_folder(&bin, report) {
            for name in NODE_BINARIES {
                self.delete(&bin.join(name), report);
            }
            self.close(&bin, report);
        }
        self.close(&self.prefix, report);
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
            self.delete(&self.state.join(data), report);
        }
        let config = self.state.join(".config");
        if self.is_folder(&config, report) {
            self.delete(&config.join("dreamference"), report);
            self.close(&config, report);
        }
        if purge {
            self.delete(&self.node(), report);
        } else if self.is_folder(&self.node(), report) {
            self.node_without_weights(report);
        }
        self.close(&self.state, report);
    }

    /// The node's folder without the model, which stays as root's: its account goes, and the number
    /// of a deleted account can be given to a new one.
    fn node_without_weights(&self, report: &mut Report) {
        let node = self.node();
        let path = node.to_string_lossy();
        let emptied = self
            .root(&["find", &path, "-mindepth", "1", "-maxdepth", "1", "!", "-name", "model", "!", "-name", "drafter", "-exec", "rm", "-rf", "{}", "+"])
            .and_then(|_| self.root(&["chown", "-R", "0:0", &path]))
            .and_then(|_| self.root(&["chmod", "0755", &path]));
        if let Err(why) = emptied {
            report.left.push(format!("{path}: {why}"));
        } else if names(&node).is_empty() {
            self.close(&node, report);
        } else {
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
        let user = format!("/Users/{ACCOUNT}");
        match self.record("Users") {
            Ok(true) => {
                // The installer's account is hidden and lives in the node's folder.
                let (_, hidden) = self.run(&["dscl", ".", "-read", &user, "IsHidden"]);
                let (_, home) = self.run(&["dscl", ".", "-read", &user, "NFSHomeDirectory"]);
                if hidden.split_whitespace().last() != Some("1") || !home.ends_with(&*self.node().to_string_lossy()) {
                    report.left.push(format!("the account {ACCOUNT}: not as the installer makes it (hidden, home {}); if it is the node's: sudo dscl . -delete {user}", self.node().display()));
                    return;
                }
            }
            Ok(false) => {}
            Err(why) => return report.left.push(format!("the account {ACCOUNT}: {why}")),
        }
        for kind in ["Users", "Groups"] {
            let gone = self.record(kind).and_then(|there| {
                if !there {
                    return Ok(());
                }
                self.root(&["dscl", ".", "-delete", &format!("/{kind}/{ACCOUNT}")])?;
                if self.record(kind)? { Err("the record is still there".into()) } else { Ok(()) }
            });
            if let Err(why) = gone {
                report.left.push(format!("/{kind}/{ACCOUNT}: {why}"));
            }
        }
    }
}

/// Whether a report's line is about `path` or something in it, not about a longer name.
fn names_path(line: &str, path: &Path) -> bool {
    let path = path.to_string_lossy();
    line.match_indices(&*path).any(|(at, _)| line[at + path.len()..].starts_with(['/', ':', ' ', ')']))
}

fn is_weights(name: &str) -> bool {
    matches!(name, "model" | "drafter")
}

/// `ragon uninstall --node` on a Mac: the exit code when the run ends here, or `None` when the
/// user's client goes next.
pub fn run(mac: &Mac, options: &Options, exe: &Path, client: Option<&str>) -> Option<i32> {
    let mut plan = mac.plan(options.purge);
    if plan.is_empty() {
        println!("Nothing removed: no Ragon node is left on this Mac. `ragon uninstall` removes the client.");
        return Some(0);
    }
    if !options.purge && names(&mac.node()).iter().any(|name| is_weights(name)) {
        println!("Kept: the model in {} (--purge removes it too).", mac.node().display());
    }
    plan.extend(client.map(str::to_string));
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
    eprintln!("This user's ragon stays, so you can run `ragon uninstall --node` again.");
    Some(1)
}

#[cfg(test)]
#[path = "uninstall_mac_tests.rs"]
mod tests;
