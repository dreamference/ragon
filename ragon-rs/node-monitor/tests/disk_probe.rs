#![cfg(unix)]
use ragon_node_monitor::host::{Host, RealHost};

#[test]
fn the_built_monitor_answers_a_disk_probe() {
    let host = RealHost::new("/".into())
        .with_backup_probe_exe(env!("CARGO_BIN_EXE_ragon-node-monitor").into());
    assert!(host.statvfs("/").unwrap().total > 0);
}

#[test]
fn server_status_selects_only_page_readings() {
    let root = tempfile::tempdir().unwrap();
    let proc = root.path().join("proc");
    std::fs::create_dir(&proc).unwrap();
    std::fs::write(
        proc.join("meminfo"),
        "MemTotal: 1048576 kB\nMemAvailable: 524288 kB\n",
    )
    .unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .args([
            "status",
            "--json",
            "--server",
            "--engine-port",
            "0",
            "--root",
        ])
        .arg(root.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let items = answer["items"].as_array().unwrap();
    let names: Vec<_> = items
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["engine_health", "engine_counters", "mem_available"]);
    assert_eq!(items[2]["values"]["bytes"], 536_870_912);
}
