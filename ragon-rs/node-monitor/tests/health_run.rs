//! `run` with `[features] node_health` on and off: the real loop, with a stand-in for `ssh`, for
//! `systemctl`, so that no service of this machine is touched, and for the pairing's Python program.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const PEER: &str = r#"{"node":{"state":"down"},"items":[{"name":"engine_health","state":"down","detail":"refused"}]}"#;

/// The rest of what systemd says about the web server's unit.
const UNIT: &str =
    "ExecStart={ path=/r/ragon ; argv[]=/r/ragon web serve ; ignore_errors=no ; pid=0 }
DropInPaths=
Wants=
Requires=
Requisite=
BindsTo=
Upholds=
OnFailure=
OnSuccess=
ConsistsOf=
";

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
    prepare(home, switch);
    monitor(home, &[])
}

fn prepare(home: &Path, switch: &str) {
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
             *' start ragon-web.service') : > '{0}/web-runs';;\n\
             *' show --all -p Id,'*' ragon-web.service '*)\n\
             state=failed; [ -e '{0}/web-runs' ] && state=active\n\
             printf 'Id=ragon-web.service\\nLoadState=loaded\\nUnitFileState=enabled\\nActiveState=%s\\n' $state\n\
             echo '{UNIT}FragmentPath={0}/.config/systemd/user/ragon-web.service';;\n\
             esac",
            home.display()
        ),
    );
    let routes = r#"{"peer":{"options":["-p","22"],"user":"u","hosts":["127.0.0.1"]}}"#;
    program(
        &bin.join("routes"),
        &format!(
            "printf '%s\\n' \"$2\" >> '{}'\necho '{routes}'",
            home.join("python.log").display()
        ),
    );
}

/// The monitor's program in this home, with the stand-ins first on its path.
fn command(home: &Path) -> Command {
    let bin = home.join("bin");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-node-monitor"));
    command
        .env("HOME", home)
        .env("PATH", path)
        .env("RAGON_MONITOR_PYTHON", bin.join("routes"))
        .env_remove("NOTIFY_SOCKET")
        .stderr(Stdio::null());
    command
}

fn monitor(home: &Path, more: &[&str]) -> Monitor {
    let child = command(home)
        .args(["run", "--port", "1", "--engine-port", "2"])
        .args(more)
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
    // It judges the peer, whose model server is down, and opens the history.
    let state = status.parent().unwrap();
    wait_for("the peer has no state", || {
        states(&state.join("monitor.sqlite")).is_some_and(|doc| {
            let doc: serde_json::Value = serde_json::from_str(&doc).unwrap();
            doc["health"] == "down" && doc["incident"]["finding"]["topic"] == "model"
        })
    });
    wait_for("no history", || {
        state.join("health-history.sqlite").exists()
    });
}

/// The monitor's store once the monitor has set it up, which its write-ahead log shows. Opened
/// earlier, by the test too, the two can lock each other out of the new file: the monitor then ends.
fn store(db: &Path) -> Option<ragon_node_monitor::store::Store> {
    let log = db.with_extension("sqlite-wal");
    log.exists()
        .then(|| ragon_node_monitor::store::Store::open(db).ok())?
}

/// What the primary has stored about its one peer.
fn states(db: &Path) -> Option<String> {
    let store = store(db)?;
    let mut stmt = store.conn().prepare("SELECT doc FROM health_state").ok()?;
    stmt.query_row([], |row| row.get(0)).ok()
}

/// The record of this node's own repairs cannot be read; the admins still hear of the peer.
#[cfg(target_os = "linux")]
#[test]
fn an_unreadable_repair_record_does_not_silence_the_peers_health() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".local/share/dreamference/monitor/node");
    std::fs::create_dir_all(state.join("repair.json")).unwrap();
    let _monitor = start(home.path(), "true");
    let db = state.join("monitor.sqlite");
    wait_for("no notice", || {
        ragon_node_monitor::store::Store::read_notices(&db, 0)
            .is_ok_and(|batch| batch.notices.iter().any(|n| n.events[0].node == "peer"))
    });
}

#[test]
fn switched_off_it_samples_and_neither_writes_nor_asks() {
    let home = tempfile::tempdir().unwrap();
    let mut monitor = start(home.path(), "false");
    let state = home.path().join(".local/share/dreamference/monitor/node");
    let db = state.join("monitor.sqlite");
    wait_for("no sample", || {
        store(&db).is_some_and(|store| store.sample_count() > 0)
    });
    std::thread::sleep(Duration::from_secs(7));
    assert!(
        monitor.0.try_wait().unwrap().is_none(),
        "the monitor keeps running"
    );
    assert!(!state.join("status.json").exists());
    assert_eq!(states(&db), None, "no state is judged");
    assert!(!state.join("health-history.sqlite").exists());
    assert!(!home.path().join("ssh.log").exists());
    assert!(!state.join("repair.json").exists());
    assert_eq!(restarts(home.path()), "");
}

fn restarts(home: &Path) -> String {
    let log = std::fs::read_to_string(home.join("systemctl.log")).unwrap_or_default();
    log.lines()
        .filter(|line| line.contains("ignore-dependencies"))
        .collect()
}

/// Leaves the state of an earlier run of the monitor that found the web service dead 20 s ago.
#[cfg(target_os = "linux")]
fn web_is_dead(home: &Path) -> std::path::PathBuf {
    use ragon_node_monitor::repair::{Ledger, ServiceKey, ServiceManager, Target, UnitState};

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
        fn stop(&self, _: ServiceKey) -> std::io::Result<()> {
            unreachable!("nothing is stopped here")
        }
    }
    let state = home.join(".local/share/dreamference/monitor/node");
    std::fs::create_dir_all(&state).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    Ledger::new(&state).observe(now - 20, &WebIsDead).unwrap();
    state
}

#[cfg(target_os = "linux")]
#[test]
fn switched_on_it_restarts_the_dead_service_once_and_says_so() {
    use ragon_node_monitor::store::Store;

    let home = tempfile::tempdir().unwrap();
    let state = web_is_dead(home.path());
    let _monitor = start(home.path(), "true");
    let db = state.join("monitor.sqlite");
    wait_for("no notice", || {
        Store::read_notices(&db, 0).is_ok_and(|batch| !batch.notices.is_empty())
    });
    // SAFETY: getuid only returns the caller's user id.
    let uid = unsafe { libc::getuid() };
    assert_eq!(
        restarts(home.path()),
        format!("/run/user/{uid} --user --job-mode=ignore-dependencies start ragon-web.service")
    );
    let status = state.join("status.json");
    wait_for("the snapshot does not say so", || {
        std::fs::read_to_string(&status)
            .is_ok_and(|text| text.contains("running again after 1 of 3 tries"))
    });
    // Admin's local page asks the program and not the snapshot.
    let output = command(home.path())
        .args(["status", "--json", "--port", "1", "--engine-port", "2"])
        .output()
        .unwrap();
    let live: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let items = live["items"].as_array().unwrap();
    let repair = items.iter().find(|item| item["name"] == "repair:web");
    let repair = repair.expect("the live status names the incident");
    assert_eq!(
        repair["detail"],
        "running again after 1 of 3 tries, watched"
    );
}

/// How often the admins were told of this node, in the store that the alerts are read from.
#[cfg(target_os = "linux")]
fn told_of(db: &Path, node: impl Fn(&str) -> bool) -> usize {
    let Ok(batch) = ragon_node_monitor::store::Store::read_notices(db, 0) else {
        return 0;
    };
    let events = batch.notices.iter().flat_map(|notice| &notice.events);
    events.filter(|event| node(&event.node)).count()
}

/// The admins hear of a peer's dead model server also from a sampler with a store of its own.
#[cfg(target_os = "linux")]
#[test]
fn a_peers_incident_is_told_with_another_store() {
    let home = tempfile::tempdir().unwrap();
    prepare(home.path(), "true");
    let other = home.path().join("other/monitor.sqlite");
    let _monitor = monitor(home.path(), &["--db", other.to_str().unwrap()]);
    let state = home.path().join(".local/share/dreamference/monitor/node");
    let ours = state.join("monitor.sqlite");
    wait_for("the peer's incident is not told", || {
        told_of(&ours, |node| node == "peer") == 1
    });
    let doc: serde_json::Value = serde_json::from_str(&states(&ours).unwrap()).unwrap();
    assert_eq!(doc["incident"]["finding"]["topic"], "model");
    assert_eq!(states(&other), None, "one store has the peers' states");
    assert_eq!(told_of(&other, |_| true), 0);
}

/// Without a home there is no switch and nothing to repair; the sampler does not need one.
#[test]
fn without_a_home_the_sampler_runs_on() {
    let home = tempfile::tempdir().unwrap();
    prepare(home.path(), "true");
    let db = home.path().join("other/monitor.sqlite");
    let mut command = command(home.path());
    command.env_remove("HOME").env_remove("USERPROFILE");
    command.args(["run", "--port", "1", "--engine-port", "2", "--db"]);
    let mut monitor = Monitor(command.arg(&db).spawn().unwrap());
    let samples = || store(&db).map_or(0, |store| store.sample_count());
    wait_for("no sample", || samples() > 0);
    let first = samples();
    // The loop looks at its workers once a second.
    std::thread::sleep(Duration::from_secs(12));
    assert!(
        monitor.0.try_wait().unwrap().is_none(),
        "the monitor keeps running"
    );
    assert!(samples() > first);
}

/// Two monitors with stores of their own, on one service manager: one start and one notice.
#[cfg(target_os = "linux")]
#[test]
fn two_monitors_with_other_stores_share_the_tries_and_the_notice() {
    use ragon_node_monitor::repair::{Ledger, ServiceKey};
    use ragon_node_monitor::store::Store;

    let home = tempfile::tempdir().unwrap();
    let state = web_is_dead(home.path());
    prepare(home.path(), "true");
    let dbs = ["a", "b"].map(|name| home.path().join(name).join("monitor.sqlite"));
    let _monitors = dbs
        .each_ref()
        .map(|db| monitor(home.path(), &["--db", db.to_str().unwrap()]));
    let samples = |db: &Path| store(db).is_some_and(|store| store.sample_count() > 0);
    wait_for("both sample", || dbs.iter().all(|db| samples(db)));
    let ours = state.join("monitor.sqlite");
    wait_for("no notice", || told_of(&ours, |node| node != "peer") > 0);
    // A round of each after that.
    std::thread::sleep(Duration::from_secs(12));
    assert_eq!(restarts(home.path()).matches("start ragon-web").count(), 1);
    let record = Ledger::new(&state).view().unwrap();
    assert_eq!(record.open(ServiceKey::Web).unwrap().attempts.len(), 1);
    assert_eq!(told_of(&ours, |node| node != "peer"), 1);
    // Both could judge the peer; one does, so its incident has one start and one notice.
    wait_for("no notice of the peer", || {
        told_of(&ours, |node| node == "peer") > 0
    });
    std::thread::sleep(Duration::from_secs(25));
    assert_eq!(told_of(&ours, |node| node == "peer"), 1);
    for db in &dbs {
        assert!(Store::read_notices(db, 0).unwrap().notices.is_empty());
        assert_eq!(states(db), None);
        assert!(!db.with_file_name("repair.json").exists());
    }
}

/// The program as the primary's watchdog runs it: the state a dead service left, one restart, and
/// nothing with the switch off or for a service that is not the account's.
#[cfg(target_os = "linux")]
#[test]
fn the_watchdog_asks_the_program_and_gets_one_restart() {
    let home = tempfile::tempdir().unwrap();
    web_is_dead(home.path());
    prepare(home.path(), "true");
    let ask = |arguments: &[&str]| {
        let output = command(home.path())
            .arg("watchdog-repair")
            .args(arguments)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        (output.status.code().unwrap(), text.trim().to_owned())
    };
    let says = |word: &str| (0, word.to_owned());
    assert_eq!(ask(&["web"]), says("free"));
    assert_eq!(ask(&["web", "--restart", "w-1"]), says("refused"));
    assert_eq!(restarts(home.path()), "");
    let config = home.path().join(".config/dreamference/config.toml");
    std::fs::write(config, "[features]\nprimary_watchdog = true\n").unwrap();
    assert_eq!(ask(&["web", "--restart", "w-1"]), says("submitted"));
    assert_eq!(ask(&["web", "--restart", "w-1"]), says("submitted"));
    assert_eq!(restarts(home.path()).matches(" start ").count(), 1);
    assert_eq!(ask(&["web"]), says("passing"));
    for wrong in [
        &["signal"][..],
        &["ragon-web.service"],
        &["web", "--restart", "a b"],
        &["web", "--restart"],
        &[],
    ] {
        assert_eq!(ask(wrong).0, 2, "{wrong:?}");
    }
}

/// How often the monitor in this home has had the older pairings checked.
fn checks(home: &Path) -> usize {
    let log = std::fs::read_to_string(home.join("python.log")).unwrap_or_default();
    log.matches("check_older_pairings").count()
}

fn samples(home: &Path) -> bool {
    let db = home.join(".local/share/dreamference/monitor/node/monitor.sqlite");
    store(&db).is_some_and(|store| store.sample_count() > 0)
}

/// #1871: a primary without the door has its older pairings checked by the monitor, once per start.
#[test]
fn each_start_on_a_primary_has_the_older_pairings_checked_once() {
    let home = tempfile::tempdir().unwrap();
    prepare(home.path(), "false");
    for start in 1..=2 {
        let _monitor = monitor(home.path(), &[]);
        wait_for("no check", || checks(home.path()) == start);
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(checks(home.path()), start);
    }
}

#[test]
fn no_check_is_started_on_a_node_or_without_an_older_pairing() {
    let node = tempfile::tempdir().unwrap();
    prepare(node.path(), "true");
    let advert = r#"{"primary":"22222222-2222-4222-8222-222222222222"}"#;
    std::fs::write(
        node.path().join(".config/dreamference/node-advertise.json"),
        advert,
    )
    .unwrap();
    let mut homes = vec![node];
    for more in [
        r#""membership":"m""#,
        r#""old_way":false"#,
        r#""checked_after_upgrade":true"#,
        r#""unconfirmed":true"#,
    ] {
        let home = tempfile::tempdir().unwrap();
        prepare(home.path(), "true");
        std::fs::write(
            home.path().join(".config/dreamference/nodes/peer.json"),
            format!(r#"{{"node":"peer","name":"p","user":"u",{more}}}"#),
        )
        .unwrap();
        homes.push(home);
    }
    let _monitors: Vec<Monitor> = homes.iter().map(|home| monitor(home.path(), &[])).collect();
    wait_for("not all sample", || {
        homes.iter().all(|home| samples(home.path()))
    });
    std::thread::sleep(Duration::from_secs(3));
    for home in &homes {
        assert_eq!(checks(home.path()), 0);
    }
}
