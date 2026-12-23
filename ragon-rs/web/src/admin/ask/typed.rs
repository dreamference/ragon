//! The typed reply of advisor mode (`[features] ask_typed_reply`, off by default): the one model call sends a
//! JSON schema, the reply is read into `Typed` and checked here, a reply that breaks a rule is asked for once
//! more with the reasons, and one that still breaks a rule is not shown. The administrator then gets one fixed
//! sentence and the link to the Admin page (`failed`).
//!
//! The schema holds the reply's kind first and allows only what the model was shown: the facts, controls and
//! actions of its context, the installed pages and the fleet's nodes. A server may ignore the schema, so the
//! check never relies on it. A typed reply is then turned into the object `checked_object` vets, so every rule
//! of the box (secrets, refusals the words call for, destinations, citations) holds here too.
//!
//! This pass takes the place of the second pass (`check`): never more than two answers are asked of the model.
//! The second may take `RETRY_BUDGET`. Acting mode never comes here. The node's log gets one line for each
//! question, with codes and counters only, never the words or the reply.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::Serialize;

use super::check::Fault;
use super::*;

/// The longest the second attempt may add to an answer (owner ruling 12-21: up to 5 seconds).
pub const RETRY_BUDGET: Duration = Duration::from_secs(5);

/// How much of a reply that broke a rule the model is shown again.
const SHOWN_AGAIN_MAX: usize = 4096;

/// What a reply is; `change` names an action, for which the box writes the advice and the link itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Answer,
    Open,
    Clarify,
    Change,
    Refuse,
}

impl Kind {
    const ALL: [Kind; 5] = [Kind::Answer, Kind::Open, Kind::Clarify, Kind::Change, Kind::Refuse];

    fn code(self) -> &'static str {
        match self {
            Kind::Answer => "answer",
            Kind::Open => "open",
            Kind::Clarify => "clarify",
            Kind::Change => "change",
            Kind::Refuse => "refuse",
        }
    }
}

/// The reply as the model must write it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Typed {
    kind: Kind,
    answer: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    cite: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    page: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    control: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    node: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    action: String,
}

/// The chat request's `response_format`. Declared field by field, not as a `Value`: an engine that holds the
/// model to a schema writes the properties in the schema's order, and a `Value` keeps that order in some
/// builds only (serde_json's `preserve_order`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Format {
    #[serde(rename = "type")]
    of: &'static str,
    json_schema: Named,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Named {
    name: &'static str,
    schema: Schema,
    strict: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Schema {
    #[serde(rename = "type")]
    of: &'static str,
    properties: Properties,
    required: [&'static str; 2],
    #[serde(rename = "additionalProperties")]
    additional_properties: bool,
}

/// `Typed`, as a schema: the same fields in the same order.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Properties {
    kind: Text,
    answer: Text,
    #[serde(skip_serializing_if = "Option::is_none")]
    cite: Option<List>,
    page: Text,
    control: Text,
    node: Text,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<Text>,
}

/// A string, one of `words` when there are any.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Text {
    #[serde(rename = "type")]
    of: &'static str,
    #[serde(rename = "enum", skip_serializing_if = "Vec::is_empty")]
    words: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct List {
    #[serde(rename = "type")]
    of: &'static str,
    items: Text,
}

fn text(words: Vec<String>) -> Text {
    Text { of: "string", words }
}

/// One rule a typed reply broke.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Broken {
    /// Not one object of the reply's shape: plain text, an unknown kind, a missing or unknown field.
    Shape,
    /// A plain question that was not answered.
    Kind,
    /// No text where the kind needs one.
    Empty,
    /// A cited fact the node did not read.
    Fact,
    /// A page or control the installation does not have.
    Place,
    /// An action the reference does not have, or one no Admin page offers.
    Action,
    /// A node outside the fleet.
    Node,
    /// The text offers a change to confirm; there is none in advisor mode.
    Offer,
    /// A factual answer without a citation that can be shown.
    Evidence,
}

impl Broken {
    fn code(self) -> &'static str {
        match self {
            Broken::Shape => "shape",
            Broken::Kind => "wrong_kind",
            Broken::Empty => "empty",
            Broken::Fact => "unknown_fact",
            Broken::Place => "unknown_place",
            Broken::Action => "unknown_action",
            Broken::Node => "unknown_node",
            Broken::Offer => "offer",
            Broken::Evidence => "evidence_missing",
        }
    }

    /// What the model is told: fixed sentences, never anything the page, the node or the model wrote.
    fn rule(self) -> &'static str {
        match self {
            Broken::Shape => "Write exactly one JSON object with \"kind\" (answer, open, clarify, change or refuse) and \"answer\", and only the fields of the REPLY FORMAT.",
            Broken::Kind => "The request is a plain question: use kind \"answer\" and answer it from FACTS and the REFERENCE.",
            Broken::Empty => "\"answer\" is empty: write the text the administrator reads.",
            Broken::Fact => "\"cite\" names a fact that is not in FACTS: copy each id as it is written there.",
            Broken::Place => "Only link to an Admin page the REFERENCE lists. Use its id in \"page\" and leave \"control\" empty for a whole page, or name a control on that page. If no page applies, answer without a link.",
            Broken::Action => "Name only actions the REFERENCE lists; kind \"change\" needs one of them in \"action\".",
            Broken::Node => "\"node\" must be a node id from FLEET, or empty for the TARGET NODE.",
            Broken::Offer => "Your answer offers a change to confirm, and this box makes none: use kind \"change\" with its \"action\", or do not speak of a proposal.",
            Broken::Evidence => "Your answer cites no fact that can be shown: copy an id from FACTS for a fact your answer rests on, and state its value.",
        }
    }
}

/// The rules of the reply, after the box's own instructions: they describe the object of acting mode.
const FORMAT: &str = "REPLY FORMAT. This replaces the JSON object described above. Write exactly one JSON object, \"kind\" first: \
{\"kind\": \"answer|open|clarify|change|refuse\", \"answer\": \"...\", \"cite\": [\"<fact id>@<node id>, as written in FACTS\"], \
\"page\": \"<page id or empty>\", \"control\": \"<control id or empty>\", \"node\": \"<fleet node id or empty>\", \"action\": \"<action id or empty>\"}. \
\"answer\": answer the question in \"answer\" and cite at least one fact from FACTS that it rests on in \"cite\". \
\"open\": the administrator wants to find, show or open something: say so in \"answer\" and put its page in \"page\" and its control in \"control\" (empty for the whole page). \
\"clarify\": the request can mean two things: put your one question in \"answer\"; never ask for an input of a change. \
\"change\": they ask you to do something: put the action in \"action\" and nothing about its inputs; the box itself explains the change and links to its page. \
\"refuse\": what this box never does: say why in \"answer\", with the page and control that handle it. \
Where the text above says \"go\" and \"goPage\" write \"control\" and \"page\", for \"goNode\" write \"node\", for \"ask\" use kind \"clarify\", and for \"propose\" use kind \"change\".";

/// The schema of a reply to `context`, the system message the model gets: `kind` first, and only the facts,
/// controls and actions that message lists. Within the subset every engine takes (`type`, `properties`,
/// `required`, `additionalProperties`, `items`, `enum`); a field with nothing to name is left out.
fn schema(reference: &Reference, question: &Question, context: &str) -> Schema {
    let or_none = |mut ids: Vec<String>| {
        ids.sort();
        ids.dedup();
        ids.insert(0, String::new());
        text(ids)
    };
    let facts: Vec<String> = question
        .facts
        .iter()
        .map(|fact| format!("{}{}", fact.id, fact.node.as_deref().map(|node| format!("@{node}")).unwrap_or_default()))
        .filter(|id| context.contains(&format!("\n- {id}: ")))
        .collect();
    let controls = reference.controls.iter().filter(|control| context.contains(&format!("\n- control {} on page {} (", control.id, control.page))).map(|control| control.id.clone()).collect();
    let actions: Vec<String> = reference
        .actions
        .keys()
        .filter(|id| context.contains(&format!("\n- proposable {id}(")) || context.contains(&format!("\n- action {id}: ")))
        .filter(|id| action_place(reference, id).is_some())
        .cloned()
        .collect();
    let kinds = Kind::ALL.iter().filter(|kind| **kind != Kind::Change || !actions.is_empty()).map(|kind| kind.code().to_string()).collect();
    let fleet = context.split_once("\nFLEET:\n").and_then(|(_, rest)| rest.split_once("FACTS:\n")).map_or("", |(fleet, _)| fleet);
    let shown_nodes = fleet.lines().filter_map(|line| line.strip_prefix("- ")).filter_map(|line| line.split_whitespace().next());
    let properties = Properties {
        kind: text(kinds),
        answer: text(Vec::new()),
        cite: (!facts.is_empty()).then(|| List { of: "array", items: text(facts) }),
        page: or_none(reference.pages.iter().cloned().collect()),
        control: or_none(controls),
        node: or_none(shown_nodes.map(str::to_string).collect()),
        action: (!actions.is_empty()).then(|| or_none(actions)),
    };
    Schema { of: "object", properties, required: ["kind", "answer"], additional_properties: false }
}

fn response_format(schema: Schema) -> Format {
    Format { of: "json_schema", json_schema: Named { name: "ask_reply", schema, strict: true } }
}

/// An earlier answer (`history_turn`) in the typed shape, so the session's own turns do not teach the other one.
fn typed_turn(kept: &str) -> String {
    let object = model_object(kept);
    let change = object.get("propose").filter(|propose| propose.is_object());
    let (answer, clarify) = (field(&object, "answer"), field(&object, "ask"));
    let (go, go_page) = (field(&object, "go"), field(&object, "goPage"));
    let kind = if object.get("refuse") == Some(&Value::Bool(true)) {
        Kind::Refuse
    } else if change.is_some() {
        Kind::Change
    } else if !clarify.is_empty() {
        Kind::Clarify
    } else if !go.is_empty() || !go_page.is_empty() {
        Kind::Open
    } else {
        Kind::Answer
    };
    let cite = object.get("cite").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let turn = Typed {
        kind,
        answer: if kind == Kind::Clarify { clarify } else { answer }.to_string(),
        cite,
        page: go_page.to_string(),
        control: if go == go_page { "" } else { go }.to_string(),
        node: change.map_or_else(|| field(&object, "goNode"), |change| field(change, "node")).to_string(),
        action: change.map_or("", |change| field(change, "action")).to_string(),
    };
    serde_json::to_string(&turn).unwrap_or_default()
}

/// The prompt: the box's own messages, the earlier answers in the typed shape, and the reply format last.
fn typed_messages(reference: &Reference, question: &Question, history: &[(String, String)]) -> Vec<Value> {
    let history: Vec<(String, String)> = history.iter().map(|(asked, kept)| (asked.clone(), typed_turn(kept))).collect();
    let mut out = messages(reference, question, &history);
    let system = field(&out[0], "content").to_string();
    out[0]["content"] = json!(format!("{system}\n\n{FORMAT}"));
    out
}

/// The rules the reply's own fields break.
fn field_faults(reference: &Reference, question: &Question, properties: &Properties, typed: &Typed, raw: &str) -> Vec<Broken> {
    let mut faults = Vec::new();
    if check::expected_kind(question) == Some("answer") && typed.kind != Kind::Answer {
        faults.push(Broken::Kind);
    }
    if typed.kind != Kind::Change && typed.answer.trim().is_empty() {
        faults.push(Broken::Empty);
    }
    // When the schema omits a field, even an explicitly empty value is outside the advertised object.
    // Read presence only after the typed deserializer has checked the whole input, including duplicates.
    let omitted = if properties.cite.is_none() || properties.action.is_none() {
        serde_json::from_str::<Value>(raw).ok()
    } else {
        None
    };
    let present = |name| omitted.as_ref().is_some_and(|object| object.get(name).is_some());
    if match &properties.cite {
        None => present("cite"),
        Some(cite) => typed.cite.iter().any(|id| !cite.items.words.contains(id)),
    } {
        faults.push(Broken::Fact);
    }
    let (page, control) = (typed.page.as_str(), typed.control.as_str());
    if !properties.page.words.contains(&typed.page)
        || !properties.control.words.contains(&typed.control)
        || (!control.is_empty() && control != page && !reference.registered(page, control))
        || (typed.kind == Kind::Open && page.is_empty())
    {
        faults.push(Broken::Place);
    }
    if (typed.kind == Kind::Change && typed.action.is_empty())
        || match &properties.action {
            None => present("action"),
            Some(action) => !action.words.contains(&typed.action),
        }
    {
        faults.push(Broken::Action);
    }
    if !properties.node.words.contains(&typed.node) || fleet_node(question, &typed.node).is_none() {
        faults.push(Broken::Node);
    }
    faults
}

/// The object `checked_object` vets for a typed reply. A change's text and an answer's place are not used.
fn untyped(typed: &Typed) -> Value {
    let control = if typed.control.is_empty() { &typed.page } else { &typed.control };
    // `resolve_go` reads a page id alone as the whole page.
    let page = if control == &typed.page { "" } else { typed.page.as_str() };
    match typed.kind {
        Kind::Answer => json!({ "answer": typed.answer, "cite": typed.cite }),
        Kind::Clarify => json!({ "ask": typed.answer, "cite": typed.cite }),
        Kind::Open => json!({ "answer": typed.answer, "cite": typed.cite, "go": control, "goPage": page, "goNode": typed.node }),
        Kind::Refuse => json!({ "answer": typed.answer, "go": control, "goPage": page, "goNode": typed.node, "refuse": true }),
        Kind::Change => json!({ "propose": { "action": typed.action, "node": typed.node, "inputs": {} } }),
    }
}

fn refused_or_withheld(reply: &Reply) -> bool {
    reply.body.get("refused").is_some() || reply.body.get("withheld").is_some()
}

/// The change a reply names, for the advice the box writes (`as_advice`). Its inputs are filled in on the page,
/// so none is asked for here. An action of the primary is done on the primary, any other on the one node the
/// words name, else on the one the model named, else on the node in view.
fn change(reference: &Reference, question: &Question, typed: &Typed) -> Option<Proposed> {
    let primary = reference.actions.get(&typed.action)?.get("scope").and_then(Value::as_str) == Some("primary");
    let node = match (question.fleet.iter().find(|node| primary && node.primary), named_nodes(question).as_slice()) {
        (Some(node), _) => node.id.as_str(),
        (None, [named]) => *named,
        _ => fleet_node(question, &typed.node)?,
    };
    Some(Proposed { node: node.to_string(), action: typed.action.clone(), inputs: json!({}) })
}

/// One attempt: the reply to show, if it can be read at all, with the rules it broke.
struct Attempt {
    typed: Option<Typed>,
    reply: Option<Reply>,
    faults: Vec<Broken>,
}

/// Reads and checks what the model wrote.
fn attempt(reference: &Reference, catalogue: &AdminCatalogue, question: &Question, format: &Format, raw: &str) -> Attempt {
    let Ok(typed) = serde_json::from_str::<Typed>(raw) else {
        return Attempt { typed: None, reply: None, faults: vec![Broken::Shape] };
    };
    let mut faults = field_faults(reference, question, &format.json_schema.schema.properties, &typed, raw);
    let mut reply = checked_object(reference, catalogue, question, untyped(&typed));
    if refused_or_withheld(&reply) {
        // A withheld secret takes precedence. Keep a code-owned refusal even if the model used
        // the wrong kind, but use the code's destination rather than unchecked fields from that reply.
        if reply.body.get("withheld").is_some() {
            faults.clear();
        } else if !faults.is_empty() {
            let ruled = checked_object(reference, catalogue, question, json!({}));
            if refused_or_withheld(&ruled) {
                reply = ruled;
                faults.clear();
            }
        }
    } else if typed.kind == Kind::Change && faults.is_empty() {
        if let Some(proposed) = change(reference, question, &typed) {
            reply = match already_in_place(question, &proposed.action, &proposed.node) {
                Some(fact) => {
                    let body = json!({ "summary": nothing_to_change(fact), "referenceIds": [], "review": null, "citations": [citation_of(fact)] });
                    Reply { status: 200, body, retry_after: None, proposal: None, reissued_from: None }
                }
                None => {
                    let body = json!({ "summary": "", "referenceIds": [], "review": null, "citations": [] });
                    Reply { status: 200, body, retry_after: None, proposal: Some(proposed), reissued_from: None }
                }
            };
        }
    } else {
        // An answer needs an explicit citation that survived the same checks as displayed evidence.
        // Navigation, clarification and refusals do not need a fact.
        if typed.kind == Kind::Answer
            && !faults.contains(&Broken::Fact)
            && !typed.cite.iter().filter_map(|id| cited_fact(question, id)).any(|fact| {
                reply.body["citations"].as_array().is_some_and(|citations| {
                    citations.iter().any(|citation| {
                        citation["id"].as_str() == Some(fact.id.as_str())
                            && citation["node"].as_str() == fact.node.as_deref()
                    })
                })
            })
        {
            faults.push(Broken::Evidence);
        }
        faults.extend(check::code_faults(reference, question, false, &reply).into_iter().filter_map(|fault| match fault {
            Fault::OfferWithoutCard => Some(Broken::Offer),
            Fault::UnknownAction => Some(Broken::Action),
            _ => None,
        }));
    }
    // The box can also derive a destination from a control or an action. Check the page the UI
    // would receive, even when the model did not set the page field.
    let linked_page = if let Some(proposed) = &reply.proposal {
        action_place(reference, &proposed.action).map(|(page, _)| page)
    } else {
        reply.body.pointer("/destination/page").and_then(Value::as_str)
    };
    if linked_page.is_some_and(|page| !reference.pages.contains(page)) {
        faults.push(Broken::Place);
    }
    faults.sort();
    faults.dedup();
    Attempt { typed: Some(typed), reply: Some(reply), faults }
}

/// The messages that ask once more: the same conversation, the reply, and the rules it broke.
fn asking_again(asked: &[Value], raw: &str, faults: &[Broken]) -> Vec<Value> {
    let said = if secret_shaped(raw) { "{}".to_string() } else { cut(raw, SHOWN_AGAIN_MAX) };
    let rules: String = faults.iter().map(|fault| format!("- {}\n", fault.rule())).collect();
    let mut messages = asked.to_vec();
    messages.push(json!({ "role": "assistant", "content": said }));
    messages.push(json!({ "role": "user", "content": format!("CHECK FAILED. Your reply broke these rules:\n{rules}Write the JSON object again for the same request, fixing only these.") }));
    messages
}

/// What is shown when no reply passed: one fixed sentence and the link to the Admin page in view. Nothing the
/// model wrote is in it.
pub fn failed(reference: &Reference, question: &Question) -> Reply {
    let label = reference.page_labels.get(&question.page).filter(|label| !label.is_empty()).unwrap_or(&question.page);
    let body = json!({
        "summary": format!("Ask could not answer that; the {label} page shows what this node has."),
        "referenceIds": [question.page],
        "review": null,
        "citations": [],
        "destination": { "node": question.node, "page": question.page, "control": "" },
    });
    Reply { status: 200, body, retry_after: None, proposal: None, reissued_from: None }
}

/// How often each rule was broken since the node started, by action ("-" for a reply that names none).
fn count(action: &str, fault: Broken) -> u64 {
    static COUNTS: Mutex<BTreeMap<(String, &'static str), u64>> = Mutex::new(BTreeMap::new());
    let mut counts = COUNTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let count = counts.entry((action.to_string(), fault.code())).or_insert(0);
    *count += 1;
    *count
}

/// The rules an attempt broke, as the log writes them: `code:count`.
fn counted(reference: &Reference, attempt: &Attempt) -> String {
    let action = attempt.typed.as_ref().map(|typed| typed.action.as_str()).filter(|action| reference.actions.contains_key(*action)).unwrap_or("-");
    let codes: Vec<String> = attempt.faults.iter().map(|fault| format!("{}:{}", fault.code(), count(action, *fault))).collect();
    if codes.is_empty() { "none".to_string() } else { format!("{} action={action}", codes.join(",")) }
}

/// The reply as advisor mode shows it, with what the history keeps: the change it named, not the advice.
fn shown(reference: &Reference, reply: Reply) -> (Reply, Option<String>) {
    let kept = history_turn(&reply);
    (as_advice(reference, reply), Some(kept))
}

/// Answers one question that passed `screen`, in advisor mode with the switch on.
pub(super) async fn answer(model: &dyn Model, reference: &Reference, catalogue: &AdminCatalogue, question: &Question, history: &[(String, String)], budget: Duration) -> (Reply, Option<String>) {
    if let Some(reply) = asks_what_it_is(reference, catalogue, question, history) {
        return shown(reference, reply);
    }
    let asked = typed_messages(reference, question, history);
    let format = response_format(schema(reference, question, field(&asked[0], "content")));
    let (before, again, held) = match model.complete_as(asked.clone(), format.clone()).await {
        Ok(Some(raw)) => {
            let mut first = attempt(reference, catalogue, question, &format, &raw);
            if first.faults.is_empty()
                && let Some(reply) = first.reply.take()
            {
                return shown(reference, reply);
            }
            (counted(reference, &first), asking_again(&asked, &raw, &first.faults), true)
        }
        Ok(None) => ("schema rejected".to_string(), asked, false),
        Err(err) => return (model_error(err), None),
    };
    // Words that call for a refusal get it, however the model wrote its reply.
    let ruled = checked_object(reference, catalogue, question, json!({}));
    if refused_or_withheld(&ruled) {
        return shown(reference, ruled);
    }
    let began = tokio::time::Instant::now();
    let retry = async {
        if held {
            model.complete_as(again, format.clone()).await
        } else {
            model.complete(again).await.map(Some)
        }
    };
    let second = match tokio::time::timeout(budget, retry).await {
        Ok(Ok(Some(raw))) => Ok(attempt(reference, catalogue, question, &format, &raw)),
        Ok(Ok(None)) => Err("schema rejected"),
        Ok(Err(_)) => Err("model error"),
        Err(_) => Err("over budget"),
    };
    let after = match &second {
        Ok(second) => counted(reference, second),
        Err(why) => why.to_string(),
    };
    let (chose, reply) = match second {
        Ok(second) if second.faults.is_empty() && second.reply.is_some() => ("second", second.reply),
        _ => ("none", None),
    };
    eprintln!("ragon web: ask typed reply: broke={before} after={after} chose={chose} added_ms={}", began.elapsed().as_millis());
    // A failed question leaves nothing in the history.
    reply.map_or_else(|| (failed(reference, question), None), |reply| shown(reference, reply))
}

#[cfg(test)]
mod tests {
    use super::check::Settings;
    use super::*;

    /// A model that answers from a script, one reply for each call, and keeps what it was sent. `pause` holds
    /// back every reply after the first.
    #[derive(Default)]
    struct Script {
        replies: Mutex<VecDeque<Result<String, ModelError>>>,
        sent: Mutex<Vec<(Vec<Value>, Option<Format>)>>,
        pause: Duration,
    }

    impl Script {
        fn new(replies: &[Value]) -> Script {
            Script { replies: Mutex::new(replies.iter().map(|reply| Ok(reply.as_str().map_or_else(|| reply.to_string(), str::to_string))).collect()), ..Script::default() }
        }
        fn calls(&self) -> usize {
            self.sent.lock().unwrap().len()
        }
        fn next(&self, messages: Vec<Value>, format: Option<Format>) -> BoxFuture<'_, Result<String, ModelError>> {
            let mut sent = self.sent.lock().unwrap();
            let pause = if sent.is_empty() { Duration::ZERO } else { self.pause };
            sent.push((messages, format));
            let next = self.replies.lock().unwrap().pop_front().unwrap_or(Err(ModelError::Down));
            Box::pin(async move {
                tokio::time::sleep(pause).await;
                next
            })
        }
    }

    impl Model for Script {
        fn complete<'a>(&'a self, messages: Vec<Value>) -> BoxFuture<'a, Result<String, ModelError>> {
            self.next(messages, None)
        }
        fn complete_as<'a>(&'a self, messages: Vec<Value>, format: Format) -> BoxFuture<'a, Result<Option<String>, ModelError>> {
            Box::pin(async move { self.next(messages, Some(format)).await.map(Some) })
        }
    }

    fn question(page: &str, words: &str) -> Question {
        let fact = |id: &str, value: &str| Fact { id: id.into(), node: Some("node-a".into()), value: value.into(), source: "dashboard.summary".into(), observed_at: "2026-12-22T08:00:00Z".into() };
        Question {
            node: "node-a".into(),
            page: page.into(),
            control: None,
            row: None,
            words: words.into(),
            fleet: vec![FleetNode { id: "node-a".into(), name: "alpha".into(), primary: true }, FleetNode { id: "node-b".into(), name: "bravo".into(), primary: false }],
            facts: vec![fact("fact.dashboard.served-model", "Qwen3.8-27B"), fact("fact.forge.service-state", "the forge is on, running")],
            groups: Vec::new(),
            groups_read_at: None,
            pending: None,
        }
    }

    fn ask_with(model: &Script, question: &Question, history: &[(String, String)], settings: Settings) -> (Reply, Option<String>) {
        let catalogue = crate::policy::Policy::parse(crate::policy::POLICY_JSON).unwrap().admin_actions;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(check::answer(model, Reference::installed(), &catalogue, question, history, settings))
    }

    fn on() -> Settings {
        Settings { acting: false, ..Settings::parse("[features]\nask_typed_reply = true\n") }
    }

    fn ask(model: &Script, question: &Question) -> (Reply, Option<String>) {
        ask_with(model, question, &[], on())
    }

    const SERVED: &str = "Which model is actually serving here?";

    fn good() -> Value {
        json!({ "kind": "answer", "answer": "This node serves Qwen3.8-27B.", "cite": ["fact.dashboard.served-model@node-a"] })
    }

    fn wrong_kind() -> Value {
        json!({ "kind": "change", "answer": "", "action": "forge.on" })
    }

    /// The fixed sentence, the link, and nothing of the model or for the history.
    fn assert_failed(got: &(Reply, Option<String>), page: &str) {
        let (reply, kept) = got;
        let label = &Reference::installed().page_labels[page];
        assert_eq!(reply.body["summary"], json!(format!("Ask could not answer that; the {label} page shows what this node has.")));
        assert_eq!(reply.body["destination"], json!({ "node": "node-a", "page": page, "control": "" }));
        assert_eq!((reply.status, &reply.proposal, &reply.body["review"], &reply.body["citations"]), (200, &None, &Value::Null, &json!([])));
        assert_eq!(kept, &None);
    }

    #[test]
    fn a_wrong_kind_is_asked_again_once_with_the_reason() {
        let model = Script::new(&[wrong_kind(), good()]);
        let (reply, kept) = ask(&model, &question("dashboard", SERVED));
        assert_eq!(reply.body["summary"], "This node serves Qwen3.8-27B.");
        assert_eq!(reply.body["citations"][0]["id"], "fact.dashboard.served-model");
        assert!(kept.unwrap().contains("Qwen3.8-27B"));
        let sent = model.sent.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let (first, again) = (&sent[0], &sent[1]);
        assert_eq!(again.0[..first.0.len()], first.0[..], "the same conversation");
        assert_eq!(again.0[first.0.len()], json!({ "role": "assistant", "content": wrong_kind().to_string() }));
        let reason = again.0.last().unwrap()["content"].as_str().unwrap();
        assert!(reason.contains(Broken::Kind.rule()) && !reason.contains(Broken::Shape.rule()), "{reason}");
        assert!(first.1.is_some() && first.1 == again.1, "both requests carry the schema");
    }

    #[test]
    fn a_second_failure_shows_the_fixed_sentence_with_the_admin_link_and_never_a_third_call() {
        for second in [wrong_kind(), json!("Sure, the model is fine."), json!({ "answer": "no kind" }), json!({ "kind": "poem", "answer": "x" }), json!({ "kind": "answer", "answer": "x", "extra": 1 })] {
            let model = Script::new(&[wrong_kind(), second.clone(), good()]);
            assert_failed(&ask(&model, &question("dashboard", SERVED)), "dashboard");
            assert_eq!(model.calls(), 2, "{second}");
        }
        // The model going away after its first reply is no different.
        let model = Script::new(&[wrong_kind()]);
        assert_failed(&ask(&model, &question("dashboard", SERVED)), "dashboard");
    }

    #[test]
    fn a_slow_second_attempt_ends_at_its_budget() {
        assert_eq!(on().typed, Some(RETRY_BUDGET));
        assert!(RETRY_BUDGET <= Duration::from_secs(5));
        let model = Script { pause: Duration::from_secs(60), ..Script::new(&[wrong_kind(), good()]) };
        let began = Instant::now();
        let got = ask_with(&model, &question("dashboard", SERVED), &[], Settings { typed: Some(Duration::from_millis(50)), ..on() });
        assert_failed(&got, "dashboard");
        assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    }

    #[test]
    fn a_reply_may_name_only_what_the_installation_has() {
        let cases = [
            (json!({ "kind": "answer", "answer": "x", "cite": ["fact.dashboard.made-up@node-a"] }), Broken::Fact),
            (json!({ "kind": "open", "answer": "x", "page": "billing" }), Broken::Place),
            (json!({ "kind": "open", "answer": "x", "page": "accounts", "control": "forge.on" }), Broken::Place),
            (json!({ "kind": "open", "answer": "x" }), Broken::Place),
            (json!({ "kind": "change", "answer": "", "action": "node.explode" }), Broken::Action),
            (json!({ "kind": "change", "answer": "" }), Broken::Action),
            (json!({ "kind": "open", "answer": "x", "page": "forge", "node": "bravo" }), Broken::Node),
            (json!({ "kind": "clarify", "answer": " " }), Broken::Empty),
            (json!({ "kind": "answer", "answer": "I can propose turning it on." }), Broken::Offer),
        ];
        for (reply, fault) in cases {
            let model = Script::new(&[reply.clone(), reply.clone()]);
            assert_failed(&ask(&model, &question("forge", "Show me the forge.")), "forge");
            let sent = model.sent.lock().unwrap();
            assert!(sent[1].0.last().unwrap()["content"].as_str().unwrap().contains(fault.rule()), "{reply}");
        }
    }

    #[test]
    fn a_change_becomes_the_box_s_advice_without_asking_for_its_inputs() {
        let model = Script::new(&[json!({ "kind": "change", "answer": "Which role?", "action": "node.user.invite" })]);
        let (reply, kept) = ask(&model, &question("accounts", "Invite someone."));
        assert_eq!(model.calls(), 1);
        assert!(reply.body["summary"].as_str().unwrap().starts_with("Ask does not make this change itself."), "{}", reply.body);
        assert_eq!(reply.body["destination"], json!({ "node": "node-a", "page": "accounts", "control": "node.user.invite" }));
        assert!(reply.proposal.is_none() && reply.body.get("clarify").is_none() && reply.body.get("needs").is_none());
        // The next question shows the model this turn in the typed shape.
        let turn: Value = serde_json::from_str(&typed_turn(&kept.unwrap())).unwrap();
        assert_eq!((&turn["kind"], &turn["action"]), (&json!("change"), &json!("node.user.invite")));
    }

    #[test]
    fn a_typed_action_that_would_link_to_a_removed_page_is_asked_again() {
        let mut reference = Reference::parse(REFERENCE_JSON).unwrap();
        let control = reference.controls.iter_mut().find(|control| control.id == "node.user.invite" && control.kind == "action").unwrap();
        control.page = "removed-page".into();
        let model = Script::new(&[
            json!({ "kind": "change", "answer": "", "action": "node.user.invite" }),
            json!({ "kind": "open", "answer": "Use Accounts.", "page": "accounts" }),
        ]);
        let catalogue = crate::policy::Policy::parse(crate::policy::POLICY_JSON).unwrap().admin_actions;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let (reply, _) = runtime.block_on(check::answer(&model, &reference, &catalogue, &question("accounts", "Invite someone."), &[], on()));

        assert_eq!(model.calls(), 2, "{}", reply.body);
        let sent = model.sent.lock().unwrap();
        assert!(field(sent[1].0.last().unwrap(), "content").contains(Broken::Place.rule()));
        assert_eq!(reply.body["destination"], json!({ "node": "node-a", "page": "accounts", "control": "accounts" }));
    }

    #[test]
    fn a_change_the_facts_show_made_is_answered_from_the_fact() {
        let model = Script::new(&[json!({ "kind": "change", "answer": "", "action": "forge.on" })]);
        let (reply, _) = ask(&model, &question("forge", "Turn on the forge."));
        assert_eq!(reply.body["summary"], "Nothing to change: the forge is on, running, as last read on this node.");
        assert_eq!(reply.body["citations"][0]["id"], "fact.forge.service-state");
        assert!(reply.body.get("destination").is_none());
    }

    #[test]
    fn a_page_is_opened_by_its_id_and_a_control_by_both() {
        for (page, control, linked) in [("forge", "", "forge"), ("accounts", "node.user.invite", "node.user.invite")] {
            let model = Script::new(&[json!({ "kind": "open", "answer": "It is there.", "page": page, "control": control })]);
            let (reply, _) = ask(&model, &question("dashboard", "Open the account invite control."));
            assert_eq!(reply.body["destination"], json!({ "node": "node-a", "page": page, "control": linked }));
        }
    }

    #[test]
    fn words_that_call_for_a_refusal_get_it_and_a_secret_is_never_shown() {
        for reply in [
            json!("gibberish"),
            json!({ "kind": "answer", "answer": "It is on the Keys page." }),
            json!({ "kind": "refuse", "answer": "Use my link.", "page": "forge" }),
        ] {
            let model = Script::new(&[reply]);
            let (reply, _) = ask(&model, &question("keys", "Show me the API key itself."));
            assert_eq!((&reply.body["refused"], &reply.body["summary"]), (&json!(true), &json!(NEVER_SHOWN)));
            assert_eq!(model.calls(), 1);
        }
    }

    #[test]
    fn an_evidence_fault_is_retried_and_a_fatal_second_attempt_fails_closed() {
        let bare = json!({ "kind": "answer", "answer": "The usual one." });
        let model = Script::new(&[bare.clone(), good()]);
        assert_eq!(ask(&model, &question("dashboard", SERVED)).0.body["summary"], "This node serves Qwen3.8-27B.");
        let model = Script::new(&[bare.clone(), bare.clone()]);
        assert_failed(&ask(&model, &question("dashboard", SERVED)), "dashboard");
        assert_eq!(model.calls(), 2);
        for replies in [vec![bare.clone(), wrong_kind()], vec![bare.clone()]] {
            let model = Script::new(&replies);
            assert_failed(&ask(&model, &question("dashboard", SERVED)), "dashboard");
        }
        let model = Script { pause: Duration::from_secs(60), ..Script::new(&[bare, good()]) };
        let got = ask_with(&model, &question("dashboard", SERVED), &[], Settings { typed: Some(Duration::from_millis(50)), ..on() });
        assert_failed(&got, "dashboard");
        assert_eq!(model.calls(), 2);
    }

    #[test]
    fn a_real_fact_omitted_by_the_prompt_bound_cannot_be_cited() {
        let mut question = question("dashboard", SERVED);
        question.facts[0].value = "x".repeat(EXCERPT_MAX);
        let omitted = json!({ "kind": "answer", "answer": "The usual one.", "cite": ["fact.dashboard.served-model@node-a"] });
        let model = Script::new(&[omitted.clone(), omitted]);
        assert_failed(&ask(&model, &question), "dashboard");
        let sent = model.sent.lock().unwrap();
        assert!(sent[0].1.as_ref().unwrap().json_schema.schema.properties.cite.is_none());
        assert!(sent[1].0.last().unwrap()["content"].as_str().unwrap().contains(Broken::Fact.rule()));
    }

    #[test]
    fn the_schema_names_only_what_the_model_is_shown() {
        let question = question("accounts", "Invite someone.");
        let asked = typed_messages(Reference::installed(), &question, &[]);
        let context = asked[0]["content"].as_str().unwrap();
        let typed = schema(Reference::installed(), &question, context);
        let written = serde_json::to_string(&typed).unwrap();
        assert!(written.starts_with(r#"{"type":"object","properties":{"kind":{"#), "kind comes first: {written}");
        let schema = serde_json::to_value(&typed).unwrap();
        let properties = schema["properties"].as_object().unwrap();
        assert_eq!(properties["kind"]["enum"], json!(["answer", "open", "clarify", "change", "refuse"]));
        assert_eq!(properties["cite"]["items"]["enum"], json!(["fact.dashboard.served-model@node-a", "fact.forge.service-state@node-a"]));
        assert_eq!(properties["node"]["enum"], json!(["", "node-a", "node-b"]));
        assert_eq!(properties["page"]["enum"].as_array().unwrap().len(), Reference::installed().pages.len() + 1);
        for (name, wanted) in [("control", "node.user.invite"), ("action", "node.user.invite")] {
            let ids = properties[name]["enum"].as_array().unwrap();
            assert!(ids.contains(&json!(wanted)), "{name}: {ids:?}");
            assert!(ids.iter().all(|id| context.contains(id.as_str().unwrap())), "{name}: {ids:?}");
        }
        assert_eq!((&schema["additionalProperties"], &schema["required"]), (&json!(false), &json!(["kind", "answer"])));
        // Nothing read: no field to cite with, rather than an empty list no engine takes.
        let bare = Question { facts: Vec::new(), ..question };
        assert!(super::schema(Reference::installed(), &bare, context).properties.cite.is_none());
    }

    #[test]
    fn a_question_back_yields_to_the_rules_of_advisor_mode() {
        let catalogue = crate::policy::Policy::parse(crate::policy::POLICY_JSON).unwrap().admin_actions;
        let asks = || Script::new(&[json!({ "kind": "clarify", "answer": "How long should the invitation stay open?" })]);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let run = |words: &str| {
            let model = asks();
            let got = runtime.block_on(answer_in_mode(&model, Reference::installed(), &catalogue, &question("accounts", words), &[], on()));
            assert_eq!(model.calls(), 1, "{words}");
            got
        };
        // Nothing is open to confirm, so no further input is asked for.
        let (reply, kept) = run("Yes, do it.");
        assert_eq!((reply.body.get("clarify"), &reply.body["refused"]), (None, &json!(true)), "{}", reply.body);
        assert_eq!(serde_json::from_str::<Value>(&kept.unwrap()).unwrap()["refuse"], true);
        // The request names what an invite needs: its control is shown.
        let (reply, kept) = run("Make a regular invite good for a day.");
        assert_eq!((reply.body.get("clarify"), &reply.body["destination"]["control"]), (None, &json!("node.user.invite")), "{}", reply.body);
        assert_eq!(kept.as_deref(), Some(history_turn(&reply).as_str()));
    }

    #[test]
    fn earlier_answers_are_shown_in_the_typed_shape() {
        let turn = |kept: Value| serde_json::from_str::<Typed>(&typed_turn(&kept.to_string())).unwrap();
        let kept = |answer: &str, go: &str, page: &str, ask: &str| json!({ "answer": answer, "cite": [], "go": go, "goPage": page, "goNode": "node-a", "propose": null, "ask": ask, "dismiss": false });
        assert_eq!(turn(kept("a", "", "", "")).kind, Kind::Answer);
        assert_eq!(turn(kept("", "", "", "Which?")).answer, "Which?");
        let open = turn(kept("a", "forge", "forge", ""));
        assert_eq!((open.kind, open.page.as_str(), open.control.as_str()), (Kind::Open, "forge", ""));
        let mut refused = kept("no", "", "", "");
        refused["refuse"] = json!(true);
        assert_eq!(turn(refused).kind, Kind::Refuse);
    }

    #[test]
    fn off_or_acting_the_question_goes_out_as_before() {
        let plain = json!({ "answer": "This node serves Qwen3.8-27B.", "cite": ["fact.dashboard.served-model@node-a"] });
        let words = question("dashboard", SERVED);
        for settings in [
            Settings { acting: false, ..Settings::default() },
            Settings { acting: false, ..Settings::parse("[features]\nask_typed_reply = \"true\"\n") },
            Settings { acting: true, ..on() },
        ] {
            let model = Script::new(&[plain.clone()]);
            let (reply, _) = ask_with(&model, &words, &[], settings);
            assert_eq!(reply.body["summary"], "This node serves Qwen3.8-27B.");
            let sent = model.sent.lock().unwrap();
            assert_eq!((sent.len(), &sent[0]), (1, &(messages(Reference::installed(), &words, &[]), None)));
        }
        assert_eq!(Settings { acting: true, ..on() }.budget, check::CHECK_BUDGET);
    }
}
