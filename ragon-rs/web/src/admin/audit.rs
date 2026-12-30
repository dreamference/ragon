//! The admin audit, written from the routes (ADMIN_UI §10.4, RQ-14.1). One JSON line for every
//! admin request, in the format `dreamference/audit/admin_audit.py` (`AdminAudit`) reads, to
//! `~/.local/state/dreamference/admin-audit.jsonl`. The line never holds a password, a token, a key,
//! a `once` value or a log line: every `secret` input is written as `<secret>`, and the inputs of
//! a request that failed its checks are not written at all.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::policy::AdminCatalogue;

/// What every secret input is written as.
pub const SECRET: &str = "<secret>";
pub const UPLOAD: &str = "<upload>";
const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
const KEEP_DAYS: i64 = 90;
const PRUNE_EVERY: Duration = Duration::from_secs(3600);

/// Where the audit lines go.
pub trait AuditSink: Send + Sync {
    /// Writes one line.
    fn record(&self, line: &Value);
}

/// The audit file.
pub struct AuditFile {
    path: PathBuf,
    last_prune: Mutex<Option<Instant>>,
}

impl AuditFile {
    pub fn new(path: PathBuf) -> AuditFile {
        AuditFile { path, last_prune: Mutex::new(None) }
    }

    /// `~/.local/state/dreamference/admin-audit.jsonl`; None when there is no home.
    pub fn default_path() -> Option<PathBuf> {
        Some(ragon_node_locator::home_dir()?.join(".local").join("state").join("dreamference").join("admin-audit.jsonl"))
    }
}

#[cfg(unix)]
fn with_audit_lock<T>(path: &Path, work: impl FnOnce(&mut File) -> io::Result<T>) -> io::Result<T> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    // Match Python's lock on the live inode. A writer waiting over a rename retries on the new file.
    loop {
        let mut file = OpenOptions::new().read(true).append(true).create(true).mode(0o600).open(path)?;
        file.lock()?;
        let opened = file.metadata()?;
        match std::fs::metadata(path) {
            Ok(live) if live.ino() == opened.ino() && live.dev() == opened.dev() => return work(&mut file),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
}

/// On Windows the sidecar lock overlaps the byte Python locks while writing, rotating or pruning.
#[cfg(not(unix))]
fn with_audit_lock<T>(path: &Path, work: impl FnOnce(&mut File) -> io::Result<T>) -> io::Result<T> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".lock");
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(path.with_file_name(name))?;
    lock.lock()?;
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    work(&mut file)
}

fn rotate(path: &Path, now: OffsetDateTime) -> io::Result<()> {
    let timestamp = stamp(now.unix_timestamp().try_into().unwrap_or_default());
    let suffix = timestamp.trim_end_matches('Z').replace(['-', ':'], "");
    let mut base = path.file_name().unwrap_or_default().to_os_string();
    base.push(format!(".{suffix}"));
    let mut target = path.with_file_name(&base);
    let mut serial = 1;
    while target.try_exists()? {
        let mut name = base.clone();
        name.push(format!("-{serial}"));
        target = path.with_file_name(name);
        serial += 1;
    }
    std::fs::rename(path, target)
}

fn append(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    loop {
        let written = with_audit_lock(path, |file| {
            let size = file.metadata()?.len();
            if size > 0 && size.saturating_add(text.len() as u64) > ROTATE_BYTES {
                rotate(path, OffsetDateTime::now_utc())?;
                return Ok(false);
            }
            file.write_all(text.as_bytes())?;
            Ok(true)
        })?;
        if written {
            return Ok(());
        }
    }
}

/// The files named by either writer, oldest rotation first and the live file last.
pub(super) fn audit_files(path: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Some(parent) = path.parent()
        && let Some(base) = path.file_name().and_then(|name| name.to_str())
        && let Ok(entries) = std::fs::read_dir(parent)
    {
        let prefix = format!("{base}.");
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let name = entry.file_name();
            if let Some(suffix) = name.to_str().and_then(|name| name.strip_prefix(&prefix)) {
                let (timestamp, serial) = suffix.split_once('-').unwrap_or((suffix, ""));
                if timestamp.len() == 15
                    && timestamp.bytes().enumerate().all(|(i, b)| if i == 8 { b == b'T' } else { b.is_ascii_digit() })
                    && serial.bytes().all(|b| b.is_ascii_digit())
                {
                    files.push(entry.path());
                }
            }
        }
    }
    files.sort_unstable();
    files.push(path.to_path_buf());
    files
}

/// Keep memory bounded even when opening a legacy log larger than the rotation limit. An
/// oversized, unparseable line is copied in chunks until the next complete line.
fn audit_chunks(file: File) -> impl Iterator<Item = io::Result<(bool, Vec<u8>)>> {
    let mut reader = BufReader::new(file);
    let mut continued = false;
    std::iter::from_fn(move || {
        let mut bytes = Vec::new();
        let size = match reader.by_ref().take(ROTATE_BYTES).read_until(b'\n', &mut bytes) {
            Ok(0) => return None,
            Ok(size) => size as u64,
            Err(err) => return Some(Err(err)),
        };
        let complete = size < ROTATE_BYTES || bytes.ends_with(b"\n");
        let whole_line = complete && !continued;
        continued = !complete;
        Some(Ok((whole_line, bytes)))
    })
}

fn expired(line: &[u8], cutoff: OffsetDateTime) -> bool {
    std::str::from_utf8(line).ok()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|row| OffsetDateTime::parse(row.get("time")?.as_str()?, &Rfc3339).ok())
        .is_some_and(|time| time < cutoff)
}

fn prune_file(path: &Path, live: bool, cutoff: OffsetDateTime) -> io::Result<()> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for chunk in audit_chunks(file) {
        let (whole_line, bytes) = chunk?;
        if whole_line && expired(&bytes, cutoff) {
            let mut kept = false;
            super::native_runner::atomic_write_with(path, |target| {
                for chunk in audit_chunks(File::open(path)?) {
                    let (whole_line, bytes) = chunk?;
                    if !whole_line || !expired(&bytes, cutoff) {
                        target.write_all(&bytes)?;
                        kept = true;
                    }
                }
                Ok(())
            })?;
            if !kept && !live {
                std::fs::remove_file(path)?;
            }
            break;
        }
    }
    Ok(())
}

fn prune(path: &Path, cutoff: OffsetDateTime) -> io::Result<()> {
    // All rotation and pruning shares the Python writer's live-file lock. Replace the live file
    // last so no writer can enter on a new inode before maintenance is complete.
    with_audit_lock(path, |_| {
        for file in audit_files(path) {
            prune_file(&file, file == path, cutoff)?;
        }
        Ok(())
    })
}

impl AuditSink for AuditFile {
    fn record(&self, line: &Value) {
        // A node whose audit file cannot be written still answers; the failure is not hidden.
        if let Err(err) = append(&self.path, &format!("{line}\n")) {
            eprintln!("ragon web: the admin audit line could not be written: {err}");
            return;
        }
        let mut last = self.last_prune.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_none_or(|last| last.elapsed() >= PRUNE_EVERY) {
            match prune(&self.path, OffsetDateTime::now_utc() - time::Duration::days(KEEP_DAYS)) {
                Ok(()) => *last = Some(Instant::now()),
                Err(err) => eprintln!("ragon web: the admin audit could not be pruned: {err}"),
            }
        }
    }
}

/// `secret` inputs written as `<secret>`; fields the action does not name are dropped. The
/// action's inputs only: an action the catalogue does not name gets `{}`.
fn scrub_uploads(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            if fields.len() == 4 && ["name", "type", "size", "data"].iter().all(|key| fields.contains_key(*key)) {
                return json!(UPLOAD);
            }
            Value::Object(fields.iter().map(|(key, item)| (key.clone(), scrub_uploads(item))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(scrub_uploads).collect()),
        other => other.clone(),
    }
}

pub fn redact(catalogue: &AdminCatalogue, action: &str, inputs: &Value) -> Value {
    let Some(spec) = catalogue.actions().get(action).and_then(|entry| entry.get("inputs")).and_then(Value::as_object) else {
        return json!({});
    };
    let Some(given) = inputs.as_object() else { return json!({}) };
    let mut out = Map::new();
    for (name, kind) in spec {
        let Some(value) = given.get(name) else { continue };
        let kind = kind.as_str().map(|kind| kind.strip_suffix('?').unwrap_or(kind));
        let shown = match kind {
            Some("secret" | "settings" | "text") => json!(SECRET),
            Some(kind) if kind.starts_with("upload:") => json!(UPLOAD),
            Some(kind) if kind.starts_with("text:") => json!(SECRET),
            Some(kind) if kind.starts_with("list:") => {
                let inner = &kind[5..];
                match value.as_array() {
                    Some(items) if inner == "secret" || inner == "text" || inner.starts_with("text:") => {
                        Value::Array(vec![json!(SECRET); items.len()])
                    }
                    Some(items) if inner.starts_with("upload:") => Value::Array(vec![json!(UPLOAD); items.len()]),
                    _ => scrub_uploads(value),
                }
            }
            Some("inputs") => {
                let inner = given.get("action").and_then(Value::as_str).unwrap_or_default();
                redact(catalogue, inner, value)
            }
            _ => scrub_uploads(value),
        };
        out.insert(name.clone(), shown);
    }
    Value::Object(out)
}

/// `2026-12-03T10:00:00Z` for seconds since the epoch.
pub fn stamp(seconds: u64) -> String {
    let days = (seconds / 86400) as i64;
    let rest = seconds % 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_part = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_part + 2) / 5 + 1;
    let month = if month_part < 10 { month_part + 3 } else { month_part - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// One request's audit facts.
pub struct Event<'a> {
    pub time: u64,
    pub user: &'a str,
    pub user_id: &'a str,
    pub client: &'a str,
    pub from: &'a str,
    pub via: &'a str,
    pub key: Option<&'a str>,
    pub node: &'a str,
    /// When the UI had a member node selected and execution resolved to the primary, the UI selection.
    pub selected_node: Option<&'a str>,
    pub action: &'a str,
    pub inputs: Value,
    pub risk: &'a str,
    pub step_up: bool,
    /// `ok`, `failed`, `cancelled` or `refused: <reason>`.
    pub result: String,
    pub job: Option<&'a str>,
    /// Bound `Idempotency-Key` receipt ID for a reviewed submission.
    pub receipt_id: Option<&'a str>,
    /// The screened words of a request the Ask Ragon box prepared (§18.2): the line then says
    /// `asked through the box`. Empty when the review could not be found.
    pub ask: Option<&'a str>,
}

impl Event<'_> {
    /// The line as `AdminAudit.record` writes it.
    pub fn line(&self) -> Value {
        let mut line = json!({
            "time": stamp(self.time),
            "user": self.user,
            "userId": self.user_id,
            "client": self.client,
            "from": self.from,
            "via": self.via,
            "key": self.key,
            "node": self.node,
            "action": self.action,
            "inputs": self.inputs,
            "risk": self.risk,
            "stepUp": self.step_up,
            "result": self.result,
            "job": self.job,
        });
        if let Some(selected) = self.selected_node.filter(|selected| *selected != self.node && *selected != "-")
            && let Some(fields) = line.as_object_mut()
        {
            fields.insert("selectedNode".to_string(), json!(selected));
        }
        if let Some(receipt) = self.receipt_id.filter(|id| !id.is_empty() && *id != "-")
            && let Some(fields) = line.as_object_mut()
        {
            fields.insert("receiptId".to_string(), json!(receipt));
        }
        if let (Some(words), Some(fields)) = (self.ask, line.as_object_mut()) {
            fields.insert("origin".to_string(), json!(super::ask_actions::ORIGIN));
            fields.insert("asked".to_string(), json!(words));
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policy;

    #[test]
    fn second_step_confirmation_code_is_redacted() {
        let catalogue = &Policy::embedded().admin_actions;
        let inputs = json!({"code": "123456"});

        assert_eq!(
            redact(catalogue, "second-step.confirm", &inputs),
            json!({"code": SECRET})
        );
    }

    #[test]
    fn uploaded_files_and_secrets_are_redacted_recursively() {
        let catalogue = &Policy::embedded().admin_actions;
        let file = json!({
            "name": "CanaryFile.json",
            "type": "json",
            "size": 17,
            "data": "eyJrZXkiOiJjYW5hcnkifQ=="
        });
        assert_eq!(
            redact(catalogue, "fleet.import", &json!({ "file": file, "passphrase": "pw" })),
            json!({ "file": UPLOAD, "passphrase": SECRET })
        );
    }

    #[test]
    fn text_and_settings_inputs_are_hidden_and_pick_lists_are_kept() {
        let catalogue = &Policy::embedded().admin_actions;
        assert_eq!(
            redact(catalogue, "chat.group.allow", &json!({ "group": "private words" })),
            json!({ "group": SECRET })
        );
        assert_eq!(
            redact(catalogue, "node.user.invite", &json!({ "note": "private note" })),
            json!({ "note": SECRET })
        );
        assert_eq!(
            redact(catalogue, "settings.set", &json!({ "values": { "a": 1 } })),
            json!({ "values": SECRET })
        );
        assert_eq!(
            redact(catalogue, "night.every.add", &json!({ "days": ["mon", "tue"], "task": "secret plan" })),
            json!({ "days": ["mon", "tue"], "task": SECRET })
        );
    }

    #[test]
    fn unknown_actions_unknown_fields_and_non_object_inputs_give_nothing() {
        let catalogue = &Policy::embedded().admin_actions;
        assert_eq!(redact(catalogue, "no.such.action", &json!({ "x": 1 })), json!({}));
        assert_eq!(redact(catalogue, "settings.set", &json!("text")), json!({}));
        assert_eq!(
            redact(catalogue, "chat.group.allow", &json!({ "group": "g", "extra": "kept out" })),
            json!({ "group": SECRET })
        );
    }

    #[test]
    fn an_upload_shaped_object_inside_a_plain_field_is_scrubbed() {
        let file = json!({ "name": "n", "type": "t", "size": 1, "data": "AAAA" });
        let nested = json!({ "a": [file.clone(), { "name": "n", "type": "t", "size": 1 }], "b": 2 });
        assert_eq!(
            scrub_uploads(&nested),
            json!({ "a": [UPLOAD, { "name": "n", "type": "t", "size": 1 }], "b": 2 })
        );
        // A fifth key is not the upload shape: it is left alone.
        let wider = json!({ "name": "n", "type": "t", "size": 1, "data": "AAAA", "more": 1 });
        assert_eq!(scrub_uploads(&wider), wider);
        assert_eq!(scrub_uploads(&json!("plain")), json!("plain"));
    }

    fn event() -> Event<'static> {
        Event {
            time: 0,
            user: "u",
            user_id: "id",
            client: "c",
            from: "f",
            via: "v",
            key: None,
            node: "n1",
            selected_node: None,
            action: "a",
            inputs: json!({}),
            risk: "read",
            step_up: false,
            result: "ok".to_string(),
            job: None,
            receipt_id: None,
            ask: None,
        }
    }

    #[test]
    fn optional_audit_fields_appear_only_when_they_add_something() {
        let plain = event().line();
        for key in ["selectedNode", "receiptId", "origin", "asked"] {
            assert!(plain.get(key).is_none(), "{key} must be absent");
        }
        for selected in ["n1", "-"] {
            let line = Event { selected_node: Some(selected), ..event() }.line();
            assert!(line.get("selectedNode").is_none(), "{selected}");
        }
        for receipt in ["", "-"] {
            let line = Event { receipt_id: Some(receipt), ..event() }.line();
            assert!(line.get("receiptId").is_none(), "{receipt:?}");
        }
        let full = Event { selected_node: Some("n2"), receipt_id: Some("r-1"), ask: Some("restart it"), ..event() }.line();
        assert_eq!(full["selectedNode"], "n2");
        assert_eq!(full["receiptId"], "r-1");
        assert_eq!(full["origin"], super::super::ask_actions::ORIGIN);
        assert_eq!(full["asked"], "restart it");
    }

    /// The Python writer holds `<file>.lock` while it rotates or prunes (`admin_audit.py`,
    /// `_windows_locked`): a line written meanwhile can be lost, so the writer waits.
    #[cfg(not(unix))]
    #[test]
    fn a_line_waits_while_the_other_writer_holds_the_lock() {
        let dir = std::env::temp_dir().join(format!("ragon-admin-audit-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("admin-audit.jsonl");
        let _ = std::fs::remove_file(&path);
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("admin-audit.jsonl.lock"))
            .unwrap();
        held.lock().unwrap();
        let writer = std::thread::spawn({
            let path = path.clone();
            move || append(&path, "line\n").unwrap()
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(std::fs::read(&path).unwrap_or_default().is_empty(), "written while the lock was held");
        held.unlock().unwrap();
        writer.join().unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "line\n");
    }

    #[test]
    fn the_stamp_is_utc() {
        assert_eq!(stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(stamp(1_709_164_799), "2024-02-28T23:59:59Z");
        assert_eq!(stamp(1_709_164_800), "2024-02-29T00:00:00Z");
        assert_eq!(stamp(1_709_251_200), "2024-03-01T00:00:00Z");
    }
}
