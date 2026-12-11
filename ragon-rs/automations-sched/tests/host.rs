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

#[cfg(any(unix, windows))]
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
                .env("PATH", "/usr/bin:/bin")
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
    assert!(logged_ragon.contains("night add --test pytest -q --best-of 3 Fix flaky suite"), "{logged_ragon}");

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

#[test]
fn the_lsof_answer_of_a_mac_is_read_without_taking_the_lock() {
    // A process id on stdout is a holder; exit 1 and nothing is "nobody has it open"; anything else cannot tell.
    assert_eq!(host::lsof_lock_state(Some(0), "4242\n"), Some(true));
    assert_eq!(host::lsof_lock_state(Some(0), "4242\n77\n"), Some(true));
    assert_eq!(host::lsof_lock_state(Some(1), ""), Some(false));
    assert_eq!(host::lsof_lock_state(Some(1), "\n"), Some(false));
    assert_eq!(host::lsof_lock_state(Some(0), ""), None);
    assert_eq!(host::lsof_lock_state(Some(0), "lsof: WARNING: can't stat() fuse\n"), None);
    assert_eq!(host::lsof_lock_state(Some(2), "4242\n"), None);
    assert_eq!(host::lsof_lock_state(Some(127), ""), None);
    assert_eq!(host::lsof_lock_state(None, "4242\n"), None);
}

#[test]
fn a_mac_also_watches_the_older_lock_file_its_bench_scripts_take() {
    let home = std::path::Path::new("/home/u");
    assert_eq!(host::gpu_lock_files(home, false), vec![home.join(".ragon-gpu.lock")]);
    assert_eq!(host::gpu_lock_files(home, true), vec![home.join(".ragon-gpu.lock"), home.join("ragon-gpu.lock")]);
}

#[cfg(target_os = "linux")]
#[test]
fn probing_a_free_lock_leaves_it_free_for_a_real_holder() {
    use std::os::unix::io::AsRawFd;
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join(".ragon-gpu.lock");
    std::fs::File::create(&path).unwrap();
    for _ in 0..50 {
        assert_eq!(host::lock_held(&path), Some(false));
        let holder = std::fs::File::open(&path).unwrap();
        // SAFETY: flock on a descriptor this test owns.
        assert_eq!(unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0, "a probe must never make a real `flock -n` fail");
    }
}

#[test]
fn the_engines_session_total_is_read_from_its_metrics_gauge() {
    let metrics = "# TYPE ragon:sessions gauge\nragon:sessions 12\nragon:sessions_resident 3\nragon:num_running_reqs 2\n";
    assert_eq!(host::parse_session_total(metrics), Some(12));
    assert_eq!(host::parse_session_total("ragon:sessions 12.0\n"), Some(12));
    for bad in ["", "ragon:sessions_resident 3\n", "ragon:sessions 0\n", "ragon:sessions 2.5\n", "ragon:sessions 65\n", "ragon:sessions -1\n", "ragon:sessions nan\n", "sglang:sessions 4\n"] {
        assert_eq!(host::parse_session_total(bad), None, "{bad:?}");
    }
}

#[test]
fn an_engine_that_answers_gives_its_total_and_one_that_does_not_gives_none() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for status in ["200 OK", "500 Internal Server Error"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let read = stream.read(&mut request).unwrap();
            assert!(String::from_utf8_lossy(&request[..read]).starts_with("GET /metrics "));
            let body = "ragon:sessions 12\n";
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    assert_eq!(host::engine_session_total("127.0.0.1", port), Some(12));
    assert_eq!(host::engine_session_total(&format!("http://127.0.0.1:{port}"), 1), None, "an error status is not a total");
    server.join().unwrap();
    assert_eq!(host::engine_session_total("127.0.0.1", port), None, "nothing listens any more");
}


#[test]
fn an_oversized_metrics_body_is_unknown_whether_sized_or_chunked() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for chunked in [false, true] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).unwrap();
            // The gauge comes first, so an unbounded read would parse it.
            let mut body = String::from("ragon:sessions 12\n");
            body.push_str(&"#".repeat(host::MAX_METRICS_BYTES + 4096));
            let sent = if chunked {
                write!(stream, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").and_then(|()| {
                    for part in body.as_bytes().chunks(8192) {
                        write!(stream, "{:x}\r\n", part.len())?;
                        stream.write_all(part)?;
                        write!(stream, "\r\n")?;
                    }
                    write!(stream, "0\r\n\r\n")
                })
            } else {
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
            };
            let _ = sent; // the client may hang up once it has read enough
        }
    });
    assert_eq!(host::engine_session_total("127.0.0.1", port), None, "a sized oversized body");
    assert_eq!(host::engine_session_total("127.0.0.1", port), None, "a chunked oversized body");
    server.join().unwrap();
}

#[test]
fn a_bounded_read_keeps_a_body_at_the_limit_and_refuses_one_past_it() {
    assert_eq!(host::read_bounded(&b"abcd"[..], 4).as_deref(), Some("abcd"));
    assert_eq!(host::read_bounded(&b"abcde"[..], 4), None);
    assert_eq!(host::read_bounded(&[0xff, 0xfe][..], 4), None, "not text");
}

#[test]
fn the_session_pool_is_resolved_as_data_and_the_operators_number_wins() {
    assert_eq!(host::resolve_session_pool(None, Some(12)), Some(12));
    assert_eq!(host::resolve_session_pool(Some("8"), Some(12)), Some(8));
    assert_eq!(host::resolve_session_pool(Some(" 8 "), Some(12)), Some(8));
    assert_eq!(host::resolve_session_pool(Some("junk"), Some(12)), Some(12));
    assert_eq!(host::resolve_session_pool(Some("0"), Some(12)), Some(12));
    assert_eq!(host::resolve_session_pool(Some("0"), None), None);
    assert_eq!(host::resolve_session_pool(None, None), None);
    assert_eq!(host::resolve_session_pool(None, Some(0)), None);
    let dir = tempfile::tempdir().unwrap();
    let machine = host::HostMachine::new(dir.path(), dir.path()).with_engine_sessions(Some(12));
    assert_eq!(machine.session_pool_with(None), Some(12));
    assert_eq!(machine.session_pool_with(Some("5")), Some(5), "the override needs no environment write");
    assert_eq!(host::HostMachine::new(dir.path(), dir.path()).session_pool_with(None), None);
}
