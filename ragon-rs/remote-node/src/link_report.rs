//! What a node without Python reports to its primary at `GET /ragon/v1/load` (FRONTDOOR R66, R67).
//!
//! The answer is the Linux node's (dreamference/vllm_server/model_gate_report.py, `load_snapshot`):
//! the same fields from the same questions to the engine, and what the engine dropped since the
//! number the primary names in `ragon-histories-seen`. tests/test_node_report.py runs the same
//! tests against both.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ragon_supervisor::canary::dechunk;
use ragon_supervisor::json::{self, Value};

use crate::node_http::Until;
use crate::primary_only::object;

pub const REPORT_PATH: &str = "/ragon/v1/load";
pub const SEEN_HEADER: &str = "ragon-histories-seen";
/// The primary waits 2 s for a check, so an engine that hangs is reported before that.
const ENGINE: Duration = Duration::from_millis(1500);
const ANSWER_LIMIT: u64 = 16 << 20;
const RUNNING: [&str; 2] = ["sglang:num_running_reqs", "vllm:num_requests_running"];
const QUEUED: [&str; 2] = ["sglang:num_queue_reqs", "vllm:num_requests_waiting"];
/// A request needs a session, and at most `batch` of them run at once.
const SEATS: [&str; 2] = ["ragon:sessions", "ragon:batch"];
const KEY_LENGTH: usize = 64;
const MIB: u64 = 1 << 20;

/// What this node is and serves, as its primary compares it with its own.
#[derive(Clone, Debug, Default)]
pub struct Identity {
    pub node_id: Option<String>,
    pub version: String,
    /// `<repository>@<revision>`; only the repository when the revision is not known.
    pub build: Option<String>,
}

/// What the engine answered to one question.
enum Told {
    Answer(u16, Vec<u8>),
    /// It is not there.
    Gone,
    TooSlow,
}

impl Told {
    fn body(&self) -> Option<&[u8]> {
        match self {
            Told::Answer(200, body) => Some(body),
            _ => None,
        }
    }

    fn json(&self) -> Option<Value> {
        json::parse(std::str::from_utf8(self.body()?).ok()?).ok()
    }
}

/// The report of one node, over the life of its port.
pub(crate) struct Report {
    identity: Identity,
    has_served: AtomicBool,
    /// For an engine without a journal: one life of it, as far as can be told from here.
    has_journal: AtomicBool,
    epoch: Mutex<String>,
    /// The names the engine listed last.
    served: Mutex<Vec<String>>,
}

/// A name no earlier epoch had, in this process or in one before it.
fn new_epoch() -> String {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_nanos());
    format!("{now:x}-{:x}-{:x}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed))
}

impl Report {
    pub fn new(identity: Identity) -> Report {
        Report { identity, has_served: AtomicBool::new(false), has_journal: AtomicBool::new(true), epoch: Mutex::new(new_epoch()), served: Mutex::default() }
    }

    /// The answer: this node's load, and the histories dropped since `seen`.
    pub fn read(&self, engine: u16, admitting: bool, seen: &str) -> Value {
        let (models, metrics, journal) = std::thread::scope(|scope| {
            let models = scope.spawn(|| ask(engine, "/v1/models"));
            let metrics = scope.spawn(|| ask(engine, "/metrics"));
            let journal = self.has_journal.load(Ordering::SeqCst).then(|| ask(engine, "/histories"));
            (models.join().unwrap_or(Told::Gone), metrics.join().unwrap_or(Told::Gone), journal)
        });
        let listed = listed(&models);
        if matches!(models, Told::Gone) {
            *self.epoch.lock().unwrap_or_else(PoisonError::into_inner) = new_epoch();
            self.has_journal.store(true, Ordering::SeqCst);
        }
        self.keep(&listed);
        let mut answer = self.load(&listed, counts(&metrics).as_ref(), admitting);
        let histories = if listed.is_empty() { Value::Null } else { self.histories(journal.as_ref(), seen) };
        answer.set("histories", histories);
        answer
    }

    fn keep(&self, listed: &[Value]) {
        if !listed.is_empty() {
            self.has_served.store(true, Ordering::SeqCst);
            let names = listed.iter().filter_map(|row| row.get("id")?.as_str().map(str::to_string));
            *self.served.lock().unwrap_or_else(PoisonError::into_inner) = names.collect();
        }
    }

    /// The names of the models the engine serves, as it listed them last: the primary asks for the
    /// report every few seconds, and a busy engine is not asked again for each request.
    pub fn served(&self, engine: u16) -> Vec<String> {
        let known = || self.served.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if known().is_empty() {
            self.keep(&listed(&ask(engine, "/v1/models")));
        }
        known()
    }

    fn load(&self, listed: &[Value], counts: Option<&HashMap<String, f64>>, admitting: bool) -> Value {
        let named = |adapters: bool| -> Vec<&Value> {
            listed.iter().filter(|row| row.get("parent").is_some_and(Value::truthy) == adapters).collect()
        };
        let ids = |rows: &[&Value]| Value::Array(rows.iter().filter_map(|row| row.get("id").cloned()).collect());
        let (base, adapters) = (named(false), named(true));
        let first = |key: &str| base.first().and_then(|row| row.get(key)).cloned().unwrap_or(Value::Null);
        let sum = |names: [&str; 2]| match counts {
            Some(counts) => Value::num(names.iter().filter_map(|name| counts.get(*name)).sum::<f64>()),
            None => Value::Null,
        };
        let seats = counts.and_then(|counts| SEATS.iter().filter_map(|name| counts.get(*name)).copied().reduce(f64::min));
        let state = match (listed.is_empty() || counts.is_none(), self.has_served.load(Ordering::SeqCst)) {
            (false, _) => "ok",
            (true, true) => "unhealthy",
            (true, false) => "loading",
        };
        // Admission is closed on battery: the primary sends its work elsewhere until it opens.
        let hold = if admitting { Value::Null } else { object([("kind", Value::str("battery")), ("until", Value::Null)]) };
        object([
            ("state", Value::str(state)),
            ("sessions_total", seats.map_or(Value::Null, Value::num)),
            ("sessions_busy", sum(RUNNING)),
            ("queue", sum(QUEUED)),
            ("lru_age_s", Value::Null),
            ("mem_available_mib", ragon_supervisor::host_watch::available_memory().map_or(Value::Null, |bytes| Value::num((bytes / MIB) as f64))),
            ("hold", hold),
            ("models", ids(&base)),
            ("adapters", ids(&adapters)),
            ("sidecars", Value::Array(Vec::new())),
            ("engine", first("owned_by")),
            ("platform", Value::Null),
            ("max_context", first("max_model_len")),
            ("node_id", Value::opt_str(self.identity.node_id.clone())),
            ("version", Value::str(self.identity.version.clone())),
            ("build", Value::opt_str(self.identity.build.clone())),
            ("marks_every_s", Value::Null),
        ])
    }

    /// What the engine dropped after `seen`; null when it cannot say now.
    fn histories(&self, journal: Option<&Told>, seen: &str) -> Value {
        let (epoch, number) = seen.split_once(' ').unwrap_or((seen, ""));
        if matches!(journal, Some(Told::Answer(404, _))) {
            self.has_journal.store(false, Ordering::SeqCst);
        }
        if !self.has_journal.load(Ordering::SeqCst) {
            // It names no drop. That it restarted is seen, and then all are gone.
            let own = self.epoch.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let all = epoch != own;
            return dropped(&own, 0, all, Vec::new());
        }
        let Some((boot, first, last, drops)) = journal.and_then(Told::json).as_ref().and_then(journal_record) else { return Value::Null };
        let after = number.parse::<u64>().ok().filter(|_| number.bytes().all(|byte| byte.is_ascii_digit()));
        match after.filter(|after| epoch == boot && after + 1 >= first && *after <= last) {
            None => dropped(&boot, last, true, Vec::new()),
            Some(after) => {
                let named = drops.into_iter().filter(|(at, key)| after < *at && *at <= last && is_key(key));
                dropped(&boot, last, false, named.map(|(_, key)| Value::String(key)).collect())
            }
        }
    }
}

/// The form of the keys the primary sends. Any other came from a client of this node.
fn is_key(key: &str) -> bool {
    key.len() == KEY_LENGTH && key.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn dropped(epoch: &str, last: u64, all: bool, keys: Vec<Value>) -> Value {
    object([("epoch", Value::str(epoch)), ("last", Value::num(last as f64)), ("all", Value::Bool(all)), ("dropped", Value::Array(keys))])
}

type Journal = (String, u64, u64, Vec<(u64, String)>);

/// The engine's journal: `{"boot", "first", "last", "dropped": [[number, key]]}`.
fn journal_record(record: &Value) -> Option<Journal> {
    let boot = match record.get("boot")? {
        Value::String(text) => text.clone(),
        other => other.to_json(),
    };
    let drops = record.get("dropped")?.as_array()?.iter().map(|drop| match &drop.as_array()?[..] {
        [at, key] => Some((at.as_u64()?, key.as_str()?.to_string())),
        _ => None,
    });
    Some((boot, record.get("first")?.as_u64()?, record.get("last")?.as_u64()?, drops.collect::<Option<_>>()?))
}

/// The models the engine lists; none while it is down or loads.
fn listed(models: &Told) -> Vec<Value> {
    let rows = models.json().and_then(|answer| answer.get("data").and_then(Value::as_array).cloned());
    rows.unwrap_or_default().into_iter().filter(|row| row.get("id").is_some_and(Value::truthy)).collect()
}

/// The engine's gauges, each summed over its labels; None when it did not tell them.
fn counts(metrics: &Told) -> Option<HashMap<String, f64>> {
    let text = std::str::from_utf8(metrics.body()?).ok().filter(|text| !text.trim().is_empty())?;
    let mut counts = HashMap::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let Some((name, value)) = line.rsplit_once(' ') else { continue };
        let name = name.split('{').next().unwrap_or_default();
        if let Some(value) = value.parse::<f64>().ok().filter(|value| value.is_finite()) {
            *counts.entry(name.to_string()).or_insert(0.0) += value.trunc();
        }
    }
    Some(counts)
}

/// One question to the engine on this machine.
fn ask(port: u16, path: &str) -> Told {
    match question(port, path) {
        Ok((status, body)) => Told::Answer(status, body),
        Err(error) if matches!(error.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => Told::TooSlow,
        Err(_) => Told::Gone,
    }
}

fn question(port: u16, path: &str) -> io::Result<(u16, Vec<u8>)> {
    let stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), ENGINE)?;
    let mut link = Until::after(&stream, ENGINE);
    link.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes())?;
    let mut raw = Vec::new();
    link.take(ANSWER_LIMIT).read_to_end(&mut raw)?;
    parse_answer(&raw).ok_or_else(|| io::ErrorKind::InvalidData.into())
}

fn parse_answer(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let end = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    let body = &raw[end + 4..];
    let chunked = head.lines().any(|line| line.starts_with("transfer-encoding:") && line.contains("chunked"));
    Some((ragon_supervisor::probe::parse_status_line(raw)?, if chunked { dechunk(body) } else { body.to_vec() }))
}

/// The value of `flag` in an engine's command line.
fn flag<'a>(engine: &'a [String], flag: &str) -> Option<&'a str> {
    let at = engine.iter().position(|word| word == flag || word.strip_prefix(flag).is_some_and(|rest| rest.starts_with('=')))?;
    engine[at].split_once('=').map(|(_, value)| value).or_else(|| engine.get(at + 1).map(String::as_str))
}

/// The build an engine's command line serves, `<repository>@<revision>`, as the Linux node names it
/// (`ModelGate.write_served`): from the record a copied model's folder holds, from the revision a
/// hub cache's path names, or, for `pinned` (the repository and the revision this release installs),
/// from the served name.
pub fn build_of(engine: &[String], pinned: (&str, &str)) -> Option<String> {
    let folder = Path::new(flag(engine, "--model")?);
    let record = std::fs::read_to_string(folder.join(ragon_supervisor::model_inbox::RECORD)).unwrap_or_default();
    if let Some((repository, revision)) = record.lines().next().and_then(|line| line.split_once('\t')) {
        return Some(format!("{repository}@{revision}"));
    }
    let served = flag(engine, "--served-model-name")?;
    let parts: Vec<_> = folder.iter().filter_map(|part| part.to_str()).collect();
    let cached = parts.iter().position(|part| *part == "snapshots").and_then(|at| parts.get(at + 1)).copied();
    match cached.or_else(|| (served == pinned.0).then_some(pinned.1)) {
        Some(revision) => Some(format!("{served}@{revision}")),
        None => Some(served.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn the_build_is_named_from_the_record_the_cache_or_the_release() {
        let pinned = ("org/model", "abc");
        let build = |text: &str| build_of(&words(text), pinned);
        assert_eq!(build("serve --model /x/model --served-model-name org/model").as_deref(), Some("org/model@abc"));
        assert_eq!(build("serve --model=/x/model --served-model-name=org/other").as_deref(), Some("org/other"));
        assert_eq!(build("serve --model /h/snapshots/def --served-model-name org/model").as_deref(), Some("org/model@def"));
        assert_eq!(build("serve --port 1"), None);
        let folder = std::env::temp_dir().join(format!("ragon-link-build-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(ragon_supervisor::model_inbox::RECORD), "org/copied\t123\nfile\thash\t1\n").unwrap();
        let named = build_of(&["--model".into(), folder.display().to_string()], pinned);
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(named.as_deref(), Some("org/copied@123"));
    }

    #[test]
    fn an_answer_in_pieces_is_joined() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
        assert_eq!(parse_answer(raw), Some((200, b"abc".to_vec())));
    }
}
