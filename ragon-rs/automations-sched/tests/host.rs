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
    let path = dir.path().join("ragon-automations/.lock");
    let first = host::acquire_instance_lock(&path).expect("the first takes it");
    assert!(host::acquire_instance_lock(&path).is_none(), "a second loop on the store waits");
    drop(first);
    assert!(host::acquire_instance_lock(&path).is_some());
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
