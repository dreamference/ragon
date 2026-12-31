//! `ragon automations enable` (AX7): the plan of each platform and what carrying it out does,
//! against a recording stand-in. Nothing here touches the machine's service manager.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ragon_automations_cli::Environment;
use ragon_automations_cli::args::{Command, parse};
use ragon_automations_cli::enable::{Platform, System, Target, enable, plan};

fn fixture_path(path: &str) -> PathBuf {
    // Forward slashes are valid on Windows and keep the expected unit text unescaped.
    let drive = if cfg!(windows) { "C:" } else { "" };
    PathBuf::from(format!("{drive}/{path}"))
}

fn env() -> Environment {
    Environment {
        home: fixture_path("home/u"),
        codex_home: fixture_path("home/u/.ragon"),
        upstream_codex_home: fixture_path("home/u/.codex"),
        cwd: fixture_path("home/u"),
        machine: "node-a".to_string(),
        timezone: "UTC".to_string(),
        now_ms: 0,
        editor: Vec::new(),
        primary_api_url: None,
        local_web_port: 1,
        api_cookie: None,
        runner_argv: None,
        system_requirements_path: None,
        airgapped: false,
    }
}

fn target(platform: Platform) -> Target {
    Target {
        platform,
        serve_program: fixture_path("opt/ragon/ragon-automations"),
        serve_args: vec!["serve".to_string()],
        uid: Some(501),
    }
}

#[derive(Default)]
struct Recorder {
    files: RefCell<BTreeMap<PathBuf, String>>,
    ran: RefCell<Vec<Vec<String>>>,
    fail: Option<&'static str>,
}

impl System for Recorder {
    fn install(&self, _home: &Path, path: &Path, text: &str) -> Result<bool, String> {
        let old = self.files.borrow_mut().insert(path.to_path_buf(), text.to_owned());
        Ok(old.as_deref() != Some(text))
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
    let env = env();
    let target = target(Platform::Linux);
    let out = enable(&env, &target, &system, false);
    assert_eq!(out.exit_code, 0, "{out:?}");
    let files = system.files.borrow();
    let path = env
        .home
        .join(".config/systemd/user")
        .join("ragon-automations.service");
    let unit = &files[&path];
    assert!(
        unit.contains(&format!("ExecStart={} serve\n", target.serve_program.display())),
        "{unit}"
    );
    assert!(unit.contains("Restart=on-failure\n"), "{unit}");
    assert!(
        unit.contains(&format!("Environment=CODEX_HOME={}\n", env.codex_home.display())),
        "{unit}"
    );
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
    let env = env();
    let target = target(Platform::Mac);
    let out = enable(&env, &target, &system, false);
    assert_eq!(out.exit_code, 0, "a bootout of an agent that is not loaded is expected to fail: {out:?}");
    let files = system.files.borrow();
    let path = env
        .home
        .join("Library/LaunchAgents")
        .join("ai.dreamference.ragon-automations.plist");
    let plist = &files[&path];
    assert!(plist.contains("<key>RunAtLoad</key>\n    <true/>") && plist.contains("<key>KeepAlive</key>\n    <true/>"), "{plist}");
    assert!(
        plist.contains(&format!(
            "<string>{}</string>\n        <string>serve</string>",
            target.serve_program.display()
        )) && !plist.contains("UserName"),
        "{plist}"
    );
    assert_eq!(
        *system.ran.borrow(),
        vec![
            vec!["launchctl", "bootout", "gui/501/ai.dreamference.ragon-automations"],
            vec!["launchctl", "bootstrap", "gui/501", path.to_str().unwrap()],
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
    let env = env();
    let out = enable(&env, &target(Platform::Linux), &system, true);
    assert_eq!(out.exit_code, 0);
    assert!(system.files.borrow().is_empty() && system.ran.borrow().is_empty());
    let path = env
        .home
        .join(".config/systemd/user")
        .join("ragon-automations.service");
    assert!(
        out.stdout.contains(&format!("would write {}", path.display())),
        "{}",
        out.stdout
    );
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
    relative.serve_program = PathBuf::from("ragon-automations");
    assert!(plan(&env(), &relative).unwrap_err().contains("absolute"));
    let mut no_uid = target(Platform::Mac);
    no_uid.uid = None;
    assert!(plan(&env(), &no_uid).unwrap_err().contains("numeric id"));
    let mut odd = target(Platform::Linux);
    odd.serve_program = fixture_path("opt/x\nExecStartPre=/bin/evil");
    assert!(
        plan(&env(), &odd).unwrap_err().contains("control-character"),
        "a newline in an absolute path cannot add a unit line"
    );
}

#[test]
fn the_command_line_takes_only_dry_run() {
    let words = |text: &[&str]| text.iter().map(|w| (*w).to_string()).collect::<Vec<_>>();
    assert_eq!(parse(&words(&["enable"])), Ok(Command::Enable { dry_run: false }));
    assert_eq!(parse(&words(&["enable", "--dry-run"])), Ok(Command::Enable { dry_run: true }));
    assert!(parse(&words(&["enable", "--now"])).is_err());
    assert!(parse(&words(&["enable", "--dry-run", "x"])).is_err());
}

#[cfg(unix)]
#[test]
fn unsafe_unit_destinations_are_refused_before_any_service_command() {
    use ragon_automations_cli::enable::Host;
    struct FilesOnly;
    impl System for FilesOnly {
        fn install(&self, home: &Path, path: &Path, text: &str) -> Result<bool, String> {
            Host.install(home, path, text)
        }
        fn run(&self, _argv: &[String]) -> Result<(), String> {
            panic!("a refused installation must never reload or enable the service")
        }
    }
    let home = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let mut env = env();
    env.home = home.path().to_owned();
    env.codex_home = home.path().join(".ragon");
    let target = target(Platform::Linux);
    let path = plan(&env, &target).unwrap().files[0].0.clone();
    let config = home.path().join(".config");
    std::os::unix::fs::symlink(outside.path(), &config).unwrap();
    assert_ne!(enable(&env, &target, &FilesOnly, false).exit_code, 0);
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);

    std::fs::remove_file(config).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = outside.path().join("original");
    std::fs::write(&original, b"preserve").unwrap();
    std::os::unix::fs::symlink(&original, &path).unwrap();
    assert_ne!(enable(&env, &target, &FilesOnly, false).exit_code, 0);
    assert!(path.is_symlink());
    assert_eq!(std::fs::read(original).unwrap(), b"preserve");

    std::fs::remove_file(&path).unwrap();
    let oversized = vec![b'x'; 64 * 1024 + 1];
    std::fs::write(&path, &oversized).unwrap();
    assert_ne!(enable(&env, &target, &FilesOnly, false).exit_code, 0);
    assert_eq!(std::fs::read(&path).unwrap(), oversized);
    assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn replacing_a_unit_preserves_the_previous_inode_and_private_mode() {
    use ragon_automations_cli::enable::Host;
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("nested/unit");
    assert!(Host.install(home.path(), &path, "first").unwrap());
    assert!(!Host.install(home.path(), &path, "first").unwrap());
    let saved = home.path().join("saved");
    std::fs::hard_link(&path, &saved).unwrap();
    assert!(Host.install(home.path(), &path, "second").unwrap());
    assert_eq!(std::fs::read(saved).unwrap(), b"first");
    assert_eq!(std::fs::read(&path).unwrap(), b"second");
    assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
}

#[cfg(unix)]
#[test]
fn an_oversized_new_definition_creates_no_directories() {
    use ragon_automations_cli::enable::Host;
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("nested/unit");
    assert!(Host.install(home.path(), &path, &"x".repeat(64 * 1024 + 1)).is_err());
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

/// The installed layout of a Linux release: `ragon-automations` with the runner beside it and
/// nothing else, called as `ragon automations enable` calls it.
#[cfg(target_os = "linux")]
struct Installed {
    home: tempfile::TempDir,
    program: PathBuf,
}

#[cfg(target_os = "linux")]
impl Installed {
    fn new(config: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().canonicalize().unwrap().join("ragon/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(home.path().join(".ragon")).unwrap();
        std::fs::write(home.path().join(".ragon/config.toml"), config).unwrap();
        let program = bin.join("ragon-automations");
        std::fs::copy(env!("CARGO_BIN_EXE_ragon-automations"), &program).unwrap();
        let runner = bin.join("ragon-automation-run-one");
        std::fs::write(&runner, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { home, program }
    }

    fn command(&self, program: &Path, args: &[&str]) -> std::process::Command {
        let mut command = std::process::Command::new(program);
        command
            .args(args)
            .env_clear()
            .env("HOME", self.home.path())
            .env("CODEX_HOME", self.home.path().join(".ragon"))
            .env("PATH", "/usr/bin:/bin");
        command
    }

    /// A test thread that forks while the copy above is still open makes the first start fail with
    /// "text file busy"; it is tried again for a moment.
    fn start(&self, program: &Path, args: &[&str]) -> std::process::Child {
        let give_up = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let started = self
                .command(program, args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn();
            match started {
                Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && std::time::Instant::now() < give_up => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                started => return started.unwrap(),
            }
        }
    }

    fn enable_dry_run(&self) -> (Option<i32>, String, String) {
        let out = self.start(&self.program, &["enable", "--dry-run"]).wait_with_output().unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_installed_program_enables_only_with_automations_wave2_on() {
    for off in ["", "[features]\nautomations_wave2 = false\n", "[features]\nautomations_wave2 = \"true\"\n", "broken = ["] {
        let (code, stdout, stderr) = Installed::new(off).enable_dry_run();
        assert_eq!(code, Some(1), "{off:?}: {stdout}{stderr}");
        assert!(stdout.is_empty() && stderr.contains("automations_wave2"), "{off:?}: {stdout}{stderr}");
    }
    let installed = Installed::new("[features]\nautomations_wave2 = true\n");
    let (code, stdout, stderr) = installed.enable_dry_run();
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    assert!(stdout.contains(&format!("ExecStart={} serve\n", installed.program.display())), "{stdout}");
    assert!(!installed.home.path().join(".config").exists(), "a dry run writes nothing");
}

/// What the unit starts really is the loop: it takes the store's lock, a SIGTERM (what
/// `systemctl stop` sends) ends it with success, and the lock is free again.
#[cfg(target_os = "linux")]
#[test]
fn the_units_command_runs_the_loop_and_stops_cleanly() {
    let installed = Installed::new("[features]\nautomations_wave2 = true\n");
    let (_, plan, _) = installed.enable_dry_run();
    let line = plan.lines().find_map(|line| line.strip_prefix("ExecStart=")).unwrap();
    let (program, args) = line.split_once(' ').unwrap();
    let mut child = installed.start(Path::new(program), &args.split(' ').collect::<Vec<_>>());
    let lock = installed.home.path().join(".ragon/ragon-automations/.scheduler.lock");
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while ragon_automations_sched::host::lock_held(&lock) != Some(true) {
        assert!(std::time::Instant::now() < give_up, "the loop never took {}", lock.display());
        assert!(child.try_wait().unwrap().is_none(), "the loop ended by itself");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // SAFETY: the pid is this test's own child, not yet waited for.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(ragon_automations_sched::host::acquire_instance_lock(&lock).is_some());
}

/// Puts a `systemctl` that does nothing and a `loginctl` that answers `linger` first on the PATH.
#[cfg(target_os = "linux")]
fn run_with_lingering(installed: &Installed, linger: &str, args: &[&str]) -> String {
    use std::os::unix::fs::PermissionsExt;
    let tools = installed.home.path().join(format!("tools-{linger}"));
    std::fs::create_dir_all(&tools).unwrap();
    for (name, body) in [("systemctl", String::new()), ("loginctl", format!("echo Linger={linger}\n"))] {
        std::fs::write(tools.join(name), format!("#!/bin/sh\n{body}")).unwrap();
        std::fs::set_permissions(tools.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut command = installed.command(&installed.program, args);
    command.env("PATH", format!("{}:/usr/bin:/bin", tools.display()));
    let give_up = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match command.output() {
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && std::time::Instant::now() < give_up => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            out => return String::from_utf8(out.unwrap().stdout).unwrap(),
        }
    }
}

/// Tracker #6729: without lingering the user unit stops at logout, and `enable` says so.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "bug #6729"]
fn enable_warns_when_lingering_is_off() {
    let installed = Installed::new("[features]\nautomations_wave2 = true\n");
    let off = run_with_lingering(&installed, "no", &["enable"]);
    assert!(off.contains("The scheduler is enabled.") && off.contains("loginctl enable-linger"), "{off}");
    let on = run_with_lingering(&installed, "yes", &["enable"]);
    assert!(on.contains("The scheduler is enabled.") && !on.contains("linger"), "{on}");
}

/// Tracker #6729: the doctor says the same while an automation of this computer is active.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "bug #6729"]
fn doctor_warns_when_lingering_is_off() {
    let installed = Installed::new("[features]\nautomations_wave2 = true\n");
    let none = run_with_lingering(&installed, "no", &["doctor"]);
    assert!(none.contains("Automations: 0 total") && !none.contains("linger"), "{none}");
    let home = installed.home.path().to_str().unwrap().to_owned();
    let added = run_with_lingering(&installed, "no", &["add", "--id", "check", "--name", "Check", "--rrule", "FREQ=DAILY;BYHOUR=8;BYMINUTE=30", "--cwd", &home, "--prompt", "look"]);
    let off = run_with_lingering(&installed, "no", &["doctor"]);
    assert!(off.contains("1 active") && off.contains("loginctl enable-linger"), "{added}{off}");
    let on = run_with_lingering(&installed, "yes", &["doctor"]);
    assert!(on.contains("1 active") && !on.contains("linger"), "{on}");
}

#[test]
fn enable_from_another_home_leaves_the_main_scheduler() {
    for platform in [Platform::Linux, Platform::Mac] {
        let system = Recorder::default();
        let mut env = env();
        env.codex_home = fixture_path("tmp/other");
        let out = enable(&env, &target(platform), &system, false);
        assert_eq!(out.exit_code, 1, "{out:?}");
        assert!(system.files.borrow().is_empty(), "the unit was written: {out:?}");
        assert!(system.ran.borrow().is_empty(), "the service manager was asked: {out:?}");
    }
}
