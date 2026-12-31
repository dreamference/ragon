//! The approvals waiting on one connection to an app-server, and what an answer to them is held to.
//!
//! A card shows a request and what its item says (`seen`), and sends both back beside its answer.
//! The last component on this side follows the same connection with [`Asked`], checks the answer
//! against it, takes `seen` off and passes the answer on, under one lock: the page's relay
//! (`relay.rs`), also to a linked computer, and the sync agent (`ragon-sync`).
//!
//! The app-server fixes what it will do before it asks, and never uses a request id twice. So what an
//! item said when its approval was asked is what an answer is about; a later message can only
//! withdraw it. The same rule as `Asked` of `desktop/ui/src/approval-scope.ts` and of
//! `static/phone.js`; all three are held to `vectors/approval-scope.json` and `vectors/remote-approval.json`.

use std::collections::HashMap;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

const COMMAND: &str = "item/commandExecution/requestApproval";
const FILE_CHANGE: &str = "item/fileChange/requestApproval";
const PERMISSIONS: &str = "item/permissions/requestApproval";
const APPROVALS: &[&str] = &[COMMAND, FILE_CHANGE, PERMISSIONS, "execCommandApproval", "applyPatchApproval"];
const PATCHED: &str = "item/fileChange/patchUpdated";
/// Items kept with what they say, for the requests that may name them: the newest, and those in
/// progress before the others.
const MAX_ITEMS: usize = 256;
/// Items kept by their id alone, once they are not among those: that one is over must not be forgotten.
const MAX_ENDED: usize = 65536;

/// The refusal of an approval of what is not asked any more; the desktop app says the same.
pub const CHANGED: &str = "this request has changed since it was shown";
/// The refusal of an answer with a field its request does not take; the desktop app says the same.
pub const MISFIT: &str = "this answer does not fit the request that waits";

/// What an item will do, as far as a card shows it, or `None` when that cannot be read.
type Evidence = Option<Value>;
/// An item by its thread, turn and id.
type Key = (String, String, String);

/// The state of an item, as far as an approval cares: it is over, or its state is missing or not a known word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Running,
    Over,
    Unreadable,
}

/// The kinds of item a request asks about, and every other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Command,
    Changes,
    Other,
}

impl Kind {
    /// `None` when the item does not say it.
    fn of(item: &Value) -> Option<Self> {
        item.get("type").and_then(Value::as_str).map(|name| match name {
            "commandExecution" => Self::Command,
            "fileChange" => Self::Changes,
            _ => Self::Other,
        })
    }

    /// Whether a request of this method cannot be about such an item. One for permissions can be about any.
    fn misses(self, method: &str) -> bool {
        (method == COMMAND && self != Self::Command) || (method == FILE_CHANGE && self != Self::Changes)
    }
}

/// What is known of an item: what it says, and its state; none was told by a list of changes alone.
#[derive(Clone)]
struct Known {
    evidence: Evidence,
    state: Option<State>,
    kind: Kind,
    /// What it said when it could last be read: one that is over begins again only as this; `None`: as nothing.
    last: Evidence,
}

impl Known {
    /// An item of which only this much is known.
    fn only(state: Option<State>) -> Self {
        Self { evidence: None, state, kind: Kind::Other, last: None }
    }

    /// The same item, once a message about it could not be read.
    fn unread(self) -> Self {
        Self { evidence: None, state: Some(State::Unreadable), ..self }
    }

    /// Its state, when that is not in progress.
    fn closed(&self) -> Option<State> {
        self.state.filter(|state| *state != State::Running)
    }
}

/// What a message says of the state of its item.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
    /// What the item's own `status` says, which is a required field of each kind that can ask.
    Status,
    /// Nothing: a list of changes has no state.
    Nothing,
    /// That it is over, whatever the item says.
    End,
    /// What a thread described as a whole says: from before what is known, or after.
    Snapshot,
}

struct Waiting {
    method: String,
    params: Value,
    key: Key,
    /// What the server routes its answer by, within the turn.
    call: String,
    /// What the item said when this was asked: `Some(None)` once that is withdrawn, `None` if it said nothing.
    evidence: Option<Evidence>,
    /// Its item is not in progress, or was not once while this waited.
    closed: Option<State>,
}

/// An approval that a newer request took the place of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    /// Its request id, as JSON text.
    pub key: String,
    pub id: Value,
    pub thread: String,
}

impl Ended {
    /// What tells a page so: the app-server says the same of a request that ends.
    pub fn notice(&self) -> Value {
        json!({ "method": "serverRequest/resolved", "params": { "threadId": self.thread, "requestId": self.id } })
    }
}

#[derive(Default)]
pub struct Asked {
    /// The newest message of each item, oldest first.
    items: Vec<(Key, Known)>,
    /// The items that `items` has no place for, each with how it is closed; `None` for one of another
    /// kind than a request asks about.
    ended: HashMap<Key, Option<State>>,
    /// Not even all ids could be kept: an item that is not known may be one that is over.
    lost: bool,
    /// The approvals waiting, by request id (JSON text), whatever their thread.
    waiting: HashMap<String, Waiting>,
}

fn id_of(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

fn present(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !value.is_null())
}

/// Whether an object has no field beside these, except absent ones.
fn only(value: &Map<String, Value>, known: &[&str]) -> bool {
    value.iter().all(|(key, value)| value.is_null() || known.contains(&key.as_str()))
}

/// One change without its text; `None` when any part of it is not understood.
fn operation(change: &Value) -> Option<Value> {
    let change = change.as_object()?;
    let path = change.get("path")?.as_str().filter(|path| !path.trim().is_empty())?;
    change.get("diff")?.as_str()?;
    let kind = change.get("kind")?.as_object()?;
    let name = kind.get("type")?.as_str()?;
    let fields: &[&str] = match name {
        "add" | "delete" => &["type"],
        "update" => &["type", "move_path"],
        _ => return None,
    };
    if !only(change, &["path", "kind", "diff"]) || !only(kind, fields) {
        return None;
    }
    let mut said = json!({ "path": path, "kind": { "type": name } });
    if let Some(to) = kind.get("move_path").filter(|to| !to.is_null()) {
        to.as_str().filter(|to| !to.trim().is_empty())?;
        said["kind"]["move_path"] = to.clone();
    }
    Some(said)
}

/// What an item says; `None` when it cannot be read, or is of a kind no request asks about. The only
/// place that decides whether an item can be read.
fn evidence_of(item: &Value) -> Evidence {
    match Kind::of(item)? {
        Kind::Command => item.get("command").filter(|command| command.is_string()).map(|command| json!({ "command": command })),
        Kind::Changes => {
            let changes = item.get("changes").and_then(Value::as_array).filter(|changes| !changes.is_empty())?;
            changes.iter().map(operation).collect::<Option<Vec<Value>>>().map(|changes| json!({ "changes": changes }))
        }
        Kind::Other => None,
    }
}

fn state_of(item: &Value) -> State {
    match item.get("status").and_then(Value::as_str) {
        Some("inProgress") => State::Running,
        Some("completed" | "failed" | "declined") => State::Over,
        _ => State::Unreadable,
    }
}

/// Whether an answer holds only what an approval of this method takes. The app-server reads an answer
/// by the method and drops the rest, so a word of refusal beside a grant would still grant. Both rules
/// are held to `vectors/approval-answers.json`, as `approval-scope.ts` is.
fn fits(method: &str, answer: &Value) -> bool {
    let fields: &[&str] = if method == PERMISSIONS { &["permissions", "scope"] } else { &["decision"] };
    answer.as_object().is_none_or(|answer| answer.keys().all(|field| fields.contains(&field.as_str())))
}

/// Whether an answer saves a rule that lets a host through: any host rule that does not say `deny`.
/// The app-server knows the rule by one name in the answers of today and by another in the older ones.
/// `allowsHost` in the editor's `answers.ts` is held to the same cases (`hosts` of `approval-answers.json`).
pub fn allows_host(answer: &Value) -> bool {
    let Some(decision) = answer.get("decision").and_then(Value::as_object) else { return false };
    ["applyNetworkPolicyAmendment", "network_policy_amendment"]
        .iter()
        .filter_map(|rule| decision.get(*rule))
        .any(|rule| rule.pointer("/network_policy_amendment/action").and_then(Value::as_str) != Some("deny"))
}

/// Whether an answer that fits refuses an approval of this method, and does nothing else.
fn refuses(method: &str, answer: &Value) -> bool {
    let decision = answer.get("decision");
    let word = decision.and_then(Value::as_str);
    match method {
        COMMAND | FILE_CHANGE => matches!(word, Some("decline" | "cancel")),
        PERMISSIONS => {
            answer.get("permissions").and_then(Value::as_object).is_some_and(Map::is_empty) && answer.get("scope").is_none_or(|scope| scope == "turn")
        }
        "execCommandApproval" | "applyPatchApproval" => {
            let only = |value: Option<&Value>, field: &str| value.and_then(Value::as_object).filter(|value| value.len() == 1).and_then(|value| value.get(field)).cloned();
            word == Some("abort") || only(only(decision, "denied").as_ref(), "rejection").is_some_and(|why| why.is_string())
        }
        _ => false,
    }
}

impl Asked {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Takes in one message of the server, in the order they came. Returns the approvals that a newer
    /// request took the place of.
    pub fn take(&mut self, message: &Value) -> Vec<Ended> {
        let params = message.get("params").unwrap_or(&Value::Null);
        match (message.get("method").and_then(Value::as_str), message.get("id")) {
            (Some(method), Some(id)) => return self.ask(id, method, params),
            (Some(method), None) => self.notice(method, params),
            (None, _) => {
                if let Some(thread) = message.pointer("/result/thread").filter(|thread| thread.is_object()) {
                    self.snapshot(thread);
                }
            }
        }
        Vec::new()
    }

    fn known(&self, key: &Key) -> Option<Known> {
        let kept = self.items.iter().find(|(of, _)| of == key).map(|(_, known)| known.clone());
        kept.or_else(|| self.ended.get(key).map(|state| Known::only(*state))).or_else(|| self.lost.then(|| Known::only(Some(State::Unreadable))))
    }

    fn ask(&mut self, id: &Value, method: &str, params: &Value) -> Vec<Ended> {
        let key = id.to_string();
        let mut ended = Vec::new();
        let mut before = self.waiting.remove(&key);
        if let Some(older) = before.take_if(|older| older.method != method || older.params != *params) {
            ended.push(Ended { key: key.clone(), id: id.clone(), thread: older.key.0 });
        }
        if !APPROVALS.contains(&method) {
            return ended;
        }
        let first = |one: &str, other: &str| Some(id_of(params.get(one))).filter(|id| !id.is_empty()).unwrap_or(id_of(params.get(other))).to_string();
        let item: Key = (first("threadId", "conversationId"), id_of(params.get("turnId")).to_string(), first("itemId", "callId"));
        let call = Some(id_of(params.get("approvalId"))).filter(|id| !id.is_empty()).unwrap_or(&item.2).to_string();
        // The server keeps one waiting question for each call of a turn: an answer to an older one would reach this one.
        if method != PERMISSIONS && !call.is_empty() {
            self.waiting.retain(|other, entry| {
                let replaced = entry.method != PERMISSIONS && entry.key.0 == item.0 && entry.key.1 == item.1 && entry.call == call;
                if replaced {
                    ended.push(Ended { key: other.clone(), id: serde_json::from_str(other).unwrap_or_default(), thread: item.0.clone() });
                }
                !replaced
            });
        }
        let named = !item.0.is_empty() && !item.1.is_empty() && !item.2.is_empty();
        let known = if named { self.known(&item) } else { None };
        // The app-server says that a change began before it asks about it: one it only listed is not known to be in progress.
        let state = known.as_ref().and_then(|known| known.state.or((method == FILE_CHANGE).then_some(State::Unreadable)));
        let missed = known.as_ref().is_some_and(|known| known.kind.misses(method)).then_some(State::Unreadable);
        let closed = before.as_ref().and_then(|before| before.closed).or(state.filter(|state| *state != State::Running)).or(missed);
        let now = known.map(|known| known.evidence);
        // Sent again as it was (a thread opened again): what was withdrawn stays so.
        let evidence = match before.and_then(|before| before.evidence) {
            Some(before) => Some(before.filter(|before| now.as_ref().and_then(Option::as_ref) == Some(before))),
            None => now,
        };
        self.waiting.insert(key, Waiting { method: method.to_string(), params: params.clone(), key: item, call, evidence, closed });
        ended
    }

    fn notice(&mut self, method: &str, params: &Value) {
        let thread = id_of(params.get("threadId"));
        let cut = present(params.get("truncated"));
        match method {
            "serverRequest/resolved" => {
                if let Some(id) = params.get("requestId") {
                    self.waiting.remove(&id.to_string());
                }
            }
            "item/started" | "item/completed" | PATCHED => {
                let turn = id_of(params.get("turnId"));
                if cut {
                    let named = Some(id_of(params.get("itemId"))).filter(|id| !id.is_empty()).unwrap_or(id_of(params.pointer("/item/id")));
                    self.unread(thread, turn, named);
                } else if method == PATCHED {
                    self.tell(thread, turn, &json!({ "type": "fileChange", "id": params.get("itemId"), "changes": params.get("changes") }), Said::Nothing);
                } else {
                    let said = if method == "item/completed" { Said::End } else { Said::Status };
                    self.tell(thread, turn, params.get("item").unwrap_or(&Value::Null), said);
                }
            }
            "turn/started" | "turn/completed" => {
                let turn = Some(id_of(params.pointer("/turn/id"))).filter(|id| !id.is_empty()).unwrap_or(id_of(params.get("turnId")));
                match params.pointer("/turn/items") {
                    _ if cut => self.unread(thread, turn, ""),
                    None | Some(Value::Null) => {}
                    Some(Value::Array(items)) => items.iter().for_each(|item| self.tell(thread, turn, item, Said::Status)),
                    Some(_) => self.unread(thread, turn, ""),
                }
                // The server withdraws what a turn asked when it ends and when another begins.
                self.waiting.retain(|_, entry| {
                    let (of, on, _) = &entry.key;
                    let over = if method == "turn/completed" { turn.is_empty() || on == turn } else { !turn.is_empty() && !on.is_empty() && on != turn };
                    !(over && (thread.is_empty() || of == thread))
                });
            }
            _ => {}
        }
    }

    /// A thread as the server describes it (`thread/resume`, `thread/read`): from before what is
    /// known, or after. An item told otherwise is not known.
    fn snapshot(&mut self, described: &Value) {
        let thread = id_of(described.get("id"));
        for turn in described.get("turns").and_then(Value::as_array).into_iter().flatten() {
            for item in turn.get("items").and_then(Value::as_array).into_iter().flatten() {
                self.tell(thread, id_of(turn.get("id")), item, Said::Snapshot);
            }
        }
    }

    fn tell(&mut self, thread: &str, turn: &str, item: &Value, said: Said) {
        let id = id_of(item.get("id"));
        // One that does not say whose it is may be about any.
        if thread.is_empty() || turn.is_empty() || id.is_empty() {
            return self.unread(thread, turn, id);
        }
        let key: Key = (thread.to_string(), turn.to_string(), id.to_string());
        let known = self.known(&key);
        // One that does not say its kind is taken for the one it was.
        let typed = Kind::of(item);
        let kind = typed.or(known.as_ref().map(|known| known.kind)).unwrap_or(Kind::Other);
        if typed == Some(Kind::Other) && known.as_ref().is_none_or(|known| known.kind == Kind::Other) {
            if known.is_none() {
                self.forget(key.clone(), None);
            }
            return self.withdraw(|entry| entry.key == key, &None, known.and_then(|known| known.closed()), Some(kind));
        }
        let mut evidence = evidence_of(item);
        let mut state = match said {
            Said::Nothing => known.as_ref().and_then(|known| known.state),
            Said::End => Some(State::Over),
            Said::Status | Said::Snapshot => Some(state_of(item)),
        };
        let mut last = evidence.clone().or(known.as_ref().and_then(|known| known.last.clone()));
        if let Some(known) = known {
            let over = known.state == Some(State::Over) || state == Some(State::Over);
            // Whether this can be the one that was known: what it says now is what it said last, or cannot be read.
            let itself = known.last.is_some() && (evidence.is_none() || known.last == evidence);
            if known.kind != kind {
                // Another kind of item under the id is another operation.
                state = Some(if over { State::Over } else { State::Unreadable });
                last = None;
            } else if said == Said::Snapshot {
                if known.evidence != evidence {
                    evidence = None;
                }
                // An end stays one, and nothing else makes up for a state that is not known.
                if known.state.is_some() && known.state != state {
                    state = Some(if over { State::Over } else { State::Unreadable });
                }
                last = known.last.filter(|_| itself);
            } else if let Some(closed) = known.closed() {
                // It begins again only as what it was: the server asks again about a command that the sandbox refused.
                if state == Some(State::Running) && !(itself && evidence.is_some()) {
                    state = Some(closed);
                }
                last = known.last.filter(|_| itself);
            }
        }
        let known = Known { evidence: evidence.clone(), state, kind, last };
        let closed = known.closed();
        self.keep(key.clone(), known);
        self.withdraw(|entry| entry.key == key, &evidence, closed, Some(kind));
    }

    fn keep(&mut self, key: Key, known: Known) {
        self.items.retain(|(of, _)| *of != key);
        self.items.push((key, known));
        if self.items.len() > MAX_ITEMS {
            let gone = self.items.iter().position(|(_, known)| known.state != Some(State::Running)).unwrap_or(0);
            let (key, known) = self.items.remove(gone);
            self.forget(key, Some(known.closed().unwrap_or(State::Unreadable)));
        }
    }

    /// Keeps no more of an item than its id and how it is closed.
    fn forget(&mut self, key: Key, state: Option<State>) {
        if self.ended.len() < MAX_ENDED || self.ended.contains_key(&key) {
            self.ended.insert(key, state);
        } else {
            self.lost = true;
        }
    }

    /// Nothing is known any more of the items this names; an empty name is any.
    fn unread(&mut self, thread: &str, turn: &str, item: &str) {
        let about = |(of, on, id): &Key| {
            (thread.is_empty() || of == thread) && (turn.is_empty() || on.is_empty() || on == turn) && (item.is_empty() || id.is_empty() || id == item)
        };
        self.items.iter_mut().filter(|(key, _)| about(key)).for_each(|(_, known)| *known = known.clone().unread());
        let key: Key = (thread.to_string(), turn.to_string(), item.to_string());
        if !thread.is_empty() && !turn.is_empty() && !item.is_empty() {
            let known = self.known(&key).unwrap_or(Known::only(None));
            self.keep(key, known.unread());
        }
        self.withdraw(|entry| about(&entry.key), &None, Some(State::Unreadable), None);
    }

    /// News of the item these requests are about: what they showed goes when it says otherwise, and
    /// one that is closed stays so. `kind`: what the item is, when the news says it.
    fn withdraw(&mut self, from: impl Fn(&Waiting) -> bool, evidence: &Evidence, closed: Option<State>, kind: Option<Kind>) {
        for entry in self.waiting.values_mut().filter(|entry| from(entry)) {
            if entry.evidence.as_ref().is_some_and(|shown| shown != evidence) {
                entry.evidence = Some(None);
            }
            let missed = kind.is_some_and(|kind| kind.misses(&entry.method)).then_some(State::Unreadable);
            entry.closed = entry.closed.or(closed).or(missed);
        }
    }

    /// The thread, method and parameters of a waiting approval.
    pub fn request(&self, id: &Value) -> Option<(&str, &str, &Value)> {
        self.waiting.get(&id.to_string()).map(|entry| (entry.key.0.as_str(), entry.method.as_str(), &entry.params))
    }

    /// What a card shows of a waiting approval; `None` when it does not wait.
    pub fn seen(&self, id: &Value) -> Option<Value> {
        let entry = self.waiting.get(&id.to_string())?;
        let wants = match entry.method.as_str() {
            FILE_CHANGE => Some("changes"),
            COMMAND if id_of(entry.params.get("command")).is_empty() => Some("command"),
            _ => None,
        };
        let item = entry.evidence.as_ref().and_then(Option::as_ref).filter(|item| wants.is_some_and(|wants| item.get(wants).is_some()));
        let mut seen = json!({ "method": entry.method, "params": entry.params, "item": item });
        // Only when its item is not in progress.
        if let Some(closed) = entry.closed {
            seen["state"] = json!(if closed == State::Over { "over" } else { "unreadable" });
        }
        Some(seen)
    }

    /// Whether an approval of what a card showed may still be given.
    pub fn passes(&self, id: &Value, seen: &Value) -> bool {
        self.seen(id).is_some_and(|now| *seen == now && now.get("state").is_none() && (now["method"] != FILE_CHANGE || !now["item"].is_null()))
    }

    /// Why an answer is not passed on, if so: asked by the last component on this side, which holds
    /// this from here until the answer is sent. An approval says what its card showed (`seen`); a
    /// refusal of the request that waits always may.
    pub fn refusal(&self, message: &Value) -> Option<&'static str> {
        let id = message.get("id")?;
        // The app-server takes a message with both for an answer.
        if message.get("method").is_some() || (present(message.get("error")) && message.get("result").is_none()) {
            return None;
        }
        let waits = self.waiting.get(&id.to_string());
        if let (Some(entry), Some(answer)) = (waits, message.get("result")) {
            if !fits(&entry.method, answer) {
                return Some(MISFIT);
            }
            if refuses(&entry.method, answer) {
                return None;
            }
        }
        let seen = message.get("seen").filter(|seen| !seen.is_null());
        // Another kind of question may wait under the id by now: only an answer that approves nothing goes to it.
        let approves = message.get("result").is_some_and(|result| present(result.get("decision")) || present(result.get("permissions")));
        if seen.is_none() && !approves && waits.is_none() {
            return None;
        }
        (!seen.is_some_and(|seen| self.passes(id, seen))).then_some(CHANGED)
    }

    /// `refusal` for an answer without `seen`: a phone bridge writes its question from the request.
    /// Its approval is for that request while what it asks for still waits.
    pub fn refusal_unseen(&self, message: &Value) -> Option<&'static str> {
        let refused = self.refusal(message);
        if refused == Some(MISFIT) {
            return refused;
        }
        let (id, answer) = (message.get("id")?, message.get("result")?);
        let entry = self.waiting.get(&id.to_string()).filter(|entry| message.get("method").is_none() && !refuses(&entry.method, answer))?;
        let now = self.seen(id).filter(|_| APPROVALS.contains(&entry.method.as_str()))?;
        (!self.passes(id, &now)).then_some(CHANGED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vectors(name: &str) -> Value {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("vectors").join(name);
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }

    /// A connection on which these messages came, one after another.
    fn after<'a>(messages: impl IntoIterator<Item = &'a Value>) -> Asked {
        let mut asked = Asked::default();
        for message in messages {
            match message.get("snapshot") {
                Some(items) => asked.take(&json!({ "id": "read", "result": { "thread": { "id": "t1", "turns": [{ "id": "u1", "items": items }] } } })),
                None => asked.take(message),
            };
        }
        asked
    }

    fn list(value: &Value) -> &Vec<Value> {
        value.as_array().unwrap()
    }

    /// A case's request, under id 7.
    fn request(case: &Value) -> Value {
        let mut request = case["request"].clone();
        request["id"] = json!(7);
        request
    }

    /// Whether an approval of what a card shows now would be sent.
    fn open(asked: &Asked) -> bool {
        asked.seen(&json!(7)).is_some_and(|seen| asked.passes(&json!(7), &seen))
    }

    #[test]
    fn an_approval_is_sent_only_for_what_its_request_asks_now() {
        let orders = vectors("approval-scope.json")["orders"].clone();
        assert!(list(&orders).len() > 25);
        for case in list(&orders) {
            let name = &case["name"];
            let mut asked = after(list(&case["before"]));
            assert_eq!(asked.seen(&json!(7)).as_ref(), Some(&case["seen"]), "{name}");
            let answer = |decision: &str| json!({ "id": 7, "result": { "decision": decision }, "seen": case["seen"] });
            assert_eq!(asked.refusal(&answer("accept")).is_none(), case["approve"] == true, "{name}");
            let ended: Vec<Ended> = list(&case["after"]).iter().flat_map(|message| asked.take(message)).collect();
            assert_eq!(asked.refusal(&answer("accept")).is_none(), case["passes"] == true, "{name}");
            let declined = asked.refusal(&json!({ "id": 7, "result": { "decision": "decline" } })).is_none();
            assert_eq!(declined, case["declines"] == true, "{name}: a refusal needs nothing shown, only a request that waits and that takes it");
            assert_eq!(asked.refusal(&json!({ "id": 7, "result": { "decision": "accept" } })), Some(CHANGED), "{name}: whatever waits under the id by now");
            for ended in ended {
                assert_eq!(ended.notice(), json!({ "method": "serverRequest/resolved", "params": { "threadId": "t1", "requestId": 7 } }), "{name}");
            }
        }
    }

    #[test]
    fn what_an_item_said_is_read_as_the_cards_read_it() {
        for case in list(&vectors("approval-scope.json")["newest"]) {
            let (steps, request) = (list(&case["steps"]), request(case));
            // A command that nobody knows is not shown whole: the card does not offer it.
            let known = |asked: &Asked| request["method"] == FILE_CHANGE || asked.seen(&json!(7)).is_some_and(|seen| !seen["item"].is_null() || request["params"]["command"].is_string());
            let now = after(steps.iter().chain([&request]));
            assert_eq!(now.seen(&json!(7)).unwrap().get("state"), case.get("state"), "{}", case["name"]);
            assert_eq!(open(&now) && known(&now), case["approve"] == true, "{}", case["name"]);
            let late = after(steps[..1].iter().chain([&request]).chain(&steps[1..]));
            assert_eq!(open(&late) && known(&late), case["waiting"] == true, "{}, while it waits", case["name"]);
        }
    }

    #[test]
    fn what_a_page_elsewhere_showed_is_held_to_the_same_cases_as_the_desktop_app_holds_it() {
        let remote = vectors("remote-approval.json");
        assert!(list(&remote["seen"]).len() > 15);
        for case in list(&remote["seen"]) {
            let asked = after(list(&case["steps"]).iter().chain([&request(case)]));
            assert_eq!(Value::Bool(asked.passes(&json!(7), &case["seen"])), case["current"], "{}", case["name"]);
        }
    }

    #[test]
    fn a_message_that_cannot_be_read_leaves_nothing_known_of_what_it_may_be_about() {
        let item = json!({ "type": "fileChange", "id": "f", "status": "inProgress", "changes": [{ "path": "a.ts", "kind": { "type": "add" }, "diff": "" }] });
        let about = |method: &str, more: Value| {
            let mut params = json!({ "threadId": "t", "turnId": "u" });
            params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({ "method": method, "params": params })
        };
        let started = about("item/started", json!({ "item": item }));
        let mut asks = about(FILE_CHANGE, json!({ "itemId": "f" }));
        asks["id"] = json!(7);
        let known = |message: &Value| [open(&after([&started, message, &asks])), open(&after([&started, &asks, message]))];
        for message in [
            about("item/completed", json!({})),
            about("item/completed", json!({ "item": { "type": "fileChange", "changes": [] } })),
            about("item/completed", json!({ "item": { "id": "f" } })),
            about("item/completed", json!({ "item": { "type": "agentMessage", "id": "f" } })),
            about("item/completed", json!({ "turnId": null, "item": item })),
            about("item/completed", json!({ "threadId": null, "item": item })),
            about(PATCHED, json!({ "changes": [] })),
            about(PATCHED, json!({ "itemId": "f", "changes": "none" })),
            about("turn/started", json!({ "truncated": 9 })),
            about("turn/started", json!({ "turn": { "id": "u", "items": "none" } })),
            about("turn/started", json!({ "turn": { "id": "u", "items": [7] } })),
            json!({ "id": 1, "result": { "thread": { "id": "t", "turns": [{ "id": "u", "items": [{ "type": "fileChange" }] }] } } }),
            json!({ "id": 1, "result": { "thread": { "id": "t", "turns": [{ "items": [item] }] } } }),
        ] {
            assert_eq!(known(&message), [false, false], "{message}");
        }
        for message in [
            about("item/completed", json!({ "itemId": "g", "truncated": 9 })),
            about("item/completed", json!({ "item": { "type": "agentMessage", "id": "g" } })),
            about("item/completed", json!({ "turnId": "u0", "item": { "id": "f" } })),
            about("turn/started", json!({ "turn": { "id": "u", "items": null } })),
            about("item/agentMessage/delta", json!({ "itemId": "f", "delta": "x" })),
        ] {
            assert_eq!(known(&message), [true, true], "{message}");
        }
    }

    #[test]
    fn an_answer_that_does_not_say_what_was_shown_is_no_approval() {
        let command = json!({ "id": 7, "method": COMMAND, "params": { "threadId": "t", "turnId": "u", "itemId": "c", "command": "ls" } });
        let asked = after([&command]);
        let seen = asked.seen(&json!(7)).unwrap();
        for result in [json!({ "decision": "accept" }), json!({ "decision": "acceptForSession" }), json!({}), Value::Null] {
            assert_eq!(asked.refusal(&json!({ "id": 7, "result": result })), Some(CHANGED), "{result}");
            assert_eq!(asked.refusal(&json!({ "id": 7, "result": result, "seen": seen })), None, "{result}");
        }
        for other in [
            json!({ "id": 7, "error": { "code": 1 } }),
            json!({ "id": 9, "result": { "answers": {} } }),
            json!({ "id": 7, "method": "turn/start" }),
            json!({ "method": "initialized" }),
        ] {
            assert_eq!(asked.refusal(&other), None, "{other}");
        }
        assert_eq!(asked.refusal(&json!({ "id": 9, "result": { "decision": "accept" }, "seen": seen })), Some(CHANGED), "not asked");
    }

    /// The answers of `vectors/approval-answers.json`, which the desktop app is held to as well.
    struct Table {
        rows: Vec<Value>,
        never: Vec<Value>,
    }

    impl Table {
        fn read() -> Self {
            let table = vectors("approval-answers.json");
            Table { rows: list(&table["methods"]).clone(), never: list(&table["never"]).clone() }
        }

        fn approvals(&self) -> Vec<&Value> {
            self.rows.iter().filter(|row| row["approval"] == true).collect()
        }

        /// Each answer that refuses some request, and each that refuses none.
        fn words(&self) -> Vec<&Value> {
            self.rows.iter().flat_map(|row| list(&row["refuses"])).chain(&self.never).collect()
        }
    }

    /// A connection on which a request of this method waits under id 7; without a method it is none.
    fn waiting_for(method: Option<&str>) -> Asked {
        let about = json!({ "threadId": "t1", "turnId": "u1", "itemId": "i1", "command": "ls", "permissions": { "network": { "enabled": true } } });
        // The item it is about: a command for a command, else a change.
        let item = if method == Some(COMMAND) {
            json!({ "type": "commandExecution", "id": "i1", "status": "inProgress", "command": "ls" })
        } else {
            json!({ "type": "fileChange", "id": "i1", "status": "inProgress", "changes": [{ "path": "a.ts", "kind": { "type": "add" }, "diff": "" }] })
        };
        let mut request = json!({ "id": 7, "params": about });
        if let Some(method) = method {
            request["method"] = json!(method);
        }
        after([&json!({ "method": "item/started", "params": { "threadId": "t1", "turnId": "u1", "item": item } }), &request])
    }

    /// Whether an answer is sent, first without what a card showed, then with what one shows now.
    fn sent(asked: &Asked, answer: &Value) -> [bool; 2] {
        let mut message = answer.clone();
        message["id"] = json!(7);
        let bare = asked.refusal(&message).is_none();
        message["seen"] = asked.seen(&json!(7)).unwrap_or_default();
        [bare, asked.refusal(&message).is_none()]
    }

    #[test]
    fn a_rule_that_lets_a_host_through_is_known_by_either_name() {
        let cases = vectors("approval-answers.json");
        assert!(list(&cases["hosts"]).len() >= 10);
        for case in list(&cases["hosts"]) {
            assert_eq!(allows_host(&case["answer"]), case["allows"] == true, "{}", case["name"]);
        }
    }

    #[test]
    fn a_word_of_refusal_counts_only_for_the_method_of_the_request_that_waits() {
        let table = Table::read();
        assert_eq!(table.approvals().len(), 5);
        for row in table.approvals() {
            let asked = waiting_for(row["method"].as_str());
            let fields = list(&row["fields"]);
            for answer in table.words() {
                let refused = list(&row["refuses"]).contains(answer);
                let now = sent(&asked, &json!({ "result": answer }));
                assert_eq!(now[0], refused, "{}: {answer}", row["method"]);
                // One that is another method's never goes out, whatever was shown.
                if refused || !answer.as_object().unwrap().keys().all(|key| fields.contains(&json!(key))) {
                    assert_eq!(now[1], refused, "{}: {answer}, as shown", row["method"]);
                }
            }
            assert_eq!(sent(&asked, &json!({ "result": row["grants"] })), [false, true], "{}", row["method"]);
        }
    }

    #[test]
    fn a_word_of_refusal_beside_what_another_methods_answer_holds_is_none() {
        let table = Table::read();
        for row in table.approvals() {
            let asked = waiting_for(row["method"].as_str());
            let fields = list(&row["fields"]);
            let mut foreign: Vec<(String, Value)> = Vec::new();
            for other in &table.rows {
                foreign.extend(list(&other["fields"]).iter().map(|field| (field.as_str().unwrap().to_string(), Value::Null)));
                for answer in list(&other["refuses"]).iter().chain(other.get("grants")) {
                    foreign.extend(answer.as_object().unwrap().clone());
                }
            }
            foreign.retain(|(field, _)| !fields.contains(&json!(field)));
            assert!(foreign.len() > 5);
            for own in list(&row["refuses"]).iter().chain(row.get("grants")) {
                for (field, value) in &foreign {
                    let mut answer = own.clone();
                    answer[field] = value.clone();
                    assert_eq!(sent(&asked, &json!({ "result": answer })), [false, false], "{}: {answer}", row["method"]);
                }
            }
        }
        // The case of the report: the app-server reads the permissions alone.
        let asked = waiting_for(Some(PERMISSIONS));
        for word in [json!("decline"), json!("cancel"), json!("abort"), json!("denied"), json!({ "denied": { "rejection": "no" } })] {
            let answer = json!({ "result": { "decision": word, "permissions": { "network": { "enabled": true } } } });
            assert_eq!(sent(&asked, &answer), [false, false], "{answer}");
        }
    }

    #[test]
    fn a_word_of_refusal_goes_to_no_request_of_an_unknown_kind_and_to_none_that_does_not_wait() {
        let table = Table::read();
        for method in [Some("item/other/requestApproval"), Some("item/tool/requestUserInput"), Some(""), None] {
            let asked = waiting_for(method);
            for row in table.approvals() {
                for answer in list(&row["refuses"]) {
                    assert_eq!(sent(&asked, &json!({ "result": answer })), [false, false], "{method:?}: {answer}");
                }
            }
            // A question that is no approval still gets its own answers.
            assert!(sent(&asked, &json!({ "result": { "answers": {} } }))[0], "{method:?}");
        }
    }

    #[test]
    fn an_error_beside_a_grant_makes_it_no_refusal() {
        for row in Table::read().approvals() {
            let asked = waiting_for(row["method"].as_str());
            assert!(!sent(&asked, &json!({ "error": { "code": 1 }, "result": row["grants"] }))[0], "{}", row["method"]);
            assert_eq!(sent(&asked, &json!({ "error": { "code": 1 } })), [true, true], "{}", row["method"]);
        }
    }

    /// A message about a command of turn `u`, under its id.
    fn command(method: &str, id: &str, status: &str) -> Value {
        json!({ "method": method, "params": { "threadId": "t", "turnId": "u", "item": { "type": "commandExecution", "id": id, "status": status, "command": "ls" } } })
    }

    /// Whether an approval and a refusal of a request about `item` are sent, asked now under id 7.
    fn answered(asked: &mut Asked, method: &str, item: &str, more: Value) -> [bool; 2] {
        let mut params = json!({ "threadId": "t", "turnId": "u", "itemId": item });
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        asked.take(&json!({ "id": 7, "method": method, "params": params }));
        let (grant, refuse) = match method {
            PERMISSIONS => (json!({ "permissions": { "network": { "enabled": true } } }), json!({ "permissions": {} })),
            _ => (json!({ "decision": "accept" }), json!({ "decision": "decline" })),
        };
        let seen = asked.seen(&json!(7));
        [asked.refusal(&json!({ "id": 7, "result": grant, "seen": seen })), asked.refusal(&json!({ "id": 7, "result": refuse }))].map(|why| why.is_none())
    }

    #[test]
    fn an_item_that_is_over_stays_so_however_many_came_after_it() {
        let mut asked = Asked::default();
        asked.take(&command("item/started", "long", "inProgress"));
        for id in ["ended", "again"] {
            asked.take(&command("item/started", id, "inProgress"));
            asked.take(&command("item/completed", id, "failed"));
        }
        for n in 0..MAX_ITEMS * 2 {
            asked.take(&command("item/started", &format!("i{n}"), "inProgress"));
            asked.take(&command("item/completed", &format!("i{n}"), "completed"));
        }
        assert_eq!(answered(&mut asked, COMMAND, "ended", json!({ "command": "ls" })), [false, true]);
        assert_eq!(asked.seen(&json!(7)).unwrap()["state"], "over");
        // Which command it was is not known any more: nothing begins it again.
        asked.take(&command("item/started", "again", "inProgress"));
        assert_eq!(answered(&mut asked, COMMAND, "again", json!({ "command": "ls" })), [false, true]);
        // One that is in progress, and one that was never told, are not taken for it.
        assert_eq!(answered(&mut asked, COMMAND, "long", json!({ "command": "ls" })), [true, true]);
        assert_eq!(answered(&mut asked, COMMAND, "host", json!({ "networkApprovalContext": { "host": "a.example", "protocol": "https" } })), [true, true]);
        assert_eq!(answered(&mut asked, PERMISSIONS, "more", json!({ "permissions": { "network": { "enabled": true } } })), [true, true]);
    }

    #[test]
    fn a_connection_that_told_more_items_than_can_be_kept_approves_none_it_does_not_know() {
        let mut asked = Asked::default();
        let message = |n: usize| json!({ "method": "item/started", "params": { "threadId": "t", "turnId": "u", "item": { "type": "agentMessage", "id": format!("m{n}"), "text": "" } } });
        (0..MAX_ENDED).for_each(|n| drop(asked.take(&message(n))));
        assert_eq!(answered(&mut asked, COMMAND, "new", json!({ "command": "ls" })), [true, true]);
        asked.take(&message(MAX_ENDED));
        assert_eq!(asked.ended.len(), MAX_ENDED);
        assert_eq!(answered(&mut asked, COMMAND, "newer", json!({ "command": "ls" })), [false, true]);
        asked.clear();
        assert_eq!(answered(&mut asked, COMMAND, "newer", json!({ "command": "ls" })), [true, true]);
    }

    #[test]
    fn a_request_for_permissions_is_about_any_kind_of_item() {
        let mut asked = Asked::default();
        asked.take(&json!({ "method": "item/started", "params": { "threadId": "t", "turnId": "u", "item": { "type": "mcpToolCall", "id": "m" } } }));
        assert_eq!(answered(&mut asked, PERMISSIONS, "m", json!({ "permissions": { "network": { "enabled": true } } })), [true, true]);
        assert_eq!(answered(&mut asked, COMMAND, "m", json!({ "command": "ls" })), [false, true]);
    }

    #[test]
    fn a_connection_keeps_only_so_many_items_and_forgets_them_with_the_server() {
        let told = |id: &str| json!({ "method": "item/started", "params": { "threadId": "t", "turnId": "u", "item": { "type": "commandExecution", "id": id, "status": "inProgress", "command": "ls" } } });
        let mut asked = Asked::default();
        for n in 0..MAX_ITEMS + 50 {
            asked.take(&told(&format!("i{n}")));
            asked.take(&json!({ "method": "item/started", "params": { "threadId": "t", "turnId": "u", "truncated": 9, "itemId": format!("cut-{n}") } }));
        }
        assert_eq!(asked.items.len(), MAX_ITEMS);
        asked.take(&json!({ "id": 7, "method": COMMAND, "params": { "threadId": "t", "command": "ls" } }));
        asked.clear();
        assert!(asked.items.is_empty() && asked.request(&json!(7)).is_none());
    }
}
