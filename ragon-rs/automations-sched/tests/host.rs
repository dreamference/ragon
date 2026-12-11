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
    // Match the launched engine: health says ok and metrics gives the allocated pool.
    let reply: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
    socket.write_all(reply).unwrap();
    drop(socket);
    let again = listener.try_clone().unwrap();
    let _answering = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            match again.accept() {
                Ok((mut extra, _)) => {
                    extra.set_nonblocking(false).unwrap();
                    extra.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
                    let mut seen = [0u8; 512];
                    let n = std::io::Read::read(&mut extra, &mut seen).unwrap_or(0);
                    if seen[..n].starts_with(b"GET /metrics ") {
                        let _ = extra.write_all(&ok_reply(b"ragon:sessions{model_name=\"fixture\"} 3.000000\n"));
                    } else {
                        let _ = extra.write_all(reply);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    });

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

#[cfg(unix)]
fn serve_health(reply: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut seen = [0u8; 512];
        let _ = socket.read(&mut seen);
        let _ = socket.write_all(&reply);
    });
    (url, handle)
}

#[cfg(unix)]
fn ok_reply(body: &[u8]) -> Vec<u8> {
    [format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes(), body.to_vec()].concat()
}

#[cfg(unix)]
#[test]
fn a_configuration_alone_never_grants_unobserved_capacity() {
    let (url, handle) = serve_health(ok_reply(b"ok"));
    assert_eq!(host::model_session_pool(&url, 1, Some(6)), None);
    handle.join().unwrap();
}

#[cfg(unix)]
#[test]
fn a_pool_the_engine_reports_wins_over_the_configuration() {
    let (url, handle) = serve_health(ok_reply(br#"{"session_pool":6}"#));
    assert_eq!(host::model_session_pool(&url, 1, Some(10)), Some(6));
    handle.join().unwrap();
}

#[cfg(unix)]
#[test]
fn a_health_answer_that_is_not_healthy_or_has_no_usable_pool_is_unknown() {
    for body in [&br#"{}"#[..], br#"{"session_pool":0}"#, br#"{"session_pool":-3}"#, br#"{"session_pool":"4"}"#, b"not json", b"", b"error", br#"{"status":"down"}"#, br#"{"status":"down","session_pool":4}"#, br#"{"session_pool":4097}"#, br#"{"session_pool":6}"#] {
        let (url, handle) = serve_health(ok_reply(body));
        assert_eq!(host::model_session_pool(&url, 1, Some(4)), None, "{}", String::from_utf8_lossy(body));
        handle.join().unwrap();
    }
    let reply = b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec();
    let (url, handle) = serve_health(reply);
    assert_eq!(host::model_session_pool(&url, 1, Some(4)), None, "a non-2xx answer is not trusted");
    handle.join().unwrap();
    // An injected connection failure: the server accepts and closes without a byte, so the request
    // fails whatever ports are free on the machine running the test.
    let (url, handle) = serve_health(Vec::new());
    assert_eq!(host::model_session_pool(&url, 1, Some(4)), None, "a failed connection is unknown");
    handle.join().unwrap();
}

#[cfg(unix)]
#[test]
fn an_oversized_or_chunked_health_body_is_unknown() {
    let mut big = br#"{"session_pool":6,"pad":""#.to_vec();
    big.extend(std::iter::repeat_n(b'x', host::HEALTH_BODY_MAX as usize + 10));
    big.extend(br#""}"#);
    // Chunked, no Content-Length: the read stops at the cap and the truncated JSON does not parse.
    let mut reply = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
    reply.extend(format!("{:x}\r\n", big.len()).into_bytes());
    reply.extend(&big);
    reply.extend(b"\r\n0\r\n\r\n");
    let (url, handle) = serve_health(reply);
    assert_eq!(host::model_session_pool(&url, 1, Some(4)), None);
    handle.join().unwrap();
}

#[test]
fn a_chunked_or_incomplete_metrics_response_cannot_grant_capacity_from_its_prefix() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::time::Duration;
    for truncated in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for path in ["/health", "/metrics"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut line = String::new();
                BufReader::new(&socket).read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("GET {path} ")));
                if path == "/health" {
                    socket.write_all(&ok_reply(b"ok")).unwrap();
                } else {
                    let mut data = b"ragon:sessions 4\n".to_vec();
                    if !truncated { data.resize(256 * 1024 + 1, b' '); }
                    write!(socket, "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n", data.len()).unwrap();
                    let _ = socket.write_all(&data);
                    let _ = socket.write_all(if truncated { b"\r\n" } else { b"\r\n0\r\n\r\n" });
                }
            }
        });
        let result = host::model_session_pool(&format!("http://{addr}"), addr.port(), None);
        drop(TcpStream::connect(addr));
        assert_eq!(result, None);
        server.join().unwrap();
    }
}
