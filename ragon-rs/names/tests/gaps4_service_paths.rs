//! Service paths that the earlier tests leave out: a failing store write rolls the zone back, the
//! restart paths (`restore_zone`, `reconcile`) on bad or expired state, GET on a non-health route,
//! the busy answer at the subject cap, and an update with a bad address.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ed25519_dalek::SigningKey;
use ragon_names::dns::{DnsZone, MemoryZone};
use ragon_names::service::{Config, EXPIRY_SECS, Request, Response, Service};
use ragon_names::store::{Record, Store};
use ragon_names::wire::{self, ClaimRequest, ReleaseRequest, UpdateRequest};
use std::net::IpAddr;
use std::path::PathBuf;

const NOW: u64 = 1_800_000_000;
const A1: &str = TARGETS[0];
const A2: &str = TARGETS[1];

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
fn pk(k: &SigningKey) -> String {
    wire::to_hex(k.verifying_key().as_bytes())
}
fn peer(n: u8) -> IpAddr {
    format!("192.0.2.{n}").parse().unwrap()
}
fn dir(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("names-gap4-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}
fn post<Z: DnsZone>(s: &mut Service<Z>, from: u8, path: &str, body: impl serde::Serialize, now: u64) -> Response {
    s.handle(&Request { method: "POST".into(), path: path.into(), body: serde_json::to_string(&body).unwrap(), peer: peer(from) }, now)
}
fn claim_req(k: &SigningKey, name: &str, addr: &str, ts: u64) -> ClaimRequest {
    ClaimRequest { name: name.into(), address: addr.into(), public_key: pk(k), ts, signature: wire::sign(k, "claim", name, addr, ts) }
}
fn upd_req(k: &SigningKey, name: &str, addr: &str, ts: u64) -> UpdateRequest {
    UpdateRequest { name: name.into(), address: addr.into(), ts, signature: wire::sign(k, "update", name, addr, ts) }
}
fn rel_req(k: &SigningKey, name: &str, ts: u64) -> ReleaseRequest {
    ReleaseRequest { name: name.into(), ts, signature: wire::sign(k, "release", name, "", ts) }
}
fn code(r: &Response) -> String {
    serde_json::from_str::<serde_json::Value>(&r.body).unwrap()["error"].as_str().unwrap_or("").to_string()
}

/// A service on a file store; removing the returned directory makes every later store write fail.
fn file_service(label: &str) -> (Service<MemoryZone>, MemoryZone, PathBuf) {
    let d = dir(label);
    let z = MemoryZone::new();
    let store = Store::open(d.join("store").join("names.json")).unwrap();
    std::fs::create_dir_all(d.join("store")).unwrap();
    (Service::new(Config::new("names.test"), store, z.clone()), z, d.join("store"))
}

#[test]
fn a_store_failure_on_claim_takes_the_zone_record_back() {
    let (mut s, z, store_dir) = file_service("claim");
    std::fs::remove_dir_all(&store_dir).unwrap();
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (503, "store"));
    assert!(z.lookup("alpha").is_none(), "the zone record must be removed again");
    assert!(s.store.is_empty());
}

#[test]
fn a_store_failure_on_update_and_release_restores_the_old_zone_record() {
    let (mut s, z, store_dir) = file_service("updrel");
    let k = key(1);
    std::fs::create_dir_all(&store_dir).unwrap();
    assert_eq!(post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW).status, 200);
    std::fs::remove_dir_all(&store_dir).unwrap();
    let r = post(&mut s, 1, "/v1/update", upd_req(&k, "alpha", A2, NOW + 5), NOW + 5);
    assert_eq!((r.status, code(&r).as_str()), (503, "store"));
    assert_eq!(z.lookup("alpha").unwrap().0, A1.parse::<IpAddr>().unwrap());
    assert_eq!(s.store.get("alpha").unwrap().address, A1);
    let r = post(&mut s, 1, "/v1/release", rel_req(&k, "alpha", NOW + 6), NOW + 6);
    assert_eq!((r.status, code(&r).as_str()), (503, "store"));
    assert_eq!(z.lookup("alpha").unwrap().0, A1.parse::<IpAddr>().unwrap(), "the zone record comes back");
    assert!(s.store.get("alpha").is_some());
}

fn rec(name: &str, address: &str, updated: u64) -> Record {
    Record { name: name.into(), address: address.into(), public_key: pk(&key(1)), updated }
}

#[test]
fn reconcile_refuses_a_stored_address_that_is_not_an_address() {
    let z = MemoryZone::new();
    let mut store = Store::in_memory();
    store.put(rec("alpha", "not-an-ip", NOW)).unwrap();
    let mut s = Service::new(Config::new("names.test"), store, z.clone());
    let e = s.reconcile().unwrap_err();
    assert!(e.contains("alpha") && e.contains("not an address"), "{e}");
    assert!(z.names().is_empty());
}

#[test]
fn restore_zone_retires_expired_records_then_rebuilds_the_rest() {
    let z = MemoryZone::new();
    let mut store = Store::in_memory();
    store.put(rec("old", A1, NOW)).unwrap();
    store.put(rec("fresh", A2, NOW + EXPIRY_SECS)).unwrap();
    let mut s = Service::new(Config::new("names.test"), store, z.clone());
    s.restore_zone(NOW + EXPIRY_SECS).unwrap();
    assert!(s.store.get("old").is_none());
    assert_eq!(z.names(), ["fresh"]);
}

#[test]
fn restore_zone_fails_when_an_expired_record_cannot_be_retired() {
    let z = MemoryZone::new();
    let mut store = Store::in_memory();
    store.put(rec("old", A1, NOW)).unwrap();
    let mut s = Service::new(Config::new("names.test"), store, z.clone());
    z.set_failing(true);
    let e = s.restore_zone(NOW + EXPIRY_SECS).unwrap_err();
    assert!(e.contains("expired"), "{e}");
    assert!(s.store.get("old").is_some(), "a name whose zone removal failed stays");
    z.set_failing(false);
    s.restore_zone(NOW + EXPIRY_SECS + 1).unwrap();
    assert!(s.store.is_empty());
}

#[test]
fn get_on_another_route_is_refused_as_a_method_error_and_counts_against_the_address() {
    let mut s = Service::new(Config::new("names.test"), Store::in_memory(), MemoryZone::new());
    let get = |s: &mut Service<MemoryZone>, p: &str| {
        s.handle(&Request { method: "GET".into(), path: p.into(), body: String::new(), peer: peer(1) }, NOW)
    };
    let r = get(&mut s, "/v1/claim");
    assert_eq!((r.status, code(&r).as_str()), (405, "method"));
    assert_eq!(get(&mut s, "/v1/health").status, 200);
    s.cfg.limits.addr_failures_per_day = 1;
    assert_eq!(get(&mut s, "/v1/health").status, 429, "the refusal counted as an address failure");
}

#[test]
fn at_the_subject_cap_a_post_is_busy_and_health_still_answers() {
    let mut cfg = Config::new("names.test");
    cfg.limits.max_subjects = 1; // the one slot is kept for request logs
    let mut s = Service::new(cfg, Store::in_memory(), MemoryZone::new());
    for n in [1, 2, 1] {
        assert_eq!(s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(n) }, NOW).status, 200);
        assert_eq!(s.counter_subjects(), 1);
    }
    let r = post(&mut s, 2, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (503, "busy"));
    assert!(s.store.is_empty());
}

#[test]
fn an_update_to_a_private_address_is_refused_and_leaves_the_record() {
    let mut s = Service::new(Config::new("names.test"), Store::in_memory(), MemoryZone::new());
    let k = key(1);
    assert_eq!(post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW).status, 200);
    let r = post(&mut s, 1, "/v1/update", upd_req(&k, "alpha", "10.0.0.1", NOW + 5), NOW + 5);
    assert_eq!((r.status, code(&r).as_str()), (422, "bad_address"));
    assert_eq!(s.store.get("alpha").unwrap().address, A1);
    assert_eq!(s.store.get("alpha").unwrap().updated, NOW);
}
