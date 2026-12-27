//! The `ragon-names-service` binary: argument errors, the loopback-only listener, a damaged store,
//! and a restart that writes the zone file again from the store.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ed25519_dalek::SigningKey;
use ragon_names::dns::ZoneFile;
use ragon_names::service::{Config, Request, Service};
use ragon_names::store::Store;
use ragon_names::wire::{self, ClaimRequest};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn tmp(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("ragon-names-bin-{label}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ragon-names-service"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[test]
fn an_unknown_argument_prints_usage_and_exits_2() {
    let o = run(&["--bogus"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("usage: ragon-names-service"), "{}", stderr(&o));
}

#[test]
fn zone_and_data_are_both_required() {
    let d = tmp("req");
    let data = d.to_str().unwrap();
    let o = run(&["--zone", "names.test"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("--zone and --data are required"), "{}", stderr(&o));
    let o = run(&["--data", data]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("--zone and --data are required"), "{}", stderr(&o));
    // a flag with no value counts as missing
    let o = run(&["--zone", "names.test", "--data"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn a_data_folder_that_cannot_be_created_exits_1() {
    let d = tmp("nofolder");
    let file = d.join("a-file");
    std::fs::write(&file, "x").unwrap();
    let under = file.join("sub");
    let o = run(&["--zone", "names.test", "--data", under.to_str().unwrap(), "--listen", "127.0.0.1:0"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("cannot create the data folder"), "{}", stderr(&o));
}

#[test]
fn a_damaged_store_stops_the_service_before_it_listens() {
    let d = tmp("damaged");
    std::fs::write(d.join("names.json"), "{ this is not json").unwrap();
    let o = run(&["--zone", "names.test", "--data", d.to_str().unwrap(), "--listen", "127.0.0.1:0"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(!stderr(&o).is_empty());
    assert!(!d.join("zone.inc").exists(), "a damaged store must not leave a zone file");
}

#[test]
fn a_non_loopback_listener_is_refused() {
    let d = tmp("wild");
    let o = run(&["--zone", "names.test", "--data", d.to_str().unwrap(), "--listen", "0.0.0.0:0"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("not a loopback address"), "{}", stderr(&o));
}

#[test]
fn an_unbindable_listen_address_exits_1() {
    let d = tmp("nobind");
    let o = run(&["--zone", "names.test", "--data", d.to_str().unwrap(), "--listen", "not-an-address"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("cannot listen on not-an-address"), "{}", stderr(&o));
}

#[test]
fn a_restart_writes_the_zone_file_again_from_the_store_and_serves() {
    let d = tmp("restart");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let k = SigningKey::from_bytes(&[7u8; 32]);
    let addr = TARGETS[0];
    {
        let mut s = Service::new(Config::new("names.test"), Store::open(d.join("names.json")).unwrap(), ZoneFile::new(d.join("zone.inc")));
        let body = serde_json::to_string(&ClaimRequest {
            name: "alpha".into(),
            address: addr.into(),
            public_key: wire::to_hex(k.verifying_key().as_bytes()),
            ts: now,
            signature: wire::sign(&k, "claim", "alpha", addr, now),
        })
        .unwrap();
        let r = s.handle(&Request { method: "POST".into(), path: "/v1/claim".into(), body, peer: "192.0.2.1".parse().unwrap() }, now);
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let zone = d.join("zone.inc");
    let before = std::fs::read_to_string(&zone).unwrap();
    assert!(before.contains(&format!("alpha 60 IN A {addr}\n")), "{before}");
    std::fs::remove_file(&zone).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ragon-names-service"))
        .args(["--zone", "names.test", "--data", d.to_str().unwrap(), "--listen", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !zone.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let exited = child.try_wait().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(exited.is_none(), "the service must keep running after start: {exited:?}");
    assert_eq!(std::fs::read_to_string(&zone).unwrap(), before);
}
