//! What the phone page gets of a session: its past, and each live event. The page takes no message
//! over 1 MiB (`MAX_FRAME` of phone.js), and a single turn can be larger. So it asks for the newest
//! turn only, and this side leaves out what the page does not use: of that turn, and of a large live
//! event, it keeps what an open approval is about, and of older turns the messages, cut. The relay's
//! own check of an answer still reads all of the turn and of the event.

use serde_json::Value;
use serde_json::json;

/// The most bytes of items in one answer, and of a live event; the page's limit is twice that.
const ITEMS_MAX: usize = 512 << 10;
/// The most bytes of one older message.
const TEXT_MAX: usize = 16 << 10;
/// The longest cursor passed on.
const CURSOR_MAX: usize = 1024;

/// The fields that open a session with its newest turn only. The items come with the answer: the
/// app-server asks a waiting approval again right after it. phone.js sends the same.
pub(crate) fn resume(thread: &Value) -> Value {
    json!({ "threadId": thread, "excludeTurns": true, "initialTurnsPage": { "limit": 1, "sortDirection": "desc", "itemsView": "full" } })
}

/// The fields that ask for some older messages; `None` for a cursor that is none.
pub(crate) fn older(thread: &str, cursor: Option<&Value>) -> Option<Value> {
    let mut params = json!({ "threadId": thread, "limit": 5, "sortDirection": "desc", "itemsView": "summary" });
    if let Some(cursor) = cursor.filter(|cursor| !cursor.is_null()) {
        params["cursor"] = json!(cursor.as_str().filter(|cursor| cursor.len() <= CURSOR_MAX)?);
    }
    Some(params)
}

/// Whether the answer to this request is one that [`trim`] cuts.
pub(crate) fn asks(message: &Value) -> bool {
    message.get("id").is_some() && matches!(message.get("method").and_then(Value::as_str), Some("thread/resume" | "thread/turns/list"))
}

/// Puts the turns of the page that came with a resumed thread where the thread's turns are read.
pub(crate) fn gather(answer: &mut Value) {
    let Some(Value::Array(page)) = answer.pointer_mut("/result/initialTurnsPage/data").map(Value::take) else { return };
    let Some(thread) = answer.pointer_mut("/result/thread").and_then(Value::as_object_mut) else { return };
    // An older app-server may not know the fields and send every turn: then those are all.
    if thread.get("turns").and_then(Value::as_array).is_none_or(Vec::is_empty) {
        thread.insert("turns".to_string(), Value::Array(page));
    }
}

/// Leaves of an answer what the page uses, so that it fits one message.
pub(crate) fn trim(answer: &mut Value) {
    let Some(result) = answer.get_mut("result") else { return };
    if let Some(thread) = result.get_mut("thread") {
        // The newest turn is last, and matters most.
        let mut turns = turns(thread.get_mut("turns"), true, of_approval);
        turns.reverse();
        *result = json!({ "thread": { "id": thread["id"], "turns": turns } });
    } else if let Some(data) = result.get_mut("data") {
        let turns = turns(Some(data), false, message);
        *result = json!({ "data": turns, "nextCursor": result["nextCursor"] });
    }
}

/// Leaves of a live message of `length` bytes what the page uses, when it is a large one. The relay has
/// read all of it by then: what is left tells the page the same of an approval, or that it is not known.
pub(crate) fn live(message: &mut Value, length: usize) {
    if length <= ITEMS_MAX {
        return;
    }
    let Some(method) = message.get("method").and_then(Value::as_str) else { return };
    match method {
        "item/started" | "item/completed" => {
            if let Some(item) = message.pointer_mut("/params/item") {
                *item = of_approval(item).unwrap_or_default();
            }
        }
        "item/fileChange/patchUpdated" => without_text(message.pointer_mut("/params/changes")),
        "turn/started" | "turn/completed" => {
            for item in message.pointer_mut("/params/turn/items").and_then(Value::as_array_mut).into_iter().flatten() {
                *item = of_approval(item).unwrap_or_default();
            }
        }
        _ => {}
    }
    if message.to_string().len() > ITEMS_MAX {
        let mut stub = crate::sync_live::cut(message.pointer("/params/threadId").and_then(Value::as_str).unwrap_or_default(), message, length);
        // Two commands of one item are two questions.
        if let Some(call) = message.pointer("/params/approvalId") {
            stub["params"]["approvalId"] = call.clone();
        }
        *message = stub;
    }
}

/// The turns with what `kept` leaves of each item, from the first or, `newest_last`, from the last one
/// on. An item there is no room for says no more than its kind and id, which closes it to approval.
fn turns(turns: Option<&mut Value>, newest_last: bool, kept: fn(&mut Value) -> Option<Value>) -> Vec<Value> {
    let mut turns: Vec<&mut Value> = turns.and_then(Value::as_array_mut).into_iter().flatten().collect();
    if newest_last {
        turns.reverse();
    }
    let mut room = ITEMS_MAX;
    let mut out = Vec::new();
    for turn in turns {
        // The turn's own fields come first: its items may take all the room there is.
        let Some(left) = room.checked_sub(turn["id"].to_string().len() + 32) else { break };
        room = left;
        let mut items = Vec::new();
        for item in turn.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten().rev() {
            let Some(mut item) = kept(item) else { continue };
            if item.to_string().len() > room {
                item = json!({ "type": item["type"], "id": item["id"] });
            }
            let Some(left) = room.checked_sub(item.to_string().len()) else { break };
            room = left;
            items.push(item);
        }
        items.reverse();
        out.push(json!({ "id": turn["id"], "items": items }));
    }
    out
}

/// What the page and the relay read of an item for an approval (`approvals.rs`); a change without its text.
fn of_approval(item: &mut Value) -> Option<Value> {
    let mut kept = json!({});
    for field in ["type", "id", "status", "command", "changes"] {
        if let Some(value) = item.get_mut(field) {
            kept[field] = value.take();
        }
    }
    without_text(kept.get_mut("changes"));
    Some(kept)
}

fn without_text(changes: Option<&mut Value>) {
    for change in changes.and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(diff) = change.get_mut("diff").filter(|diff| diff.is_string()) {
            *diff = json!("");
        }
    }
}

/// A message of the user or the agent, as text.
fn message(item: &mut Value) -> Option<Value> {
    let text = match item["type"].as_str()? {
        "agentMessage" => item["text"].as_str().unwrap_or_default().to_string(),
        "userMessage" => {
            let parts = item["content"].as_array().into_iter().flatten();
            parts.map(|part| part["text"].as_str().unwrap_or("[attachment]")).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    let mut end = text.len().min(TEXT_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(json!({ "type": item["type"], "id": item["id"], "text": text[..end], "cut": end < text.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_with_more_items_than_there_is_room_for_keeps_the_newest_and_closes_the_rest() {
        let item = |n: usize| json!({ "type": "commandExecution", "id": format!("c{n}"), "status": "inProgress", "command": "x".repeat(100 << 10), "cwd": "/" });
        let items: Vec<Value> = (0..40).map(item).collect();
        let mut answer = json!({ "id": 1, "result": { "thread": { "id": "t", "turns": [{ "id": "u0", "items": items }, { "id": "u1", "items": items }] } } });
        trim(&mut answer);
        assert!(answer.to_string().len() < 2 * ITEMS_MAX);
        let turns = answer["result"]["thread"]["turns"].as_array().unwrap();
        assert_eq!([&turns[0]["id"], &turns[1]["id"]], ["u0", "u1"], "in their order");
        let newest = turns[1]["items"].as_array().unwrap();
        assert_eq!(newest.len(), 40);
        assert_eq!(newest[39], json!({ "type": "commandExecution", "id": "c39", "status": "inProgress", "command": "x".repeat(100 << 10) }));
        assert_eq!(newest[0], json!({ "type": "commandExecution", "id": "c0" }), "without its state it can only be declined");
    }

    #[test]
    fn many_small_items_never_exceed_the_limit() {
        let items: Vec<Value> = (0..50_000).map(|n| json!({ "type": "webSearch", "id": format!("item-{n}") })).collect();
        let mut answer = json!({ "result": { "thread": { "id": "t", "turns": [{ "id": "u", "items": items }] } } });
        trim(&mut answer);
        assert!(answer.to_string().len() < 2 * ITEMS_MAX);
        assert_eq!(answer.pointer("/result/thread/turns/0/items").unwrap().as_array().unwrap().last().unwrap()["id"], "item-49999");
    }

    #[test]
    fn an_older_app_server_s_whole_history_and_a_refusal_are_read_too() {
        let mut whole = json!({ "result": { "thread": { "id": "t", "turns": [{ "id": "u", "items": [] }] }, "initialTurnsPage": null } });
        gather(&mut whole);
        assert_eq!(whole["result"]["thread"]["turns"][0]["id"], "u");
        let refused = json!({ "id": 1, "error": { "code": 1, "message": "no" } });
        let mut answer = refused.clone();
        gather(&mut answer);
        trim(&mut answer);
        assert_eq!(answer, refused);
    }

    #[test]
    fn a_cursor_is_a_short_text() {
        assert_eq!(older("t", Some(&Value::Null)).unwrap().get("cursor"), None);
        assert_eq!(older("t", Some(&json!("c"))).unwrap()["cursor"], "c");
        assert!(older("t", Some(&json!(7))).is_none() && older("t", Some(&json!("c".repeat(CURSOR_MAX + 1)))).is_none());
    }
}
