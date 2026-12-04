//! The automations API inside `ragon web` (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.1).
//!
//! The scheduler, admission and the handlers live in `ragon-rs/automations-sched`; this crate only
//! carries the routes. The launcher installs the handler at start with [`install`], so this crate
//! takes no dependency on the automations crate (the release build copies `ragon-rs/` alone, and
//! the contract's stand-in sits outside it). Until a handler is installed the routes answer 503.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;

/// `(method, path, query, body) -> (status, JSON)`, or `None` for a path that is not an
/// automations route.
pub type Handler = dyn Fn(&str, &str, &HashMap<String, String>, &[u8]) -> Option<(u16, serde_json::Value)> + Send + Sync;

static HANDLER: OnceLock<Arc<Handler>> = OnceLock::new();

/// Installs the handler; the first call wins and later ones return `false`.
pub fn install(handler: Arc<Handler>) -> bool {
    HANDLER.set(handler).is_ok()
}

/// Answers one request: the installed handler's answer, 404 for a path it does not own, or 503
/// when none is installed.
pub fn answer(method: &str, path: &str, query: &HashMap<String, String>, body: &[u8]) -> (u16, serde_json::Value) {
    match HANDLER.get() {
        Some(handler) => handler(method, path, query, body).unwrap_or_else(|| (404, serde_json::json!({ "error": "no such automations route" }))),
        None => (503, serde_json::json!({ "error": "automations are not built into this ragon web" })),
    }
}
