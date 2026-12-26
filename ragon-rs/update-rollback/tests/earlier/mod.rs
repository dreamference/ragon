//! The reader of the record in commit 2a54f9fe08, field by field as it was. It is in the programs of every
//! machine that this version set up, so it never changes here.

use crate::support::Machine;
use ragon_update_rollback::{Entry, entry};
use serde::Deserialize;
use std::fs;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    id: String,
    #[expect(dead_code, reason = "it is read, not used")]
    version: String,
    #[expect(dead_code, reason = "it is read, not used")]
    manifest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "they are read, not used")]
struct Attempt {
    at: u64,
    running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Adopting,
    Leaving,
    Stable,
    Claimed,
    Held,
    Checking,
    Repair,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Operation {
    Update,
    Rollback,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "most are read, not used")]
struct Record {
    format: u32,
    state: State,
    installed: Generation,
    previous: Option<Generation>,
    activated: u64,
    operation: Option<Operation>,
    target: Option<Generation>,
    operation_id: String,
    asked_by: String,
    was_healthy: bool,
    returning: bool,
    retries: u32,
    result: String,
    leftovers: Vec<String>,
    boot: Option<String>,
    watchdog: Option<Attempt>,
}

/// That reader takes the record of `machine`, if there is one, and starts what this version's starts.
pub fn reads(machine: &Machine, at: &str) {
    let Ok(bytes) = fs::read(machine.layout.record()) else {
        return;
    };
    let record: Record = serde_json::from_slice(&bytes)
        .unwrap_or_else(|why| panic!("{at}: the earlier version refuses the record: {why}"));
    assert_eq!(record.format, 0, "{at}");
    let busy = matches!(record.state, State::Claimed | State::Held | State::Checking);
    assert_eq!(
        busy,
        record.operation.is_some() && record.target.is_some(),
        "{at}"
    );
    let starts = match record.state {
        State::Adopting | State::Leaving => Some(Entry::Old),
        State::Stable | State::Claimed => Some(Entry::Generation(
            machine.layout.generation(&record.installed.id),
        )),
        State::Held | State::Checking | State::Repair => None,
    };
    assert_eq!(
        entry(&machine.layout).ok(),
        starts,
        "{at}: {:?}",
        record.state
    );
}
