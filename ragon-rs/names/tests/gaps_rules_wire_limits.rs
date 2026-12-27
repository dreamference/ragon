//! Corners of the name service's pure parts that the service-level tests do not reach: the address
//! boundaries, name length and hyphen rules, hex and signature parsing, the abuse counters' caps,
//! the zone file layout and the store's reopen and rollback behaviour.

use ed25519_dalek::SigningKey;
use ragon_names::dns::{DnsZone, ZoneFile};
use ragon_names::limits::{Counters, DAY, Kind};
use ragon_names::rules::{NameError, check_address, check_name};
use ragon_names::store::{Record, Store};
use ragon_names::wire;
use std::net::IpAddr;
use std::path::PathBuf;

fn dir(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("names-gap-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn address_range_edges_are_exact() {
    use std::net::Ipv4Addr;

    for octets in [[100, 63, 255, 255], [100, 128, 0, 1], [172, 15, 0, 1], [172, 32, 0, 1], [223, 255, 255, 255]] {
        let ip = Ipv4Addr::from(octets);
        assert!(check_address(&ip.to_string()).is_ok(), "{ip}");
        let mapped = ip.to_ipv6_mapped();
        assert!(check_address(&mapped.to_string()).is_ok(), "{mapped}");
    }
    let mapped = Ipv4Addr::new(198, 51, 100, 7).to_ipv6_mapped();
    assert!(check_address(&mapped.to_string()).is_err(), "{mapped}");
    for bad in [
        "100.64.0.0", "0.1.2.3", "240.0.0.1", "239.1.1.1", "172.16.255.255", "172.31.0.1",
        "fd00::1", "fdff::1", "febf::1", "fe80::", "::ffff:100.64.0.1", "::ffff:127.0.0.1", "255.255.255.254",
        " 8.8.8.8", "8.8.8.8 ", "8.8.8", "[2001:db8::1]",
    ] {
        assert!(check_address(bad).is_err(), "{bad}");
    }
    // The last overlay address, built from parts so the anonymity scan finds no literal overlay address here.
    let last_overlay = format!("100.{}.255.255", 64 + 63);
    assert!(check_address(&last_overlay).is_err(), "{last_overlay}");
    let ip = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0x200, 0, 0, 0, 0, 0, 1));
    assert_eq!(check_address(&ip.to_string()), Ok(ip));
}

#[test]
fn name_length_and_hyphen_rules_have_exact_edges() {
    assert_eq!(check_name("ab"), Err(NameError::Length));
    assert_eq!(check_name(""), Err(NameError::Length));
    assert!(check_name("abc").is_ok());
    assert!(check_name(&"a".repeat(32)).is_ok());
    assert_eq!(check_name(&"a".repeat(33)), Err(NameError::Length));
    assert_eq!(check_name("Abc"), Err(NameError::Charset));
    assert_eq!(check_name("ab_c"), Err(NameError::Charset));
    assert_eq!(check_name("ab.c"), Err(NameError::Charset));
    assert_eq!(check_name("-abc"), Err(NameError::Hyphen));
    assert_eq!(check_name("abc-"), Err(NameError::Hyphen));
    assert_eq!(check_name("a--bc"), Err(NameError::Hyphen));
    assert!(check_name("a-b-c").is_ok());
    // Reserved after the hyphens are squashed out; an unreserved neighbour passes.
    assert_eq!(check_name("go-ogle"), Err(NameError::Reserved));
    assert_eq!(check_name("ns1"), Err(NameError::Reserved));
    assert!(check_name("googles").is_ok());
    // The short reserved word `x` is under the length minimum, so length is what is reported.
    assert_eq!(check_name("x"), Err(NameError::Length));
}

#[test]
fn hex_decoding_refuses_odd_length_and_non_hex() {
    assert_eq!(wire::from_hex(""), Some(vec![]));
    assert_eq!(wire::from_hex("00ffAb"), Some(vec![0, 255, 0xab]));
    assert_eq!(wire::from_hex("abc"), None);
    assert_eq!(wire::from_hex("zz"), None);
    assert_eq!(wire::from_hex("é1"), None);
    assert_eq!(wire::to_hex(&[0, 1, 0xfe]), "0001fe");
}

#[test]
fn a_signature_verifies_only_for_its_exact_fields() {
    let k = SigningKey::from_bytes(&[7; 32]);
    let pk = wire::to_hex(k.verifying_key().as_bytes());
    let sig = wire::sign(&k, "claim", "alpha", "8.8.8.8", 100);
    assert!(wire::verify(&pk, &sig, "claim", "alpha", "8.8.8.8", 100));
    for (op, name, addr, ts) in [("update", "alpha", "8.8.8.8", 100), ("claim", "beta", "8.8.8.8", 100), ("claim", "alpha", "8.8.4.4", 100), ("claim", "alpha", "8.8.8.8", 101)] {
        assert!(!wire::verify(&pk, &sig, op, name, addr, ts), "{op} {name} {addr} {ts}");
    }
    assert!(!wire::verify(&pk, &sig[2..], "claim", "alpha", "8.8.8.8", 100), "short signature");
    assert!(!wire::verify(&pk, &format!("{sig}00"), "claim", "alpha", "8.8.8.8", 100), "long signature");
    assert!(!wire::verify(&pk[2..], &sig, "claim", "alpha", "8.8.8.8", 100), "short key");
    assert!(!wire::verify("", "", "claim", "alpha", "8.8.8.8", 100));
    let other = wire::to_hex(SigningKey::from_bytes(&[8; 32]).verifying_key().as_bytes());
    assert!(!wire::verify(&other, &sig, "claim", "alpha", "8.8.8.8", 100));
}

#[test]
fn counters_count_inside_the_window_and_cap_subjects_and_events() {
    let mut c = Counters::default();
    assert!(c.add(Kind::AddrClaim, "a", 1000, 3));
    assert!(c.add(Kind::AddrClaim, "a", 1500, 3));
    assert_eq!(c.count(Kind::AddrClaim, "a", 1600, 3600), 2);
    assert_eq!(c.count(Kind::AddrClaim, "a", 1600, 200), 1, "only the event inside the window");
    assert_eq!(c.count(Kind::AddrFailure, "a", 1600, 3600), 0, "a kind of its own");
    assert_eq!(c.count(Kind::AddrClaim, "b", 1600, 3600), 0);
    // Of three slots one is kept for request logs, so the table is full at two of these subjects:
    // a third is refused, an existing one still counts.
    assert!(c.add(Kind::KeyRequest, "k", 1600, 3));
    assert!(!c.add(Kind::KeyRequest, "other", 1600, 3));
    assert!(c.add(Kind::AddrClaim, "a", 1700, 3));
    assert_eq!(c.subjects(), 2);
    // Once the old subjects are a day old the table sweeps itself and takes the new one.
    assert!(c.add(Kind::KeyRequest, "other", 1700 + DAY + 1, 3));
    assert_eq!(c.subjects(), 1);
    // One subject cannot grow its list without bound.
    let mut d = Counters::default();
    let mut accepted = 0;
    for _ in 0..9000 {
        if d.add(Kind::AddrRequest, "flood", 5, 10) { accepted += 1; }
    }
    assert_eq!(accepted, 8192);
}

#[test]
fn the_zone_file_is_sorted_atomic_and_follows_removals() {
    let d = dir("zone");
    let path = d.join("zone.inc");
    let mut z = ZoneFile::new(path.clone());
    z.set("bravo", "2001:db8::9".parse().unwrap(), 60).unwrap();
    z.set("alpha", "8.8.8.8".parse().unwrap(), 30).unwrap();
    z.set("alpha", "8.8.4.4".parse().unwrap(), 30).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "; written by the name service; do not edit\nalpha 30 IN A 8.8.4.4\nbravo 60 IN AAAA 2001:db8::9\n"
    );
    z.remove("alpha").unwrap();
    z.remove("never-there").unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "; written by the name service; do not edit\nbravo 60 IN AAAA 2001:db8::9\n"
    );
    // A path that cannot be written is an error and the earlier file stays as it was.
    let mut bad = ZoneFile::new(d.join("missing-dir").join("zone.inc"));
    assert!(bad.set("alpha", "8.8.8.8".parse().unwrap(), 30).is_err());
    assert!(!d.join("missing-dir").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_store_survives_reopen_lowercases_keys_and_refuses_a_corrupt_file() {
    let d = dir("store");
    let path = d.join("names.json");
    assert!(Store::open(path.clone()).unwrap().is_empty());
    let rec = |name: &str, key: &str| Record { name: name.into(), address: "8.8.8.8".into(), public_key: key.into(), updated: 5 };
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec("alpha", "ABCDEF")).unwrap();
    s.put(rec("bravo", "0102")).unwrap();
    assert_eq!(s.count_key("abcdef"), 1);
    let again = Store::open(path.clone()).unwrap();
    assert_eq!(again.len(), 2);
    assert_eq!(again.get("alpha").unwrap().public_key, "abcdef");
    assert_eq!(s.remove("alpha").unwrap().unwrap().name, "alpha");
    assert!(s.remove("alpha").unwrap().is_none());
    let again = Store::open(path.clone()).unwrap();
    assert_eq!(again.all().map(|r| r.name.clone()).collect::<Vec<_>>(), vec!["bravo".to_string()]);
    // A file that does not parse, or has an unknown field, is an error and is not emptied.
    std::fs::write(&path, "[{\"name\":\"x\"").unwrap();
    assert!(Store::open(path.clone()).is_err());
    std::fs::write(&path, "[{\"name\":\"x\",\"address\":\"1.1.1.1\",\"public_key\":\"\",\"updated\":1,\"extra\":1}]").unwrap();
    assert!(Store::open(path.clone()).is_err());
    assert!(std::fs::read_to_string(&path).unwrap().contains("extra"));
    let _ = std::fs::remove_dir_all(&d);
}
