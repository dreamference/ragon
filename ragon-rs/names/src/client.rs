//! The node's `name claim|update|release` (PW-17 to PW-19). The node keeps one signing key and the
//! name it holds in its state folder; every call is signed with the key, so a claim without the
//! key, or an update from another node, is refused by the service.
//!
//! The commands refuse at `/airgapped on` (PW-18, PW-55) before any connection, and `claim` says
//! first that names are public (PW-19). The caller resolves the air-gap level and passes it in:
//! `ragon-admin web public name ...` asks the one reader and runs the `ragon-name` binary
//! (`src/name_main.rs`), which takes anything but an explicit `off` as on.

use crate::http;
use crate::rules;
use crate::store::{private_options, publish, read_private, regular, write_private};
use std::io::{ErrorKind, Write};
use crate::wire::{self, ClaimRequest, ReleaseRequest, UpdateRequest};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const AIRGAPPED_REFUSAL: &str =
    "the name service is not used while /airgapped is on; turn it off to claim, update or release a name";

/// What every name command says before it claims (PW-19).
pub const PUBLIC_NOTICE: &str = "Names are public: certificate transparency logs list every issued certificate, so anyone can see this name.";

pub trait Transport {
    /// The service's address as a record keeps it (see [`http::service_address`]).
    fn service(&self) -> Result<String, String>;
    fn post(&self, path: &str, body: &str) -> Result<(u16, String), String>;
}

pub struct HttpTransport {
    pub base: String,
}

impl Transport for HttpTransport {
    fn service(&self) -> Result<String, String> {
        http::service_address(&self.base)
    }
    fn post(&self, path: &str, body: &str) -> Result<(u16, String), String> {
        http::post(&self.base, path, body)
    }
}

/// A transport with its own TLS roots (a test's stand-in certificate authority, or a pinned one).
pub struct TlsTransport {
    pub base: String,
    pub config: std::sync::Arc<rustls::ClientConfig>,
}

impl Transport for TlsTransport {
    fn service(&self) -> Result<String, String> {
        http::service_address(&self.base)
    }
    fn post(&self, path: &str, body: &str) -> Result<(u16, String), String> {
        http::post_with(&self.base, path, body, Some(&self.config))
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Held {
    pub name: String,
    pub address: String,
    /// The service that holds the name, or was sent the claim. A record without it says nothing
    /// about where the name is, so no answer but a success may drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Last time reserved for a request under the state lock.
    #[serde(default)]
    pub last_signed: Option<u64>,
}

impl Held {
    fn reserve_time(&mut self, path: &Path, now: u64) -> Result<u64, String> {
        // An older client may have saved a reservation made with a badly advanced clock.
        let last = self.last_signed.filter(|t| t.saturating_sub(now) <= crate::service::SKEW_SECS);
        let ts = now.max(last.unwrap_or(now).saturating_add(1));
        if ts.saturating_sub(now) > crate::service::SKEW_SECS {
            return Err("name requests are ahead of the clock; retry later".into());
        }
        self.last_signed = Some(ts);
        write_private(path, &serde_json::to_vec(self).map_err(|e| e.to_string())?)?;
        Ok(ts)
    }

    /// Refuses a command for another service than the record's: that one's "no such name" would
    /// drop the only record of a name that is still published.
    fn check_service(&self, service: &str) -> Result<(), String> {
        match self.service.as_deref() {
            Some(s) if s != service && http::service_address(s).ok().as_deref() != Some(service) => Err(format!("the name {} belongs to the service {s}, not {service}; run the command with that service", self.name)),
            _ => Ok(()),
        }
    }
}

pub struct NodeNames<'a> {
    /// The node's state folder: `name-key` (private) and `name.json`.
    pub dir: PathBuf,
    pub transport: &'a dyn Transport,
    pub airgapped_on: bool,
}

impl NodeNames<'_> {
    fn key_path(&self) -> PathBuf {
        self.dir.join("name-key")
    }
    fn held_path(&self) -> PathBuf {
        self.dir.join("name.json")
    }

    fn pending_path(&self) -> PathBuf {
        self.dir.join("name.pending.json")
    }

    pub fn held(&self) -> Option<Held> {
        self.read_state(&self.held_path()).ok().flatten()
    }

    fn read_state(&self, path: &Path) -> Result<Option<Held>, String> {
        match read_private(path, 4096) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| e.to_string()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn lock(&self) -> Result<std::fs::File, String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let file = private_options().read(true).write(true).create(true)
            .open(self.dir.join("name.lock")).map_err(|e| e.to_string())?;
        regular(&file).and_then(|_| file.lock()).map_err(|e| e.to_string())?;
        Ok(file)
    }

    fn load_key(&self) -> Result<SigningKey, String> {
        let text = read_private(&self.key_path(), 128).map_err(|e| e.to_string())?;
        let seed = wire::from_hex(text.trim()).and_then(|b| <[u8; 32]>::try_from(b).ok()).ok_or("the name key file is damaged")?;
        Ok(SigningKey::from_bytes(&seed))
    }

    fn load_or_make_key(&self) -> Result<SigningKey, String> {
        if std::fs::symlink_metadata(self.key_path()).is_ok() {
            return self.load_key();
        }
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|e| format!("no randomness: {e}"))?;
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        publish(&self.key_path(), wire::to_hex(&seed).as_bytes(), true).map_err(|e| e.to_string())?;
        Ok(SigningKey::from_bytes(&seed))
    }

    fn post_reserved(&self, endpoint: &str, body: &str, path: &Path, previous: Option<&Held>) -> Result<(u16, String), String> {
        let reply = self.transport.post(endpoint, body)?;
        // Only a definitive clock refusal proves that this timestamp was never used.
        // On a lost reply the service may already have accepted it.
        if let Some(record) = previous {
            if reply.0 == 400 && reply.1.len() <= 64 * 1024
                && serde_json::from_str::<serde_json::Value>(&reply.1).is_ok_and(|v| v["error"] == "clock")
            {
                write_private(path, &serde_json::to_vec(record).map_err(|e| e.to_string())?)?;
            }
        }
        Ok(reply)
    }

    fn answer(status: u16, text: &str) -> Result<serde_json::Value, String> {
        if text.len() > 64 * 1024 { return Err("name service response too large".into()); }
        let v: serde_json::Value = serde_json::from_str(text).map_err(|_| format!("the name service answered {status} with no reason"))?;
        if status == 200 && v["ok"] == true {
            Ok(v)
        } else {
            Err(format!("the name service refused ({status}): {}", v["message"].as_str().unwrap_or("no reason given")))
        }
    }

    fn guard(&self) -> Result<(), String> {
        if self.airgapped_on { Err(AIRGAPPED_REFUSAL.into()) } else { Ok(()) }
    }

    /// Claims `name` for the box at `address`. Returns the text to show the user.
    pub fn claim(&self, name: &str, address: &str, now: u64) -> Result<String, String> {
        let done = self.claim_with(name, address, now, display_notice)?;
        Ok(format!("{PUBLIC_NOTICE}\n{done}"))
    }

    pub fn claim_with(&self, name: &str, address: &str, now: u64,
                      notice: impl FnOnce(&str) -> Result<(), String>) -> Result<String, String> {
        self.guard()?;
        let name = name.to_ascii_lowercase();
        rules::check_name(&name).map_err(|e| e.message().to_string())?;
        rules::check_address(address)?;
        let service = self.transport.service()?;
        let _lock = self.lock()?;
        let pending = self.pending_path();
        if let Some(h) = self.read_state(&self.held_path())? {
            return Err(format!("this node already holds the name {}; release it first", h.name));
        }
        let mut candidate = Held { name: name.clone(), address: address.to_string(), service: Some(service.clone()), last_signed: Some(now) };
        let previous = self.read_state(&pending)?;
        if previous.as_ref().is_some_and(|p| p.name != name || p.address != address || p.service.is_none() || p.check_service(&service).is_err()) {
            let p = previous.map(|p| format!("{} at {}, service {}", p.name, p.address, p.service.as_deref().unwrap_or("not recorded"))).unwrap_or_default();
            return Err(format!("retry the pending claim ({p}) before claiming another name, or give it up with `name release`"));
        }
        notice(PUBLIC_NOTICE)?;
        let key = if previous.is_some() { self.load_key()? } else { self.load_or_make_key()? };
        let retry = previous.is_some();
        let now = if let Some(record) = &previous {
            candidate.last_signed = record.last_signed;
            candidate.reserve_time(&pending, now)?
        } else {
            let state = serde_json::to_vec(&candidate).map_err(|e| e.to_string())?;
            publish(&pending, &state, true).map_err(|e| e.to_string())?;
            now
        };
        let req = ClaimRequest {
            name: name.clone(),
            address: address.to_string(),
            public_key: wire::to_hex(key.verifying_key().as_bytes()),
            ts: now,
            signature: wire::sign(&key, "claim", &name, address, now),
        };
        let body = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        let (status, response) = self.post_reserved("/v1/claim", &body, &pending, previous.as_ref())?;
        let v = if status == 409 && retry {
            // Recover an ambiguous submission by demonstrating control of the stored key.
            let update = UpdateRequest { name: name.clone(), address: address.into(), ts: now,
                signature: wire::sign(&key, "update", &name, address, now) };
            let (status, text) = self.post_reserved("/v1/update", &serde_json::to_string(&update).map_err(|e| e.to_string())?, &pending, previous.as_ref())?;
            if status == 403 {
                // The name is held by another key: this pending claim can never complete.
                std::fs::remove_file(&pending).map_err(|e| e.to_string())?;
            }
            Self::answer(status, &text)?
        } else {
            if (400..500).contains(&status) && !retry {
                std::fs::remove_file(&pending).map_err(|e| e.to_string())?;
            }
            Self::answer(status, &response)?
        };
        std::fs::rename(&pending, self.held_path()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        std::fs::File::open(&self.dir).and_then(|f| f.sync_all()).map_err(|e| e.to_string())?;
        Ok(format!("Claimed {}.", v["fqdn"].as_str().unwrap_or(&name)))
    }

    pub fn update(&self, address: &str, now: u64) -> Result<String, String> {
        self.guard()?;
        rules::check_address(address)?;
        let service = self.transport.service()?;
        let _lock = self.lock()?;
        let mut held = self.read_state(&self.held_path())?.ok_or("this node holds no name")?;
        held.check_service(&service)?;
        let key = self.load_key()?;
        let previous = held.clone();
        let path = self.held_path();
        let now = held.reserve_time(&path, now)?;
        let req = UpdateRequest {
            name: held.name.clone(),
            address: address.to_string(),
            ts: now,
            signature: wire::sign(&key, "update", &held.name, address, now),
        };
        let body = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        let (status, text) = self.post_reserved("/v1/update", &body, &path, Some(&previous))?;
        Self::answer(status, &text)?;
        write_private(&self.held_path(), serde_json::to_string(&Held { address: address.to_string(), service: Some(service), ..held.clone() }).unwrap().as_bytes())?;
        Ok(format!("Updated {} to {address}.", held.name))
    }

    /// Releases the held name, or gives up a claim that never got its answer: the service may have
    /// taken that one, so it is asked to release it before the claim is forgotten here.
    pub fn release(&self, now: u64) -> Result<String, String> {
        self.guard()?;
        let service = self.transport.service()?;
        let _lock = self.lock()?;
        let mut path = self.held_path();
        let mut state = self.read_state(&path)?;
        let pending = state.is_none();
        if pending {
            path = self.pending_path();
            state = self.read_state(&path)?;
        }
        let mut held = state.ok_or("this node holds no name")?;
        held.check_service(&service)?;
        let key = self.load_key()?;
        let previous = held.clone();
        let now = held.reserve_time(&path, now)?;
        let req = ReleaseRequest {
            name: held.name.clone(),
            ts: now,
            signature: wire::sign(&key, "release", &held.name, "", now),
        };
        let body = serde_json::to_string(&req).map_err(|e| e.to_string())?;
        let (status, text) = self.post_reserved("/v1/release", &body, &path, Some(&previous))?;
        // A name the service no longer has (expired, or its store was lost) must not pin the hold, nor
        // may a pending claim for a name that another key holds.
        let error = serde_json::from_str::<serde_json::Value>(&text).map_or(serde_json::Value::Null, |v| v["error"].clone());
        let not_ours = held.service.is_some() && ((status == 404 && error == "unknown") || (pending && status == 403 && error == "bad_signature"));
        if !not_ours {
            Self::answer(status, &text).map_err(|e| match held.service {
                Some(_) => e,
                None => format!("{e}. The record {} does not say which service has the name, so it is kept: run the command with the service it was claimed at, or remove the file if no service has the name", path.display()),
            })?;
        }
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
        Ok(if pending { format!("Gave up the pending claim for {}.", held.name) } else { format!("Released {}.", held.name) })
    }
}

fn display_notice(notice: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{notice}").and_then(|_| out.flush()).map_err(|e| e.to_string())
}

/// Runs `claim <name> --address A`, `update --address A` or `release`. The output lines go to
/// stdout on success, the error text to stderr.
pub fn run(args: &[String], n: &NodeNames, now: u64) -> Result<String, String> {
    match args {
        [verb, name, flag, address] if verb == "claim" && !name.starts_with("--") && flag == "--address" => {
            n.claim_with(name, address, now, display_notice)
        }
        [verb, flag, address] if verb == "update" && flag == "--address" => n.update(address, now),
        [verb] if verb == "release" => n.release(now),
        [verb, flag] if verb == "update" && flag == "--address" => Err("--address needs a value".into()),
        [verb, _, flag] if verb == "claim" && flag == "--address" => Err("--address needs a value".into()),
        _ => Err("usage: name claim <name> --address <ip> | name update --address <ip> | name release".into()),
    }
}

pub fn state_file_names(dir: &Path) -> (PathBuf, PathBuf) {
    (dir.join("name-key"), dir.join("name.json"))
}
