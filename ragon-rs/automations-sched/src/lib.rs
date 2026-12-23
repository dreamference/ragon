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

pub use api::{Api, ApiResponse};
pub use engine::{Control, Machine, Scheduler, Settings, TickReport};
pub use ragon_automations;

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
    use ragon_automations::RunState;

    if thread_id.is_empty() || turn_id.is_empty() {
        return TurnOwner::Person;
    }
    let store = ragon_automations::AutomationStore::new(codex_home);
    let mut owner = TurnOwner::Person;
    for item in store.list().unwrap_or_default() {
        if !item.file.as_ref().is_some_and(|file| {
            file.kind == ragon_automations::AutomationKind::Heartbeat && file.target_thread_id.as_deref() == Some(thread_id)
        }) {
            continue;
        }
        for run in store.list_runs(Some(&item.id), None).unwrap_or_default() {
            if !matches!(run.state, RunState::Starting | RunState::Running | RunState::NeedsApproval)
                || run.thread_id.as_deref().is_some_and(|t| t != thread_id)
            {
                continue;
            }
            match run.turn_id.as_deref() {
                Some(turn) if turn == turn_id => return TurnOwner::Heartbeat,
                Some(_) => {}
                None => owner = TurnOwner::Undecided,
            }
        }
    }
    owner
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
