#![cfg(unix)]
use ragon_node_monitor::host::{Host, RealHost};

#[test]
fn the_built_monitor_answers_a_disk_probe() {
    let host = RealHost::new("/".into())
        .with_backup_probe_exe(env!("CARGO_BIN_EXE_ragon-node-monitor").into());
    assert!(host.statvfs("/").unwrap().total > 0);
}
