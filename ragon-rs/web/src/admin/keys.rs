//! Admin API keys (ADMIN_UI §12.6, RQ-41.2, row A17).
//!
//! The credential itself is an API key of the accounts service; this store holds what the page
//! adds to it: the set of catalogue actions the key was minted for and its expiry. A key may hold
//! `read`, `change` and `risky` actions, never one that can resolve to danger (a `when` rule, an
//! `inherit`, a `danger` class) and never a `noKey` one, and lives at most 90 days. `run` refuses a
//! call whose resolved risk is danger and a risky one over the overlay; `admit` reads the minting
//! admin's role live, and the store drops the admin's records the first time it sees the admin
//! demoted or disabled (and when `run` demotes, disables or removes that person), so a key stays dead
//! when the admin is promoted again. A record is bound to the SHA-256 of the key's value, not to its
//! name, and to the user it was minted by.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use serde_json::Value;
use serde_json::json;

use super::Clock;
use super::Keys;
use super::registry::{Scope, OPERATIONS, Binding};
use crate::policy::AdminCatalogue;
use crate::policy::duration_seconds;

/// The longest a key lives.
pub const MAX_LIFE_S: u64 = 90 * 86400;
/// The most keys one store holds.
const MAX_KEYS: usize = 200;

/// Why a key was not minted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MintError {
    /// The name is out of form (lower-case letters, digits and `-`, 1..63, starting with a letter or digit).
    Name,
    /// A live key of that name exists.
    Taken,
    /// No actions, or one the catalogue does not know.
    Actions(String),
    /// An action a key may not hold: `noKey`, or one that can resolve to danger.
    Forbidden(String),
    /// The expiry is not a duration, or is longer than 90 days.
    Expiry,
    /// Too many live keys.
    Full,
    /// The rules could not be written, so the key was not kept.
    Write(String),
}

/// One minted key's rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRecord {
    pub name: String,
    pub user_id: String,
    /// The admin's user name, so a demotion of that person can drop the record.
    pub username: String,
    /// SHA-256 of the key's value: the record binds to the key itself, not to its name, so a later
    /// key of the same name (or an ordinary key of an admin) never inherits the rules.
    pub key_hash: String,
    pub actions: BTreeSet<String>,
    /// Absent on keys minted under the legacy exact-action policy.
    pub scope: Option<Scope>,
    pub created: u64,
    pub expires: u64,
    /// The last time the key passed a check (kept in memory only).
    pub last_use: Option<u64>,
}

impl KeyRecord {
    fn to_json(&self) -> Value {
        json!({ "name": self.name, "userId": self.user_id, "username": self.username, "keyHash": self.key_hash, "actions": self.actions, "scope": self.scope, "created": self.created, "expires": self.expires })
    }

    /// The record as a list answers it: names, sets and times, never the key or its hash.
    pub fn shown(&self) -> Value {
        json!({ "name": self.name, "actions": self.actions, "scope": self.display_scope(), "legacy": self.scope.is_none(), "created": self.created, "expires": self.expires, "lastUse": self.last_use })
    }

    pub(super) fn permits(&self, catalogue: &AdminCatalogue, op: &super::registry::Operation) -> bool {
        self.actions.contains(&op.id) && match self.scope {
            Some(scope) => scoped_action(catalogue, &op.id, scope),
            None => catalogue.key_may_hold(&op.id) && !op.destructive,
        }
    }

    pub(super) fn display_scope(&self) -> Scope {
        self.scope.unwrap_or_else(|| {
            if self.actions.iter().all(|id| OPERATIONS.iter().any(|op| &op.id == id && op.scope == Some(Scope::Read))) {
                Scope::Read
            } else {
                Scope::Operate
            }
        })
    }

    fn from_json(value: &Value) -> Option<KeyRecord> {
        let text = |field: &str| value.get(field).and_then(Value::as_str).map(str::to_string);
        Some(KeyRecord {
            name: text("name")?,
            user_id: text("userId")?,
            username: text("username").unwrap_or_default(),
            // A record without a hash (written before keys were bound to their value) never matches.
            key_hash: text("keyHash")?,
            actions: value.get("actions")?.as_array()?.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
            scope: match value.get("scope") {
                None | Some(Value::Null) => None,
                Some(value) => Some(serde_json::from_value(value.clone()).ok()?),
            },
            created: value.get("created")?.as_u64()?,
            expires: value.get("expires")?.as_u64()?,
            last_use: None,
        })
    }
}

type Records = BTreeMap<(String, String), KeyRecord>;

/// The keys, by (minting admin, key name).
pub struct KeyStore {
    clock: Arc<Clock>,
    path: Option<PathBuf>,
    records: Mutex<Records>,
}

impl KeyStore {
    /// `~/.local/state/dreamference/admin-keys.json`; None when there is no home.
    pub fn default_path() -> Option<PathBuf> {
        Some(ragon_node_locator::home_dir()?.join(".local").join("state").join("dreamference").join("admin-keys.json"))
    }

    /// A store that keeps its records in `path` (read now), or only in memory.
    pub fn new(clock: Arc<Clock>, path: Option<PathBuf>) -> KeyStore {
        let mut records = BTreeMap::new();
        if let Some(Value::Array(items)) = path.as_deref().and_then(|path| std::fs::read_to_string(path).ok()).and_then(|text| serde_json::from_str(&text).ok()) {
            for record in items.iter().filter_map(KeyRecord::from_json) {
                records.insert((record.user_id.clone(), record.name.clone()), record);
            }
        }
        KeyStore { clock, path, records: Mutex::new(records) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Records> {
        self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(&self, records: &Records) -> std::io::Result<()> {
        let Some(path) = self.path.as_deref() else { return Ok(()) };
        let text = Value::Array(records.values().map(KeyRecord::to_json).collect()).to_string();
        write_private(path, &text)
    }

    /// Whether a key of this form and set could be minted now (everything `mint` checks but the write).
    pub fn check(&self, catalogue: &AdminCatalogue, user_id: &str, name: &str, actions: &[String], expires: &str) -> Result<u64, MintError> {
        self.check_scoped(catalogue, user_id, name, actions, expires, None)
    }

    fn check_scoped(&self, catalogue: &AdminCatalogue, user_id: &str, name: &str, actions: &[String], expires: &str, scope: Option<Scope>) -> Result<u64, MintError> {
        let name_ok = !name.is_empty() && name.len() <= 63 && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !name_ok {
            return Err(MintError::Name);
        }
        if actions.is_empty() {
            return Err(MintError::Actions("none".to_string()));
        }
        for action in actions {
            if !catalogue.actions().contains_key(action) {
                return Err(MintError::Actions(action.chars().take(80).collect()));
            }
            let permitted = match scope {
                None => catalogue.key_may_hold(action),
                Some(scope) => scoped_action(catalogue, action, scope),
            };
            if !permitted {
                return Err(MintError::Forbidden(action.clone()));
            }
        }
        let life = duration_seconds(expires).filter(|life| (1..=MAX_LIFE_S).contains(life)).ok_or(MintError::Expiry)?;
        let now = self.clock.now();
        let records = self.lock();
        if records.get(&(user_id.to_string(), name.to_string())).is_some_and(|record| now < record.expires) {
            return Err(MintError::Taken);
        }
        if records.values().filter(|record| now < record.expires).count() >= MAX_KEYS {
            return Err(MintError::Full);
        }
        Ok(life)
    }

    /// Records the rules of a key the accounts service just made for the admin `user_id`, bound to
    /// `key_hash` (the SHA-256 of the key's value). The caller has already passed the step-up (and
    /// over the overlay the second step) for `admin.key.mint`. Expired records are dropped first,
    /// and a failed write leaves the store as it was.
    #[allow(clippy::too_many_arguments)]
    pub fn mint(&self, catalogue: &AdminCatalogue, user_id: &str, username: &str, name: &str, key_hash: &str, actions: &[String], expires: &str) -> Result<KeyRecord, MintError> {
        self.mint_scoped(catalogue, user_id, username, name, key_hash, actions, expires, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn mint_scoped(&self, catalogue: &AdminCatalogue, user_id: &str, username: &str, name: &str, key_hash: &str, actions: &[String], expires: &str, scope: Option<Scope>) -> Result<KeyRecord, MintError> {
        let now = self.clock.now();
        {
            let mut records = self.lock();
            records.retain(|_, record| now < record.expires);
        }
        let life = self.check_scoped(catalogue, user_id, name, actions, expires, scope)?;
        let mut records = self.lock();
        if records.get(&(user_id.into(), name.into())).is_some_and(|r| now < r.expires) {
            return Err(MintError::Taken);
        }
        if records.values().filter(|r| now < r.expires).count() >= MAX_KEYS {
            return Err(MintError::Full);
        }
        let record = KeyRecord { scope, name: name.to_string(), user_id: user_id.to_string(), username: username.to_string(), key_hash: key_hash.to_string(), actions: actions.iter().cloned().collect(), created: now, expires: now + life, last_use: None };
        let key = (user_id.to_string(), name.to_string());
        let before = records.insert(key.clone(), record.clone());
        if let Err(error) = self.save(&records) {
            match before {
                Some(old) => records.insert(key, old),
                None => records.remove(&key),
            };
            return Err(MintError::Write(error.to_string()));
        }
        Ok(record)
    }

    /// Takes a key's rules away; whether there were any. A failed write keeps the rules and says so.
    pub fn revoke(&self, user_id: &str, name: &str, key_hash: &str) -> Result<bool, String> {
        let mut records = self.lock();
        let key = (user_id.to_string(), name.to_string());
        if !records.get(&key).is_some_and(|record| crate::auth::same_secret(&record.key_hash, key_hash)) {
            return Ok(false);
        }
        let Some(old) = records.remove(&key) else { return Ok(false) };
        if let Err(error) = self.save(&records) {
            records.insert(key, old);
            return Err(error.to_string());
        }
        Ok(true)
    }

    fn forget(&self, matches: impl Fn(&KeyRecord) -> bool) {
        let mut records = self.lock();
        let before = records.len();
        records.retain(|_, record| !matches(record));
        if records.len() != before && self.save(&records).is_err() {
            eprintln!("ragon web: the admin key rules could not be written");
        }
    }

    /// The live keys of one admin, never a key value (the store has none).
    pub fn list(&self, user_id: &str) -> Vec<KeyRecord> {
        let now = self.clock.now();
        self.lock().values().filter(|record| record.user_id == user_id && now < record.expires).cloned().collect()
    }

    /// Every live admin key across all admins, never a key value.
    pub fn list_all(&self) -> Vec<KeyRecord> {
        let now = self.clock.now();
        self.lock().values().filter(|record| now < record.expires).cloned().collect()
    }
}

/// The scope ceiling never grants an action by itself. Credential issuance, root approval,
/// and inherited commands require separate human or target-specific authority.
pub(super) fn scoped_action(catalogue: &AdminCatalogue, action: &str, scope: Scope) -> bool {
    let Some(entry) = catalogue.actions().get(action) else { return false };
    if entry["noKey"] == true || entry["root"] != "none" || entry.get("inherit").is_some()
    {
        return false;
    }
    OPERATIONS.iter().any(|op| op.binding == Binding::Catalogue && op.id == action
        && (!op.destructive || scope == Scope::Admin)
        && op.scope.is_some_and(|minimum| scope >= minimum))
}

impl Keys for KeyStore {
    fn allows(&self, key_name: &str, user_id: &str, key_hash: &str, action: &str) -> bool {
        let now = self.clock.now();
        let mut records = self.lock();
        let Some(record) = records.get_mut(&(user_id.to_string(), key_name.to_string())) else { return false };
        let ok = record.scope.is_none() && now < record.expires && crate::auth::same_secret(&record.key_hash, key_hash) && record.actions.contains(action);
        if ok {
            record.last_use = Some(now);
        }
        ok
    }

    fn scoped_grant(&self, name: &str, user_id: &str, key_hash: &str, action: &str) -> Option<Scope> {
        let now = self.clock.now();
        let mut records = self.lock();
        let record = records.get_mut(&(user_id.into(), name.into()))?;
        let scope = record.scope?;
        if now >= record.expires || !crate::auth::same_secret(&record.key_hash, key_hash)
            || !record.actions.contains(action) {
            return None;
        }
        record.last_use = Some(now);
        Some(scope)
    }

    fn check_mint(&self, catalogue: &AdminCatalogue, user_id: &str, name: &str, actions: &[String], expires: &str, scope: Option<Scope>) -> Result<u64, MintError> {
        let now = self.clock.now();
        self.lock().retain(|_, record| now < record.expires);
        self.check_scoped(catalogue, user_id, name, actions, expires, scope)
    }

    fn record(&self, catalogue: &AdminCatalogue, user_id: &str, username: &str, name: &str, key_hash: &str, actions: &[String], expires: &str, scope: Option<Scope>) -> Result<KeyRecord, MintError> {
        self.mint_scoped(catalogue, user_id, username, name, key_hash, actions, expires, scope)
    }

    fn list(&self, user_id: &str) -> Vec<KeyRecord> {
        KeyStore::list(self, user_id)
    }

    fn list_all(&self) -> Vec<KeyRecord> {
        KeyStore::list_all(self)
    }

    fn revoke(&self, user_id: &str, name: &str, key_hash: &str) -> Result<bool, String> {
        KeyStore::revoke(self, user_id, name, key_hash)
    }

    fn forget_hash(&self, key_hash: &str) {
        self.forget(|record| crate::auth::same_secret(&record.key_hash, key_hash));
    }
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(temp, path)
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    fn store() -> (KeyStore, Arc<Clock>) {
        let clock = Arc::new(Clock::default());
        (KeyStore::new(clock.clone(), None), clock)
    }

    fn set(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    #[ignore = "bug #6203"]
    fn corrupt_store_file_is_not_overwritten_on_mint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("admin-keys.json");
        for contents in [b"[{".as_slice(), b"{}", b"\xc3"] {
            std::fs::write(&path, contents).unwrap();
            let store = KeyStore::new(Arc::new(Clock::default()), Some(path.clone()));
            let catalogue = &Policy::embedded().admin_actions;
            let result = store.mint(catalogue, "principal", "operator", "sample", "digest", &set(&["status"]), "1d");
            assert!(matches!(result, Err(MintError::Write(_))));
            assert_eq!(std::fs::read(&path).unwrap(), contents);
            assert!(store.list_all().is_empty());
        }
    }

    #[test]
    fn persisted_scope_never_upgrades_a_legacy_or_invalid_record() {
        let (store, _) = store();
        let catalogue = &Policy::embedded().admin_actions;
        let old = store.mint(catalogue, "principal", "operator", "legacy", "digest", &set(&["status"]), "1d").unwrap();
        let mut saved = old.to_json();
        saved.as_object_mut().unwrap().remove("scope");
        assert_eq!(KeyRecord::from_json(&saved).unwrap().scope, None);
        saved["scope"] = json!("invalid");
        assert!(KeyRecord::from_json(&saved).is_none());
        let scoped = store.mint_scoped(catalogue, "principal", "operator", "maintenance", "digest", &set(&["node.user.remove"]), "1d", Some(Scope::Admin)).unwrap();
        assert_eq!(KeyRecord::from_json(&scoped.to_json()).unwrap().scope, Some(Scope::Admin));
        assert!(!store.allows("maintenance", "principal", "digest", "node.user.remove"));
        assert_eq!(store.scoped_grant("maintenance", "principal", "other", "node.user.remove"), None);
        assert!(store.revoke("principal","maintenance","digest").unwrap());
        assert_eq!(store.scoped_grant("maintenance", "principal", "digest", "node.user.remove"), None);
        for action in ["admin.key.mint", "remote.code", "node.user.reset", "forge.password", "fleet.run"] {
            assert!(!scoped_action(catalogue, action, Scope::Admin));
        }
    }

    #[test]
    fn minting_refuses_what_a_key_may_never_hold() {
        let (store, _) = store();
        let catalogue = &Policy::embedded().admin_actions;
        for action in ["node.user.invite", "node.user.key", "remote.code", "signal.pair-code", "chat.pair-code", "chat.telegram.pair", "backup.destination", "fleet.run", "node.disable", "admin.key.mint"] {
            assert_eq!(store.mint(catalogue, "u1", "ana", "ci", "hash", &set(&[action]), "1d"), Err(MintError::Forbidden(action.to_string())), "{action}");
        }
        assert!(matches!(store.mint(catalogue, "u1", "ana", "ci", "hash", &set(&["no.such.action"]), "1d"), Err(MintError::Actions(_))));
        assert!(store.list("u1").is_empty());
    }

    #[test]
    fn every_action_a_key_may_hold_is_accepted_and_none_of_them_can_be_danger() {
        let (store, _) = store();
        let catalogue = &Policy::embedded().admin_actions;
        for (name, entry) in catalogue.actions() {
            if catalogue.key_may_hold(name) {
                assert_ne!(entry["risk"], "danger", "{name}");
                assert!(entry["when"].as_array().into_iter().flatten().all(|rule| rule["keyRefused"] == true) && entry.get("inherit").is_none() && entry.get("noKey").is_none(), "{name}");
                assert!(store.mint(catalogue, "u1", "ana", "probe", "hash", &set(&[name]), "1d").is_ok(), "{name}");
                assert!(store.revoke("u1", "probe", "hash").unwrap());
            }
        }
    }

    #[test]
    fn a_key_expires_and_lives_at_most_ninety_days() {
        let (store, clock) = store();
        let catalogue = &Policy::embedded().admin_actions;
        assert_eq!(store.mint(catalogue, "u1", "ana", "ci", "hash", &set(&["dashboard.summary"]), "91d"), Err(MintError::Expiry));
        assert_eq!(store.mint(catalogue, "u1", "ana", "ci", "hash", &set(&["dashboard.summary"]), "soon"), Err(MintError::Expiry));
        assert!(store.mint(catalogue, "u1", "ana", "ci", "hash", &set(&["dashboard.summary"]), "2h").is_ok());
        assert!(store.allows("ci", "u1", "hash", "dashboard.summary"));
        assert!(!store.allows("ci", "u1", "hash", "node.user.list"));
        assert!(!store.allows("ci", "u2", "hash", "dashboard.summary"), "another admin's key name never matches");
        clock.advance(2 * 3600);
        assert!(!store.allows("ci", "u1", "hash", "dashboard.summary"));
    }

    #[test]
    fn rules_survive_a_restart_and_a_revoked_key_is_gone() {
        let dir = std::env::temp_dir().join(format!("ragon-keys-{}", std::process::id()));
        let path = dir.join("admin-keys.json");
        let clock = Arc::new(Clock::default());
        let catalogue = &Policy::embedded().admin_actions;
        let first = KeyStore::new(clock.clone(), Some(path.clone()));
        first.mint(catalogue, "u1", "ana", "ci", "hash", &set(&["dashboard.summary"]), "1d").unwrap();
        assert_eq!(first.mint(catalogue, "u1", "ana", "ci", "hash", &set(&["dashboard.summary"]), "1d"), Err(MintError::Taken));
        let second = KeyStore::new(clock.clone(), Some(path.clone()));
        assert!(second.allows("ci", "u1", "hash", "dashboard.summary"));
        assert!(second.revoke("u1", "ci", "hash").unwrap());
        assert!(!KeyStore::new(clock, Some(path)).allows("ci", "u1", "hash", "dashboard.summary"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_record_is_bound_to_the_key_value_not_to_its_name() {
        let (store, _) = store();
        let catalogue = &Policy::embedded().admin_actions;
        store.mint(catalogue, "u1", "ana", "ci", "hash-a", &set(&["dashboard.summary"]), "1d").unwrap();
        assert!(store.allows("ci", "u1", "hash-a", "dashboard.summary"));
        assert!(!store.allows("ci", "u1", "hash-other", "dashboard.summary"), "a later key of the same name inherits nothing");
        assert!(!store.allows("default", "u1", "hash-a", "dashboard.summary"));
        store.forget_hash("hash-a");
        assert!(!store.allows("ci", "u1", "hash-a", "dashboard.summary"));
    }

    #[test]
    fn an_expired_record_frees_its_name_and_its_place() {
        let (store, clock) = store();
        let catalogue = &Policy::embedded().admin_actions;
        store.mint(catalogue, "u1", "ana", "ci", "h1", &set(&["dashboard.summary"]), "1h").unwrap();
        clock.advance(3601);
        assert!(store.list("u1").is_empty());
        store.mint(catalogue, "u1", "ana", "ci", "h2", &set(&["dashboard.summary"]), "1h").unwrap();
        for index in 0..MAX_KEYS - 1 {
            store.mint(catalogue, "u2", "bo", &format!("k{index}"), "h", &set(&["dashboard.summary"]), "1h").unwrap();
        }
        assert_eq!(store.mint(catalogue, "u2", "bo", "one-more", "h", &set(&["dashboard.summary"]), "1h"), Err(MintError::Full));
        clock.advance(3601);
        store.mint(catalogue, "u2", "bo", "one-more", "h", &set(&["dashboard.summary"]), "1h").unwrap();
        assert_eq!(store.lock().len(), 1, "the expired records were dropped");
    }

    #[test]
    fn a_failed_write_is_returned_and_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("ragon-keys-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The target is a directory, so the rename of the temporary file onto it fails.
        let path = dir.join("admin-keys.json");
        std::fs::create_dir_all(&path).unwrap();
        let store = KeyStore::new(Arc::new(Clock::default()), Some(path));
        let catalogue = &Policy::embedded().admin_actions;
        assert!(matches!(store.mint(catalogue, "u1", "ana", "ci", "h", &set(&["dashboard.summary"]), "1d"), Err(MintError::Write(_))));
        assert!(!store.allows("ci", "u1", "h", "dashboard.summary"), "a key whose rules were not kept does not pass");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_write_on_revoke_keeps_the_rules_and_says_so() {
        let dir = std::env::temp_dir().join(format!("ragon-keys-revoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("admin-keys.json");
        let store = KeyStore::new(Arc::new(Clock::default()), Some(path.clone()));
        let catalogue = &Policy::embedded().admin_actions;
        store.mint(catalogue, "u1", "ana", "ci", "h", &set(&["dashboard.summary"]), "1d").unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        assert!(store.revoke("u1", "ci", "h").is_err());
        assert!(store.allows("ci", "u1", "h", "dashboard.summary"), "the rules stay while the file keeps them");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_catalogue_action_is_in_the_reference() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("docs").join("dev").join("admin-api.md");
        // A copy of the crate built apart from the repository has no docs folder beside it.
        let Ok(mut text) = std::fs::read_to_string(&path) else { return };
        let groups = std::fs::read_to_string(path.with_file_name("admin-api-0.9.11.md"))
            .expect("the 0.9.11 group action reference accompanies the base reference");
        text.push_str(&groups);
        let catalogue = &Policy::embedded().admin_actions;
        let rows: Vec<Vec<&str>> = text.lines().filter(|line| line.starts_with("| `")).map(|line| line.split('|').map(str::trim).collect::<Vec<_>>()).filter(|row| row.get(1).is_some_and(|name| !name.contains(' '))).collect();
        assert_eq!(rows.len(), catalogue.actions().len(), "docs/dev/admin-api.md lists a different number of actions than the catalogue");
        for (name, entry) in catalogue.actions() {
            let row = rows.iter().find(|row| row.get(1) == Some(&format!("`{name}`").as_str())).unwrap_or_else(|| panic!("{name} is missing from docs/dev/admin-api.md"));
            let risk = entry.get("risk").and_then(Value::as_str).unwrap_or_default();
            assert_eq!(row.get(2), Some(&risk), "{name}: the risk column differs from the catalogue");
            let listed = row.get(3).copied().unwrap_or_default();
            assert_eq!(listed == "yes", catalogue.key_may_hold(name), "{name}: the key column differs from the catalogue");
            assert!(listed == "yes" || listed.starts_with("no"), "{name}: the key column is neither yes nor no");
        }
    }
}
