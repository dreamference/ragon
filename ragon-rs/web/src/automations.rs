//! The automations API inside `ragon web` (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.1).
//!
//! Each web server installs its own store-backed handler before scheduler startup.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::OnceLock;

/// `(method, path, query, body) -> (status, JSON)`, or `None` for a path that is not an
/// automations route.
pub type Handler = dyn Fn(&str, &str, &HashMap<String, String>, &[u8]) -> Option<(u16, serde_json::Value)> + Send + Sync;

#[derive(Default)]
pub struct Routes {
    handler: OnceLock<Arc<Handler>>,
}

impl Routes {
    /// Installs the handler; the first call wins and later ones return `false`.
    pub fn install(&self, handler: Arc<Handler>) -> bool {
        self.handler.set(handler).is_ok()
    }

    /// Answers one request: the installed handler's answer, 404 for a path it does not own, or 503
    /// when none is installed.
    pub fn answer(&self, method: &str, path: &str, query: &HashMap<String, String>, body: &[u8]) -> (u16, serde_json::Value) {
        match self.handler.get() {
            Some(handler) => handler(method, path, query, body).unwrap_or_else(|| (404, serde_json::json!({ "error": "no such automations route" }))),
            None => (503, serde_json::json!({ "error": "automations are not built into this ragon web" })),
        }
    }
}
