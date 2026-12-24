//! The API as a pure handler: a request (method, path, body, the socket's peer address) and a
//! clock value in, a response out. The service trusts only the socket's peer address for its
//! per-address counters (never a forwarded header: the spec has no proxy in front of it).
//!
//! Routes (POST, JSON): `/v1/claim`, `/v1/update`, `/v1/release`; `GET /v1/health`.
//! Every mutation is signed by the node's key (`wire::message`); a claim carries the key, the
//! later calls are checked against the key the store holds.

use crate::dns::DnsZone;
use crate::limits::{Counters, DAY, HOUR, Kind, LimitConfig};
use crate::rules;
use crate::store::{Record, Store};
use crate::wire::{self, ClaimRequest, ReleaseRequest, UpdateRequest};
use std::net::IpAddr;

pub const MAX_BODY: usize = 4096;
/// An unused name is released after 90 days without an update (PW-17).
pub const EXPIRY_SECS: u64 = 90 * DAY;
/// How far a signed time may differ from the service's clock.
pub const SKEW_SECS: u64 = 300;

#[derive(Debug, Clone)]
pub struct Config {
    /// The zone's suffix, for example `names.example`; the answer shows `<name>.<zone>`.
    pub zone: String,
    /// The address records' lifetime, short so an address change takes effect quickly.
    pub ttl: u32,
    pub expiry_secs: u64,
    pub limits: LimitConfig,
}

impl Config {
    pub fn new(zone: &str) -> Config {
        Config { zone: zone.to_string(), ttl: 60, expiry_secs: EXPIRY_SECS, limits: LimitConfig::default() }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: String,
    pub peer: IpAddr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

fn fail(status: u16, code: &str, message: &str) -> Response {
    Response {
        status,
        body: serde_json::json!({"ok": false, "error": code, "message": message}).to_string(),
    }
}

pub struct Service<Z: DnsZone> {
    pub cfg: Config,
    pub store: Store,
    pub zone: Z,
    counters: Counters,
    last_sweep: u64,
}

impl<Z: DnsZone> Service<Z> {
    pub fn new(cfg: Config, store: Store, zone: Z) -> Service<Z> {
        Service { cfg, store, zone, counters: Counters::default(), last_sweep: 0 }
    }

    /// Claims counted today for a source address (a test reads it).
    pub fn claims_today(&self, peer: IpAddr, now: u64) -> usize {
        self.counters.count(Kind::AddrClaim, &crate::limits::addr_key(peer), now, DAY)
    }

    /// How many counters (one per kind and address or key) the abuse table holds now (a test reads it).
    pub fn counter_subjects(&self) -> usize {
        self.counters.subjects()
    }

    /// Writes every stored record into the zone (at start, after the zone was lost).
    pub fn reconcile(&mut self) -> Result<(), String> {
        let list: Vec<Record> = self.store.all().cloned().collect();
        for r in list {
            let ip = r.address.parse().map_err(|_| format!("stored address of {} is not an address", r.name))?;
            self.zone.set(&r.name, ip, self.cfg.ttl)?;
        }
        Ok(())
    }

    pub fn restore_zone(&mut self, now: u64) -> Result<(), String> {
        self.sweep(now);
        if self.store.all().any(|r| now.saturating_sub(r.updated) >= self.cfg.expiry_secs) {
            return Err("expired records could not be retired".into());
        }
        self.reconcile()
    }

    /// Releases every name unused for the expiry period. A name whose zone removal fails stays,
    /// and the next sweep tries again. Returns the names released.
    pub fn sweep(&mut self, now: u64) -> Vec<String> {
        self.last_sweep = now;
        self.counters.gc_if_due(now);
        let stale: Vec<String> = self
            .store
            .all()
            .filter(|r| now.saturating_sub(r.updated) >= self.cfg.expiry_secs)
            .map(|r| r.name.clone())
            .collect();
        let mut gone = Vec::new();
        for name in stale {
            if self.zone.remove(&name).is_ok() && self.store.remove(&name).is_ok() {
                gone.push(name);
            }
        }
        gone
    }

    pub fn handle(&mut self, req: &Request, now: u64) -> Response {
        if now.saturating_sub(self.last_sweep) >= 60 {
            self.sweep(now);
        }
        let peer = crate::limits::addr_key(req.peer);
        let lim = self.cfg.limits;
        if self.counters.count(Kind::AddrFailure, &peer, now, DAY) >= lim.addr_failures_per_day
            || self.counters.count(Kind::AddrRequest, &peer, now, HOUR) >= lim.addr_requests_per_hour
        {
            return fail(429, "rate_limited", "too many requests from this address");
        }
        if !self.counters.add(Kind::AddrRequest, &peer, now, lim.max_subjects) {
            return fail(503, "busy", "the service is busy");
        }
        if req.method == "GET" && req.path == "/v1/health" {
            return Response { status: 200, body: serde_json::json!({"ok": true}).to_string() };
        }
        // Fail closed: a request whose refusal could not be counted against its address would let
        // that address probe without ever reaching its failure budget, so with no room to account
        // for it the request is not served (health, above, always is).
        if !self.counters.admit(Kind::AddrFailure, &peer, now, lim.max_subjects) {
            return fail(503, "busy", "the service is busy");
        }
        if req.method != "POST" {
            return self.refuse(&peer, now, 405, "method", "use POST");
        }
        if req.body.len() > MAX_BODY {
            return self.refuse(&peer, now, 413, "too_large", "the request is too large");
        }
        match req.path.as_str() {
            "/v1/claim" => match serde_json::from_str::<ClaimRequest>(&req.body) {
                Ok(c) => self.claim(&peer, c, now),
                Err(_) => self.refuse(&peer, now, 400, "bad_request", "the request is not a claim"),
            },
            "/v1/update" => match serde_json::from_str::<UpdateRequest>(&req.body) {
                Ok(u) => self.update(&peer, u, now),
                Err(_) => self.refuse(&peer, now, 400, "bad_request", "the request is not an update"),
            },
            "/v1/release" => match serde_json::from_str::<ReleaseRequest>(&req.body) {
                Ok(r) => self.release(&peer, r, now),
                Err(_) => self.refuse(&peer, now, 400, "bad_request", "the request is not a release"),
            },
            _ => self.refuse(&peer, now, 404, "not_found", "no such route"),
        }
    }

    /// A refusal that counts against the address.
    fn refuse(&mut self, peer: &str, now: u64, status: u16, code: &str, message: &str) -> Response {
        self.counters.add(Kind::AddrFailure, peer, now, self.cfg.limits.max_subjects);
        fail(status, code, message)
    }

    fn fresh(&self, ts: u64, now: u64) -> bool {
        ts.abs_diff(now) <= SKEW_SECS
    }

    fn key_budget(&mut self, key: &str, now: u64) -> Result<(), Response> {
        let lim = self.cfg.limits;
        if self.counters.count(Kind::KeyRequest, key, now, HOUR) >= lim.key_requests_per_hour {
            return Err(fail(429, "rate_limited", "too many requests for this key"));
        }
        if !self.counters.add(Kind::KeyRequest, key, now, lim.max_subjects) {
            return Err(fail(503, "busy", "the service is busy"));
        }
        Ok(())
    }

    fn ok(&self, rec: &Record) -> Response {
        Response {
            status: 200,
            body: serde_json::json!({
                "ok": true,
                "name": rec.name,
                "fqdn": format!("{}.{}", rec.name, self.cfg.zone),
                "address": rec.address,
                "expires": rec.updated.saturating_add(self.cfg.expiry_secs),
            })
            .to_string(),
        }
    }

    fn claim(&mut self, peer: &str, mut c: ClaimRequest, now: u64) -> Response {
        if let Err(e) = rules::check_name(&c.name) {
            let code = if e == rules::NameError::Reserved { "reserved" } else { "bad_name" };
            return self.refuse(peer, now, 422, code, e.message());
        }
        let ip = match rules::check_address(&c.address) {
            Ok(ip) => ip,
            Err(m) => return self.refuse(peer, now, 422, "bad_address", m),
        };
        if !self.fresh(c.ts, now) {
            return self.refuse(peer, now, 400, "clock", "the signed time is too far from the service's clock");
        }
        if !wire::verify(&c.public_key, &c.signature, "claim", &c.name, &c.address, c.ts) {
            return self.refuse(peer, now, 403, "bad_signature", "the signature does not verify with the key");
        }
        c.public_key.make_ascii_lowercase();
        let lim = self.cfg.limits;
        if self.counters.count(Kind::AddrClaim, peer, now, DAY) >= lim.addr_claims_per_day {
            return fail(429, "rate_limited", "too many claims from this address today");
        }
        if let Err(r) = self.key_budget(&c.public_key, now) {
            return r;
        }
        // The signature has verified, so the key is a real key; its holdings are checked next.
        if self.store.get(&c.name).is_some() {
            return fail(409, "taken", "that name is already claimed");
        }
        if self.store.count_key(&c.public_key) >= lim.max_names_per_key {
            return fail(429, "too_many_names", "this key already holds the most names it may");
        }
        // A claim that cannot be counted is refused, never published free.
        if !self.counters.add(Kind::AddrClaim, peer, now, lim.max_subjects) {
            return fail(503, "busy", "the service is busy");
        }
        let rec = Record { name: c.name.clone(), address: c.address, public_key: c.public_key, updated: c.ts };
        if let Err(e) = self.zone.set(&rec.name, ip, self.cfg.ttl) {
            return fail(503, "zone", &format!("the zone could not be written: {e}"));
        }
        if let Err(e) = self.store.put(rec.clone()) {
            let _ = self.zone.remove(&rec.name);
            return fail(503, "store", &format!("the claim could not be stored: {e}"));
        }
        self.ok(&rec)
    }

    fn update(&mut self, peer: &str, u: UpdateRequest, now: u64) -> Response {
        let Some(old) = self.store.get(&u.name).cloned() else {
            return self.refuse(peer, now, 404, "unknown", "no such name");
        };
        if !self.fresh(u.ts, now) {
            return self.refuse(peer, now, 400, "clock", "the signed time is too far from the service's clock");
        }
        if !wire::verify(&old.public_key, &u.signature, "update", &u.name, &u.address, u.ts) {
            return self.refuse(peer, now, 403, "bad_signature", "the signature does not verify with the name's key");
        }
        // A replayed update carries a time no later than the last one the store saw.
        if u.ts <= old.updated {
            return fail(409, "stale", "the signed time is not later than the last update");
        }
        let ip = match rules::check_address(&u.address) {
            Ok(ip) => ip,
            Err(m) => return fail(422, "bad_address", m),
        };
        if let Err(r) = self.key_budget(&old.public_key, now) {
            return r;
        }
        let new = Record { address: u.address, updated: u.ts, ..old.clone() };
        if let Err(e) = self.zone.set(&new.name, ip, self.cfg.ttl) {
            return fail(503, "zone", &format!("the zone could not be written: {e}"));
        }
        if let Err(e) = self.store.put(new.clone()) {
            if let Ok(old_ip) = old.address.parse() {
                let _ = self.zone.set(&old.name, old_ip, self.cfg.ttl);
            }
            return fail(503, "store", &format!("the update could not be stored: {e}"));
        }
        self.ok(&new)
    }

    fn release(&mut self, peer: &str, r: ReleaseRequest, now: u64) -> Response {
        let Some(old) = self.store.get(&r.name).cloned() else {
            return self.refuse(peer, now, 404, "unknown", "no such name");
        };
        if !self.fresh(r.ts, now) {
            return self.refuse(peer, now, 400, "clock", "the signed time is too far from the service's clock");
        }
        if !wire::verify(&old.public_key, &r.signature, "release", &r.name, "", r.ts) {
            return self.refuse(peer, now, 403, "bad_signature", "the signature does not verify with the name's key");
        }
        if r.ts <= old.updated {
            return fail(409, "stale", "the signed time is not later than the last update");
        }
        if let Err(resp) = self.key_budget(&old.public_key, now) {
            return resp;
        }
        if let Err(e) = self.zone.remove(&old.name) {
            return fail(503, "zone", &format!("the zone could not be written: {e}"));
        }
        if let Err(e) = self.store.remove(&old.name) {
            if let Ok(ip) = old.address.parse() {
                let _ = self.zone.set(&old.name, ip, self.cfg.ttl);
            }
            return fail(503, "store", &format!("the release could not be stored: {e}"));
        }
        Response { status: 200, body: serde_json::json!({"ok": true, "name": old.name}).to_string() }
    }
}
