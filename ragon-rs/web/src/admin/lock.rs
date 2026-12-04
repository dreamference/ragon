//! What the primary remembers between admin requests: the change lock of each node (one changing
//! action per node at a time, RQ-24.1), who is on the page (presence), and the nonces of the last
//! ten minutes (ADMIN_UI §10.2).

use std::collections::HashMap;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use serde_json::Value;

/// How long a nonce is kept.
pub const NONCE_KEEP: u64 = 10 * 60;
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
    /// Seen before and answered: the first answer.
    Answered(Value),
    /// Seen before and still running.
    Running,
}

#[derive(Default)]
pub struct State {
    locks: HashMap<String, Holder>,
    nonces: HashMap<String, Vec<(u64, String, Option<Value>)>>,
    presence: HashMap<String, (String, u64)>,
    /// The last admin activity of each user, in seconds.
    active: HashMap<String, u64>,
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

    /// When the user's idle lock began, if it holds at `now`.
    pub fn locked_since(&self, user_id: &str, now: u64) -> Option<u64> {
        self.idle_locked(user_id, now).then(|| self.active.get(user_id).map_or(now, |at| at + IDLE_LOCK))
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

    /// The first answer to a nonce already used by this user, without using it.
    pub fn peek(&mut self, user_id: &str, nonce: &str, now: u64) -> Claim {
        let list = self.nonces.entry(user_id.to_string()).or_default();
        list.retain(|(at, _, _)| now.saturating_sub(*at) < NONCE_KEEP);
        match list.iter().find(|(_, seen, _)| seen == nonce) {
            None => Claim::Fresh,
            Some((_, _, Some(answer))) => Claim::Answered(answer.clone()),
            Some((_, _, None)) => Claim::Running,
        }
    }

    /// Uses a nonce: `Fresh` only the first time, atomically.
    pub fn claim(&mut self, user_id: &str, nonce: &str, now: u64) -> Claim {
        match self.peek(user_id, nonce, now) {
            Claim::Fresh => {
                self.nonces.entry(user_id.to_string()).or_default().push((now, nonce.to_string(), None));
                Claim::Fresh
            }
            seen => seen,
        }
    }

    /// Keeps the answer a claimed nonce gets.
    pub fn answer(&mut self, user_id: &str, nonce: &str, answer: Value) {
        if let Some(entry) = self.nonces.get_mut(user_id).and_then(|list| list.iter_mut().find(|(_, seen, _)| seen == nonce)) {
            entry.2 = Some(answer);
        }
    }

    /// Gives a claimed nonce back (the request ran nothing).
    pub fn forget(&mut self, user_id: &str, nonce: &str) {
        if let Some(list) = self.nonces.get_mut(user_id) {
            list.retain(|(_, seen, _)| seen != nonce);
        }
    }

    /// Takes a node's change lock for `holder`, or says who has it.
    pub fn take(&mut self, node: &str, holder: Holder) -> Result<(), Holder> {
        match self.locks.get(node) {
            Some(held) => Err(held.clone()),
            None => {
                self.locks.insert(node.to_string(), holder);
                Ok(())
            }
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
