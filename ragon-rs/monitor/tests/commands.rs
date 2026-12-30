//! `ragon monitor <command>` run as a user runs it: the built binary over a temporary home, with a
//! stand-in `systemctl` on the PATH that records what it was asked.

#![cfg(unix)]

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;

/// Writes a script through a shell. Had this process the file open for writing, so might a child that a test
/// beside this one starts at that moment, and the kernel would refuse to run the script ("Text file busy").
fn write_script(path: &Path, text: &str) {
    let wrote = Command::new("/bin/sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .arg(text)
        .status()
        .unwrap();
    assert!(wrote.success(), "{wrote}");
}

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir =
            std::env::temp_dir().join(format!("ragon-monitor-cmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let home = Home(dir);
        home.script("bin/systemctl", "echo \"$*\" >> \"$HOME/systemctl.log\"");
        home
    }

    fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn script(&self, relative: &str, body: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_script(&path, &format!("#!/bin/sh\n{body}\n"));
        path
    }

    fn config(&self, monitor: &str) {
        self.write(
            ".config/dreamference/config.toml",
            &format!("[monitor]\n{monitor}\n"),
        );
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with_path(
            args,
            format!("{}:/usr/bin:/bin", self.0.join("bin").display()),
        )
    }

    fn run_with_path(&self, args: &[&str], path: impl AsRef<std::ffi::OsStr>) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ragon-monitor"))
            .args(args)
            .env("HOME", &self.0)
            .env("TZ", "Europe/Lisbon")
            .env("PATH", path)
            .output()
            .unwrap()
    }

    fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.0.join(relative)).unwrap_or_default()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn out(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn err(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A transcript line of a session stopped by the usage limit.
fn limit_line(at: &str) -> String {
    format!(
        r#"{{"type":"assistant","timestamp":"{at}","version":"9.8.7","cwd":"/home/u","error":"rate_limit","isApiErrorMessage":true,"message":{{"id":"e-{at}","model":"<synthetic>","content":[{{"type":"text","text":"You've hit your session limit · resets 3pm (Europe/Lisbon)"}}]}}}}"#
    )
}

const STATE: &str = ".local/share/dreamference/monitor";

#[test]
fn status_prints_the_stored_summary_plain_and_as_json() {
    let home = Home::new("status");
    let none = home.run(&["status"]);
    assert_eq!(none.status.code(), Some(1), "{}", out(&none));
    assert!(err(&none).contains("No summary yet"), "{}", err(&none));

    let checked = home.run(&["check"]);
    assert!(checked.status.success(), "{}", err(&checked));
    let (md, json) = (
        home.read(&format!("{STATE}/summary.md")),
        home.read(&format!("{STATE}/summary.json")),
    );
    assert!(
        !md.is_empty() && json.starts_with('{'),
        "check wrote no summary: {md:?} {json:?}"
    );

    let plain = home.run(&["status"]);
    assert_eq!((plain.status.code(), out(&plain)), (Some(0), md));
    let as_json = home.run(&["status", "--json"]);
    assert_eq!((as_json.status.code(), out(&as_json)), (Some(0), json));
}

#[test]
fn notify_test_runs_the_configured_command_and_reports_its_failure() {
    let home = Home::new("notify");
    let unset = home.run(&["notify-test"]);
    assert_eq!(unset.status.code(), Some(1));
    assert!(err(&unset).contains("No notify command"), "{}", err(&unset));

    home.script("notify.sh", "printf '%s\\n' \"$1\" >> \"$HOME/sent.log\"");
    home.config("notify_command = \"~/notify.sh\"");
    let sent = home.run(&["notify-test"]);
    assert_eq!(sent.status.code(), Some(0), "{}", err(&sent));
    assert!(out(&sent).contains("sent"), "{}", out(&sent));
    assert_eq!(
        home.read("sent.log"),
        "monitor: test alert; checks run every 5 min\n"
    );

    home.script("notify.sh", "exit 3");
    let failed = home.run(&["notify-test"]);
    assert_eq!(failed.status.code(), Some(1), "{}", out(&failed));
    assert!(
        err(&failed).contains("the notify command failed"),
        "{}",
        err(&failed)
    );
}

#[test]
fn notify_continues_after_an_unavailable_interpreter() {
    let home = Home::new("notify-interpreter");
    let missing = home.0.join("missing-interpreter");
    write_script(&home.0.join("bin/notify"), &format!("#!{}\n", missing.display()));
    home.script("later/notify", "printf '%s\\n' \"$1\" > \"$HOME/sent.log\"");
    home.config("notify_command = \"notify\"");

    let path = std::env::join_paths([home.0.join("bin"), home.0.join("later")]).unwrap();
    let sent = home.run_with_path(&["notify-test"], path);
    assert_eq!(
        sent.status.code(),
        Some(0),
        "notifier exited after the unavailable interpreter: {}",
        err(&sent)
    );
    assert_eq!(
        home.read("sent.log"),
        "monitor: test alert; checks run every 5 min\n"
    );
}

#[test]
fn enable_installs_and_starts_the_timer_and_disable_removes_it() {
    let home = Home::new("enable");
    let units = [
        "ragon-monitor.service",
        "ragon-monitor.timer",
        "ragon-monitor-digest.service",
        "ragon-monitor-digest.timer",
    ];
    let unit = |name: &str| Path::new(".config/systemd/user").join(name);

    let enabled = home.run(&["enable"]);
    assert_eq!(enabled.status.code(), Some(0), "{}", err(&enabled));
    for name in units {
        assert!(home.0.join(unit(name)).is_file(), "{name} was not written");
    }
    let service = home.read(".config/systemd/user/ragon-monitor.service");
    // The program may name itself by the resolved path or by the one it was started with, so
    // both sides are resolved: the build folder can be a symlink.
    let resolved = |path: &str| std::fs::canonicalize(path).unwrap();
    let (program, argument) = service
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart=")?.rsplit_once(' '))
        .unwrap_or_else(|| panic!("no ExecStart with an argument: {service}"));
    assert_eq!(argument, "check", "{service}");
    assert_eq!(
        resolved(program),
        resolved(env!("CARGO_BIN_EXE_ragon-monitor"))
    );
    assert_eq!(
        home.read("systemctl.log"),
        "--user daemon-reload\n--user enable --now ragon-monitor.timer\n"
    );

    assert!(home.run(&["check"]).status.success());
    home.write("systemctl.log", "");
    let disabled = home.run(&["disable"]);
    assert_eq!(disabled.status.code(), Some(0), "{}", err(&disabled));
    for name in units {
        assert!(!home.0.join(unit(name)).exists(), "{name} is still there");
    }
    assert_eq!(
        home.read("systemctl.log"),
        "--user disable --now ragon-monitor.timer\n--user disable --now ragon-monitor-digest.timer\n--user daemon-reload\n"
    );
    assert!(
        home.0.join(STATE).join("state.json").is_file(),
        "disable removed the state"
    );

    home.script("bin/systemctl", "exit 1");
    let refused = home.run(&["enable"]);
    assert_eq!(refused.status.code(), Some(1), "{}", out(&refused));
    assert!(
        err(&refused).contains("could not start"),
        "{}",
        err(&refused)
    );
}

#[test]
#[ignore = "bug #6012: disable reports success when systemctl fails"]
fn disable_reports_a_timer_that_could_not_be_stopped() {
    let home = Home::new("disable-failed");
    let timer = home.write(".config/systemd/user/ragon-monitor.timer", "");
    home.script("bin/systemctl", "exit 1");

    let disabled = home.run(&["disable"]);

    assert_eq!(disabled.status.code(), Some(1), "{}", out(&disabled));
    assert!(err(&disabled).contains("ragon-monitor.timer"), "{}", err(&disabled));
    assert!(timer.is_file(), "the running timer lost its unit");

    std::fs::remove_file(&timer).unwrap();
    let disabled = home.run(&["disable"]);
    assert_eq!(disabled.status.code(), Some(0), "{}", err(&disabled));

    let service = home.0.join(".config/systemd/user/ragon-monitor.service");
    std::fs::create_dir(&service).unwrap();
    let disabled = home.run(&["disable"]);
    assert_eq!(disabled.status.code(), Some(1), "{}", out(&disabled));
    assert!(err(&disabled).contains("could not remove ragon-monitor.service"), "{}", err(&disabled));

    std::fs::remove_dir(&service).unwrap();
    home.write(".config/systemd/user/ragon-monitor.service", "");
    let disabled = home.run(&["disable"]);
    assert_eq!(disabled.status.code(), Some(1), "{}", out(&disabled));
    assert!(err(&disabled).contains("daemon-reload failed"), "{}", err(&disabled));
}

#[test]
fn doctor_names_the_paths_the_versions_and_the_lines_it_could_not_read() {
    let home = Home::new("doctor");
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    home.write(
        ".claude/projects/p/sess.jsonl",
        &format!(
            "{}\n{{\"type\":\"zz-new-type\",\"timestamp\":\"{now}\"}}\nnot json\n",
            limit_line(&now)
        ),
    );
    let notify = home.script("notify.sh", "exit 0");
    home.config(&format!("notify_command = \"{}\"", notify.display()));
    let doctor = home.run(&["doctor"]);
    assert_eq!(doctor.status.code(), Some(0), "{}", err(&doctor));
    let text = out(&doctor);
    for wanted in [
        format!("{} (1 files,", home.0.join(".claude/projects").display()),
        home.0.join(STATE).display().to_string(),
        format!("notify command:  {}\n", notify.display()),
        "Claude Code:     9.8.7".to_string(),
        "1 of unknown types, 1 unreadable".to_string(),
        "unknown types:   zz-new-type".to_string(),
        "rules (C5a):     none set".to_string(),
    ] {
        assert!(text.contains(&wanted), "missing {wanted:?} in:\n{text}");
    }
}

#[test]
#[ignore = "bug #3846"]
fn doctor_fails_and_names_a_notify_command_that_does_not_exist() {
    let home = Home::new("doctor-broken");
    home.config("notify_command = \"/opt/none/notify\"");
    let doctor = home.run(&["doctor"]);
    assert_eq!(
        doctor.status.code(),
        Some(1),
        "doctor's exit with a notify command that is not there:\n{}{}",
        out(&doctor),
        err(&doctor)
    );
    assert!(
        err(&doctor).contains("the notify command cannot be run: /opt/none/notify"),
        "{}",
        err(&doctor)
    );
}

#[test]
fn replay_gives_the_alerts_of_the_date_range_and_sends_nothing() {
    let home = Home::new("replay");
    home.write(
        ".claude/projects/p/sess.jsonl",
        &format!("{}\n", limit_line("2015-10-27T10:00:00Z")),
    );
    home.script("notify.sh", "echo sent >> \"$HOME/sent.log\"");
    home.config("notify_command = \"~/notify.sh\"");

    let replayed = home.run(&["replay", "--since", "2015-10-27", "--until", "2015-10-28"]);
    assert_eq!(replayed.status.code(), Some(0), "{}", err(&replayed));
    let report: serde_json::Value = serde_json::from_str(&out(&replayed)).unwrap();
    assert_eq!(
        (report["lines"].as_u64(), report["limit_events"].as_u64()),
        (Some(1), Some(1)),
        "{report}"
    );
    let alerts = report["limit_alerts"].to_string();
    assert!(
        alerts.contains("usage limit (session) hit; 1 agent stopped; resets 15:00 UTC"),
        "{alerts}"
    );
    assert!(
        alerts.contains("usage limit (session) lifted at 15:00 UTC"),
        "{alerts}"
    );
    assert!(
        report["alerts_by_day"]["2015-10-27"]["usage-limit"].as_u64() >= Some(1),
        "{report}"
    );
    assert_eq!(home.read("sent.log"), "", "replay sent an alert");
    assert!(
        !home.0.join(STATE).join("state.json").exists(),
        "replay wrote state"
    );

    let other_day = home.run(&["replay", "--since", "2015-10-28", "--until", "2015-10-29"]);
    let report: serde_json::Value = serde_json::from_str(&out(&other_day)).unwrap();
    assert_eq!(
        (
            report["lines"].as_u64(),
            report["alerts"].as_array().map(Vec::len)
        ),
        (Some(0), Some(0)),
        "{report}"
    );

    // A line at midnight of `--until` is outside the range; the same midnight as `--since` is in it.
    home.write(
        ".claude/projects/p/boundary.jsonl",
        &format!("{}\n", limit_line("2015-10-28T00:00:00Z")),
    );
    for (since, until) in [("2015-10-27", "2015-10-28"), ("2015-10-28", "2015-10-29")] {
        let replayed = home.run(&["replay", "--since", since, "--until", until]);
        let report: serde_json::Value = serde_json::from_str(&out(&replayed)).unwrap();
        assert_eq!(
            (report["lines"].as_u64(), report["limit_events"].as_u64()),
            (Some(1), Some(1)),
            "{since} to {until}: {report}"
        );
    }

    let no_since = home.run(&["replay"]);
    assert_eq!(no_since.status.code(), Some(2));
    assert!(
        err(&no_since).contains("--since YYYY-MM-DD is required"),
        "{}",
        err(&no_since)
    );
}
