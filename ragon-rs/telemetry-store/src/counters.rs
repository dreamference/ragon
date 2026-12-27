//! `counters.json`: the records written and dropped since the folder was made, and what each producer had
//! dropped when it last reported.

use crate::fault;
use ragon_log::telemetry::{
    CONNECTIONS_MAX, COUNTERS_FILE, Drops, is_producer_id, load_counters, reason,
};
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// The producers whose reports are remembered, the last ones heard. One that is forgotten and still runs
/// is counted again.
pub(crate) const REPORTS_MAX: usize = 4 * CONNECTIONS_MAX;

pub(crate) struct Counters {
    path: PathBuf,
    written: u64,
    dropped: Drops,
    /// What of `dropped` each producer told of; the oldest report first. Saved in the same step as
    /// `dropped`, so a report is counted once over a restart too.
    reported: Vec<(String, Drops)>,
    /// A count is not on the disk yet.
    changed: bool,
}

impl Counters {
    /// Reads the file once. Without one, and after saying so with a damaged one, every count is zero.
    pub(crate) fn open(dir: &Path) -> io::Result<Counters> {
        let path = dir.join(COUNTERS_FILE);
        let saved = match load_counters(&path) {
            Ok(saved) => saved,
            Err(e) if e.kind() == ErrorKind::InvalidData => {
                fault(format_args!(
                    "{}: {e}; counting starts at zero",
                    path.display()
                ));
                Map::new()
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Map::new(),
            Err(e) => return Err(e),
        };
        let reported = saved.get("reported").and_then(Value::as_array);
        let mut reported: Vec<_> = reported
            .into_iter()
            .flatten()
            .filter_map(|one| {
                let id = one.get(0)?.as_str().filter(|id| is_producer_id(id))?;
                Some((id.to_owned(), read_drops(one.get(1), &reason::PRODUCER)))
            })
            .collect();
        reported.drain(..reported.len().saturating_sub(REPORTS_MAX));
        Ok(Counters {
            written: saved.get("written").and_then(Value::as_u64).unwrap_or(0),
            dropped: read_drops(saved.get("dropped"), &reason::ALL),
            reported,
            path,
            changed: false,
        })
    }

    pub(crate) fn wrote(&mut self, records: u64) {
        self.written = self.written.saturating_add(records);
        self.changed = true;
    }

    pub(crate) fn count(&mut self, reason: &'static str, n: u64) {
        let count = self.dropped.entry(reason).or_default();
        *count = count.saturating_add(n);
        self.changed = true;
    }

    /// Counts what a producer lost and gives back what of it was not counted before: of the totals since
    /// the start of a named one the increase, and all of a report without a name.
    pub(crate) fn count_reported(&mut self, producer: Option<String>, totals: Drops) -> Drops {
        let new = match producer {
            Some(producer) => self.increase(producer, totals),
            None => totals,
        };
        for (reason, n) in &new {
            self.count(reason, *n);
        }
        new
    }

    fn increase(&mut self, producer: String, totals: Drops) -> Drops {
        let at = self.reported.iter().position(|(id, _)| *id == producer);
        let mut before = at.map_or_else(Drops::new, |at| self.reported.remove(at).1);
        let mut new = Drops::new();
        for (reason, total) in totals {
            let seen = before.entry(reason).or_default();
            if total > *seen {
                new.insert(reason, total - *seen);
                *seen = total;
            }
        }
        self.reported.push((producer, before));
        if self.reported.len() > REPORTS_MAX {
            self.reported.remove(0);
        }
        new
    }

    /// Replaces the file in one step, if a count changed since the last time.
    pub(crate) fn save(&mut self) -> io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        let text = json!({
            "schema_version": 1,
            "written": self.written,
            "dropped": self.dropped,
            "reported": self.reported,
        });
        let new = self.path.with_extension("json.new");
        fs::write(&new, format!("{text}\n"))?;
        fs::rename(&new, &self.path)?;
        self.changed = false;
        Ok(())
    }
}

fn read_drops(saved: Option<&Value>, known: &[&'static str]) -> Drops {
    let count = |reason: &&'static str| Some((*reason, saved?.get(*reason)?.as_u64()?));
    known.iter().filter_map(count).collect()
}
