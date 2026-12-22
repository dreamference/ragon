//! `run` with `[features] node_health` on and off: the real loop, with a stand-in for `ssh`, for
//! `systemctl`, so that no service of this machine is touched, and for the pairing's Python program.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PEER: &str = r#"{"node":{"state":"ok"},"items":[]}"#;

struct Monitor(Child);

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn program(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Starts the monitor in its own home, paired with one node.
fn start(home: &Path, switch: &str) -> Monitor {
    let config = home.join(".config/dreamference");
    std::fs::create_dir_all(config.join("nodes")).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!("[features]\nnode_health = {switch}\n"),
    )
    .unwrap();
    std::fs::write(
        config.join("nodes/peer.json"),
        r#"{"node":"peer","name":"p","user":"u"}"#,
    )
    .unwrap();
    let bin = home.join("bin");
    std::fs::create_dir(&bin).unwrap();
    program(
        &bin.join("ssh"),
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\necho '{PEER}'",
            home.join("ssh.log").display()
        ),
    );
    // The web service is dead until it is restarted; every other unit is not installed.
    program(
        &bin.join("systemctl"),
        &format!(
            "echo \"$XDG_RUNTIME_DIR $*\" >> '{0}/systemctl.log'\n\
             case \"$*\" in\n\
             *' restart ragon-web.service') : > '{0}/web-runs';;\n\
             *' show -p Id,'*' ragon-web.service '*)\n\
             state=failed; [ -e '{0}/web-runs' ] && state=active\n\
             printf 'Id=ragon-web.service\\nLoadState=loaded\\nUnitFileState=enabled\\nActiveState=%s\\n' $state;;\n\
             esac",
            home.display()
        ),
    );
    let routes = r#"{"peer":{"options":["-p","22"],"user":"u","hosts":["127.0.0.1"]}}"#;
    program(&bin.join("routes"), &format!("echo '{routes}'"));
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let child = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"))
        .args(["run", "--port", "1", "--engine-port", "2"])
        .env("HOME", home)
        .env("PATH", path)
        .env("RAGON_MONITOR_PYTHON", bin.join("routes"))
        .env_remove("NOTIFY_SOCKET")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    Monitor(child)
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn switched_on_it_writes_the_snapshot_and_asks_the_peer() {
    let home = tempfile::tempdir().unwrap();
    let _monitor = start(home.path(), "true");
    let status = home
        .path()
        .join(".local/share/dreamference/monitor/node/status.json");
    wait_for("no snapshot", || status.exists());
    let snapshot =
        ragon_node_monitor::health::Snapshot::parse(&std::fs::read_to_string(&status).unwrap())
            .unwrap();
    assert_eq!(snapshot.version, 1);
    let log = home.path().join("ssh.log");
    wait_for("no pull", || {
        std::fs::read_to_string(&log).is_ok_and(|text| text.ends_with('\n'))
    });
    let line = std::fs::read_to_string(&log).unwrap();
    assert!(
        line.lines()
            .all(|l| l.ends_with(" -p 22 -- u@127.0.0.1 monitor-status")),
        "{line}"
    );
}

#[test]
fn switched_off_it_samples_and_neither_writes_nor_asks() {
    let home = tempfile::tempdir().unwrap();
    let mut monitor = start(home.path(), "false");
    let state = home.path().join(".local/share/dreamference/monitor/node");
    let db = state.join("monitor.sqlite");
    wait_for("no sample", || {
        db.exists()
            && ragon_node_monitor::store::Store::open(&db)
                .is_ok_and(|store| store.sample_count() > 0)
    });
    std::thread::sleep(Duration::from_secs(7));
    assert!(
        monitor.0.try_wait().unwrap().is_none(),
        "the monitor keeps running"
    );
    assert!(!state.join("status.json").exists());
    assert!(!home.path().join("ssh.log").exists());
    assert!(!state.join("repair.json").exists());
    assert_eq!(restarts(home.path()), "");
}

fn restarts(home: &Path) -> String {
    let log = std::fs::read_to_string(home.join("systemctl.log")).unwrap_or_default();
    log.lines()
        .filter(|line| line.contains("restart"))
        .collect()
}

/// A dead web service whose incident an earlier run of the monitor opened.
#[cfg(target_os = "linux")]
#[test]
fn switched_on_it_restarts_the_dead_service_once_and_says_so() {
    use ragon_node_monitor::repair::{Ledger, ServiceKey, ServiceManager, Target, UnitState};
    use ragon_node_monitor::store::Store;

    struct WebIsDead;
    impl ServiceManager for WebIsDead {
        fn states(&self) -> Vec<(Target, UnitState)> {
            vec![(
                Target::Service(ServiceKey::Web),
                self.state(ServiceKey::Web),
            )]
        }
        fn state(&self, _: ServiceKey) -> UnitState {
            UnitState::Failed { unrepairable: None }
        }
        fn restart(&self, _: ServiceKey) -> std::io::Result<()> {
            unreachable!("only the monitor restarts here")
        }
    }
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".local/share/dreamference/monitor/node");
    std::fs::create_dir_all(&state).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    Ledger::new(&state).observe(now - 20, &WebIsDead).unwrap();
    let _monitor = start(home.path(), "true");
    let db = state.join("monitor.sqlite");
    wait_for("no notice", || {
        Store::read_notices(&db, 0).is_ok_and(|batch| !batch.notices.is_empty())
    });
    // SAFETY: getuid only returns the caller's user id.
    let uid = unsafe { libc::getuid() };
    assert_eq!(
        restarts(home.path()),
        format!("/run/user/{uid} --user --job-mode=ignore-dependencies restart ragon-web.service")
    );
    let status = state.join("status.json");
    wait_for("the snapshot does not say so", || {
        std::fs::read_to_string(&status)
            .is_ok_and(|text| text.contains("running again after 1 of 3 tries"))
    });
}
