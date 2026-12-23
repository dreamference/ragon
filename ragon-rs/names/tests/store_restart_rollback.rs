//! Error paths and restart behaviour of the name store, the zone file and the expiry sweep:
//! a failed write leaves the table as it was, an unknown field or oversized file is refused,
//! expiry survives a restart, and a zone failure keeps the name for the next sweep.

use ragon_names::dns::{DnsZone, MemoryZone, ZoneFile};
use ragon_names::service::{Config, Service};
use ragon_names::store::{Record, Store};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

const NOW: u64 = 1_800_000_000;

fn dir(label: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let p = std::env::temp_dir().join(format!("ragon-names-srr-{label}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn rec(name: &str, updated: u64) -> Record {
    Record { name: name.into(), address: "198.51.100.7".into(), public_key: "AB".repeat(32), updated }
}

#[test]
fn a_failed_store_write_leaves_the_table_as_it_was() {
    let d = dir("putfail");
    // The directory of the store file does not exist, so every write fails.
    let mut s = Store::open(d.join("gone").join("names.json")).unwrap();
    assert!(s.put(rec("alpha", NOW)).is_err());
    assert!(s.is_empty(), "a new record must not stay after a failed write");

    // A replacement that fails restores the old record.
    let path = d.join("names.json");
    let mut s = Store::open(path.clone()).unwrap();
    s.put(rec("alpha", NOW)).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::remove_dir_all(&d).unwrap(); // the directory vanishes under the running store
    assert!(s.put(rec("alpha", NOW + 5)).is_err());
    assert_eq!(s.get("alpha").unwrap().updated, NOW);
    assert!(s.remove("alpha").is_err());
    assert_eq!(s.len(), 1, "a failed remove keeps the record");
    assert_eq!(s.count_key(&"ab".repeat(32)), 1);
}

#[test]
fn the_store_file_with_an_unknown_field_or_too_large_is_refused() {
    let d = dir("badfile");
    let p = d.join("names.json");
    std::fs::write(&p, r#"[{"name":"a","address":"198.51.100.7","public_key":"ab","updated":1,"email":"x@y"}]"#).unwrap();
    assert!(Store::open(p.clone()).is_err(), "a field beyond PW-15 is refused, not dropped");
    std::fs::write(&p, vec![b' '; 8 * 1024 * 1024 + 1]).unwrap();
    let e = Store::open(p.clone()).err().unwrap();
    assert!(e.contains("too large"), "{e}");
    assert!(std::fs::read(&p).unwrap().len() > 8 * 1024 * 1024, "the file is not emptied");
}

#[cfg(unix)]
#[test]
fn a_store_file_that_is_a_link_or_a_directory_is_refused() {
    let d = dir("link");
    let real = d.join("real.json");
    std::fs::write(&real, "[]").unwrap();
    let link = d.join("names.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(Store::open(link).is_err());
    let sub = d.join("sub.json");
    std::fs::create_dir(&sub).unwrap();
    assert!(Store::open(sub).is_err());
}

#[test]
fn expiry_is_applied_after_a_restart_and_persists() {
    let d = dir("restart");
    let sp = d.join("names.json");
    let zp = d.join("zone.inc");
    let cfg = Config::new("names.test");
    let exp = cfg.expiry_secs;
    {
        let mut st = Store::open(sp.clone()).unwrap();
        st.put(rec("old", NOW)).unwrap();
        st.put(rec("fresh", NOW + exp)).unwrap();
    }
    let mut s = Service::new(cfg, Store::open(sp.clone()).unwrap(), ZoneFile::new(zp.clone()));
    // exactly at the limit the name is retired; one second before it stays
    s.restore_zone(NOW + exp - 1).unwrap();
    assert!(s.store.get("old").is_some());
    s.restore_zone(NOW + exp).unwrap();
    assert!(s.store.get("old").is_none());
    assert!(s.store.get("fresh").is_some());
    let zone = std::fs::read_to_string(&zp).unwrap();
    assert!(zone.contains("fresh ") && !zone.contains("old "), "{zone}");
    // the retirement was persisted
    let again = Store::open(sp).unwrap();
    assert!(again.get("old").is_none() && again.get("fresh").is_some());
}

struct FailingRemove(MemoryZone);
impl DnsZone for FailingRemove {
    fn set(&mut self, n: &str, a: IpAddr, t: u32) -> Result<(), String> { self.0.set(n, a, t) }
    fn remove(&mut self, _: &str) -> Result<(), String> { Err("zone down".into()) }
}

#[test]
fn a_zone_failure_keeps_the_stale_name_and_restore_zone_reports_it() {
    let cfg = Config::new("names.test");
    let exp = cfg.expiry_secs;
    let mut st = Store::in_memory();
    st.put(rec("old", NOW)).unwrap();
    let mut s = Service::new(cfg, st, FailingRemove(MemoryZone::new()));
    assert!(s.sweep(NOW + exp).is_empty());
    assert!(s.store.get("old").is_some(), "the name stays for the next sweep");
    let e = s.restore_zone(NOW + exp).unwrap_err();
    assert!(e.contains("expired records"), "{e}");
}

#[test]
fn a_failed_zone_file_write_restores_the_previous_zone() {
    let d = dir("zonefail");
    let zp = d.join("zone.inc");
    let mut z = ZoneFile::new(zp.clone());
    z.set("alpha", "198.51.100.7".parse().unwrap(), 60).unwrap();
    let before = std::fs::read_to_string(&zp).unwrap();
    std::fs::remove_dir_all(&d).unwrap();
    assert!(z.set("bravo", "198.51.100.8".parse().unwrap(), 60).is_err());
    assert!(z.remove("alpha").is_err());
    // the directory returns: the next write holds alpha and not bravo
    std::fs::create_dir_all(&d).unwrap();
    z.set("charlie", "2001:db8::1".parse().unwrap(), 30).unwrap();
    let text = std::fs::read_to_string(&zp).unwrap();
    assert!(text.contains("alpha 60 IN A 198.51.100.7\n"), "{text}");
    assert!(text.contains("charlie 30 IN AAAA 2001:db8::1\n"), "{text}");
    assert!(!text.contains("bravo"), "{text}");
    assert!(before.contains("alpha"));
}
