#![cfg(target_os = "linux")]

#[path = "../../telemetry-store/tests/support/process.rs"]
mod process;

use process::*;
use ragon_log::telemetry::Record;
use ragon_log::telemetry::otlp::{Message, decode_line, encode};
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const SUPERVISOR: &str = env!("CARGO_BIN_EXE_ragon-supervisor");

#[test]
fn supervisor_follows_switch_and_drains_its_telemetry_child() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let supervisor = root.path().join("ragon-supervisor");
    fs::copy(SUPERVISOR, &supervisor).unwrap();
    // Observe the sibling exporter's stdin without running a network collector.
    let exporter = root.path().join("ragon-telemetry-export");
    fs::write(
        &exporter,
        b"#!/bin/sh\nexec /bin/cat > \"$HOME/export-input\"\n",
    )
    .unwrap();
    fs::set_permissions(&exporter, fs::Permissions::from_mode(0o700)).unwrap();

    let mut cmd = Command::new(supervisor);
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

    // Use a second activation to keep the 24-span stop test independent of the export batch.
    let settings = dir.parent().unwrap().join("telemetry-export");
    private_dir(&settings);
    fs::write(settings.join("settings.json"), "{}").unwrap();
    let next = root.path().join("config.next");
    fs::write(
        &next,
        "[features]\ntelemetry = true\ntelemetry_export = true\n",
    )
    .unwrap();
    fs::rename(next, root.path().join("config.toml")).unwrap();
    let input = root.path().join("export-input");
    until(WAIT, "supervisor to start the exporter", || {
        input.is_file().then_some(())
    });
    let mut connection = until(WAIT, "store to listen for the export span", || {
        connect(&dir, "engine").ok()
    });
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let record = Record::from_json(legacy_span(26, now.as_nanos()).as_bytes())
        .unwrap()
        .exportable(true);
    let payload = encode(&Message::Record(record.clone()));
    connection
        .write_all(&(payload.len() as u32).to_be_bytes())
        .unwrap();
    connection.write_all(payload.as_bytes()).unwrap();
    until(
        WAIT,
        "exporter stdin to receive the stored OTLP span",
        || {
            fs::read_to_string(&input)
                .ok()?
                .lines()
                .filter_map(|line| decode_line(line.as_bytes()))
                .any(|records| records.contains(&record))
                .then_some(())
        },
    );
    switch(root.path(), false);
    until(WAIT, "supervisor to reap the second store child", || {
        owner.telemetry_children().is_empty().then_some(())
    });
}

#[test]
fn supervisor_store_dispatch_drains_on_stdin_eof() {
    check_direct_drain(SUPERVISOR, false);
}
