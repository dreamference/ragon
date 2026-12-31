//! The counters file that the telemetry store keeps beside its records, as its readers see it.

use super::{Drops, reason};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// Records written and dropped, by reason, since the store was made.
pub const COUNTERS_FILE: &str = "counters.json";
/// The longest counters file that is read; the store's own is far shorter.
const COUNTERS_MAX_BYTES: u64 = 1 << 20;

/// Reads a counters file. A damaged one is `InvalidData`, and so is one that is too long to be the
/// store's.
pub fn load_counters(path: &Path) -> io::Result<serde_json::Map<String, serde_json::Value>> {
    let mut text = Vec::new();
    File::open(path)?
        .take(COUNTERS_MAX_BYTES + 1)
        .read_to_end(&mut text)?;
    if text.len() as u64 > COUNTERS_MAX_BYTES {
        return Err(io::Error::new(ErrorKind::InvalidData, "too long"));
    }
    serde_json::from_slice(&text).map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
}

pub(super) fn read_counters(path: &Path) -> (u64, Drops) {
    let saved = serde_json::Value::Object(load_counters(path).unwrap_or_default());
    let count = |reason: &'static str| Some((reason, saved["dropped"][reason].as_u64()?));
    (
        saved["written"].as_u64().unwrap_or(0),
        reason::ALL.into_iter().filter_map(count).collect(),
    )
}
