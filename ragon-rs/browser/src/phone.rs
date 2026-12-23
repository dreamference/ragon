//! Browsing for a turn sent from a phone (specs/DREAMFERENCE_RAGON_BROWSER_USE.md §15.2 BR-8).
//!
//! The shared app-server gives a phone bridge's threads, and no others, a `ragon browser serve`
//! of their own with [`PHONE_ENV`] set. That server
//!
//! - uses the clean browser without a window, never the user's own (`choice.rs`): the person who
//!   asked is not at this screen;
//! - runs a tool only while the bridge's own turn runs in the thread, which the bridge's mark in
//!   the runtime directory shows. A turn that somebody else starts in the thread gets no browser;
//! - takes an approval only with the proof from that mark. Every client that follows the thread
//!   may see the question, but only the bridge can say yes to it.

use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Set by the launcher on the browser server of a phone bridge's thread.
pub const PHONE_ENV: &str = "RAGON_BROWSER_PHONE";

/// The answer's field that carries the proof, beside `decision`.
pub const PROOF_FIELD: &str = "proof";

/// The tool result when no turn of the phone runs in the thread.
pub const NOT_FROM_PHONE: &str = "the browser in this conversation works only for messages sent from the phone; nothing was done";

pub fn is_on(var: impl Fn(&str) -> Option<OsString>) -> bool {
    var(PHONE_ENV).is_some_and(|value| !value.is_empty())
}

/// The marks this server's calls and approvals are checked against.
#[derive(Clone, Debug)]
pub struct Phone {
    marks: PathBuf,
}

impl Phone {
    pub fn new(marks: PathBuf) -> Self {
        Self { marks }
    }

    /// The phone mode of this process, if the launcher set it.
    pub fn from_env(var: impl Fn(&str) -> Option<OsString>, codex_home: &Path) -> Option<Self> {
        is_on(var).then(|| Self::new(ragon_airgapped::bridge_marks_dir(codex_home)))
    }

    /// Whether the bridge's own turn runs in `thread`.
    pub fn turn_runs(&self, thread: Option<&str>) -> bool {
        self.proof(thread).is_some()
    }

    fn proof(&self, thread: Option<&str>) -> Option<String> {
        ragon_airgapped::bridge_proof(&self.marks, thread?)
    }

    /// The bridge's answer without its proof, as the other modes get it; None for an approval that
    /// did not come from the bridge. A refusal needs no proof.
    pub fn verified(&self, thread: Option<&str>, mut response: Value) -> Option<Value> {
        if response.pointer("/result/action").and_then(Value::as_str) != Some("accept") {
            return Some(response);
        }
        let given = response.pointer_mut("/result/content")?.as_object_mut()?.remove(PROOF_FIELD)?;
        same(given.as_str()?, &self.proof(thread)?).then_some(response)
    }
}

/// Equality that does not stop at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |different, (a, b)| different | (a ^ b)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_running_turns_proof_approves() {
        let dir = tempfile::tempdir().unwrap();
        let phone = Phone::new(dir.path().to_path_buf());
        let proof = "p".repeat(64);
        let accept = |content: Value| json!({"id": "1", "result": {"action": "accept", "content": content}});
        let good = accept(json!({"decision": "once", "proof": proof}));
        assert!(!phone.turn_runs(Some("t")));
        assert_eq!(phone.verified(Some("t"), good.clone()), None, "no turn of the phone runs");
        ragon_airgapped::mark_bridge_thread(dir.path(), "t", &proof).unwrap();
        assert!(phone.turn_runs(Some("t")) && !phone.turn_runs(Some("u")) && !phone.turn_runs(None));
        assert_eq!(phone.verified(Some("t"), good.clone()), Some(accept(json!({"decision": "once"}))));
        for forged in [
            accept(json!({"decision": "once"})),
            accept(json!({"decision": "once", "proof": "q".repeat(64)})),
            accept(json!({"decision": "once", "proof": ""})),
            accept(json!({"decision": "once", "proof": 1})),
            json!({"id": "1", "result": {"action": "accept"}}),
        ] {
            assert_eq!(phone.verified(Some("t"), forged.clone()), None, "{forged}");
        }
        assert_eq!(phone.verified(Some("u"), good), None, "another thread's proof");
        let declined = json!({"id": "1", "result": {"action": "decline"}});
        assert_eq!(phone.verified(Some("t"), declined.clone()), Some(declined));
    }

    #[test]
    fn the_launchers_marker_turns_the_mode_on() {
        let home = Path::new("/home");
        assert!(Phone::from_env(|_| None, home).is_none());
        assert!(Phone::from_env(|_| Some("".into()), home).is_none());
        assert!(Phone::from_env(|name| (name == PHONE_ENV).then(|| "1".into()), home).is_some());
    }
}
