//! The program itself, with a home folder of its own and the real resolver.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use ragon_log::telemetry::otlp::encode_batch;
use ragon_log::telemetry::{Operation, Record, Severity};
use ragon_telemetry_export::export::now_ns;

const PROGRAM: &str = env!("CARGO_BIN_EXE_ragon-telemetry-export");
const ON: &str = "[features]\ntelemetry = true\ntelemetry_export = true\n";
/// Where the state of a home folder is, seen from there.
const STATE: &str = if cfg!(windows) { "." } else { ".local/state" };
const SOON: Duration = Duration::from_secs(20);

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Home {
        let home = Home(tempfile::tempdir().unwrap());
        home.config(ON);
        home.policy("ragon_airgapped = \"off\"\n");
        home
    }

    fn put(&self, at: &str, text: &str) {
        let path = self.0.path().join(at);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Whole or not at all, as Ragon writes it.
        std::fs::write(path.with_extension("new"), text).unwrap();
        std::fs::rename(path.with_extension("new"), path).unwrap();
    }

    fn config(&self, text: &str) {
        self.put(".ragon/config.toml", text);
    }

    fn policy(&self, text: &str) {
        self.put(".config/dreamference/config.toml", text);
    }

    /// What Admin leaves at every change of the air gap, also without this program beside it: the policy,
    /// and then the name of its file for the export (ragon-rs/web/src/admin/telemetry_export.rs).
    fn admin_sets(&self, level: &str) {
        self.policy(&format!("ragon_airgapped = \"{level}\"\n"));
        let policy = self.0.path().join(".config/dreamference/config.toml");
        self.names(policy.to_str().unwrap());
    }

    /// Writes the name of Admin's policy file.
    fn names(&self, policy: &str) {
        self.put(
            &format!("{STATE}/dreamference/logs/telemetry-export/admin-policy"),
            policy,
        );
    }

    /// The same state and feature configuration, but a service whose home folder is `other`: its own policy
    /// files are others than Admin's, and say nothing.
    fn from(&self, other: &Path, word: &str) -> Command {
        let mut command = self.command(word);
        command
            .env("HOME", other)
            .env("USERPROFILE", other)
            .env("XDG_STATE_HOME", self.0.path().join(".local/state"))
            .env("CODEX_HOME", self.0.path().join(".ragon"));
        command
    }

    fn command(&self, word: &str) -> Command {
        let mut command = Command::new(PROGRAM);
        command.arg(word).env_clear().current_dir(self.0.path());
        for name in ["HOME", "USERPROFILE", "LOCALAPPDATA"] {
            command.env(name, self.0.path());
        }
        for name in ["SystemRoot", "XDG_RUNTIME_DIR"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn enable(&self, collector: &str) -> Output {
        enabled(self.command("enable"), collector)
    }

    /// A `run` whose environment beats what the policy file says.
    fn overridden(&self) -> Command {
        let mut command = self.command("run");
        command.env("DREAMFERENCE_RAGON_AIRGAPPED", "off");
        command
    }

    /// Returns when `ended` waits for the next export's answer.
    fn is_asked(&self) {
        let end = Instant::now() + SOON;
        while find(self.0.path(), "air-gap-asked").is_none() {
            assert!(Instant::now() < end, "it never asked");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn settings(&self) -> Option<PathBuf> {
        find(self.0.path(), "settings.json")
    }

    /// Changes the stored settings as nobody but a test does.
    fn edit_settings(&self, change: impl Fn(String) -> String) {
        let file = self.settings().unwrap();
        std::fs::write(&file, change(std::fs::read_to_string(&file).unwrap())).unwrap();
    }

    fn status(&self) -> serde_json::Value {
        let out = self.command("status").output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn enabled(mut enable: Command, collector: &str) -> Output {
    let mut child = enable.spawn().unwrap();
    let text = serde_json::json!({
        "collector": collector, "token": "0123456789abcdef", "owner_confirmed": true,
    });
    let _ = child
        .stdin
        .take()
        .unwrap()
        .write_all(text.to_string().as_bytes());
    child.wait_with_output().unwrap()
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            find(&path, name)
        } else {
            path.ends_with(name).then_some(path)
        }
    })
}

struct Running {
    child: Child,
    said: Receiver<String>,
}

impl Running {
    fn of(command: &mut Command) -> Running {
        let mut child = command.spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (say, said) = channel();
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                let _ = say.send(line);
            }
        });
        Running { child, said }
    }

    fn says(&self) -> String {
        self.said.recv_timeout(SOON).unwrap()
    }

    fn leaves(&mut self) {
        let end = Instant::now() + SOON;
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "it still runs");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// No socket of any kind is open.
    #[cfg(target_os = "linux")]
    fn has_no_socket(&self) {
        for entry in std::fs::read_dir(format!("/proc/{}/fd", self.child.id())).unwrap() {
            let to = std::fs::read_link(entry.unwrap().path()).unwrap_or_default();
            assert!(!to.to_string_lossy().starts_with("socket:"), "{to:?}");
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn has_no_socket(&self) {}
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A record made now, as a line of the store.
fn event() -> String {
    let operation = Operation::registered("web", "web.turn").unwrap();
    let record = Record::event(operation, Severity::Info, now_ns());
    encode_batch(&[record.exportable(true)]).1.unwrap()
}

fn error(out: &Output) -> String {
    assert!(!out.status.success());
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

#[test]
fn enable_writes_private_settings_and_disable_leaves_nothing() {
    let home = Home::new();
    let out = home.enable("https://192.0.2.7:4318");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"192.0.2.7:4318\n");
    let status = home.status();
    assert_eq!(status["allowed"], true);
    assert_eq!(status["collector"], "192.0.2.7:4318");
    assert!(!status.to_string().contains("0123456789abcdef"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.settings().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(home.command("disable").output().unwrap().status.success());
    assert_eq!(home.settings(), None);
    assert_eq!(home.status()["why_not"], "no collector is set");
}

#[test]
fn enable_is_refused_on_air_gap_an_unreadable_policy_and_a_switch_that_is_off() {
    let home = Home::new();
    let url = "https://192.0.2.7:4318";
    for (policy, why) in [
        ("ragon_airgapped = \"on\"\n", "air-gapped"),
        ("ragon_airgapped = \"of\"\n", "air-gap"),
        ("ragon_airgapped = \n", "air-gap"),
    ] {
        home.policy(policy);
        let said = error(&home.enable(url));
        assert!(said.contains(why), "{policy:?}: {said}");
    }
    home.policy("ragon_airgapped = \"off\"\n");
    for config in [
        "",
        "[features]\ntelemetry = true\n",
        "[features]\ntelemetry_export = true\n",
    ] {
        home.config(config);
        let said = error(&home.enable(url));
        assert!(said.contains("is off"), "{config:?}: {said}");
    }
    home.config(ON);
    assert!(error(&home.enable("http://192.168.1.9:4318")).contains("unencrypted"));
    assert_eq!(home.settings(), None);
}

/// #1899: the saved air gap is on, and the environment of `enable` says off. A name that the resolver does not
/// know shows whether it was asked.
#[test]
fn enable_looks_nothing_up_while_the_saved_air_gap_is_on() {
    let home = Home::new();
    let overridden = || {
        let mut enable = home.command("enable");
        enable.env("DREAMFERENCE_RAGON_AIRGAPPED", "off");
        error(&enabled(enable, "https://collector.invalid"))
    };
    home.policy("ragon_airgapped = \"on\"\n");
    let said = overridden();
    assert!(
        said.starts_with("the air gap is on in the configuration"),
        "{said}"
    );
    assert_eq!(home.settings(), None);
    home.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(overridden(), "the collector's name has no address");
}

/// With no `config.toml` the switches are what ragon_log::telemetry makes of an empty one (tracker
/// #2527), not an answer of the exporter's own.
#[test]
fn with_no_config_the_switches_are_the_shared_readers_default() {
    let home = Home::new();
    std::fs::remove_file(home.0.path().join(".ragon/config.toml")).unwrap();
    assert_eq!(home.status()["why_not"], "[features] telemetry is off");
}

#[test]
fn with_the_switch_off_run_leaves_at_once() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.config("[features]\ntelemetry = true\n");
    let out = home.command("run").stdin(Stdio::null()).output().unwrap();
    assert_eq!(error(&out), "[features] telemetry_export is off");
    assert!(out.stdout.is_empty());
}

#[test]
fn air_gap_on_ends_the_run_and_the_next_one_waits_without_a_socket() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    let mut run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "ready");
    run.has_no_socket();
    let from = Instant::now();
    home.policy("ragon_airgapped = \"on\"\n");
    assert_eq!(run.says(), "ended: the machine is air-gapped");
    run.leaves();
    assert!(
        from.elapsed() < Duration::from_secs(3),
        "{:?}",
        from.elapsed()
    );

    let mut run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "held: the machine is air-gapped");
    run.has_no_socket();
    assert_eq!(
        home.status()["last"]["state"],
        "held: the machine is air-gapped"
    );
    home.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(run.says(), "ready");
    // The writer goes away, and the exporter with it.
    drop(run.child.stdin.take());
    run.leaves();
}

/// What the air gap waits for before it says that it is on.
#[test]
fn ended_returns_only_when_no_export_runs_and_the_next_one_reads_the_air_gap_as_on() {
    let home = Home::new();
    let ended = || home.command("ended").output().unwrap();
    assert!(ended().status.success(), "there never was an export");
    assert!(home.enable("https://192.0.2.7").status.success());

    let mut run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "ready");
    assert_eq!(home.status()["running"], true);
    assert_eq!(error(&ended()), "the export has not ended");
    // The refusal ends that export too, however it reads the policy.
    assert_eq!(
        run.says(),
        "ended: the air gap is not confirmed: the export has not ended"
    );
    run.leaves();
    assert_eq!(home.status()["running"], false);
    home.policy("ragon_airgapped = \"on\"\n");
    // The export has ended, but nobody has said how the next one reads the policy.
    assert_eq!(
        error(&ended()),
        "no telemetry export has answered that it reads the air gap as on"
    );
    let held = Running::of(&mut home.command("run"));
    assert_eq!(held.says(), "held: the machine is air-gapped");
    assert!(ended().status.success());
    drop(held);
    // With the switch off there is no next export.
    home.config("[features]\ntelemetry = true\n");
    assert!(ended().status.success());
    // Each question needs an answer of its own.
    home.config(ON);
    assert!(!ended().status.success());
}

/// Ruling 2 of #185: the next export inherits a value of the environment that beats the file. "It
/// ended" is not enough then: the air gap is confirmed by the next export's own reading.
#[test]
fn the_air_gap_is_not_confirmed_while_the_next_export_reads_it_as_off() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    let overridden = || {
        let mut command = home.command("run");
        command.env("DREAMFERENCE_RAGON_AIRGAPPED", "off");
        Running::of(&mut command)
    };
    let mut run = overridden();
    assert_eq!(run.says(), "ready");
    home.policy("ragon_airgapped = \"on\"\n");
    // The file ends it also where the environment says off.
    let said = run.says();
    assert!(
        said.starts_with("ended: the air gap is on in the configuration"),
        "{said}"
    );
    run.leaves();
    let ended = home.command("ended").spawn().unwrap();
    let _next = overridden();
    let said = error(&ended.wait_with_output().unwrap());
    assert!(said.contains("DREAMFERENCE_RAGON_AIRGAPPED"), "{said}");
}

/// #1562: the refusal outlives the export that caused it. Without the note, a status read while no
/// export runs says "on", and the ordinary restart sends again.
#[test]
fn an_air_gap_that_was_not_confirmed_holds_every_export_until_one_reads_it_as_on() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    let overridden = || {
        let mut command = home.command("run");
        command.env("DREAMFERENCE_RAGON_AIRGAPPED", "off");
        Running::of(&mut command)
    };
    let not_confirmed = |status: serde_json::Value| {
        assert_eq!(status["running"], false, "{status}");
        let why = status["not_confirmed"].as_str().unwrap_or_default();
        assert!(
            why.starts_with("an environment value keeps the export on"),
            "{status}"
        );
    };
    home.policy("ragon_airgapped = \"on\"\n");
    let ended = home.command("ended").spawn().unwrap();
    // An export that begins before the question is held by the policy file, and says that first.
    home.is_asked();
    let mut next = overridden();
    assert!(error(&ended.wait_with_output().unwrap()).contains("DREAMFERENCE_RAGON_AIRGAPPED"));
    assert!(
        next.says()
            .starts_with("held: the air gap is not confirmed")
    );
    drop(next.child.stdin.take());
    next.leaves();

    // The lock is free, and nobody has set anything again.
    not_confirmed(home.status());
    let restarted = overridden();
    assert!(
        restarted
            .says()
            .starts_with("held: the air gap is not confirmed")
    );
    not_confirmed(home.status());
    drop(restarted);

    // An export that reads the air gap as on does not lift it by itself, only by its answer.
    let next = Running::of(&mut home.command("run"));
    assert_eq!(next.says(), "held: the machine is air-gapped");
    not_confirmed(home.status());
    assert!(home.command("ended").output().unwrap().status.success());
    assert_eq!(home.status()["not_confirmed"], serde_json::Value::Null);
}

/// The other way out of it: the admin sets the air gap off again.
#[test]
fn an_air_gap_set_off_again_lets_the_export_go_on() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.policy("ragon_airgapped = \"on\"\n");
    assert!(
        !home.command("ended").output().unwrap().status.success(),
        "nobody answered"
    );
    // With the switch off there is no next export that could answer, and so nothing is confirmed.
    home.config("[features]\ntelemetry = true\n");
    assert!(!home.command("ended").output().unwrap().status.success());
    home.config(ON);
    home.policy("ragon_airgapped = \"off\"\n");
    let run = Running::of(&mut home.command("run"));
    assert!(run.says().starts_with("held: the air gap is not confirmed"));
    assert!(home.command("lifted").output().unwrap().status.success());
    assert_eq!(run.says(), "ready");
    assert_eq!(home.status()["not_confirmed"], serde_json::Value::Null);
}

/// #1692: with a switch off there is no next export to ask, and the air gap is confirmed without an
/// answer. The first export after it is switched on again owes that answer before it may connect.
/// No record is given to it: the collector's address is not of this machine.
#[test]
fn an_air_gap_confirmed_with_a_switch_off_still_needs_the_next_exports_answer() {
    for off in [
        "[features]\ntelemetry = true\n",
        "[features]\ntelemetry_export = true\n",
        "[features\n",
    ] {
        let home = Home::new();
        assert!(home.enable("https://192.0.2.7").status.success());
        home.config(off);
        home.policy("ragon_airgapped = \"on\"\n");
        assert!(home.command("ended").output().unwrap().status.success());
        // Nobody can send, so there is nothing to warn of yet.
        assert_eq!(home.status()["not_confirmed"], serde_json::Value::Null);
        home.config(ON);
        // The second one is the ordinary restart.
        for _ in 0..2 {
            let run = Running::of(&mut home.overridden());
            let said = run.says();
            assert!(
                said.starts_with("held: the air gap is not confirmed: an environment value"),
                "{off:?}: {said}"
            );
            run.has_no_socket();
            let status = home.status();
            assert_eq!(status["running"], false, "{status}");
            let why = status["not_confirmed"].as_str().unwrap_or_default();
            assert!(why.contains("DREAMFERENCE_RAGON_AIRGAPPED"), "{status}");
        }
        // As Admin does it: first the policy, then the word to this program.
        home.policy("ragon_airgapped = \"off\"\n");
        assert!(home.command("lifted").output().unwrap().status.success());
        let run = Running::of(&mut home.overridden());
        assert_eq!(run.says(), "ready");
    }
}

/// The same without a collector at that time: a process with the override cannot set one either (#1899), until
/// the policy file says off.
#[test]
fn an_air_gap_confirmed_without_a_collector_lets_no_override_set_one() {
    let home = Home::new();
    home.policy("ragon_airgapped = \"on\"\n");
    assert!(home.command("ended").output().unwrap().status.success());
    let overridden = || {
        let mut enable = home.command("enable");
        enable.env("DREAMFERENCE_RAGON_AIRGAPPED", "off");
        enabled(enable, "https://192.0.2.7")
    };
    let said = error(&overridden());
    assert!(said.starts_with("the air gap is not confirmed"), "{said}");
    assert_eq!(home.settings(), None);
    home.policy("ragon_airgapped = \"off\"\n");
    assert!(overridden().status.success());
}

/// The ordinary machine, without an override: the next export's own reading is the answer.
#[test]
fn an_air_gap_confirmed_with_the_switch_off_is_settled_by_an_export_that_reads_it_as_on() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.config("[features]\ntelemetry = true\n");
    home.policy("ragon_airgapped = \"on\"\n");
    assert!(home.command("ended").output().unwrap().status.success());
    home.config(ON);
    let run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "held: the machine is air-gapped");
    assert_eq!(home.status()["not_confirmed"], serde_json::Value::Null);
    home.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(run.says(), "ready");
}

/// A request that is ended while it waits, as when the web service restarts, leaves the question behind.
#[test]
fn an_air_gap_whose_request_was_ended_holds_the_export_too() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.policy("ragon_airgapped = \"on\"\n");
    let mut ended = home.command("ended").spawn().unwrap();
    home.is_asked();
    ended.kill().unwrap();
    ended.wait().unwrap();
    assert_eq!(
        home.status()["not_confirmed"],
        "no telemetry export has answered yet"
    );
    let run = Running::of(&mut home.overridden());
    let said = run.says();
    assert!(
        said.starts_with("held: the air gap is not confirmed: an environment value"),
        "{said}"
    );
}

/// #1784: an export confirmed the air gap, and then the supervisor is started again with a value of the
/// environment that says off. That value does not lift what the policy file says; a changed file does.
/// No record is given to any of these exporters: the collector's address is not of this machine.
#[test]
fn an_air_gap_that_an_export_confirmed_holds_the_ones_started_under_an_override() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.policy("ragon_airgapped = \"on\"\n");
    let next = Running::of(&mut home.command("run"));
    assert_eq!(next.says(), "held: the machine is air-gapped");
    assert!(home.command("ended").output().unwrap().status.success());
    drop(next);
    // The second one is the ordinary restart.
    for _ in 0..2 {
        is_held_by_the_policy_file(&home);
    }
    // Set off by whatever wrote the file, without Admin.
    let run = Running::of(&mut home.overridden());
    assert!(run.says().starts_with("held: "));
    home.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(run.says(), "ready");
    assert_eq!(find(home.0.path(), "air-gap-not-confirmed"), None);
}

/// #1692: Admin did not find this program when it set the air gap on, so nobody was asked and nothing
/// but the policy was written. The program is back when the export is switched on.
#[test]
fn an_air_gap_set_on_while_the_program_was_missing_holds_the_first_export_under_an_override() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.config("[features]\ntelemetry = true\n");
    home.policy("ragon_airgapped = \"on\"\n");
    assert_eq!(find(home.0.path(), "air-gap-unanswered"), None);
    home.config(ON);
    is_held_by_the_policy_file(&home);
}

/// #1784: an export confirmed the air gap, and then the service is started again with another home folder and
/// the same state. Admin's file still says on, whatever the files of the new home say. No record is given to
/// any exporter of these tests: the collector's address is not of this machine.
#[test]
fn a_confirmed_air_gap_holds_a_service_with_another_home() {
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.admin_sets("on");
    let next = Running::of(&mut home.command("run"));
    assert_eq!(next.says(), "held: the machine is air-gapped");
    assert!(home.command("ended").output().unwrap().status.success());
    assert_eq!(find(home.0.path(), "air-gap-unanswered"), None);
    drop(next);
    is_held_until_admins_file_says_off(&home, other.path());
}

/// #1692: Admin did not find this program when it set the air gap on. It is back when the export is switched
/// on, in a service with another home folder.
#[test]
fn an_air_gap_set_on_while_the_program_was_missing_holds_a_service_with_another_home() {
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.config("[features]\ntelemetry = true\n");
    home.admin_sets("on");
    assert_eq!(find(home.0.path(), "air-gap-unanswered"), None);
    home.config(ON);
    is_held_until_admins_file_says_off(&home, other.path());
}

/// Held with and without an override, also after a restart, and open again by the file alone.
fn is_held_until_admins_file_says_off(home: &Home, other: &Path) {
    for level in [None, None, Some("off")] {
        let mut run = home.from(other, "run");
        run.envs(level.map(|level| ("DREAMFERENCE_RAGON_AIRGAPPED", level)));
        let run = Running::of(&mut run);
        let said = run.says();
        assert!(said.starts_with("held: "), "{level:?}: {said}");
        run.has_no_socket();
        let status = home.from(other, "status").output().unwrap();
        let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(status["running"], false, "{status}");
        assert_eq!(status["allowed"], false, "{status}");
    }
    let run = Running::of(&mut home.from(other, "run"));
    assert_eq!(run.says(), "held: the machine is air-gapped");
    home.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(run.says(), "ready");
    // And on again, for the export that runs now.
    home.policy("ragon_airgapped = \"on\"\n");
    assert_eq!(run.says(), "ended: the machine is air-gapped");
}

/// The question of an air gap that nobody could answer is answered by a service with another home: it reads
/// Admin's file too. What that file says next counts without a word to this program.
#[test]
fn a_service_with_another_home_answers_as_admins_file_says() {
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.config("[features]\ntelemetry = true\n");
    home.admin_sets("on");
    assert!(home.command("ended").output().unwrap().status.success());
    home.config(ON);
    is_held_until_admins_file_says_off(&home, other.path());
    assert_eq!(find(home.0.path(), "air-gap-not-confirmed"), None);
}

/// The air gap was on before Admin wrote such a name, or is set on in the terminal of Admin's home: the
/// collector's own second step has named the file. Another home cannot set a collector past it.
#[test]
fn setting_the_collector_names_the_policy_file_too() {
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.policy("ragon_airgapped = \"on\"\n");
    let run = Running::of(&mut home.from(other.path(), "run"));
    assert_eq!(run.says(), "held: the machine is air-gapped");
    let refused = enabled(home.from(other.path(), "enable"), "https://192.0.2.8");
    assert_eq!(error(&refused), "the machine is air-gapped");
    // Removing the collector does not remove the name: the next one is under the same policy.
    assert!(home.command("disable").output().unwrap().status.success());
    let refused = enabled(home.from(other.path(), "enable"), "https://192.0.2.8");
    assert_eq!(error(&refused), "the machine is air-gapped");
}

/// A machine on which nobody ever set the air gap has no policy file: there is nothing to name, and nothing
/// holds the export until Admin does set it.
#[test]
fn a_machine_without_a_policy_file_exports_until_admin_sets_the_air_gap() {
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    std::fs::remove_file(home.0.path().join(".config/dreamference/config.toml")).unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    assert_eq!(find(home.0.path(), "admin-policy"), None);
    let run = Running::of(&mut home.from(other.path(), "run"));
    assert_eq!(run.says(), "ready");
    home.admin_sets("on");
    assert_eq!(run.says(), "ended: the machine is air-gapped");
}

/// A name that leads to nothing readable counts as on.
#[test]
fn a_policy_file_of_admin_that_cannot_be_read_counts_as_on() {
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    let held = |what: &str| {
        let run = Running::of(&mut home.from(other.path(), "run"));
        let said = run.says();
        assert!(said.starts_with("held: "), "{what}: {said}");
        run.has_no_socket();
    };
    let gone = other.path().join("gone.toml");
    home.names(gone.to_str().unwrap());
    held("a file that is gone");
    home.names(other.path().to_str().unwrap());
    held("a folder");
    home.names("");
    held("an empty name");
    home.names("config.toml");
    held("a name without its folder");
    home.admin_sets("off");
    home.policy("ragon_airgapped = \n");
    held("a file that is not TOML");
    home.policy("ragon_airgapped = \"off\"\n");
    let run = Running::of(&mut home.from(other.path(), "run"));
    assert_eq!(run.says(), "ready");
}

/// A link to nothing in place of the name of Admin's file, of a policy file or of the configuration is
/// not the same as none.
#[cfg(unix)]
#[test]
fn a_link_to_nothing_on_a_policy_path_holds_the_export() {
    use std::os::unix::fs::symlink;
    let home = Home::new();
    let other = tempfile::tempdir().unwrap();
    assert!(home.enable("https://192.0.2.7").status.success());
    let held = |what: &str| {
        let run = Running::of(&mut home.from(other.path(), "run"));
        let said = run.says();
        assert!(said.starts_with("held: "), "{what}: {said}");
        run.has_no_socket();
    };
    let at = |path: &str| home.0.path().join(path);
    let gone = at("gone");
    home.admin_sets("off");
    let run = Running::of(&mut home.from(other.path(), "run"));
    assert_eq!(run.says(), "ready");
    drop(run);

    let policy = at(".config/dreamference/config.toml");
    std::fs::remove_file(&policy).unwrap();
    symlink(&gone, &policy).unwrap();
    held("the policy file");
    home.policy("ragon_airgapped = \"off\"\n");

    let name = at(&format!(
        "{STATE}/dreamference/logs/telemetry-export/admin-policy"
    ));
    std::fs::remove_file(&name).unwrap();
    symlink(&gone, &name).unwrap();
    held("the name of Admin's file");
    home.admin_sets("off");

    let config = at(".ragon/config.toml");
    std::fs::remove_file(&config).unwrap();
    symlink(&gone, &config).unwrap();
    let mut run = home.from(other.path(), "run");
    let out = run.stdin(Stdio::null()).output().unwrap();
    assert_eq!(error(&out), "the configuration cannot be read");
}

/// The same for the notes in which Admin and the export say that an air gap is not settled.
#[cfg(unix)]
#[test]
fn a_note_that_links_to_nothing_holds_the_export() {
    let said = ["air-gap-not-confirmed", "air-gap-unanswered", "moved"].map(|note| {
        let home = Home::new();
        assert!(home.enable("https://192.0.2.7").status.success());
        let state = format!("{STATE}/dreamference/logs/telemetry-export");
        let note = home.0.path().join(state).join(note);
        std::os::unix::fs::symlink(home.0.path().join("gone"), note).unwrap();
        Running::of(&mut home.command("run")).says()
    });
    assert!(
        said.iter().all(|said| said.starts_with("held: ")),
        "{said:?}"
    );
}

/// Admin's own home folder moved: the last change of the air gap names the file that counts, and the old
/// one, which is gone, holds nothing any more.
#[test]
fn the_file_that_admin_wrote_last_counts() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.admin_sets("off");
    let moved = Home::new();
    let policy = moved.0.path().join(".config/dreamference/config.toml");
    moved.policy("ragon_airgapped = \"on\"\n");
    home.names(policy.to_str().unwrap());
    let run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "held: the machine is air-gapped");
    std::fs::remove_file(home.0.path().join(".config/dreamference/config.toml")).unwrap();
    moved.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(run.says(), "ready");
}

/// The next export, started with an "off" that only its environment says, may not connect.
fn is_held_by_the_policy_file(home: &Home) {
    let run = Running::of(&mut home.overridden());
    let said = run.says();
    assert!(
        said.starts_with("held: ") && said.contains("DREAMFERENCE_RAGON_AIRGAPPED"),
        "{said}"
    );
    run.has_no_socket();
    let status = home.status();
    assert_eq!(status["running"], false, "{status}");
    assert_eq!(status["allowed"], false, "{status}");
}

/// #1701: the air gap was confirmed with the export switched off, and then set off in the terminal,
/// which writes the policy file and tells nobody. That is no refusal.
#[test]
fn an_air_gap_set_off_in_the_policy_file_before_any_export_answered_holds_nothing() {
    let home = confirmed_with_the_switch_off_and_then_off_in_the_file();
    let run = Running::of(&mut home.command("run"));
    is_not_refused(&home, &run);
}

/// The same where the environment says off as well: it agrees with the file.
#[test]
fn an_air_gap_set_off_in_the_policy_file_holds_nothing_under_an_override_either() {
    let home = confirmed_with_the_switch_off_and_then_off_in_the_file();
    let run = Running::of(&mut home.overridden());
    is_not_refused(&home, &run);
}

fn confirmed_with_the_switch_off_and_then_off_in_the_file() -> Home {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.config("[features]\ntelemetry = true\n");
    home.policy("ragon_airgapped = \"on\"\n");
    assert!(home.command("ended").output().unwrap().status.success());
    home.policy("ragon_airgapped = \"off\"\n");
    home.config(ON);
    home
}

fn is_not_refused(home: &Home, run: &Running) {
    assert_eq!(run.says(), "ready");
    // The supervisor starts no exporter while the first of them is there.
    for name in ["air-gap-not-confirmed", "air-gap-unanswered"] {
        assert_eq!(find(home.0.path(), name), None);
    }
    assert_eq!(home.status()["not_confirmed"], serde_json::Value::Null);
}

/// The export reads another policy file than the one Admin wrote, because its home folder is another
/// one: its "off" is not the admin's. Where the name of Admin's file is lost, so that nobody can read that one
/// instead, it stays a refusal.
#[cfg(unix)]
#[test]
fn an_off_from_another_policy_file_than_the_admins_is_still_a_refusal() {
    let home = Home::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let state = home.0.path().join("state");
    let word = |word: &str| {
        let mut command = home.command(word);
        command.env("XDG_STATE_HOME", &state);
        command
    };
    assert!(
        enabled(word("enable"), "https://192.0.2.7")
            .status
            .success()
    );
    home.config("[features]\ntelemetry = true\n");
    home.policy("ragon_airgapped = \"on\"\n");
    assert!(word("ended").output().unwrap().status.success());
    home.config(ON);
    std::fs::remove_file(find(home.0.path(), "admin-policy").unwrap()).unwrap();
    let mut run = word("run");
    run.env("HOME", elsewhere.path())
        .env("CODEX_HOME", home.0.path().join(".ragon"));
    let run = Running::of(&mut run);
    assert_eq!(
        run.says(),
        "held: the air gap is not confirmed: the telemetry export still reads the air gap as off"
    );
}

/// Ruling 3 of #185: "off" is said after the export that ran has let go.
#[test]
fn disable_returns_only_when_no_export_runs() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    let dir = home.settings().unwrap().parent().unwrap().to_path_buf();
    let running = ragon_telemetry_export::settings::running(&dir).unwrap();
    running.try_lock().unwrap();
    let mut disable = home.command("disable").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        disable.try_wait().unwrap().is_none(),
        "it said that sending has stopped while an export still held its lock"
    );
    assert_eq!(home.settings(), None);
    running.unlock().unwrap();
    assert!(disable.wait().unwrap().success());
}

/// O7: a name that leads elsewhere than its owner approved holds the export, also the next one, until
/// the collector is set again.
#[test]
fn a_changed_address_holds_the_export_until_the_collector_is_set_again() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    assert_eq!(home.status()["approved"], serde_json::json!(["192.0.2.7"]));
    home.edit_settings(|text| text.replace("[\"192.0.2.7\"]", "[\"192.0.2.8\"]"));
    let changed = "the collector's name leads to another address than the approved one; \
        set the collector again to approve it";
    let mut run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "ready");
    writeln!(run.child.stdin.as_mut().unwrap(), "{}", event()).unwrap();
    assert_eq!(run.says(), format!("ended: {changed}"));
    run.leaves();

    let run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), format!("held: {changed}"));
    assert_eq!(home.status()["why_not"], changed);
    assert!(home.enable("https://192.0.2.7").status.success());
    assert_eq!(run.says(), "ready");
}

/// Ruling 5 of #185: the reader waits for a line before the generation is there, and that line may
/// be the only one for hours.
#[test]
fn the_first_record_after_a_lifted_air_gap_is_taken() {
    let home = Home::new();
    assert!(home.enable("https://192.0.2.7").status.success());
    home.policy("ragon_airgapped = \"on\"\n");
    let mut run = Running::of(&mut home.command("run"));
    assert_eq!(run.says(), "held: the machine is air-gapped");
    home.policy("ragon_airgapped = \"off\"\n");
    assert_eq!(run.says(), "ready");
    let line = event();
    writeln!(run.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    // The writer goes away; the last word counts what was taken and not sent any more.
    drop(run.child.stdin.take());
    assert_eq!(run.says(), "ended: the telemetry writer ended");
    assert_eq!(home.status()["last"]["dropped"], 1);
}

/// The supervisor starts it once there are settings; whoever starts it earlier is told why it leaves.
#[test]
fn a_run_without_a_collector_leaves_and_makes_nothing() {
    let home = Home::new();
    let out = home.command("run").stdin(Stdio::null()).output().unwrap();
    assert_eq!(error(&out), "no collector is set");
    assert_eq!(find(home.0.path(), "running.lock"), None);
}

#[test]
fn proxies_and_sdk_variables_change_nothing() {
    let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", elsewhere.local_addr().unwrap());
    elsewhere.set_nonblocking(true).unwrap();
    let home = Home::new();
    // The real resolver answers this name with a loopback address, so nothing is connected to.
    // `enable` would refuse it for the same reason.
    assert!(error(&home.enable("https://localhost:9")).contains("a loopback address"));
    assert!(home.enable("https://192.0.2.7:9").status.success());
    home.edit_settings(|text| text.replace("https://192.0.2.7:9", "https://localhost:9"));
    let mut command = home.command("run");
    for name in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "ALL_PROXY",
        "all_proxy",
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
        "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    ] {
        command.env(name, &url);
    }
    command.env("OTEL_EXPORTER_OTLP_INSECURE", "true");
    let mut run = Running::of(&mut command);
    assert_eq!(run.says(), "ready");
    let line = event();
    writeln!(run.child.stdin.as_mut().unwrap(), "{line}").unwrap();
    assert_eq!(
        run.says(),
        "refused: the collector's name leads to a loopback address"
    );
    assert!(
        elsewhere.accept().is_err(),
        "somebody connected to the proxy"
    );
    drop(run.child.stdin.take());
    run.leaves();
    let mut left = String::new();
    let _ = run.child.stderr.take().unwrap().read_to_string(&mut left);
    assert_eq!(left, "");
}
