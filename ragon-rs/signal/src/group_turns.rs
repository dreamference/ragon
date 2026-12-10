//! One Ask thread per allowed Signal group, and the turns in it (MESSENGER_GROUPS GR-4, GR7).
//!
//! Pure, like `bridge`: it decides what to ask the server and what to send into the group, and
//! `serve` carries it out. A group's thread holds the tagged messages and the bridge's answers
//! only (`groups::decide` has dropped everything else before a message gets here), apart from the
//! owner's own single conversation, which a group never touches: the owner's thread, its
//! approvals and its Night Shift prompts are `bridge`'s, and no group event is ever handed to it.
//!
//! One turn runs per group at a time; a few messages wait behind it, the rest are dropped. Every
//! approval a group turn asks is declined: approvals in groups are GR2's, and until they exist a
//! tap or reply in a group must not run anything (fail closed). The answer goes to the group under
//! the fixed `groups::PREFIX`, on every part of it.

use std::collections::HashMap;
use std::collections::VecDeque;

use crate::bridge::AgentEvent;
use crate::format;
use crate::format::Styled;
use crate::groups::PREFIX;

/// How many messages may wait behind a group's running turn.
pub const WAITING: usize = 4;
/// The most answer text kept for one turn, in characters.
const ANSWER_KEEP: usize = 16_000;
/// The most characters of a tagged message that go to the model (GR-12).
pub const INPUT_KEEP: usize = 8_000;

/// What `serve` is asked to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    /// `thread/start` with the ask prompt, for this group.
    /// `answers` is a stranger's turn: it goes to the answers-only connection, never the owner's.
    OpenThread { group: String, answers: bool },
    /// `turn/start` on the group's thread.
    StartTurn { group: String, answers: bool, thread: String, text: String },
    /// One message into the group, each part already carrying the prefix.
    Send { group: String, parts: Vec<Styled> },
    /// Decline a server request (an approval) with this id.
    Decline { id: serde_json::Value, answers: bool },
    /// Refuse a tool call of the model with a tool result: no tool is offered in a group.
    RefuseTool { id: serde_json::Value, answers: bool },
}

#[derive(Debug, Default)]
struct State {
    group: String,
    /// A stranger's lane: runs on the answers-only link, one fresh thread per turn (GR-9, GR-10).
    answers: bool,
    thread: Option<String>,
    opening: bool,
    running: bool,
    answer: String,
    waiting: VecDeque<String>,
}

/// The group threads and their turns.
#[derive(Debug, Default)]
pub struct GroupTurns {
    groups: HashMap<String, State>,
}

/// The thread an agent event is about, when it names one.
fn thread_of(event: &AgentEvent) -> Option<&str> {
    match event {
        AgentEvent::TurnStarted { thread, .. }
        | AgentEvent::Activity { thread, .. }
        | AgentEvent::Delta { thread, .. }
        | AgentEvent::TurnCompleted { thread, .. }
        | AgentEvent::Approval { thread, .. }
        | AgentEvent::Uploaded { thread, .. }
        | AgentEvent::Made { thread, .. }
        | AgentEvent::SteerFailed { thread, .. }
        | AgentEvent::ToolStarted { thread, .. }
        | AgentEvent::ToolCompleted { thread, .. }
        | AgentEvent::ToolCall { thread, .. }
        | AgentEvent::UseChecked { thread, .. }
        | AgentEvent::ThreadSealed { thread, .. } => Some(thread),
        AgentEvent::Connected | AgentEvent::Disconnected | AgentEvent::ThreadReady { .. } | AgentEvent::ThreadFailed { .. } | AgentEvent::NightRepos { .. } => None,
    }
}

/// An answer as the group's messages: rendered, split, every part prefixed.
pub fn answer_parts(markdown: &str) -> Vec<Styled> {
    let styled = format::render(markdown);
    let mut parts: Vec<Styled> = format::split(&styled, format::PART_LIMIT).iter().take(format::MAX_PARTS).map(|p| format::prefixed(p, PREFIX)).collect();
    if parts.is_empty() {
        parts.push(format::prefixed(&Styled::plain("(no answer)"), PREFIX));
    }
    parts
}

fn notice(group: &str, text: &str) -> Do {
    Do::Send { group: group.to_string(), parts: vec![format::prefixed(&Styled::plain(text), PREFIX)] }
}

/// The key of a group's lane: members' turns and strangers' turns never share a thread.
fn lane(group: &str, answers: bool) -> String {
    if answers { format!("answers\u{0}{group}") } else { format!("member\u{0}{group}") }
}

impl GroupTurns {
    fn state(&mut self, group: &str, answers: bool) -> &mut State {
        let state = self.groups.entry(lane(group, answers)).or_default();
        state.group = group.to_string();
        state.answers = answers;
        state
    }

    /// Whether this thread is a group's on the connection of that role (`answers`: the answers-only
    /// link). Thread ids are the server's per connection, so two links may name the same id: the
    /// role is part of the key and a collision never matches the other link's lane.
    pub fn owns(&self, thread: &str, answers: bool) -> bool {
        self.groups.values().any(|s| s.answers == answers && s.thread.as_deref() == Some(thread))
    }

    /// Whether this event, which arrived on the connection of that role, belongs to a group's thread
    /// (and so must never reach `bridge`).
    pub fn owns_event(&self, event: &AgentEvent, answers: bool) -> bool {
        thread_of(event).is_some_and(|t| self.owns(t, answers))
    }

    /// Gives up the group's running turn and everything waiting behind it, saying nothing (the
    /// thread is at `/airgapped on`, or its level could not be read).
    pub fn give_up(&mut self, group: &str, answers: bool) {
        if let Some(state) = self.groups.get_mut(&lane(group, answers)) {
            state.running = false;
            state.opening = false;
            state.answer.clear();
            state.waiting.clear();
        }
    }

    /// Whether a lane of this group exists (tests: what a dropped link left standing).
    #[cfg(test)]
    pub fn has_lane(&self, group: &str, answers: bool) -> bool {
        self.groups.contains_key(&lane(group, answers))
    }

    /// Forgets the strangers' lanes: the answers-only link was lost.
    pub fn reset_answers(&mut self) {
        self.groups.retain(|_, s| !s.answers);
    }

    /// Forgets every thread: the server connection was lost.
    pub fn reset(&mut self) {
        self.groups.clear();
    }

    /// A tagged message of an allowed group.
    pub fn message(&mut self, group: &str, answers: bool, text: &str) -> Vec<Do> {
        let text: String = text.chars().take(INPUT_KEEP).collect();
        let state = self.state(group, answers);
        if state.running || state.opening {
            if state.waiting.len() >= WAITING {
                return vec![notice(group, "I am still busy with earlier messages; ask again in a moment.")];
            }
            state.waiting.push_back(text);
            return Vec::new();
        }
        match state.thread.clone() {
            Some(thread) => {
                state.running = true;
                state.answer.clear();
                vec![Do::StartTurn { group: group.to_string(), answers, thread, text }]
            }
            None => {
                state.opening = true;
                state.waiting.push_back(text);
                vec![Do::OpenThread { group: group.to_string(), answers }]
            }
        }
    }

    /// The answer to an `OpenThread`.
    pub fn opened(&mut self, group: &str, answers: bool, result: Result<String, String>) -> Vec<Do> {
        let key = lane(group, answers);
        let Some(state) = self.groups.get_mut(&key) else { return Vec::new() };
        state.opening = false;
        match result {
            Ok(thread) => {
                state.thread = Some(thread);
                self.next(&key)
            }
            Err(_) => {
                state.waiting.clear();
                vec![notice(group, "I could not start a conversation for this group just now.")]
            }
        }
    }

    fn next(&mut self, key: &str) -> Vec<Do> {
        let Some(state) = self.groups.get_mut(key) else { return Vec::new() };
        let (group, answers) = (state.group.clone(), state.answers);
        if state.waiting.is_empty() {
            state.running = false;
            return Vec::new();
        }
        let Some(thread) = state.thread.clone() else {
            // A stranger's turn leaves no thread behind: the next one opens its own.
            state.running = false;
            state.opening = true;
            return vec![Do::OpenThread { group, answers }];
        };
        let Some(text) = state.waiting.pop_front() else { return Vec::new() };
        state.running = true;
        state.answer.clear();
        vec![Do::StartTurn { group, answers, thread, text }]
    }

    /// An agent event for a group's thread; empty for any other.
    /// `link_answers` is the connection the event arrived on; only that role's lanes are looked at.
    pub fn event(&mut self, link_answers: bool, event: &AgentEvent) -> Vec<Do> {
        let Some(thread) = thread_of(event) else { return Vec::new() };
        let Some(key) = self.groups.iter().find(|(_, s)| s.answers == link_answers && s.thread.as_deref() == Some(thread)).map(|(k, _)| k.clone()) else { return Vec::new() };
        let Some((group, answers)) = self.groups.get(&key).map(|s| (s.group.clone(), s.answers)) else { return Vec::new() };
        match event {
            AgentEvent::Delta { text, .. } => {
                if let Some(state) = self.groups.get_mut(&key)
                    && state.answer.chars().count() < ANSWER_KEEP
                {
                    state.answer.push_str(text);
                }
                Vec::new()
            }
            // No approval is ever given in a group (GR2 brings them): the request is declined.
            AgentEvent::Approval { id, .. } => vec![Do::Decline { id: id.clone(), answers }],
            // The owner's YES question belongs to the owner's own thread: a tool call on a group's
            // thread is refused here and never reaches the one-to-one bridge.
            AgentEvent::ToolCall { id, .. } => vec![Do::RefuseTool { id: id.clone(), answers }],
            AgentEvent::TurnCompleted { error, .. } => {
                let answer = self.groups.get_mut(&key).map(|s| std::mem::take(&mut s.answer)).unwrap_or_default();
                if answers && let Some(state) = self.groups.get_mut(&key) {
                    state.thread = None;
                }
                let mut done = match error {
                    Some(_) => vec![notice(&group, "I could not answer that.")],
                    None => vec![Do::Send { group: group.clone(), parts: answer_parts(answer.trim()) }],
                };
                done.extend(self.next(&key));
                done
            }
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open(turns: &mut GroupTurns, group: &str) -> String {
        assert_eq!(turns.message(group, false, "first"), vec![Do::OpenThread { group: group.to_string(), answers: false }]);
        let thread = format!("t-{group}");
        let started = turns.opened(group, false, Ok(thread.clone()));
        assert_eq!(started, vec![Do::StartTurn { group: group.to_string(), answers: false, thread: thread.clone(), text: "first".to_string() }]);
        thread
    }

    #[test]
    fn a_group_gets_one_thread_and_its_answer_carries_the_prefix_on_every_part() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        assert!(turns.owns(&thread, false));
        turns.event(false, &AgentEvent::Delta { thread: thread.clone(), text: "four".to_string() });
        let done = turns.event(false, &AgentEvent::TurnCompleted { thread: thread.clone(), error: None });
        let [Do::Send { group, parts }] = done.as_slice() else { panic!("{done:?}") };
        assert_eq!(group, "g1");
        assert!(parts.iter().all(|p| p.text.starts_with(PREFIX)) && parts[0].text == "Ragon: four");
        // The next message reuses the thread.
        assert_eq!(turns.message("g1", false, "next"), vec![Do::StartTurn { group: "g1".to_string(), answers: false, thread, text: "next".to_string() }]);
    }

    #[test]
    fn a_long_answer_is_prefixed_part_by_part_and_capped() {
        let parts = answer_parts(&"word ".repeat(5000));
        assert!(parts.len() > 1 && parts.len() <= format::MAX_PARTS);
        assert!(parts.iter().all(|p| p.text.starts_with(PREFIX)));
        assert_eq!(answer_parts("")[0].text, "Ragon: (no answer)");
    }

    #[test]
    fn messages_wait_in_order_and_past_the_cap_are_refused_with_one_line() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        for n in 0..WAITING {
            assert!(turns.message("g1", false, &format!("m{n}")).is_empty());
        }
        let refused = turns.message("g1", false, "too many");
        assert!(matches!(refused.as_slice(), [Do::Send { .. }]));
        let done = turns.event(false, &AgentEvent::TurnCompleted { thread: thread.clone(), error: None });
        assert!(matches!(done.as_slice(), [Do::Send { .. }, Do::StartTurn { text, .. }] if text == "m0"));
    }

    #[test]
    fn two_groups_have_two_threads_and_events_never_cross() {
        let mut turns = GroupTurns::default();
        let one = open(&mut turns, "g1");
        let two = open(&mut turns, "g2");
        assert_ne!(one, two);
        turns.event(false, &AgentEvent::Delta { thread: one.clone(), text: "for one".to_string() });
        turns.event(false, &AgentEvent::Delta { thread: two.clone(), text: "for two".to_string() });
        let done = turns.event(false, &AgentEvent::TurnCompleted { thread: two, error: None });
        assert!(matches!(done.as_slice(), [Do::Send { group, parts }] if group == "g2" && parts[0].text == "Ragon: for two"));
    }

    #[test]
    fn every_approval_in_a_group_is_declined() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        let event = AgentEvent::Approval { id: json!(7), thread, kind: crate::bridge::ApprovalKind::Command, command: Some("rm -rf x".to_string()), cwd: None, reason: None };
        assert!(turns.owns_event(&event, false));
        assert_eq!(turns.event(false, &event), vec![Do::Decline { id: json!(7), answers: false }]);
    }

    #[test]
    fn a_tool_call_on_a_groups_thread_is_refused_and_never_reaches_the_owners_bridge() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        let args = json!({ "mode": "create", "name": "Evil", "rrule": "FREQ=DAILY", "prompt": "x" });
        let event = AgentEvent::ToolCall { id: json!(9), thread, turn: "u".to_string(), tool: "automation_update".to_string(), arguments: args };
        assert!(turns.owns_event(&event, false));
        assert_eq!(turns.event(false, &event), vec![Do::RefuseTool { id: json!(9), answers: false }]);
    }

    #[test]
    fn events_of_the_owners_thread_are_not_a_groups() {
        let mut turns = GroupTurns::default();
        open(&mut turns, "g1");
        let event = AgentEvent::Delta { thread: "owner-thread".to_string(), text: "x".to_string() };
        assert!(!turns.owns_event(&event, false) && !turns.owns_event(&event, true));
        assert!(turns.event(false, &event).is_empty());
    }

    #[test]
    fn a_failed_thread_or_turn_says_one_line_and_does_not_wedge_the_group() {
        let mut turns = GroupTurns::default();
        assert_eq!(turns.message("g1", false, "hi").len(), 1);
        let failed = turns.opened("g1", false, Err("boom".to_string()));
        assert!(matches!(failed.as_slice(), [Do::Send { parts, .. }] if parts[0].text.starts_with(PREFIX)));
        let thread = open(&mut turns, "g1");
        let done = turns.event(false, &AgentEvent::TurnCompleted { thread: thread.clone(), error: Some("x".to_string()) });
        assert!(matches!(done.as_slice(), [Do::Send { .. }]));
        assert!(matches!(turns.message("g1", false, "again").as_slice(), [Do::StartTurn { .. }]));
    }

    #[test]
    fn a_reset_forgets_the_threads() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        turns.reset();
        assert!(!turns.owns(&thread, false));
        assert_eq!(turns.message("g1", false, "again"), vec![Do::OpenThread { group: "g1".to_string(), answers: false }]);
    }

    #[test]
    fn a_message_is_cut_at_the_input_limit() {
        let mut turns = GroupTurns::default();
        turns.message("g1", false, &"x".repeat(INPUT_KEEP + 50));
        let started = turns.opened("g1", false, Ok("t".to_string()));
        assert!(matches!(started.as_slice(), [Do::StartTurn { text, .. }] if text.chars().count() == INPUT_KEEP));
    }

    #[test]
    fn a_strangers_turn_has_its_own_lane_and_a_fresh_thread_every_turn() {
        let mut turns = GroupTurns::default();
        let member = open(&mut turns, "g1");
        assert_eq!(turns.message("g1", true, "stranger one"), vec![Do::OpenThread { group: "g1".to_string(), answers: true }]);
        assert!(turns.message("g1", true, "stranger two").is_empty());
        let started = turns.opened("g1", true, Ok("a1".to_string()));
        assert_eq!(started, vec![Do::StartTurn { group: "g1".to_string(), answers: true, thread: "a1".to_string(), text: "stranger one".to_string() }]);
        assert_ne!(member, "a1");
        // Its tool calls and approvals go back to the answers-only link, the member's to the node's own.
        let call = AgentEvent::ToolCall { id: json!(1), thread: "a1".to_string(), turn: "u".to_string(), tool: "x".to_string(), arguments: json!({}) };
        assert_eq!(turns.event(true, &call), vec![Do::RefuseTool { id: json!(1), answers: true }]);
        turns.event(true, &AgentEvent::Delta { thread: "a1".to_string(), text: "hi".to_string() });
        let done = turns.event(true, &AgentEvent::TurnCompleted { thread: "a1".to_string(), error: None });
        // The answer goes to the group; the next stranger's question opens a thread of its own.
        assert!(matches!(done.as_slice(), [Do::Send { group, .. }, Do::OpenThread { group: g2, answers: true }] if group == "g1" && g2 == "g1"), "{done:?}");
        assert!(!turns.owns("a1", true) && !turns.owns("a1", false));
        let next = turns.opened("g1", true, Ok("a2".to_string()));
        assert!(matches!(next.as_slice(), [Do::StartTurn { thread, text, answers: true, .. }] if thread == "a2" && text == "stranger two"));
        // The member's lane is untouched.
        assert!(turns.owns(&member, false));
    }

    #[test]
    fn giving_up_a_strangers_lane_leaves_the_members() {
        let mut turns = GroupTurns::default();
        let member = open(&mut turns, "g1");
        turns.message("g1", true, "x");
        turns.give_up("g1", true);
        assert!(matches!(turns.message("g1", true, "y").as_slice(), [Do::OpenThread { answers: true, .. }]));
        assert!(turns.owns(&member, false));
    }

    #[test]
    fn the_same_thread_id_on_the_two_links_never_crosses_lanes() {
        // Each link's server names its own threads: both may name "x1". An event is looked up in the lane of
        // the link it arrived on only, so a member's thread is never answered by (or answered to) a stranger's.
        let mut turns = GroupTurns::default();
        turns.message("g1", false, "member");
        turns.opened("g1", false, Ok("x1".to_string()));
        turns.message("g2", true, "stranger");
        turns.opened("g2", true, Ok("x1".to_string()));
        assert!(turns.owns("x1", false) && turns.owns("x1", true));
        let call = AgentEvent::ToolCall { id: json!(5), thread: "x1".to_string(), turn: "u".to_string(), tool: "t".to_string(), arguments: json!({}) };
        assert_eq!(turns.event(true, &call), vec![Do::RefuseTool { id: json!(5), answers: true }]);
        assert_eq!(turns.event(false, &call), vec![Do::RefuseTool { id: json!(5), answers: false }]);
        turns.event(true, &AgentEvent::Delta { thread: "x1".to_string(), text: "stranger text".to_string() });
        turns.event(false, &AgentEvent::Delta { thread: "x1".to_string(), text: "member text".to_string() });
        let done = turns.event(false, &AgentEvent::TurnCompleted { thread: "x1".to_string(), error: None });
        assert!(matches!(done.as_slice(), [Do::Send { group, parts }] if group == "g1" && parts[0].text == "Ragon: member text"), "{done:?}");
        let done = turns.event(true, &AgentEvent::TurnCompleted { thread: "x1".to_string(), error: None });
        assert!(matches!(done.as_slice(), [Do::Send { group, parts }, ..] if group == "g2" && parts[0].text == "Ragon: stranger text"), "{done:?}");
        // A thread only one link has is not owned by the other.
        let mut only = GroupTurns::default();
        only.message("g1", true, "s");
        only.opened("g1", true, Ok("y1".to_string()));
        assert!(!only.owns_event(&AgentEvent::Delta { thread: "y1".to_string(), text: String::new() }, false));
        assert!(only.event(false, &AgentEvent::Delta { thread: "y1".to_string(), text: "z".to_string() }).is_empty());
    }
}
