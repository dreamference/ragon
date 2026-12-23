//! Startup restore of the zone from the store (`restore_zone`, `reconcile`): the error paths a
//! restart meets, with a zone that refuses writes and a store holding a bad or expired record.

use ragon_names::dns::MemoryZone;
use ragon_names::service::{Config, Service};
use ragon_names::store::{Record, Store};

fn rec(name: &str, address: &str, updated: u64) -> Record {
    Record { name: name.into(), address: address.into(), public_key: String::new(), updated }
}
fn service(records: &[Record], expiry: u64) -> (Service<MemoryZone>, MemoryZone) {
    let zone = MemoryZone::new();
    let mut s = Service::new(Config::new("names.test"), Store::in_memory(), zone.clone());
    s.cfg.expiry_secs = expiry;
    for r in records {
        s.store.put(r.clone()).unwrap();
    }
    (s, zone)
}

#[test]
fn a_restore_refuses_to_serve_when_expired_records_cannot_be_retired() {
    let (mut s, zone) = service(&[rec("stale", "198.51.100.1", 1), rec("fresh", "198.51.100.2", 59)], 60);
    zone.set_failing(true);
    let err = s.restore_zone(61).unwrap_err();
    assert_eq!(err, "expired records could not be retired");
    // The stale name stays in the store for the next sweep; nothing reached the zone.
    assert!(s.store.get("stale").is_some());
    assert!(zone.names().is_empty());
    // Once the zone works again the same restore succeeds and drops only the stale name.
    zone.set_failing(false);
    s.restore_zone(61).unwrap();
    assert!(s.store.get("stale").is_none());
    assert_eq!(zone.names(), ["fresh"]);
}

#[test]
fn a_restore_of_an_empty_store_writes_nothing() {
    let (mut s, zone) = service(&[], 60);
    s.restore_zone(1_000).unwrap();
    assert_eq!(zone.writes(), 0);
}

#[test]
fn a_record_exactly_at_the_expiry_age_is_retired_one_second_earlier_is_kept() {
    let (mut s, zone) = service(&[rec("edge", "198.51.100.3", 100), rec("inside", "198.51.100.4", 101)], 60);
    s.restore_zone(160).unwrap();
    assert!(s.store.get("edge").is_none());
    assert_eq!(zone.names(), ["inside"]);
}

#[test]
fn reconcile_reports_a_stored_address_that_is_not_an_address_and_a_zone_that_refuses() {
    let (mut s, zone) = service(&[rec("broken", "not-an-address", 10)], 60);
    let err = s.reconcile().unwrap_err();
    assert_eq!(err, "stored address of broken is not an address");
    assert_eq!(zone.writes(), 0);

    let (mut s, zone) = service(&[rec("alpha", "198.51.100.5", 10)], 60);
    zone.set_failing(true);
    assert_eq!(s.reconcile().unwrap_err(), "the zone refused the write");
    zone.set_failing(false);
    s.reconcile().unwrap();
    assert_eq!(zone.lookup("alpha").unwrap().0.to_string(), "198.51.100.5");
}
