//! Acceptance row PW4 (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md §15): a name is claimed, updated and
//! released against a stand-in DNS; a reserved or malformed name is refused; the service stores
//! nothing beyond PW-15 (a test reads its store); a claim without the key is refused.

#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ed25519_dalek::SigningKey;
use ragon_names::client::{self, AIRGAPPED_REFUSAL, HttpTransport, NodeNames, PUBLIC_NOTICE, Transport};
use ragon_names::dns::{DnsZone, MemoryZone, ZoneFile};
use ragon_names::service::{Config, EXPIRY_SECS, Request, Response, Service};
use ragon_names::store::Store;
use ragon_names::wire::{self, ClaimRequest, ReleaseRequest, UpdateRequest};
use std::cell::Cell;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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
fn tmp(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("ragon-names-{label}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}
fn setup() -> (Service<MemoryZone>, MemoryZone) {
    let z = MemoryZone::new();
    (Service::new(Config::new("names.test"), Store::in_memory(), z.clone()), z)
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

#[test]
fn a_name_is_claimed_updated_and_released_against_the_stand_in_dns() {
    let (mut s, z) = setup();
    let k = key(1);
    let r = post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW);
    assert_eq!(r.status, 200, "{}", r.body);
    let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["fqdn"], "alpha.names.test");
    assert_eq!(z.lookup("alpha"), Some((A1.parse().unwrap(), 60)), "short lifetime");

    let r = post(&mut s, 1, "/v1/update", upd_req(&k, "alpha", A2, NOW + 10), NOW + 10);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(z.lookup("alpha").unwrap().0, A2.parse::<IpAddr>().unwrap());
    assert_eq!(s.store.get("alpha").unwrap().address, A2);

    let r = post(&mut s, 1, "/v1/release", rel_req(&k, "alpha", NOW + 20), NOW + 20);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(z.lookup("alpha"), None);
    assert!(s.store.is_empty());
    // The name is free again.
    assert_eq!(post(&mut s, 2, "/v1/claim", claim_req(&key(2), "alpha", A1, NOW + 30), NOW + 30).status, 200);
}

#[test]
fn reserved_and_malformed_names_are_refused() {
    let (mut s, z) = setup();
    let k = key(1);
    let cases = [
        ("ragon", "reserved"),
        ("github", "reserved"),
        ("g-i-t-h-u-b", "reserved"),
        ("www", "reserved"),
        ("ab", "bad_name"),
        (&"a".repeat(33), "bad_name"),
        ("Alpha", "bad_name"),
        ("al_pha", "bad_name"),
        ("al.pha", "bad_name"),
        ("-alpha", "bad_name"),
        ("alpha-", "bad_name"),
        ("al--pha", "bad_name"),
        ("xn--abc", "bad_name"),
        ("alpha beta", "bad_name"),
        ("", "bad_name"),
        ("alpha\n", "bad_name"),
        ("é-name", "bad_name"),
    ];
    for (i, (name, want)) in cases.into_iter().enumerate() {
        let r = post(&mut s, 100 + i as u8, "/v1/claim", claim_req(&k, name, A1, NOW), NOW);
        assert_eq!(r.status, 422, "{name}: {}", r.body);
        assert_eq!(code(&r), want, "{name}");
    }
    assert!(s.store.is_empty());
    assert!(z.names().is_empty());
    // Boundaries are accepted: 3 and 32 characters, digits, inner hyphens.
    for (i, name) in ["abc", &"a".repeat(32), "a-b-1", "123"].iter().enumerate() {
        let r = post(&mut s, 20 + i as u8, "/v1/claim", claim_req(&key(5 + i as u8), name, A1, NOW), NOW);
        assert_eq!(r.status, 200, "{name}: {}", r.body);
    }
}

#[test]
fn a_claim_without_the_key_is_refused() {
    let (mut s, z) = setup();
    let k = key(1);
    // Signed by another key than the one it names.
    let mut c = claim_req(&k, "alpha", A1, NOW);
    c.public_key = pk(&key(2));
    assert_eq!(code(&post(&mut s, 1, "/v1/claim", &c, NOW)), "bad_signature");
    // Unsigned, truncated, not hex, and a signature over another address.
    for sig in ["", "00", "zz", &"0".repeat(128)] {
        let mut c = claim_req(&k, "alpha", A1, NOW);
        c.signature = sig.to_string();
        assert_eq!(code(&post(&mut s, 2, "/v1/claim", &c, NOW)), "bad_signature", "{sig}");
    }
    let mut c = claim_req(&k, "alpha", A1, NOW);
    c.address = A2.into();
    assert_eq!(code(&post(&mut s, 3, "/v1/claim", &c, NOW)), "bad_signature");
    // A signature made for another operation does not verify as a claim.
    let mut c = claim_req(&k, "alpha", A1, NOW);
    c.signature = wire::sign(&k, "update", "alpha", A1, NOW);
    assert_eq!(code(&post(&mut s, 4, "/v1/claim", &c, NOW)), "bad_signature");
    // A body with no signature field at all.
    let r = post(&mut s, 5, "/v1/claim", serde_json::json!({"name":"alpha","address":A1,"public_key":pk(&k),"ts":NOW}), NOW);
    assert_eq!(code(&r), "bad_request");
    assert!(s.store.is_empty() && z.names().is_empty());
}

#[test]
fn update_and_release_need_the_names_own_key() {
    let (mut s, z) = setup();
    let (k, other) = (key(1), key(2));
    post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW);
    let r = post(&mut s, 2, "/v1/update", upd_req(&other, "alpha", A2, NOW + 5), NOW + 5);
    assert_eq!((r.status, code(&r).as_str()), (403, "bad_signature"));
    let r = post(&mut s, 2, "/v1/release", rel_req(&other, "alpha", NOW + 5), NOW + 5);
    assert_eq!((r.status, code(&r).as_str()), (403, "bad_signature"));
    // A name nobody holds.
    assert_eq!(code(&post(&mut s, 2, "/v1/update", upd_req(&other, "ghost", A2, NOW + 5), NOW + 5)), "unknown");
    // The claimant cannot switch the key by claiming again.
    assert_eq!(code(&post(&mut s, 3, "/v1/claim", claim_req(&other, "alpha", A2, NOW + 5), NOW + 5)), "taken");
    assert_eq!(z.lookup("alpha").unwrap().0, A1.parse::<IpAddr>().unwrap());
    assert_eq!(s.store.get("alpha").unwrap().public_key, pk(&k));
}

#[test]
fn first_come_first_served() {
    let (mut s, _) = setup();
    assert_eq!(post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW).status, 200);
    let r = post(&mut s, 2, "/v1/claim", claim_req(&key(2), "alpha", A2, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (409, "taken"));
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW + 1), NOW + 1);
    assert_eq!(r.status, 409, "the holder updates, it does not claim again");
}

#[test]
fn the_store_holds_exactly_the_fields_of_pw_15() {
    let dir = tmp("store");
    let path = dir.join("names.json");
    let z = MemoryZone::new();
    let mut s = Service::new(Config::new("names.test"), Store::open(path.clone()).unwrap(), z);
    let k = key(1);
    post(&mut s, 77, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW);
    post(&mut s, 78, "/v1/update", upd_req(&k, "alpha", A2, NOW + 1), NOW + 1);
    let text = std::fs::read_to_string(&path).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let rec = v.as_array().unwrap()[0].as_object().unwrap();
    let mut fields: Vec<&str> = rec.keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["address", "name", "public_key", "updated"]);
    assert_eq!(rec["updated"], NOW + 1);
    // No request address, no signature, no account or node id anywhere in the file.
    for needle in ["192.0.2.77", "192.0.2.78", "signature", "user", "email", "node"] {
        assert!(!text.contains(needle), "{needle} found in the store");
    }
    // A restart reads the same records back.
    assert_eq!(Store::open(path.clone()).unwrap().get("alpha").unwrap().address, A2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0, "store is private");
    }
    // A store file with a foreign field is refused, not silently read.
    std::fs::write(&path, r#"[{"name":"a","address":"1.1.1.1","public_key":"00","updated":1,"email":"x"}]"#).unwrap();
    assert!(Store::open(path).is_err());
}

#[test]
fn addresses_must_be_public() {
    let (mut s, _) = setup();
    let bad = ["10.0.0.1", "192.168.1.1", "172.16.0.1", "127.0.0.1", "169.254.1.1", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255",
        "::1", "::", "fe80::1", "fc00::1", "ff02::1", "::ffff:10.0.0.1", "example.com", "1.2.3", "", "8.8.8.8:80"];
    for (i, a) in bad.iter().enumerate() {
        let r = post(&mut s, 50 + i as u8, "/v1/claim", claim_req(&key(1), "alpha", a, NOW), NOW);
        assert_eq!((r.status, code(&r).as_str()), (422, "bad_address"), "{a}");
    }
    assert!(s.store.is_empty());
    let address = std::net::Ipv6Addr::new(0x2001, 0x200, 0, 0, 0, 0, 0, 7).to_string();
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", &address, NOW), NOW);
    assert_eq!(r.status, 200, "{}", r.body);
}

#[test]
fn replay_and_clock_skew_are_refused() {
    let (mut s, z) = setup();
    let k = key(1);
    // Too far from the service's clock, either way.
    assert_eq!(code(&post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW - 1000), NOW)), "clock");
    assert_eq!(code(&post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW + 1000), NOW)), "clock");
    post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW);
    let first = upd_req(&k, "alpha", A2, NOW + 10);
    assert_eq!(post(&mut s, 1, "/v1/update", &first, NOW + 10).status, 200);
    post(&mut s, 1, "/v1/update", upd_req(&k, "alpha", TARGETS[2], NOW + 20), NOW + 20);
    // The first update replayed after a newer one must not move the address back.
    let r = post(&mut s, 1, "/v1/update", &first, NOW + 30);
    assert_eq!((r.status, code(&r).as_str()), (409, "stale"));
    assert_eq!(z.lookup("alpha").unwrap().0, TARGETS[2].parse::<IpAddr>().unwrap());
    // A release signed before the last update does not release.
    let r = post(&mut s, 1, "/v1/release", rel_req(&k, "alpha", NOW + 5), NOW + 30);
    assert_eq!(code(&r), "stale");
    assert!(s.store.get("alpha").is_some());
}

#[test]
fn an_unused_name_is_released_after_90_days() {
    let (mut s, z) = setup();
    let k = key(1);
    post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW);
    post(&mut s, 2, "/v1/claim", claim_req(&key(2), "bravo", A1, NOW), NOW);
    let later = NOW + EXPIRY_SECS - 100;
    post(&mut s, 1, "/v1/update", upd_req(&k, "alpha", A2, later - 50), later - 50);
    assert!(s.sweep(later).is_empty(), "nothing is 90 days old yet");
    // bravo is 90 days old, alpha was updated 100 s before its 90 days would end.
    let gone = s.sweep(NOW + EXPIRY_SECS);
    assert_eq!(gone, ["bravo"]);
    assert_eq!(z.names(), ["alpha"]);
    // A request after the period sweeps too (no timer needed) and frees the name for others.
    let t = later - 50 + EXPIRY_SECS + 61;
    assert_eq!(post(&mut s, 3, "/v1/claim", claim_req(&key(3), "alpha", A1, t), t).status, 200);
    assert_eq!(s.store.get("alpha").unwrap().public_key, pk(&key(3)));
    // A zone that cannot be written keeps the name for the next sweep.
    z.set_failing(true);
    assert!(s.sweep(t + EXPIRY_SECS).is_empty());
    z.set_failing(false);
    assert_eq!(s.sweep(t + EXPIRY_SECS + 1), ["alpha"]);
}

#[test]
fn the_abuse_counters_limit_by_address_and_by_key() {
    // Per address: requests per hour.
    let (mut s, _) = setup();
    let lim = s.cfg.limits;
    for i in 0..lim.addr_requests_per_hour {
        let r = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(1) }, NOW + i as u64);
        assert_eq!(r.status, 200);
    }
    let r = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(1) }, NOW + 100);
    assert_eq!(r.status, 429);
    // Another address is not affected, and the first is free again an hour later.
    assert_eq!(post(&mut s, 2, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW + 100), NOW + 100).status, 200);
    let r = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(1) }, NOW + 4000);
    assert_eq!(r.status, 200);

    // Per address: claims per day.
    let (mut s, _) = setup();
    for i in 0..s.cfg.limits.addr_claims_per_day {
        let r = post(&mut s, 1, "/v1/claim", claim_req(&key(10 + i as u8), &format!("name-{i}"), A1, NOW), NOW);
        assert_eq!(r.status, 200, "{}", r.body);
    }
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(99), "name-x", A1, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (429, "rate_limited"));
    let day = NOW + 86_401;
    assert_eq!(post(&mut s, 1, "/v1/claim", claim_req(&key(99), "name-x", A1, day), day).status, 200);

    // Per address: refusals per day block the address.
    let (mut s, _) = setup();
    for _ in 0..s.cfg.limits.addr_failures_per_day {
        assert_eq!(post(&mut s, 3, "/v1/claim", claim_req(&key(1), "ab", A1, NOW), NOW).status, 422);
    }
    let r = post(&mut s, 3, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    assert_eq!(r.status, 429, "a blocked address is refused even with a good claim");
    assert_eq!(post(&mut s, 4, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW).status, 200);

    // Per key: names held, and requests per hour.
    let (mut s, _) = setup();
    let k = key(1);
    for i in 0..s.cfg.limits.max_names_per_key {
        assert_eq!(post(&mut s, 10 + i as u8, "/v1/claim", claim_req(&k, &format!("name-{i}"), A1, NOW), NOW).status, 200);
    }
    let r = post(&mut s, 30, "/v1/claim", claim_req(&k, "name-more", A1, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (429, "too_many_names"));
    let mut t = NOW;
    let mut limited = false;
    for i in 0..s.cfg.limits.key_requests_per_hour + 2 {
        t += 1;
        let from = 40 + (i % 30) as u8; // many addresses, one key
        let r = post(&mut s, from, "/v1/update", upd_req(&k, "name-0", A2, t), t);
        if r.status == 429 {
            assert_eq!(code(&r), "rate_limited");
            limited = true;
            break;
        }
        assert_eq!(r.status, 200, "{}", r.body);
    }
    assert!(limited, "the key's own limit applies across addresses");
}

#[test]
fn counters_are_forgotten_after_24_hours_and_stay_bounded() {
    let (mut s, _) = setup();
    for i in 0..10u8 {
        post(&mut s, i, "/v1/claim", claim_req(&key(1), "ab", A1, NOW), NOW);
    }
    assert_eq!(s.counter_subjects(), 20, "a request counter and a refusal counter per address");
    s.sweep(NOW + 86_401);
    assert_eq!(s.counter_subjects(), 0, "nothing about those addresses is kept");
    // The table has a ceiling: at it the oldest request logs make room (a throttle, not a record),
    // and what still has no slot is refused.
    let mut s = Service::new(Config::new("n.test"), Store::in_memory(), MemoryZone::new());
    s.cfg.limits.max_subjects = 2;
    let mut busy = 0;
    for i in 1..8u8 {
        let r = post(&mut s, i, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
        busy += (r.status == 503) as usize;
    }
    assert!(s.counter_subjects() <= 2, "busy={busy}");
    assert!(busy > 0 && s.store.is_empty(), "a claim with no slot for its counters is not granted");
}

#[test]
fn a_zone_write_failure_leaves_no_claim() {
    let (mut s, z) = setup();
    let k = key(1);
    z.set_failing(true);
    let r = post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (503, "zone"));
    assert!(s.store.is_empty());
    z.set_failing(false);
    assert_eq!(post(&mut s, 1, "/v1/claim", claim_req(&k, "alpha", A1, NOW), NOW).status, 200);
    z.set_failing(true);
    assert_eq!(post(&mut s, 1, "/v1/update", upd_req(&k, "alpha", A2, NOW + 5), NOW + 5).status, 503);
    assert_eq!(s.store.get("alpha").unwrap().address, A1);
    assert_eq!(post(&mut s, 1, "/v1/release", rel_req(&k, "alpha", NOW + 6), NOW + 6).status, 503);
    assert!(s.store.get("alpha").is_some());
}

#[test]
fn the_zone_is_rebuilt_from_the_store_and_written_as_a_file() {
    let dir = tmp("zone");
    let store_path = dir.join("names.json");
    let zone_path = dir.join("zone.inc");
    let mut s = Service::new(Config::new("names.test"), Store::open(store_path.clone()).unwrap(), ZoneFile::new(zone_path.clone()));
    post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    let address = std::net::Ipv6Addr::new(0x2001, 0x200, 0, 0, 0, 0, 0, 9).to_string();
    assert_eq!(post(&mut s, 2, "/v1/claim", claim_req(&key(2), "bravo", &address, NOW), NOW).status, 200);
    let text = std::fs::read_to_string(&zone_path).unwrap();
    assert!(text.contains(&format!("alpha 60 IN A {A1}\n")), "{text}");
    assert!(text.contains(&format!("bravo 60 IN AAAA {address}\n")), "{text}");
    // The zone file is lost; a restart writes it again from the store.
    std::fs::remove_file(&zone_path).unwrap();
    let mut s = Service::new(Config::new("names.test"), Store::open(store_path).unwrap(), ZoneFile::new(zone_path.clone()));
    s.reconcile().unwrap();
    assert_eq!(std::fs::read_to_string(&zone_path).unwrap(), text);
    post(&mut s, 3, "/v1/release", rel_req(&key(1), "alpha", NOW + 9), NOW + 9);
    assert!(!std::fs::read_to_string(&zone_path).unwrap().contains("alpha"));
}

#[test]
fn bad_routes_methods_and_sizes_are_refused() {
    let (mut s, _) = setup();
    let get = |s: &mut Service<MemoryZone>, p: &str, n| s.handle(&Request { method: "GET".into(), path: p.into(), body: String::new(), peer: peer(n) }, NOW);
    assert_eq!(get(&mut s, "/v1/claim", 1).status, 405);
    let r = s.handle(&Request { method: "POST".into(), path: "/v1/other".into(), body: "{}".into(), peer: peer(2) }, NOW);
    assert_eq!(r.status, 404);
    let r = s.handle(&Request { method: "POST".into(), path: "/v1/claim".into(), body: "x".repeat(5000), peer: peer(3) }, NOW);
    assert_eq!(r.status, 413);
    let r = s.handle(&Request { method: "POST".into(), path: "/v1/claim".into(), body: "not json".into(), peer: peer(4) }, NOW);
    assert_eq!(r.status, 400);
    let mut c = serde_json::to_value(claim_req(&key(1), "alpha", A1, NOW)).unwrap();
    c["extra"] = "x".into();
    assert_eq!(post(&mut s, 5, "/v1/claim", c, NOW).status, 400, "unknown fields are refused");
}

// ---- the node's `name claim|update|release` ----

struct Counting<'a> {
    inner: &'a dyn Transport,
    calls: Cell<usize>,
}
impl Transport for Counting<'_> {
    fn service(&self) -> Result<String, String> {
        Ok("https://names.test:443".into())
    }
    fn post(&self, p: &str, b: &str) -> Result<(u16, String), String> {
        self.calls.set(self.calls.get() + 1);
        self.inner.post(p, b)
    }
}

fn serve_loopback() -> (String, MemoryZone, Arc<Mutex<Service<MemoryZone>>>) {
    let z = MemoryZone::new();
    let svc = Arc::new(Mutex::new(Service::new(Config::new("names.test"), Store::in_memory(), z.clone())));
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let s2 = svc.clone();
    std::thread::spawn(move || ragon_names::http::serve(l, s2));
    (base, z, svc)
}

#[test]
fn the_node_claims_updates_and_releases_over_http_against_the_stand_in() {
    // The wall clock is what the loopback server uses, so the node commands use it too.
    let now = ragon_names::http::now_secs();
    let (base, z, svc) = serve_loopback();
    let t = HttpTransport { base };
    let dir = tmp("node");
    let n = NodeNames { dir: dir.clone(), transport: &t, airgapped_on: false };

    let out = n.claim("MyBox", A1, now).unwrap();
    assert!(out.starts_with(PUBLIC_NOTICE), "names are public, said first: {out}");
    assert!(out.contains("mybox.names.test"), "{out}");
    assert_eq!(z.lookup("mybox").unwrap().0, A1.parse::<IpAddr>().unwrap());
    assert_eq!(n.held().unwrap().name, "mybox");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("name-key")).unwrap().permissions().mode() & 0o077, 0);
    }
    let err = n.claim("second", A1, now).unwrap_err();
    assert!(err.contains("already holds"), "{err}");

    n.update(A2, now + 5).unwrap();
    assert_eq!(z.lookup("mybox").unwrap().0, A2.parse::<IpAddr>().unwrap());
    assert_eq!(n.held().unwrap().address, A2);

    // Another node (another state folder, so another key) cannot take the name over.
    let other = NodeNames { dir: tmp("node2"), transport: &t, airgapped_on: false };
    let err = other.claim("mybox", A1, now + 6).unwrap_err();
    assert!(err.contains("409") && err.contains("already claimed"), "{err}");

    n.release(now + 10).unwrap();
    assert_eq!(z.lookup("mybox"), None);
    assert!(n.held().is_none());
    assert!(svc.lock().unwrap().store.is_empty());
    assert!(n.release(now + 11).unwrap_err().contains("holds no name"));
}

#[test]
fn the_node_commands_refuse_when_airgapped_without_connecting() {
    let (base, _, _) = serve_loopback();
    let real = HttpTransport { base };
    let counting = Counting { inner: &real, calls: Cell::new(0) };
    let n = NodeNames { dir: tmp("air"), transport: &counting, airgapped_on: true };
    for r in [n.claim("mybox", A1, NOW), n.update(A1, NOW), n.release(NOW)] {
        assert_eq!(r.unwrap_err(), AIRGAPPED_REFUSAL);
    }
    assert_eq!(counting.calls.get(), 0, "no connection was made");
}

#[test]
fn the_node_refuses_reserved_and_bad_names_before_connecting() {
    let (base, _, _) = serve_loopback();
    let real = HttpTransport { base };
    let counting = Counting { inner: &real, calls: Cell::new(0) };
    let n = NodeNames { dir: tmp("bad"), transport: &counting, airgapped_on: false };
    assert!(n.claim("ragon", A1, NOW).unwrap_err().contains("reserved"));
    assert!(n.claim("a_b", A1, NOW).is_err());
    assert!(n.claim("alpha", "10.0.0.1", NOW).is_err());
    assert_eq!(counting.calls.get(), 0);
    assert!(n.held().is_none());
}

#[test]
fn the_command_line_parses_claim_update_release() {
    let (base, z, _) = serve_loopback();
    let t = HttpTransport { base };
    let n = NodeNames { dir: tmp("cli"), transport: &t, airgapped_on: false };
    let now = ragon_names::http::now_secs();
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(client::run(&s(&["claim", "cli-box", "--address", A1]), &n, now).unwrap().contains("Claimed"));
    assert!(client::run(&s(&["claim", "cli-box"]), &n, now).unwrap_err().contains("--address"));
    assert!(client::run(&s(&["update", "--address", A2]), &n, now + 2).unwrap().contains("Updated"));
    assert_eq!(z.lookup("cli-box").unwrap().0, A2.parse::<IpAddr>().unwrap());
    assert!(client::run(&s(&["release"]), &n, now + 4).unwrap().contains("Released"));
    assert!(client::run(&s(&["frobnicate"]), &n, now).unwrap_err().contains("usage"));
    let (k, h) = client::state_file_names(&n.dir);
    assert!(k.exists() && !h.exists(), "the key stays, the held name goes");
}

#[test]
fn a_plain_http_address_off_this_machine_is_refused_not_used() {
    // An https:// address is never downgraded either: tests/tls.rs reads what the client sends.
    let t = HttpTransport { base: "http://names.example".into() };
    assert!(t.post("/v1/claim", "{}").unwrap_err().contains("https://"));
}

#[test]
fn equivalent_key_encodings_share_the_legacy_owner_quota() {
    let dir = tmp("canonical");
    let path = dir.join("records");
    let k = key(3);
    std::fs::write(&path, serde_json::to_vec(&[ragon_names::store::Record {
        name: "first".into(), address: A1.into(), public_key: pk(&k).to_uppercase(), updated: NOW,
    }]).unwrap()).unwrap();
    let mut svc = Service::new(Config::new("names.test"), Store::open(path).unwrap(), MemoryZone::new());
    svc.cfg.limits.max_names_per_key = 1;
    for uppercase in [false, true] {
        let mut request = claim_req(&k, "second", A1, NOW);
        if uppercase { request.public_key.make_ascii_uppercase(); }
        assert_eq!(code(&post(&mut svc, 2, "/v1/claim", request, NOW)), "too_many_names");
    }
    assert!(svc.zone.lookup("second").is_none());
    assert_eq!(svc.store.len(), 1);
}

#[test]
fn notice_and_durable_pending_claim_precede_transport_and_recover_a_lost_reply() {
    struct Lost {
        service: Mutex<Service<MemoryZone>>, dir: PathBuf, shown: Cell<bool>, calls: Cell<usize>,
    }
    impl Transport for Lost {
        fn service(&self) -> Result<String, String> {
            Ok("https://names.test:443".into())
        }
        fn post(&self, path: &str, body: &str) -> Result<(u16, String), String> {
            assert!(self.shown.get());
            assert!(self.dir.join("name.pending.json").is_file());
            assert!(std::fs::File::open(self.dir.join("name.lock")).unwrap().try_lock().is_err());
            self.calls.set(self.calls.get() + 1);
            let req = Request { method: "POST".into(), path: path.into(), body: body.into(), peer: peer(1) };
            let answer = self.service.lock().unwrap().handle(&req, NOW + 1);
            if self.calls.get() == 1 { return Err("lost response".into()); }
            Ok((answer.status, answer.body))
        }
    }
    let dir = tmp("pending");
    let t = Lost { service: Mutex::new(setup().0), dir: dir.clone(), shown: Cell::new(false), calls: Cell::new(0) };
    let n = NodeNames { dir: dir.clone(), transport: &t, airgapped_on: false };
    assert!(n.claim_with("first", A1, NOW, |_| Err("display unavailable".into())).is_err());
    assert_eq!(t.calls.get(), 0);
    assert!(!dir.join("name.pending.json").exists());
    let show = |s: &str| { assert_eq!(s, PUBLIC_NOTICE); t.shown.set(true); Ok(()) };
    assert!(n.claim_with("first", A1, NOW, show).is_err());
    assert!(n.held().is_none());
    let seed = std::fs::read(dir.join("name-key")).unwrap();
    assert!(n.claim_with("second", A2, NOW + 1, show).is_err());
    assert_eq!(t.calls.get(), 1);
    n.claim_with("first", A1, NOW + 1, show).unwrap();
    assert_eq!(n.held().unwrap().name, "first");
    assert_eq!(seed, std::fs::read(dir.join("name-key")).unwrap());
    assert!(!dir.join("name.pending.json").exists());
}

#[test]
fn competing_claims_cannot_replace_the_local_key_or_claim_two_names() {
    use std::sync::Barrier;
    let (base, _, svc) = serve_loopback();
    let dir = tmp("concurrent");
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        let mut tasks = Vec::new();
        for name in ["alpha-box", "beta-box"] {
            let start = &start;
            let dir = dir.clone();
            let t = HttpTransport { base: base.clone() };
            tasks.push(scope.spawn(move || {
                let node = NodeNames { dir, transport: &t, airgapped_on: false };
                start.wait();
                node.claim(name, A1, ragon_names::http::now_secs())
            }));
        }
        let count = tasks.into_iter().map(|t| t.join().unwrap()).filter(Result::is_ok).count();
        assert_eq!(count, 1);
    });
    let store = svc.lock().unwrap();
    assert_eq!(store.store.len(), 1);
    let held: client::Held = serde_json::from_slice(&std::fs::read(dir.join("name.json")).unwrap()).unwrap();
    let seed: [u8; 32] = wire::from_hex(&std::fs::read_to_string(dir.join("name-key")).unwrap()).unwrap().try_into().unwrap();
    assert_eq!(store.store.get(&held.name).unwrap().public_key, pk(&SigningKey::from_bytes(&seed)));
}

#[cfg(unix)]
#[test]
fn local_state_links_are_refused_and_fixed_temp_paths_are_untouched() {
    use std::os::unix::fs::symlink;
    let dir = tmp("links");
    let outside = dir.join("sentinel");
    std::fs::write(&outside, b"sentinel").unwrap();
    let unused = HttpTransport { base: String::new() };
    let t = Counting { inner: &unused, calls: Cell::new(0) };
    let n = NodeNames { dir: dir.clone(), transport: &t, airgapped_on: false };
    for file in ["name-key", "name.json", "name.pending.json", "name.lock"] {
        let path = dir.join(file);
        if path.exists() { std::fs::remove_file(&path).unwrap(); }
        symlink(&outside, &path).unwrap();
        assert!(n.claim("alpha-box", A1, NOW).is_err());
        assert_eq!(t.calls.get(), 0);
        std::fs::remove_file(path).unwrap();
    }
    symlink(&outside, dir.join("data.tmp")).unwrap();
    ragon_names::store::write_private(&dir.join("data.json"), b"new").unwrap();
    assert_eq!(std::fs::read(&outside).unwrap(), b"sentinel");
}

#[test]
fn ipv6_forms_that_carry_a_private_ipv4_are_refused() {
    for a in ["::a00:1", "::7f00:1", "64:ff9b::7f00:1", "64:ff9b::a00:1", "2002:7f00:1::", "2002:a00:1::", "2002:c0a8:101::", "fec0::1"] {
        assert!(ragon_names::rules::check_address(a).is_err(), "{a}");
    }
    let nat64 = std::net::Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, 0x0808, 0x0808);
    assert!(ragon_names::rules::check_address(&nat64.to_string()).is_err());
    let documentation = std::net::Ipv6Addr::new(0x2002, 0xc633, 0x6407, 0, 0, 0, 0, 0);
    assert!(ragon_names::rules::check_address(&documentation.to_string()).is_err());
    let six_to_four = std::net::Ipv6Addr::new(0x2002, 0x0808, 0x0808, 0, 0, 0, 0, 0);
    let global = std::net::Ipv6Addr::new(0x2001, 0x0200, 0, 0, 0, 0, 0, 1);
    for address in [six_to_four, global] {
        assert!(ragon_names::rules::check_address(&address.to_string()).is_ok(), "{address}");
    }
}

#[test]
fn a_pending_claim_another_key_won_is_dropped_so_another_name_can_be_claimed() {
    struct Via<'a>(&'a Mutex<Service<MemoryZone>>, Cell<usize>);
    impl Transport for Via<'_> {
        fn service(&self) -> Result<String, String> {
            Ok("https://names.test:443".into())
        }
        fn post(&self, path: &str, body: &str) -> Result<(u16, String), String> {
            self.1.set(self.1.get() + 1);
            if self.1.get() == 1 { return Err("lost response".into()); }
            let req = Request { method: "POST".into(), path: path.into(), body: body.into(), peer: peer(1) };
            let answer = self.0.lock().unwrap().handle(&req, NOW + 1);
            Ok((answer.status, answer.body))
        }
    }
    let service = Mutex::new(setup().0);
    let dir = tmp("pending-lost");
    let t = Via(&service, Cell::new(0));
    let n = NodeNames { dir: dir.clone(), transport: &t, airgapped_on: false };
    let show = |_: &str| Ok(());
    assert!(n.claim_with("first", A1, NOW, show).is_err());
    // Another node takes the name while the reply was lost.
    let r = post(&mut service.lock().unwrap(), 9, "/v1/claim", claim_req(&key(9), "first", A2, NOW), NOW);
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(n.claim_with("first", A1, NOW + 1, show).is_err());
    n.claim_with("second", A1, NOW + 1, show).unwrap();
    assert_eq!(n.held().unwrap().name, "second");
}

#[test]
fn the_service_binary_refuses_a_non_loopback_listener_with_an_error() {
    let data = tmp("listen");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-names-service"))
        .args(["--listen", "0.0.0.0:0", "--zone", "names.test", "--data"]).arg(&data).output().unwrap();
    assert!(!out.status.success(), "exit {:?}", out.status.code());
}

#[test]
fn a_plus_sign_is_not_a_hex_digit_so_a_key_has_one_spelling() {
    assert_eq!(wire::from_hex("0f"), Some(vec![0x0f]));
    assert_eq!(wire::from_hex("+f"), None);
    assert_eq!(wire::from_hex("-f"), None);
    let k = SigningKey::from_bytes(&[3; 32]);
    let sig = wire::sign(&k, "claim", "alpha-box", A1, NOW);
    assert!(wire::verify(&pk(&k), &sig, "claim", "alpha-box", A1, NOW));
    // The same signature spelled with a '+' in place of a leading zero never verifies as another key.
    let plus = format!("+{}", &pk(&k)[1..]);
    assert!(!wire::verify(&plus, &sig, "claim", "alpha-box", A1, NOW));
}

#[test]
fn releasing_a_name_the_service_already_forgot_clears_the_local_hold() {
    struct Gone(String);
    impl Transport for Gone {
        fn service(&self) -> Result<String, String> {
            ragon_names::http::service_address(&self.0)
        }
        fn post(&self, _: &str, _: &str) -> Result<(u16, String), String> {
            Ok((404, r#"{"ok":false,"error":"unknown","message":"no such name"}"#.into()))
        }
    }
    let (base, _, _) = serve_loopback();
    let dir = tmp("forgot");
    let live = HttpTransport { base: base.clone() };
    let n = NodeNames { dir: dir.clone(), transport: &live, airgapped_on: false };
    n.claim("alpha-box", A1, ragon_names::http::now_secs()).unwrap();
    assert!(n.held().is_some());
    // The same service, after it lost its store.
    let gone = Gone(base);
    let n = NodeNames { dir, transport: &gone, airgapped_on: false };
    assert!(n.release(NOW).is_ok());
    assert!(n.held().is_none());
}

// The table is full of disposable request logs; a valid
// claim must still be counted (key and claim counters) and published.
#[test]
fn a_valid_claim_at_the_counter_capacity_boundary_is_counted_and_stored() {
    let mut s = Service::new(Config::new("n.test"), Store::in_memory(), MemoryZone::new());
    s.cfg.limits.max_subjects = 3;
    for i in [50u8, 51] {
        let r = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(i) }, NOW);
        assert_eq!(r.status, 200);
    }
    assert_eq!(s.counter_subjects(), 2);
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(s.claims_today(peer(1), NOW), 1);
    assert_eq!(s.store.get("alpha").unwrap().address, A1);
    assert!(s.counter_subjects() <= 3);
}

// When no disposable entry is left to evict the claim is refused and nothing is published.
#[test]
fn a_claim_that_cannot_be_counted_is_not_published() {
    let z = MemoryZone::new();
    let mut s = Service::new(Config::new("n.test"), Store::in_memory(), z.clone());
    s.cfg.limits.max_subjects = 1; // the key counter takes the only slot; the claim counter has none
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    assert_eq!((r.status, code(&r).as_str()), (503, "busy"), "{}", r.body);
    assert!(s.store.is_empty());
    assert_eq!(s.claims_today(peer(1), NOW), 0);
    assert!(s.counter_subjects() <= 1);
}

// Protected counters never take the last slot, so a refused claim
// leaves request accounting working and the table bounded.
#[test]
fn a_refused_claim_leaves_health_working_and_the_table_bounded() {
    let mut s = Service::new(Config::new("n.test"), Store::in_memory(), MemoryZone::new());
    s.cfg.limits.max_subjects = 1;
    let r = post(&mut s, 1, "/v1/claim", claim_req(&key(1), "alpha", A1, NOW), NOW);
    assert_eq!(r.status, 503, "{}", r.body);
    for i in [1u8, 2, 3] {
        let h = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(i) }, NOW + 1);
        assert_eq!(h.status, 200, "health after a refused claim, peer {i}");
        assert!(s.counter_subjects() <= 1);
    }
}

#[test]
fn many_claimants_cannot_fill_the_table_with_protected_counters() {
    let mut s = Service::new(Config::new("n.test"), Store::in_memory(), MemoryZone::new());
    s.cfg.limits.max_subjects = 8;
    for i in 1..=30u8 {
        let _ = post(&mut s, i, "/v1/claim", claim_req(&key(i), &format!("n{i}"), A1, NOW), NOW);
        assert!(s.counter_subjects() <= 8);
        let h = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(200) }, NOW);
        assert_eq!(h.status, 200, "health after claimant {i}");
    }
}

// At saturation an address whose refusals cannot be counted is
// not served; an address that already has a failure counter still reaches its budget; health works.
#[test]
fn saturation_does_not_let_a_new_address_probe_without_a_failure_budget() {
    let mut s = Service::new(Config::new("n.test"), Store::in_memory(), MemoryZone::new());
    s.cfg.limits.max_subjects = 16;
    let bad = |s: &mut Service<MemoryZone>, from: u8, now: u64| {
        s.handle(&Request { method: "GET".into(), path: "/v1/nope".into(), body: String::new(), peer: peer(from) }, now)
    };
    // The healthy peer's failure counter exists before saturation.
    assert_eq!(bad(&mut s, 1, NOW).status, 405);
    // Fill the protected slots with failure counters of other addresses until a new one is refused.
    let mut refused_at = None;
    for i in 10..120u8 {
        let r = bad(&mut s, i, NOW);
        if r.status == 503 {
            refused_at = Some(i);
            break;
        }
        assert_eq!(r.status, 405);
        assert!(s.counter_subjects() <= 16);
    }
    let i = refused_at.expect("the table saturates and a new address is refused, not served unaccounted");
    assert_eq!(code(&bad(&mut s, i, NOW)), "busy");
    // Health keeps working for everyone.
    for p in [1u8, i, 250] {
        let h = s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer: peer(p) }, NOW);
        assert_eq!(h.status, 200, "health, peer {p}");
    }
    // The address that has a counter still accrues its per-address failure budget (10 a day).
    let mut last = 0;
    for _ in 0..12 {
        last = bad(&mut s, 1, NOW).status;
    }
    assert_eq!(last, 429, "the per-address limit holds under saturation");
    assert!(s.counter_subjects() <= 16);
}
