//! The DNS-zone writes. The service sets one address record per name with a short lifetime and
//! removes it on release or expiry. The trait is the seam: the tests use [`MemoryZone`], the
//! service binary writes [`ZoneFile`] (an include file an authoritative server loads), and a
//! provider's API would be a third implementation (a later row: it needs a live account).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub trait DnsZone: Send {
    fn set(&mut self, name: &str, address: IpAddr, ttl: u32) -> Result<(), String>;
    fn remove(&mut self, name: &str) -> Result<(), String>;
}

#[derive(Default)]
struct MemoryInner {
    records: BTreeMap<String, (IpAddr, u32)>,
    fail: bool,
    writes: usize,
}

/// A stand-in DNS: records in memory, a handle the test keeps to read them back, and a switch that
/// makes every write fail.
#[derive(Clone, Default)]
pub struct MemoryZone(Arc<Mutex<MemoryInner>>);

impl MemoryZone {
    pub fn new() -> MemoryZone {
        MemoryZone::default()
    }
    pub fn lookup(&self, name: &str) -> Option<(IpAddr, u32)> {
        self.0.lock().unwrap().records.get(name).copied()
    }
    pub fn names(&self) -> Vec<String> {
        self.0.lock().unwrap().records.keys().cloned().collect()
    }
    pub fn set_failing(&self, fail: bool) {
        self.0.lock().unwrap().fail = fail;
    }
    pub fn writes(&self) -> usize {
        self.0.lock().unwrap().writes
    }
}

impl DnsZone for MemoryZone {
    fn set(&mut self, name: &str, address: IpAddr, ttl: u32) -> Result<(), String> {
        let mut g = self.0.lock().unwrap();
        if g.fail {
            return Err("the zone refused the write".into());
        }
        g.writes += 1;
        g.records.insert(name.to_string(), (address, ttl));
        Ok(())
    }
    fn remove(&mut self, name: &str) -> Result<(), String> {
        let mut g = self.0.lock().unwrap();
        if g.fail {
            return Err("the zone refused the write".into());
        }
        g.writes += 1;
        g.records.remove(name);
        Ok(())
    }
}

/// Writes the zone as an include file of `<name> <ttl> IN A|AAAA <address>` lines, replaced
/// atomically on every change.
pub struct ZoneFile {
    path: PathBuf,
    records: BTreeMap<String, (IpAddr, u32)>,
}

impl ZoneFile {
    pub fn new(path: PathBuf) -> ZoneFile {
        ZoneFile { path, records: BTreeMap::new() }
    }

    fn write(&self) -> Result<(), String> {
        let mut text = String::from("; written by the name service; do not edit\n");
        for (name, (addr, ttl)) in &self.records {
            let kind = if addr.is_ipv4() { "A" } else { "AAAA" };
            text.push_str(&format!("{name} {ttl} IN {kind} {addr}\n"));
        }
        crate::store::write_private(&self.path, text.as_bytes())
    }
}

impl DnsZone for ZoneFile {
    fn set(&mut self, name: &str, address: IpAddr, ttl: u32) -> Result<(), String> {
        let old = self.records.insert(name.to_string(), (address, ttl));
        self.write().inspect_err(|_| {
            match old {
                Some(o) => self.records.insert(name.to_string(), o),
                None => self.records.remove(name),
            };
        })
    }
    fn remove(&mut self, name: &str) -> Result<(), String> {
        let old = self.records.remove(name);
        self.write().inspect_err(|_| {
            if let Some(o) = old {
                self.records.insert(name.to_string(), o);
            }
        })
    }
}
