//! `disable` and `forget` under another `CODEX_HOME` while the owner's `enable` writes the sync unit
//! (tracker #6484): the unit appears and goes during the command, and stays the owner's throughout.
//! `systemctl` is a stand-in on `PATH` that records its argv.
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ragon_sync::cli::{Environment, run_cli};

#[tokio::test]
async fn a_unit_that_appears_during_a_command_from_another_home_is_left_alone() {
    let root = std::env::temp_dir().join(format!("ragon-sync-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bin, home, other) = (root.join("bin"), root.join("home"), root.join("other"));
    let units = home.join(".config/systemd/user");
    for dir in [&bin, &units, &other] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let calls = root.join("systemctl-calls");
    let systemctl = bin.join("systemctl");
    std::fs::write(&systemctl, format!("#!/bin/sh\necho \"$*\" >> '{}'\n", calls.display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&systemctl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    // SAFETY: the only test of this binary, before it starts a thread of its own.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("PATH", path);
    }

    let unit: PathBuf = units.join("ragon-sync.service");
    let done = Arc::new(AtomicBool::new(false));
    let owner = std::thread::spawn({
        let (unit, done) = (unit.clone(), done.clone());
        move || {
            while !done.load(Ordering::Relaxed) {
                let _ = std::fs::write(&unit, "main account's unit");
                let _ = std::fs::remove_file(&unit);
            }
        }
    });
    for round in 0..20_000 {
        let command = if round % 2 == 0 { "disable" } else { "forget" };
        let environment = Environment {
            codex_home: other.clone(),
            home: home.clone(),
            ragon: PathBuf::from("/nonexistent/ragon"),
            is_node: true,
            resolve_node: Arc::new(|port| Ok(ragon_sync::client::HubEndpoint::loopback(port))),
        };
        assert_eq!(run_cli(&[command.to_string()], environment).await, 0);
        if calls.exists() {
            break;
        }
    }
    done.store(true, Ordering::Relaxed);
    owner.join().unwrap();
    let asked = std::fs::read_to_string(&calls).unwrap_or_default();
    assert_eq!(asked, "", "another home's command reached the owner's service");
    let _ = std::fs::remove_dir_all(&root);
}
