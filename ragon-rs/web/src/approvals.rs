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
/// Items kept for the requests that may name them: the newest.
const MAX_ITEMS: usize = 256;

/// The refusal of an approval of what is not asked any more; the desktop app says the same.
pub const CHANGED: &str = "this request has changed since it was shown";

/// What an item will do, as far as a card shows it, or `None` when that cannot be read.
type Evidence = Option<Value>;
/// An item by its thread, turn and id.
type Key = (String, String, String);

struct Waiting {
    method: String,
    params: Value,
    key: Key,
    /// What the server routes its answer by, within the turn.
    call: String,
    /// What the item said when this was asked: `Some(None)` once that is withdrawn, `None` if it said nothing.
    evidence: Option<Evidence>,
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
    items: Vec<(Key, Evidence)>,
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

/// What an item says; `None` for a kind no request asks about. The only place that decides whether
/// an item can be read.
fn evidence_of(item: &Value) -> Option<Evidence> {
    match item.get("type").and_then(Value::as_str) {
        Some("commandExecution") => Some(item.get("command").filter(|command| command.is_string()).map(|command| json!({ "command": command }))),
        Some("fileChange") => {
            let changes = item.get("changes").and_then(Value::as_array).filter(|changes| !changes.is_empty());
            Some(changes.and_then(|changes| changes.iter().map(operation).collect::<Option<Vec<Value>>>()).map(|changes| json!({ "changes": changes })))
        }
        Some(_) => None,
        None => Some(None),
    }
}

/// Whether an answer allows nothing (`refuses` of `approval-scope.ts`).
fn refuses(result: Option<&Value>) -> bool {
    let empty = Value::Null;
    let result = result.unwrap_or(&empty);
    match result.get("decision") {
        None => result.get("permissions").and_then(Value::as_object).is_some_and(Map::is_empty),
        Some(Value::String(decision)) => matches!(decision.as_str(), "decline" | "cancel" | "abort" | "denied"),
        Some(Value::Object(decision)) => decision.len() == 1 && decision.contains_key("denied"),
        Some(_) => false,
    }
}

impl Asked {
    pub fn clear(&mut self) {
        self.items.clear();
        self.waiting.clear();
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

    fn known(&self, key: &Key) -> Option<&Evidence> {
        self.items.iter().find(|(known, _)| known == key).map(|(_, evidence)| evidence)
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
        let now = self.known(&item).cloned();
        // Sent again as it was (a thread opened again): what was withdrawn stays so.
        let evidence = match before.and_then(|before| before.evidence) {
            Some(before) => Some(before.filter(|before| now.as_ref().and_then(Option::as_ref) == Some(before))),
            None => now,
        };
        self.waiting.insert(key, Waiting { method: method.to_string(), params: params.clone(), key: item, call, evidence });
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
                    self.tell(thread, turn, &json!({ "type": "fileChange", "id": params.get("itemId"), "changes": params.get("changes") }), false);
                } else {
                    self.tell(thread, turn, params.get("item").unwrap_or(&Value::Null), false);
                }
            }
            "turn/started" | "turn/completed" => {
                let turn = Some(id_of(params.pointer("/turn/id"))).filter(|id| !id.is_empty()).unwrap_or(id_of(params.get("turnId")));
                match params.pointer("/turn/items") {
                    _ if cut => self.unread(thread, turn, ""),
                    None | Some(Value::Null) => {}
                    Some(Value::Array(items)) => items.iter().for_each(|item| self.tell(thread, turn, item, false)),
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
                self.tell(thread, id_of(turn.get("id")), item, true);
            }
        }
    }

    fn tell(&mut self, thread: &str, turn: &str, item: &Value, snapshot: bool) {
        let id = id_of(item.get("id"));
        // One that does not say whose it is may be about any.
        if thread.is_empty() || turn.is_empty() || id.is_empty() {
            return self.unread(thread, turn, id);
        }
        let key: Key = (thread.to_string(), turn.to_string(), id.to_string());
        let known = self.known(&key).cloned();
        let evidence = match evidence_of(item) {
            Some(evidence) if snapshot && known.as_ref().is_some_and(|known| *known != evidence) => None,
            Some(evidence) => evidence,
            None if known.is_none() => return,
            None => None,
        };
        self.keep(key.clone(), evidence.clone());
        self.withdraw(|entry| entry.key == key && entry.evidence.as_ref() != Some(&evidence));
    }

    fn keep(&mut self, key: Key, evidence: Evidence) {
        self.items.retain(|(known, _)| *known != key);
        self.items.push((key, evidence));
        if self.items.len() > MAX_ITEMS {
            self.items.remove(0);
        }
    }

    /// Nothing is known any more of the items this names; an empty name is any.
    fn unread(&mut self, thread: &str, turn: &str, item: &str) {
        let about = |(of, on, id): &Key| {
            (thread.is_empty() || of == thread) && (turn.is_empty() || on.is_empty() || on == turn) && (item.is_empty() || id.is_empty() || id == item)
        };
        self.items.iter_mut().filter(|(key, _)| about(key)).for_each(|(_, evidence)| *evidence = None);
        let key: Key = (thread.to_string(), turn.to_string(), item.to_string());
        if !thread.is_empty() && !turn.is_empty() && !item.is_empty() {
            self.keep(key, None);
        }
        self.withdraw(|entry| about(&entry.key));
    }

    fn withdraw(&mut self, from: impl Fn(&Waiting) -> bool) {
        for entry in self.waiting.values_mut() {
            if entry.evidence.as_ref().is_some_and(Option::is_some) && from(entry) {
                entry.evidence = Some(None);
            }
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
        Some(json!({ "method": entry.method, "params": entry.params, "item": item }))
    }

    /// Whether an approval of what a card showed may still be given.
    pub fn passes(&self, id: &Value, seen: &Value) -> bool {
        self.seen(id).is_some_and(|now| *seen == now && (now["method"] != FILE_CHANGE || !now["item"].is_null()))
    }

    /// Why an answer is not passed on, if so: asked by the last component on this side, which holds
    /// this from here until the answer is sent. An approval says what its card showed (`seen`); a
    /// refusal always may.
    pub fn refusal(&self, message: &Value) -> Option<&'static str> {
        let id = message.get("id")?;
        if message.get("method").is_some() || present(message.get("error")) || refuses(message.get("result")) {
            return None;
        }
        let seen = message.get("seen").filter(|seen| !seen.is_null());
        // Another kind of question may wait under the id by now: only an answer that approves nothing goes to it.
        let approves = message.get("result").is_some_and(|result| present(result.get("decision")) || present(result.get("permissions")));
        if seen.is_none() && !approves && !self.waiting.contains_key(&id.to_string()) {
            return None;
        }
        (!seen.is_some_and(|seen| self.passes(id, seen))).then_some(CHANGED)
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
        let item = json!({ "type": "fileChange", "id": "i1", "status": "inProgress", "changes": [{ "path": "a.ts", "kind": { "type": "add" }, "diff": "" }] });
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
            assert_eq!(sent(&asked, &json!({ "result": { "answers": {} } }))[0], true, "{method:?}");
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
