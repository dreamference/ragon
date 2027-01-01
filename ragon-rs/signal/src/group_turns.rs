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
use crate::bridge::TurnOutcome;
use crate::format;
use crate::format::Styled;
use crate::groups::PREFIX;

/// Matches Stop after the envelope removes Signal's mention marker.
pub(crate) fn is_group_stop(text: &str) -> bool {
    text.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("/stop"))
}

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
    OpenThread { group: String, sender: String },
    /// `turn/start` on the group's thread.
    StartTurn { group: String, sender: String, thread: String, text: String },
    /// Interrupts the running turn in this group.
    Interrupt { thread: String, turn: String },
    /// End the background terminals a stopped turn's command `items` started.
    EndCommands { thread: String, items: Vec<String> },
    /// One message into the group, each part already carrying the prefix.
    Send { group: String, sender: String, parts: Vec<Styled>, reply_to: Option<u64> },
    /// Answer a server request with its method's refusal payload.
    Respond { id: serde_json::Value, result: serde_json::Value },
    /// A refusal of a request on a group's thread, for the group log (GR-15): the kind, the group
    /// and the id of the member whose question was running, never text. `None` when no question
    /// was running, so there is no verified sender to name.
    Refused { group: String, user: Option<String>, kind: &'static str },
}

#[derive(Debug, Default)]
struct State {
    thread: Option<String>,
    opening: bool,
    running: Option<String>,
    reply_to: Option<u64>,
    turn: Option<String>,
    stop_pending: bool,
    /// The items of the commands the running turn started.
    commands: Vec<String>,
    answer: String,
    waiting: VecDeque<(String, String, u64)>,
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
        | AgentEvent::Interrupted { thread, .. }
        | AgentEvent::InterruptFailed { thread, .. }
        | AgentEvent::Activity { thread, .. }
        | AgentEvent::QueuePosition { thread, .. }
        | AgentEvent::Delta { thread, .. }
        | AgentEvent::TurnCompleted { thread, .. }
        | AgentEvent::Approval { thread, .. }
        | AgentEvent::Uploaded { thread, .. }
        | AgentEvent::Made { thread, .. }
        | AgentEvent::SteerFailed { thread, .. }
        | AgentEvent::ToolStarted { thread, .. }
        | AgentEvent::ToolCompleted { thread, .. }
        | AgentEvent::AutomationToolCall { thread, .. }
        | AgentEvent::UseChecked { thread, .. }
        | AgentEvent::FilesProposed { thread, .. }
        | AgentEvent::ThreadSealed { thread, .. } => Some(thread),
        AgentEvent::Connected | AgentEvent::Disconnected | AgentEvent::NotServed | AgentEvent::ThreadReady { .. } | AgentEvent::ThreadFailed { .. } | AgentEvent::NightRepos { .. } | AgentEvent::RequestResolved { .. } => None,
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

fn notice(group: &str, sender: &str, text: &str, reply_to: Option<u64>) -> Do {
    Do::Send { group: group.to_string(), sender: sender.to_owned(), parts: vec![format::prefixed(&Styled::plain(text), PREFIX)], reply_to }
}

impl GroupTurns {
    /// The log line for a request the group's running turn made and was refused: whose turn it was.
    fn refused(&self, group: &str, kind: &'static str) -> Do {
        let user = self.groups.get(group).and_then(|state| state.running.clone());
        Do::Refused { group: group.to_owned(), user, kind }
    }

    /// Whether this thread is a group's.
    pub fn owns(&self, thread: &str) -> bool {
        self.groups.values().any(|s| s.thread.as_deref() == Some(thread))
    }

    pub(crate) fn thread(&self, group: &str) -> Option<&str> {
        self.groups.get(group)?.thread.as_deref()
    }

    /// Whether this event belongs to a group's thread (and so must never reach `bridge`).
    pub fn owns_event(&self, event: &AgentEvent) -> bool {
        thread_of(event).is_some_and(|t| self.owns(t))
    }

    /// Gives up the group's running turn and everything waiting behind it, saying nothing (the
    /// thread is at `/airgapped on`, or its level could not be read).
    pub fn give_up(&mut self, group: &str) {
        if let Some(state) = self.groups.get_mut(group) {
            state.running = None;
            state.reply_to = None;
            state.turn = None;
            state.stop_pending = false;
            state.opening = false;
            state.answer.clear();
            state.waiting.clear();
        }
    }

    /// Forgets every thread: the server connection was lost.
    pub fn reset(&mut self) {
        self.groups.clear();
    }

    /// A tagged message of an allowed group.
    pub fn message(&mut self, group: &str, sender: &str, text: &str, timestamp: u64) -> Vec<Do> {
        if is_group_stop(text) {
            let Some(state) = self.groups.get_mut(group) else { return Vec::new() };
            state.waiting.clear();
            if state.running.is_some() && !state.stop_pending {
                state.stop_pending = true;
                if let (Some(thread), Some(turn)) = (&state.thread, &state.turn) {
                    return vec![Do::Interrupt { thread: thread.clone(), turn: turn.clone() }];
                }
            }
            return Vec::new();
        }
        if self.groups.len() >= 256 && !self.groups.contains_key(group) { return Vec::new(); }
        let state = self.groups.entry(group.to_owned()).or_default();
        if state.waiting.len() >= WAITING {
            return vec![
                Do::Refused { group: group.to_owned(), user: Some(sender.to_owned()), kind: "refused-queue-full" },
                notice(group, sender, "I am still busy with earlier messages; ask again in a moment.", None),
            ];
        }
        state.waiting.push_back((sender.to_owned(), text.chars().take(INPUT_KEEP).collect(), timestamp));
        if state.running.is_some() || state.opening {
            return vec![notice(group, sender, "Queued; I'll take it next.", Some(timestamp))];
        }
        if state.thread.is_some() {
            return self.next(group);
        }
        state.opening = true;
        vec![Do::OpenThread { group: group.to_owned(), sender: sender.to_owned() }]
    }

    /// The answer to an `OpenThread`.
    pub fn opened(&mut self, group: &str, result: Result<String, String>) -> Vec<Do> {
        let Some(state) = self.groups.get_mut(group) else { return Vec::new() };
        state.opening = false;
        match result {
            Ok(thread) => {
                state.thread = Some(thread);
                self.next(group)
            }
            Err(_) => {
                let sender = state.waiting.pop_front().map(|(sender, _, timestamp)| (sender, timestamp));
                state.waiting.clear();
                sender.map(|(s, timestamp)| notice(group, &s, "I could not start a conversation for this group just now.", Some(timestamp))).into_iter().collect()
            }
        }
    }

    pub(crate) fn next(&mut self, group: &str) -> Vec<Do> {
        let Some(state) = self.groups.get_mut(group) else { return Vec::new() };
        let (Some(thread), Some((sender, text, timestamp))) = (state.thread.clone(), state.waiting.pop_front()) else {
            state.running = None;
            state.reply_to = None;
            return Vec::new();
        };
        state.running = Some(sender.clone());
        state.reply_to = Some(timestamp);
        state.answer.clear();
        state.commands.clear();
        vec![Do::StartTurn { group: group.to_string(), sender, thread, text }]
    }

    /// An agent event for a group's thread; empty for any other.
    pub fn event(&mut self, event: &AgentEvent) -> Vec<Do> {
        let Some(thread) = thread_of(event) else { return Vec::new() };
        let Some(group) = self.groups.iter().find(|(_, s)| s.thread.as_deref() == Some(thread)).map(|(g, _)| g.clone()) else { return Vec::new() };
        match event {
            AgentEvent::TurnStarted { turn, .. } => {
                let state = self.groups.get_mut(&group).expect("group owning this thread");
                if state.running.is_some() && state.turn.is_none() {
                    state.turn = Some(turn.clone());
                    if state.stop_pending {
                        return vec![Do::Interrupt { thread: thread.to_owned(), turn: turn.clone() }];
                    }
                }
                Vec::new()
            }
            AgentEvent::ToolStarted { item, command: Some(_), .. } => {
                if let Some(state) = self.groups.get_mut(&group)
                    && state.running.is_some()
                {
                    state.commands.push(item.clone());
                }
                Vec::new()
            }
            AgentEvent::Delta { text, .. } => {
                if let Some(state) = self.groups.get_mut(&group)
                    && state.running.is_some()
                {
                    let remaining = ANSWER_KEEP.saturating_sub(state.answer.chars().count());
                    state.answer.extend(text.chars().take(remaining));
                }
                Vec::new()
            }
            // No approval is ever given in a group (GR2 brings them): the request is declined.
            AgentEvent::Approval { id, kind, .. } => vec![
                self.refused(&group, "refused-approval"),
                Do::Respond { id: id.clone(), result: kind.refusal() },
            ],
            AgentEvent::AutomationToolCall { id, .. } => vec![
                self.refused(&group, "refused-automation"),
                Do::Respond {
                    id: id.clone(),
                    result: crate::automation_tool::tool_reply(false, "Automation changes are not available in a group chat."),
                },
            ],
            AgentEvent::TurnCompleted { outcome, .. } => {
                let state = self.groups.get_mut(&group).expect("group owning this thread");
                let Some(sender) = state.running.take() else { return Vec::new() };
                state.turn = None;
                let stopped = std::mem::take(&mut state.stop_pending);
                let items = std::mem::take(&mut state.commands);
                let answer = std::mem::take(&mut state.answer);
                let reply_to = state.reply_to.take();
                let mut done = match outcome {
                    TurnOutcome::Failed(_) | TurnOutcome::Interrupted => vec![notice(&group, &sender, "I could not answer that.", reply_to)],
                    TurnOutcome::Completed => vec![Do::Send { group: group.clone(), sender, parts: answer_parts(answer.trim()), reply_to }],
                };
                if stopped && !items.is_empty() {
                    done.insert(0, Do::EndCommands { thread: thread.to_owned(), items });
                }
                done.extend(self.next(&group));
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
        assert_eq!(turns.message(group, "member", "first", 1), vec![Do::OpenThread { sender: "member".into(), group: group.to_string() }]);
        let thread = format!("t-{group}");
        let started = turns.opened(group, Ok(thread.clone()));
        assert_eq!(started, vec![Do::StartTurn { sender: "member".into(), group: group.to_string(), thread: thread.clone(), text: "first".to_string() }]);
        thread
    }

    #[test]
    fn group_stop_waits_for_the_turn_id_and_clears_only_its_group() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        let other = open(&mut turns, "g2");
        turns.message("g1", "member", "discard this", 2);
        turns.message("g2", "member", "keep this", 2);
        assert!(turns.message("g1", "member", "/STOP now", 3).is_empty());
        let started = AgentEvent::TurnStarted { thread: thread.clone(), turn: "turn".into() };
        let actions = turns.event(&started);
        assert_eq!(actions, [Do::Interrupt { thread: thread.clone(), turn: "turn".into() }]);
        assert!(turns.event(&started).is_empty());
        assert!(!turns.event(&AgentEvent::TurnCompleted { thread, outcome: TurnOutcome::Completed }).iter()
            .any(|action| matches!(action, Do::StartTurn { .. })));
        assert!(turns.event(&AgentEvent::TurnCompleted { thread: other, outcome: TurnOutcome::Completed }).iter()
            .any(|action| matches!(action, Do::StartTurn { text, .. } if text == "keep this")));
    }

    #[test]
    fn one_oversized_delta_is_bounded_and_queued_messages_keep_their_sender() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        turns.message("g1", "other", "queued", 2);
        turns.event(&AgentEvent::Delta { thread:thread.clone(), text:"x".repeat(ANSWER_KEEP + 1) });
        assert_eq!(turns.groups["g1"].answer.len(), ANSWER_KEEP);
        let actions = turns.event(&AgentEvent::TurnCompleted { thread, outcome: TurnOutcome::Completed });
        assert!(matches!(actions.as_slice(), [Do::Send { sender:a, .. }, Do::StartTurn { sender:b, .. }] if a == "member" && b == "other"));
    }

    #[test]
    fn a_group_gets_one_thread_and_its_answer_carries_the_prefix_on_every_part() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        assert!(turns.owns(&thread));
        turns.event(&AgentEvent::Delta { thread: thread.clone(), text: "four".to_string() });
        let done = turns.event(&AgentEvent::TurnCompleted { thread: thread.clone(), outcome: TurnOutcome::Completed });
        let [Do::Send { group, parts, .. }] = done.as_slice() else { panic!("{done:?}") };
        assert_eq!(group, "g1");
        assert!(parts.iter().all(|p| p.text.starts_with(PREFIX)) && parts[0].text == "Ragon: four");
        // The next message reuses the thread.
        assert_eq!(turns.message("g1", "member", "next", 2), vec![Do::StartTurn { sender: "member".into(), group: "g1".to_string(), thread, text: "next".to_string() }]);
    }

    #[test]
    fn a_long_answer_is_prefixed_part_by_part_and_capped() {
        let parts = answer_parts(&"word ".repeat(5000));
        assert!(parts.len() > 1 && parts.len() <= format::MAX_PARTS);
        assert!(parts.iter().all(|p| p.text.starts_with(PREFIX)));
        assert_eq!(answer_parts("")[0].text, "Ragon: (no answer)");
    }

    #[test]
    fn accepted_group_wait_announces_queue_and_keeps_reply_reference() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        let waiting = turns.message("g1", "other", "second question", 2);
        assert!(
            matches!(waiting.as_slice(), [Do::Send { group, sender, parts, reply_to: Some(2) }]
                if group == "g1" && sender == "other" && parts[0].text.contains("Queued")),
            "the accepted waiting question gets one notice: {waiting:?}"
        );
        let finished = || AgentEvent::TurnCompleted { thread: thread.clone(), outcome: TurnOutcome::Completed };
        let next = turns.event(&finished());
        assert!(matches!(next.as_slice(), [
            Do::Send { sender: first, reply_to: Some(1), .. }, Do::StartTurn { sender: second, text, .. }
        ] if first == "member" && second == "other" && text == "second question"));
        assert!(matches!(turns.event(&finished()).as_slice(), [Do::Send { sender, reply_to: Some(2), .. }] if sender == "other"));
    }

    #[test]
    fn messages_wait_in_order_and_past_the_cap_are_refused_with_one_line() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        for n in 0..WAITING {
            assert!(matches!(turns.message("g1", "member", &format!("m{n}"), 2 + n as u64).as_slice(), [Do::Send { .. }]));
        }
        let refused = turns.message("g1", "member", "too many", 10);
        assert!(matches!(refused.as_slice(), [Do::Refused { kind: "refused-queue-full", .. }, Do::Send { .. }]));
        let done = turns.event(&AgentEvent::TurnCompleted { thread: thread.clone(), outcome: TurnOutcome::Completed });
        assert!(matches!(done.as_slice(), [Do::Send { .. }, Do::StartTurn { text, .. }] if text == "m0"));
    }

    #[test]
    fn two_groups_have_two_threads_and_events_never_cross() {
        let mut turns = GroupTurns::default();
        let one = open(&mut turns, "g1");
        let two = open(&mut turns, "g2");
        assert_ne!(one, two);
        turns.event(&AgentEvent::Delta { thread: one.clone(), text: "for one".to_string() });
        turns.event(&AgentEvent::Delta { thread: two.clone(), text: "for two".to_string() });
        let done = turns.event(&AgentEvent::TurnCompleted { thread: two, outcome: TurnOutcome::Completed });
        assert!(matches!(done.as_slice(), [Do::Send { group, parts, .. }] if group == "g2" && parts[0].text == "Ragon: for two"));
    }

    #[test]
    fn every_approval_in_a_group_is_declined() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        let event = AgentEvent::Approval { id: json!(7), thread: thread.clone(), turn: "u".into(), kind: crate::bridge::ApprovalKind::Command, command: Some("rm -rf x".to_string()), cwd: None, host: None, reason: None, item: "i".to_string(), files: Vec::new() };
        assert!(turns.owns_event(&event));
        assert_eq!(
            turns.event(&event),
            vec![
                Do::Refused { group: "g1".into(), user: Some("member".into()), kind: "refused-approval" },
                Do::Respond { id: json!(7), result: json!({ "decision": "decline" }) },
            ]
        );
        let wider = AgentEvent::Approval { id: json!(8), thread, turn: "u".into(), kind: crate::bridge::ApprovalKind::Permissions, command: None, cwd: None, host: None, reason: None, item: "i".to_string(), files: Vec::new() };
        assert_eq!(turns.event(&wider).last(), Some(&Do::Respond { id: json!(8), result: json!({ "permissions": {}, "scope": "turn" }) }));
    }

    #[test]
    fn group_automation_calls_are_answered_by_the_group_router() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        let event = AgentEvent::AutomationToolCall { id: json!(8), thread, arguments: json!({}) };
        assert!(turns.owns_event(&event));
        assert!(matches!(
            turns.event(&event).as_slice(),
            [Do::Refused { kind: "refused-automation", .. }, Do::Respond { id, result }] if *id == json!(8) && result["success"] == false
        ));
    }

    #[test]
    fn events_of_the_owners_thread_are_not_a_groups() {
        let mut turns = GroupTurns::default();
        open(&mut turns, "g1");
        let event = AgentEvent::Delta { thread: "owner-thread".to_string(), text: "x".to_string() };
        assert!(!turns.owns_event(&event));
        assert!(turns.event(&event).is_empty());
    }

    #[test]
    fn a_failed_thread_or_turn_says_one_line_and_does_not_wedge_the_group() {
        let mut turns = GroupTurns::default();
        assert_eq!(turns.message("g1", "member", "hi", 1).len(), 1);
        let failed = turns.opened("g1", Err("boom".to_string()));
        assert!(matches!(failed.as_slice(), [Do::Send { parts, .. }] if parts[0].text.starts_with(PREFIX)));
        let thread = open(&mut turns, "g1");
        let done = turns.event(&AgentEvent::TurnCompleted { thread: thread.clone(), outcome: TurnOutcome::Failed("x".to_string()) });
        assert!(matches!(done.as_slice(), [Do::Send { .. }]));
        assert!(matches!(turns.message("g1", "member", "again", 2).as_slice(), [Do::StartTurn { .. }]));
    }

    #[test]
    fn a_reset_forgets_the_threads() {
        let mut turns = GroupTurns::default();
        let thread = open(&mut turns, "g1");
        turns.reset();
        assert!(!turns.owns(&thread));
        assert_eq!(turns.message("g1", "member", "again", 2), vec![Do::OpenThread { sender: "member".into(), group: "g1".to_string() }]);
    }

    #[test]
    fn a_message_is_cut_at_the_input_limit() {
        let mut turns = GroupTurns::default();
        turns.message("g1", "member", &"x".repeat(INPUT_KEEP + 50), 1);
        let started = turns.opened("g1", Ok("t".to_string()));
        assert!(matches!(started.as_slice(), [Do::StartTurn { text, .. }] if text.chars().count() == INPUT_KEEP));
    }
}
