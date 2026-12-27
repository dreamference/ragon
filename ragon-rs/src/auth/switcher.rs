//! The account switcher's launcher half: `~/.ragon/auth.json` holds every primary's entry and an
//! `active` marker (spec §11). The launcher moves the marker under a lock and never changes another
//! primary's entry; Codex's reader and writer for the layout are patch 0041.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde_json::{Map, Value, json};

/// A lock older than this is a crashed process's, and is taken over.
const STALE_LOCK: Duration = Duration::from_secs(30);

/// The field beside `entries` that keeps an old single-entry file's entry that names no primary, such
/// as an API key. It is no entry: any id could be a primary's, which would then be sent the key.
const UNOWNED: &str = "unowned";

/// Marks `primary_id` active in `auth.json` under `codex_home`.
///
/// No file: a version 2 file with no entries is made, so the first-run sign-in fills the named
/// primary's. A file with no `version` is the old single-entry layout: the entry of another primary
/// is kept beside the marked one, any other is left to Codex.
///
/// # Errors
/// The lock is not taken within ten seconds, or the file cannot be read or written.
pub fn set_active(codex_home: &Path, primary_id: &str) -> anyhow::Result<()> {
    let file = codex_home.join("auth.json");
    let _lock = Lock::take(&codex_home.join("auth.json.lock"))?;
    let current = match std::fs::read_to_string(&file) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("could not read {}", file.display())),
    };
    let Some(updated) = with_active(current.as_deref(), primary_id)? else { return Ok(()) };
    super::pin::write_private(&file, updated.as_bytes())
}

/// The text of the file with `active` set to `primary_id`; `None` when nothing has to be written.
///
/// # Errors
/// The text is not JSON.
pub fn with_active(current: Option<&str>, primary_id: &str) -> anyhow::Result<Option<String>> {
    let mut doc: Value = match current {
        None => json!({ "version": 2, "active": primary_id, "entries": {} }),
        Some(text) => serde_json::from_str(text).context("auth.json is not valid JSON")?,
    };
    let Some(object) = doc.as_object_mut() else { bail!("auth.json is not a JSON object") };
    if object.get("version").and_then(Value::as_u64) != Some(2) {
        // The old layout is one entry, which Codex uses at every primary and replaces at a sign-in.
        // Another primary's gets its own place first; one that names none may be meant for this one.
        return match owner(&doc).filter(|owner| doc.get("version").is_none() && owner != primary_id) {
            Some(owner) => Ok(Some(text_of(&State { active: Some(primary_id.to_string()), entries: Map::from_iter([(owner, doc)]), unowned: None })?)),
            None => Ok(None),
        };
    }
    if current.is_some() && object.get("active").and_then(Value::as_str) == Some(primary_id) && object.contains_key("entries") {
        return Ok(None);
    }
    object.insert("active".into(), Value::String(primary_id.to_string()));
    object.entry("entries").or_insert_with(|| Value::Object(Map::new()));
    Ok(Some(serde_json::to_string_pretty(&doc)? + "\n"))
}

/// What `auth.json` holds: the active primary's id and every entry by primary id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// The primary whose entry Codex uses.
    pub active: Option<String>,
    /// Each primary's entry, exactly as Codex stores one.
    pub entries: Map<String, Value>,
    /// The entry of an old file that names no primary. It is kept and never used.
    pub unowned: Option<Value>,
}

/// Reads `auth.json`. No file, or the old single-entry layout, answers no entries: the old layout
/// belongs to Codex's reader, which keys it by its org claim.
///
/// # Errors
/// The file exists and is not JSON.
pub fn read_state(codex_home: &Path) -> anyhow::Result<State> {
    let file = codex_home.join("auth.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(error) => return Err(error).with_context(|| format!("could not read {}", file.display())),
    };
    let doc: Value = serde_json::from_str(&text).context("auth.json is not valid JSON")?;
    if doc.get("version").and_then(Value::as_u64) != Some(2) {
        return Ok(State::default());
    }
    Ok(State {
        active: doc.get("active").and_then(Value::as_str).map(str::to_string),
        entries: doc.get("entries").and_then(Value::as_object).cloned().unwrap_or_default(),
        unowned: doc.get(UNOWNED).cloned(),
    })
}

/// The primary that issued the tokens of `entry`; `None` for an API key or anybody else's tokens.
fn owner(entry: &Value) -> Option<String> {
    ["/tokens/id_token", "/tokens/access_token"]
        .into_iter()
        .filter_map(|token| super::primary_of(entry.pointer(token)?.as_str()?))
        .find(|id| !id.is_empty())
}

/// What `auth.json` holds, for a caller that writes all of it back: the old layout's entry is under
/// its primary's id, or is the unowned one.
///
/// # Errors
/// The file cannot be read, or its layout is not known: written back, it would lose what it holds.
fn state_to_change(codex_home: &Path) -> anyhow::Result<State> {
    let file = codex_home.join("auth.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(error) => return Err(error).with_context(|| format!("could not read {}", file.display())),
    };
    let doc: Value = serde_json::from_str(&text).context("auth.json is not valid JSON")?;
    let Some(object) = doc.as_object() else { bail!("auth.json is not a JSON object") };
    if object.contains_key("version") {
        let known = object.get("version").and_then(Value::as_u64) == Some(2) && object.get("entries").is_none_or(Value::is_object);
        if !known {
            bail!("{} has a layout this version of ragon does not know, so it was not changed", file.display());
        }
        return read_state(codex_home);
    }
    if object.is_empty() {
        return Ok(State::default());
    }
    Ok(match owner(&doc) {
        Some(owner) => State { active: Some(owner.clone()), entries: Map::from_iter([(owner, doc)]), unowned: None },
        None => State { unowned: Some(doc), ..State::default() },
    })
}

/// Stores `entry` for `primary_id` and makes it active, keeping every other entry, the one of a
/// file in the old single-entry layout included.
///
/// # Errors
/// The lock is not taken, the file cannot be read or written, or its layout is not known.
pub fn save_entry(codex_home: &Path, primary_id: &str, entry: Value) -> anyhow::Result<()> {
    let _lock = Lock::take(&codex_home.join("auth.json.lock"))?;
    let mut state = state_to_change(codex_home)?;
    state.entries.insert(primary_id.to_string(), entry);
    state.active = Some(primary_id.to_string());
    write_state(codex_home, &state)
}

/// Removes the entry of `primary_id` and, when it was the active one, clears the marker.
///
/// # Errors
/// The lock is not taken, the file cannot be read or written, or its layout is not known.
pub fn remove_entry(codex_home: &Path, primary_id: &str) -> anyhow::Result<()> {
    let _lock = Lock::take(&codex_home.join("auth.json.lock"))?;
    let mut state = state_to_change(codex_home)?;
    state.entries.remove(primary_id);
    if state.active.as_deref() == Some(primary_id) {
        state.active = None;
    }
    write_state(codex_home, &state)
}

/// Gives every entry that has no `account_id` the one in its id token, offline. Sign-ins of
/// 0.9.9-rc.1 to rc.3 stored `null`, and Codex never refreshes such an entry (G3). Only a version 2
/// file is touched, only those fields change, and nothing is written when nothing is missing;
/// whether the file changed.
///
/// # Errors
/// The lock is not taken, or the file cannot be read, parsed or written.
pub fn fill_account_ids(codex_home: &Path) -> anyhow::Result<bool> {
    fn fill(doc: &mut Value) -> bool {
        if doc.get("version").and_then(Value::as_u64) != Some(2) {
            return false;
        }
        let Some(entries) = doc.get_mut("entries").and_then(Value::as_object_mut) else { return false };
        entries.values_mut().fold(false, |changed, entry| super::fill_account_id(entry) | changed)
    }
    let file = codex_home.join("auth.json");
    let read = || -> anyhow::Result<Option<Value>> {
        match std::fs::read_to_string(&file) {
            Ok(text) => Ok(Some(serde_json::from_str(&text).context("auth.json is not valid JSON")?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("could not read {}", file.display())),
        }
    };
    // The common case, nothing missing, takes no lock and writes nothing.
    let Some(mut doc) = read()? else { return Ok(false) };
    if !fill(&mut doc) {
        return Ok(false);
    }
    let _lock = Lock::take(&codex_home.join("auth.json.lock"))?;
    let Some(mut doc) = read()? else { return Ok(false) };
    if !fill(&mut doc) {
        return Ok(false);
    }
    super::pin::write_private(&file, (serde_json::to_string_pretty(&doc)? + "\n").as_bytes())?;
    Ok(true)
}

fn write_state(codex_home: &Path, state: &State) -> anyhow::Result<()> {
    super::pin::write_private(&codex_home.join("auth.json"), text_of(state)?.as_bytes())
}

fn text_of(state: &State) -> anyhow::Result<String> {
    let mut doc = json!({ "version": 2, "active": state.active, "entries": state.entries });
    if let Some(unowned) = &state.unowned {
        doc[UNOWNED] = unowned.clone();
    }
    Ok(serde_json::to_string_pretty(&doc)? + "\n")
}

/// An exclusive lock file, released when dropped.
struct Lock(std::path::PathBuf);

impl Lock {
    fn take(path: &Path) -> anyhow::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let started = Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => return Ok(Self(path.to_path_buf())),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(path)
                        .and_then(|meta| meta.modified())
                        .ok()
                        .and_then(|time| time.elapsed().ok())
                        .is_some_and(|age| age > STALE_LOCK);
                    if stale {
                        let _ = std::fs::remove_file(path);
                    } else if started.elapsed() > Duration::from_secs(10) {
                        bail!("{} is locked by another ragon", path.display());
                    } else {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                Err(error) => return Err(error).with_context(|| format!("could not lock {}", path.display())),
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
