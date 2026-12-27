//! The last software step: back to the version before a failed update (W6, tracker #198).
//!
//! `ragon-rescue` does the rollback, as every other (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §7).
//! This module only asks it. `ragon-rescue` checks everything again under the update lock, the deadline
//! included, and keeps what it did in its own record. The watchdog's ledger is not part of a version, so
//! the incident and its spent steps outlive the rollback.

use crate::{
    Observation, ROLLBACK_WINDOW_S, Readiness, RecoveryWindow, RequestResult, UpdateFailure,
};
use serde::Deserialize;

/// The `ragon-rescue` of this machine, an own process.
pub trait Rescue {
    /// Whether this machine has the program or an update record. Without both no version was ever kept
    /// here, so the other repairs go on as they would without this module.
    fn installed(&mut self) -> bool;
    /// Run it with these arguments: its exit code and its output, or `None` without an answer within
    /// the caller's deadline.
    fn run(&mut self, arguments: &[&str]) -> Option<(i32, String)>;
}

#[derive(Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
enum Status {
    /// Rollback was never set up here.
    None,
    Stable {
        update: Option<u64>,
        /// Seconds since it was installed, on a clock that nobody can set; `None` if not known.
        age: Option<u64>,
        untried: bool,
    },
    Adopting,
    Leaving,
    Kept,
    /// A set-up failed, and its copy runs. Nothing is unfinished, and there is no version to go back to.
    Fallback,
    Claimed,
    Held,
    Checking,
    Repair,
}

#[derive(Deserialize)]
struct Check {
    possible: bool,
    #[serde(default = "yes")]
    model_loads: bool,
}

fn yes() -> bool {
    true
}

/// Add what `ragon-rescue` knows to a sample with a failed service.
///
/// `never_ready`: a failed service has not been ready once since the installed version was activated.
/// Without that evidence the fault does not belong to the update.
pub fn observe(sample: &mut Observation, never_ready: bool, rescue: &mut impl Rescue) {
    sample.rollback_allowed = false;
    if !sample.services.contains(&Readiness::Failed) || !rescue.installed() {
        return;
    }
    let (update, age, untried) = match answer(rescue, &["--status"]) {
        Some(Status::None | Status::Fallback) => return,
        Some(Status::Stable {
            update,
            age,
            untried,
        }) => (update, age, untried),
        // Which version is installed is not known, so no repair may start.
        None | Some(Status::Repair) => {
            sample.window = RecoveryWindow::Unknown;
            return;
        }
        Some(_) => {
            sample.window = RecoveryWindow::ManualUpdate;
            return;
        }
    };
    let Some(generation) = update.filter(|_| never_ready) else {
        return;
    };
    sample.update_failure = Some(UpdateFailure {
        generation,
        activated_at: age.and_then(|age| sample.now.checked_sub(age)),
    });
    // The check reads every file of the previous version, so it comes last.
    sample.rollback_allowed = untried
        && age.is_some_and(|age| age <= ROLLBACK_WINDOW_S)
        && answer(rescue, &["--rollback", "--check", "--json"])
            .is_some_and(|check: Check| check.possible && !check.model_loads);
}

fn answer<T: for<'a> Deserialize<'a>>(rescue: &mut impl Rescue, arguments: &[&str]) -> Option<T> {
    let (_, text) = rescue.run(arguments).filter(|(code, _)| *code == 0)?;
    serde_json::from_str(&text).ok()
}

/// Ask for the one rollback that [`crate::Action::Rollback`] stands for.
pub fn request(rescue: &mut impl Rescue, update_generation: u64) -> RequestResult {
    let request = format!("--watchdog={update_generation}");
    match rescue.run(&["--rollback", &request]) {
        Some((0, _)) => RequestResult::Submitted,
        Some((1, _)) => RequestResult::Refused,
        _ => RequestResult::Failed,
    }
}
