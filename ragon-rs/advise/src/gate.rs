//! When to consult: the rules over the rollout (spec 3.2 and 3.3, rulings 74 and 78).
use crate::rollout::{Item, Rollout, newest_message, turn_start};
use crate::store::State;

/// Only short, single lookup questions qualify for low effort. Reviews, diagnosis,
/// compound requests and unrecognized phrasing keep the conservative high setting.
pub(crate) fn reasoning_effort(enabled: bool, question: &str) -> &'static str {
    if !enabled || question.len() > 160 {
        return "high";
    }
    let text = question.trim().trim_end_matches('?').trim_end().to_ascii_lowercase();
    let compound = text.contains(['?', ';', '\n', ','])
        || text.split_whitespace().any(|w| matches!(w, "and" | "or" | "if" | "when" | "why" | "without"));
    let lookup_prefixes = [
        "which file defines ", "which module contains ", "what is the name of ",
        "what command lists ", "which flag prints ",
    ];
    let lookup = lookup_prefixes.iter().any(|prefix| text.starts_with(prefix))
        || (text.starts_with("where is ")
            && [" defined", " declared", " stored"].iter().any(|end| text.ends_with(end)));
    if lookup && !compound { "low" } else { "high" }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Consult {
    /// The same command failed after two fix attempts (round 1), or the advice was followed and it
    /// still fails (round 2, which sees the earlier advice).
    Stuck { key: String, round: u32, prior: Option<String> },
    /// Two rounds are spent and it still fails: no call, the user is told.
    Exhausted { key: String },
    Verdict,
}

/// The command whose hook this is fails for the third time since it last passed or was consulted
/// about; after a consult, one more failure asks for the second round; after the second, the user is
/// told. A pass starts the rounds afresh. `own` is its index. Only the commands that had ended when it did
/// count: that way commands that run at the same time each see a different number of failures, and one of
/// them asks.
pub fn stuck(rollout: &Rollout, own: usize, state: &State) -> Option<Consult> {
    let ended = rollout.ended_by(own)?;
    let last = rollout.items.get(own)?;
    if !last.failed() {
        return None;
    }
    let key = last.key()?;
    let slot = crate::store::slot(&key);
    if !rollout.follows(own, &slot, state) {
        // It was started before the last consult was over, so it says nothing about the advice.
        return None;
    }
    let entry = state.commands.get(&slot).cloned().unwrap_or_default();
    let (mut rounds, mut failures) = (entry.rounds, 0);
    for item in ended.iter().filter(|index| rollout.follows(**index, &slot, state)).filter_map(|index| rollout.items.get(*index)) {
        if item.key().as_deref() == Some(key.as_str()) {
            match item.exit_code() {
                Some(0) => (rounds, failures) = (0, 0),
                Some(_) => failures += 1,
                None => {}
            }
        }
    }
    match rounds {
        0 if failures >= 3 => Some(Consult::Stuck { key, round: 1, prior: None }),
        1 if failures >= 1 => Some(Consult::Stuck { key, round: 2, prior: Some(entry.advice) }),
        n if n >= 2 && failures >= 1 && !entry.told => Some(Consult::Exhausted { key }),
        _ => None,
    }
}

fn reads_as_completion(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    if text.ends_with('?') {
        return false;
    }
    ["done", "complete", "implemented", "fixed", "finished", "ready", "all tests pass", "now works"]
        .iter()
        .any(|word| text.contains(word))
}

/// Whether the turn's end is reviewed; the error says why not (it goes to the log).
pub fn verdict(items: &[Item], state: &State, stop_hook_active: bool, diff_changed: bool) -> Result<Consult, &'static str> {
    verdict_for_turn(items, state, stop_hook_active, diff_changed, None)
}

pub(crate) fn verdict_for_turn(items: &[Item], state: &State, stop_hook_active: bool, diff_changed: bool, turn: Option<&str>) -> Result<Consult, &'static str> {
    if stop_hook_active {
        return Err("stop_hook_active: the turn was already continued once");
    }
    let blocked = match turn {
        Some(id) => state.blocked_ids.iter().any(|blocked| blocked == id),
        None => state.blocked_turns.contains(&newest_message(items)),
    };
    if blocked {
        return Err("this turn was already blocked once");
    }
    let patched = items.iter().skip(state.consult_at).any(|item| matches!(item, Item::Patch { refused: false, .. }));
    if !(patched || diff_changed) {
        return Err("no file changed since the last consult");
    }
    let in_turn = &items[turn_start(items).min(items.len())..];
    let tested = in_turn.iter().any(Item::is_test_command);
    let completion = in_turn.iter().rev().find_map(|item| match item {
        Item::Assistant(text) => Some(reads_as_completion(text)),
        _ => None,
    });
    if tested || completion == Some(true) {
        Ok(Consult::Verdict)
    } else {
        Err("no test ran and the last message does not read as completion")
    }
}
