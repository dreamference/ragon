//! The name service over a stand-in stream, and the paths that keep or refuse the zone when it is
//! rebuilt: reconcile with a bad stored address or a failing zone, and the zone file's address kinds.

use ragon_names::dns::{DnsZone, MemoryZone, ZoneFile};
use ragon_names::http::handle_stream;
use ragon_names::service::{Config, Service};
use ragon_names::store::{Record, Store};
use std::io::{Cursor, Read, Write};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

struct Fake {
    input: Cursor<Vec<u8>>,
    out: Vec<u8>,
}
impl Read for Fake {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(b)
    }
}
impl Write for Fake {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.out.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn svc() -> Arc<Mutex<Service<MemoryZone>>> {
    Arc::new(Mutex::new(Service::new(Config::new("names.test"), Store::in_memory(), MemoryZone::new())))
}
fn ask(s: &Arc<Mutex<Service<MemoryZone>>>, raw: &str) -> String {
    let f = Fake { input: Cursor::new(raw.as_bytes().to_vec()), out: Vec::new() };
    let peer: IpAddr = "203.0.113.9".parse().unwrap();
    String::from_utf8(handle_stream(f, peer, s).out).unwrap()
}
fn rec(name: &str, address: &str, updated: u64) -> Record {
    Record { name: name.into(), address: address.into(), public_key: String::new(), updated }
}

#[test]
fn a_stream_request_gets_a_framed_json_response() {
    let s = svc();
    let out = ask(&s, "GET /v1/health HTTP/1.1\r\n\r\n");
    assert!(out.starts_with("HTTP/1.1 200 OK\r\n"), "{out}");
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("Content-Type: application/json"));
    assert!(head.contains("Connection: close"));
    assert!(head.contains(&format!("Content-Length: {}", body.len())));
    assert_eq!(serde_json::from_str::<serde_json::Value>(body).unwrap()["ok"], true);
}

#[test]
fn a_refusal_carries_its_status_line_and_a_malformed_request_gets_nothing() {
    let s = svc();
    let out = ask(&s, "PUT /v1/claim HTTP/1.1\r\n\r\n");
    assert!(out.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"), "{out}");
    assert!(out.contains("\"ok\":false"));
    // No complete header block, a repeated length and an over-size body are dropped without a reply.
    for raw in ["POST /v1/claim HTTP/1.1\r\nX: y", "POST /v1/claim HTTP/1.1\r\nContent-Length: 4097\r\n\r\n", ""] {
        assert_eq!(ask(&s, raw), "", "{raw:?}");
    }
}

#[test]
fn reconcile_stops_on_a_stored_address_that_is_not_an_address() {
    let z = MemoryZone::new();
    let mut s = Service::new(Config::new("names.test"), Store::in_memory(), z.clone());
    s.store.put(rec("broken", "not-an-ip", 1)).unwrap();
    let err = s.reconcile().unwrap_err();
    assert!(err.contains("broken"), "{err}");
    assert!(z.lookup("broken").is_none());
}

#[test]
fn a_failing_zone_fails_reconcile_and_restore_but_loses_no_record() {
    let z = MemoryZone::new();
    let mut s = Service::new(Config::new("names.test"), Store::in_memory(), z.clone());
    s.cfg.expiry_secs = 100;
    s.store.put(rec("fresh", "8.8.8.8", 95)).unwrap();
    s.store.put(rec("stale", "8.8.4.4", 1)).unwrap();
    z.set_failing(true);
    assert!(s.restore_zone(101).is_err(), "the stale record cannot be retired");
    assert!(s.store.get("stale").is_some() && s.store.get("fresh").is_some());
    assert!(s.reconcile().is_err());
    z.set_failing(false);
    s.restore_zone(101).unwrap();
    assert!(s.store.get("stale").is_none());
    assert_eq!(z.lookup("fresh").unwrap().0, "8.8.8.8".parse::<IpAddr>().unwrap());
    assert_eq!(z.lookup("fresh").unwrap().1, s.cfg.ttl);
}

#[test]
fn the_zone_file_writes_aaaa_for_v6_and_fails_when_it_cannot_write() {
    let dir = std::env::temp_dir().join(format!("names-gap-zf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("zone.inc");
    let mut z = ZoneFile::new(path.clone());
    z.set("six", "2001:db8::7".parse().unwrap(), 30).unwrap();
    z.set("four", "8.8.8.8".parse().unwrap(), 60).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("six 30 IN AAAA 2001:db8::7\n"), "{text}");
    assert!(text.contains("four 60 IN A 8.8.8.8\n"), "{text}");
    let mut bad = ZoneFile::new(dir.join("missing").join("zone.inc"));
    assert!(bad.set("x", "8.8.8.8".parse().unwrap(), 60).is_err());
    assert!(bad.remove("x").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
