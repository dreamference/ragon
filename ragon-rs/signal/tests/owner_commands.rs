//! `ragon signal group allow|disallow|member` and `ragon signal trust`, run as the owner runs them:
//! the command line in, the owner's typed answer on stdin, and a stand-in `sudo` (the only program
//! that changes anything, here a script that logs its argv) on a scratch node. Each command runs in
//! a child process, the test binary itself, so stdin is a real pipe and `PATH` is the child's alone.

#![cfg(unix)]

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

use ragon_signal::bridge::Delivery;
use ragon_signal::cli::Host;
use ragon_signal::cli::Invocation;
use ragon_signal::cli::run;
use ragon_signal::gate::Mode;
use ragon_signal::gate::Owner;
use ragon_signal::state::Config;

const GROUP: &str = "abc123GroupId=";
const BRIDGE: &str = "/usr/local/lib/ragon/ragon-signal";
const STATE: &str = "/var/lib/ragon-signal";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The child half: when the parent asks, run one `ragon signal` command line and exit with its code.
#[test]
fn the_signal_command_the_parent_asked_for() {
    let Ok(line) = std::env::var("RAGON_TEST_SIGNAL_ARGS") else { return };
    let words: Vec<String> = line.split('\u{1f}').map(str::to_string).collect();
    let root = PathBuf::from(std::env::var("RAGON_TEST_SIGNAL_ROOT").unwrap());
    let invocation = Invocation { bridge: None, bridge_commands: std::env::var("RAGON_TEST_SIGNAL_BRIDGE").is_ok(), host: Host { root }, home: None, service_home: None };
    let code = run(&words, &invocation);
    std::io::stdout().flush().unwrap();
    std::process::exit(code);
}

struct Node {
    scratch: Scratch,
}

impl Node {
    fn new(tag: &str) -> Node {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ragon-signal-owner-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("root/var/lib/ragon-signal")).unwrap();
        let sudo = dir.join("bin/sudo");
        // Logs every call; fails the owner-trust step when `fail-trust` exists, a stop when `fail-stop` does.
        std::fs::write(
            &sudo,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\n\
                 case \"$*\" in\n\
                 *trust-owner*) [ -e '{dir}/fail-trust' ] && exit 1;;\n\
                 'systemctl stop'*) [ -e '{dir}/fail-stop' ] && exit 1;;\n\
                 esac\nexit 0\n",
                log = dir.join("sudo.log").display(),
                dir = dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
        Node { scratch: Scratch(dir) }
    }

    fn dir(&self) -> &Path {
        &self.scratch.0
    }

    /// Runs `ragon signal <words>` with `typed` on its stdin; returns (exit code, stdout).
    fn run(&self, words: &[&str], typed: &str) -> (i32, String) {
        self.run_as(words, typed, false)
    }

    /// As `run`, as the bridge's own account does when sudo hands it a bridge command.
    fn run_as(&self, words: &[&str], typed: &str, bridge: bool) -> (i32, String) {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "the_signal_command_the_parent_asked_for", "--nocapture", "--test-threads=1"])
            .env("RAGON_TEST_SIGNAL_ARGS", words.join("\u{1f}"))
            .env("RAGON_TEST_SIGNAL_ROOT", self.dir().join("root"))
            .env("PATH", format!("{}:/usr/bin:/bin", self.dir().join("bin").display()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if bridge {
            command.env("RAGON_TEST_SIGNAL_BRIDGE", "1");
        }
        let mut child = command.spawn().unwrap();
        // A command that refuses before it asks never reads what was typed: a closed pipe is no failure.
        let _ = child.stdin.take().unwrap().write_all(typed.as_bytes());
        let output = child.wait_with_output().unwrap();
        (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// What the stand-in `sudo` was asked, one line per call.
    fn asked(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir().join("sudo.log")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn group_calls(&self) -> Vec<String> {
        self.asked().into_iter().filter(|line| line.contains("group-set")).collect()
    }
}

fn group_set(rest: &str) -> String {
    format!("-u ragon-signal {BRIDGE} group-set --state {STATE} {rest}")
}

#[test]
fn group_allow_asks_for_a_typed_yes_and_only_then_passes_the_group_confirmed() {
    let node = Node::new("allow");
    let (code, shown) = node.run(&["group", "allow", GROUP, "--label", "Family"], "yes\n");
    assert_eq!(code, 0);
    assert!(shown.contains("Signal groups run through your own account"), "the notice is shown first: {shown}");
    assert_eq!(node.group_calls(), [group_set(&format!("allow {GROUP} --label Family --confirmed"))]);

    // Anything but the word, and no answer at all, changes nothing.
    for (tag, typed) in [("no", "no\n"), ("y", "y\n"), ("empty", "\n"), ("eof", "")] {
        let node = Node::new(&format!("allow-{tag}"));
        let (code, _) = node.run(&["group", "allow", GROUP], typed);
        assert_eq!(code, 1, "{tag}");
        assert!(node.group_calls().is_empty(), "{tag}: a refused confirmation reaches no bridge: {:?}", node.asked());
    }
}

#[test]
fn group_disallow_and_member_change_the_list_through_the_bridge_account_without_asking() {
    let node = Node::new("members");
    assert_eq!(node.run(&["group", "disallow", GROUP], "").0, 0);
    assert_eq!(node.run(&["group", "member", "add", GROUP, "alice"], "").0, 0);
    assert_eq!(node.run(&["group", "member", "remove", GROUP, "alice"], "").0, 0);
    assert_eq!(
        node.group_calls(),
        [
            group_set(&format!("disallow {GROUP}")),
            group_set(&format!("member-add {GROUP} alice")),
            group_set(&format!("member-remove {GROUP} alice")),
        ]
    );
}

#[test]
fn a_group_command_that_is_misspelled_or_names_no_bridge_changes_nothing() {
    let node = Node::new("group-refused");
    assert_eq!(node.run(&["group", "allow"], "yes\n").0, 2);
    assert_eq!(node.run(&["group", "member", "add", GROUP], "").0, 2);
    assert_eq!(node.run(&["group", "disallow", GROUP, "--name", "nowhere"], "").0, 2);
    assert!(node.group_calls().is_empty(), "{:?}", node.asked());
}

/// What `ragon signal trust` asks of the system for the default bridge, in order.
fn trust_calls() -> Vec<String> {
    vec![
        "systemctl stop ragon-signal.service".to_string(),
        format!("-u ragon-signal {BRIDGE} trust-owner --state {STATE}"),
        "systemctl start ragon-signal.service".to_string(),
    ]
}

fn trust_asked(node: &Node) -> Vec<String> {
    node.asked().into_iter().filter(|line| !line.contains(" account --state")).collect()
}

#[test]
fn trust_stops_the_unit_runs_trust_owner_as_the_bridge_account_and_starts_the_unit_again() {
    let node = Node::new("trust");
    assert_eq!(node.run(&["trust"], "").0, 0);
    assert_eq!(trust_asked(&node), trust_calls());
}

#[test]
fn a_trust_that_fails_still_starts_the_unit_and_fails_and_a_unit_that_will_not_stop_is_left_alone() {
    let node = Node::new("trust-fails");
    std::fs::write(node.dir().join("fail-trust"), "").unwrap();
    assert_eq!(node.run(&["trust"], "").0, 1, "a refused trust is a failed command");
    assert_eq!(trust_asked(&node), trust_calls(), "the bridge is started again after a failed trust");

    let node = Node::new("trust-stuck");
    std::fs::write(node.dir().join("fail-stop"), "").unwrap();
    assert_eq!(node.run(&["trust"], "").0, 1);
    assert_eq!(trust_asked(&node), ["systemctl stop ragon-signal.service"], "nothing is trusted while the bridge runs");
}

#[test]
fn a_trust_for_a_bridge_this_node_does_not_have_runs_nothing() {
    let node = Node::new("trust-none");
    assert_eq!(node.run(&["trust", "--name", "work"], "").0, 2);
    assert!(node.asked().is_empty(), "{:?}", node.asked());
}

const OWNER: &str = "11111111-2222-3333-4444-555555555555";

/// A bridge folder with a dedicated-number owner whose key was `old`, and a signal-cli stand-in that
/// reports the key `new` with a safety number and logs every call.
fn bridge_state(node: &Node, old: &str, new: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let state = node.dir().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let cli = node.dir().join("signal-cli");
    std::fs::write(
        &cli,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\n\
             case \"$*\" in *listIdentities*) printf '[{{\"uuid\":\"{OWNER}\",\"fingerprint\":\"{new}\",\"safetyNumber\":\"12345 67890\"}}]\\n';; esac\nexit 0\n",
            log = node.dir().join("signal-cli.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    Config {
        mode: Mode::Dedicated,
        account: "+15550000".to_string(),
        own_uuid: Some("bridge".to_string()),
        owner: Some(Owner { aci: OWNER.to_string(), fingerprint: old.to_string() }),
        binding: None,
        port: 3100,
        node: "test-node".to_string(),
        signal_cli: cli,
        signal_cli_args: vec![],
        signal_cli_env: vec![],
        signal_cli_version: "0.14.9".to_string(),
        vision: false,
        instance: None,
        user: None,
        delivery: Delivery::Messages,
    }
    .save(&state)
    .unwrap();
    state
}

fn signal_cli_calls(node: &Node) -> Vec<String> {
    std::fs::read_to_string(node.dir().join("signal-cli.log")).unwrap_or_default().lines().map(str::to_string).collect()
}

#[test]
fn trust_owner_trusts_the_new_key_and_records_it_only_when_the_owner_says_the_numbers_match() {
    let node = Node::new("trust-owner");
    let state = bridge_state(&node, "fp-old", "fp-new");
    let state_arg = state.to_string_lossy().to_string();

    // "n", nothing typed: the key stays untrusted and the recorded fingerprint stays the old one.
    for typed in ["n\n", ""] {
        let (code, shown) = node.run_as(&["trust-owner", "--state", &state_arg], typed, true);
        assert_eq!(code, 1, "{typed:?}");
        assert!(shown.contains("12345 67890") && shown.contains("Not trusted"), "{shown}");
        assert!(signal_cli_calls(&node).iter().all(|call| !call.contains(" trust ")), "{:?}", signal_cli_calls(&node));
        assert_eq!(Config::load(&state).unwrap().owner.unwrap().fingerprint, "fp-old");
    }

    // "y": signal-cli is told to trust that safety number, and the new fingerprint is recorded.
    let (code, shown) = node.run_as(&["trust-owner", "--state", &state_arg], "y\n", true);
    assert_eq!(code, 0, "{shown}");
    assert!(signal_cli_calls(&node).iter().any(|call| call.ends_with(&format!("-a +15550000 trust {OWNER} -v 12345 67890"))), "{:?}", signal_cli_calls(&node));
    assert_eq!(Config::load(&state).unwrap().owner.unwrap(), Owner { aci: OWNER.to_string(), fingerprint: "fp-new".to_string() });

    // A key that has not changed: nothing to trust, nothing run.
    let before = signal_cli_calls(&node).len();
    let (code, shown) = node.run_as(&["trust-owner", "--state", &state_arg], "y\n", true);
    assert_eq!(code, 0);
    assert!(shown.contains("has not changed"), "{shown}");
    assert!(signal_cli_calls(&node)[before..].iter().all(|call| !call.contains(" trust ")));
}
