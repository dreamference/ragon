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

/// Whether every object a second proposal names (a group, node or account, an input of a `pick:` kind) is
/// one the first proposal already named, or one the administrator gave: in their words (a short group name
/// the node lists in full counts, as `snapped_names` reads it), the selected row, or the node in view. A
/// second ask never chooses the object of a change the administrator did not name.
fn objects_named(reference: &Reference, question: &Question, first: Option<&Proposed>, second: &Proposed) -> bool {
    let Some(declared) = reference.actions.get(&second.action).and_then(|entry| entry.get("inputs")).and_then(Value::as_object) else { return false };
    let words: Vec<String> = question.words.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|word| word.len() >= 3).map(str::to_string).collect();
    let given = |value: &str| {
        let lowered = value.to_lowercase();
        mentions(&question.words, value)
            || question.row.as_ref().is_some_and(|row| row.id == value)
            || question.fleet.iter().any(|node| node.id == question.node && (node.id == value || node.name == value))
            || words.iter().any(|word| lowered.strip_suffix(word.as_str()).is_some_and(|rest| rest.ends_with(['-', '_', ' ', '.', '/', ':'])))
    };
    declared.iter().filter(|(_, spec)| spec.get("kind").and_then(Value::as_str).is_some_and(|kind| kind.starts_with("pick:"))).all(|(name, _)| {
        let Some(value) = second.inputs.get(name).and_then(Value::as_str) else { return true };
        let same = first.is_some_and(|first| first.action == second.action && first.inputs.get(name).and_then(Value::as_str) == Some(value));
        same || given(value)
    })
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
    if second.proposal.is_some() || again.is_some() { same_change && (second.proposal.is_some() || !asked) } else { !asked }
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
        Ok((second, _)) if second.proposal.as_ref().is_some_and(|proposed| !objects_named(reference, question, first.proposal.as_ref(), proposed)) => (None, faults.clone(), "second named another object"),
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
