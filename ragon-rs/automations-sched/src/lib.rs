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

/// Whether a runner owns this exact turn. A relay that joins mid-turn can miss the
/// user-message notification (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §5).
pub fn heartbeat_run_owns_turn(codex_home: &std::path::Path, thread_id: &str, turn_id: &str) -> bool {
    if thread_id.is_empty() || turn_id.is_empty() {
        return false;
    }
    let store = ragon_automations::AutomationStore::new(codex_home);
    let Ok(items) = store.list() else { return false };
    items.iter().any(|item| {
        let Some(file) = item.file.as_ref() else { return false };
        file.kind == ragon_automations::AutomationKind::Heartbeat
            && file.target_thread_id.as_deref() == Some(thread_id)
            && store.list_runs(Some(&item.id), None).is_ok_and(|runs| {
                runs.iter().any(|r| {
                    r.thread_id.as_deref() == Some(thread_id)
                        && r.turn_id.as_deref() == Some(turn_id)
                        && matches!(
                            r.state,
                            ragon_automations::RunState::Running
                                | ragon_automations::RunState::NeedsApproval
                        )
                })
            })
    })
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
