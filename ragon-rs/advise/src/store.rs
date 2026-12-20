//! What the advisor keeps on the user's machine, and nowhere else: per-session state and log, and
//! the call record (times and outcomes, never content: rulings 47 and 89).
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Open options that create a file owner-only (mode 0600 on Unix).
fn private_options(append: bool) -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.create(true).write(true).append(append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

/// Sets an existing file or folder to `mode` (Unix; no-op elsewhere).
fn make_private(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandState {
    pub rounds: u32,
    /// Item count when the last consult about this command ran.
    pub at: usize,
    pub advice: String,
    pub told: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub head: String,
    pub consult_at: usize,
    pub diff_hash: String,
    pub commands: BTreeMap<String, CommandState>,
    pub blocked_turns: Vec<usize>,
    /// The last stuck consult, waiting to see whether the command passed afterwards.
    pub pending: Option<(String, String, usize)>,
}

impl State {
    fn to_json(&self) -> Value {
        let commands: serde_json::Map<String, Value> = self
            .commands
            .iter()
            .map(|(k, c)| (k.clone(), json!({"rounds": c.rounds, "at": c.at, "advice": c.advice, "told": c.told})))
            .collect();
        json!({"head": self.head, "consult_at": self.consult_at, "diff_hash": self.diff_hash,
            "commands": commands, "blocked_turns": self.blocked_turns,
            "pending": self.pending.as_ref().map(|(id, key, at)| json!({"call": id, "key": key, "at": at}))})
    }

    fn from_json(value: &Value) -> State {
        let mut state = State {
            head: value["head"].as_str().unwrap_or_default().into(),
            consult_at: value["consult_at"].as_u64().unwrap_or(0) as usize,
            diff_hash: value["diff_hash"].as_str().unwrap_or_default().into(),
            ..State::default()
        };
        if let Some(map) = value["commands"].as_object() {
            for (key, c) in map {
                state.commands.insert(
                    key.clone(),
                    CommandState {
                        rounds: c["rounds"].as_u64().unwrap_or(0) as u32,
                        at: c["at"].as_u64().unwrap_or(0) as usize,
                        advice: c["advice"].as_str().unwrap_or_default().into(),
                        told: c["told"].as_bool().unwrap_or(false),
                    },
                );
            }
        }
        state.blocked_turns =
            value["blocked_turns"].as_array().map(|a| a.iter().filter_map(|v| v.as_u64().map(|n| n as usize)).collect()).unwrap_or_default();
        let p = &value["pending"];
        if let (Some(call), Some(key)) = (p["call"].as_str(), p["key"].as_str()) {
            state.pending = Some((call.into(), key.into(), p["at"].as_u64().unwrap_or(0) as usize));
        }
        state
    }
}

pub struct Store {
    root: PathBuf,
}

fn safe(session: &str) -> String {
    let cleaned: String = session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(80).collect();
    if cleaned.is_empty() { "session".into() } else { cleaned }
}

impl Store {
    pub fn new(root: &Path) -> Store {
        Store { root: root.to_path_buf() }
    }

    pub fn load(&self, session: &str) -> Option<State> {
        let text = fs::read_to_string(self.root.join(format!("{}.state.json", safe(session)))).ok()?;
        Some(State::from_json(&serde_json::from_str(&text).ok()?))
    }

    pub fn save(&self, session: &str, state: &State) {
        self.ensure_private_dir();
        let path = self.root.join(format!("{}.state.json", safe(session)));
        if let Ok(mut file) = private_options(false).truncate(true).open(&path) {
            let _ = file.write_all(state.to_json().to_string().as_bytes());
            make_private(&path, 0o600);
        }
    }

    /// The advisor's folder holds command text, advice and rejected raw answers (spec 3.5): owner
    /// only, whatever the ambient umask and whatever mode an existing folder or file already has (AD1 F4).
    fn ensure_private_dir(&self) {
        let _ = fs::create_dir_all(&self.root);
        make_private(&self.root, 0o700);
    }

    fn append(&self, name: &str, line: &str) {
        self.ensure_private_dir();
        let path = self.root.join(name);
        if let Ok(mut file) = private_options(true).open(&path) {
            let _ = writeln!(file, "{line}");
            make_private(&path, 0o600);
        }
    }

    /// One line in the session's advisor log: every skip and every timeout, with the reason (ADV-T2).
    pub fn log(&self, session: &str, kind: &str, outcome: &str, reason: &str) {
        let reason: String = reason.replace('\n', " ").chars().take(500).collect();
        self.append(&format!("{}.log", safe(session)), &format!("{} {kind} {outcome} {reason}", iso(now())));
    }

    /// One line in the local call record: when, how long, what came of it; no content.
    pub fn record_call(&self, session: &str, kind: &str, round: u32, outcome: &str, millis: u128) {
        self.append(
            "calls.jsonl",
            &json!({"ts": iso(now()), "session": safe(session), "kind": kind, "round": round,
                "outcome": outcome, "ms": millis as u64, "retry_passed": null})
            .to_string(),
        );
    }

    /// Whether the retry after a consult passed, appended when it is seen.
    pub fn record_retry(&self, session: &str, kind: &str, passed: bool) {
        self.append(
            "calls.jsonl",
            &json!({"ts": iso(now()), "session": safe(session), "kind": kind, "event": "retry", "retry_passed": passed}).to_string(),
        );
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// `2026-12-19T12:00:00Z` from epoch seconds (civil-from-days, no calendar dependency).
pub fn iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_is_written_in_utc() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_766_145_600), "2025-12-19T12:00:00Z");
    }
}
