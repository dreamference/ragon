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
fn the_launched_scheduler_persists_consecutive_ticks() {
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    use ragon_automations::AutomationStore;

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
    let fixture = store.automation_toml_path("paused");
    std::fs::create_dir_all(fixture.parent().unwrap()).unwrap();
    std::fs::write(
        fixture,
        r#"version = 1
id = "paused"
kind = "cron"
name = "Paused scheduler fixture"
prompt = "synthetic input"
status = "PAUSED"
rrule = "RRULE:FREQ=DAILY"
cwds = []
created_at = 0
updated_at = 0
"#,
    )
    .unwrap();
    assert!(store.list().unwrap()[0].validation_error.is_none());
    let mut scheduler = SchedulerProcess(
        Command::new(env!("CARGO_BIN_EXE_ragon-automations-serve"))
            .env_clear()
            .env("HOME", dir.path())
            .env("CODEX_HOME", codex_home)
            .spawn()
            .unwrap(),
    );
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

    let first = wait_for_tick(&mut scheduler, 0, Duration::from_secs(5));
    assert!(store.scheduler_state_path().is_file());
    wait_for_tick(&mut scheduler, first, Duration::from_secs(20));
    assert_eq!(store.load_scheduler_state().unwrap().next_due_ms.get("paused"), Some(&None));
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
