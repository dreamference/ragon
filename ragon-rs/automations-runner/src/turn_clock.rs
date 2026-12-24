//! How long a turn may still last. The time the model lets it wait does not use up its minutes.
//!
//! At a primary with nodes an automation's model calls wait for a free seat, behind people's
//! (`X-Ragon-Class: background`, specs/DREAMFERENCE_FRONTDOOR.md §2.4). The primary does not tell
//! the client that a call waits, so the runner reads it from the turn: the model has the word while
//! no item but a compaction is open and no approval is asked for.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde_json::Value;

/// The time limit of one turn.
#[derive(Debug)]
pub struct TurnClock {
    limit: Duration,
    seat_wait: Duration,
    worked: Duration,
    waited: Duration,
    since: Instant,
    open: HashSet<String>,
    approval: bool,
}

impl TurnClock {
    /// Starts the clock of a turn that was just sent.
    ///
    /// Args:
    ///     limit: How long the run may work.
    ///     seat_wait: How long it may wait for the model beyond that, all its calls together.
    ///     worked: What the run has used of `limit` before the turn.
    pub fn new(limit: Duration, seat_wait: Duration, worked: Duration, now: Instant) -> Self {
        Self { limit, seat_wait, worked, waited: Duration::ZERO, since: now, open: HashSet::new(), approval: false }
    }

    fn waits(&self) -> bool {
        self.open.is_empty() && !self.approval
    }

    fn advance(&mut self, now: Instant) {
        let passed = now.saturating_duration_since(self.since);
        self.since = now;
        let free = if self.waits() { passed.min(self.seat_wait.saturating_sub(self.waited)) } else { Duration::ZERO };
        self.waited += free;
        self.worked += passed - free;
    }

    /// The time until the turn is to be ended if nothing happens; zero when it is over.
    pub fn left(&mut self, now: Instant) -> Duration {
        self.advance(now);
        let work = self.limit.saturating_sub(self.worked);
        if work.is_zero() || !self.waits() { work } else { work + self.seat_wait.saturating_sub(self.waited) }
    }

    /// Follows a notification of this thread.
    pub fn observe(&mut self, now: Instant, method: &str, params: &Value) {
        let Some(id) = params.pointer("/item/id").and_then(Value::as_str) else { return };
        match method {
            "item/started" => {
                self.advance(now);
                // A compaction is one model call: its item opens before the call has a seat.
                if params.pointer("/item/type").and_then(Value::as_str) != Some("contextCompaction") {
                    self.open.insert(id.to_owned());
                }
            }
            "item/completed" => {
                self.advance(now);
                self.open.remove(id);
                self.approval = false;
            }
            _ => {}
        }
    }

    /// The run asks for an approval: it waits for a person then, which its minutes pay for (Q10).
    pub fn asks_approval(&mut self, now: Instant) {
        self.advance(now);
        self.approval = true;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const fn min(minutes: u64) -> Duration {
        Duration::from_secs(minutes * 60)
    }

    fn item(id: &str) -> Value {
        json!({"threadId": "t", "item": {"id": id, "type": "commandExecution"}})
    }

    #[test]
    fn a_wait_for_the_model_does_not_use_up_the_minutes() {
        let start = Instant::now();
        let mut clock = TurnClock::new(min(30), min(30), min(1), start);
        // The first answer after 20 minutes, one minute of work, then a second wait of 9 minutes.
        clock.observe(start + min(20), "item/started", &item("a"));
        clock.observe(start + min(21), "item/completed", &item("a"));
        clock.observe(start + min(30), "item/started", &item("b"));
        assert_eq!(clock.left(start + min(30)), min(28));
        assert_eq!(clock.left(start + min(57)), min(1));
        assert_eq!(clock.left(start + min(58)), Duration::ZERO);
    }

    #[test]
    fn a_compaction_that_waits_for_a_seat_does_not_use_up_the_minutes() {
        let start = Instant::now();
        let mut clock = TurnClock::new(min(10), min(30), min(9), start);
        let compaction = json!({"threadId": "t", "item": {"id": "c", "type": "contextCompaction"}});
        clock.observe(start, "item/started", &compaction);
        assert_eq!(clock.left(start + min(2)), min(29));
        clock.observe(start + min(3), "item/completed", &compaction);
        clock.observe(start + min(3), "item/started", &item("a"));
        assert_eq!(clock.left(start + min(3)), min(1));
    }

    #[test]
    fn all_waits_together_have_a_bound() {
        let start = Instant::now();
        let mut clock = TurnClock::new(min(10), min(30), Duration::ZERO, start);
        assert_eq!(clock.left(start), min(40));
        clock.observe(start + min(25), "item/started", &item("a"));
        clock.observe(start + min(27), "item/completed", &item("a"));
        // 5 minutes of waiting and 8 of work are left; a silent server ends the run after both.
        assert_eq!(clock.left(start + min(27)), min(13));
        assert_eq!(clock.left(start + min(39)), min(1));
        assert_eq!(clock.left(start + min(40)), Duration::ZERO);
    }

    #[test]
    fn work_and_approvals_use_up_the_minutes() {
        let start = Instant::now();
        let mut clock = TurnClock::new(min(10), min(30), Duration::ZERO, start);
        clock.observe(start, "item/started", &item("a"));
        clock.observe(start, "item/started", &item("b"));
        clock.observe(start + min(3), "item/completed", &item("a"));
        assert_eq!(clock.left(start + min(4)), min(6), "one item is still open");
        clock.observe(start + min(4), "item/completed", &item("b"));
        clock.asks_approval(start + min(4));
        assert_eq!(clock.left(start + min(9)), min(1));
        assert_eq!(clock.left(start + min(10)), Duration::ZERO);
        // Its minutes are used up: the end of the item at that moment gives it no new wait.
        clock.observe(start + min(10), "item/completed", &item("b"));
        assert_eq!(clock.left(start + min(10)), Duration::ZERO);
    }
}
