//! Error paths and restart behaviour of the name service and the node commands that the PW4 tests
//! do not reach: zone restore after a restart, refused updates leaving local state alone, damaged
//! key files, argument parsing and the service address checks.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ragon_names::client::{self, HttpTransport, NodeNames, Transport};
use ragon_names::dns::MemoryZone;
use ragon_names::service::{Config, EXPIRY_SECS, Service};
use ragon_names::store::{Record, Store};
use std::cell::RefCell;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const NOW: u64 = 1_800_000_000;
const A1: &str = TARGETS[0];
const A2: &str = TARGETS[1];

fn tmp(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("ragon-names-gap2-{label}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn rec(name: &str, address: &str, updated: u64) -> Record {
    Record { name: name.into(), address: address.into(), public_key: "ab".repeat(32), updated }
}

#[test]
fn a_restart_retires_expired_names_and_rewrites_the_zone_from_the_store() {
    let file = tmp("restore").join("store.json");
    let mut store = Store::open(file.clone()).unwrap();
    store.put(rec("old", A1, NOW)).unwrap();
    store.put(rec("fresh", A2, NOW + 10)).unwrap();
    drop(store);

    // New process: an empty zone and the store read back from disk.
    let zone = MemoryZone::new();
    let mut svc = Service::new(Config::new("names.test"), Store::open(file.clone()).unwrap(), zone.clone());
    svc.restore_zone(NOW + EXPIRY_SECS).unwrap();
    assert_eq!(zone.lookup("old"), None, "an expired name is not served again");
    assert_eq!(zone.lookup("fresh").unwrap().0, A2.parse::<IpAddr>().unwrap());
    assert!(Store::open(file).unwrap().get("old").is_none(), "the retirement is persisted");
}

#[test]
fn a_restore_that_cannot_retire_an_expired_name_fails_and_serves_nothing() {
    let zone = MemoryZone::new();
    let mut store = Store::in_memory();
    store.put(rec("old", A1, NOW)).unwrap();
    store.put(rec("fresh", A2, NOW + EXPIRY_SECS)).unwrap();
    let mut svc = Service::new(Config::new("names.test"), store, zone.clone());
    zone.set_failing(true);
    let err = svc.restore_zone(NOW + EXPIRY_SECS).unwrap_err();
    assert!(err.contains("could not be retired"), "{err}");
    assert!(svc.store.get("old").is_some(), "a failed removal keeps the record for the next sweep");
    zone.set_failing(false);
    svc.restore_zone(NOW + EXPIRY_SECS).unwrap();
    assert!(svc.store.get("old").is_none());
    assert!(zone.lookup("fresh").is_some());
}

#[test]
fn a_stored_address_that_is_not_an_address_stops_the_reconcile() {
    let zone = MemoryZone::new();
    let mut store = Store::in_memory();
    store.put(rec("broken", "not-an-ip", NOW)).unwrap();
    let mut svc = Service::new(Config::new("names.test"), store, zone.clone());
    let err = svc.reconcile().unwrap_err();
    assert!(err.contains("broken") && err.contains("not an address"), "{err}");
    assert_eq!(zone.lookup("broken"), None);
}

/// Answers every call from a script and records the paths.
struct Script {
    answers: RefCell<Vec<Result<(u16, String), String>>>,
    paths: RefCell<Vec<String>>,
}
impl Script {
    fn new(answers: Vec<Result<(u16, String), String>>) -> Script {
        Script { answers: RefCell::new(answers.into_iter().rev().collect()), paths: RefCell::new(vec![]) }
    }
    fn calls(&self) -> usize {
        self.paths.borrow().len()
    }
}
impl Transport for Script {
    fn service(&self) -> Result<String, String> {
        Ok("https://names.test:443".into())
    }
    fn post(&self, path: &str, _body: &str) -> Result<(u16, String), String> {
        self.paths.borrow_mut().push(path.to_string());
        self.answers.borrow_mut().pop().expect("an unexpected extra call")
    }
}

fn ok() -> Result<(u16, String), String> {
    Ok((200, r#"{"ok":true,"fqdn":"box.names.test"}"#.into()))
}
fn refused(status: u16) -> Result<(u16, String), String> {
    Ok((status, r#"{"ok":false,"error":"x","message":"the service says no"}"#.into()))
}

fn holder(t: &Script) -> NodeNames<'_> {
    let n = NodeNames { dir: tmp("node"), transport: t, airgapped_on: false };
    n.claim_with("box", A1, NOW, |_| Ok(())).unwrap();
    n
}

#[test]
fn a_refused_update_or_release_leaves_the_held_name_as_it_was() {
    let t = Script::new(vec![ok(), refused(403), refused(500), Ok((502, "<html>bad gateway".into())), Ok((200, r#"{"ok":false,"message":"later"}"#.into())), Err("cannot reach the name service: down".into())]);
    let n = holder(&t);
    let before = n.held().unwrap();
    // The reservation advances even on an ambiguous reply. The holding itself stays intact.
    let reserved = |ts| client::Held { last_signed: Some(ts), ..before.clone() };

    let e = n.update(A2, NOW + 1).unwrap_err();
    assert!(e.contains("refused (403)") && e.contains("the service says no"), "{e}");
    assert_eq!(n.held().unwrap(), reserved(NOW + 1), "a refused update keeps the old address");

    let e = n.release(NOW + 2).unwrap_err();
    assert!(e.contains("refused (500)"), "{e}");
    assert_eq!(n.held().unwrap(), reserved(NOW + 2), "a refused release keeps the name");

    let e = n.release(NOW + 3).unwrap_err();
    assert!(e.contains("answered 502 with no reason"), "{e}");
    let e = n.update(A2, NOW + 4).unwrap_err();
    assert!(e.contains("later"), "status 200 with ok:false is a refusal: {e}");
    let e = n.release(NOW + 5).unwrap_err();
    assert!(e.contains("cannot reach"), "{e}");
    assert_eq!(n.held().unwrap(), reserved(NOW + 5));
}

#[test]
fn an_oversized_answer_is_not_trusted_as_success() {
    let big = format!(r#"{{"ok":true,"pad":"{}"}}"#, "a".repeat(64 * 1024));
    let t = Script::new(vec![ok(), Ok((200, big))]);
    let n = holder(&t);
    let e = n.update(A2, NOW + 1).unwrap_err();
    assert!(e.contains("too large"), "{e}");
    assert_eq!(n.held().unwrap().address, A1);
}

#[test]
fn a_damaged_or_missing_key_stops_update_and_release_before_any_call() {
    let t = Script::new(vec![ok()]);
    let n = holder(&t);
    let key = n.dir.join("name-key");
    for bad in ["zz", "abcd", ""] {
        std::fs::write(&key, bad).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(n.update(A2, NOW + 1).unwrap_err().contains("damaged"), "{bad:?}");
        assert!(n.release(NOW + 2).unwrap_err().contains("damaged"), "{bad:?}");
    }
    std::fs::remove_file(&key).unwrap();
    assert!(n.update(A2, NOW + 3).is_err());
    assert!(n.release(NOW + 4).is_err());
    assert_eq!(t.calls(), 1, "only the claim reached the service");
    assert_eq!(n.held().unwrap().address, A1);
}

#[test]
fn a_first_claim_the_service_refuses_can_be_followed_by_another_name_but_a_lost_reply_cannot() {
    let t = Script::new(vec![refused(400), ok(), Err("cannot reach the name service: down".into())]);
    let n = NodeNames { dir: tmp("retry"), transport: &t, airgapped_on: false };
    assert!(n.claim_with("one", A1, NOW, |_| Ok(())).unwrap_err().contains("refused (400)"));
    assert!(!n.dir.join("name.pending.json").exists(), "a 4xx refusal drops the pending claim");
    n.claim_with("two", A1, NOW + 1, |_| Ok(())).unwrap();
    assert_eq!(n.held().unwrap().name, "two");

    let n2 = NodeNames { dir: tmp("lost"), transport: &t, airgapped_on: false };
    assert!(n2.claim_with("three", A1, NOW + 2, |_| Ok(())).unwrap_err().contains("cannot reach"));
    assert!(n2.dir.join("name.pending.json").exists(), "a lost reply keeps the pending claim");
    let e = n2.claim_with("four", A1, NOW + 3, |_| Ok(())).unwrap_err();
    assert!(e.contains("retry the pending claim"), "{e}");
    assert_eq!(t.calls(), 3, "the refused second name made no call");
}

#[test]
fn a_notice_that_fails_stops_the_claim_before_any_state_or_call() {
    let t = Script::new(vec![]);
    let n = NodeNames { dir: tmp("notice"), transport: &t, airgapped_on: false };
    let e = n.claim_with("box", A1, NOW, |_| Err("stdout closed".into())).unwrap_err();
    assert!(e.contains("stdout closed"));
    assert_eq!(t.calls(), 0);
    assert!(!n.dir.join("name-key").exists() && !n.dir.join("name.pending.json").exists());
}

#[test]
fn the_command_line_reports_missing_arguments_and_bad_addresses() {
    let t = Script::new(vec![]);
    let n = NodeNames { dir: tmp("cli"), transport: &t, airgapped_on: false };
    let s = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(client::run(&s(&["update", "--address"]), &n, NOW).unwrap_err().contains("needs a value"));
    assert!(client::run(&s(&["update"]), &n, NOW).unwrap_err().contains("--address"));
    assert!(client::run(&s(&["claim", "--address", A1]), &n, NOW).unwrap_err().contains("usage"));
    assert!(client::run(&s(&[]), &n, NOW).unwrap_err().contains("usage"));
    assert!(client::run(&s(&["update", "--address", "10.0.0.1"]), &n, NOW).is_err(), "a private address is refused");
    assert!(client::run(&s(&["release"]), &n, NOW).unwrap_err().contains("holds no name"));
    assert_eq!(t.calls(), 0);
}

#[test]
fn the_service_address_must_name_a_scheme_and_be_reachable() {
    let t = |b: &str| HttpTransport { base: b.into() };
    assert!(t("names.example:80").post("/v1/claim", "{}").unwrap_err().contains("must start with https://"));
    assert!(t("ftp://names.example").post("/v1/claim", "{}").unwrap_err().contains("must start with https://"));
    // Port 1: no test beside this one can be given it, so the connection is refused.
    let e = t("http://127.0.0.1:1/").post("/v1/claim", "{}").unwrap_err();
    assert!(e.contains("cannot reach the name service"), "{e}");
}
