//! The node client's pending-claim recovery, its refusal of damaged or oversized answers, and the
//! service's zone restore after a restart. No socket: a transport calls the request handler.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ragon_names::client::{NodeNames, Transport};
use ragon_names::dns::MemoryZone;
use ragon_names::service::{Config, EXPIRY_SECS, Request, Service};
use ragon_names::store::Store;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const NOW: u64 = 1_800_000_000;
const A1: &str = TARGETS[0];
const A2: &str = TARGETS[1];

fn tmp(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("ragon-names-rec-{label}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[derive(Clone)]
enum Mode {
    Pass,
    /// The request never reaches the service.
    Undelivered,
    /// The service handles it, the answer is lost.
    LostAnswer,
    Canned(u16, String),
}

struct Wire {
    service: String,
    svc: RefCell<Service<MemoryZone>>,
    mode: RefCell<Mode>,
    calls: Cell<usize>,
}

impl Wire {
    fn new() -> (Wire, MemoryZone) {
        let z = MemoryZone::new();
        let svc = Service::new(Config::new("names.test"), Store::in_memory(), z.clone());
        (Wire { service: "https://a.test:443".into(), svc: RefCell::new(svc), mode: RefCell::new(Mode::Pass), calls: Cell::new(0) }, z)
    }
    fn set(&self, m: Mode) {
        *self.mode.borrow_mut() = m;
    }
}

impl Transport for Wire {
    fn service(&self) -> Result<String, String> {
        Ok(self.service.clone())
    }
    fn post(&self, path: &str, body: &str) -> Result<(u16, String), String> {
        self.calls.set(self.calls.get() + 1);
        let mode = self.mode.borrow().clone();
        if let Mode::Canned(s, t) = mode {
            return Ok((s, t));
        }
        if matches!(mode, Mode::Undelivered) {
            return Err("network down".into());
        }
        let req = Request { method: "POST".into(), path: path.into(), body: body.into(), peer: "192.0.2.9".parse().unwrap() };
        let r = self.svc.borrow_mut().handle(&req, NOW);
        if matches!(mode, Mode::LostAnswer) { Err("connection reset".into()) } else { Ok((r.status, r.body)) }
    }
}

fn node<'a>(dir: &PathBuf, w: &'a Wire) -> NodeNames<'a> {
    NodeNames { dir: dir.clone(), transport: w, airgapped_on: false }
}

#[test]
fn a_claim_whose_answer_was_lost_is_recovered_by_the_same_key_and_blocks_other_claims() {
    let (w, z) = Wire::new();
    let dir = tmp("lost");
    let n = node(&dir, &w);
    w.set(Mode::LostAnswer);
    assert!(n.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap_err().contains("connection reset"));
    assert!(n.held().is_none(), "nothing is held until the service answers");
    assert!(dir.join("name.pending.json").exists());
    assert!(z.lookup("alpha").is_some(), "the service did take the claim");

    // Another name, or another address, is refused while the claim is pending; nothing is sent.
    w.set(Mode::Pass);
    let calls = w.calls.get();
    assert!(n.claim_with("beta", A1, NOW, |_| Ok(())).unwrap_err().contains("retry the pending claim"));
    assert!(n.claim_with("alpha", A2, NOW, |_| Ok(())).unwrap_err().contains("retry the pending claim"));
    assert_eq!(w.calls.get(), calls);

    // The retry (a later signed time: the same one is a replay) meets 409 and proves the stored key
    // with an update.
    let out = n.claim_with("ALPHA", A1, NOW + 1, |_| Ok(())).unwrap();
    assert!(out.starts_with("Claimed"), "{out}");
    assert_eq!(n.held().unwrap().name, "alpha");
    assert!(!dir.join("name.pending.json").exists());
    assert_eq!(z.names(), ["alpha"]);
}

#[test]
fn lost_claim_update_and_release_work_in_the_same_second() {
    let (wire, zone) = Wire::new();
    let dir = tmp("same-second");
    let node = node(&dir, &wire);
    wire.set(Mode::LostAnswer);
    assert!(node.claim_with("alpha", A1, NOW, |_| Ok(())).is_err());
    wire.set(Mode::Pass);
    node.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
    node.update(A2, NOW).unwrap();
    node.release(NOW).unwrap();
    assert!(zone.names().is_empty());
}

#[test]
fn a_corrected_clock_can_update_and_release_the_held_name() {
    let (wire, zone) = Wire::new();
    let dir = tmp("corrected-clock");
    let node = node(&dir, &wire);
    node.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
    node.update(A2, NOW).unwrap();

    let error = node.update(A1, NOW + 86_400).unwrap_err();
    assert!(error.contains("400") && error.contains("clock"), "{error}");
    assert_eq!(zone.lookup("alpha").unwrap().0.to_string(), A2);

    let reopened = NodeNames { dir, transport: &wire, airgapped_on: false };
    reopened.update(A1, NOW).unwrap();
    assert_eq!(zone.lookup("alpha").unwrap().0.to_string(), A1);
    reopened.release(NOW).unwrap();
    assert!(zone.names().is_empty());
}

#[test]
fn an_unanswered_request_with_a_future_clock_does_not_pin_the_reservation() {
    let (wire, zone) = Wire::new();
    let dir = tmp("future-reservation");
    let node = node(&dir, &wire);
    node.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
    wire.set(Mode::LostAnswer);
    assert!(node.update(A2, NOW + 86_400).unwrap_err().contains("connection reset"));
    assert_eq!(zone.lookup("alpha").unwrap().0.to_string(), A1);

    wire.set(Mode::Pass);
    node.update(A2, NOW + 1).unwrap();
    node.release(NOW + 1).unwrap();
    assert!(zone.names().is_empty());
}

#[test]
fn a_pending_claim_is_given_up_by_a_release_and_another_name_can_be_claimed() {
    // The service took the claim and the answer was lost: giving it up frees the name there too.
    let (w, z) = Wire::new();
    let dir = tmp("give-up");
    let n = node(&dir, &w);
    w.set(Mode::LostAnswer);
    assert!(n.claim_with("alpha", A1, NOW, |_| Ok(())).is_err());
    assert!(n.release(NOW + 1).unwrap_err().contains("connection reset"));
    assert!(dir.join("name.pending.json").exists(), "kept until the service answers");
    w.set(Mode::Pass);
    let out = n.release(NOW + 2).unwrap();
    assert!(out.contains("Gave up the pending claim for alpha"), "{out}");
    assert!(z.names().is_empty() && !dir.join("name.pending.json").exists());
    n.claim_with("beta", A1, NOW + 2, |_| Ok(())).unwrap();
    assert_eq!(n.held().unwrap().name, "beta");

    // A pending name the rules now refuse, which the service never took (404).
    let dir = tmp("give-up-refused");
    let n = node(&dir, &w);
    w.set(Mode::Undelivered);
    assert!(n.claim_with("gamma", A1, NOW, |_| Ok(())).is_err());
    std::fs::write(dir.join("name.pending.json"), format!(r#"{{"name":"www","address":"{A1}","service":"https://a.test:443"}}"#)).unwrap();
    w.set(Mode::Pass);
    assert!(n.claim_with("www", A1, NOW, |_| Ok(())).is_err(), "the retry is refused by the rules");
    assert!(n.claim_with("delta", A1, NOW, |_| Ok(())).unwrap_err().contains("name release"));
    n.release(NOW + 3).unwrap();
    n.claim_with("delta", A1, NOW + 3, |_| Ok(())).unwrap();

    // A pending name another key holds (403): forgotten here, untouched there.
    let dir = tmp("give-up-taken");
    let n = node(&dir, &w);
    w.set(Mode::Undelivered);
    assert!(n.claim_with("beta", A2, NOW, |_| Ok(())).is_err());
    w.set(Mode::Pass);
    n.release(NOW + 4).unwrap();
    assert!(!dir.join("name.pending.json").exists());
    assert_eq!(z.lookup("beta").unwrap().0.to_string(), A1);
    assert!(n.release(NOW + 5).unwrap_err().contains("holds no name"));
}

/// Two services of their own, one node (#1423).
fn two_services() -> ((Wire, MemoryZone), (Wire, MemoryZone)) {
    let (a, (mut b, bz)) = (Wire::new(), Wire::new());
    b.service = "https://b.test:443".into();
    (a, (b, bz))
}

#[test]
fn a_held_name_is_only_updated_or_released_at_the_service_that_holds_it() {
    let ((a, az), (b, _)) = two_services();
    let dir = tmp("two-held");
    node(&dir, &a).claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
    for err in [node(&dir, &b).release(NOW + 1).unwrap_err(), node(&dir, &b).update(A2, NOW + 1).unwrap_err()] {
        assert!(err.contains("https://a.test:443"), "{err}");
    }
    assert_eq!(b.calls.get(), 0, "the other service is not asked");
    assert_eq!(node(&dir, &a).held().unwrap().name, "alpha", "the record is kept");
    assert!(az.lookup("alpha").is_some());
    node(&dir, &a).update(A2, NOW + 2).unwrap();
    node(&dir, &a).release(NOW + 3).unwrap();
    assert!(az.lookup("alpha").is_none() && node(&dir, &a).held().is_none());
}

#[test]
fn a_pending_claim_is_only_retried_or_given_up_at_the_service_it_was_sent_to() {
    let ((a, az), (b, bz)) = two_services();
    let dir = tmp("two-pending");
    a.set(Mode::LostAnswer);
    assert!(node(&dir, &a).claim_with("alpha", A1, NOW, |_| Ok(())).is_err());
    a.set(Mode::Pass);
    for err in [node(&dir, &b).release(NOW + 1).unwrap_err(), node(&dir, &b).claim_with("alpha", A1, NOW + 1, |_| Ok(())).unwrap_err()] {
        assert!(err.contains("https://a.test:443"), "{err}");
    }
    assert_eq!(b.calls.get(), 0, "the other service is not asked");
    assert!(dir.join("name.pending.json").exists() && az.lookup("alpha").is_some());
    node(&dir, &a).release(NOW + 2).unwrap();
    assert!(az.lookup("alpha").is_none() && !dir.join("name.pending.json").exists());
    node(&dir, &b).claim_with("alpha", A1, NOW + 2, |_| Ok(())).unwrap();
    assert!(bz.lookup("alpha").is_some());
}

#[test]
fn a_record_without_its_service_is_dropped_only_by_the_service_that_has_the_name() {
    let ((a, az), (b, _)) = two_services();
    for (file, label) in [("name.json", "old-held"), ("name.pending.json", "old-pending")] {
        let dir = tmp(label);
        node(&dir, &a).claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
        std::fs::remove_file(dir.join("name.json")).unwrap();
        std::fs::write(dir.join(file), format!(r#"{{"name":"alpha","address":"{A1}"}}"#)).unwrap();
        let err = node(&dir, &b).release(NOW + 1).unwrap_err();
        assert!(err.contains("does not say which service"), "{err}");
        assert!(dir.join(file).exists() && az.lookup("alpha").is_some());
        node(&dir, &a).release(NOW + 2).unwrap();
        assert!(!dir.join(file).exists() && az.lookup("alpha").is_none());
    }
    // An accepted update tells which service it is, and the record then says so.
    let dir = tmp("old-update");
    node(&dir, &a).claim_with("beta", A1, NOW, |_| Ok(())).unwrap();
    std::fs::write(dir.join("name.json"), format!(r#"{{"name":"beta","address":"{A1}"}}"#)).unwrap();
    node(&dir, &a).update(A2, NOW + 1).unwrap();
    assert_eq!(node(&dir, &a).held().unwrap().service.as_deref(), Some("https://a.test:443"));
}

#[test]
fn one_service_has_one_address_however_it_is_written() {
    let same = |a: &str, b: &str| ragon_names::http::service_address(a).unwrap() == ragon_names::http::service_address(b).unwrap();
    let expanded = std::net::Ipv6Addr::LOCALHOST.segments().map(|n| format!("{n:04x}")).join(":");
    assert!(same(&format!("https://[{expanded}]"), &format!("https://[{}]", std::net::Ipv6Addr::LOCALHOST)));
    assert!(same("https://Names.Example", "https://names.example:443/"));
    assert!(!same("https://names.example", "https://names.example:8443"));
    assert!(!same("https://names.example", "https://other.example"));
    assert!(!same("https://127.0.0.1:80", "http://127.0.0.1:80"));
}

#[test]
fn an_undelivered_claim_is_retried_as_a_plain_claim_and_a_refused_one_leaves_no_pending() {
    let (w, z) = Wire::new();
    let dir = tmp("undelivered");
    let n = node(&dir, &w);
    w.set(Mode::Undelivered);
    assert!(n.claim_with("alpha", A1, NOW, |_| Ok(())).is_err());
    assert!(z.lookup("alpha").is_none());
    assert!(dir.join("name.pending.json").exists());
    w.set(Mode::Pass);
    n.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
    assert!(z.lookup("alpha").is_some());

    // A name another key holds is refused (409, no pending before): the next claim is not blocked.
    let other = tmp("undelivered2");
    let m = node(&other, &w);
    let err = m.claim_with("alpha", A2, NOW, |_| Ok(())).unwrap_err();
    assert!(err.contains("409"), "{err}");
    assert!(!other.join("name.pending.json").exists());
    m.claim_with("gamma", A2, NOW, |_| Ok(())).unwrap();
    assert_eq!(m.held().unwrap().name, "gamma");
}

#[test]
fn a_declined_notice_sends_nothing_and_leaves_no_pending() {
    let (w, _) = Wire::new();
    let dir = tmp("notice");
    let n = node(&dir, &w);
    assert_eq!(n.claim_with("alpha", A1, NOW, |_| Err("declined".into())).unwrap_err(), "declined");
    assert_eq!(w.calls.get(), 0);
    assert!(!dir.join("name.pending.json").exists());
    assert!(!dir.join("name-key").exists(), "no key is made before the user saw the notice");
}

#[test]
fn update_needs_a_held_name_and_a_sound_key_and_answers_are_checked() {
    let (w, _) = Wire::new();
    let dir = tmp("answers");
    let n = node(&dir, &w);
    assert!(n.update(A1, NOW).unwrap_err().contains("holds no name"));
    assert_eq!(w.calls.get(), 0);
    n.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();

    w.set(Mode::Canned(200, "x".repeat(70_000)));
    assert!(n.update(A2, NOW).unwrap_err().contains("too large"));
    w.set(Mode::Canned(502, "<html>bad gateway</html>".into()));
    assert!(n.update(A2, NOW).unwrap_err().contains("answered 502 with no reason"));
    w.set(Mode::Canned(200, r#"{"ok":false,"message":"nope"}"#.into()));
    assert!(n.update(A2, NOW).unwrap_err().contains("refused (200): nope"));
    w.set(Mode::Canned(200, r#"{"ok":false}"#.into()));
    assert!(n.update(A2, NOW).unwrap_err().contains("no reason given"));
    assert_eq!(n.held().unwrap().address, A1, "a refused update changes nothing");
    assert!(w.svc.borrow().store.all().all(|r| r.address == A1));

    w.set(Mode::Pass);
    std::fs::write(dir.join("name-key"), "not hex").unwrap();
    assert!(n.update(A2, NOW).unwrap_err().contains("damaged"));
    assert!(n.release(NOW).unwrap_err().contains("damaged"));
    assert!(n.held().is_some());
}

#[test]
fn restore_zone_retires_expired_records_first_and_fails_when_it_cannot() {
    let seed = |zone: MemoryZone| {
        let mut s = Service::new(Config::new("names.test"), Store::in_memory(), zone);
        let post = |s: &mut Service<MemoryZone>, name: &str, k: u8, at: u64| {
            let key = ed25519_dalek::SigningKey::from_bytes(&[k; 32]);
            let body = ragon_names::wire::ClaimRequest {
                name: name.into(),
                address: A1.into(),
                public_key: ragon_names::wire::to_hex(key.verifying_key().as_bytes()),
                ts: at,
                signature: ragon_names::wire::sign(&key, "claim", name, A1, at),
            };
            let r = s.handle(&Request { method: "POST".into(), path: "/v1/claim".into(), body: serde_json::to_string(&body).unwrap(), peer: "192.0.2.5".parse().unwrap() }, at);
            assert_eq!(r.status, 200, "{}", r.body);
        };
        post(&mut s, "old", 1, NOW);
        post(&mut s, "fresh", 2, NOW + EXPIRY_SECS - 10);
        s
    };

    let z = MemoryZone::new();
    let mut s = seed(z.clone());
    let later = NOW + EXPIRY_SECS + 5;
    s.restore_zone(later).unwrap();
    assert_eq!(z.names(), ["fresh"], "the expired name is gone from zone and store");
    assert!(s.store.all().all(|r| r.name == "fresh"));

    // A zone that refuses writes cannot retire the old name: the restore reports it.
    let z2 = MemoryZone::new();
    let mut s2 = seed(z2.clone());
    z2.set_failing(true);
    assert_eq!(s2.restore_zone(later).unwrap_err(), "expired records could not be retired");
    assert!(s2.store.all().any(|r| r.name == "old"), "kept for the next sweep");

    // Nothing expired: the zone is just rebuilt from the store.
    let z3 = MemoryZone::new();
    let mut s3 = seed(z3.clone());
    let fresh_zone = MemoryZone::new();
    s3.zone = fresh_zone.clone();
    s3.restore_zone(NOW + 10).unwrap();
    assert_eq!(fresh_zone.names().len(), 2);
}

// Only a new claim is judged by the reserved list: a name taken before it grew stays usable.
#[test]
fn a_held_name_that_is_now_reserved_still_updates_and_releases() {
    let (w, z) = Wire::new();
    let dir = tmp("held-reserved");
    let n = node(&dir, &w);
    n.claim_with("alpha", A1, NOW, |_| Ok(())).unwrap();
    {
        let mut service = w.svc.borrow_mut();
        let mut record = service.store.remove("alpha").unwrap().unwrap();
        record.name = "myragon".into();
        service.store.put(record).unwrap();
    }
    let held = std::fs::read_to_string(dir.join("name.json")).unwrap();
    std::fs::write(dir.join("name.json"), held.replace("alpha", "myragon")).unwrap();

    assert!(n.update(A2, NOW + 1).unwrap().starts_with("Updated myragon"));
    assert_eq!(w.svc.borrow().store.get("myragon").unwrap().address, A2);
    assert!(n.release(NOW + 2).unwrap().starts_with("Released myragon"));
    assert!(w.svc.borrow().store.is_empty());
    assert_eq!(z.names(), ["alpha"], "the stand-in zone still has only what the claim wrote");
}

#[test]
fn a_pending_claim_for_a_name_that_is_now_reserved_can_still_be_given_up() {
    let (w, _z) = Wire::new();
    let dir = tmp("pending-reserved");
    let n = node(&dir, &w);
    w.set(Mode::Undelivered);
    assert!(n.claim_with("alpha", A1, NOW, |_| Ok(())).is_err());
    let path = dir.join("name.pending.json");
    let pending = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, pending.replace("alpha", "myragon")).unwrap();
    w.set(Mode::Pass);
    assert!(n.release(NOW + 1).unwrap().contains("Gave up the pending claim for myragon"));
    assert!(!path.exists());
}
