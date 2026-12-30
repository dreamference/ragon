#![cfg(target_os = "linux")]

#[path = "../../telemetry-store/tests/support/process.rs"]
mod process;

use process::*;
use std::fs;
use std::net::TcpListener;
use std::process::Command;

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");

#[test]
fn supervisor_follows_switch_and_drains_its_telemetry_child() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let mut cmd = Command::new(SUPERVISOR);
    let dir = configure(&mut cmd, root.path());
    let state = root.path().join("supervisor");
    let port = TcpListener::bind(("localhost", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    // Only the engine is a stand-in. It answers the supervisor's local health probe.
    cmd.args(["run", "--state-dir"]).arg(&state).args([
        "--port",
        &port.to_string(),
        "--",
        env!("CARGO_BIN_EXE_ragon-standin-engine"),
        "--port",
        &port.to_string(),
    ]);
    switch(root.path(), false);
    let mut owner = Process::spawn(&mut cmd, root.path(), "supervisor");
    until(
        WAIT,
        "supervisor to write a healthy engine status while OFF",
        || {
            let status = fs::read_to_string(state.join(ragon_supervisor::cli::STATUS_FILE)).ok()?;
            ragon_supervisor::core::parse_status(&status)
                .iter()
                .any(|(key, value)| key == "state" && value == "healthy")
                .then_some(())
        },
    );
    assert!(
        owner.telemetry_children().is_empty(),
        "supervisor started a store while OFF"
    );
    assert!(!dir.exists(), "supervisor made a store directory while OFF");
    switch(root.path(), true);
    let child = until(
        WAIT,
        "real supervisor to start a telemetry-store child",
        || {
            let pids = owner.telemetry_children();
            assert!(
                pids.len() <= 1,
                "supervisor started overlapping children: {pids:?}"
            );
            pids.first()
                .copied()
                .filter(|_| connect(&dir, "engine").is_ok())
        },
    );
    let mut connection = connect(&dir, "engine").unwrap();
    send(&mut connection, 1..25).unwrap();
    switch(root.path(), false);
    until(WAIT, "supervisor to stop and reap the store", || {
        fs::metadata(format!("/proc/{child}"))
            .is_err()
            .then_some(())
    });
    let _ = send(&mut connection, 25..26);
    assert!(
        owner.telemetry_children().is_empty(),
        "supervisor kept a child while OFF"
    );
    assert_drained(&dir);
}

#[test]
fn supervisor_store_dispatch_drains_on_stdin_eof() {
    check_direct_drain(SUPERVISOR, false);
}
