use ragon_node_monitor::{
    Item, State,
    backup::{Origin, Source},
    child_probe,
};
use std::fs;
use std::process::Command;

#[test]
fn worker_returns_backup_results_from_one_mount() {
    let fixture = tempfile::tempdir().unwrap();
    let dest = fixture.path().join("backup folder");
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("latest"), b"fixture data").unwrap();
    let source = Source {
        origin: Origin::Admin,
        path: dest.to_str().unwrap().into(),
        mount: false,
        every_secs: Some(3600),
    };
    let output = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .arg(child_probe::COMMAND)
        .arg(fixture.path())
        .arg(serde_json::to_string(&source).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success());
    let results: Vec<Item> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].state, State::Ok, "{}", results[0].detail);
    assert_eq!(results[0].values["origin"], "admin");
    assert_eq!(results[0].values["newest_bytes"], 12);
}
