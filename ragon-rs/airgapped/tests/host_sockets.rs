//! The host control sockets a sandboxed command at `on` is denied, found under a made-up root,
//! runtime folder and home: every name on the lists by its literal path, so a misspelt one leaves a socket
//! reachable and fails here.

#![cfg(unix)]

use ragon_airgapped::*;
use std::path::{Path, PathBuf};

fn base(name: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("airgapped-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::canonicalize(&base).unwrap()
}

fn file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "").unwrap();
}

#[test]
fn every_listed_socket_is_found_by_its_own_path() {
    let base = base("sockets");
    let (root, runtime, home) = (base.join("root"), base.join("runtime"), base.join("home"));
    let files = [
        "run/docker.sock",
        "run/containerd/containerd.sock",
        "run/dbus/system_bus_socket",
        "var/run/dbus/system_bus_socket",
        "run/snapd.socket",
        "run/snapd-snap.socket",
        // #3563: the overlay network's daemon.
        "run/netbird.sock",
        "var/run/netbird.sock",
    ];
    for path in files {
        file(&root.join(path));
    }
    std::fs::create_dir_all(root.join("run/podman")).unwrap();
    file(&runtime.join("bus"));
    file(&runtime.join("docker.sock"));
    let folders = ["systemd", "docker", "podman", "containerd", "ragon"];
    for name in folders {
        std::fs::create_dir_all(runtime.join(name)).unwrap();
    }
    let gate = home.join(".local/state/dreamference/model-gate/runtime");
    file(&gate.join("app-server.sock"));
    // Tracker #2409: the front door's web socket folder is masked as well.
    let door = home.join(".local/state/dreamference/door");
    file(&door.join("web.sock"));
    let mut expected: Vec<PathBuf> = files
        .iter()
        .chain(&["run/podman"])
        .map(|path| root.join(path))
        .chain(
            ["bus", "docker.sock"]
                .iter()
                .chain(&folders)
                .map(|name| runtime.join(name)),
        )
        .chain([gate, door])
        .collect();
    expected.sort();
    assert_eq!(host_sockets_in(&root, Some(&runtime), Some(&home)), expected);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_folder_this_user_cannot_open_is_not_a_socket() {
    use std::os::unix::fs::PermissionsExt;
    let base = base("closed");
    let podman = base.join("run/podman");
    std::fs::create_dir_all(&podman).unwrap();
    std::fs::set_permissions(&podman, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&podman).is_ok() {
        eprintln!("skipped: this user opens any folder");
    } else {
        assert_eq!(host_sockets_in(&base, None, None), Vec::<PathBuf>::new());
    }
    std::fs::set_permissions(&podman, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_dir_all(&base);
}
