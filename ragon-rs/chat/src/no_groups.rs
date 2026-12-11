//! KW-5 for KakaoTalk and WeChat: neither vendor delivers a group conversation to this kind of bot
//! (KakaoTalk channel chatbots answer one-to-one chats only, spec §4; iLink delivers the bound user's
//! direct messages only, §6.2), so a group is a gap, reported to the owner, and the adapters fail
//! closed: anything that looks like it came from a group is dropped before pairing, the hub and the
//! message log. Nothing from it is answered with the model, stored or logged.
//!
//! "Looks like a group" is deliberately wide: a vendor field that names a group or room, or a
//! conversation type that is not plainly a direct one. A request that does not say either way is a
//! direct message (that is what the vendors' published payloads are); a request that says anything
//! else is refused.

use serde_json::Value;

/// Field names that name a group or room when present and not empty.
const GROUP_KEYS: [&str; 10] = [
    "group_id", "groupId", "group", "room_id", "roomId", "room", "chatroom_id", "chatroomId", "chat_room_id", "to_group_id",
];
/// Field names that carry the conversation's kind.
const KIND_KEYS: [&str; 5] = ["chat_type", "chatType", "conversation_type", "conversationType", "session_type"];
/// Kind values that are plainly a direct chat.
const DIRECT: [&str; 6] = ["direct", "single", "private", "personal", "dm", "p2p"];

fn present(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(flag) => *flag,
        Value::Number(_) => true,
    }
}

fn shaped(object: &serde_json::Map<String, Value>) -> bool {
    if GROUP_KEYS.iter().any(|key| object.get(*key).is_some_and(present)) {
        return true;
    }
    KIND_KEYS.iter().any(|key| match object.get(*key) {
        None | Some(Value::Null) => false,
        Some(Value::String(kind)) => !DIRECT.contains(&kind.to_ascii_lowercase().as_str()),
        Some(_) => true,
    })
}

/// Whether a vendor message or request looks like it came from a group. The message itself and, for
/// KakaoTalk's skill payload, its `userRequest` and `chat` objects are read; message text is never
/// looked at, so a user typing "group_id" proves nothing either way.
pub fn is_group_shaped(value: &Value) -> bool {
    let Some(object) = value.as_object() else { return false };
    if shaped(object) {
        return true;
    }
    ["userRequest", "chat", "user_request"]
        .iter()
        .filter_map(|key| object.get(*key).and_then(Value::as_object))
        .any(|inner| shaped(inner) || ["user", "chat"].iter().filter_map(|key| inner.get(*key).and_then(Value::as_object)).any(shaped))
}

/// The same check for a raw request body; a body that is not JSON is not group-shaped here (the
/// caller's own parsing refuses it).
pub fn body_is_group_shaped(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|value| is_group_shaped(&value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn kw5_a_direct_message_is_not_group_shaped() {
        assert!(!is_group_shaped(&json!({ "message_type": 1, "from_user_id": "u1", "item_list": [] })));
        assert!(!is_group_shaped(&json!({ "bot": { "id": "b" }, "userRequest": { "user": { "id": "k1", "type": "botUserKey" }, "utterance": "hi" } })));
        assert!(!is_group_shaped(&json!({ "chat_type": "direct", "group_id": "" })));
        assert!(!is_group_shaped(&json!({ "chatType": "DM", "group_id": null })));
        // A conversation id alone is not a group: direct chats carry one too.
        assert!(!is_group_shaped(&json!({ "conversation_id": "c1", "userRequest": { "chat": { "id": "c1" } } })));
    }

    #[test]
    fn kw5_anything_naming_a_group_or_a_room_is() {
        for value in [
            json!({ "from_user_id": "u1", "group_id": "g9" }),
            json!({ "room_id": 7 }),
            json!({ "userRequest": { "user": { "id": "k1" }, "chat": { "id": "c1", "group_id": "g1" }, "utterance": "hi" } }),
            json!({ "userRequest": { "groupId": "x", "user": { "id": "k1" } } }),
            json!({ "userRequest": { "user": { "id": "k1", "chat_type": "multi" } } }),
            json!({ "chat_type": "group" }),
            json!({ "conversationType": 2 }),
            json!({ "group": { "members": 3 } }),
        ] {
            assert!(is_group_shaped(&value), "{value}");
        }
    }

    #[test]
    fn kw5_message_text_never_decides() {
        assert!(!is_group_shaped(&json!({ "item_list": [{ "type": 1, "text_item": { "text": "group_id room_id chat_type group" } }] })));
        assert!(!body_is_group_shaped(b"not json"));
        assert!(body_is_group_shaped(br#"{"group_id":"g"}"#));
    }
}
