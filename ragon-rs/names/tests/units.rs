//! Unit-level checks of the name service's building blocks (rules, wire, limits, store, zone
//! file) that tests/pw4.rs only reaches through the request handler.

use ed25519_dalek::SigningKey;
use ragon_names::dns::{DnsZone, ZoneFile};
use ragon_names::limits::{Counters, Kind, DAY, HOUR};
use ragon_names::rules::{check_address, check_name, NameError};
use ragon_names::store::{Record, Store};
use ragon_names::wire;

fn record(name: &str, key: &str) -> Record {
    Record { name: name.into(), address: "198.51.100.7".into(), public_key: key.into(), updated: 5 }
}

#[test]
fn name_errors_are_told_apart_and_the_squashed_form_is_reserved() {
    assert_eq!(check_name("ab"), Err(NameError::Length));
    assert_eq!(check_name(&"a".repeat(33)), Err(NameError::Length));
    assert_eq!(check_name("Abc"), Err(NameError::Charset));
    assert_eq!(check_name("a_c"), Err(NameError::Charset));
    assert_eq!(check_name("-abc"), Err(NameError::Hyphen));
    assert_eq!(check_name("abc-"), Err(NameError::Hyphen));
    assert_eq!(check_name("a--c"), Err(NameError::Hyphen));
    assert_eq!(check_name("g-i-t-h-u-b"), Err(NameError::Reserved));
    assert_eq!(check_name("git-hub"), Err(NameError::Reserved));
    assert_eq!(check_name("ragon-admin"), Err(NameError::Reserved));
    assert_eq!(check_name("ragon-x"), Err(NameError::Reserved));
    assert_eq!(check_name("a-b"), Ok(()));
    assert_eq!(check_name(&"a".repeat(32)), Ok(()));
    // Every reserved word is itself a refused name when it has a legal length.
    for word in ragon_names::rules::RESERVED.iter().filter(|w| (3..=32).contains(&w.len())) {
        assert_eq!(check_name(word), Err(NameError::Reserved), "{word}");
    }
    for error in [NameError::Length, NameError::Charset, NameError::Hyphen, NameError::Reserved] {
        assert!(!error.message().is_empty());
    }
}

#[test]
fn address_range_edges_follow_the_documented_blocks() {
    for ok in ["100.63.255.255", "100.128.0.0", "223.255.255.255", "1.0.0.1", "::ffff:8.8.8.8", "2606:4700::1"] {
        assert!(check_address(ok).is_ok(), "{ok}");
    }
    for bad in ["100.64.0.0", concat!("100.127.", "255.255"), "240.0.0.1", "0.1.2.3", "::ffff:127.0.0.1", "fdff::1", "febf::1", "fec0::1", "ff00::1", "[::1]", " 8.8.8.8"] {
        assert!(check_address(bad).is_err(), "{bad}");
    }
}

#[test]
fn hex_decoding_is_strict_and_signatures_are_bound_to_operation_and_fields() {
    assert_eq!(wire::from_hex("00ff"), Some(vec![0, 255]));
    assert_eq!(wire::from_hex("00FF"), Some(vec![0, 255]));
    assert_eq!(wire::from_hex(""), Some(vec![]));
    assert_eq!(wire::from_hex("abc"), None);
    assert_eq!(wire::from_hex("zz"), None);
    assert_eq!(wire::from_hex("é1"), None, "a multi-byte character is refused, not sliced");
    assert_eq!(wire::to_hex(&[0, 255, 16]), "00ff10");

    let key = SigningKey::from_bytes(&[9; 32]);
    let public = wire::to_hex(key.verifying_key().as_bytes());
    let sig = wire::sign(&key, "claim", "alpha", "198.51.100.7", 100);
    assert!(wire::verify(&public, &sig, "claim", "alpha", "198.51.100.7", 100));
    assert!(wire::verify(&public, &sig.to_uppercase(), "claim", "alpha", "198.51.100.7", 100));
    for (op, name, addr, ts) in [("update", "alpha", "198.51.100.7", 100), ("claim", "bravo", "198.51.100.7", 100), ("claim", "alpha", "198.51.100.8", 100), ("claim", "alpha", "198.51.100.7", 101)] {
        assert!(!wire::verify(&public, &sig, op, name, addr, ts), "{op} {name} {addr} {ts}");
    }
    assert!(!wire::verify(&public[2..], &sig, "claim", "alpha", "198.51.100.7", 100), "short key");
    assert!(!wire::verify(&public, &sig[2..], "claim", "alpha", "198.51.100.7", 100), "short signature");
    assert!(!wire::verify("not hex", &sig, "claim", "alpha", "198.51.100.7", 100));
    assert_eq!(wire::message("release", "alpha", "", 7), b"ragon-name-v1\nrelease\nalpha\n\n7".to_vec());
}

#[test]
fn counters_count_inside_the_window_and_bound_one_subject() {
    let mut c = Counters::default();
    assert!(c.add(Kind::AddrRequest, "a", 1_000, 10));
    assert!(c.add(Kind::AddrRequest, "a", 1_000 + HOUR - 1, 10));
    assert_eq!(c.count(Kind::AddrRequest, "a", 1_000 + HOUR - 1, HOUR), 2);
    assert_eq!(c.count(Kind::AddrRequest, "a", 1_000 + HOUR, HOUR), 1, "an event exactly one window old no longer counts");
    assert_eq!(c.count(Kind::AddrClaim, "a", 1_000, DAY), 0, "kinds are separate");
    assert_eq!(c.count(Kind::AddrRequest, "b", 1_000, DAY), 0, "subjects are separate");
    // One subject cannot grow its list without bound.
    let mut c = Counters::default();
    let accepted = (0..9000).filter(|_| c.add(Kind::KeyRequest, "k", 50, 10)).count();
    assert_eq!(accepted, 8192);
    // A full table drops expired subjects before it refuses a new one (one of the two slots is kept for
    // request logs).
    let mut c = Counters::default();
    assert!(c.add(Kind::KeyRequest, "old", 0, 2));
    assert!(!c.add(Kind::KeyRequest, "new", 10, 2), "still inside the day");
    assert!(c.add(Kind::KeyRequest, "new", DAY + 1, 2));
    assert_eq!(c.subjects(), 1);
    assert!(c.add(Kind::KeyRequest, "new", DAY + 2, 2), "an existing subject is never refused for the table size");
}

#[test]
fn the_store_survives_a_restart_lowercases_keys_and_never_empties_a_bad_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("names.json");
    {
        let mut store = Store::open(path.clone()).unwrap();
        assert!(store.is_empty());
        store.put(record("alpha", "ABCDEF")).unwrap();
        store.put(record("bravo", "abcdef")).unwrap();
        assert_eq!(store.count_key("abcdef"), 2);
    }
    let mut store = Store::open(path.clone()).unwrap();
    assert_eq!(store.len(), 2);
    assert_eq!(store.get("alpha").unwrap().public_key, "abcdef");
    assert_eq!(store.remove("alpha").unwrap().unwrap().name, "alpha");
    assert!(store.remove("alpha").unwrap().is_none());
    assert_eq!(Store::open(path.clone()).unwrap().len(), 1);

    // A file written by hand with an upper-case key is read back lower-case.
    std::fs::write(&path, r#"[{"name":"c","address":"198.51.100.7","public_key":"AB","updated":1}]"#).unwrap();
    assert_eq!(Store::open(path.clone()).unwrap().get("c").unwrap().public_key, "ab");
    // A file that does not parse, or has a stray field, is an error and is left alone.
    for bad in ["not json", r#"[{"name":"c","address":"a","public_key":"k","updated":1,"email":"x"}]"#] {
        std::fs::write(&path, bad).unwrap();
        assert!(Store::open(path.clone()).is_err(), "{bad}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}

#[test]
fn a_failed_store_write_leaves_the_table_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub").join("names.json");
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    let mut store = Store::open(path.clone()).unwrap();
    store.put(record("alpha", "aa")).unwrap();
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    assert!(store.put(record("bravo", "bb")).is_err());
    assert!(store.get("bravo").is_none());
    let mut changed = record("alpha", "aa");
    changed.address = "198.51.100.9".into();
    assert!(store.put(changed).is_err());
    assert_eq!(store.get("alpha").unwrap().address, "198.51.100.7");
    assert!(store.remove("alpha").is_err());
    assert!(store.get("alpha").is_some(), "a failed removal keeps the record");
}

#[test]
fn the_zone_file_lists_records_sorted_and_rolls_back_a_failed_write() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("z");
    std::fs::create_dir(&sub).unwrap();
    let path = sub.join("zone.inc");
    let mut zone = ZoneFile::new(path.clone());
    zone.set("bravo", "2001:db8::1".parse().unwrap(), 60).unwrap();
    zone.set("alpha", "198.51.100.7".parse().unwrap(), 30).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text, "; written by the name service; do not edit\nalpha 30 IN A 198.51.100.7\nbravo 60 IN AAAA 2001:db8::1\n");
    zone.remove("bravo").unwrap();
    zone.remove("never-there").unwrap();
    assert!(!std::fs::read_to_string(&path).unwrap().contains("bravo"));

    // The directory vanishes: writes fail and the in-memory view is restored, so the next
    // successful write does not carry the failed change.
    std::fs::remove_dir_all(&sub).unwrap();
    assert!(zone.set("charlie", "198.51.100.9".parse().unwrap(), 60).is_err());
    assert!(zone.set("alpha", "198.51.100.8".parse().unwrap(), 60).is_err());
    assert!(zone.remove("alpha").is_err());
    std::fs::create_dir(&sub).unwrap();
    zone.set("delta", "198.51.100.10".parse().unwrap(), 60).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "; written by the name service; do not edit\nalpha 30 IN A 198.51.100.7\ndelta 60 IN A 198.51.100.10\n"
    );
}

#[test]
fn a_project_name_inside_a_word_is_refused() {
    for name in [
        "myragon", "getragon", "myragon2", "myra-gon", "getr-agon", "d-ragon", "my-ragondragon",
        "mydreamference", "my-dreamference", "getdreamference", "my-dream-ference",
    ] {
        assert_eq!(check_name(name), Err(NameError::Reserved), "{name}");
    }
}

#[test]
fn ordinary_words_containing_the_project_name_stay_free() {
    for name in [
        "dragon", "dragons", "dragon2", "dragon-box", "my-dragon", "paragon", "paragons", "tarragon",
        "tarragons", "snapdragon", "snapdragons", "dragonfly", "dragonflies", "dragonfruit",
        "dragonfruits",
    ] {
        assert_eq!(check_name(name), Ok(()), "{name}");
    }
}
