//! A tag in an allowed Signal group by someone who is not the owner or a named member
//! (specs/DREAMFERENCE_RAGON_MESSENGER_GROUPS.md GR-9 to GR-11): an answer, and nothing else.
//!
//! Pure, like `group_turns`, and apart from it on purpose: such a question never joins the group's
//! thread, so a named member's later "do it" cannot run what a stranger asked for (GR-10). Each one
//! is a thread of its own on an answers-only link of its own (`agent::answer`), which `ragon web`
//! holds to the profile. One runs per group at a time and a few wait behind it.

use std::collections::HashMap;
use std::collections::VecDeque;

use crate::group_turns::INPUT_KEEP;
use crate::group_turns::WAITING;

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
    Ask { group: String, text: String },
}

pub const BUSY: &str = "I am still busy with earlier messages; ask again in a moment.";
pub const OVER_LIMIT: &str = "Too many questions in the last hour; ask again later.";

/// The questions in hand and those of the last hour.
#[derive(Debug, Default)]
pub struct Strangers {
    /// The groups with a question running, and what waits behind it.
    running: HashMap<String, VecDeque<String>>,
    users: HashMap<String, VecDeque<u64>>,
    groups: HashMap<String, VecDeque<u64>>,
    /// When a group was last told that it is over the limit.
    told: HashMap<String, u64>,
    /// The log kind of the last refusal, until `serve` takes it for its line.
    refused: Option<&'static str>,
    /// Lines of the last hour for tags that get no answer at all, per person and per group.
    away_users: HashMap<String, VecDeque<u64>>,
    away_groups: HashMap<String, VecDeque<u64>>,
    /// When a group was last logged as flooded with such tags.
    away_told: HashMap<String, u64>,
}

/// Drops what is an hour old; whether anything is left.
fn within(window: &mut VecDeque<u64>, now: u64) -> bool {
    while window.front().is_some_and(|at| now.saturating_sub(*at) >= HOUR_MS) {
        window.pop_front();
    }
    !window.is_empty()
}

impl Strangers {
    /// A tag that `groups::decide` gave the answers-only role.
    pub fn message(&mut self, group: &str, sender: &str, text: &str, now: u64) -> Next {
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
        let text = text.chars().take(INPUT_KEEP).collect();
        match self.running.get_mut(group) {
            Some(waiting) if waiting.len() >= WAITING => {
                self.refused = Some("refused-capacity");
                Next::Say(BUSY)
            }
            Some(waiting) => {
                waiting.push_back(text);
                Next::Nothing
            }
            None => {
                self.running.insert(group.to_string(), VecDeque::new());
                Next::Ask { group: group.to_string(), text }
            }
        }
    }

    /// Why the last `message` was refused, if it was (GR-15). Each refusal is taken once.
    pub fn take_refused(&mut self) -> Option<&'static str> {
        self.refused.take()
    }

    /// A tag that gets no answer because such tags get none: the kind of its log line. These are
    /// counted apart from the questions, so a flood cannot grow the log without end; past the
    /// limit one `rate-limit` line an hour stands for the rest.
    pub fn turned_away(&mut self, group: &str, sender: &str, now: u64) -> Option<&'static str> {
        for windows in [&mut self.away_users, &mut self.away_groups] {
            windows.retain(|_, window| within(window, now));
        }
        self.away_told.retain(|_, at| now.saturating_sub(*at) < HOUR_MS);
        let full = |windows: &HashMap<String, VecDeque<u64>>, key: &str, limit: usize| match windows.get(key) {
            Some(window) => window.len() >= limit,
            None => windows.len() >= KEYS,
        };
        if full(&self.away_users, sender, USER_PER_HOUR) || full(&self.away_groups, group, GROUP_PER_HOUR) {
            if self.away_told.contains_key(group) || self.away_told.len() >= KEYS {
                return None;
            }
            self.away_told.insert(group.to_string(), now);
            return Some("rate-limit");
        }
        self.away_users.entry(sender.to_string()).or_default().push_back(now);
        self.away_groups.entry(group.to_string()).or_default().push_back(now);
        Some("not-a-member")
    }

    /// The group's running question ended: the next one that waits.
    pub fn done(&mut self, group: &str) -> Next {
        match self.running.get_mut(group).map(VecDeque::pop_front) {
            Some(Some(text)) => Next::Ask { group: group.to_string(), text },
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

    fn ask(group: &str, text: &str) -> Next {
        Next::Ask { group: group.to_string(), text: text.to_string() }
    }

    #[test]
    fn one_question_runs_per_group_and_the_others_wait_in_order() {
        let mut strangers = Strangers::default();
        assert_eq!(strangers.message("g1", "a", "one", NOW), ask("g1", "one"));
        assert_eq!(strangers.message("g1", "b", "two", NOW), Next::Nothing);
        assert_eq!(strangers.message("g2", "a", "other", NOW), ask("g2", "other"), "another group does not wait");
        for n in 1..WAITING {
            assert_eq!(strangers.message("g1", "b", &format!("more {n}"), NOW), Next::Nothing);
        }
        assert_eq!(strangers.message("g1", "c", "too many", NOW), Next::Say(BUSY));
        assert_eq!(strangers.done("g1"), ask("g1", "two"));
        for n in 1..WAITING {
            assert_eq!(strangers.done("g1"), ask("g1", &format!("more {n}")));
        }
        assert_eq!(strangers.done("g1"), Next::Nothing);
        assert_eq!(strangers.message("g1", "a", "again", NOW), ask("g1", "again"));
    }

    #[test]
    fn a_person_gets_ten_answers_an_hour_and_the_group_is_told_once() {
        let mut strangers = Strangers::default();
        for n in 0..USER_PER_HOUR as u64 {
            assert_eq!(strangers.message("g1", "a", "q", NOW + n), ask("g1", "q"));
            strangers.done("g1");
        }
        assert_eq!(strangers.message("g1", "a", "q", NOW + 20), Next::Say(OVER_LIMIT));
        assert_eq!(strangers.message("g1", "a", "q", NOW + 21), Next::Nothing);
        assert_eq!(strangers.message("g2", "a", "q", NOW + 22), Next::Say(OVER_LIMIT), "a person is counted over all groups");
        assert_eq!(strangers.message("g1", "b", "q", NOW + 23), ask("g1", "q"), "someone else still gets answers");
        strangers.done("g1");
        assert_eq!(strangers.message("g1", "a", "q", NOW + HOUR_MS), ask("g1", "q"), "the first one is an hour old");
        strangers.done("g1");
        assert_eq!(strangers.message("g1", "a", "q", NOW + HOUR_MS), Next::Nothing, "told less than an hour ago");
    }

    #[test]
    fn a_group_gets_sixty_answers_an_hour() {
        let mut strangers = Strangers::default();
        for n in 0..GROUP_PER_HOUR {
            assert_eq!(strangers.message("g1", &format!("p{n}"), "q", NOW), ask("g1", "q"));
            strangers.done("g1");
        }
        assert_eq!(strangers.message("g1", "someone", "q", NOW), Next::Say(OVER_LIMIT));
        assert_eq!(strangers.message("g2", "someone", "q", NOW), ask("g2", "q"));
    }

    #[test]
    fn a_question_is_cut_at_the_input_limit() {
        let mut strangers = Strangers::default();
        let Next::Ask { text, .. } = strangers.message("g1", "a", &"é".repeat(INPUT_KEEP + 5), NOW) else { panic!() };
        assert_eq!(text.chars().count(), INPUT_KEEP);
    }

    #[test]
    fn a_link_that_broke_off_leaves_no_group_waiting_and_keeps_the_counts() {
        let mut strangers = Strangers::default();
        for _ in 0..USER_PER_HOUR {
            strangers.message("g1", "a", "q", NOW);
            strangers.forget();
        }
        assert_eq!(strangers.message("g1", "a", "q", NOW), Next::Say(OVER_LIMIT));
        assert_eq!(strangers.message("g1", "b", "q", NOW), ask("g1", "q"));
    }
}
