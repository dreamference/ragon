//! The second pass on every Ask reply (owner ruling 12-19): before a reply is shown, the box checks it
//! once against the rules it can test and, when it fails, asks the model once more with the faults named.
//! The better of the two replies is shown (the first on a tie), with the reason in the node's log. The
//! second reply never supplies an input of a change: where one was missing, the administrator is asked.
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
    /// Whether a proposal becomes a review card (`ask::ACTING_ENV`), so that its inputs matter.
    pub acting: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { enabled: true, model_check: true, budget: CHECK_BUDGET, acting: true }
    }
}

impl Settings {
    /// The switches of `[ask]` in the configuration's text; what it does not say keeps its default, and
    /// an unreadable file is the defaults.
    pub fn parse(text: &str) -> Settings {
        let table = toml::from_str::<toml::Table>(text).ok();
        let flag = |name: &str, default: bool| table.as_ref().and_then(|table| table.get("ask")?.get(name)?.as_bool()).unwrap_or(default);
        Settings { enabled: flag("self_check", true), model_check: flag("self_check_model", true), ..Settings::default() }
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
            Fault::OfferWithoutCard => "Your answer offers a change to confirm but `propose` is empty, so no review card is shown: either put the change in `propose` (a proposable action with its inputs) or do not speak of a proposal. Ask only for inputs the administrator has not already stated in this conversation.",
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

/// Whether the second reply may take the place of the first at all; decided from the two replies, never from
/// a reading of the model's words. When a required input is missing, the question for it stays with the
/// first reply or is generated by the box. A plain question can still get an answer. A first reply that was
/// a whole proposal is replaced only by the same one, on the same node with the same inputs.
fn may_replace(question: &Question, first: &Reply, second: &Reply, second_raw: &str) -> bool {
    let asked = first.body.get("clarify").is_some();
    if lacks_an_input(first) {
        let proposes = second.proposal.is_some() || model_object(second_raw).get("propose").is_some_and(Value::is_object);
        return !asked && !proposes && second.body.get("clarify").is_none() && expected_kind(question) == Some("answer");
    }
    second.proposal.is_none() || (!asked && (first.proposal.is_none() || first.proposal == second.proposal))
}

/// The required inputs a reply's proposal left out.
fn needs(reply: &Reply) -> Vec<String> {
    reply.body.get("needs").and_then(|needs| serde_json::from_value(needs.clone()).ok()).unwrap_or_default()
}

fn lacks_an_input(reply: &Reply) -> bool {
    !needs(reply).is_empty()
}

/// The change a second reply proposes where the first had no card, with the inputs to ask for: those it still
/// lacks, else those it brings, which are the model's own choice as far as the box can tell. A reviewed flag
/// left off (`off_when_left_out`) is no choice, and the held review offered again (`reissued_from`: that
/// review's own inputs) is a card the administrator already has.
fn to_ask_for(second: &Reply, second_raw: &str) -> Option<(String, Vec<String>)> {
    if lacks_an_input(second) {
        return Some((proposed_action(second_raw), needs(second)));
    }
    let proposed = second.proposal.as_ref().filter(|_| second.reissued_from.is_none())?;
    let left_off = |name: &str, value: &Value| value == &Value::Bool(false) && off_when_left_out(&proposed.action).contains(&name);
    let brought: Vec<String> = proposed.inputs.as_object()?.iter().filter(|(name, value)| !left_off(name, value)).map(|(name, _)| name.clone()).collect();
    (!brought.is_empty()).then(|| (proposed.action.clone(), brought))
}

/// Split a request at clause boundaries outside quoted values.
fn input_separators<'a>(words: &'a str, action: &'a str) -> impl Iterator<Item = regex::Match<'a>> {
    static SEPARATOR: OnceLock<regex::Regex> = OnceLock::new();
    let separator = SEPARATOR.get_or_init(|| regex::Regex::new(r#"(?i)"[^"]*"|, | with | and | to | (?:in|for) (?:the )?group |$"#).expect("input separators"));
    separator.find_iter(words).filter(move |part| {
        let part = part.as_str();
        !part.starts_with('"') && (action == "node.user.invite" || group_separator(part).is_none())
    })
}

fn group_separator(separator: &str) -> Option<usize> {
    let offset = separator.len().checked_sub("group ".len())?;
    separator.get(offset..).filter(|suffix| suffix.eq_ignore_ascii_case("group ")).map(|_| offset)
}

fn strip_word<'a>(words: &'a str, word: &str) -> Option<&'a str> {
    let end = words.find(char::is_whitespace).unwrap_or(words.len());
    words[..end].eq_ignore_ascii_case(word).then(|| words[end..].trim_start())
}

/// Match the action verb before reading its direct object, so a group in a different
/// clause or a command for a different action does not supply the target.
fn command_tail<'a>(request: &'a str, action: &str) -> Option<&'a str> {
    let request = strip_word(request, "please").unwrap_or(request);
    let verb = action.rsplit('.').next()?;
    strip_word(request, verb).or_else(|| match verb {
        "remove" => strip_word(request, "delete"),
        "limits" => strip_word(request, "set"),
        _ => None,
    })
}

/// The word for what an action's `name` names: the user of `node.user.remove`, the node of `node.remove`.
fn input_noun<'a>(action: &'a str, name: &str) -> Option<&'a str> {
    let (subject, _) = action.rsplit_once('.').filter(|_| name == "name")?;
    subject.strip_prefix("node.").unwrap_or(subject).split('.').next()
}

fn has_input(words: &str, action: &str, name: &str, value: &Value) -> bool {
    if name == "validate" && !benchmark_safeguards(action).is_empty() {
        // A standalone setting answers only an action-bound question in history. Here the
        // administrator must name the benchmark operation in the request itself.
        let words = words.trim().to_ascii_lowercase();
        let words = words.strip_prefix("please ").unwrap_or(&words);
        let Some(boundary) = input_separators(words, action).next() else { return false };
        let request = words[..boundary.start()].trim();
        let Some((verb, target)) = request.strip_prefix("set up ").map(|target| ("set up", target))
            .or_else(|| request.split_once(' ')) else { return false };
        let target = strip_word(target, "the").unwrap_or(target);
        let applies = match target {
            "benchmark" | "swe-bench" => verb == "prepare" || (verb == "set up" && action == "swe-bench.setup"),
            "images" | "benchmark images" | "swe-bench images" => matches!(verb, "build" | "prepare") && action == "swe-bench.build-images",
            _ => false,
        };
        // Require a setting in this command. A later sentence might name a different operation.
        let settings = words[boundary.end()..].split('.').next().unwrap_or_default();
        let explicit = settings.split([',', ';']).flat_map(|part| part.split(" and "))
            .any(|part| safeguard_setting(part.trim(), "validation").is_some());
        return applies && explicit && value.as_bool().is_some_and(|on| named_safeguard(words, "validation") == Some(on));
    }
    let literal = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    if literal.is_empty() {
        return false;
    }
    let matches_value = |given: &str| {
        let given = given.trim().trim_end_matches(['.', '!']);
        given == literal || given.strip_prefix('"').and_then(|given| given.strip_suffix('"')) == Some(literal.as_str())
    };
    let mut boundaries = input_separators(words, action);
    let Some(mut boundary) = boundaries.next() else { return false };
    let request = words[..boundary.start()].trim();
    let label = spoken(name);
    if let Some(tail) = command_tail(request, action) {
        let target = strip_word(tail, "the").unwrap_or(tail);
        if strip_word(target, input_noun(action, name).unwrap_or(&label)).is_some_and(matches_value) {
            return true;
        }
        if name == "for" && action == "night.pause"
            && strip_word(target, "night").and_then(|tail| strip_word(tail, "shift"))
                .and_then(|tail| strip_word(tail, "for")).is_some_and(matches_value)
        {
            return true;
        }
    }

    // An unbound request such as "prepare it" does not name a change for the labelled fields.
    static UNBOUND: OnceLock<regex::Regex> = OnceLock::new();
    let unbound = UNBOUND.get_or_init(|| regex::Regex::new(r"(?i)^(?:please\s+)?\w+\s+it\b").expect("unbound request"));
    if unbound.is_match(request) {
        return false;
    }
    boundaries.any(|end| {
        let start = group_separator(boundary.as_str()).map_or(boundary.end(), |offset| boundary.start() + offset);
        boundary = end;
        let clause = words[start..end.start()].trim();
        clause.get(..label.len()).filter(|given| given.eq_ignore_ascii_case(&label))
            .and_then(|_| clause[label.len()..].strip_prefix([' ', '=', ':'])).is_some_and(matches_value)
    })
}

fn invite_request(words: &str) -> &str {
    // The duration parser expects the request itself, separate from labelled optional fields.
    input_separators(words, "node.user.invite").find(|part| {
        group_separator(part.as_str()).is_some() || ["group", "note"].iter().any(|label| {
            strip_word(words[part.end()..].trim_start(), label).is_some()
        })
    }).map_or(words, |part| &words[..part.start()])
}

fn invite_command() -> &'static regex::Regex {
    static INVITE: OnceLock<regex::Regex> = OnceLock::new();
    INVITE.get_or_init(|| regex::Regex::new(
        r"(?i)^(?:please\s+)?(?:(?:create|make|send|generate)\s+(?:an?\s+)?(?:(user|admin)\s+)?invit(?:e|ation)|invite\s+(?:an?\s+)?(?:(user|admin)|someone|person))\b"
    ).expect("invitation request"))
}

fn confirms_change(words: &str, action: &str) -> bool {
    let words = words.strip_prefix("yes, ").or_else(|| words.strip_prefix("yes ")).unwrap_or(words);
    matches!(words, "yes" | "please" | "go ahead")
        || command_tail(words, action) == Some("it")
        || (action == "node.user.invite" && matches!(words,
            "use that invite" | "use that invitation" | "create that invite" | "create that invitation"
            | "go ahead with that invite" | "go ahead with that invitation"
            | "create it" | "make it" | "send it" | "generate it"))
}

fn invite_role(request: &str) -> Option<&str> {
    if normal_words(request).split_whitespace().any(|word| matches!(word, "not" | "instead" | "except" | "or")) {
        return None;
    }
    let captures = invite_command().captures(request)?;
    captures.get(1).or_else(|| captures.get(2)).map(|role| role.as_str())
}

fn matches_role(role: &str, inputs: &Value) -> bool {
    inputs.get("role").is_none_or(|value| value.as_str().is_some_and(|given| given.eq_ignore_ascii_case(role)))
}

fn matches_length(seconds: u64, inputs: &Value) -> bool {
    inputs.get("expires").is_none_or(|given| given.as_str().and_then(crate::policy::duration_seconds) == Some(seconds))
}

fn already_stated(request: &str, action: &str, name: &str, inputs: &Value) -> bool {
    if action == "node.user.invite" {
        let invite = invite_request(request);
        if name == "expires" && invite_length(invite).is_some_and(|seconds| matches_length(seconds, inputs)) {
            return true;
        }
        if name == "role" && invite_role(invite).is_some_and(|role| matches_role(role, inputs)) {
            return true;
        }
    }
    inputs.get(name).is_some_and(|value| has_input(request, action, name, value))
}

fn is_invite_request(request: &str) -> bool {
    let request = invite_request(request);
    invite_command().is_match(request) || invite_length(request).is_some()
}

/// Recognise short answers only after the box's own question for that input. Its duration
/// question also asks for a full restatement, which can omit fields from the first request.
fn answered_invite_input(words: &str, request: &str, kept: &str, inputs: &Value) -> Option<&'static str> {
    let kept = model_object(kept);
    let ask = kept.get("ask").and_then(Value::as_str);
    let asked_for = |name: &str| ask == question_for("node.user.invite", &[name.to_string()]).as_deref();
    let words = invite_request(words);
    let short = normal_words(words);
    let short = short.strip_suffix(" please").unwrap_or(&short).trim_end_matches(',');
    if asked_for("expires") {
        let earlier_role = invite_role(invite_request(request));
        let current_role = invite_role(words);
        if earlier_role.zip(current_role).is_some_and(|(earlier, current)| !earlier.eq_ignore_ascii_case(current)) {
            return None;
        }
        let length = invite_length(words).or_else(|| spoken_length(short))?;
        return matches_length(length, inputs).then_some("expires");
    }
    if asked_for("role") {
        let role = ["an ", "a ", "the "].iter().find_map(|article| short.strip_prefix(article)).unwrap_or(short);
        let role = role.strip_suffix(" role").unwrap_or(role);
        if matches!(role, "user" | "admin") && matches_role(role, inputs) {
            return Some("role");
        }
    }
    None
}

/// A length said on its own, "one hour" or "for 2h", in seconds.
fn spoken_length(words: &str) -> Option<u64> {
    invite_length(&format!("Create an invitation for {}", strip_word(words, "for").unwrap_or(words)))
}

/// Whether `given`, the administrator's whole answer for one input, is the retry's `value` for it.
fn gives_value(given: &str, value: &Value, spec: &Value) -> bool {
    let said = given.trim();
    let given = said.trim_end_matches(['.', '!']);
    let given = given.strip_prefix('"').and_then(|given| given.strip_suffix('"')).unwrap_or(given);
    let kind = spec["kind"].as_str().unwrap_or_default();
    match value {
        Value::String(value) => !value.is_empty() && (given == value || said == value
            || (kind == "one" && given.eq_ignore_ascii_case(value))
            || (kind.starts_with("duration") && crate::policy::duration_seconds(value).is_some_and(|length| spoken_length(given) == Some(length)))),
        Value::Bool(on) => (if *on { ["on", "enabled", "true"] } else { ["off", "disabled", "false"] }).iter().any(|word| given.eq_ignore_ascii_case(word)),
        Value::Array(values) => {
            let mut said: Vec<&str> = given.split(", ").flat_map(|part| part.split(" and ")).map(|part| strip_word(part, "and").unwrap_or(part).trim()).collect();
            let mut values: Vec<&str> = values.iter().filter_map(Value::as_str).collect();
            said.sort_unstable();
            values.sort_unstable();
            !values.is_empty() && said == values
        }
        Value::Number(value) => given == value.to_string(),
        _ => false,
    }
}

/// The inputs the box's own question `ask` names, when it is a question about `action`.
fn asked_inputs(reference: &Reference, action: &str, ask: &str) -> Vec<String> {
    let guards: Vec<String> = benchmark_safeguards(action).iter().filter(|(_, label)| ask.contains(label)).map(|(name, _)| name.to_string()).collect();
    if !guards.is_empty() && question_for(action, &guards).as_deref() == Some(ask) {
        return guards;
    }
    let end = format!("{ASK_CHANGE}{}.", change_words(reference, action));
    let Some(labels) = ask.strip_prefix(ASK_INPUTS).and_then(|rest| rest.strip_suffix(end.as_str())) else { return Vec::new() };
    let labels: Vec<&str> = labels.split(", ").collect();
    let declared = reference.actions.get(action).and_then(|entry| entry["inputs"].as_object());
    declared.into_iter().flatten().map(|(name, _)| name).filter(|name| labels.contains(&input_label(action, name).as_str())).cloned().collect()
}

/// The inputs `words` give in answer to the box's own question `kept` about this change: the value alone
/// where one input was asked for, or each value after its field name or the action's noun. A value the
/// retry does not bring, or any clause that is no such answer, gives nothing.
fn answered_inputs(reference: &Reference, words: &str, kept: &str, action: &str, inputs: &Value) -> Vec<String> {
    static CLAUSE: OnceLock<regex::Regex> = OnceLock::new();
    static PLEASE: OnceLock<regex::Regex> = OnceLock::new();
    let kept = model_object(kept);
    let asked = asked_inputs(reference, action, kept.get("ask").and_then(Value::as_str).unwrap_or_default());
    let please = PLEASE.get_or_init(|| regex::Regex::new(r"(?i),? please[.!]?$").expect("a polite ending"));
    let words = please.replace(words.trim(), "");
    let matches = |name: &str, given: &str| inputs.get(name).is_some_and(|value| gives_value(given, value, &reference.actions[action]["inputs"][name]));
    let labelled = |clause: &str, name: &str| -> Option<String> {
        let clause = strip_word(clause, "the").unwrap_or(clause);
        let label = input_label(action, name);
        [Some(label.as_str()), input_noun(action, name)].into_iter().flatten().find_map(|word| {
            let rest = clause.get(..word.len()).filter(|given| given.eq_ignore_ascii_case(word)).map(|_| &clause[word.len()..])?;
            let given = rest.strip_prefix([' ', '=', ':'])?.trim_start();
            Some(strip_word(given, "is").unwrap_or(given).to_string())
        })
    };
    let is_validation = |name: &str| name == "validate" && !benchmark_safeguards(action).is_empty();
    let answer = |clause: &str, name: &str| -> Option<bool> {
        if is_validation(name) {
            let on = safeguard_setting(&clause.trim_end_matches('.').to_ascii_lowercase(), "validation")?;
            return Some(inputs[name].as_bool() == Some(on));
        }
        labelled(clause, name).map(|given| matches(name, &given))
    };
    if let [name] = asked.as_slice()
        && ((!is_validation(name) && matches(name, &words)) || answer(&words, name) == Some(true))
    {
        return asked;
    }
    let clause = CLAUSE.get_or_init(|| regex::Regex::new(r#""[^"]*"|, and |, | and |; |\n|$"#).expect("answer clauses"));
    let (mut given, mut other, mut start) = (Vec::new(), Vec::new(), 0);
    for end in clause.find_iter(&words).filter(|part| !part.as_str().starts_with('"')) {
        let part = words[start..end.start()].trim();
        start = end.end();
        let Some((name, agrees)) = asked.iter().find_map(|name| answer(part, name).map(|agrees| (name, agrees))) else { return Vec::new() };
        if agrees { given.push(name.clone()) } else { other.push(name.clone()) }
    }
    given.retain(|name| !other.contains(name));
    given
}

/// Walk the contiguous follow-up chain for this change. Its only effect is to narrow
/// the question. The retry still cannot prepare a review or pick its inputs.
fn keep_unstated(reference: &Reference, names: &mut Vec<String>, words: &str, history: &[(String, String)], action: &str, inputs: &Value) {
    let mut current = words;
    names.retain(|name| !already_stated(current, action, name, inputs));
    for (request, kept) in history.iter().rev() {
        if names.is_empty() {
            break;
        }
        let invite = action == "node.user.invite";
        let mut answered = answered_inputs(reference, current, kept, action, inputs);
        answered.extend(invite.then(|| answered_invite_input(current, request, kept, inputs)).flatten().map(str::to_string));
        if !answered.is_empty() {
            names.retain(|name| !answered.contains(name));
        } else if !confirms_change(&normal_words(current), action) {
            break;
        }
        if (invite && is_invite_request(request)) || command_tail(request.trim(), action).is_some() {
            names.retain(|name| !already_stated(request, action, name, inputs));
        }
        current = request;
    }
}

/// The action of the proposal in what the model wrote.
fn proposed_action(raw: &str) -> String {
    model_object(raw).get("propose").map_or_else(String::new, |propose| field(propose, "action").to_string())
}

/// The fixed words of the box's question for the inputs of a change, before the inputs and before the change.
const ASK_INPUTS: &str = "Nothing is filled in for you. State each of these for the change: ";
const ASK_CHANGE: &str = ". The change: ";

/// An input as the box's question names it.
fn input_label(action: &str, name: &str) -> String {
    benchmark_safeguards(action).iter().find(|(id, _)| *id == name).map_or_else(|| spoken(name), |(_, label)| label.to_string())
}

/// The change in the catalogue's words; an action without help is named by its id, so that the question
/// always says which change it is about.
fn change_words(reference: &Reference, action: &str) -> String {
    let help = reference.actions.get(action).and_then(|entry| entry.get("help")).and_then(Value::as_str).unwrap_or_default().trim_end_matches('.');
    if help.is_empty() { action.replace(['.', '-'], " ") } else { help.to_string() }
}

/// The first reply as the box's own question for `names`, the inputs of `action`: fixed words and the
/// catalogue's names, never a value or a text of the model.
fn asking_for(reference: &Reference, first: &Reply, action: &str, names: &[String]) -> Reply {
    let safeguards = benchmark_safeguards(action);
    let text = question_for(action, names).filter(|_| names.iter().all(|name| action == "node.user.invite" || safeguards.iter().any(|(id, _)| id == name))).unwrap_or_else(|| {
        let labels: Vec<String> = names.iter().map(|name| input_label(action, name)).collect();
        format!("{ASK_INPUTS}{}{ASK_CHANGE}{}.", labels.join(", "), change_words(reference, action))
    });
    let mut reply = Reply { proposal: None, reissued_from: None, ..first.clone() };
    reply.body["summary"] = json!(text);
    reply.body["clarify"] = json!(text);
    reply.body["needs"] = json!(names);
    reply
}

/// An identifier as it is said: "rotatedLogs" is "rotated logs".
fn spoken(id: &str) -> String {
    id.chars().flat_map(|c| if c.is_uppercase() { vec![' ', c.to_ascii_lowercase()] } else { vec![c] }).collect()
}

/// Answers one question that passed `screen` with `ask::answer`, then makes the second pass on the reply.
/// What the history keeps is that of the reply shown, never the attempt the pass set aside.
pub async fn answer(model: &dyn Model, reference: &Reference, catalogue: &AdminCatalogue, question: &Question, history: &[(String, String)], settings: Settings) -> (Reply, Option<String>) {
    let (first, kept, first_raw) = answer_with_raw(model, reference, catalogue, question, history).await;
    if !settings.acting
        && question.pending.is_none()
        && confirms_by_words(&question.words)
        && (first.body.get("clarify").is_some() || lacks_an_input(&first))
    {
        let reply = checked(
            reference,
            catalogue,
            question,
            r#"{"answer":"There is no review to confirm. Ask can show you where to make the change.","refuse":true}"#,
        );
        let kept = Some(history_turn(&reply));
        return (reply, kept);
    }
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
        Ok((second, raw)) if !may_replace(question, &first, &second, &raw) => (None, faults.clone(), "second supplied an input or left the first change"),
        Ok((second, raw)) => {
            let dropped = dropped_proposal(&raw, &second);
            let mut after = code_faults(reference, question, dropped, &second);
            // The model's verdict is not asked twice: the same citation keeps it.
            if faults.contains(&Fault::FactOffTopic) && cited_ids(&second) == cited_ids(&first) && reply_kind(&second) == "answer" {
                after.push(Fault::FactOffTopic);
            }
            // In advisor mode no value of a proposal is shown or kept, only the page where the change is made.
            let ask_for = if settings.acting && first.proposal.is_none() && !lacks_an_input(&first) { to_ask_for(&second, &raw) } else { None };
            match ask_for {
                Some(_) if expected_kind(question) == Some("answer") => (None, faults.clone(), "second proposed a change for a question"),
                Some((action, mut names)) => {
                    if faults.contains(&Fault::OfferWithoutCard) {
                        let proposal = model_object(&raw);
                        let inputs = &proposal["propose"]["inputs"];
                        // Validation may have stripped a value from the retry. Include its other
                        // declared choices as well as the missing fields before narrowing the question.
                        if lacks_an_input(&second)
                            && let Some(declared) = reference.actions.get(&action).and_then(|entry| entry["inputs"].as_object())
                            && let Some(given) = inputs.as_object()
                        {
                            for (name, value) in given {
                                let permitted = declared.get(name).is_some_and(|spec| spec["pageOnly"] != json!(true));
                                let default_off = *value == json!(false) && off_when_left_out(&action).contains(&name.as_str());
                                if permitted && !default_off && !names.contains(name) {
                                    names.push(name.clone());
                                }
                            }
                        }
                        keep_unstated(reference, &mut names, &question.words, history, &action, inputs);
                    }
                    let shown = if names.is_empty() {
                        // The retry cannot prepare a review with inputs the first reply did not
                        // carry. Give an honest result without asking for the same values again.
                        let mut shown = first.clone();
                        shown.body["summary"] = json!("No review was prepared. Use the corresponding form in Admin to make the change.");
                        shown
                    } else {
                        asking_for(reference, &first, &action, &names)
                    };
                    let keep = Some(history_turn(&shown));
                    (Some((shown, keep)), Vec::new(), "handled the inputs of the second")
                }
                None if after.len() < faults.len() => {
                    let keep = (!dropped).then(|| history_turn(&second));
                    (Some((second, keep)), after, "second fixed more")
                }
                None => (None, faults.clone(), "second no better"),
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
    chosen.unwrap_or_else(|| {
        // A first reply that lacks an input and asks for none is no use without the question; the answer to a
        // plain question is.
        if !lacks_an_input(&first) || first.body.get("clarify").is_some() || expected_kind(question) == Some("answer") {
            return (first, kept);
        }
        let asks = asking_for(reference, &first, &proposed_action(&first_raw), &needs(&first));
        let keep = Some(history_turn(&asks));
        (asks, keep)
    })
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

    #[tokio::test]
    async fn advisor_bare_confirmation_replaces_invite_clarification_without_retrying() {
        let reference = Reference::installed();
        let catalogue = catalogue();
        let confirmation = question("accounts", "Yes, do it.");
        let previous = advised(reference, "node-a", "node.user.invite");
        let history = [("Make a regular invite good for a day.".into(), history_turn(&previous))];

        for first in [
            r#"{"answer":"I can create an invite.","propose":{"action":"node.user.invite","node":"node-a","inputs":{"role":"user","expires":"24h"}}}"#,
            r#"{"ask":"How long should the invitation stay open?"}"#,
        ] {
            let model = Script::new(vec![Ok(first)]);
            let settings = Settings { acting: false, ..Settings::default() };
            let (reply, kept) = answer_in_mode(&model, reference, &catalogue, &confirmation, &history, settings).await;
            assert_eq!(model.calls(), 1);
            assert_eq!(reply.body["refused"], true);
            assert!(reply.body.get("clarify").is_none());
            assert!(reply.body.get("needs").is_none());
            assert!(reply.body["review"].is_null());
            assert!(reply.proposal.is_none());
            assert_eq!(serde_json::from_str::<Value>(&kept.unwrap()).unwrap()["refuse"], true);
        }
    }

    #[tokio::test]
    async fn invite_questions_still_pass_through_in_acting_mode_and_on_incomplete_advice() {
        let reference = Reference::installed();
        let catalogue = catalogue();
        for (acting, words) in [(true, "Yes, do it."), (false, "Make a regular invite.")] {
            let model = Script::new(vec![Ok(r#"{"ask":"How long should the invitation stay open?"}"#)]);
            let settings = Settings { acting, model_check: false, ..Settings::default() };
            let (reply, _) = answer_in_mode(&model, reference, &catalogue, &question("accounts", words), &[], settings).await;
            assert_eq!(reply.body["clarify"], "How long should the invitation stay open?");
        }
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
        // Not even one the words name: what the first reply proposed is not changed by the second.
        let model = Script::new(vec![Ok(&remove("Bta")), Ok(&remove("team-Beta"))]);
        let (reply, _) = run(&model, &question("accounts", "Remove the group Beta."), Settings::default());
        assert_eq!(reply.proposal.unwrap().inputs["group"], "Bta");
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
    fn the_box_asks_for_the_missing_input_after_an_unrelated_retry() {
        let asked = accounts("Remove the user.");
        let remove = json!({ "action": "node.user.remove", "node": "node-a", "inputs": {} });
        let first = object("Review it.", &[], remove);
        let first_reply = checked(Reference::installed(), &catalogue(), &asked, &first);
        assert_eq!(first_reply.body["needs"], json!(["name"]));
        assert!(first_reply.body.get("clarify").is_none());

        let model = Script::new(vec![Ok(&first), Ok(r#"{"ask":"Which page are you on?"}"#)]);
        let (reply, kept) = run(&model, &asked, Settings::default());
        assert_eq!(model.calls(), 2);
        assert!(reply.body["clarify"].as_str().is_some_and(|text| text.contains("for the change: name.")), "{}", reply.body);
        assert_eq!(reply.body["needs"], json!(["name"]));
        assert!(reply.proposal.is_none());
        let kept: Value = serde_json::from_str(&kept.unwrap()).unwrap();
        assert_eq!(kept["ask"], reply.body["clarify"]);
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

    fn invitation(inputs: Value) -> Value {
        json!({ "action": "node.user.invite", "node": "node-a", "inputs": inputs })
    }

    /// `again` is the second reply to a first that is `first`, in a conversation: the reply shown and what is kept.
    fn after_kept(question: &Question, history: &[(String, String)], first: &str, again: Value) -> (Reply, Option<String>) {
        let model = Script::new(vec![Ok(first), Ok(&object("Review it.", &[], again))]);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let shown = runtime.block_on(answer(&model, Reference::installed(), &catalogue(), question, history, Settings::default()));
        assert_eq!(model.calls(), 2, "{first}");
        shown
    }

    fn after(question: &Question, history: &[(String, String)], first: &str, again: Value) -> Reply {
        after_kept(question, history, first, again).0
    }

    #[test]
    fn the_second_reply_never_supplies_what_the_first_lacked_even_when_the_words_say_it() {
        let full = |role: &str| invitation(json!({ "role": role, "expires": "24h" }));
        // The words name the role or the length; an earlier turn names it; nobody names it: the question stays.
        for (words, first, needs, asks) in [
            ("Invite a user for 24 hours.", json!({ "role": "user" }), "expires", "How long"),
            ("Invite an admin for 24 hours.", json!({ "expires": "24h" }), "role", "user or admin"),
            ("Create an invitation for 24 hours.", json!({ "expires": "24h" }), "role", "user or admin"),
            ("The admin page is open. Create an invitation for 24 hours.", json!({ "role": "admin" }), "expires", "How long"),
        ] {
            let asked = accounts(words);
            let own = json!({ "answer": "", "ask": "Which one?", "propose": invitation(first.clone()) }).to_string();
            for history in [vec![], vec![("Invite an admin.".to_string(), object("", &[], Value::Null))]] {
                for role in ["user", "admin"] {
                    still_asks(&after(&asked, &history, &object("Review it.", &[], invitation(first.clone())), full(role)), json!([needs]), asks);
                    let reply = after(&asked, &history, &own, full(role));
                    assert!(reply.proposal.is_none() && reply.body["clarify"].is_string(), "{words}: {}", reply.body);
                }
            }
        }
    }

    #[test]
    fn the_administrator_s_answer_to_the_question_gives_the_card_in_one_pass() {
        // The offer had no card, the retry brought every input: the question, kept in the history...
        let offered = object("I can propose an invitation.", &[], Value::Null);
        let words = "Invite someone new.";
        let (asked, kept) = after_kept(&accounts(words), &[], &offered, invitation(json!({ "role": "admin", "expires": "24h" })));
        assert!(asked.proposal.is_none() && asked.body["clarify"].is_string(), "{}", asked.body);
        let kept: Value = serde_json::from_str(&kept.expect("the question is kept")).unwrap();
        assert_eq!((kept["ask"].clone(), kept["propose"].clone()), (asked.body["clarify"].clone(), Value::Null));
        // ...and the next message is an ordinary first reply.
        let model = Script::new(vec![Ok(&object("Review it.", &[], invitation(json!({ "role": "user", "expires": "1h" }))))]);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let history = [(words.to_string(), kept.to_string())];
        let (reply, _) = runtime.block_on(answer(&model, Reference::installed(), &catalogue(), &accounts("Create a user invite for one hour."), &history, Settings::default()));
        assert_eq!((model.calls(), reply.proposal.map(|proposed| proposed.inputs)), (1, Some(json!({ "role": "user", "expires": "1h" }))));
    }

    #[test]
    fn an_offer_without_a_card_does_not_ask_for_inputs_already_stated() {
        let request = r#"Create a user invite for one hour, group team-Beta, note "temporary and read-only"."#;
        let follow_up = "Create that invitation.";
        let offered = object("I can propose an invitation.", &[], Value::Null);
        let retry = invitation(json!({ "role": "user", "expires": "1h", "group": "team-Beta", "note": "temporary and read-only" }));
        let mut history = Vec::new();
        for words in [request, follow_up, follow_up] {
            let (reply, kept) = after_kept(&accounts(words), &history, &offered, retry.clone());
            assert!(reply.body.get("clarify").is_none() && reply.body.get("needs").is_none(), "{words}: {}", reply.body);
            assert!(reply.proposal.is_none(), "{words}: {:?}", reply.proposal);
            let kept = kept.expect("the answer is kept");
            let turn = model_object(&kept);
            assert_eq!(turn["ask"], "");
            assert!(turn["propose"].is_null());
            history.push((words.to_string(), kept));
        }
    }

    #[test]
    fn an_offer_without_a_card_asks_only_for_the_invite_input_still_missing() {
        let earlier = r#"Create an invite for one hour, group team-Beta, note "temporary and read-only"."#;
        let offered = object("I can propose an invitation.", &[], Value::Null);
        let history = [(earlier.to_string(), offered.clone())];
        let retry = invitation(json!({ "role": "admin", "expires": "1h", "group": "team-Beta", "note": "temporary and read-only" }));
        let reply = after(&accounts("Create that invitation."), &history, &offered, retry.clone());
        still_asks(&reply, json!(["role"]), "user or admin");

        let reply = after(&accounts("Create a new invitation."), &history, &offered, retry);
        assert!(needs(&reply).contains(&"expires".to_string()), "{}", reply.body);
        assert!(reply.proposal.is_none());
    }

    #[test]
    fn stated_input_role_answer_keeps_the_invite_length() {
        let request = "Create an invitation for one hour.";
        let offered = object("I can propose an invitation.", &[], Value::Null);
        let retry = invitation(json!({ "role": "admin", "expires": "1h" }));
        let (asked, kept) = after_kept(&accounts(request), &[], &offered, retry.clone());
        still_asks(&asked, json!(["role"]), "user or admin");
        let history = [(request.to_string(), kept.expect("the box keeps its role question"))];
        let reply = after(&accounts("An admin."), &history, &offered, retry);
        assert!(reply.proposal.is_none() && reply.body.get("clarify").is_none() && needs(&reply).is_empty(), "{}", reply.body);
    }

    #[test]
    fn stated_input_confirmation_keeps_the_invite_request() {
        let request = "Create a user invite for one hour.";
        let offered = object("I can propose an invitation.", &[], Value::Null);
        let retry = invitation(json!({ "role": "user", "expires": "1h" }));
        let (_, kept) = after_kept(&accounts(request), &[], &offered, retry.clone());
        let mut history = vec![(request.to_string(), kept.expect("the reply is kept"))];
        let reply = after(&accounts("Yes, go ahead."), &history, &offered, retry.clone());
        assert!(reply.proposal.is_none() && reply.body.get("clarify").is_none() && needs(&reply).is_empty(), "{}", reply.body);

        history.push(("Tell me about the group team-Beta.".into(), object("It is on this page.", &[], Value::Null)));
        let reply = after(&accounts("Yes, go ahead."), &history, &offered, retry);
        still_asks(&reply, json!(["expires", "role"]), "How long");
    }

    #[test]
    fn stated_input_group_in_the_removal_command_is_not_asked_for() {
        let offered = object("I can propose removing the group.", &[], Value::Null);
        let retry = json!({ "action": "node.group.remove", "node": "node-a", "inputs": { "group": "team-Beta" } });
        let reply = after(&accounts("Remove the group team-Beta."), &[], &offered, retry);
        assert!(reply.proposal.is_none() && reply.body.get("clarify").is_none() && needs(&reply).is_empty(), "{}", reply.body);
    }

    #[test]
    fn stated_input_invite_with_in_group_keeps_both_group_and_length() {
        let offered = object("I can propose an invitation.", &[], Value::Null);
        let retry = invitation(json!({ "role": "user", "expires": "1h", "group": "team-Beta" }));
        let reply = after(&accounts("Create a user invite for one hour in group team-Beta."), &[], &offered, retry);
        assert!(reply.proposal.is_none() && reply.body.get("clarify").is_none() && needs(&reply).is_empty(), "{}", reply.body);
    }

    fn stated_input_conversation(page: &str, action: &str, inputs: Value, first: Option<(&str, &[&str])>, words: &str) -> Reply {
        let offered = object("I can propose that change.", &[], Value::Null);
        let retry = json!({ "action": action, "node": "node-a", "inputs": inputs });
        let mut history = Vec::new();
        if let Some((request, missing)) = first {
            let (reply, kept) = after_kept(&question(page, request), &[], &offered, retry.clone());
            assert!(reply.proposal.is_none(), "{}", reply.body);
            if !missing.is_empty() {
                assert_eq!(reply.body["needs"], json!(missing), "{request}: {}", reply.body);
            }
            history.push((request.to_string(), kept.expect("the first reply is kept")));
        }
        let reply = after(&question(page, words), &history, &offered, retry);
        assert!(reply.proposal.is_none(), "{words}: {}", reply.body);
        reply
    }

    macro_rules! no_redundant_question {
        ($name:ident, $page:expr, $action:expr, $inputs:expr, $first:expr, $words:expr) => {
            #[test]
            fn $name() {
                let reply = stated_input_conversation($page, $action, $inputs, $first, $words);
                assert!(reply.body.get("clarify").is_none() && needs(&reply).is_empty(), "{}", reply.body);
            }
        };
    }

    no_redundant_question!(review_443_duration_restatement_keeps_group, "accounts", "node.user.invite",
        json!({ "role": "user", "expires": "1h", "group": "team-Beta" }),
        Some(("Create a user invite, group team-Beta.", &["expires"])), "Create a user invite for one hour.");
    no_redundant_question!(review_443_short_duration_keeps_role, "accounts", "node.user.invite",
        json!({ "role": "admin", "expires": "1h" }),
        Some(("Create an admin invite.", &["expires"])), "One hour.");
    no_redundant_question!(review_443_confirm_group_removal, "accounts", "node.group.remove",
        json!({ "group": "team-Beta" }), Some(("Remove the group team-Beta.", &[])), "Yes, go ahead.");
    no_redundant_question!(review_443_confirm_creation, "accounts", "node.user.invite",
        json!({ "role": "user", "expires": "1h" }),
        Some(("Create a user invite for one hour.", &[])), "Yes, create it.");
    no_redundant_question!(review_443_polite_role_answer, "accounts", "node.user.invite",
        json!({ "role": "admin", "expires": "1h" }),
        Some(("Create an invitation for one hour.", &["role"])), "Admin, please.");
    no_redundant_question!(review_443_remove_user, "accounts", "node.user.remove",
        json!({ "name": "zeta" }), None, "Remove the user zeta.");
    no_redundant_question!(review_443_promote_user, "accounts", "node.user.promote",
        json!({ "name": "zeta" }), None, "Promote the user zeta.");
    no_redundant_question!(review_443_delete_group, "accounts", "node.group.remove",
        json!({ "group": "team-Beta" }), None, "Delete the group team-Beta.");
    no_redundant_question!(review_443_night_pause_duration, "dashboard", "night.pause",
        json!({ "for": "2h" }), None, "Pause the night shift for 2h.");
    no_redundant_question!(review_443_invitation_for_the_group, "accounts", "node.user.invite",
        json!({ "role": "user", "expires": "1h", "group": "team-Beta" }),
        None, "Create a user invite for one hour for the group team-Beta.");

    const REMOVE_USER: Option<(&str, &[&str])> = Some(("Remove the user.", &["name"]));
    const REMOVE_GROUP: Option<(&str, &[&str])> = Some(("Remove the group.", &["group"]));
    no_redundant_question!(review_443_answer_name_label, "accounts", "node.user.remove", json!({ "name": "zeta" }), REMOVE_USER, "Name zeta.");
    no_redundant_question!(review_443_answer_user_noun, "accounts", "node.user.remove", json!({ "name": "zeta" }), REMOVE_USER, "The user zeta.");
    no_redundant_question!(review_443_answer_bare_name, "accounts", "node.user.remove", json!({ "name": "zeta" }), REMOVE_USER, "zeta.");
    no_redundant_question!(review_443_answer_group_label, "accounts", "node.group.remove", json!({ "group": "team-Beta" }), REMOVE_GROUP, "Group team-Beta.");
    no_redundant_question!(review_443_answer_bare_group, "accounts", "node.group.remove", json!({ "group": "team-Beta" }), REMOVE_GROUP, "team-Beta.");
    no_redundant_question!(review_443_answer_action_without_help, "accounts", "node.user.unlock", json!({ "name": "zeta" }), Some(("Unlock the user.", &["name"])), "zeta, please.");
    no_redundant_question!(review_443_answer_spoken_duration, "dashboard", "night.pause", json!({ "for": "2h" }), Some(("Pause the night shift.", &["for"])), "For two hours.");
    no_redundant_question!(review_443_answer_optional_invite_group, "accounts", "node.user.invite",
        json!({ "role": "user", "expires": "1h", "group": "team-Beta" }), Some(("Create a user invite for one hour.", &["group"])), "team-Beta.");
    no_redundant_question!(review_443_answer_invite_for_length, "accounts", "node.user.invite",
        json!({ "role": "admin", "expires": "1h" }), Some(("Create an admin invite.", &["expires"])), "For one hour.");
    no_redundant_question!(review_443_answer_invite_the_role, "accounts", "node.user.invite",
        json!({ "role": "admin", "expires": "1h" }), Some(("Create an invitation for one hour.", &["role"])), "The admin role.");

    const SETUP: &str = "swe-bench.setup";
    const IMAGES: &str = "swe-bench.build-images";
    const VALIDATION: &[&str] = &["validate"];

    no_redundant_question!(review_443_validation_setup_answer, "benchmark", SETUP, json!({ "validate": true }),
        Some(("Set up the benchmark.", VALIDATION)), "Validation on.");
    no_redundant_question!(review_443_validation_build_answer, "benchmark", IMAGES, json!({ "validate": false }),
        Some(("Build the benchmark images.", VALIDATION)), "Disable validation.");
    no_redundant_question!(review_443_validation_in_setup_request, "benchmark", SETUP, json!({ "validate": true }),
        None, "Prepare the benchmark with validation on.");
    #[test]
    fn review_443_validation_in_build_request() {
        for words in ["Build the benchmark images with validation disabled.", "Build images with validation off.",
                      "Prepare the SWE-bench images with validation=false."] {
            let reply = stated_input_conversation("benchmark", IMAGES, json!({ "validate": false }), None, words);
            assert!(reply.body.get("clarify").is_none() && needs(&reply).is_empty(), "{words}: {}", reply.body);
        }
    }

    #[test]
    fn review_443_validation_does_not_transfer_to_an_image_build() {
        let offered = object("I can propose that change.", &[], Value::Null);
        let retry = |action: &str| json!({ "action": action, "node": "node-a", "inputs": { "validate": true } });
        let request = "Set up the benchmark.";
        let (setup, kept) = after_kept(&question("benchmark", request), &[], &offered, retry(SETUP));
        assert!(setup.proposal.is_none());
        assert_eq!(needs(&setup), VALIDATION);
        let history = [(request.to_string(), kept.unwrap())];
        let (images, kept) = after_kept(&question("benchmark", "Validation on."), &history, &offered, retry(IMAGES));
        assert!(images.proposal.is_none());
        assert_eq!(needs(&images), VALIDATION);
        assert_ne!(setup.body["clarify"], images.body["clarify"]);
        let next = [history[0].clone(), ("Validation on.".to_string(), kept.unwrap())];
        let reply = after(&question("benchmark", "Validation on."), &next, &offered, retry(IMAGES));
        assert!(reply.proposal.is_none() && needs(&reply).is_empty(), "{}", reply.body);
    }

    #[test]
    fn review_443_validation_requires_an_explicit_matching_setting() {
        for words in ["Validation off.", "Validation.", "Validation on and validation off.", "On.", "validate true.",
                      "Build the benchmark images with validation on.", "Set up the benchmark. Build the images with validation on."] {
            let reply = stated_input_conversation("benchmark", SETUP, json!({ "validate": true }),
                Some(("Set up the benchmark.", VALIDATION)), words);
            assert_eq!(needs(&reply), VALIDATION, "{words}: {}", reply.body);
        }
        for words in ["Set up the benchmark, validate true.", "Prepare the benchmark with validation off.",
                      "Prepare the benchmark with validation on and validation off."] {
            let reply = stated_input_conversation("benchmark", SETUP, json!({ "validate": true }), None, words);
            assert_eq!(needs(&reply), VALIDATION, "{words}: {}", reply.body);
        }
        let reply = stated_input_conversation("benchmark", SETUP, json!({}), Some(("Set up the benchmark.", VALIDATION)), "Validation on.");
        assert_eq!(needs(&reply), VALIDATION);
    }

    #[test]
    fn review_443_only_an_answer_with_the_retry_s_value_counts() {
        for words in ["Name omega.", "The user omega.", "omega.", "Not zeta.", "Name not zeta.", "The user is not zeta.", "zeta?", "Name zeta, not omega.", "Name zeta, name omega.", "Group zeta."] {
            let reply = stated_input_conversation("accounts", "node.user.remove", json!({ "name": "zeta" }), REMOVE_USER, words);
            assert_eq!(needs(&reply), ["name"], "{words}: {}", reply.body);
        }
    }

    #[test]
    fn review_443_an_answer_about_another_action_does_not_count() {
        let offered = object("I can propose that change.", &[], Value::Null);
        let change = |action: &str| json!({ "action": action, "node": "node-a", "inputs": { "name": "zeta" } });
        // The last pair has no help in the catalogue: the question names the action itself.
        for (request, asked, proposed) in [
            ("Remove the user.", "node.user.remove", "node.user.promote"),
            ("Restore the user.", "node.user.restore", "node.user.purge"),
        ] {
            let (first, kept) = after_kept(&accounts(request), &[], &offered, change(asked));
            assert_eq!(needs(&first), ["name"], "{}", first.body);
            let history = [(request.to_string(), kept.unwrap())];
            for words in ["zeta.", "Name zeta.", "The user zeta."] {
                let reply = after(&accounts(words), &history, &offered, change(proposed));
                assert!(reply.proposal.is_none());
                assert_eq!(needs(&reply), ["name"], "{proposed} {words}: {}", reply.body);
                let reply = after(&accounts(words), &history, &offered, change(asked));
                assert!(reply.proposal.is_none() && needs(&reply).is_empty(), "{asked} {words}: {}", reply.body);
            }
        }
    }

    #[test]
    fn review_443_a_reply_about_another_change_is_no_answer() {
        for words in ["Promote the user zeta.", "Tell me about the user omega.", "Show the user zeta.", "Remove the group zeta."] {
            let reply = stated_input_conversation("accounts", "node.user.remove", json!({ "name": "zeta" }), REMOVE_USER, words);
            assert_eq!(needs(&reply), ["name"], "{words}: {}", reply.body);
        }
    }

    #[test]
    fn review_443_an_answer_counts_only_right_after_the_question() {
        let offered = object("I can propose that change.", &[], Value::Null);
        let retry = json!({ "action": "node.user.remove", "node": "node-a", "inputs": { "name": "zeta" } });
        let (_, kept) = after_kept(&accounts("Remove the user."), &[], &offered, retry.clone());
        let history = [("Remove the user.".to_string(), kept.unwrap()), ("Which model is serving?".to_string(), object("Qwen3.8-27B.", &[], Value::Null))];
        assert_eq!(needs(&after(&accounts("zeta."), &history, &offered, retry)), ["name"]);
    }

    #[test]
    fn review_443_answers_add_up_over_several_questions() {
        let offered = object("I can propose that change.", &[], Value::Null);
        let talk = |action: &str, inputs: Value, turns: &[(&str, &[&str])]| {
            let mut history = Vec::new();
            for (words, left) in turns {
                let (reply, kept) = after_kept(&accounts(words), &history, &offered, json!({ "action": action, "node": "node-a", "inputs": inputs.clone() }));
                assert!(reply.proposal.is_none());
                assert_eq!(needs(&reply), *left, "{words}: {}", reply.body);
                history.push((words.to_string(), kept.unwrap()));
            }
        };
        talk("node.user.invite", json!({ "role": "admin", "expires": "1h" }), &[("Create an invitation.", &["expires", "role"]), ("One hour.", &["role"]), ("Admin.", &[])]);
        let limits = json!({ "name": "zeta", "sessions": 8 });
        talk("node.user.limits", limits.clone(), &[("Limit the user.", &["name", "sessions"]), ("Name zeta.", &["sessions"]), ("8.", &[])]);
        talk("node.user.limits", limits.clone(), &[("Limit the user.", &["name", "sessions"]), ("User zeta and sessions 8.", &[])]);
        // Two inputs were asked for: a value alone does not say which one it is.
        talk("node.user.limits", limits, &[("Limit the user.", &["name", "sessions"]), ("zeta.", &["name", "sessions"])]);
    }

    #[test]
    fn stated_input_context_does_not_borrow_other_targets() {
        let action = "node.group.remove";
        for words in [
            "Remove Delta, not team-Beta.",
            "Remove the group Delta.",
            "Remove the user from the group team-Beta.",
            "Please prepare it, group team-Beta.",
        ] {
            let reply = stated_input_conversation("accounts", action, json!({ "group": "team-Beta" }), None, words);
            assert_eq!(needs(&reply), ["group"], "{words}: {}", reply.body);
        }

        let unrelated = [("Show the group team-Beta.".into(), object("The group is on this page.", &[], Value::Null))];
        let offered = object("I can propose that change.", &[], Value::Null);
        let retry = json!({ "action": action, "node": "node-a", "inputs": { "group": "team-Beta" } });
        let reply = after(&accounts("Yes, go ahead."), &unrelated, &offered, retry);
        assert!(reply.proposal.is_none());
        assert_eq!(needs(&reply), ["group"], "{}", reply.body);
    }

    /// A value the catalogue takes for a required input.
    fn sample(name: &str, spec: &Value) -> Value {
        match (spec["kind"].as_str().unwrap(), name) {
            ("one", "role") => json!("admin"),
            ("one", "section") => json!("nightShift"),
            ("one", _) => spec["values"].as_array().unwrap().last().unwrap().clone(),
            ("bool", _) => json!(true),
            ("time", "from") => json!("22:00"),
            ("time", _) => json!("06:30"),
            ("settings", _) => {
                let fields = &serde_json::from_str::<Value>(crate::policy::POLICY_JSON).unwrap()["adminActions"]["settingsFields"]["nightShift"];
                let (key, _) = fields.as_object().unwrap().iter().find(|(_, kind)| *kind == "bool").expect("a switch");
                json!({ key.as_str(): true })
            }
            ("pick:node.list", _) => json!("bravo"),
            (kind, _) if kind.starts_with("duration") => json!("2h"),
            (kind, _) if kind.starts_with("int:") => json!(8),
            (kind, _) if kind.starts_with("list:") => json!(["run-one", "run-two"]),
            _ => json!(format!("zeta-{name}")),
        }
    }

    /// Every action the Ask may propose, each of its required inputs left out in turn: whatever the words or
    /// an earlier turn hold, and whatever the first reply looked like, the second reply never fills it in.
    #[test]
    fn no_required_input_of_any_action_is_supplied_by_the_second_reply() {
        let reference = Reference::installed();
        let (mut rows, mut kinds, mut wrong) = (0, HashSet::new(), Vec::new());
        for (action, entry) in &reference.actions {
            if entry["proposable"] != json!(true) {
                continue;
            }
            // The first of a `oneOf` choice is required here too, with the inputs that go with it
            // (node.primary's `self` is a plain required input as well, which makes the choice).
            let chosen = entry["oneOf"].as_array().into_iter().flatten().flat_map(|one| one.as_array().unwrap()).any(|name| entry["inputs"][name.as_str().unwrap()]["optional"] != json!(true));
            let choice = |name: &str| !chosen && entry["oneOf"][0].as_array().is_some_and(|one| one.contains(&json!(name)));
            let required: Vec<(&String, &Value)> = entry["inputs"].as_object().unwrap().iter()
                .filter(|(name, spec)| (spec["optional"] != json!(true) || choice(name)) && spec["pageOnly"] != json!(true) && !off_when_left_out(action).contains(&name.as_str()))
                .collect();
            // The node the words name is the node acted on (`checked`).
            let on_bravo = required.iter().any(|(_, spec)| spec["kind"] == "pick:node.list");
            let full: serde_json::Map<String, Value> = required.iter().map(|(name, spec)| (name.to_string(), sample(name, spec))).collect();
            let change = |inputs: &serde_json::Map<String, Value>| json!({ "action": action, "node": if on_bravo { "node-b" } else { "node-a" }, "inputs": inputs });
            for (left_out, spec) in &required {
                rows += 1;
                kinds.insert(spec["kind"].as_str().unwrap().split(':').next().unwrap());
                let mut partial = full.clone();
                partial.remove(*left_out);
                let value = full[*left_out].as_str().map_or_else(|| full[*left_out].to_string(), str::to_string);
                // A form of words that names the input and its value, for this change or for something else.
                let said = format!("{} {value}", if spec["kind"] == "bool" { format!("{} on, {}", spoken_name(action, left_out), left_out) } else { left_out.to_string() });
                let bravo = if on_bravo { " on bravo" } else { "" };
                let plain = format!("Please prepare it{bravo}.");
                let turns: [(&str, String, Vec<(String, String)>); 3] = [
                    ("unsaid", plain.clone(), vec![]),
                    ("said", format!("Please prepare it{bravo}, {said}."), vec![]),
                    ("said earlier", plain, vec![(format!("Tell me about {said}."), object("It is on this page.", &[], Value::Null))]),
                ];
                for (turn, words, history) in &turns {
                    let firsts = [
                        ("incomplete", object("Review it.", &[], change(&partial))),
                        ("asking", json!({ "answer": "", "ask": "Which one?", "propose": change(&partial) }).to_string()),
                        ("no card", object("I can propose this change.", &[], Value::Null)),
                        ("unknown action", object("", &[], json!({ "action": "node.user.add", "node": "node-a", "inputs": {} }))),
                    ];
                    for (shape, first) in &firsts {
                        let asked = question("dashboard", words);
                        // A choice nobody made is no `needs` of the box: with a question of the model's own there is nothing to repair.
                        if *shape == "asking" && choice(left_out) {
                            let shown = checked(reference, &catalogue(), &asked, first);
                            assert!(shown.proposal.is_none() && shown.body["clarify"].is_string(), "{action}: {}", shown.body);
                            continue;
                        }
                        let reply = after(&asked, history, first, change(&full));
                        // Where the first reply had no card, the question may name another input the box holds to the words.
                        if reply.proposal.is_some() || !reply.body["clarify"].is_string() || !reply.body["needs"].as_array().is_some_and(|needs| !needs.is_empty() && (shape.contains(' ') || choice(left_out) || needs.contains(&json!(left_out)))) {
                            wrong.push(format!("{action} {left_out}, {turn}, {shape}: {}", reply.body));
                        }
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
        assert!(rows >= 50 && ["text", "one", "int", "bool", "name", "pick", "list", "duration", "time", "settings"].iter().all(|kind| kinds.contains(kind)), "{rows} {kinds:?}");
    }

    /// A flag as an administrator says it.
    fn spoken_name(action: &str, name: &str) -> String {
        benchmark_safeguards(action).iter().find(|(guard, _)| *guard == name).map_or_else(
            || name.chars().flat_map(|c| if c.is_uppercase() { vec![' ', c.to_ascii_lowercase()] } else { vec![c] }).collect(),
            |(_, label)| label.to_string(),
        )
    }

    #[test]
    fn a_value_said_for_another_field_or_subject_is_not_supplied() {
        let change = |action: &str, inputs: Value| json!({ "action": action, "node": "node-a", "inputs": inputs });
        // The group's name is not the user's, "Beta" is refused, "Remove bravo" says nothing of wiping it.
        for (page, words, action, first, full) in [
            ("accounts", "Remove the user from the group team-Beta.", "node.user.remove", json!({}), json!({ "name": "team-Beta" })),
            ("accounts", "Remove Delta, not team-Beta.", "node.group.remove", json!({}), json!({ "group": "team-Beta" })),
            ("nodes", "Remove bravo and wipe it.", "node.remove", json!({}), json!({ "name": "bravo", "wipe": true })),
            ("nodes", "Remove bravo, do not wipe it.", "node.remove", json!({}), json!({ "name": "bravo", "wipe": false })),
        ] {
            let reply = after(&question(page, words), &[], &object("Review it.", &[], change(action, first)), change(action, full.clone()));
            assert!(reply.proposal.is_none() && reply.body["clarify"].is_string(), "{words}: {}", reply.body);
            let reply = after(&question(page, words), &[], &object("I can propose this change.", &[], Value::Null), change(action, full));
            assert!(reply.proposal.is_none() && reply.body["clarify"].is_string(), "{words}: {}", reply.body);
        }
    }

    #[test]
    fn the_box_s_question_repeats_no_value_of_the_second_reply() {
        let offered = object("I can propose removing zeta-secret-name.", &[], Value::Null);
        let reply = after(&accounts("Remove the user."), &[], &offered, json!({ "action": "node.user.remove", "node": "node-a", "inputs": { "name": "zeta-secret-name" } }));
        assert_eq!(reply.body["needs"], json!(["name"]), "{}", reply.body);
        assert!(!reply.body.to_string().contains("zeta"), "{}", reply.body);
    }

    #[test]
    fn a_plain_question_is_not_answered_with_a_question_for_inputs() {
        // Two faults in the first reply, one in the second: still no change for a plain question.
        let first = object("I can propose node.user.add.", &[], Value::Null);
        let reply = after(&accounts("Who is an admin here?"), &[], &first, invitation(json!({ "role": "admin", "expires": "24h" })));
        assert!(reply.proposal.is_none() && reply.body.get("clarify").is_none(), "{}", reply.body);
    }

    #[test]
    fn the_answer_to_a_plain_question_survives_an_incomplete_proposal_beside_it() {
        let first = object("No, team-Beta has no such user.", &[], json!({ "action": "node.user.remove", "node": "node-a", "inputs": {} }));
        let model = Script::new(vec![Ok(&first), Err(ModelError::Busy)]);
        let (reply, _) = run(&model, &accounts("Is there a user zeta in team-Beta?"), Settings::default());
        assert_eq!((model.calls(), reply.body["summary"].as_str(), reply.body.get("clarify")), (2, Some("No, team-Beta has no such user."), None));
    }

    #[test]
    fn a_missing_role_is_asked_for_on_the_first_reply() {
        let bare = object("Review it.", &[], invitation(json!({ "expires": "24h" })));
        still_asks(&checked(Reference::installed(), &catalogue(), &accounts("Create an invitation for 24 hours."), &bare), json!(["role"]), "user or admin");
    }

    #[test]
    fn a_held_review_is_offered_again_only_with_its_own_inputs() {
        let words = "Create a user invite for 24 hours.";
        let mut asked = accounts(words);
        let held = json!({ "role": "user", "expires": "24h" });
        asked.pending = Some(Review {
            id: "rv-1".into(), user_id: "u1".into(), node: "node-a".into(), action: "node.user.invite".into(), inputs: held.clone(), words: words.into(),
            context: ReviewContext::of(&asked), expires_at: u64::MAX,
        });
        let offered = object("I can propose an invitation.", &[], json!({ "action": "node.user.add", "node": "node-a", "inputs": {} }));
        let same = after(&asked, &[], &offered, invitation(held.clone()));
        assert_eq!((same.reissued_from.as_deref(), same.proposal.map(|proposed| proposed.inputs)), (Some("rv-1"), Some(held)));
        for more in [json!({ "role": "user", "expires": "24h", "group": "team-Beta" }), json!({ "role": "admin", "expires": "24h" })] {
            let reply = after(&asked, &[], &offered, invitation(more));
            assert!(reply.proposal.is_none() && reply.reissued_from.is_none() && reply.body["clarify"].is_string(), "{}", reply.body);
        }
    }

    #[test]
    fn a_second_reply_that_repairs_another_fault_wins_with_the_inputs_of_the_first() {
        // An offer in words only, then its card: nothing to state.
        let offered = object("I can propose turning the forge on.", &[], Value::Null);
        assert!(after(&question("forge", "Turn on the forge here."), &[], &offered, json!({ "action": "forge.on", "node": "node-a", "inputs": {} })).proposal.is_some());
        // Reviewed flags left off are no choice of the second reply.
        let start = json!({ "action": "codex.build", "node": "node-a", "inputs": { "force": false } });
        assert!(after(&question("dashboard", "Rebuild the agent."), &[], &object("I can propose the build.", &[], Value::Null), start).proposal.is_some());
        // A whole proposal whose text names an action that does not exist: the text is repaired, the inputs stay.
        let full = |role: &str| invitation(json!({ "role": role, "expires": "24h" }));
        let first = object("This uses node.user.add.", &[], full("user"));
        for (again, text) in [(full("user"), "Review it."), (full("admin"), "This uses node.user.add.")] {
            let reply = after(&accounts("Invite a user for 24 hours."), &[], &first, again);
            assert_eq!((reply.body["summary"].as_str(), reply.proposal.map(|proposed| proposed.inputs)), (Some(text), Some(json!({ "role": "user", "expires": "24h" }))));
        }
    }

    #[test]
    fn in_advisor_mode_the_second_proposal_still_becomes_the_page_to_go_to() {
        // No value of it is shown there, so there is nothing to ask for (`as_advice`).
        let again = object("Review it.", &[], json!({ "action": "node.group.remove", "node": "node-a", "inputs": { "group": "team-Beta" } }));
        for (acting, advised) in [(false, true), (true, false)] {
            let model = Script::new(vec![Ok(&object("I can propose removing it.", &[], Value::Null)), Ok(&again)]);
            let (reply, _) = run(&model, &accounts("Remove the group."), Settings { acting, ..Settings::default() });
            let reply = as_advice(Reference::installed(), reply);
            assert_eq!((reply.body.get("destination").is_some(), reply.body.get("clarify").is_some()), (advised, !advised), "{}", reply.body);
            assert!(!reply.body.to_string().contains("team-Beta"), "{}", reply.body);
        }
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
