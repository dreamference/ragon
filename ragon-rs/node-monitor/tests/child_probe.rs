use ragon_node_monitor::{
    Item, State,
    backup::{self, Origin, Source},
    child_probe::MountProbes,
    fleet_config::FleetConfig,
    host::RealHost,
};
use std::fs;
use std::path::Path;

fn fixture_host(root: &Path) -> RealHost {
    RealHost::new(root.into())
        .with_backup_probe_exe(env!("CARGO_BIN_EXE_ragon-node-monitor").into())
}

fn escape_mountinfo(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', r"\134")
        .replace(' ', r"\040")
}

fn fixture_mount_table(root: &Path, extra: &str) {
    fs::create_dir_all(root.join("proc/self")).unwrap();
    fs::write(
        root.join("proc/self/mountinfo"),
        format!(
            "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n40 36 0:40 / {} rw - ext4 /dev/sda1 rw\n{extra}",
            escape_mountinfo(root)
        ),
    )
    .unwrap();
}

fn probe(host: &RealHost, sources: &[Source]) -> Vec<Item> {
    backup::probe(
        host,
        "fixture",
        sources,
        &FleetConfig::default(),
        &mut MountProbes::default(),
    )
}

#[test]
fn worker_returns_backup_results_from_one_mount() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fixture_mount_table(root, "");
    let dest = root.join(format!("backup folder {}", "x".repeat(160)));
    fs::create_dir(&dest).unwrap();
    fs::write(dest.join("latest"), b"fixture data").unwrap();
    let source = Source {
        origin: Origin::Admin,
        path: dest.to_str().unwrap().into(),
        mount: false,
        every_secs: Some(3600),
    };
    // A reply larger than a socket buffer must be drained while the worker is running.
    let results = probe(&fixture_host(root), &vec![source; 700]);
    assert_eq!(results.len(), 700);
    for result in results {
        assert_eq!(result.state, State::Ok, "{}", result.detail);
        assert_eq!(result.values["origin"], "admin");
        assert_eq!(result.values["newest_bytes"], 12);
    }
}

#[test]
fn an_oversized_worker_reply_is_inconclusive() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    fixture_mount_table(root, "");
    let source = Source {
        origin: Origin::File,
        path: root.join("x".repeat(180)).to_str().unwrap().into(),
        mount: false,
        every_secs: Some(3600),
    };
    let results = probe(&fixture_host(root), &vec![source; 2400]);
    assert_eq!(results.len(), 2400);
    for result in results {
        assert_eq!(result.state, State::Unknown);
        assert_eq!(result.detail, "the share probe returned no usable result");
    }
}

// Unprivileged POSIX symlink creation is Unix-only; Windows CI runners lack SeCreateSymbolicLinkPrivilege.
#[cfg(unix)]
#[test]
fn worker_does_not_follow_a_parent_symlink_onto_another_mount() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let share = root.join("share");
    fs::create_dir_all(share.join("backups")).unwrap();
    fs::write(share.join("backups/latest"), b"fixture data").unwrap();
    std::os::unix::fs::symlink(&share, root.join("alias")).unwrap();

    fixture_mount_table(
        root,
        &format!("900 36 0:50 / {} rw - nfs4 srv:/x rw\n", share.display()),
    );

    let source = Source {
        origin: Origin::File,
        path: root.join("alias/backups").to_str().unwrap().into(),
        mount: false,
        every_secs: Some(3600),
    };
    let results = probe(&fixture_host(root), &[source]);
    assert_eq!(results[0].state, State::Unknown, "{}", results[0].detail);
    assert!(results[0].detail.contains("symbolic link"));
}

// Tests Linux openat2(RESOLVE_NO_XDEV) across the real /proc mount boundary.
#[cfg(target_os = "linux")]
#[test]
fn the_kernel_blocks_a_mount_crossing_even_without_a_mount_table_entry() {
    use ragon_node_monitor::host::Host;
    let host = RealHost::new("/".into());
    let tree = host.open_backup_tree("/", "/").unwrap();
    // /proc is a real separate mount. The tree only has its root mount anchor.
    assert!(tree.stat("proc").unwrap().is_none());
    let result = tree.entries("proc");
    assert!(matches!(result, Err(e) if e.raw_os_error() == Some(libc::EXDEV)));
}
