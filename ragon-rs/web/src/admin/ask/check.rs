//! The second pass on every Ask reply (owner ruling 12-19): before a reply is shown, the box checks it
//! once against the rules it can test and, when it fails, asks the model once more with the faults named.
//! The better of the two replies is shown (the first on a tie), with the reason in the node's log.
//!
//! Checks that are plain code run first and cost nothing: a proposal the box had to drop, a proposal
//! missing a required input, an offer of a change with no review card, a typed confirmation whose name
//! no list on the node holds, an action the reference does not have, a plain question answered with a
//! proposal, and an answer to a plain question that cites none of the facts read for its page. One check
//! needs the model (`[ask] self_check_model`): whether the cited fact is the one the question needs, and
//! only when no word of the question names the cited fact. The whole pass is bounded by
//! `CHECK_BUDGET`; past it, or on any model error, the first reply stands.
//!
//! The pass is on unless the user's configuration says `[ask] self_check = false`. Its counters (checked,
//! failed, regenerated, still failing) go to the node's own log with each failing reply, as fault codes
//! only, never the words or the reply; nothing leaves the node.

use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::Value;
use serde_json::json;

use super::*;

/// The longest the second pass may add to an answer (owner ruling 12-19: up to 2 seconds).
pub const CHECK_BUDGET: Duration = Duration::from_millis(2000);

/// The verdict is one word; a few tokens leave room for the start of the JSON object the prompt asks for.
const VERDICT_TOKENS: u64 = 8;

/// The pass's switches, read from the user's configuration (`[ask]`) on each question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// `[ask] self_check`: the second pass at all (default on).
    pub enabled: bool,
    /// `[ask] self_check_model`: the model's verdict on a cited fact no word of the question names (default on).
    pub model_check: bool,
    /// How long the pass may add.
    pub budget: Duration,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { enabled: true, model_check: true, budget: CHECK_BUDGET }
    }
}

impl Settings {
    /// The switches of `[ask]` in the configuration's text; what it does not say keeps its default, and
    /// an unreadable file is the defaults.
    pub fn parse(text: &str) -> Settings {
        let table = toml::from_str::<toml::Table>(text).ok();
        let flag = |name: &str, default: bool| table.as_ref().and_then(|table| table.get("ask")?.get(name)?.as_bool()).unwrap_or(default);
        Settings { enabled: flag("self_check", true), model_check: flag("self_check_model", true), budget: CHECK_BUDGET }
    }

    /// The switches of the user's configuration file (`Config::user_config`); the defaults without one.
    pub fn read(user_config: Option<&std::path::Path>) -> Settings {
        user_config.and_then(|path| std::fs::read_to_string(path).ok()).map_or_else(Settings::default, |text| Settings::parse(&text))
    }
}

/// One rule a reply broke.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Fault {
    /// The model wrote a proposal the box could not offer (an unknown or unproposable action, an input the
    /// action does not take, a page-only input): no review card and no question back.
    ProposalDropped,
    /// The proposal leaves out an input the action requires.
    ProposalIncomplete,
    /// The text offers or describes a change waiting for confirmation, and there is no review card.
    OfferWithoutCard,
    /// The proposal names a group or node, for its typed confirmation, that the node's own list does not hold.
    ConfirmNameUnlisted,
    /// The text names an action the reference does not have.
    UnknownAction,
    /// A plain question was answered with a proposal.
    KindMismatch,
    /// A plain question about its page was answered without citing any of the facts read for that page.
    EvidenceMissing,
    /// The model's own verdict: the fact the answer cites is not the one the question needs.
    FactOffTopic,
}

impl Fault {
    /// The fault's code in the log.
    pub fn code(self) -> &'static str {
        match self {
            Fault::ProposalDropped => "proposal_dropped",
            Fault::ProposalIncomplete => "proposal_incomplete",
            Fault::OfferWithoutCard => "offer_without_card",
            Fault::ConfirmNameUnlisted => "confirm_name_unlisted",
            Fault::UnknownAction => "unknown_action",
            Fault::KindMismatch => "kind_mismatch",
            Fault::EvidenceMissing => "evidence_missing",
            Fault::FactOffTopic => "fact_off_topic",
        }
    }

    /// What the model is told about the fault: fixed sentences, never anything the page or the node wrote.
    fn rule(self) -> &'static str {
        match self {
            Fault::ProposalDropped => "Your `propose` cannot be offered: use only an action of the REFERENCE marked proposable, with only the inputs it lists, never a page-only one. If the request names none, set `propose` to null and answer or ask instead.",
            Fault::ProposalIncomplete => "Your `propose` leaves out an input the action requires: give only inputs the request states, and when one is not stated set `propose` to null and ask for it in `ask`; never guess one.",
            Fault::OfferWithoutCard => "Your answer offers a change to confirm but `propose` is empty, so no review card is shown: either put the change in `propose` (a proposable action with its inputs) or do not speak of a proposal.",
            Fault::ConfirmNameUnlisted => "Your `propose` names a group or node that this node does not list, so its typed confirmation can never match: set `propose` to null and say that no such one is listed, or ask which one is meant; never choose another one.",
            Fault::UnknownAction => "Your answer names an action that is not in the REFERENCE: name only actions the REFERENCE lists.",
            Fault::KindMismatch => "The request is a plain question: answer it in `answer` from FACTS and the REFERENCE; set `propose` to null.",
            Fault::EvidenceMissing => "Your answer cites no fact, but FACTS holds what this page shows: put the id@node of the fact your answer rests on in `cite`, and state its value.",
            Fault::FactOffTopic => "The fact you cite does not answer the question asked: cite (id@node) the fact that does, and answer from it.",
        }
    }
}

/// The pass's counters since the node started: replies checked, replies that failed a check, replies asked
/// again, and replies still failing after the pass (shown as they were).
static CHECKED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static REGENERATED: AtomicU64 = AtomicU64::new(0);
static STILL_FAILING: AtomicU64 = AtomicU64::new(0);

/// The counters as `(checked, failed, regenerated, still failing)`.
pub fn counters() -> (u64, u64, u64, u64) {
    (CHECKED.load(Ordering::Relaxed), FAILED.load(Ordering::Relaxed), REGENERATED.load(Ordering::Relaxed), STILL_FAILING.load(Ordering::Relaxed))
}

/// The kind of reply the page shows for a body: a refusal, a question back, a proposal (with its card),
/// a navigation, or an answer.
pub fn reply_kind(reply: &Reply) -> &'static str {
    let body = &reply.body;
    if body.get("refused") == Some(&Value::Bool(true)) {
        "refuse"
    } else if body.get("clarify").is_some() {
        "clarify"
    } else if reply.proposal.is_some() {
        "propose"
    } else if body.get("destination").is_some() {
        "navigate"
    } else {
        "answer"
    }
}

/// The kind the code expects from the words alone, where it is sure; `None` leaves it to the model.
/// Today: a plain question ("Is the forge running?", "Why is the second node red?") is answered. A
/// request worded as a question ("Can you enable the forge?") is not a plain question.
pub fn expected_kind(question: &Question) -> Option<&'static str> {
    const ASKING: [&str; 17] = ["why", "what", "which", "who", "whom", "whose", "when", "how", "is", "are", "was", "were", "did", "does", "do", "has", "have"];
    let first = question.words.split(|c: char| !c.is_alphanumeric() && c != '\'').find(|word| !word.is_empty()).unwrap_or_default().to_lowercase();
    (asks_plainly(&question.words) && ASKING.contains(&first.as_str())).then_some("answer")
}

/// The facts the box read for the page in view: of the node in view or node-wide, under the page's own ids.
fn page_facts<'a>(question: &'a Question) -> impl Iterator<Item = &'a Fact> {
    let prefix = format!("fact.{}.", question.page);
    question.facts.iter().filter(move |fact| fact.id.starts_with(&prefix) && fact.node.as_deref().is_none_or(|node| node == question.node))
}

/// Words that name what a fact is about: its id's last part, split at dashes ("served-model").
fn fact_words(id: &str) -> Vec<String> {
    id.rsplit('.').next().unwrap_or_default().split('-').filter(|word| word.len() >= 3).map(str::to_lowercase).collect()
}

/// Whether some word of the question names one of `id`'s words (the first four letters alike, so
/// "currently" names "current" and "backups" names "backup").
fn named_by_words(words: &str, id: &str) -> bool {
    let stem = |word: &str| word.chars().take(4).collect::<String>();
    let asked: Vec<String> = words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| word.len() >= 3).map(stem).collect();
    fact_words(id).iter().any(|word| asked.contains(&stem(word)))
}

/// Ids shaped like an action ("node.group.rename") in a text, whose first part is that of some action
/// of the reference; versions, addresses and fact or control ids are not.
fn action_like_ids<'a>(reference: &Reference, text: &'a str) -> Vec<&'a str> {
    static ID: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = ID.get_or_init(|| regex::Regex::new(r"(?:^|[^A-Za-z0-9_.@/-])([a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+)").expect("pattern"));
    let heads: HashSet<&str> = reference.actions.keys().filter_map(|id| id.split('.').next()).collect();
    pattern
        .captures_iter(text)
        .filter_map(|found| found.get(1).map(|id| id.as_str()))
        .filter(|id| id.split('.').next().is_some_and(|head| heads.contains(head)))
        .filter(|id| !reference.controls.iter().any(|control| control.id == *id) && !reference.pages.contains(*id))
        .collect()
}

/// Words that offer or describe a change waiting for confirmation.
fn offers_a_change(text: &str) -> bool {
    static OFFER: OnceLock<regex::Regex> = OnceLock::new();
    OFFER
        .get_or_init(|| {
            regex::Regex::new(r"(?i)\b(?:i\s+(?:can|could|will|'ll|have|'ve)\s+(?:propose|proposed|prepare|prepared)|i\s+propose|(?:here\s+is|this\s+is)\s+(?:a|the)\s+proposal|(?:the|a|its)\s+review\s+card|confirm\s+(?:it\s+|this\s+|that\s+)?(?:on|in|from)\s+the\s+(?:page|card|review)|(?:press|click|use)\s+(?:the\s+)?confirm)\b").expect("pattern")
        })
        .is_match(text)
}

/// The faults code alone finds in a reply; `dropped` when the box set aside a proposal the model wrote
/// (a 200 reply whose history keeps nothing, `ask::answer`).
pub fn code_faults(reference: &Reference, question: &Question, dropped: bool, reply: &Reply) -> Vec<Fault> {
    let mut faults = Vec::new();
    let body = &reply.body;
    let kind = reply_kind(reply);
    let summary = body.get("summary").and_then(Value::as_str).unwrap_or_default();
    if dropped {
        faults.push(Fault::ProposalDropped);
    }
    if body.get("needs").and_then(Value::as_array).is_some_and(|needs| !needs.is_empty()) {
        faults.push(Fault::ProposalIncomplete);
    }
    if kind == "answer" && !faults.contains(&Fault::ProposalDropped) && offers_a_change(summary) {
        faults.push(Fault::OfferWithoutCard);
    }
    if let Some(proposed) = &reply.proposal {
        let declared = reference.actions.get(&proposed.action).and_then(|entry| entry.get("inputs")).and_then(Value::as_object);
        let unlisted = declared.into_iter().flatten().any(|(name, spec)| {
            let given = proposed.inputs.get(name).and_then(Value::as_str).map(str::trim);
            match (spec.get("kind").and_then(Value::as_str), given) {
                (Some("pick:node.group.list"), Some(group)) => !question.groups.is_empty() && !question.groups.iter().any(|listed| listed == group),
                (Some("pick:node.list"), Some(node)) => !question.fleet.iter().any(|known| known.id == node || known.name == node),
                _ => false,
            }
        });
        if unlisted {
            faults.push(Fault::ConfirmNameUnlisted);
        }
    }
    if action_like_ids(reference, summary).iter().any(|id| !reference.actions.contains_key(*id)) {
        faults.push(Fault::UnknownAction);
    }
    let plain = expected_kind(question) == Some("answer");
    if plain && kind == "propose" {
        faults.push(Fault::KindMismatch);
    }
    let cites = body.get("citations").and_then(Value::as_array).is_some_and(|citations| !citations.is_empty());
    if plain && kind == "answer" && !cites && page_facts(question).next().is_some() {
        faults.push(Fault::EvidenceMissing);
    }
    faults
}

/// The ids (`id` or `id@node`) a reply cites.
fn cited_ids(reply: &Reply) -> Vec<String> {
    reply
        .body
        .get("citations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|citation| {
            let id = citation.get("id").and_then(Value::as_str)?;
            Some(citation.get("node").and_then(Value::as_str).map_or_else(|| id.to_string(), |node| format!("{id}@{node}")))
        })
        .collect()
}

/// Whether the model should judge the reply's citation: an answer to a plain question that cites facts,
/// none of which a word of the question names. What the code can see it decides itself.
fn needs_verdict(question: &Question, reply: &Reply) -> bool {
    let cited = cited_ids(reply);
    expected_kind(question) == Some("answer") && reply_kind(reply) == "answer" && !cited.is_empty() && !cited.iter().any(|id| named_by_words(&question.words, id.split('@').next().unwrap_or_default()))
}

/// The model's verdict on the reply's citation: `Some(true)` when it says the cited fact does not answer
/// the question, `None` when it said neither yes nor no.
async fn verdict(model: &dyn Model, asked: &[Value], said: &str) -> Result<Option<bool>, ModelError> {
    let mut messages = asked.to_vec();
    messages.push(json!({ "role": "assistant", "content": said }));
    messages.push(json!({ "role": "user", "content": "CHECK: does a fact your reply cites answer the question that was asked? Reply with the one word yes or no." }));
    let said = model.complete_short(messages, VERDICT_TOKENS).await?;
    Ok(verdict_of(&said))
}

/// The verdict in what the model said: its first yes or no among the first words, also inside the JSON
/// object the box's prompt makes it write (`{"answer": "no", ...`). `Some(true)` is a no.
fn verdict_of(said: &str) -> Option<bool> {
    let words: Vec<String> = said.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty()).take(4).map(str::to_string).collect();
    words.iter().find_map(|word| match word.as_str() {
        "no" => Some(true),
        "yes" => Some(false),
        _ => None,
    })
}

/// The messages that ask again: the same conversation, the first reply as the box kept it, and the
/// rules it broke. Nothing here reaches the session's history.
fn asking_again(asked: &[Value], said: &str, faults: &[Fault]) -> Vec<Value> {
    // Fixed sentences only: no list of the node's names, which would invite the model to pick one the
    // administrator never named.
    let rules: String = faults.iter().map(|fault| format!("- {}\n", fault.rule())).collect();
    let mut messages = asked.to_vec();
    messages.push(json!({ "role": "assistant", "content": said }));
    messages.push(json!({ "role": "user", "content": format!("CHECK FAILED. Your reply broke these rules:\n{rules}Write the JSON object again for the same request, fixing only these.") }));
    messages
}

/// Replies the pass leaves alone: errors, refusals (the box's own sentence or the model's), a withheld
/// secret and a dismissed review.
fn exempt(reply: &Reply) -> bool {
    let body = &reply.body;
    reply.status != 200 || body.get("refused").is_some() || body.get("withheld").is_some() || body.get("dismiss").is_some()
}

/// Faults about the reply's kind, or a proposal the box cannot confirm as written: only these let a second
/// reply of another kind (a question back, an answer) replace the first, whose kind the box may have
/// decided itself.
const KIND_FAULTS: [Fault; 5] = [Fault::ProposalDropped, Fault::ProposalIncomplete, Fault::OfferWithoutCard, Fault::KindMismatch, Fault::ConfirmNameUnlisted];

/// Whether the administrator gave every input a second proposal needs. Each required input of the action, by
/// the catalogue (one of a `oneOf` choice included), and each object it names (an input of a `pick:` kind) is the one the first reply already
/// proposed, a reviewed flag left off (`off_when_left_out`), or one `stated` in the administrator's own turns.
/// A second ask never chooses what the administrator did not say: not an invitation's role, not a number, not
/// a name. Only a first reply that was a whole proposal counts; what the model wrote in an incomplete or
/// dropped one is its claim, and so are its answer and its question.
fn inputs_given(reference: &Reference, question: &Question, history: &[(String, String)], first: Option<&Proposed>, second: &Proposed) -> bool {
    let Some(declared) = reference.actions.get(&second.action).and_then(|entry| entry.get("inputs")).and_then(Value::as_object) else { return false };
    // The first reply lacked something: an earlier turn may have said it. A whole first proposal is held to this turn.
    let turns = administrator_turns(question, if first.is_some() { &[] } else { history });
    let set = |spec: &Value, flag: &str| spec.get(flag).and_then(Value::as_bool) == Some(true);
    let choice = reference.actions.get(&second.action).and_then(|entry| entry.get("oneOf")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_array).flatten().collect::<Vec<_>>();
    let needed = |name: &str, spec: &Value| !(set(spec, "optional") || set(spec, "pageOnly")) || choice.iter().any(|one| one.as_str() == Some(name));
    declared.iter().filter(|(name, spec)| kind_of(spec).starts_with("pick:") || needed(name, spec)).all(|(name, spec)| {
        let Some(value) = second.inputs.get(name) else { return true };
        first.is_some_and(|first| first.action == second.action && first.inputs.get(name) == Some(value))
            || (value == &Value::Bool(false) && off_when_left_out(&second.action).contains(&name.as_str()))
            || stated(question, &turns, &second.action, name, kind_of(spec), spec, value)
    })
}

fn kind_of(spec: &Value) -> &str {
    spec.get("kind").and_then(Value::as_str).unwrap_or_default()
}

/// The administrator's turns of the request still open, newest first: this one and the earlier ones, back to
/// the last that led to a proposal (what was said for that change was said for that change).
fn administrator_turns<'a>(question: &'a Question, history: &'a [(String, String)]) -> Vec<&'a str> {
    let open = history.iter().rev().take_while(|(_, kept)| !model_object(kept).get("propose").is_some_and(Value::is_object));
    std::iter::once(question.words.as_str()).chain(open.map(|(asked, _)| asked.as_str())).collect()
}

/// What one turn says about an input: every value it names, `None` for one it names in a way that settles
/// nothing ("not an admin"). Empty when it says nothing about the input.
type Said<T> = Vec<Option<T>>;

/// Whether the newest turn that says anything about an input says `value` and nothing else.
fn settled_as<T: PartialEq>(turns: &[&str], value: T, read: impl Fn(&str) -> Said<T>) -> bool {
    turns.iter().map(|turn| read(turn)).find(|said| !said.is_empty()).is_some_and(|said| said.iter().all(|named| named.as_ref() == Some(&value)))
}

/// Whether the administrator's turns give `value` for this input, read by its kind in the catalogue. A kind
/// not read here is never given.
fn stated(question: &Question, turns: &[&str], action: &str, name: &str, kind: &str, spec: &Value, value: &Value) -> bool {
    // `backed_by_words` already held these to the words of this turn.
    if (action, name) == ("node.user.invite", "expires") || benchmark_safeguards(action).iter().any(|(safeguard, _)| *safeguard == name) {
        return true;
    }
    let text = value.as_str().map(str::trim).filter(|text| !text.is_empty());
    // A name of one or two letters hides in ordinary words ("it"), so only a number may be that short.
    let literal = |text: &str| (text.chars().count() >= 3 || text.parse::<u64>().is_ok()) && settled_as(turns, true, |turn| said(turn, text));
    // A word of the action itself ("Remove the group.", "Reset a user.") names no object.
    let own = |word: &str| action.split(['.', '-']).chain([name]).any(|own| own.eq_ignore_ascii_case(word));
    if let Some(inner) = kind.strip_prefix("list:") {
        return value.as_array().is_some_and(|items| !items.is_empty() && items.iter().all(|item| stated(question, turns, action, name, inner, spec, item)));
    }
    match (kind.split(':').next().unwrap_or_default(), text) {
        ("one", Some(text)) if name == "role" => settled_as(turns, text.to_string(), said_role),
        ("one", Some(text)) => {
            let values: Vec<&str> = spec.get("values").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            settled_as(turns, text.to_string(), |turn| said_choice(turn, &values))
        }
        // The state an action sets is said as a switch. Any other flag is said by its own name: "with the gate
        // on" switches on no `noGate`, "loop guard on" no `removeImages`.
        ("bool", _) if matches!(name, "on" | "accepts" | "self") => value.as_bool().is_some_and(|value| settled_as(turns, value, |turn| said_switch(turn, name))),
        ("bool", _) => value == &Value::Bool(true) && literal(&spoken(name)),
        ("int" | "port", _) => value.as_u64().is_some_and(|value| settled_as(turns, value, |turn| said_number(turn, name))),
        ("duration", Some(text)) => crate::policy::duration_seconds(text).is_some_and(|value| settled_as(turns, value, said_duration)),
        ("time", Some(text)) => said_time(text, "").first().is_some_and(|value| settled_as(turns, value.unwrap_or(u64::MAX), |turn| said_time(turn, name))),
        ("settings", _) => value.as_object().is_some_and(|settings| {
            !settings.is_empty()
                && settings.iter().all(|(key, value)| {
                    literal(&spoken(key))
                        && match value {
                            Value::Bool(value) => settled_as(turns, *value, |turn| said_switch(turn, key)),
                            Value::Number(value) => literal(&value.to_string()),
                            Value::String(value) => literal(value),
                            _ => false,
                        }
                })
        }),
        ("pick", Some(text)) => (literal(text) && !own(text)) || picked(question, turns, text, own),
        ("name" | "text" | "model", Some(text)) => literal(text) && !own(text),
        _ => false,
    }
}

/// An object the administrator gave without its full name: the selected row, the node in view, a node by its
/// id or its name, or a short group name the node lists in full (as `snapped_names` reads it).
fn picked(question: &Question, turns: &[&str], value: &str, own: impl Fn(&str) -> bool) -> bool {
    let lowered = value.to_lowercase();
    let short = |word: &str| word.len() >= 3 && !own(word) && lowered.strip_suffix(word).is_some_and(|rest| rest.ends_with(['-', '_', ' ', '.', '/', ':']));
    question.row.as_ref().is_some_and(|row| row.id == value)
        || question.fleet.iter().filter(|node| node.id == value || node.name == value).any(|node| {
            node.id == question.node || [&node.id, &node.name].into_iter().any(|name| settled_as(turns, true, |turn| said(turn, name)))
        })
        || turns.iter().any(|turn| turn.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(short))
}

/// A turn's words in lower case without the punctuation around them, each with whether its clause ends there.
fn tokens(turn: &str) -> Vec<(String, bool)> {
    let turn = turn.to_lowercase().replace('\u{2019}', "'");
    turn.split_whitespace()
        .map(|word| (word.trim_matches(|c: char| !c.is_alphanumeric()).to_string(), word.ends_with(['.', ',', ';', ':', '!', '?', ')'])))
        .filter(|(word, _)| !word.is_empty())
        .collect()
}

fn negates(word: &str) -> bool {
    matches!(word, "not" | "no" | "never" | "without" | "except" | "than" | "cannot" | "dont") || word.ends_with("n't")
}

/// Whether one of the three words before `at`, in the same clause, takes it back ("not an admin").
fn negated(tokens: &[(String, bool)], at: usize) -> bool {
    tokens[..at].iter().rev().take(3).take_while(|(_, ends)| !ends).any(|(word, _)| negates(word))
}

/// An identifier as it is said: "rotatedLogs" is "rotated logs".
fn spoken(id: &str) -> String {
    id.chars().flat_map(|c| if c.is_uppercase() { vec![' ', c.to_ascii_lowercase()] } else { vec![c] }).collect()
}

/// Where a turn holds `text` as whole words, case aside: never a part of a longer name ("admin" in
/// "admin-team") or number.
fn said(turn: &str, text: &str) -> Said<bool> {
    let (turn, text) = (turn.to_lowercase().replace('\u{2019}', "'"), text.trim().to_lowercase());
    if text.is_empty() {
        return Vec::new();
    }
    let joins = |c: char| matches!(c, '-' | '_' | '.' | '@' | '/' | ':' | '\'');
    let inside = |mut away: Box<dyn Iterator<Item = char> + '_>| match away.next() {
        Some(c) if c.is_alphanumeric() => true,
        Some(c) if joins(c) => away.next().is_some_and(char::is_alphanumeric),
        _ => false,
    };
    turn.match_indices(&text)
        .filter(|(at, _)| !inside(Box::new(turn[..*at].chars().rev())) && !inside(Box::new(turn[at + text.len()..].chars())))
        .map(|(at, _)| {
            let before = tokens(&turn[..at]);
            (!negated(&before, before.len())).then_some(true)
        })
        .collect()
}

/// The roles a turn gives an invitation: "an admin invite", "invite a regular user", "as admin", "the admin
/// role", or an answer that is only the role. The word alone is not a role ("the admin page", "our admin asked").
fn said_role(turn: &str) -> Said<String> {
    let tokens = tokens(turn);
    let role = |word: &str| match word {
        "user" | "regular" | "ordinary" | "standard" | "normal" => Some("user"),
        "admin" | "administrator" => Some("admin"),
        _ => None,
    };
    let word = |at: usize| tokens.get(at).map_or("", |(word, _)| word.as_str());
    let article = |word: &str| matches!(word, "a" | "an" | "another" | "one" | "new");
    let only = tokens.iter().all(|(word, _)| role(word).is_some() || article(word) || matches!(word.as_str(), "the" | "role" | "please" | "make" | "it" | "as"));
    let taken_back = tokens.iter().any(|(word, _)| negates(word));
    (0..tokens.len())
        .filter_map(|at| role(word(at)).map(|role| (at, role)))
        .filter(|(at, _)| {
            let start = (0..*at).rev().take_while(|before| (article(word(*before)) || role(word(*before)).is_some()) && !tokens[*before].1).last().unwrap_or(*at);
            let end = (*at..tokens.len()).take_while(|after| role(word(*after)).is_some() && (after == at || !tokens[after - 1].1)).last().unwrap_or(*at);
            let next = if tokens[end].1 { "" } else { word(end + 1) };
            let before = if start == 0 { "" } else { word(start - 1) };
            let invited = tokens[..start].iter().any(|(word, _)| word.starts_with("invit"));
            let stands = matches!(next, "" | "for" | "to" | "that" | "who" | "which" | "with" | "valid" | "good" | "lasting" | "account" | "role" | "please" | "and" | "on" | "from" | "until" | "now" | "today");
            only || matches!(next, "invite" | "invites" | "invitation" | "invitations")
                || (stands && matches!(before, "invite" | "inviting"))
                || (invited && next == "role")
                || (invited && stands && (matches!(before, "as" | "role") || (matches!(before, "for" | "to") && start < *at)))
        })
        .map(|(_, role)| (!taken_back).then(|| role.to_string()))
        .collect()
}

/// The values of a fixed choice a turn names. "on" and "off" are read as a switch, so "on this node" is neither.
fn said_choice(turn: &str, values: &[&str]) -> Said<String> {
    values
        .iter()
        .flat_map(|value| {
            let mentions: Said<bool> = match *value {
                "on" => said_switch(turn, "").into_iter().filter(|on| *on != Some(false)).collect(),
                "off" => said_switch(turn, "").into_iter().filter(|on| *on != Some(true)).collect(),
                _ => {
                    let spoken = spoken(value);
                    let stem = spoken.trim_end_matches('s');
                    let every = match *value {
                        "day" => "daily",
                        "week" => "weekly",
                        _ => "",
                    };
                    [stem.to_string(), format!("{stem}s"), every.to_string()].iter().flat_map(|word| said(turn, word)).collect()
                }
            };
            mentions.into_iter().map(|plain| plain.map(|_| value.to_string()))
        })
        .collect()
}

/// The settings a turn gives a true-or-false state: on or off, or the words for the two states that are no
/// switch (a node accepting placements, this node being the primary).
fn said_switch(turn: &str, name: &str) -> Said<bool> {
    let tokens = tokens(turn);
    let mut said_so: Said<bool> = (0..tokens.len())
        .filter_map(|at| {
            let before = if at == 0 { "" } else { tokens[at - 1].0.as_str() };
            let next = tokens.get(at + 1).map_or("", |(word, _)| word.as_str());
            let on = match tokens[at].0.as_str() {
                "enable" | "enabled" => true,
                "disable" | "disabled" | "off" => false,
                "on" if tokens[at].1 || matches!(before, "turn" | "turned" | "switch" | "switched") || matches!(next, "" | "for" | "now" | "please" | "and" | "again") => true,
                "accept" | "accepts" | "accepting" if name == "accepts" => true,
                "refuse" | "refuses" | "stop" if name == "accepts" => false,
                _ => return None,
            };
            Some((!negated(&tokens, at)).then_some(on))
        })
        .collect();
    if name == "self" {
        said_so.extend(["this node", "itself"].iter().flat_map(|word| said(turn, word)));
    }
    said_so
}

/// The number a turn gives an input: the one beside the input's name ("8 shards"), else the only number, when
/// it counts nothing else.
fn said_number(turn: &str, name: &str) -> Said<u64> {
    const COUNTED: [&str; 11] = ["", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
    let tokens = tokens(turn);
    let stem = spoken(name).trim_end_matches('s').to_string();
    let names = |at: usize| tokens.get(at).is_some_and(|(word, _)| word.trim_end_matches('s') == stem);
    let numbers: Vec<(usize, u64)> = (0..tokens.len())
        .filter_map(|at| {
            let word = tokens[at].0.as_str();
            word.parse().ok().or_else(|| COUNTED.iter().position(|counted| *counted == word).map(|count| count as u64)).map(|number| (at, number))
        })
        .collect();
    // "8 shards" before "shards: 8": the number after the name may count something else ("8 shards in 24 hours").
    let mut beside: Vec<&(usize, u64)> = numbers.iter().filter(|(at, _)| names(at + 1)).collect();
    if beside.is_empty() {
        beside = numbers.iter().filter(|(at, _)| (*at > 0 && names(at - 1)) || (*at > 1 && names(at - 2))).collect();
    }
    let read = |(at, number): &(usize, u64)| (!negated(&tokens, *at)).then_some(*number);
    match (beside.as_slice(), numbers.as_slice()) {
        ([], [only]) if tokens[only.0].1 || only.0 + 1 == tokens.len() => vec![read(only)],
        ([], numbers) => numbers.iter().map(|_| None).collect(),
        (beside, _) => beside.iter().map(|number| read(number)).collect(),
    }
}

/// The lengths of time a turn names, in seconds.
fn said_duration(turn: &str) -> Said<u64> {
    static LENGTH: OnceLock<regex::Regex> = OnceLock::new();
    let length = LENGTH.get_or_init(|| {
        regex::Regex::new(r"(?i)(?:^|[\s(])(half\s+)?((?:[0-9]{1,6}|an?|one|two|three|four|five|six|seven|eight|nine|ten|thirty)[\s-]*(?:seconds?|minutes?|hours?|days?|weeks?|months?|[smhdw]))\b(\s+and\s+a\s+half)?").expect("pattern")
    });
    length
        .captures_iter(turn)
        .map(|found| {
            let before = tokens(&turn[..found.get(2).map_or(0, |length| length.start())]);
            let whole = found.get(1).is_none() && found.get(3).is_none() && !negated(&before, before.len());
            whole.then(|| spoken_seconds(&found[2].to_lowercase())).flatten()
        })
        .collect()
}

/// The times of day a turn names, in minutes; for a span's `from` and `to`, only the times said as that end.
fn said_time(turn: &str, name: &str) -> Said<u64> {
    static TIME: OnceLock<regex::Regex> = OnceLock::new();
    let time = TIME.get_or_init(|| regex::Regex::new(r"(?i)(?:\b([a-z]+)\s+)?\b([0-9]{1,2})(?::([0-9]{2})\s*(am|pm)?|\s*(am|pm))\b").expect("pattern"));
    time.captures_iter(turn)
        .filter_map(|found| {
            let before = found.get(1).map(|word| word.as_str().to_lowercase()).unwrap_or_default();
            let end = match before.as_str() {
                "from" | "between" => "from",
                "to" | "until" | "till" | "and" => "to",
                _ => "",
            };
            if matches!(name, "from" | "to") && end != name {
                return None;
            }
            let minutes = found.get(3).map_or(Some(0), |minutes| minutes.as_str().parse::<u64>().ok())?;
            let hour = found[2].parse::<u64>().ok()?;
            let hour = match found.get(4).or_else(|| found.get(5)).map(|half| half.as_str().to_lowercase()) {
                Some(half) => hour % 12 + if half == "pm" { 12 } else { 0 },
                None => hour,
            };
            Some((!negates(&before)).then_some(hour * 60 + minutes))
        })
        .collect()
}

/// Whether the second reply may stand where the first left out an input the administrator has to give (the
/// reply `needs` it, such as an invitation's length or a benchmark's safeguard). It may only complete that same
/// change: the same action on the same node, every input the first gave unchanged. The question the box asks for
/// the missing input is never replaced by another change, by a held review or by a reply that no longer asks it;
/// without such a question the second reply may ask, but not about another change.
fn keeps_the_incomplete_change(question: &Question, first: &Reply, first_raw: &str, second: &Reply, second_raw: &str) -> bool {
    if first.body.get("needs").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        return true;
    }
    let (wrote, again) = (model_object(first_raw), model_object(second_raw));
    let (Some(wrote), again) = (wrote.get("propose"), again.get("propose").filter(|value| value.is_object())) else { return false };
    let wrote = backed_by_words(question, wrote);
    let same_change = again.is_some_and(|again| {
        let given = |name: &str| again.get("inputs").and_then(|inputs| inputs.get(name));
        field(again, "action") == field(&wrote, "action")
            && fleet_node(question, field(again, "node")) == fleet_node(question, field(&wrote, "node"))
            && wrote.get("inputs").and_then(Value::as_object).into_iter().flatten().all(|(name, value)| given(name) == Some(value))
    });
    let asked = first.body.get("clarify").is_some();
    let asks = second.body.get("clarify").is_some();
    if second.proposal.is_some() { same_change } else { !asked && again.is_none_or(|_| same_change && asks) }
}

/// Answers one question that passed `screen` with `ask::answer`, then makes the second pass on the reply.
/// What the history keeps is that of the reply shown, never the attempt the pass set aside.
pub async fn answer(model: &dyn Model, reference: &Reference, catalogue: &AdminCatalogue, question: &Question, history: &[(String, String)], settings: Settings) -> (Reply, Option<String>) {
    let (first, kept, first_raw) = answer_with_raw(model, reference, catalogue, question, history).await;
    if !settings.enabled || exempt(&first) {
        return (first, kept);
    }
    CHECKED.fetch_add(1, Ordering::Relaxed);
    let until = tokio::time::Instant::now() + settings.budget;
    let asked = messages(reference, question, history);
    // The first reply as the box kept it, the object the model is told to write.
    let said = kept.clone().unwrap_or_else(|| history_turn(&first));
    let mut faults = code_faults(reference, question, kept.is_none(), &first);
    if faults.is_empty()
        && settings.model_check
        && needs_verdict(question, &first)
        && let Ok(Ok(Some(true))) = tokio::time::timeout_at(until, verdict(model, &asked, &said)).await
    {
        faults.push(Fault::FactOffTopic);
    }
    if faults.is_empty() {
        return (first, kept);
    }
    FAILED.fetch_add(1, Ordering::Relaxed);
    REGENERATED.fetch_add(1, Ordering::Relaxed);
    let second = match tokio::time::timeout_at(until, model.complete(asking_again(&asked, &said, &faults))).await {
        Ok(Ok(raw)) => Ok((checked(reference, catalogue, question, &raw), raw)),
        Ok(Err(_)) => Err("model error"),
        Err(_) => Err("over budget"),
    };
    let kind_fault = faults.iter().any(|fault| KIND_FAULTS.contains(fault));
    let (chosen, after, reason) = match second {
        Ok((second, _)) if exempt(&second) => (None, faults.clone(), "second refused or withheld"),
        Ok((second, _)) if !kind_fault && reply_kind(&second) != reply_kind(&first) => (None, faults.clone(), "second changed the kind"),
        // The held review offered again is a card the administrator already has, not a choice of this reply.
        Ok((second, _)) if second.reissued_from.is_none() && second.proposal.as_ref().is_some_and(|proposed| !inputs_given(reference, question, history, first.proposal.as_ref(), proposed)) => (None, faults.clone(), "second chose an input nobody gave"),
        Ok((second, raw)) if !keeps_the_incomplete_change(question, &first, &first_raw, &second, &raw) => (None, faults.clone(), "second left the incomplete change"),
        Ok((second, raw)) => {
            let dropped = dropped_proposal(&raw, &second);
            let mut after = code_faults(reference, question, dropped, &second);
            // The model's verdict is not asked twice: the same citation keeps it.
            if faults.contains(&Fault::FactOffTopic) && cited_ids(&second) == cited_ids(&first) && reply_kind(&second) == "answer" {
                after.push(Fault::FactOffTopic);
            }
            if after.len() < faults.len() {
                let keep = (!dropped).then(|| history_turn(&second));
                (Some((second, keep)), after, "second fixed more")
            } else {
                (None, faults.clone(), "second no better")
            }
        }
        Err(why) => (None, faults.clone(), why),
    };
    if !after.is_empty() {
        STILL_FAILING.fetch_add(1, Ordering::Relaxed);
    }
    let codes = |faults: &[Fault]| faults.iter().map(|fault| fault.code()).collect::<Vec<_>>().join(",");
    let (checked_n, failed_n, regenerated_n, still_n) = counters();
    eprintln!(
        "ragon web: ask self-check: faults={} after={} chose={} ({reason}); checked={checked_n} failed={failed_n} regenerated={regenerated_n} still_failing={still_n}",
        codes(&faults),
        if after.is_empty() { "none".to_string() } else { codes(&after) },
        if chosen.is_some() { "second" } else { "first" },
    );
    chosen.unwrap_or((first, kept))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// A model that answers from a script, one reply per call, and keeps what it was sent.
    struct Script {
        replies: Mutex<VecDeque<Result<String, ModelError>>>,
        sent: Mutex<Vec<Vec<Value>>>,
    }

    impl Script {
        fn new(replies: Vec<Result<&str, ModelError>>) -> Script {
            Script { replies: Mutex::new(replies.into_iter().map(|reply| reply.map(str::to_string)).collect()), sent: Mutex::new(Vec::new()) }
        }
        fn calls(&self) -> usize {
            self.sent.lock().unwrap().len()
        }
        fn last(&self) -> String {
            self.sent.lock().unwrap().last().and_then(|messages| messages.last()).and_then(|message| message["content"].as_str().map(str::to_string)).unwrap_or_default()
        }
    }

    impl Model for Script {
        fn complete<'a>(&'a self, messages: Vec<Value>) -> BoxFuture<'a, Result<String, ModelError>> {
            self.sent.lock().unwrap().push(messages);
            let next = self.replies.lock().unwrap().pop_front().unwrap_or(Err(ModelError::Down));
            Box::pin(async move { next })
        }
    }

    fn catalogue() -> AdminCatalogue {
        crate::policy::Policy::parse(crate::policy::POLICY_JSON).unwrap().admin_actions
    }

    fn fact(id: &str, node: Option<&str>, value: &str) -> Fact {
        Fact { id: id.into(), node: node.map(str::to_string), value: value.into(), source: "dashboard.summary".into(), observed_at: "2026-12-19T21:00:00Z".into() }
    }

    fn question(page: &str, words: &str) -> Question {
        let fleet = vec![
            FleetNode { id: "node-a".into(), name: "alpha".into(), primary: true },
            FleetNode { id: "node-b".into(), name: "bravo".into(), primary: false },
        ];
        let facts = vec![fact("fact.dashboard.served-model", Some("node-a"), "Qwen3.8-27B"), fact("fact.forge.service-state", Some("node-a"), "on, not running")];
        Question { node: "node-a".into(), page: page.into(), control: None, row: None, words: words.into(), fleet, facts, groups: vec!["team-Beta".into(), "team-Gamma".into()], pending: None }
    }

    fn object(answer: &str, cite: &[&str], propose: Value) -> String {
        json!({ "answer": answer, "cite": cite, "go": "", "goPage": "", "goNode": "", "propose": propose, "ask": "", "dismiss": false }).to_string()
    }

    fn run(model: &Script, question: &Question, settings: Settings) -> (Reply, Option<String>) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(answer(model, Reference::installed(), &catalogue(), question, &[], settings))
    }

    #[test]
    fn a_reply_that_passes_is_shown_after_one_call() {
        let model = Script::new(vec![Ok(&object("The model serving here is Qwen3.8-27B.", &["fact.dashboard.served-model@node-a"], Value::Null))]);
        let (reply, kept) = run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!(model.calls(), 1);
        assert_eq!(reply.body["citations"][0]["id"], "fact.dashboard.served-model");
        assert!(kept.is_some());
    }

    #[test]
    fn an_answer_without_its_fact_is_asked_again_and_the_cited_one_is_shown() {
        let model = Script::new(vec![
            Ok(&object("It is busy.", &[], Value::Null)),
            Ok(&object("The model serving here is Qwen3.8-27B.", &["fact.dashboard.served-model@node-a"], Value::Null)),
        ]);
        let (reply, kept) = run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!(model.calls(), 2);
        assert!(model.last().contains("CHECK FAILED") && model.last().contains("cite"), "{}", model.last());
        assert_eq!(reply.body["citations"][0]["id"], "fact.dashboard.served-model");
        // The history keeps the reply shown, never the one set aside or the fault turn.
        let kept = kept.unwrap();
        assert!(kept.contains("Qwen3.8-27B") && !kept.contains("It is busy") && !kept.contains("CHECK"), "{kept}");
    }

    #[test]
    fn a_second_reply_no_better_leaves_the_first_shown() {
        let first = object("It is busy.", &[], Value::Null);
        let model = Script::new(vec![Ok(&first), Ok(&object("Still busy.", &[], Value::Null))]);
        let (reply, _) = run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!(model.calls(), 2);
        assert_eq!(reply.body["summary"], "It is busy.");
    }

    #[test]
    fn a_second_reply_of_another_kind_replaces_the_first_only_for_a_fault_of_kind() {
        // An answer missing its fact is not replaced by a proposal: the box may have decided the kind.
        let model = Script::new(vec![
            Ok(&object("It is off.", &[], Value::Null)),
            Ok(&object("I can turn it on.", &["fact.forge.service-state@node-a"], json!({ "action": "forge.on", "node": "node-a", "inputs": {} }))),
        ]);
        let (reply, _) = run(&model, &question("forge", "Is the forge running?"), Settings::default());
        assert_eq!(model.calls(), 2);
        assert_eq!((reply.body["summary"].as_str(), reply.proposal), (Some("It is off."), None));
    }

    #[test]
    fn a_failed_second_call_never_turns_an_answer_into_an_error() {
        let model = Script::new(vec![Ok(&object("It is busy.", &[], Value::Null)), Err(ModelError::Busy)]);
        let (reply, kept) = run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body["summary"], "It is busy.");
        assert!(kept.is_some());
    }

    #[test]
    fn switched_off_the_pass_asks_once_whatever_the_reply() {
        let model = Script::new(vec![Ok(&object("It is busy.", &[], Value::Null))]);
        let off = Settings::parse("[ask]\nself_check = false\n");
        assert!(!off.enabled);
        run(&model, &question("dashboard", "Which model is actually serving here?"), off);
        assert_eq!(model.calls(), 1);
        assert_eq!(Settings::parse("not toml ["), Settings::default());
        assert!(!Settings::parse("[ask]\nself_check_model = false\n").model_check);
    }

    #[test]
    fn a_proposal_for_an_unknown_action_is_asked_again() {
        let model = Script::new(vec![
            Ok(&object("I can propose renaming it.", &[], json!({ "action": "node.group.rename", "node": "node-a", "inputs": {} }))),
            Ok(&object("Groups cannot be renamed here; remove it and create a new one.", &[], Value::Null)),
        ]);
        let (reply, _) = run(&model, &question("accounts", "Rename this group."), Settings::default());
        assert_eq!(model.calls(), 2);
        assert!(model.last().contains("cannot be offered"), "{}", model.last());
        assert!(reply.body["summary"].as_str().unwrap().starts_with("Groups cannot"));
    }

    #[test]
    fn a_typed_confirmation_must_name_a_group_the_node_lists_and_the_second_ask_never_picks_one() {
        let remove = |group: &str| object("Remove the group.", &[], json!({ "action": "node.group.remove", "node": "node-a", "inputs": { "group": group } }));
        // A group nobody listed: asked again, the model may say so or ask back...
        let model = Script::new(vec![Ok(&remove("Delta")), Ok(r#"{"answer":"No group Delta is listed here.","ask":"Which group do you mean?"}"#)]);
        let (reply, _) = run(&model, &question("accounts", "Remove the group Delta."), Settings::default());
        assert_eq!(model.calls(), 2);
        assert!(!model.last().contains("team-Beta") && model.last().contains("never choose another"), "{}", model.last());
        assert!(reply.proposal.is_none() && reply.body["clarify"].is_string(), "{}", reply.body);
        // ...but never swap in a group the words did not name: the first reply stands.
        let model = Script::new(vec![Ok(&remove("Delta")), Ok(&remove("team-Beta"))]);
        let (reply, _) = run(&model, &question("accounts", "Remove the group Delta."), Settings::default());
        assert_eq!(reply.proposal.unwrap().inputs["group"], "Delta");
        // A group the words name short, written out in full as the node lists it, is the one named.
        let model = Script::new(vec![Ok(&remove("Bta")), Ok(&remove("team-Beta"))]);
        let (reply, _) = run(&model, &question("accounts", "Remove the group Beta."), Settings::default());
        assert_eq!(reply.proposal.unwrap().inputs["group"], "team-Beta");
    }

    fn accounts(words: &str) -> Question {
        question("accounts", words)
    }

    /// The first reply leaves out what the administrator has to say, the second is `again`: the reply shown.
    fn after_incomplete(question: &Question, first: Value, again: String) -> Reply {
        let model = Script::new(vec![Ok(&object("Review it.", &[], first)), Ok(&again)]);
        let (reply, _) = run(&model, question, Settings::default());
        assert_eq!(model.calls(), 2, "the incomplete proposal is asked again");
        reply
    }

    fn forge_on() -> String {
        object("Review it.", &[], json!({ "action": "forge.on", "node": "node-a", "inputs": {} }))
    }

    /// The question for a required input stays, whatever other change or answer the second ask brings.
    fn still_asks(reply: &Reply, needs: Value, asks: &str) {
        assert!(reply.proposal.is_none(), "{:?}", reply.proposal);
        assert_eq!(reply.body["needs"], needs, "{}", reply.body);
        assert!(reply.body["clarify"].as_str().is_some_and(|text| text.contains(asks)), "{}", reply.body);
    }

    #[test]
    fn the_question_for_a_missing_invitation_length_is_never_replaced_by_another_change() {
        let invite = json!({ "action": "node.user.invite", "node": "node-a", "inputs": { "role": "user" } });
        let asked = accounts("Invite a new starter.");
        for again in [forge_on(), object("The accounts are listed on this page.", &[], Value::Null)] {
            still_asks(&after_incomplete(&asked, invite.clone(), again), json!(["expires"]), "How long should the invitation stay open?");
        }
    }

    #[test]
    fn the_question_for_a_missing_safeguard_is_never_replaced_by_another_change() {
        let bench = json!({ "action": "swe-bench.run", "node": "node-a", "inputs": { "loopGuard": true, "testGuard": true } });
        let asked = question("benchmark", "Run with loop guard on, test guard on.");
        still_asks(&after_incomplete(&asked, bench, forge_on()), json!(["finishCheck"]), "finish check");
    }

    #[test]
    fn a_held_review_never_replaces_the_question_for_a_missing_input() {
        let mut asked = accounts("Invite a new starter.");
        asked.pending = Some(Review {
            id: "rv-1".into(), user_id: "u1".into(), node: "node-a".into(), action: "forge.on".into(), inputs: json!({}), words: asked.words.clone(),
            context: ReviewContext::of(&asked), expires_at: u64::MAX,
        });
        let invite = json!({ "action": "node.user.invite", "node": "node-a", "inputs": { "role": "user" } });
        still_asks(&after_incomplete(&asked, invite, object("It is already pending review.", &[], Value::Null)), json!(["expires"]), "How long");
    }

    #[test]
    fn the_second_reply_may_complete_the_same_change_from_the_words_only() {
        let asked = accounts("Invite a user for 24 hours.");
        let invite = |inputs: Value| json!({ "action": "node.user.invite", "node": "node-a", "inputs": inputs });
        let first = invite(json!({ "role": "user" }));
        let reply = after_incomplete(&asked, first.clone(), object("Review it.", &[], invite(json!({ "role": "user", "expires": "24h" }))));
        assert_eq!(reply.proposal.map(|proposed| (proposed.action, proposed.inputs)), Some(("node.user.invite".to_string(), json!({ "role": "user", "expires": "24h" }))));
        // Another role is another change.
        let reply = after_incomplete(&asked, first, object("Review it.", &[], invite(json!({ "role": "admin", "expires": "24h" }))));
        still_asks(&reply, json!(["expires"]), "How long");
    }

    fn invitation(inputs: Value) -> Value {
        json!({ "action": "node.user.invite", "node": "node-a", "inputs": inputs })
    }

    /// `again` is the second reply to a first that is `first`, in a conversation: the reply shown.
    fn after(question: &Question, history: &[(String, String)], first: &str, again: Value) -> Reply {
        let model = Script::new(vec![Ok(first), Ok(&object("Review it.", &[], again))]);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let (reply, _) = runtime.block_on(answer(&model, Reference::installed(), &catalogue(), question, history, Settings::default()));
        assert_eq!(model.calls(), 2, "{first}");
        reply
    }

    #[test]
    fn a_role_nobody_gave_is_asked_for_on_the_first_reply_and_never_chosen_by_the_second() {
        for words in [
            "Create an invitation for 24 hours.",
            "Create an invite for one day.",
            "Invite someone for 24 hours.",
        ] {
            let asked = accounts(words);
            // The first reply left the role out, with and without a question of the model's own.
            let bare = object("Review it.", &[], invitation(json!({ "expires": if words.contains("day") { "1d" } else { "24h" } })));
            let shown = checked(Reference::installed(), &catalogue(), &asked, &bare);
            still_asks(&shown, json!(["role"]), "user or admin");
            let own = json!({ "answer": "", "ask": "Which role?", "propose": invitation(json!({ "expires": if words.contains("day") { "1d" } else { "24h" } })) }).to_string();
            for role in ["admin", "user"] {
                let again = invitation(json!({ "role": role, "expires": if words.contains("day") { "1d" } else { "24h" } }));
                still_asks(&after(&asked, &[], &bare, again.clone()), json!(["role"]), "user or admin");
                still_asks(&after(&asked, &[], &own, again.clone()), json!(["role"]), "Which role?");
                // Nor when the first reply had no proposal to speak of: an offer without a card, a made-up action.
                for first in [object("I can propose an invitation; which role should it have?", &[], Value::Null), object("", &[], json!({ "action": "node.user.add", "node": "node-a", "inputs": {} }))] {
                    assert_eq!(after(&asked, &[], &first, again.clone()).proposal, None, "{words} {role} {first}");
                }
            }
        }
        // A role the first reply made up beside a missing length is no more the administrator's.
        let reply = after(&accounts("Create an invitation for 24 hours."), &[], &object("Review it.", &[], invitation(json!({ "role": "admin" }))), invitation(json!({ "role": "admin", "expires": "24h" })));
        still_asks(&reply, json!(["expires"]), "How long");
    }

    #[test]
    fn a_role_the_administrator_gave_lets_the_second_reply_complete_the_invitation() {
        let first = object("Review it.", &[], invitation(json!({ "expires": "24h" })));
        let full = |role: &str| invitation(json!({ "role": role, "expires": "24h" }));
        for (words, role, other) in [
            ("Invite a user for 24 hours.", "user", "admin"),
            ("Invite an admin for 24 hours.", "admin", "user"),
            ("Create an admin invite for 24 hours.", "admin", "user"),
            ("Make a regular invite valid for 24 hours.", "user", "admin"),
        ] {
            let reply = after(&accounts(words), &[], &first, full(role));
            assert_eq!(reply.proposal.map(|proposed| proposed.inputs["role"].clone()), Some(json!(role)), "{words}");
            still_asks(&after(&accounts(words), &[], &first, full(other)), json!(["role"]), "user or admin");
        }
        // Said in an earlier turn of the same request, until that turn became a proposal of its own.
        let asked = accounts("Create an invitation for 24 hours.");
        let turn = |words: &str, propose: Value| vec![(words.to_string(), object("", &[], propose))];
        assert!(after(&asked, &turn("Invite an admin.", Value::Null), &first, full("admin")).proposal.is_some());
        assert_eq!(after(&asked, &turn("Invite an admin.", Value::Null), &first, full("user")).proposal, None);
        assert_eq!(after(&asked, &turn("Make an admin invite for a day.", full("admin")), &first, full("admin")).proposal, None);
        // What the box or the model said in that turn gives nothing.
        let said = vec![("Invite someone.".to_string(), json!({ "answer": "", "ask": "Should I invite an admin?", "propose": null }).to_string())];
        assert_eq!(after(&asked, &said, &first, full("admin")).proposal, None);
    }

    #[test]
    fn the_word_admin_alone_is_not_a_role() {
        for (turn, said) in [
            ("Invite an admin.", vec![Some("admin")]),
            ("Invite someone as an admin for a day", vec![Some("admin")]),
            ("Send an invitation to a regular user today.", vec![Some("user"), Some("user")]),
            ("Invite someone with the admin role", vec![Some("admin")]),
            ("Admin, please.", vec![Some("admin")]),
            ("Invite someone, not as admin", vec![None]),
            ("Don't invite an admin", vec![None]),
            ("Invite a user for the admin team", vec![Some("user")]),
            ("Invite someone from the admin page", vec![]),
            ("Our admin asked me to invite someone", vec![]),
            ("As an admin I want to invite someone", vec![]),
            ("Invite someone to the admin-team", vec![]),
            ("Invite someone at admin@example.org", vec![]),
        ] {
            assert_eq!(said_role(turn), said.into_iter().map(|role| role.map(str::to_string)).collect::<Vec<_>>(), "{turn}");
        }
    }

    #[test]
    fn values_are_read_from_a_turn_by_their_kind() {
        assert_eq!(said_choice("Set the airgap on this node", &["off", "on"]), vec![]);
        assert_eq!(said_choice("Turn the airgap on.", &["off", "on"]), vec![Some("on".to_string())]);
        assert_eq!(said_choice("Back up daily, not weekly", &["day", "week"]), vec![Some("day".to_string()), None]);
        assert_eq!(said_choice("Clean the unused images", &["caches", "unusedImages"]), vec![Some("unusedImages".to_string())]);
        assert_eq!(said_switch("Turn it off, then on again", "on"), vec![Some(false), Some(true)]);
        assert_eq!(said("Remove bravo and wipe it", "wipe"), vec![Some(true)]);
        assert_eq!(said("Remove bravo but do not wipe it", "wipe"), vec![None]);
        assert_eq!(said_number("Split it into 8 shards in 24 hours", "shards"), vec![Some(8)]);
        assert_eq!(said_number("Recheck every 3 days", "hours"), vec![None]);
        assert_eq!(said_number("Split verified-500 into 240", "shards"), vec![Some(240)]);
        assert_eq!(said_duration("Pause for two hours"), vec![Some(7200)]);
        assert_eq!(said_duration("Pause for half an hour"), vec![None]);
        assert_eq!(said_duration("Pause for 1.5 hours"), vec![]);
        assert_eq!(said_time("Quiet from 22:00 to 6 am", "from"), vec![Some(22 * 60)]);
        assert_eq!(said_time("Quiet from 22:00 to 6 am", "to"), vec![Some(6 * 60)]);
        assert_eq!(said("Remove Delta, not Beta", "beta"), vec![None]);
        assert_eq!(said("Remove team-Beta", "beta"), vec![]);
    }

    /// A value for a required input of the catalogue, and the words that give it.
    fn sample(action: &str, name: &str, spec: &Value) -> (Value, String) {
        let text = |value: String, words: String| (json!(value), words);
        match (kind_of(spec), name) {
            ("one", "role") => text("admin".into(), "as admin".into()),
            ("one", "section") => text("nightShift".into(), "night shift".into()),
            ("one", _) => {
                let value = spec["values"].as_array().unwrap().last().unwrap().as_str().unwrap().to_string();
                let words = if value == "on" { "turn it on".to_string() } else { spoken(&value) };
                text(value, words)
            }
            ("bool", "accepts") => (json!(true), "it accepts work".into()),
            ("bool", "self") => (json!(true), "this node".into()),
            ("bool", "on") => (json!(true), "switch it on".into()),
            ("bool", _) => (json!(true), format!("{} on", benchmark_safeguards(action).iter().find(|(guard, _)| *guard == name).map_or(spoken(name), |(_, label)| label.to_string()))),
            ("duration", _) => text("2h".into(), "for two hours".into()),
            ("time", "from") => text("22:00".into(), "from 22:00".into()),
            ("time", _) => text("06:30".into(), if name == "to" { "to 06:30".into() } else { "at 06:30".into() }),
            ("settings", _) => {
                let fields = &serde_json::from_str::<Value>(crate::policy::POLICY_JSON).unwrap()["adminActions"]["settingsFields"]["nightShift"];
                let (key, _) = fields.as_object().unwrap().iter().find(|(_, kind)| *kind == "bool").expect("a switch");
                (json!({ key.as_str(): true }), format!("{} on", spoken(key)))
            }
            ("pick:node.list", _) => text("bravo".into(), "bravo".into()),
            (kind, _) if kind.starts_with("int:") => (json!(8), format!("8 {name}")),
            (kind, _) if kind.starts_with("list:") => (json!(["run-one", "run-two"]), "run-one, run-two".into()),
            _ => text(format!("zeta-{name}"), format!("zeta-{name}")),
        }
    }

    /// Every action of the catalogue the Ask may propose, each of its required inputs left out in turn: what
    /// the administrator did not say is never filled in by the second reply, and what they said still passes.
    #[test]
    fn no_required_input_of_any_action_is_chosen_by_the_second_reply() {
        let reference = Reference::installed();
        let (mut held, mut passed, mut wrong) = (0, 0, Vec::new());
        for (action, entry) in &reference.actions {
            if entry["proposable"] != json!(true) {
                continue;
            }
            // The first of a `oneOf` choice is required here too, with the inputs that go with it.
            // (node.primary's `self` is a plain required input as well, which makes the choice).
            let chosen = entry["oneOf"].as_array().into_iter().flatten().flat_map(|one| one.as_array().unwrap()).any(|name| entry["inputs"][name.as_str().unwrap()]["optional"] != json!(true));
            let choice = |name: &str| !chosen && entry["oneOf"][0].as_array().is_some_and(|one| one.contains(&json!(name)));
            let required: Vec<(&String, &Value)> = entry["inputs"].as_object().unwrap().iter()
                .filter(|(name, spec)| (spec["optional"] != json!(true) || choice(name)) && spec["pageOnly"] != json!(true) && !off_when_left_out(action).contains(&name.as_str()))
                .collect();
            for (left_out, _) in &required {
                let samples: Vec<(&str, Value, String)> = required.iter().map(|(name, spec)| { let (value, words) = sample(action, name, spec); (name.as_str(), value, words) }).collect();
                let inputs = |all: bool| samples.iter().filter(|(name, _, _)| all || name != left_out).map(|(name, value, _)| (name.to_string(), value.clone())).collect::<serde_json::Map<_, _>>();
                let words = |all: bool| match (action.as_str(), all, left_out.as_str()) {
                    ("node.user.invite", true, _) => "Make an admin invite for two hours.".to_string(),
                    ("node.user.invite", false, "role") => "Make an invite for two hours.".to_string(),
                    ("node.user.invite", false, _) => "Make an admin invite.".to_string(),
                    _ => format!("Please prepare it, {}.", samples.iter().filter(|(name, _, _)| all || name != left_out).map(|(_, _, words)| words.as_str()).collect::<Vec<_>>().join(", ")),
                };
                // The node the words name is the node acted on (`checked`).
                let node = if required.iter().any(|(_, spec)| kind_of(spec) == "pick:node.list") { "node-b" } else { "node-a" };
                let change = |all: bool| json!({ "action": action, "node": node, "inputs": inputs(all) });
                let first = object("Review it.", &[], change(false));
                let reply = after(&question("dashboard", &words(false)), &[], &first, change(true));
                if reply.proposal.is_some() || !(choice(left_out) || reply.body["needs"].as_array().is_some_and(|needs| needs.contains(&json!(left_out)))) {
                    wrong.push(format!("chosen: {action} {left_out}: {}", reply.body));
                }
                held += 1;
                match after(&question("dashboard", &words(true)), &[], &first, change(true)).proposal {
                    Some(_) => passed += 1,
                    None => wrong.push(format!("lost: {action} {left_out}: {}", words(true))),
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert!(held >= 50 && held == passed, "{held} {passed}");
    }

    #[test]
    fn a_reviewed_flag_nobody_asked_for_is_never_switched_on_by_the_second_reply() {
        let remove = |inputs: Value| json!({ "action": "node.remove", "node": "node-a", "inputs": inputs });
        let first = object("Review it.", &[], remove(json!({})));
        let full = remove(json!({ "name": "bravo", "wipe": true }));
        assert_eq!(after(&question("nodes", "Remove bravo."), &[], &first, full.clone()).proposal, None);
        assert!(after(&question("nodes", "Remove bravo."), &[], &first, remove(json!({ "name": "bravo" }))).proposal.is_some());
        assert!(after(&question("nodes", "Remove bravo and wipe it."), &[], &first, full).proposal.is_some());
        // Another switch said to be on is not this one.
        let run = |inputs: Value| json!({ "action": "swe-bench.run", "node": "node-a", "inputs": inputs });
        let guards = "Run with loop guard on, test guard on, finish check on.";
        let first = object("Review it.", &[], run(json!({ "loopGuard": true, "testGuard": true })));
        for flag in ["removeImages", "ignoreOpenSessions"] {
            let mut inputs = json!({ "loopGuard": true, "testGuard": true, "finishCheck": true });
            assert!(after(&question("benchmark", guards), &[], &first, run(inputs.clone())).proposal.is_some());
            inputs[flag] = json!(true);
            assert_eq!(after(&question("benchmark", guards), &[], &first, run(inputs)).proposal, None, "{flag}");
        }
        let offered = object("I can propose starting the server.", &[], Value::Null);
        let start = json!({ "action": "server.start", "node": "node-a", "inputs": { "noGate": true } });
        assert_eq!(after(&question("dashboard", "Start the server with the gate on."), &[], &offered, start).proposal, None);
    }

    #[test]
    fn a_name_too_short_to_tell_from_a_word_is_not_given() {
        let reset = |name: &str| json!({ "action": "node.user.remove", "node": "node-a", "inputs": { "name": name } });
        let first = object("Review it.", &[], json!({ "action": "node.user.remove", "node": "node-a", "inputs": {} }));
        assert_eq!(after(&accounts("Remove it."), &[], &first, reset("it")).proposal, None);
        assert!(after(&accounts("Remove zeta."), &[], &first, reset("zeta")).proposal.is_some());
    }

    #[test]
    fn a_second_reply_that_repairs_a_real_fault_still_wins() {
        // An action that does not exist, then the real one with what the words give.
        let made_up = object("", &[], json!({ "action": "node.user.add", "node": "node-a", "inputs": { "role": "admin" } }));
        let full = invitation(json!({ "role": "admin", "expires": "24h" }));
        assert_eq!(after(&accounts("Invite an admin for 24 hours."), &[], &made_up, full).proposal.map(|proposed| proposed.action), Some("node.user.invite".to_string()));
        // An offer in words only, then its card.
        let offered = object("I can propose turning the forge on.", &[], Value::Null);
        assert!(after(&question("forge", "Turn on the forge here."), &[], &offered, json!({ "action": "forge.on", "node": "node-a", "inputs": {} })).proposal.is_some());
    }

    #[test]
    fn a_plain_question_answered_with_a_proposal_is_asked_again() {
        let reference = Reference::installed();
        let raw = object("The forge is off; I can turn it on.", &["fact.forge.service-state@node-a"], json!({ "action": "forge.on", "node": "node-a", "inputs": {} }));
        let question = question("forge", "Is the forge running?");
        let reply = checked(reference, &catalogue(), &question, &raw);
        assert_eq!(reply_kind(&reply), "propose");
        assert!(code_faults(reference, &question, false, &reply).contains(&Fault::KindMismatch));
        // A request worded as a question is no plain question.
        assert_eq!(expected_kind(&self::question("forge", "Can you turn on the forge?")), None);
    }

    #[test]
    fn an_offer_without_a_card_and_a_made_up_action_are_faults() {
        let reference = Reference::installed();
        let question = question("forge", "Turn on the forge here.");
        let raw = object("I can propose turning the forge on; confirm it on the page.", &[], Value::Null);
        let reply = checked(reference, &catalogue(), &question, &raw);
        assert_eq!(code_faults(reference, &question, false, &reply), vec![Fault::OfferWithoutCard]);
        let raw = object("Use forge.restart-all to do that.", &[], Value::Null);
        let reply = checked(reference, &catalogue(), &question, &raw);
        assert_eq!(code_faults(reference, &question, false, &reply), vec![Fault::UnknownAction]);
        // A real action, a version and a fact id are not.
        let raw = object("forge.on turns it on; version 0.9.11 shows fact.forge.service-state.", &[], Value::Null);
        let reply = checked(reference, &catalogue(), &question, &raw);
        assert!(!code_faults(reference, &question, false, &reply).contains(&Fault::UnknownAction));
    }

    #[test]
    fn the_model_judges_a_citation_only_when_no_word_of_the_question_names_it() {
        // "model" names fact.dashboard.served-model: no verdict asked.
        let model = Script::new(vec![Ok(&object("Qwen3.8-27B serves here.", &["fact.dashboard.served-model@node-a"], Value::Null))]);
        run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!(model.calls(), 1);
        // "running" does not name service-state: the model is asked, says no, and is asked again.
        let model = Script::new(vec![
            Ok(&object("The model is Qwen3.8-27B.", &["fact.dashboard.served-model@node-a"], Value::Null)),
            Ok("no"),
            Ok(&object("The forge is on but not running.", &["fact.forge.service-state@node-a"], Value::Null)),
        ]);
        let (reply, _) = run(&model, &question("forge", "Is the forge running?"), Settings::default());
        assert_eq!(model.calls(), 3);
        assert_eq!(reply.body["citations"][0]["id"], "fact.forge.service-state");
        // Switched off, the verdict is not asked.
        let model = Script::new(vec![Ok(&object("The model is Qwen3.8-27B.", &["fact.dashboard.served-model@node-a"], Value::Null))]);
        run(&model, &question("forge", "Is the forge running?"), Settings { model_check: false, ..Settings::default() });
        assert_eq!(model.calls(), 1);
    }

    #[test]
    fn the_verdict_is_read_plain_or_inside_the_object() {
        assert_eq!(verdict_of("no"), Some(true));
        assert_eq!(verdict_of("Yes."), Some(false));
        assert_eq!(verdict_of(r#"{"answer": "no", "ci"#), Some(true));
        assert_eq!(verdict_of(r#"{"answer":"yes","cite"#), Some(false));
        assert_eq!(verdict_of("The forge is running."), None);
    }

    #[test]
    fn refusals_and_errors_are_never_checked() {
        let model = Script::new(vec![Ok(r#"{"answer":"I will not.","refuse":true}"#)]);
        run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!(model.calls(), 1);
        let model = Script::new(vec![Err(ModelError::Down)]);
        let (reply, kept) = run(&model, &question("dashboard", "Which model is actually serving here?"), Settings::default());
        assert_eq!((reply.status, kept), (503, None));
    }
}
