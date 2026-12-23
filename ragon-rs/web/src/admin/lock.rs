//! What the primary remembers between admin requests: the change lock of each node (one changing
//! action per node at a time, RQ-24.1), who is on the page (presence), and the nonces of the last
//! ten minutes (ADMIN_UI §10.2).

use std::collections::HashMap;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde_json::Value;

/// Whether an action changes every node of the group, so its job holds every node's change lock
/// until it ends (the lock bridge of row A30-F1): the move of the primary (`node.primary` with
/// `primaryId`, RQ-45.1), whose job takes no lock of its own on the nodes it changes.
pub fn group_wide(action: &str, inputs: &Value) -> bool {
    action == "node.primary" && inputs.get("primaryId").and_then(Value::as_str).is_some_and(|id| !id.is_empty())
}

/// Whether this is a reboot or shutdown the admin forced (RQ-30.2): it ends every job with the machine,
/// so a change lock another holder has does not stop it.
pub fn forced_power(action: &str, inputs: &Value) -> bool {
    matches!(action, "node.reboot" | "node.shutdown") && inputs.get("force").and_then(Value::as_bool) == Some(true)
}

/// How long a legacy `/api/admin/run` nonce is kept.
pub const NONCE_KEEP: u64 = 10 * 60;
/// How long an official Admin REST v1 `Idempotency-Key` receipt and intent claim are retained (24 hours).
pub const REST_RECEIPT_KEEP: u64 = 24 * 60 * 60;
/// How long an admin counts as on the page after the last request.
pub const PRESENT_FOR: u64 = 60;
/// Admin locks after this long without admin activity (RQ-37.1).
pub const IDLE_LOCK: u64 = 30 * 60;

/// The time source, with a skew a test moves.
#[derive(Default)]
pub struct Clock {
    skew: AtomicI64,
}

impl Clock {
    /// Seconds since the Unix epoch.
    pub fn now(&self) -> u64 {
        let real = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
        (real + self.skew.load(Ordering::Relaxed)).max(0) as u64
    }

    /// Moves the clock forward (tests).
    pub fn advance(&self, seconds: u64) {
        self.skew.fetch_add(seconds as i64, Ordering::Relaxed);
    }
}

/// Who holds a node's change lock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub user_id: String,
    pub username: String,
    pub action: String,
    pub since: u64,
    pub job: Option<String>,
}

/// What a nonce has done so far.
#[derive(Debug, PartialEq)]
pub enum Claim {
    /// First sight: the request may run.
    Fresh,
    /// Seen before and answered for this target and action: the first answer.
    Answered(Value),
    /// Seen before for another target or action.
    Conflict,
    /// Seen before and still running.
    Running,
}

struct NonceEntry {
    at: u64,
    nonce: String,
    node: String,
    action: String,
    job: bool,
    answer: Option<Value>,
}

#[derive(Default)]
pub struct State {
    locks: HashMap<String, Holder>,
    nonces: HashMap<String, Vec<NonceEntry>>,
    presence: HashMap<String, (String, u64)>,
    /// The last admin activity of each user, in seconds.
    active: HashMap<String, u64>,
    /// The nodes a job of the whole group holds, by job id, let go together when it ends.
    groups: HashMap<String, Vec<String>>,
}

impl State {
    /// Notes that `user` is on the page now.
    pub fn touch(&mut self, user_id: &str, username: &str, now: u64) {
        self.presence.retain(|_, (_, at)| now.saturating_sub(*at) < PRESENT_FOR * 10);
        self.presence.insert(user_id.to_string(), (username.to_string(), now));
    }

    /// Whether the user's Admin mode is locked for idleness. A user not seen yet is not locked:
    /// the page's sign-in is the start of their time.
    pub fn idle_locked(&self, user_id: &str, now: u64) -> bool {
        self.active.get(user_id).is_some_and(|at| now.saturating_sub(*at) >= IDLE_LOCK)
    }

    /// Notes admin activity (a request a person made, or the unlock), which restarts the 30 minutes.
    pub fn active(&mut self, user_id: &str, now: u64) {
        self.active.insert(user_id.to_string(), now);
    }

    /// Starts the first 30 minutes of a user not seen before, and leaves a running one alone.
    pub fn first_seen(&mut self, user_id: &str, now: u64) {
        self.active.entry(user_id.to_string()).or_insert(now);
    }

    /// The usernames of the admins on the page in the last minute, in order.
    pub fn here(&self, now: u64) -> Vec<String> {
        let mut names: Vec<String> = self.presence.values().filter(|(_, at)| now.saturating_sub(*at) < PRESENT_FOR).map(|(name, _)| name.clone()).collect();
        names.sort();
        names
    }

    /// The first answer to a nonce already used by this user for `node`, `action` and `job`.
    pub fn peek(&mut self, user_id: &str, nonce: &str, node: &str, action: &str, job: bool, now: u64) -> Claim {
        self.peek_for(user_id, nonce, node, action, job, now, NONCE_KEEP)
    }

    /// Same as [`State::peek`], with an explicit retention window (e.g. [`REST_RECEIPT_KEEP`]).
    #[allow(clippy::too_many_arguments)]
    pub fn peek_for(&mut self, user_id: &str, nonce: &str, node: &str, action: &str, job: bool, now: u64, keep: u64) -> Claim {
        let list = self.nonces.entry(user_id.to_string()).or_default();
        list.retain(|entry| now.saturating_sub(entry.at) < keep);
        match list.iter().find(|entry| entry.nonce == nonce) {
            None => Claim::Fresh,
            Some(entry) if entry.node != node || entry.action != action || entry.job != job => Claim::Conflict,
            Some(entry) => match &entry.answer {
                Some(answer) => Claim::Answered(answer.clone()),
                None => Claim::Running,
            },
        }
    }

    /// Uses a nonce: `Fresh` only the first time, atomically.
    pub fn claim(&mut self, user_id: &str, nonce: &str, node: &str, action: &str, job: bool, now: u64) -> Claim {
        self.claim_for(user_id, nonce, node, action, job, now, NONCE_KEEP)
    }

    /// Same as [`State::claim`], with an explicit retention window (e.g. [`REST_RECEIPT_KEEP`]).
    #[allow(clippy::too_many_arguments)]
    pub fn claim_for(&mut self, user_id: &str, nonce: &str, node: &str, action: &str, job: bool, now: u64, keep: u64) -> Claim {
        match self.peek_for(user_id, nonce, node, action, job, now, keep) {
            Claim::Fresh => {
                self.nonces.entry(user_id.to_string()).or_default().push(NonceEntry {
                    at: now,
                    nonce: nonce.to_string(),
                    node: node.to_string(),
                    action: action.to_string(),
                    job,
                    answer: None,
                });
                Claim::Fresh
            }
            seen => seen,
        }
    }

    /// Keeps the answer a claimed nonce gets.
    pub fn answer(&mut self, user_id: &str, nonce: &str, answer: Value) {
        if let Some(entry) = self.nonces.get_mut(user_id).and_then(|list| list.iter_mut().find(|entry| entry.nonce == nonce)) {
            entry.answer = Some(answer);
        }
    }

    /// Gives a claimed nonce back unless it got its answer (the request ended without one).
    pub fn forget_unanswered(&mut self, user_id: &str, nonce: &str) {
        if let Some(list) = self.nonces.get_mut(user_id) {
            list.retain(|entry| entry.nonce != nonce || entry.answer.is_some());
        }
    }

    /// Gives a claimed nonce back (the request ran nothing).
    pub fn forget(&mut self, user_id: &str, nonce: &str) {
        if let Some(list) = self.nonces.get_mut(user_id) {
            list.retain(|entry| entry.nonce != nonce);
        }
    }

    /// Takes the change lock of every node in `nodes` for one holder, or of none: the first busy
    /// node and its holder otherwise.
    pub fn take_all(&mut self, nodes: &[String], holder: Holder) -> Result<(), (String, Holder)> {
        if let Some((node, held)) = nodes.iter().find_map(|node| self.locks.get(node).map(|held| (node.clone(), held.clone()))) {
            return Err((node, held));
        }
        for node in nodes {
            self.locks.insert(node.clone(), holder.clone());
        }
        Ok(())
    }

    /// Records the job that now holds the lock of every node in `nodes` (one node, or the group).
    pub fn bind_group(&mut self, nodes: &[String], job: &str) {
        for node in nodes {
            self.bind_job(node, job);
        }
        if nodes.len() > 1 {
            self.groups.insert(job.to_string(), nodes.to_vec());
        }
    }

    /// A job ended on `node`: its lock there is let go, and every other lock it took with it. Only
    /// a node the job holds speaks for it: an end read from a node outside the job's group (or with
    /// a job id the node's lock does not name) lets nothing go.
    pub fn release_job(&mut self, node: &str, job: &str) {
        let in_group = self.groups.get(job).is_some_and(|nodes| nodes.iter().any(|each| each == node));
        let holds = self.locks.get(node).is_some_and(|held| held.job.as_deref() == Some(job));
        if !in_group && !holds {
            return;
        }
        self.release(node, Some(job));
        for other in self.groups.remove(job).unwrap_or_default() {
            self.release(&other, Some(job));
        }
    }

    /// Lets a node's change lock go: when `job` is given only if that job holds it.
    pub fn release(&mut self, node: &str, job: Option<&str>) {
        let matches = self.locks.get(node).is_some_and(|held| job.is_none() || held.job.as_deref() == job);
        if matches {
            self.locks.remove(node);
        }
    }

    /// Records the job that now holds a node's lock.
    pub fn bind_job(&mut self, node: &str, job: &str) {
        if let Some(held) = self.locks.get_mut(node) {
            held.job = Some(job.to_string());
        }
    }

    /// Who holds a node's lock.
    pub fn holder(&self, node: &str) -> Option<Holder> {
        self.locks.get(node).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn holder(user: &str, action: &str) -> Holder {
        Holder { user_id: user.into(), username: user.into(), action: action.into(), since: 1, job: None }
    }

    fn ids(nodes: &[&str]) -> Vec<String> {
        nodes.iter().map(|node| node.to_string()).collect()
    }

    #[test]
    fn only_a_move_of_the_primary_holds_the_whole_group() {
        assert!(group_wide("node.primary", &json!({ "primaryId": "n2" })));
        assert!(!group_wide("node.primary", &json!({ "self": true })));
        assert!(!group_wide("node.primary", &json!({ "primaryId": "" })));
        assert!(!group_wide("node.disable", &json!({ "primaryId": "n2" })));
    }

    #[test]
    fn a_group_lock_is_taken_whole_or_not_at_all() {
        let mut state = State::default();
        assert!(state.take_all(&ids(&["n3"]), holder("bo", "chat.stop")).is_ok());
        let busy = state.take_all(&ids(&["n1", "n2", "n3"]), holder("ana", "node.primary"));
        let (node, held) = busy.unwrap_err();
        assert_eq!((node.as_str(), held.username.as_str(), held.action.as_str()), ("n3", "bo", "chat.stop"));
        assert_eq!(state.holder("n1"), None, "nothing was taken");
        assert_eq!(state.holder("n2"), None);
        state.release("n3", None);
        assert!(state.take_all(&ids(&["n1", "n2", "n3"]), holder("ana", "node.primary")).is_ok());
        for node in ["n1", "n2", "n3"] {
            assert_eq!(state.holder(node).unwrap().action, "node.primary");
        }
    }

    #[test]
    fn the_job_of_a_group_lock_lets_every_node_go_when_it_ends() {
        let mut state = State::default();
        state.take_all(&ids(&["n1", "n2", "n3"]), holder("ana", "node.primary")).unwrap();
        state.take_all(&ids(&["n4"]), holder("bo", "chat.stop")).unwrap();
        state.bind_group(&ids(&["n1", "n2", "n3"]), "aaaaaaaaaaaaaaaa");
        state.bind_group(&ids(&["n4"]), "bbbbbbbbbbbbbbbb");
        state.release_job("n1", "aaaaaaaaaaaaaaaa");
        for node in ["n1", "n2", "n3"] {
            assert_eq!(state.holder(node), None);
        }
        assert_eq!(state.holder("n4").unwrap().job.as_deref(), Some("bbbbbbbbbbbbbbbb"), "another job keeps its lock");
    }

    #[test]
    fn an_end_read_from_a_node_outside_the_group_lets_nothing_go() {
        let mut state = State::default();
        state.take_all(&ids(&["n1", "n2"]), holder("ana", "node.primary")).unwrap();
        state.bind_group(&ids(&["n1", "n2"]), "aaaaaaaaaaaaaaaa");
        state.take_all(&ids(&["n3"]), holder("bo", "chat.stop")).unwrap();
        state.bind_group(&ids(&["n3"]), "bbbbbbbbbbbbbbbb");
        // n3 answers an end for the group's job id: it does not hold that job, so it is not heard.
        state.release_job("n3", "aaaaaaaaaaaaaaaa");
        state.release_job("n9", "aaaaaaaaaaaaaaaa");
        for node in ["n1", "n2"] {
            assert_eq!(state.holder(node).unwrap().job.as_deref(), Some("aaaaaaaaaaaaaaaa"));
        }
        assert_eq!(state.holder("n3").unwrap().job.as_deref(), Some("bbbbbbbbbbbbbbbb"));
        state.release_job("n2", "aaaaaaaaaaaaaaaa");
        for node in ["n1", "n2"] {
            assert_eq!(state.holder(node), None);
        }
    }

    #[test]
    fn a_job_of_one_node_lets_only_that_node_go() {
        let mut state = State::default();
        for node in ["n1", "n2"] {
            state.take_all(&ids(&[node]), holder("bo", "chat.start")).unwrap();
            state.bind_group(&ids(&[node]), "aaaaaaaaaaaaaaaa");
        }
        state.release_job("n1", "aaaaaaaaaaaaaaaa");
        assert_eq!(state.holder("n1"), None);
        assert_eq!(state.holder("n2").unwrap().action, "chat.start");
    }
}
