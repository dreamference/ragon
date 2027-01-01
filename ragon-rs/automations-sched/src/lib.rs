//! The automations scheduler: one loop, admission, catch-up and the HTTP API's handlers.
//!
//! - [`engine`]: the pure scheduler (`Scheduler::tick`), driven by a clock and a [`engine::Machine`].
//! - [`api`]: the `/api/automations/*` handlers, independent of the web framework.
//! - [`host`]: the real machine (benchmark and GPU locks, the model's health check, child runs).
//! - [`place`]: a run's place among the machine's agent runs, asked of `ragon-admin`.
//! - [`serve`]: the loop that `ragon web` and `ragon automations serve` run.

pub mod api;
pub mod engine;
pub mod host;
pub mod place;
pub mod serve;
pub mod service;
mod vpn;

pub use api::{Api, ApiResponse};
pub use engine::{Control, Machine, Scheduler, Settings, TickReport};
pub use ragon_automations;

/// Lets this program learn from the installed node's service whom this machine follows, by the function
/// the launcher gives to itself. For the start of a program that nobody has to start through `ragon`
/// (tracker #1821); a library or a test asks nobody by itself.
pub fn ask_the_nodes_service() {
    ragon_node_locator::set_service_primary(ragon_supervisor::followed_primary::service_primary);
}

/// Whose turn it is in a chat that a heartbeat may be answering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnOwner {
    /// A person's: no heartbeat runs in the chat, or it runs a turn of its own or was skipped.
    Person,
    /// The heartbeat's: its run's record names this turn.
    Heartbeat,
    /// A run has started, and its record does not say yet which turn is its own.
    Undecided,
}

/// Who owns this exact turn, from the run records alone: only the runner can tell whether its message
/// opened a turn or joined one (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §5).
pub fn turn_owner(codex_home: &std::path::Path, thread_id: &str, turn_id: &str) -> TurnOwner {
    if thread_id.is_empty() || turn_id.is_empty() {
        return TurnOwner::Person;
    }
    let store = ragon_automations::AutomationStore::new(codex_home);
    owner_in(&heartbeat_runs(&store, thread_id), turn_id)
}

/// Asks who owns a turn before interrupting it. Recheck a person's claim under the store lock:
/// a handover may still take that claim back. `None` tells the caller to wait for the writer.
pub fn turn_owner_for_interrupt(codex_home: &std::path::Path, thread_id: &str, turn_id: &str) -> Option<TurnOwner> {
    if thread_id.is_empty() || turn_id.is_empty() {
        return Some(TurnOwner::Person);
    }
    let store = ragon_automations::AutomationStore::new(codex_home);
    let runs = heartbeat_runs(&store, thread_id);
    let owner = owner_in(&runs, turn_id);
    if owner == TurnOwner::Person && runs.iter().any(|run| run.turn_id.is_none()) {
        return store.try_read_locked(|| owner_in(&heartbeat_runs(&store, thread_id), turn_id));
    }
    Some(owner)
}

fn owner_in(runs: &[ragon_automations::RunRecord], turn_id: &str) -> TurnOwner {
    let mut owner = TurnOwner::Person;
    for run in runs {
        match run.turn_id.as_deref() {
            Some(turn) if turn == turn_id => return TurnOwner::Heartbeat,
            None if !run.person_turns.contains_key(turn_id) => owner = TurnOwner::Undecided,
            _ => {}
        }
    }
    owner
}

/// Claims this turn for the person in every run that has not said yet which turn is its own, so that
/// none of them answers in it later. Ask [`turn_owner`] afterwards: a run may have been faster, and a
/// claim that could not be written leaves the turn undecided.
pub fn claim_turn_for_person(codex_home: &std::path::Path, thread_id: &str, turn_id: &str) {
    let store = ragon_automations::AutomationStore::new(codex_home);
    for run in heartbeat_runs(&store, thread_id).iter().filter(|run| run.turn_id.is_none()) {
        let _ = store.claim_turn_for_person(&run.automation_id, &run.run_id, turn_id);
    }
}

/// Claims this turn for the person as [`claim_turn_for_person`] does and hands it over with `deliver`,
/// in one step: a claim whose delivery fails is taken back. `deliver` is called only when the turn is
/// the person's. `token` is this claim's own.
pub fn give_turn_to_person(
    codex_home: &std::path::Path,
    thread_id: &str,
    turn_id: &str,
    token: &str,
    deliver: impl FnOnce() -> bool,
) -> bool {
    let store = ragon_automations::AutomationStore::new(codex_home);
    let mut runs = heartbeat_runs(&store, thread_id);
    runs.retain(|run| run.turn_id.is_none());
    // Asked again with the claims written: a run may have started or decided since.
    let deliver = || turn_owner(codex_home, thread_id, turn_id) == TurnOwner::Person && deliver();
    if runs.is_empty() {
        return deliver();
    }
    let runs: Vec<_> = runs.iter().map(|run| (run.automation_id.as_str(), run.run_id.as_str())).collect();
    store.give_turn_to_person(&runs, turn_id, token, deliver).unwrap_or(false)
}

/// The heartbeat runs in flight that are, or may still be, in this chat.
fn heartbeat_runs(store: &ragon_automations::AutomationStore, thread_id: &str) -> Vec<ragon_automations::RunRecord> {
    use ragon_automations::RunState;

    let mut runs = Vec::new();
    for item in store.list().unwrap_or_default() {
        if !item.file.as_ref().is_some_and(|file| {
            file.kind == ragon_automations::AutomationKind::Heartbeat && file.target_thread_id.as_deref() == Some(thread_id)
        }) {
            continue;
        }
        runs.extend(store.list_runs(Some(&item.id), None).unwrap_or_default().into_iter().filter(|run| {
            matches!(run.state, RunState::Starting | RunState::Running | RunState::NeedsApproval)
                && run.thread_id.as_deref().is_none_or(|t| t == thread_id)
        }));
    }
    runs
}

/// Pauses every active local heartbeat automation bound to `thread_id` while keeping its file on
/// disk (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md Q9, fixing upstream's deletion on chat archive).
pub fn pause_heartbeats_for_thread(
    codex_home: &std::path::Path,
    local_machine: Option<&str>,
    thread_id: &str,
    now_ms: i64,
) -> usize {
    if thread_id.trim().is_empty() {
        return 0;
    }
    let store = ragon_automations::AutomationStore::new(codex_home);
    let Ok(items) = store.list() else {
        return 0;
    };
    let patch = ragon_automations::AutomationPatch {
        status: Some(ragon_automations::AutomationStatus::Paused),
        ..ragon_automations::AutomationPatch::default()
    };
    let mut paused = 0usize;
    for item in items {
        if let Some(local) = local_machine
            && item.sidecar.node.as_deref().is_some_and(|owner| owner != local)
        {
            continue;
        }
        let Some(file) = item.file.as_ref() else { continue };
        if file.kind == ragon_automations::AutomationKind::Heartbeat
            && file.status == ragon_automations::AutomationStatus::Active
            && file.target_thread_id.as_deref() == Some(thread_id)
            && store.update(&item.id, &patch, None, now_ms).is_ok()
        {
            paused += 1;
        }
    }
    paused
}

/// Held by a unit test that starts programs and by one that takes a lock again at once. A child has a copy
/// of every file this process holds open until it runs its own program, locks included.
#[cfg(test)]
fn starts_programs() -> std::sync::MutexGuard<'static, ()> {
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ALONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
