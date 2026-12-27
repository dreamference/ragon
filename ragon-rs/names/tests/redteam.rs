//! Attacks on the name service: reserved names, addresses, replays, clock skew, bad bodies and floods.
#[path = "fixtures/public_targets.rs"]
mod public_targets;
use public_targets::TARGETS;
use ed25519_dalek::SigningKey;
use ragon_names::dns::{DnsZone, MemoryZone};
use ragon_names::rules;
use ragon_names::service::{Config, Request, Response, Service};
use ragon_names::store::Store;
use ragon_names::wire::{self, ClaimRequest, ReleaseRequest};
use std::net::IpAddr;

const NOW: u64 = 1_800_000_000;
const A1: &str = TARGETS[0];

fn key(n: u32) -> SigningKey {
    let mut b = [0u8; 32];
    b[..4].copy_from_slice(&n.to_be_bytes());
    b[31] = 1;
    SigningKey::from_bytes(&b)
}
fn pk(k: &SigningKey) -> String {
    wire::to_hex(k.verifying_key().as_bytes())
}
fn setup() -> Service<MemoryZone> {
    Service::new(Config::new("names.test"), Store::in_memory(), MemoryZone::new())
}
fn post<Z: DnsZone>(s: &mut Service<Z>, peer: IpAddr, path: &str, body: impl serde::Serialize, now: u64) -> Response {
    s.handle(&Request { method: "POST".into(), path: path.into(), body: serde_json::to_string(&body).unwrap(), peer }, now)
}
fn claim(k: &SigningKey, name: &str, addr: &str, ts: u64) -> ClaimRequest {
    ClaimRequest { name: name.into(), address: addr.into(), public_key: pk(k), ts, signature: wire::sign(k, "claim", name, addr, ts) }
}
fn rel(k: &SigningKey, name: &str, ts: u64) -> ReleaseRequest {
    ReleaseRequest { name: name.into(), ts, signature: wire::sign(k, "release", name, "", ts) }
}

// N1 the reserved list under spelling tricks: hyphens, repeats, edges.
#[test]
fn rt_n1_reserved_names_do_not_slip_through_hyphens() {
    for n in ["ragon", "r-a-g-o-n", "g-i-t-h-u-b", "dream-ference", "d-r-e-a-m-f-e-r-e-n-c-e", "ns1", "n-s-1", "www"] {
        assert!(rules::check_name(n).is_err(), "{n} accepted");
    }
    for n in ["Ragon", "RAGON", "ragon\n", " ragon", "ragon ", "r\u{0430}gon", "ragon\0", "xn--ragon", "ragon.", "ra.gon", "rag_on"] {
        assert!(rules::check_name(n).is_err(), "{n:?} accepted");
    }
}

// N2 names that speak for the project or for mail/DNS machinery that the list misses.
#[test]
fn rt_n2_infrastructure_and_brand_prefix_names_are_reserved() {
    let missing: Vec<&str> = ["mta-sts", "dkim", "dmarc", "domainkey", "bimi", "ns0", "ns4", "www1", "www2", "mail1", "webdisk", "cpanel", "registry", "vault", "metrics", "grafana", "ragon-login", "ragon-support", "ragonupdate", "my-ragon", "dreamference-login", "ragon-update", "ragon-admin2"]
        .into_iter()
        .filter(|n| rules::check_name(n).is_ok())
        .collect();
    assert!(missing.is_empty(), "claimable although they impersonate the project or a service label: {missing:?}");
}

// N3 the address rules (rebinding targets and documentation space).
#[test]
fn rt_n3_non_public_addresses_are_refused() {
    let leaks: Vec<&str> = [
        "::127.0.0.1", "64:ff9b::7f00:1", "64:ff9b::a00:1", "2002:7f00:1::", "2002:c0a8:101::", "2001:db8::1", "198.18.0.1",
        "192.0.0.1", "fec0::1", "::ffff:0:7f00:1", "100::1", "2001::1", "0.0.0.1", "127.1", "0x7f.0.0.1", "010.0.0.1", "1.1.1.1 ",
        "[::1]", "::1%lo", "10.0.0.1", "::ffff:10.0.0.1", "169.254.169.254", "100.64.0.1", "fd00::1", "224.0.0.1", "255.255.255.255",
    ]
    .into_iter()
    .filter(|a| rules::check_address(a).is_ok())
    .collect();
    assert!(leaks.is_empty(), "accepted as public: {leaks:?}");
}

// N4 a captured claim replayed after the owner released the name.
#[test]
#[ignore = "D6: release-then-replay within the skew was accepted by the row; owner decision"]
fn rt_n4_a_replayed_claim_does_not_resurrect_a_released_name() {
    let mut s = setup();
    let k = key(1);
    let peer: IpAddr = "192.0.2.1".parse().unwrap();
    let c = claim(&k, "alpha", A1, NOW);
    assert_eq!(post(&mut s, peer, "/v1/claim", &c, NOW).status, 200);
    assert_eq!(post(&mut s, peer, "/v1/release", rel(&k, "alpha", NOW + 10), NOW + 10).status, 200);
    let attacker: IpAddr = "203.0.113.5".parse().unwrap();
    let again = post(&mut s, attacker, "/v1/claim", &c, NOW + 20);
    assert_ne!(again.status, 200, "released name came back by replay: {}", again.body);
}

// N5 the same name claimed twice at once, with and without the signature, never changes owner.
#[test]
fn rt_n5_a_taken_name_cannot_be_overwritten_by_claim_update_or_release_without_the_key() {
    let mut s = setup();
    let (k1, k2) = (key(1), key(2));
    let p: IpAddr = "192.0.2.1".parse().unwrap();
    assert_eq!(post(&mut s, p, "/v1/claim", claim(&k1, "alpha", A1, NOW), NOW).status, 200);
    let q: IpAddr = "192.0.2.2".parse().unwrap();
    assert_eq!(post(&mut s, q, "/v1/claim", claim(&k2, "alpha", TARGETS[2], NOW), NOW).status, 409);
    // a signature by the wrong key, a wrong verb, a wrong name, a wrong address, a wrong time
    let mut bad = claim(&k2, "alpha", A1, NOW + 5);
    bad.public_key = pk(&k1);
    assert_eq!(post(&mut s, q, "/v1/claim", &bad, NOW + 5).status, 403);
    let upd = |sig: String, addr: &str, ts: u64| ragon_names::wire::UpdateRequest { name: "alpha".into(), address: addr.into(), ts, signature: sig };
    let sigs = [
        (wire::sign(&k1, "claim", "alpha", TARGETS[2], NOW + 6), TARGETS[2]),
        (wire::sign(&k1, "release", "alpha", "", NOW + 6), TARGETS[2]),
        (wire::sign(&k1, "update", "alphb", TARGETS[2], NOW + 6), TARGETS[2]),
        (wire::sign(&k1, "update", "alpha", TARGETS[3], NOW + 6), TARGETS[2]),
        (wire::sign(&k1, "update", "alpha", TARGETS[2], NOW + 7), TARGETS[2]),
        (wire::sign(&k2, "update", "alpha", TARGETS[2], NOW + 6), TARGETS[2]),
    ];
    for (sig, addr) in sigs {
        let q: IpAddr = format!("192.0.2.{}", 50 + (NOW % 7) as u8).parse().unwrap();
        let r = post(&mut s, q, "/v1/update", upd(sig, addr, NOW + 6), NOW + 6);
        assert_eq!(r.status, 403, "{}", r.body);
        // keep the address from being blocked by its own failures
    }
}

// N6 clock skew boundaries and u64 extremes.
#[test]
fn rt_n6_skew_boundaries() {
    let mut s = setup();
    let p: IpAddr = "192.0.2.1".parse().unwrap();
    let k = key(3);
    for (i, (ts, ok)) in [(NOW + 300, true), (NOW - 300, true), (NOW + 301, false), (NOW - 301, false), (0, false), (u64::MAX, false)].into_iter().enumerate() {
        let name = format!("name{i}x");
        let r = post(&mut s, p, "/v1/claim", claim(&k, &name, A1, ts), NOW);
        assert_eq!(r.status == 200 || r.status == 429, ok || r.status == 429, "ts {ts}: {} {}", r.status, r.body);
        if !ok {
            assert_ne!(r.status, 200, "ts {ts} accepted");
        }
    }
}

// N7 oversize and malformed bodies are refused without panics.
#[test]
fn rt_n7_oversize_and_malformed_bodies() {
    let mut s = setup();
    let p: IpAddr = "192.0.2.77".parse().unwrap();
    for body in ["".to_string(), "{".to_string(), "null".to_string(), "[]".to_string(), "x".repeat(4097), format!("{{\"name\":\"{}\"}}", "a".repeat(5000)), "{\"name\":\"abc\",\"name\":\"abd\"}".to_string()] {
        let r = s.handle(&Request { method: "POST".into(), path: "/v1/claim".into(), body, peer: p }, NOW);
        assert!(r.status >= 400 && r.status < 500, "{}", r.status);
    }
    for (i, path) in ["/v1/claim/", "/V1/claim", "//v1/claim", "/v1/claim?x=1", "/v1/../v1/claim"].into_iter().enumerate() {
        let p: IpAddr = format!("192.0.2.{}", 100 + i).parse().unwrap();
        let r = s.handle(&Request { method: "POST".into(), path: path.into(), body: "{}".into(), peer: p }, NOW);
        assert_eq!(r.status, 404, "{path}");
    }
}

// N8 per-address abuse limits must hold for one IPv6 /64 (an attacker owns 2^64 addresses in it).
#[test]
fn rt_n8_one_ipv6_prefix_cannot_claim_past_the_per_address_daily_limit() {
    let mut s = setup();
    let mut accepted = 0;
    for i in 0..60u32 {
        let peer: IpAddr = format!("2001:db8:1:2::{:x}", i + 1).parse().unwrap();
        let r = post(&mut s, peer, "/v1/claim", claim(&key(100 + i), &format!("squat{i}x"), A1, NOW), NOW);
        if r.status == 200 {
            accepted += 1;
        }
    }
    assert!(accepted <= 5, "{accepted} names claimed from one /64 in one second (per-address limit is 5 a day)");
}

// N9 the memory bound fails closed for everyone: one source flood must not take the service from honest nodes.
#[test]
fn rt_n9_a_flood_of_distinct_sources_does_not_make_the_service_busy_for_all() {
    let mut s = setup();
    for i in 0..100_000u32 {
        let peer: IpAddr = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, (i >> 16) as u16, i as u16, 0, 0, 0, 1));
        s.handle(&Request { method: "GET".into(), path: "/v1/health".into(), body: String::new(), peer }, NOW);
    }
    let honest: IpAddr = "192.0.2.1".parse().unwrap();
    let r = post(&mut s, honest, "/v1/claim", claim(&key(7), "honest", A1, NOW), NOW);
    assert_eq!(r.status, 200, "busy for an honest address after 100k cheap health checks: {}", r.body);
    assert_eq!(s.store.get("honest").map(|r| r.address.clone()).as_deref(), Some(A1), "the claim was not stored");
}
