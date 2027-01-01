//! A tag in an allowed Signal group by someone who is not the owner or a named member
//! (specs/DREAMFERENCE_RAGON_MESSENGER_GROUPS.md GR-9 to GR-11): an answer, and nothing else.
//!
//! Apart from `group_turns` on purpose: such a question never joins the group's
//! thread, so a named member's later "do it" cannot run what a stranger asked for (GR-10). Each one
//! is a thread of its own on an answers-only link of its own (`agent::answer`), which `ragon web`
//! holds to the profile. One runs per group at a time and a few wait behind it.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::Path;

use crate::group_turns::INPUT_KEEP;
use crate::group_turns::WAITING;
use crate::groups;

/// Questions counted per person per hour (owner answer Q120).
pub const USER_PER_HOUR: usize = 10;
/// Questions counted per group per hour.
pub const GROUP_PER_HOUR: usize = 60;
const HOUR_MS: u64 = 3_600_000;
/// The people and the groups that are remembered at once.
const KEYS: usize = 4096;

/// What `serve` does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// Nothing: the question waits, or is dropped without a word.
    Nothing,
    /// One line into the group.
    Say(&'static str),
    /// Ask this on a link of its own; `Strangers::done` follows when it ended.
    Ask { group: String, question: Question },
}

/// A stranger's question, and the tag that its answer quotes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub sender: String,
    /// When Signal says that the tag was sent, which is its name there.
    pub stamp: u64,
}

pub const BUSY: &str = "I am still busy with earlier messages; ask again in a moment.";
pub const OVER_LIMIT: &str = "Too many questions in the last hour; ask again later.";

/// The questions in hand and those of the last hour.
#[derive(Debug, Default)]
pub struct Strangers {
    /// The groups with a question running, and what waits behind it.
    running: HashMap<String, VecDeque<Question>>,
    users: HashMap<String, VecDeque<u64>>,
    groups: HashMap<String, VecDeque<u64>>,
    /// When a group was last told that it is over the limit.
    told: HashMap<String, u64>,
    /// The log kind of the last refusal, until `refusal_line` takes it.
    refused: Option<&'static str>,
    /// Refusals written to the group log in the last hour, per person and per group.
    logged_users: HashMap<String, VecDeque<u64>>,
    logged_groups: HashMap<String, VecDeque<u64>>,
    /// When a group's log last got the one line that stands for the refusals past the limit.
    logged_rest: HashMap<String, u64>,
}

/// Drops what is an hour old; whether anything is left.
fn within(window: &mut VecDeque<u64>, now: u64) -> bool {
    while window.front().is_some_and(|at| now.saturating_sub(*at) >= HOUR_MS) {
        window.pop_front();
    }
    !window.is_empty()
}

// Keep the newest entries if an old log has more rows than the current limit.
fn restore_window(windows: &mut HashMap<String, VecDeque<u64>>, key: &str, at: u64, limit: usize) {
    if windows.len() >= KEYS && !windows.contains_key(key) {
        return;
    }
    let window = windows.entry(key.to_string()).or_default();
    let index = window.partition_point(|previous| *previous <= at);
    window.insert(index, at);
    if window.len() > limit {
        window.pop_front();
    }
}

impl Strangers {
    /// Restore the refusal audit budget from the existing log's second-resolution timestamps.
    /// The log contains no record of accepted questions.
    pub(crate) fn from_admin_log(dir: &Path, now: u64) -> std::io::Result<Self> {
        let mut state = Self::default();
        groups::read_admin_log(dir, |row, _| {
            let Some(row) = row else { return Ok(()) };
            let Some(at) = row["at"].as_u64().and_then(|seconds| seconds.checked_mul(1000)) else {
                return Ok(());
            };
            if at > now || now - at >= HOUR_MS
                || row["change"].as_str() != Some("refusal")
                || row["role"].as_str() != Some("answers-only")
            {
                return Ok(());
            }
            let Some(group) = row["group"].as_str().filter(|id| groups::valid_id(id)) else {
                return Ok(());
            };
            let Some(user) = row["user"].as_str().filter(|id| groups::valid_id(id)) else {
                return Ok(());
            };
            match row["kind"].as_str() {
                Some("rate-limit") => {
                    if let Some(previous) = state.logged_rest.get_mut(group) {
                        *previous = (*previous).max(at);
                    } else if state.logged_rest.len() < KEYS {
                        state.logged_rest.insert(group.to_string(), at);
                    }
                }
                Some("refused-rate-user" | "refused-rate-group" | "refused-capacity" | "refused-stop") => {
                    restore_window(&mut state.logged_users, user, at, USER_PER_HOUR);
                    restore_window(&mut state.logged_groups, group, at, GROUP_PER_HOUR);
                }
                _ => {}
            }
            Ok(())
        })?;
        Ok(state)
    }

    /// A tag that `groups::decide` gave the answers-only role.
    pub fn message(&mut self, group: &str, sender: &str, text: &str, stamp: u64, now: u64) -> Next {
        for windows in [&mut self.users, &mut self.groups] {
            windows.retain(|_, window| within(window, now));
        }
        self.told.retain(|_, at| now.saturating_sub(*at) < HOUR_MS);
        let count = |windows: &HashMap<String, VecDeque<u64>>, key: &str| match windows.get(key) {
            Some(window) => window.len(),
            None if windows.len() >= KEYS => usize::MAX,
            None => 0,
        };
        let by_user = count(&self.users, sender) >= USER_PER_HOUR;
        if by_user || count(&self.groups, group) >= GROUP_PER_HOUR {
            self.refused = Some(if by_user { "refused-rate-user" } else { "refused-rate-group" });
            let first = self.told.insert(group.to_string(), now);
            // Said once an hour: a later refusal keeps the time of the first.
            return match first {
                Some(at) => {
                    self.told.insert(group.to_string(), at);
                    Next::Nothing
                }
                None => Next::Say(OVER_LIMIT),
            };
        }
        self.users.entry(sender.to_string()).or_default().push_back(now);
        self.groups.entry(group.to_string()).or_default().push_back(now);
        let question = Question { text: text.chars().take(INPUT_KEEP).collect(), sender: sender.to_string(), stamp };
        match self.running.get_mut(group) {
            Some(waiting) if waiting.len() >= WAITING => {
                self.refused = Some("refused-capacity");
                Next::Say(BUSY)
            }
            Some(waiting) => {
                waiting.push_back(question);
                Next::Nothing
            }
            None => {
                self.running.insert(group.to_string(), VecDeque::new());
                Next::Ask { group: group.to_string(), question }
            }
        }
    }

    /// The kind of the log line for the last `message`, if it was refused and is to be written
    /// (GR-15). A refusal is taken once. Lines are counted per person and per group, so a flood
    /// cannot grow the log without end: past the limit one `rate-limit` line an hour in each group
    /// stands for the rest.
    pub fn refusal_line(&mut self, group: &str, sender: &str, now: u64) -> Option<&'static str> {
        let kind = self.refused.take()?;
        self.limit_refusal_line(kind, group, sender, now)
    }

    /// Shares the same audit limit for refusals that never enter the question queue.
    pub(crate) fn limit_refusal_line(&mut self, kind: &'static str, group: &str, sender: &str, now: u64) -> Option<&'static str> {
        for windows in [&mut self.logged_users, &mut self.logged_groups] {
            windows.retain(|_, window| within(window, now));
        }
        self.logged_rest.retain(|_, at| now.saturating_sub(*at) < HOUR_MS);
        let full = |windows: &HashMap<String, VecDeque<u64>>, key: &str, limit: usize| match windows.get(key) {
            Some(window) => window.len() >= limit,
            None => windows.len() >= KEYS,
        };
        if full(&self.logged_users, sender, USER_PER_HOUR) || full(&self.logged_groups, group, GROUP_PER_HOUR) {
            if self.logged_rest.contains_key(group) || self.logged_rest.len() >= KEYS {
                return None;
            }
            self.logged_rest.insert(group.to_string(), now);
            return Some("rate-limit");
        }
        self.logged_users.entry(sender.to_string()).or_default().push_back(now);
        self.logged_groups.entry(group.to_string()).or_default().push_back(now);
        Some(kind)
    }

    /// The group's running question ended: the next one that waits.
    pub fn done(&mut self, group: &str) -> Next {
        match self.running.get_mut(group).map(VecDeque::pop_front) {
            Some(Some(question)) => Next::Ask { group: group.to_string(), question },
            _ => {
                self.running.remove(group);
                Next::Nothing
            }
        }
    }

    /// Forgets the questions in hand, not the counts.
    pub fn forget(&mut self) {
        self.running.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn bug_2958_replays_the_group_budget_and_expires_restored_rows() {
        use serde_json::json;

        let dir = std::env::temp_dir().join(format!("signal-refusal-replay-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&dir).unwrap();
        let log = dir.join("group-admin.log");
        let recent = (NOW - HOUR_MS + 1000) / 1000;
        let row = |at, role, kind, user: String| {
            json!({"at":at,"change":"refusal","group":"room","role":role,"kind":kind,"user":user})
        };
        let mut rows: Vec<_> = (0..GROUP_PER_HOUR - 1)
            .map(|n| row(recent, "answers-only", "refused-capacity", format!("visitor-{n}")))
            .collect();
        rows.push(row(recent - 1, "answers-only", "refused-rate-user", "expired".into()));
        rows.push(row(recent, "member", "refused-capacity", "member".into()));
        rows.push(row(recent, "answers-only", "rate-limit", "visitor".into()));
        let log_text = rows.iter().map(|row| format!("{row}\n")).collect::<String>();
        std::fs::write(log, log_text).unwrap();

        let mut state = Strangers::from_admin_log(&dir, NOW).unwrap();
        let mut refuse = |now| {
            state.refused = Some("refused-capacity");
            state.refusal_line("room", "visitor", now)
        };
        assert_eq!(refuse(NOW), Some("refused-capacity"), "one group entry remains");
        assert_eq!(refuse(NOW), None, "the restored overflow line covers this refusal");
        assert_eq!(refuse(NOW + 1000), Some("refused-capacity"), "restored entries expire at one hour");
        std::fs::remove_dir_all(dir).unwrap();
    }


    const STAMP: u64 = 77;

    fn say(strangers: &mut Strangers, group: &str, sender: &str, text: &str, now: u64) -> Next {
        strangers.message(group, sender, text, STAMP, now)
    }

    fn ask(group: &str, sender: &str, text: &str) -> Next {
        let question = Question { text: text.to_string(), sender: sender.to_string(), stamp: STAMP };
        Next::Ask { group: group.to_string(), question }
    }

    #[test]
    fn one_question_runs_per_group_and_the_others_wait_in_order() {
        let mut strangers = Strangers::default();
        assert_eq!(say(&mut strangers, "g1", "a", "one", NOW), ask("g1", "a", "one"));
        assert_eq!(say(&mut strangers, "g1", "b", "two", NOW), Next::Nothing);
        assert_eq!(say(&mut strangers, "g2", "a", "other", NOW), ask("g2", "a", "other"), "another group does not wait");
        for n in 1..WAITING {
            assert_eq!(say(&mut strangers, "g1", "b", &format!("more {n}"), NOW), Next::Nothing);
        }
        assert_eq!(say(&mut strangers, "g1", "c", "too many", NOW), Next::Say(BUSY));
        assert_eq!(strangers.done("g1"), ask("g1", "b", "two"));
        for n in 1..WAITING {
            assert_eq!(strangers.done("g1"), ask("g1", "b", &format!("more {n}")));
        }
        assert_eq!(strangers.done("g1"), Next::Nothing);
        assert_eq!(say(&mut strangers, "g1", "a", "again", NOW), ask("g1", "a", "again"));
    }

    #[test]
    fn a_person_gets_ten_answers_an_hour_and_the_group_is_told_once() {
        let mut strangers = Strangers::default();
        for n in 0..USER_PER_HOUR as u64 {
            assert_eq!(say(&mut strangers, "g1", "a", "q", NOW + n), ask("g1", "a", "q"));
            strangers.done("g1");
        }
        assert_eq!(say(&mut strangers, "g1", "a", "q", NOW + 20), Next::Say(OVER_LIMIT));
        assert_eq!(say(&mut strangers, "g1", "a", "q", NOW + 21), Next::Nothing);
        assert_eq!(say(&mut strangers, "g2", "a", "q", NOW + 22), Next::Say(OVER_LIMIT), "a person is counted over all groups");
        assert_eq!(say(&mut strangers, "g1", "b", "q", NOW + 23), ask("g1", "b", "q"), "someone else still gets answers");
        strangers.done("g1");
        assert_eq!(say(&mut strangers, "g1", "a", "q", NOW + HOUR_MS), ask("g1", "a", "q"), "the first one is an hour old");
        strangers.done("g1");
        assert_eq!(say(&mut strangers, "g1", "a", "q", NOW + HOUR_MS), Next::Nothing, "told less than an hour ago");
    }

    #[test]
    fn a_group_gets_sixty_answers_an_hour() {
        let mut strangers = Strangers::default();
        for n in 0..GROUP_PER_HOUR {
            assert_eq!(say(&mut strangers, "g1", &format!("p{n}"), "q", NOW), ask("g1", &format!("p{n}"), "q"));
            strangers.done("g1");
        }
        assert_eq!(say(&mut strangers, "g1", "someone", "q", NOW), Next::Say(OVER_LIMIT));
        assert_eq!(say(&mut strangers, "g2", "someone", "q", NOW), ask("g2", "someone", "q"));
    }

    #[test]
    fn a_question_is_cut_at_the_input_limit() {
        let mut strangers = Strangers::default();
        let Next::Ask { question, .. } = say(&mut strangers, "g1", "a", &"é".repeat(INPUT_KEEP + 5), NOW) else { panic!() };
        assert_eq!(question.text.chars().count(), INPUT_KEEP);
    }

    #[test]
    fn a_link_that_broke_off_leaves_no_group_waiting_and_keeps_the_counts() {
        let mut strangers = Strangers::default();
        for _ in 0..USER_PER_HOUR {
            say(&mut strangers, "g1", "a", "q", NOW);
            strangers.forget();
        }
        assert_eq!(say(&mut strangers, "g1", "a", "q", NOW), Next::Say(OVER_LIMIT));
        assert_eq!(say(&mut strangers, "g1", "b", "q", NOW), ask("g1", "b", "q"));
    }
}
