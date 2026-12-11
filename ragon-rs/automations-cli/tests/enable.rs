//! `ragon automations enable` (AX7): the plan of each platform and what carrying it out does,
//! against a recording stand-in. Nothing here touches the machine's service manager.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ragon_automations_cli::Environment;
use ragon_automations_cli::args::{Command, parse};
use ragon_automations_cli::enable::{Platform, System, Target, enable, plan};

fn env() -> Environment {
    Environment {
        home: PathBuf::from("/home/u"),
        codex_home: PathBuf::from("/home/u/.ragon"),
        upstream_codex_home: PathBuf::from("/home/u/.codex"),
        cwd: PathBuf::from("/home/u"),
        machine: "node-a".to_string(),
        timezone: "UTC".to_string(),
        now_ms: 0,
        editor: vec!["true".to_string()],
        primary_api_url: None,
        local_web_port: 1,
        api_cookie: None,
        runner_argv: None,
        system_requirements_path: None,
        airgapped: false,
    }
}

fn target(platform: Platform) -> Target {
    Target { platform, serve_program: PathBuf::from("/opt/ragon/ragon-automations-serve"), uid: Some(501) }
}

#[derive(Default)]
struct Recorder {
    files: RefCell<BTreeMap<PathBuf, String>>,
    ran: RefCell<Vec<Vec<String>>>,
    fail: Option<&'static str>,
}

impl System for Recorder {
    fn read(&self, path: &Path) -> Option<String> {
        self.files.borrow().get(path).cloned()
    }
    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        self.files.borrow_mut().insert(path.to_path_buf(), text.to_string());
        Ok(())
    }
    fn run(&self, argv: &[String]) -> Result<(), String> {
        self.ran.borrow_mut().push(argv.to_vec());
        match self.fail {
            Some(word) if argv.iter().any(|a| a == word) => Err(format!("`{}` failed", argv.join(" "))),
            _ => Ok(()),
        }
    }
}

#[test]
fn linux_writes_the_user_unit_and_enables_it_now() {
    let system = Recorder::default();
    let out = enable(&env(), &target(Platform::Linux), &system, false);
    assert_eq!(out.exit_code, 0, "{out:?}");
    let files = system.files.borrow();
    let unit = &files[Path::new("/home/u/.config/systemd/user/ragon-automations.service")];
    assert!(unit.contains("ExecStart=/opt/ragon/ragon-automations-serve\n"), "{unit}");
    assert!(unit.contains("Restart=on-failure\n") && unit.contains("Environment=CODEX_HOME=/home/u/.ragon\n"), "{unit}");
    assert_eq!(
        *system.ran.borrow(),
        vec![
            vec!["systemctl", "--user", "daemon-reload"],
            vec!["systemctl", "--user", "enable", "--now", "ragon-automations.service"],
        ]
    );
}

#[test]
fn a_mac_gets_the_launch_agent_in_the_users_gui_domain_replacing_a_loaded_one() {
    let system = Recorder { fail: Some("bootout"), ..Recorder::default() };
    let out = enable(&env(), &target(Platform::Mac), &system, false);
    assert_eq!(out.exit_code, 0, "a bootout of an agent that is not loaded is expected to fail: {out:?}");
    let files = system.files.borrow();
    let plist = &files[Path::new("/home/u/Library/LaunchAgents/ai.dreamference.ragon-automations.plist")];
    assert!(plist.contains("<key>RunAtLoad</key>\n    <true/>") && plist.contains("<key>KeepAlive</key>\n    <true/>"), "{plist}");
    assert!(plist.contains("/opt/ragon/ragon-automations-serve") && !plist.contains("UserName"), "{plist}");
    assert_eq!(
        *system.ran.borrow(),
        vec![
            vec!["launchctl", "bootout", "gui/501/ai.dreamference.ragon-automations"],
            vec!["launchctl", "bootstrap", "gui/501", "/home/u/Library/LaunchAgents/ai.dreamference.ragon-automations.plist"],
            vec!["launchctl", "enable", "gui/501/ai.dreamference.ragon-automations"],
        ]
    );
}

#[test]
fn windows_is_refused_and_nothing_is_written_or_run() {
    let system = Recorder::default();
    let out = enable(&env(), &target(Platform::Windows), &system, false);
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.contains("installer") && out.stderr.contains("SSH"), "{}", out.stderr);
    assert!(system.files.borrow().is_empty() && system.ran.borrow().is_empty());
}

#[test]
fn a_dry_run_writes_and_runs_nothing_and_says_what_it_would() {
    let system = Recorder::default();
    let out = enable(&env(), &target(Platform::Linux), &system, true);
    assert_eq!(out.exit_code, 0);
    assert!(system.files.borrow().is_empty() && system.ran.borrow().is_empty());
    assert!(out.stdout.contains("would write /home/u/.config/systemd/user/ragon-automations.service"), "{}", out.stdout);
    assert!(out.stdout.contains("would run systemctl --user enable --now ragon-automations.service"), "{}", out.stdout);
}

#[test]
fn a_failing_step_stops_the_rest_and_fails_the_command() {
    let system = Recorder { fail: Some("daemon-reload"), ..Recorder::default() };
    let out = enable(&env(), &target(Platform::Linux), &system, false);
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.contains("daemon-reload"), "{}", out.stderr);
    assert_eq!(system.ran.borrow().len(), 1, "the enable is not tried after a failed reload");

    let system = Recorder { fail: Some("bootstrap"), ..Recorder::default() };
    assert_eq!(enable(&env(), &target(Platform::Mac), &system, false).exit_code, 1);
    assert_eq!(system.ran.borrow().len(), 2, "no `enable` after a failed bootstrap");
}

#[test]
fn an_unchanged_unit_is_not_rewritten() {
    let system = Recorder::default();
    enable(&env(), &target(Platform::Linux), &system, false);
    let first = system.files.borrow().clone();
    let out = enable(&env(), &target(Platform::Linux), &system, false);
    assert!(out.stdout.contains("already as it should be"), "{}", out.stdout);
    assert_eq!(*system.files.borrow(), first);
}

#[test]
fn a_relative_program_a_missing_uid_or_an_odd_path_builds_no_plan() {
    let mut relative = target(Platform::Linux);
    relative.serve_program = PathBuf::from("ragon-automations-serve");
    assert!(plan(&env(), &relative).unwrap_err().contains("absolute"));
    let mut no_uid = target(Platform::Mac);
    no_uid.uid = None;
    assert!(plan(&env(), &no_uid).is_err());
    let mut odd = target(Platform::Linux);
    odd.serve_program = PathBuf::from("/opt/x\nExecStartPre=/bin/evil");
    assert!(plan(&env(), &odd).is_err(), "a newline in a path cannot add a unit line");
}

#[test]
fn the_command_line_takes_only_dry_run() {
    let words = |text: &[&str]| text.iter().map(|w| (*w).to_string()).collect::<Vec<_>>();
    assert_eq!(parse(&words(&["enable"])), Ok(Command::Enable { dry_run: false }));
    assert_eq!(parse(&words(&["enable", "--dry-run"])), Ok(Command::Enable { dry_run: true }));
    assert!(parse(&words(&["enable", "--now"])).is_err());
    assert!(parse(&words(&["enable", "--dry-run", "x"])).is_err());
}
