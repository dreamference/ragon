use ragon_node_monitor::{
    Item, State,
    backup::{Origin, Source, mount_of, parse_mountinfo},
    child_probe,
    host::{Host, RealHost},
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
    let mounts = parse_mountinfo(&fs::read_to_string("/proc/self/mountinfo").unwrap());
    let mount = mount_of(&mounts, &source.path).unwrap();
    let results = worker("/", &mount.point, &source);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].state, State::Ok, "{}", results[0].detail);
    assert_eq!(results[0].values["origin"], "admin");
    assert_eq!(results[0].values["newest_bytes"], 12);
}

#[test]
fn worker_does_not_follow_a_parent_symlink_onto_another_mount() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let share = root.join("share");
    fs::create_dir_all(share.join("backups")).unwrap();
    fs::write(share.join("backups/latest"), b"fixture data").unwrap();
    std::os::unix::fs::symlink(&share, root.join("alias")).unwrap();

    let mut mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    let local = mount_of(&parse_mountinfo(&mounts), root.to_str().unwrap())
        .unwrap()
        .point
        .clone();
    mounts.push_str(&format!(
        "900 36 0:50 / {} rw - nfs4 srv:/x rw\n",
        share.display()
    ));
    fs::create_dir_all(root.join("proc/self")).unwrap();
    fs::write(root.join("proc/self/mountinfo"), mounts).unwrap();

    let source = Source {
        origin: Origin::File,
        path: root.join("alias/backups").to_str().unwrap().into(),
        mount: false,
        every_secs: Some(3600),
    };
    let results = worker(root.to_str().unwrap(), &local, &source);
    assert_eq!(results[0].state, State::Unknown, "{}", results[0].detail);
    assert!(results[0].detail.contains("symbolic link"));
}

#[test]
fn the_kernel_blocks_a_mount_crossing_even_without_a_mount_table_entry() {
    let host = RealHost { root: "/".into() };
    let tree = host.open_backup_tree("/", "/").unwrap();
    // /proc is a real separate mount. The tree only has its root mount anchor.
    assert!(tree.stat("proc").unwrap().is_none());
    let result = tree.entries("proc");
    assert!(matches!(result, Err(e) if e.raw_os_error() == Some(libc::EXDEV)));
}

fn worker(root: &str, mount: &str, source: &Source) -> Vec<Item> {
    let output = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .arg(child_probe::COMMAND)
        .arg(root)
        .arg(mount)
        .arg(serde_json::to_string(source).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}
