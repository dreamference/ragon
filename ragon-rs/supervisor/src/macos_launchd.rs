//! The Mac node's LaunchDaemon (owner ruling MN1 (b), MN4 (a); specs/DREAMFERENCE_MAC_NODE.md
//! §4.2): `ai.dreamference.ragon-node` in the system domain, run as the role account `_ragon`,
//! started at boot without a login. launchd starts `ragon server run`, the supervisor in this
//! crate, which holds the engine as its child and restarts it with the core's backoff; launchd only
//! restarts the supervisor itself when it dies.
//!
//! Everything here is pure (the plist text and the `launchctl` argument lists) and is tested on
//! every platform; running `launchctl` (root) is in src/cli.rs, macOS only.

use std::path::{Path, PathBuf};

use crate::installed_node::{self, Entry, FoundNode, Unsure};

/// The role account the daemon runs as (created by the installer, never a person's account).
pub const ROLE_ACCOUNT: &str = "_ragon";
/// Where the installed node keeps its state (status, logs, the saved power settings).
pub const STATE_DIR: &str = "/Library/Application Support/Ragon/node";
/// The node's home: `HOME` of the daemon and its children, so the node id and the advertisement
/// (`.config/dreamference/...`) sit under `/Library/Application Support/Ragon` (§4.2), not under
/// the role account's `/var/empty`.
pub const NODE_HOME: &str = "/Library/Application Support/Ragon";
/// The node id's folder in [`NODE_HOME`]: the role account's, and every account reads there. The
/// service also says here what the others must know when they cannot enter its `--state-dir`.
pub const COMMON_DIR: &str = "/Library/Application Support/Ragon/.config/dreamference";
/// The file there, and in the state folder, that says whom the node follows
/// (ragon_remote_node::primary_only).
pub const FACT_FILE: &str = "follows.json";
/// The directory of the system daemons' plists.
pub const DAEMONS_DIR: &str = "/Library/LaunchDaemons";
/// The directory of the agents every login session loads (root's, so the user cannot change it).
pub const AGENTS_DIR: &str = "/Library/LaunchAgents";
/// Seconds launchd waits before it starts a supervisor that died again (its own floor is 10).
pub const THROTTLE_S: u32 = 10;

/// Who owns the engine (owner ruling MN4). (a) [`Kind::Daemon`], the system domain as `_ragon`,
/// with nobody logged in; (b) [`Kind::Agent`], a LaunchAgent of the login session of the account
/// whose uid it carries, the fallback with automatic login (FileVault off).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Daemon,
    Agent(u32),
}

/// The one switch between MN4 (a) and (b): `true` until the probe mac-probe-metal-daemon shows
/// that a daemon has no Metal device; `server install --launchd agent` takes (b) on one machine.
pub const MN4_DAEMON: bool = true;

/// `ragon-node` -> `ai.dreamference.ragon-node`.
pub fn label_for(service: &str) -> String {
    format!("ai.dreamference.{service}")
}

/// `/Library/LaunchDaemons/ai.dreamference.ragon-node.plist` (an agent's under /Library/LaunchAgents).
pub fn plist_path(kind: Kind, service: &str) -> PathBuf {
    let dir = match kind {
        Kind::Daemon => DAEMONS_DIR,
        Kind::Agent(_) => AGENTS_DIR,
    };
    // A macOS path whatever the host: Path::join would put a backslash in on Windows,
    // where these arguments are built and tested too.
    PathBuf::from(format!("{dir}/{}.plist", label_for(service)))
}

/// The launchd domain: `system`, or `gui/<uid>` for an agent.
pub fn domain(kind: Kind) -> String {
    match kind {
        Kind::Daemon => "system".to_string(),
        Kind::Agent(uid) => format!("gui/{uid}"),
    }
}

/// `system/ai.dreamference.ragon-node`, the target of `launchctl print|kickstart|bootout`.
pub fn service_target(kind: Kind, service: &str) -> String {
    format!("{}/{}", domain(kind), label_for(service))
}

/// What the plist describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Daemon {
    pub label: String,
    /// The full command line: the launcher, then `server run ...`.
    pub program_arguments: Vec<String>,
    /// `UserName`: the role account; empty for an agent (it runs as the session's user).
    pub user_name: String,
    pub working_directory: String,
    /// `HOME` for the supervisor and its children, if set ([`NODE_HOME`] for the daemon).
    pub home: Option<String>,
    /// An agent's plist: loaded in login (Aqua) sessions only, no `UserName`.
    pub agent: bool,
    /// launchd's own stdout/stderr for the supervisor (the engine logs to its own file).
    pub log_path: String,
}

impl Daemon {
    pub fn new(service: &str, program_arguments: Vec<String>, state_dir: &str) -> Self {
        Daemon {
            label: label_for(service),
            program_arguments,
            user_name: ROLE_ACCOUNT.to_string(),
            working_directory: state_dir.to_string(),
            home: Some(NODE_HOME.to_string()),
            agent: false,
            log_path: format!("{}/launchd.log", state_dir.trim_end_matches('/')),
        }
    }

    /// MN4 (b): the same job as a LaunchAgent of the login session (its user's own `HOME`).
    pub fn agent(service: &str, program_arguments: Vec<String>, state_dir: &str) -> Self {
        Daemon { user_name: String::new(), home: None, agent: true, ..Daemon::new(service, program_arguments, state_dir) }
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let text = text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    text.replace("&amp;", "&")
}

fn key_string(out: &mut String, key: &str, value: &str) {
    out.push_str(&format!("\t<key>{key}</key>\n\t<string>{}</string>\n", escape(value)));
}

/// The LaunchDaemon plist. `KeepAlive` restarts the supervisor only after a failure: a clean stop
/// (`server stop`, exit 0) stays stopped. An engine's refusal (exit 3) never reaches launchd: the
/// supervisor keeps running and reports `state: refused` without retrying. No `AbandonProcessGroup`:
/// launchd stopping the job also kills what is left of it (the engine's guard sees to the engine).
pub fn plist(daemon: &Daemon) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n",
    );
    key_string(&mut out, "Label", &daemon.label);
    out.push_str("\t<key>ProgramArguments</key>\n\t<array>\n");
    for arg in &daemon.program_arguments {
        out.push_str(&format!("\t\t<string>{}</string>\n", escape(arg)));
    }
    out.push_str("\t</array>\n");
    if !daemon.agent {
        key_string(&mut out, "UserName", &daemon.user_name);
    }
    if let Some(home) = &daemon.home {
        out.push_str("\t<key>EnvironmentVariables</key>\n\t<dict>\n");
        out.push_str(&format!("\t\t<key>HOME</key>\n\t\t<string>{}</string>\n\t</dict>\n", escape(home)));
    }
    if daemon.agent {
        key_string(&mut out, "LimitLoadToSessionType", "Aqua");
    }
    key_string(&mut out, "WorkingDirectory", &daemon.working_directory);
    out.push_str("\t<key>RunAtLoad</key>\n\t<true/>\n");
    out.push_str("\t<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>\n");
    out.push_str(&format!("\t<key>ThrottleInterval</key>\n\t<integer>{THROTTLE_S}</integer>\n"));
    key_string(&mut out, "ProcessType", "Standard");
    key_string(&mut out, "StandardOutPath", &daemon.log_path);
    key_string(&mut out, "StandardErrorPath", &daemon.log_path);
    out.push_str("</dict>\n</plist>\n");
    out
}

/// `launchctl bootstrap system <plist>` (`gui/<uid>` for an agent): load (and, with RunAtLoad, start) it.
pub fn bootstrap_args(kind: Kind, service: &str) -> Vec<String> {
    vec!["bootstrap".into(), domain(kind), plist_path(kind, service).display().to_string()]
}

/// `launchctl bootout system/<label>`: stop (SIGTERM, the supervisor stops the engine) and unload.
pub fn bootout_args(kind: Kind, service: &str) -> Vec<String> {
    vec!["bootout".into(), service_target(kind, service)]
}

/// `launchctl kickstart system/<label>`: start a loaded daemon that is not running.
pub fn kickstart_args(kind: Kind, service: &str) -> Vec<String> {
    vec!["kickstart".into(), service_target(kind, service)]
}

/// `launchctl print system/<label>`: readable without root.
pub fn print_args(kind: Kind, service: &str) -> Vec<String> {
    vec!["print".into(), service_target(kind, service)]
}

/// `launchctl enable system/<label>`: clear a `launchctl disable` (a disabled service refuses
/// `bootstrap` with error 5); harmless when it is already enabled.
pub fn enable_args(kind: Kind, service: &str) -> Vec<String> {
    vec!["enable".into(), service_target(kind, service)]
}

/// `launchctl print-disabled system` (`gui/<uid>`): the domain's enabled/disabled overrides.
pub fn print_disabled_args(kind: Kind) -> Vec<String> {
    vec!["print-disabled".into(), domain(kind)]
}

/// Whether `launchctl print-disabled` lists the service as disabled: `"<label>" => disabled`
/// (macOS 13 and later) or `"<label>" => true` (earlier).
pub fn parse_disabled(output: &str, service: &str) -> bool {
    let quoted = format!("\"{}\"", label_for(service));
    output.lines().any(|line| {
        let mut parts = line.trim().splitn(2, "=>");
        let (Some(name), Some(value)) = (parts.next(), parts.next()) else { return false };
        name.trim() == quoted && matches!(value.trim(), "disabled" | "true")
    })
}

/// Whether `launchctl print <target>` shows the service loaded: the exit status first (0 loaded,
/// anything else, 113 "Could not find service" on macOS 27, not loaded), the text second when
/// there is no status (the text differs by macOS version).
pub fn print_says_loaded(status: Option<i32>, output: &str) -> bool {
    match status {
        Some(0) => !output.contains("Could not find service"),
        Some(_) => false,
        None => parse_print_state(output) != "not loaded" && !output.trim().is_empty(),
    }
}

/// The job's own `pid = N` (one tab of indent) in `launchctl print`'s output, while it runs.
pub fn parse_print_pid(output: &str) -> Option<u32> {
    output.lines().find_map(|line| {
        let indent = line.len() - line.trim_start_matches('\t').len();
        if indent != 1 {
            return None;
        }
        line.trim().strip_prefix("pid = ")?.trim().parse().ok()
    })
}

/// What launchd has of the service before `server install` loads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState {
    /// launchd does not know it (never installed, uninstalled, or stopped).
    Absent,
    /// Loaded (running or waiting): the old supervisor must be booted out and gone first.
    Loaded,
    /// Not loaded and disabled (`launchctl disable`): `bootstrap` fails with error 5 until enabled.
    Disabled,
}

impl ServiceState {
    pub fn from_launchctl(loaded: bool, disabled: bool) -> Self {
        match (loaded, disabled) {
            (true, _) => ServiceState::Loaded,
            (false, true) => ServiceState::Disabled,
            (false, false) => ServiceState::Absent,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            ServiceState::Absent => "not loaded",
            ServiceState::Loaded => "loaded (the old supervisor was booted out first)",
            ServiceState::Disabled => "disabled (launchctl disable)",
        }
    }
}

/// One step of loading the service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// `launchctl bootout` the loaded service.
    Bootout,
    /// Wait (bounded, [`UNLOAD_WAIT_S`]) until launchd no longer has it and the old pid is gone.
    WaitUnloaded,
    /// Write the plist (install only).
    WritePlist,
    /// `launchctl enable`.
    Enable,
    /// `launchctl bootstrap`, retried once on error 5 after [`BOOTSTRAP_RETRY_S`].
    Bootstrap,
    /// `launchctl kickstart` (start only: a loaded service that is not running).
    Kickstart,
}

/// Seconds `server install` waits after a bootout for the old supervisor to stop its engine and exit.
pub const UNLOAD_WAIT_S: u64 = 60;
/// Seconds before the one retry of a `bootstrap` that failed with error 5.
pub const BOOTSTRAP_RETRY_S: u64 = 5;

/// `server install`: unload what is there and wait for it to be gone, write the plist, enable,
/// load. `load_now` is false for an agent whose account is not logged in (it loads at its login).
pub fn install_plan(state: ServiceState, load_now: bool) -> Vec<Step> {
    let mut steps = Vec::new();
    if state == ServiceState::Loaded {
        steps.extend([Step::Bootout, Step::WaitUnloaded]);
    }
    steps.extend([Step::WritePlist, Step::Enable]);
    if load_now {
        steps.push(Step::Bootstrap);
    }
    steps
}

/// `server start` with the service installed: enable it, then start a loaded one or load it.
pub fn start_plan(loaded: bool) -> Vec<Step> {
    vec![Step::Enable, if loaded { Step::Kickstart } else { Step::Bootstrap }]
}

/// A `launchctl` call that failed: its exit status (if it exited) and what it said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub status: Option<i32>,
    pub said: String,
}

/// launchd's "5: Input/output error": the service is still unloading, or it is disabled. The exit
/// status first, the text second.
pub fn is_io_error(failed: &Failed) -> bool {
    failed.status == Some(5) || failed.said.contains("failed: 5:")
}

/// `bootstrap`, retried once after `pause` when it fails with error 5.
pub fn bootstrap_retrying(mut attempt: impl FnMut() -> Result<(), Failed>, pause: impl FnOnce()) -> Result<(), Failed> {
    match attempt() {
        Err(failed) if is_io_error(&failed) => {
            pause();
            attempt()
        }
        other => other,
    }
}

/// The message of a `bootstrap` that still failed, naming the state the service was in.
pub fn bootstrap_failure(kind: Kind, service: &str, state: ServiceState, failed: &Failed) -> String {
    let retried = if is_io_error(failed) { " (also after one retry)" } else { "" };
    format!(
        "launchctl {} failed{retried}: {}; the service was {} before this step; \
         `launchctl print {}` and `launchctl print-disabled {}` show what launchd has",
        bootstrap_args(kind, service).join(" "),
        failed.said.trim(),
        state.describe(),
        service_target(kind, service),
        domain(kind),
    )
}

/// The node that is installed as a daemon, whatever its `--name` and `--state-dir`: the one plist in
/// `daemons` ([`DAEMONS_DIR`]) that runs `server run`. None when there is none.
///
/// # Errors
/// The folder or a plist cannot be read, or two of them run a node.
pub fn daemon_node(daemons: &Path) -> Result<Option<FoundNode>, Unsure> {
    let closed = |error: std::io::Error| Unsure::Unread(format!("{} cannot be read: {error}", daemons.display()));
    let entries = match std::fs::read_dir(daemons) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        listed => listed.and_then(Iterator::collect::<std::io::Result<Vec<_>>>).map_err(closed)?,
    };
    let of = |service: &str| daemons.join(format!("{}.plist", label_for(service)));
    installed_node::the_one(entries.iter().filter_map(|entry| daemon_in(&entry.path())).collect(), |one, other| {
        format!("two nodes are installed on this Mac: {} and {}; keep one", of(&one.name).display(), of(&other.name).display())
    })
}

/// What the plist at `path` says of a node; None when it is no daemon of Ragon's, or another one.
fn daemon_in(path: &Path) -> Option<Entry> {
    let file = path.file_name()?.to_string_lossy();
    let name = file.strip_prefix(&label_for(""))?.strip_suffix(".plist")?.to_string();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => return Some(Entry::Unread(format!("{} cannot be read: {error}", path.display()))),
    };
    let Some(written) = program_arguments(&text) else { return Some(Entry::Unclear(format!("{} does not say what it runs", path.display()))) };
    // Where update rollback is set up, `ragon-rescue` stands before the daemon's own command line.
    let arguments = crate::start_guard::read_words(&label_for(&name), &written);
    let at = arguments.windows(2).position(|two| two == ["server", "run"])?;
    Some(match crate::cli::parse(&arguments[at + 1..]) {
        Ok(options) => Entry::Node(FoundNode { name, program: PathBuf::from(&arguments[0]), state: options.state_dir }),
        Err(error) => Entry::Unclear(format!("{}: {error}", path.display())),
    })
}

/// The command line in a plist as [`plist`] writes it.
fn program_arguments(plist: &str) -> Option<Vec<String>> {
    let (_, rest) = plist.split_once("<key>ProgramArguments</key>")?;
    let (list, _) = rest.split_once("<array>")?.1.split_once("</array>")?;
    Some(list.split("<string>").skip(1).filter_map(|word| word.split_once("</string>")).map(|(word, _)| unescape(word)).collect())
}

/// The account a daemon's plist, as [`plist`] writes it, runs its service as.
pub fn user_name(plist: &str) -> Option<String> {
    let (_, rest) = plist.split_once("<key>UserName</key>")?;
    Some(unescape(rest.split_once("<string>")?.1.split_once("</string>")?.0))
}

/// The installed kind from which plist exists (the daemon's first) and the console user's uid.
pub fn installed_kind(service: &str, exists: impl Fn(&Path) -> bool, console_uid: Option<u32>) -> Option<Kind> {
    if exists(&plist_path(Kind::Daemon, service)) {
        return Some(Kind::Daemon);
    }
    let agent = Kind::Agent(console_uid.unwrap_or(0));
    exists(&plist_path(agent, service)).then_some(agent)
}

/// `server install --launchd daemon|agent`: the kind to install, [`MN4_DAEMON`] when not given.
/// An agent needs the uid of the account whose session runs it.
pub fn kind_to_install(choice: Option<&str>, uid: Option<u32>) -> Result<Kind, String> {
    match (choice, MN4_DAEMON) {
        (Some("daemon"), _) | (None, true) => Ok(Kind::Daemon),
        (Some("agent"), _) | (None, false) => {
            uid.filter(|&u| u != 0).map(Kind::Agent).ok_or_else(|| "an agent needs the login account (--account)".to_string())
        }
        (Some(other), _) => Err(format!("--launchd takes daemon or agent, not {other:?}")),
    }
}

/// The `service_state` value of `server status` from `launchctl print`'s output: `running`,
/// `waiting` (loaded, not running), `not loaded` (launchd does not know it), or `unknown`.
pub fn parse_print_state(output: &str) -> &'static str {
    if output.contains("Could not find service") {
        return "not loaded";
    }
    // The job's own `state = ...` is the first one at one tab of indent; nested blocks
    // (endpoints, the spawn's sub-dicts) indent deeper.
    for line in output.lines() {
        let indent = line.len() - line.trim_start_matches('\t').len();
        let Some(value) = line.trim().strip_prefix("state = ") else { continue };
        if indent != 1 {
            continue;
        }
        return match value.trim() {
            // `xpcproxy`: launchd is exec'ing the job (it already has a pid), seen for a moment at start.
            "running" | "xpcproxy" => "running",
            "not running" | "waiting" | "spawn scheduled" | "exited" => "waiting",
            _ => "unknown",
        };
    }
    "unknown"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_daemon_is_found_by_what_it_runs() {
        let dir = std::env::temp_dir().join(format!("ragon-daemons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(daemon_node(&dir), Ok(None), "no folder");
        std::fs::create_dir_all(&dir).unwrap();
        let put = |service: &str, words: &[&str]| {
            let words = words.iter().map(|word| word.to_string()).collect();
            std::fs::write(dir.join(format!("{}.plist", label_for(service))), plist(&Daemon::new(service, words, "/x"))).unwrap();
        };
        put("ragon-voice", &["/x/ragon", "server", "sidecar", "run", "--state-dir", "/voice"]);
        std::fs::write(dir.join("org.example.plist"), "bplist00").unwrap();
        assert_eq!(daemon_node(&dir), Ok(None), "no node among them");
        // What cannot be listed is not empty.
        assert!(matches!(daemon_node(&dir.join("org.example.plist")), Err(Unsure::Unread(_))));
        // Another name, another folder, and the engine's own argument of the same name.
        put("my-node", &["/x/ragon", "server", "run", "--service", "--name", "my-node", "--state-dir", "/a & b's <c>", "--", "/x/e", "--state-dir", "/no"]);
        let node = FoundNode { name: "my-node".into(), program: "/x/ragon".into(), state: "/a & b's <c>".into() };
        assert_eq!(daemon_node(&dir), Ok(Some(node.clone())));
        // Tracker #3882: through the guard of update rollback it is the same node with the same program.
        let own = ["/x/ragon", "server", "run", "--service", "--name", "my-node", "--state-dir", "/a & b's <c>", "--", "/x/e"];
        put("my-node", &[&[crate::start_guard::MAC_RESCUE, "--start=ai.dreamference.my-node", "--"], &own[..]].concat());
        assert_eq!(daemon_node(&dir), Ok(Some(node.clone())));
        put("ragon-node", &["/x/ragon", "server", "run", "--state-dir", STATE_DIR, "--", "/x/e"]);
        let Err(Unsure::Several { reason: two, nodes: Some(mut nodes) }) = daemon_node(&dir) else { panic!("two") };
        nodes.sort_by(|one, other| one.name.cmp(&other.name));
        assert_eq!(nodes, [node, FoundNode { name: "ragon-node".into(), program: "/x/ragon".into(), state: STATE_DIR.into() }]);
        assert!(two.contains("ai.dreamference.my-node.plist") && two.contains("ai.dreamference.ragon-node.plist"), "{two}");
        std::fs::write(dir.join("ai.dreamference.my-node.plist"), "bplist00").unwrap();
        let Err(Unsure::Several { reason: unknown, nodes: None }) = daemon_node(&dir) else { panic!("one is damaged") };
        assert!(unknown.contains("ai.dreamference.my-node.plist does not say what it runs"), "{unknown}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn daemon() -> Daemon {
        Daemon::new(
            "ragon-node",
            vec![
                "/Library/Application Support/Ragon/bin/ragon".into(),
                "server".into(),
                "run".into(),
                "--state-dir".into(),
                STATE_DIR.into(),
                "--".into(),
                "/Library/Application Support/Ragon/bin/ragon-serve".into(),
                "--model".into(),
                "a&b<c>".into(),
            ],
            STATE_DIR,
        )
    }

    #[test]
    fn the_names() {
        assert_eq!(label_for("ragon-node"), "ai.dreamference.ragon-node");
        assert_eq!(
            plist_path(Kind::Daemon, "ragon-node"),
            PathBuf::from("/Library/LaunchDaemons/ai.dreamference.ragon-node.plist")
        );
        assert_eq!(service_target(Kind::Daemon, "ragon-node"), "system/ai.dreamference.ragon-node");
        assert_eq!(
            plist_path(Kind::Agent(501), "ragon-node"),
            PathBuf::from("/Library/LaunchAgents/ai.dreamference.ragon-node.plist")
        );
        assert_eq!(service_target(Kind::Agent(501), "ragon-node"), "gui/501/ai.dreamference.ragon-node");
    }

    #[test]
    fn the_plist_is_a_daemon_for_the_role_account_restarted_only_after_a_failure() {
        let text = plist(&daemon());
        assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist"));
        assert!(text.contains("\t<key>Label</key>\n\t<string>ai.dreamference.ragon-node</string>\n"));
        assert!(text.contains("\t<key>UserName</key>\n\t<string>_ragon</string>\n"));
        assert!(text.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"));
        assert!(text.contains("<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>\n\t</dict>"));
        assert!(text.contains("<key>ThrottleInterval</key>\n\t<integer>10</integer>"));
        assert!(text.contains(
            "<key>StandardErrorPath</key>\n\t<string>/Library/Application Support/Ragon/node/launchd.log</string>"
        ));
        assert!(!text.contains("AbandonProcessGroup"));
        assert!(!text.contains("LimitLoadToSessionType"), "a daemon, not an agent");
        assert!(text.contains(
            "\t<key>EnvironmentVariables</key>\n\t<dict>\n\t\t<key>HOME</key>\n\t\t<string>/Library/Application Support/Ragon</string>\n\t</dict>\n"
        ));
        assert!(text.ends_with("</dict>\n</plist>\n"));
    }

    #[test]
    fn the_arguments_are_listed_in_order_and_escaped() {
        let text = plist(&daemon());
        let args: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.contains("<key>ProgramArguments</key>"))
            .skip(2)
            .take_while(|l| !l.contains("</array>"))
            .collect();
        assert_eq!(args.len(), 9);
        assert_eq!(args[0], "\t\t<string>/Library/Application Support/Ragon/bin/ragon</string>");
        assert_eq!(args[1], "\t\t<string>server</string>");
        assert_eq!(args[8], "\t\t<string>a&amp;b&lt;c&gt;</string>");
        assert_eq!(escape("\"'"), "&quot;&apos;");
    }

    #[test]
    fn the_launchctl_arguments() {
        assert_eq!(
            bootstrap_args(Kind::Daemon, "ragon-node"),
            ["bootstrap", "system", "/Library/LaunchDaemons/ai.dreamference.ragon-node.plist"]
        );
        assert_eq!(bootout_args(Kind::Daemon, "ragon-node"), ["bootout", "system/ai.dreamference.ragon-node"]);
        assert_eq!(kickstart_args(Kind::Daemon, "ragon-node"), ["kickstart", "system/ai.dreamference.ragon-node"]);
        assert_eq!(print_args(Kind::Daemon, "ragon-node"), ["print", "system/ai.dreamference.ragon-node"]);
        let agent = Kind::Agent(501);
        assert_eq!(
            bootstrap_args(agent, "ragon-node"),
            ["bootstrap", "gui/501", "/Library/LaunchAgents/ai.dreamference.ragon-node.plist"]
        );
        assert_eq!(bootout_args(agent, "ragon-node"), ["bootout", "gui/501/ai.dreamference.ragon-node"]);
        assert_eq!(kickstart_args(agent, "ragon-node"), ["kickstart", "gui/501/ai.dreamference.ragon-node"]);
    }

    #[test]
    fn the_account_of_an_installed_daemon_is_read_from_its_plist() {
        assert_eq!(user_name(&plist(&daemon())).as_deref(), Some(ROLE_ACCOUNT));
        assert_eq!(user_name(&plist(&Daemon { user_name: "a&b".into(), ..daemon() })).as_deref(), Some("a&b"));
        assert_eq!(user_name(&plist(&Daemon::agent("ragon-node", vec!["/x/ragon".into()], "/s"))), None);
    }

    #[test]
    fn the_agent_plist_runs_in_the_login_session_without_a_user_name() {
        let d = daemon();
        let agent = Daemon::agent("ragon-node", d.program_arguments.clone(), STATE_DIR);
        let text = plist(&agent);
        assert!(!text.contains("UserName"), "an agent runs as the session's user");
        assert!(!text.contains("EnvironmentVariables"), "the user's own HOME");
        assert!(text.contains("\t<key>LimitLoadToSessionType</key>\n\t<string>Aqua</string>\n"));
        assert!(text.contains("\t<key>RunAtLoad</key>\n\t<true/>\n"));
        assert!(text.contains("<key>KeepAlive</key>\n\t<dict>\n\t\t<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert!(text.contains("<key>ThrottleInterval</key>\n\t<integer>10</integer>"));
    }

    #[test]
    fn one_switch_picks_the_daemon_and_install_can_take_the_agent() {
        const { assert!(MN4_DAEMON, "MN4 (a) until the Metal-from-a-daemon probe says otherwise") };
        assert_eq!(kind_to_install(None, Some(501)), Ok(Kind::Daemon));
        assert_eq!(kind_to_install(Some("daemon"), None), Ok(Kind::Daemon));
        assert_eq!(kind_to_install(Some("agent"), Some(501)), Ok(Kind::Agent(501)));
        assert!(kind_to_install(Some("agent"), None).is_err());
        assert!(kind_to_install(Some("agent"), Some(0)).is_err(), "never root's session");
        assert!(kind_to_install(Some("launchd"), Some(501)).is_err());
    }

    #[test]
    fn the_installed_kind_is_read_from_the_plist_that_exists() {
        let daemon_plist = plist_path(Kind::Daemon, "ragon-node");
        let agent_plist = plist_path(Kind::Agent(0), "ragon-node");
        assert_eq!(installed_kind("ragon-node", |p| p == daemon_plist, Some(501)), Some(Kind::Daemon));
        assert_eq!(installed_kind("ragon-node", |p| p == agent_plist, Some(501)), Some(Kind::Agent(501)));
        assert_eq!(installed_kind("ragon-node", |_| false, Some(501)), None);
    }

    #[test]
    fn the_state_from_launchctl_print() {
        // A service launchd does not know, as a normal user sees it (macOS 27).
        let missing = "Bad request.\nCould not find service \"ai.dreamference.ragon-node\" in domain for system\n";
        assert_eq!(parse_print_state(missing), "not loaded");
        let running = "system/ai.dreamference.ragon-node = {\n\tactive count = 1\n\tpath = /Library/LaunchDaemons/ai.dreamference.ragon-node.plist\n\ttype = LaunchDaemon\n\tstate = running\n\n\tprogram = /x/ragon\n\tendpoints = {\n\t\tstate = active\n\t}\n\tpid = 412\n}\n";
        assert_eq!(parse_print_state(running), "running");
        let idle = "system/ai.dreamference.ragon-node = {\n\tendpoints = {\n\t\tstate = active\n\t}\n\tstate = not running\n}\n";
        assert_eq!(parse_print_state(idle), "waiting");
        assert_eq!(parse_print_state("gui/501/x = {\n\tstate = xpcproxy\n\tpid = 71380\n}\n"), "running");
        assert_eq!(parse_print_state("system/x = {\n\tstate = penalty box\n}\n"), "unknown");
        assert_eq!(parse_print_state(""), "unknown");
    }

    #[test]
    fn enable_and_print_disabled_arguments() {
        assert_eq!(enable_args(Kind::Daemon, "ragon-node"), ["enable", "system/ai.dreamference.ragon-node"]);
        assert_eq!(enable_args(Kind::Agent(501), "ragon-node"), ["enable", "gui/501/ai.dreamference.ragon-node"]);
        assert_eq!(print_disabled_args(Kind::Daemon), ["print-disabled", "system"]);
        assert_eq!(print_disabled_args(Kind::Agent(501)), ["print-disabled", "gui/501"]);
    }

    #[test]
    fn the_disabled_flag_from_print_disabled() {
        let now = "disabled services = {\n\t\"com.apple.ftpd\" => disabled\n\t\"ai.dreamference.ragon-node\" => disabled\n}\n";
        assert!(parse_disabled(now, "ragon-node"));
        let older = "disabled services = {\n\t\"ai.dreamference.ragon-node\" => true\n}\n";
        assert!(parse_disabled(older, "ragon-node"));
        let enabled = "disabled services = {\n\t\"ai.dreamference.ragon-node\" => enabled\n\t\"com.apple.x\" => disabled\n}\n";
        assert!(!parse_disabled(enabled, "ragon-node"));
        assert!(!parse_disabled("disabled services = {\n\t\"ai.dreamference.ragon-node\" => false\n}\n", "ragon-node"));
        assert!(!parse_disabled("disabled services = {\n\t\"ai.dreamference.ragon-node-2\" => disabled\n}\n", "ragon-node"));
        assert!(!parse_disabled("", "ragon-node"));
    }

    #[test]
    fn loaded_goes_by_the_exit_status_first() {
        let running = "system/ai.dreamference.ragon-node = {\n\tstate = running\n\tpid = 412\n}\n";
        assert!(print_says_loaded(Some(0), running));
        assert!(!print_says_loaded(Some(113), "Could not find service \"ai.dreamference.ragon-node\" in domain for system\n"));
        assert!(!print_says_loaded(Some(113), "some other macOS wording\n"), "the status decides");
        assert!(print_says_loaded(None, running), "no status: the text");
        assert!(!print_says_loaded(None, "Could not find service \"x\"\n"));
        assert_eq!(parse_print_pid(running), Some(412));
        assert_eq!(parse_print_pid("system/x = {\n\tstate = not running\n\tendpoints = {\n\t\tpid = 9\n\t}\n}\n"), None);
    }

    #[test]
    fn the_install_plan_for_the_three_states() {
        use Step::*;
        assert_eq!(ServiceState::from_launchctl(false, false), ServiceState::Absent);
        assert_eq!(ServiceState::from_launchctl(true, false), ServiceState::Loaded);
        assert_eq!(ServiceState::from_launchctl(true, true), ServiceState::Loaded, "loaded wins: boot it out first");
        assert_eq!(ServiceState::from_launchctl(false, true), ServiceState::Disabled);
        // Absent: enable (harmless), bootstrap.
        assert_eq!(install_plan(ServiceState::Absent, true), [WritePlist, Enable, Bootstrap]);
        // Running (the 09:38Z re-setup over a serving node): boot out, wait until gone, enable, bootstrap.
        assert_eq!(install_plan(ServiceState::Loaded, true), [Bootout, WaitUnloaded, WritePlist, Enable, Bootstrap]);
        // Disabled (item 140): enable before bootstrap.
        assert_eq!(install_plan(ServiceState::Disabled, true), [WritePlist, Enable, Bootstrap]);
        // An agent whose account is not logged in loads at its login: enabled, not bootstrapped.
        assert_eq!(install_plan(ServiceState::Disabled, false), [WritePlist, Enable]);
        for state in [ServiceState::Absent, ServiceState::Loaded, ServiceState::Disabled] {
            let plan = install_plan(state, true);
            let enable = plan.iter().position(|s| *s == Enable).unwrap();
            assert_eq!(plan[enable + 1], Bootstrap, "{state:?}: enable right before bootstrap");
        }
    }

    #[test]
    fn start_also_enables() {
        assert_eq!(start_plan(false), [Step::Enable, Step::Bootstrap]);
        assert_eq!(start_plan(true), [Step::Enable, Step::Kickstart]);
        assert_eq!(UNLOAD_WAIT_S, 60);
    }

    fn io_error() -> Failed {
        Failed { status: Some(5), said: "Bootstrap failed: 5: Input/output error\n".into() }
    }

    #[test]
    fn bootstrap_is_retried_once_on_error_5() {
        let mut calls = 0;
        let mut paused = 0;
        let ok = bootstrap_retrying(
            || {
                calls += 1;
                if calls == 1 { Err(io_error()) } else { Ok(()) }
            },
            || paused += 1,
        );
        assert_eq!((ok, calls, paused), (Ok(()), 2, 1));

        let mut calls = 0;
        let still = bootstrap_retrying(
            || {
                calls += 1;
                Err(io_error())
            },
            || {},
        );
        assert_eq!(calls, 2, "one retry, not more");
        let message = bootstrap_failure(Kind::Daemon, "ragon-node", ServiceState::Disabled, &still.unwrap_err());
        assert!(message.contains("bootstrap system /Library/LaunchDaemons/ai.dreamference.ragon-node.plist failed (also after one retry)"));
        assert!(message.contains("Bootstrap failed: 5: Input/output error; the service was disabled (launchctl disable)"));
        assert!(message.contains("launchctl print-disabled system"));

        // The text alone (no status) also counts as error 5; other errors are not retried.
        assert!(is_io_error(&Failed { status: None, said: "Bootstrap failed: 5: Input/output error".into() }));
        let mut calls = 0;
        let other = bootstrap_retrying(
            || {
                calls += 1;
                Err(Failed { status: Some(37), said: "Bootstrap failed: 37: Operation already in progress".into() })
            },
            || panic!("no pause for another error"),
        );
        assert_eq!(calls, 1);
        assert!(other.is_err());
    }
}
