//! What a native Windows node answers its paired nodes about its half of an Advisor pair (tracker
//! #2952): the requests of `dreamference/node/node_advisor_serve.py`, with the same answers. Both
//! run `ragon-rs/vectors/advisor/node-requests.json`.
//!
//! sshd starts the forced command as the job account, which can read neither the profile of the
//! person who set the Advisor up nor the service's files. So the setup and the service leave what is
//! asked for in one folder that the account may read and not write, [`PAIR`] in the box's Advisor
//! folder: [`OFFER`] (the pairing's public key, and whose half completes this one) and [`STATE`]
//! (what the service last said of the stage). Only a setup with `[features] advisor_windows_pair` on
//! writes the offer and `advisor remove` deletes it; without it every request is refused as before.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::json::{self, Value};

/// The box's Advisor folder, in the Windows folder: only administrators create anything there
/// (`WindowsServiceManager.machine_folder` in windows_service_manager.py).
pub const FOLDER: &str = "RagonAdvisor";
pub const PAIR: &str = "pair";
pub const OFFER: &str = "offer.json";
pub const STATE: &str = "state.json";
pub const KEY_TYPE: &str = "ssh-ed25519";
/// The service writes the state again this often, also when nothing changed.
pub const STATE_EVERY: Duration = Duration::from_secs(2);
/// An older state is of a service that ended without saying so.
pub const STATE_KEPT: Duration = Duration::from_secs(10);

const MAX_PROBE_BYTES: usize = 64 * 1024 * 1024;
const BLOCK: usize = 1 << 20;
pub(crate) const NOT_READY: &str = "not ready";
const REFUSED: i32 = 2;

/// Whether `words` have the shape of one of the four requests.
pub fn is_request(words: &[String]) -> bool {
    let (operation, arguments) = match words.split_first() {
        Some((operation, arguments)) => (operation.as_str(), arguments),
        None => return false,
    };
    match arguments {
        [size] => operation == "advisor-probe" && !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit()),
        [] => matches!(operation, "advisor-key" | "advisor-status" | "advisor-record"),
        _ => false,
    }
}

/// This box's Advisor folder. The system names the Windows folder, not a variable of the caller.
#[cfg(windows)]
pub fn folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;

    let mut name = [0u16; 260];
    // SAFETY: the buffer is as long as the call is told.
    let length = unsafe { GetSystemWindowsDirectoryW(name.as_mut_ptr(), name.len() as u32) } as usize;
    (length > 0 && length < name.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&name[..length])).join(FOLDER))
}

/// Only Windows keeps the pair's files for the whole box; a Mac answers from its account (`advisor_chain`).
#[cfg(not(windows))]
pub fn folder() -> Option<PathBuf> {
    None
}

/// How long the machine has been on: the clock of [`STATE`], which nobody can correct as they can the
/// wall clock, and which every program of the box reads alike.
#[cfg(windows)]
pub fn since_boot() -> Duration {
    // SAFETY: the call takes nothing and cannot fail.
    Duration::from_millis(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
}

/// No service writes the file elsewhere: only the tests need a clock, within one program.
#[cfg(not(windows))]
pub fn since_boot() -> Duration {
    static BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    BEGAN.get_or_init(std::time::Instant::now).elapsed()
}

/// Answers `words` for the node whose key has `tag`; None refuses, as this box offers no half or the
/// request is none of the four. `now` is [`since_boot`].
pub fn serve(folder: &Path, words: &[String], tag: &str, now: &dyn Fn() -> Duration, out: &mut dyn Write, err: &mut dyn Write) -> Option<i32> {
    if !is_request(words) {
        return None;
    }
    let offer = read(&folder.join(PAIR).join(OFFER))?;
    let answer = match words[0].as_str() {
        "advisor-probe" => return Some(probe(&words[1], out, err)),
        "advisor-key" => return Some(public_key(text(&offer, "key"), out, err)),
        operation => {
            let state = (text(&offer, "peer") == tag && !tag.is_empty()).then(|| fresh(folder, now)).flatten();
            match operation {
                "advisor-status" => state.filter(completes).map(|_| "ready".to_string()),
                _ => state.as_ref().and_then(record),
            }
        }
    };
    Some(written(writeln!(out, "{}", answer.as_deref().unwrap_or(NOT_READY))))
}

pub(crate) fn written(done: std::io::Result<()>) -> i32 {
    i32::from(done.is_err())
}

pub(crate) fn read(path: &Path) -> Option<Value> {
    json::parse(&std::fs::read_to_string(path).ok()?).ok().filter(|value| matches!(value, Value::Object(_)))
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn probe(size: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let size = size.parse().unwrap_or(usize::MAX);
    if size == 0 || size > MAX_PROBE_BYTES {
        let _ = writeln!(err, "the probe size is out of range");
        return REFUSED;
    }
    let block = vec![0u8; BLOCK];
    let mut left = size;
    while left > 0 {
        let take = left.min(BLOCK);
        if out.write_all(&block[..take]).is_err() {
            return 1;
        }
        left -= take;
    }
    written(out.flush())
}

pub(crate) fn public_key(line: &str, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut fields = line.split_whitespace();
    match (fields.next(), fields.next()) {
        (Some(KEY_TYPE), Some(key)) => written(writeln!(out, "{KEY_TYPE} {key}")),
        _ => {
            let _ = writeln!(err, "this box has no ed25519 pairing key");
            1
        }
    }
}

/// What the service said of the stage, unless it is too old or of another boot.
///
/// The service writes the file in place, for it may write nothing else in that folder. A reading that
/// met it half written is made once more.
pub fn fresh(folder: &Path, now: &dyn Fn() -> Duration) -> Option<Value> {
    let path = folder.join(PAIR).join(STATE);
    let state = read(&path).or_else(|| {
        std::thread::sleep(Duration::from_millis(50));
        read(&path)
    })?;
    let at = Duration::from_millis(state.get("at")?.as_u64()?);
    // Asked after the reading: the service may write between the two, and time only goes on.
    now().checked_sub(at).is_some_and(|age| age <= STATE_KEPT).then_some(state)
}

fn half(state: &Value) -> Option<u64> {
    state.get("half")?.as_u64().filter(|half| *half < 2)
}

/// The front says that the pair answers: the back completes it, over the link itself.
fn completes(state: &Value) -> bool {
    half(state) == Some(0) && text(state, "state") == "up"
}

/// The half that serves here, as the other node compares it with its own (`StageRecord.from_json`).
/// A half serves once it is loaded, the back once it listens; a lost link does not end it.
fn record(state: &Value) -> Option<String> {
    let half = half(state)?;
    let serves = match text(state, "state") {
        "up" | "down" => true,
        "loaded" => half == 0,
        "listening" => half == 1,
        _ => false,
    };
    let parts = ["build", "manifest", "split"].map(|name| text(state, name));
    if !serves || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let [build, manifest, split] = parts;
    Some(record_line(half, build, manifest, split))
}

/// The line of a record, byte for byte as `StageRecord.to_json` writes one without drafts and with
/// 16-bit weights, which is all that these two nodes run.
pub(crate) fn record_line(half: u64, build: &str, manifest: &str, split: &str) -> String {
    let [build, manifest, split] = [build, manifest, split].map(|part| Value::str(part).to_json());
    format!("{{\"half\": {half}, \"build\": {build}, \"manifest\": {manifest}, \"split\": {split}}}")
}
