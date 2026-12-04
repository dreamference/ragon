//! Admin API keys (ADMIN_UI §12.6, RQ-41.2, row A17).
//!
//! The credential itself is an API key of the accounts service; this store holds what the page
//! adds to it: the set of catalogue actions the key was minted for and its expiry. A key may hold
//! `read`, `change` and `risky` actions, never one that can resolve to danger (a `when` rule, an
//! `inherit`, a `danger` class) and never a `noKey` one, and lives at most 90 days. `run` refuses a
//! call whose resolved risk is danger and a risky one over the overlay; `admit` reads the minting
//! admin's role live, so a key dies at once when that admin is demoted, disabled or deleted. The
//! store also ties a key to the user it was minted by: another user's key name never matches.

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
    /// A key of that name exists.
    Taken,
    /// No actions, or one the catalogue does not know.
    Actions(String),
    /// An action a key may not hold: `noKey`, or one that can resolve to danger.
    Forbidden(String),
    /// The expiry is not a duration, or is longer than 90 days.
    Expiry,
    /// Too many keys.
    Full,
}

/// One minted key's rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRecord {
    pub name: String,
    pub user_id: String,
    pub actions: BTreeSet<String>,
    pub created: u64,
    pub expires: u64,
}

impl KeyRecord {
    fn to_json(&self) -> Value {
        json!({ "name": self.name, "userId": self.user_id, "actions": self.actions, "created": self.created, "expires": self.expires })
    }

    fn from_json(value: &Value) -> Option<KeyRecord> {
        let text = |field: &str| value.get(field).and_then(Value::as_str).map(str::to_string);
        Some(KeyRecord {
            name: text("name")?,
            user_id: text("userId")?,
            actions: value.get("actions")?.as_array()?.iter().filter_map(|item| item.as_str().map(str::to_string)).collect(),
            created: value.get("created")?.as_u64()?,
            expires: value.get("expires")?.as_u64()?,
        })
    }
}

/// The keys, by (minting admin, key name).
pub struct KeyStore {
    clock: Arc<Clock>,
    path: Option<PathBuf>,
    records: Mutex<BTreeMap<(String, String), KeyRecord>>,
}

impl KeyStore {
    /// `~/.local/state/dreamference/admin-keys.json`; None when there is no home.
    pub fn default_path() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
        Some(PathBuf::from(home).join(".local").join("state").join("dreamference").join("admin-keys.json"))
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

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), KeyRecord>> {
        self.records.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save(&self, records: &BTreeMap<(String, String), KeyRecord>) {
        let Some(path) = self.path.as_deref() else { return };
        let text = Value::Array(records.values().map(KeyRecord::to_json).collect()).to_string();
        if write_private(path, &text).is_err() {
            eprintln!("ragon web: the admin key rules could not be written");
        }
    }

    /// Records the rules of a key the accounts service just made for the admin `user_id`. The caller
    /// has already passed the step-up (and over the overlay the second step) for `admin.key.mint`.
    pub fn mint(&self, catalogue: &AdminCatalogue, user_id: &str, name: &str, actions: &[String], expires: &str) -> Result<KeyRecord, MintError> {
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
            if !catalogue.key_may_hold(action) {
                return Err(MintError::Forbidden(action.clone()));
            }
        }
        let life = duration_seconds(expires).filter(|life| (1..=MAX_LIFE_S).contains(life)).ok_or(MintError::Expiry)?;
        let now = self.clock.now();
        let mut records = self.lock();
        if records.contains_key(&(user_id.to_string(), name.to_string())) {
            return Err(MintError::Taken);
        }
        if records.len() >= MAX_KEYS {
            return Err(MintError::Full);
        }
        let record = KeyRecord { name: name.to_string(), user_id: user_id.to_string(), actions: actions.iter().cloned().collect(), created: now, expires: now + life };
        records.insert((user_id.to_string(), name.to_string()), record.clone());
        self.save(&records);
        Ok(record)
    }

    /// Takes a key's rules away; whether there were any.
    pub fn revoke(&self, user_id: &str, name: &str) -> bool {
        let mut records = self.lock();
        let found = records.remove(&(user_id.to_string(), name.to_string())).is_some();
        if found {
            self.save(&records);
        }
        found
    }

    /// The keys of one admin, never a key value (the store has none).
    pub fn list(&self, user_id: &str) -> Vec<KeyRecord> {
        self.lock().values().filter(|record| record.user_id == user_id).cloned().collect()
    }
}

impl Keys for KeyStore {
    fn allows(&self, key_name: &str, user_id: &str, action: &str) -> bool {
        let now = self.clock.now();
        self.lock().get(&(user_id.to_string(), key_name.to_string())).is_some_and(|record| now < record.expires && record.actions.contains(action))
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
    fn minting_refuses_what_a_key_may_never_hold() {
        let (store, _) = store();
        let catalogue = &Policy::embedded().admin_actions;
        for action in ["node.user.invite", "node.user.key", "node.join-code", "remote.code", "signal.pair-code", "chat.pair-code", "chat.telegram.pair", "backup.destination", "fleet.run", "node.disable", "admin.key.mint"] {
            assert_eq!(store.mint(catalogue, "u1", "ci", &set(&[action]), "1d"), Err(MintError::Forbidden(action.to_string())), "{action}");
        }
        assert!(matches!(store.mint(catalogue, "u1", "ci", &set(&["no.such.action"]), "1d"), Err(MintError::Actions(_))));
        assert!(store.list("u1").is_empty());
    }

    #[test]
    fn every_action_a_key_may_hold_is_accepted_and_none_of_them_can_be_danger() {
        let (store, _) = store();
        let catalogue = &Policy::embedded().admin_actions;
        for (name, entry) in catalogue.actions() {
            if catalogue.key_may_hold(name) {
                assert_ne!(entry["risk"], "danger", "{name}");
                assert!(entry.get("when").is_none() && entry.get("inherit").is_none() && entry.get("noKey").is_none(), "{name}");
                assert!(store.mint(catalogue, "u1", "probe", &set(&[name]), "1d").is_ok(), "{name}");
                assert!(store.revoke("u1", "probe"));
            }
        }
    }

    #[test]
    fn a_key_expires_and_lives_at_most_ninety_days() {
        let (store, clock) = store();
        let catalogue = &Policy::embedded().admin_actions;
        assert_eq!(store.mint(catalogue, "u1", "ci", &set(&["dashboard.summary"]), "91d"), Err(MintError::Expiry));
        assert_eq!(store.mint(catalogue, "u1", "ci", &set(&["dashboard.summary"]), "soon"), Err(MintError::Expiry));
        assert!(store.mint(catalogue, "u1", "ci", &set(&["dashboard.summary"]), "2h").is_ok());
        assert!(store.allows("ci", "u1", "dashboard.summary"));
        assert!(!store.allows("ci", "u1", "node.user.list"));
        assert!(!store.allows("ci", "u2", "dashboard.summary"), "another admin's key name never matches");
        clock.advance(2 * 3600);
        assert!(!store.allows("ci", "u1", "dashboard.summary"));
    }

    #[test]
    fn rules_survive_a_restart_and_a_revoked_key_is_gone() {
        let dir = std::env::temp_dir().join(format!("ragon-keys-{}", std::process::id()));
        let path = dir.join("admin-keys.json");
        let clock = Arc::new(Clock::default());
        let catalogue = &Policy::embedded().admin_actions;
        let first = KeyStore::new(clock.clone(), Some(path.clone()));
        first.mint(catalogue, "u1", "ci", &set(&["dashboard.summary"]), "1d").unwrap();
        assert_eq!(first.mint(catalogue, "u1", "ci", &set(&["dashboard.summary"]), "1d"), Err(MintError::Taken));
        let second = KeyStore::new(clock.clone(), Some(path.clone()));
        assert!(second.allows("ci", "u1", "dashboard.summary"));
        assert!(second.revoke("u1", "ci"));
        assert!(!KeyStore::new(clock, Some(path)).allows("ci", "u1", "dashboard.summary"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_catalogue_action_is_in_the_reference() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("docs").join("dev").join("admin-api.md");
        // A copy of the crate built apart from the repository has no docs folder beside it.
        let Ok(text) = std::fs::read_to_string(path) else { return };
        for name in Policy::embedded().admin_actions.actions().keys() {
            assert!(text.contains(&format!("| `{name}` |")), "{name} is missing from docs/dev/admin-api.md");
        }
    }
}
