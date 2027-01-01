//! A messenger server's reply is read up to a limit (specs/DREAMFERENCE_RAGON_CHAT.md): the
//! bridge stops reading there, whatever length the server goes on to send (tracker #5199).

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use ragon_chat::discord::DiscordApi;
use ragon_chat::hub::Inbound;
use ragon_chat::matrix::MatrixApi;
use ragon_chat::store::{MatrixConfig, MatrixState, write_private};
use ragon_chat::wechat_ilink::IlinkApi;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const MIB: usize = 1024 * 1024;

/// A stand-in whose replies name no length: `bytes` of body, and then neither more nor an end.
async fn unending(bytes: usize) -> String {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request).await;
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"pad\":\"";
                let _ = stream.write_all(head.as_bytes()).await;
                let block = vec![b'a'; MIB];
                for _ in 0..bytes / MIB {
                    if stream.write_all(&block).await.is_err() {
                        return;
                    }
                }
                // Held open: a reader without a limit waits here for the rest.
                tokio::time::sleep(Duration::from_secs(600)).await;
                drop(stream);
            });
        }
    });
    root
}

/// What `call` failed with, when it gave up by itself and did not wait for the body's end.
async fn refused<T: std::fmt::Debug, E: std::fmt::Display>(call: impl Future<Output = Result<T, E>>) -> String {
    let done = tokio::time::timeout(Duration::from_secs(15), call).await;
    done.expect("the reply is still being read").expect_err("the reply was taken whole").to_string()
}

#[tokio::test]
async fn a_discord_reply_is_read_up_to_a_limit() {
    let api = DiscordApi::new(&unending(17 * MIB).await, "token");
    let why = refused(async { api.send("1", serde_json::json!({})).await.map_err(|err| err.description) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
    let why = refused(async { api.upload("1", "a.txt", b"a").await.map_err(|err| err.description) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
}

#[tokio::test]
async fn a_matrix_reply_and_file_are_read_up_to_a_limit() {
    let api = MatrixApi::new(&unending(65 * MIB).await, "token");
    let why = refused(async { api.sync(None).await.map_err(|err| err.error) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
    let why = refused(async { api.upload("a.txt", vec![b'a']).await.map_err(|err| err.error) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
    let why = refused(async { api.download("mxc://server/media").await.map_err(|err| err.error) }).await;
    assert!(why.contains("larger than the bridge takes"), "{why}");
}

#[tokio::test]
async fn a_wechat_reply_is_read_up_to_a_limit() {
    let api = IlinkApi::new(&unending(17 * MIB).await, "token");
    let why = refused(async { api.send_text("user", "hello", "context").await.map_err(|err| err.message) }).await;
    assert!(why.contains("larger than the bridge reads"), "{why}");
}

const BOT: &str = "@ragon:x";
const OWNER: &str = "@owner:x";

#[derive(Clone, Copy, Default, PartialEq)]
enum Pages {
    /// All that was asked for at once.
    #[default]
    Whole,
    /// First an empty page, then one event a page, with a token for more after the last one too.
    Short,
    /// As `Short`, but after message 2 the token leads back to the first page.
    Circle,
    /// The first page of the direct chat breaks off in the middle, with the status 200.
    Cut,
    /// Every page is empty and names a new token.
    Endless,
}

/// A homeserver with a valid backlog after the sync `1`: whole it is larger than the bridge reads.
#[derive(Clone, Default)]
struct Backlog {
    /// Whether it is too large without the member state too.
    long: bool,
    /// Whether it is too large with one event a room as well.
    vast: bool,
    /// Whether the invites alone are too large.
    invited: bool,
    /// Whether the first sync of one room breaks off, and that of another is refused.
    rough: bool,
    /// The direct room needs a shorter timeline and smaller history pages.
    room_cap: bool,
    /// Two pages together exceed the recovery budget on the first attempt.
    large_history: bool,
    /// The second batch also needs room-by-room recovery.
    successive: bool,
    /// How the homeserver hands out a room's older events.
    pages: Pages,
    /// Every request: its path and its query.
    asked: Arc<Mutex<Vec<(String, HashMap<String, String>)>>>,
}

fn said(id: usize, sender: &str) -> Value {
    json!({ "type": "m.room.message", "sender": sender, "event_id": format!("${id}"), "content": { "msgtype": "m.text", "body": format!("message {id}") } })
}

/// Each room's new events of the backlog, oldest first.
fn backlog(room: &str) -> Vec<Value> {
    match room {
        "!dm:x" => (1..=4).map(|id| said(id, OWNER)).collect(),
        "!secret:x" => vec![said(21, OWNER), said(22, OWNER)],
        // Another member came in with a change that only the member state names.
        "!crowd:x" => vec![said(31, BOT), said(32, BOT)],
        "!gone:x" => vec![said(41, OWNER), said(42, OWNER)],
        _ => Vec::new(),
    }
}

fn over_cap() -> Value {
    // The stand-in sends this string as a complete JSON body with trailing whitespace.
    json!(format!("{{}}{}", " ".repeat(64 * MIB)))
}

impl Backlog {
    fn asked(&self, part: &str) -> Vec<HashMap<String, String>> {
        self.asked.lock().unwrap().iter().filter(|(path, _)| path.contains(part)).map(|(_, query)| query.clone()).collect()
    }

    fn sync(&self, query: &HashMap<String, String>) -> Value {
        match query.get("since").map(String::as_str) {
            Some("2") if !self.successive => return json!({ "next_batch": "3", "rooms": { "join": { "!dm:x": { "timeline": { "events": [said(5, OWNER)] } } } } }),
            Some("3") if self.successive => return json!({ "next_batch": "4", "rooms": { "join": { "!dm:x": { "timeline": { "events": [said(6, OWNER), said(1, OWNER)] } } } } }),
            Some("3" | "4") => return json!({ "next_batch": query["since"] }),
            _ => {}
        }
        let filter: Value = serde_json::from_str(&query["filter"]).unwrap();
        if self.vast && let Some(answer) = self.vast_sync(&filter, query) {
            return answer;
        }
        let limit = filter["room"]["timeline"]["limit"].as_u64().unwrap() as usize;
        let members = filter["room"]["state"]["types"].as_array().unwrap().contains(&json!("m.room.member"));
        let mut joined = serde_json::Map::new();
        for room in ["!dm:x", "!secret:x", "!crowd:x", "!gone:x"] {
            let all = backlog(room);
            let kept = all.len().saturating_sub(limit);
            let state = if room == "!secret:x" { json!([{ "type": "m.room.encryption", "state_key": "", "sender": OWNER }]) } else { json!([]) };
            // The crowded room's gap is longer than any timeline.
            let limited = kept > 0 || room == "!crowd:x";
            joined.insert(room.into(), json!({ "state": { "events": state }, "timeline": { "events": all[kept..], "limited": limited, "prev_batch": format!("before-{kept}") } }));
        }
        if members || self.vast || (self.long && limit > 1) {
            let name = "a".repeat(60 * 1024);
            let many: Vec<Value> = (0..1100).map(|n| json!({ "type": "m.room.member", "state_key": format!("@u{n}:x"), "sender": BOT, "content": { "membership": "join", "displayname": name } })).collect();
            joined.insert("!hall:x".into(), json!({ "state": { "events": many }, "timeline": { "events": [] } }));
        }
        json!({ "next_batch": "2", "rooms": { "join": joined } })
    }

    /// The sync of a vast backlog when it is asked for without any events, or for one room.
    fn vast_sync(&self, filter: &Value, query: &HashMap<String, String>) -> Option<Value> {
        let second = self.successive && query.get("since").is_some_and(|since| since == "2");
        let next = if second { "3" } else { "2" };
        let Some(rooms) = filter["room"]["rooms"].as_array() else {
            let bare = ["timeline", "state"].iter().all(|part| filter["room"][part]["types"] == json!([]));
            let name = "a".repeat(if self.invited { 65 * MIB } else { 1 });
            let invite = json!([{ "type": "m.room.member", "state_key": BOT, "sender": OWNER, "content": { "membership": "invite", "displayname": name } }]);
            // A room without new events may be left out here, or named without them.
            return bare.then(|| json!({ "next_batch": next, "rooms": { "join": { "!dm:x": {} }, "invite": { "!new:x": { "invite_state": { "events": invite } } } } }));
        };
        let Some(room) = rooms.first().and_then(Value::as_str) else { return Some(json!({ "next_batch": "2" })) };
        assert_eq!(query.get("full_state").map(String::as_str), Some("true"), "a quiet room is answered at once");
        let limit = filter["room"]["timeline"]["limit"].as_u64().unwrap() as usize;
        let mut events = backlog(room);
        if self.room_cap && room == "!dm:x" {
            if limit > 1 {
                return Some(over_cap());
            }
            return Some(json!({ "next_batch": "2b", "rooms": { "join": { room: {
                "timeline": { "events": [said(4, OWNER)], "limited": true, "prev_batch": "before-3" }
            } } } }));
        }
        if second {
            events = if room == "!dm:x" { vec![said(5, OWNER), said(6, OWNER)] } else { Vec::new() };
        } else if room == "!dm:x" {
            // It came after the sync `2`, which the next sync starts from: that one brings it again.
            events.push(said(5, OWNER));
        }
        let state = if room == "!secret:x" { json!([{ "type": "m.room.encryption", "state_key": "", "sender": OWNER }]) } else { json!([]) };
        Some(json!({ "next_batch": format!("{next}b"), "rooms": { "join": { room: { "state": { "events": state }, "timeline": { "events": events, "limited": room == "!crowd:x" } } } } }))
    }

    /// One page of `room`'s older events, as [`Pages`] says. A string is a body sent as it is.
    fn page(&self, room: &str, query: &HashMap<String, String>) -> Value {
        let from = &query["from"];
        let limit: usize = query["limit"].parse().unwrap();
        if self.room_cap && room == "!dm:x" && limit > 1 {
            return over_cap();
        }
        if self.large_history && room == "!dm:x" && self.asked("/sync").len() == 3 {
            let before: usize = from.rsplit('-').next().unwrap().parse().unwrap();
            let mut event = said(before, OWNER);
            event["unsigned"] = json!({ "padding": "a".repeat(33 * MIB) });
            let end = (before > 1).then(|| format!("more-{}", before - 1));
            return json!({ "chunk": [event], "end": end });
        }
        if self.pages == Pages::Endless {
            let asked = self.asked("/messages").len();
            return json!({ "start": from, "chunk": [], "end": format!("empty-{asked}") });
        }
        if self.pages == Pages::Cut && room == "!dm:x" && self.asked("!dm:x/messages").len() == 1 {
            return json!("{ \"chunk\": [{ \"type\": \"m.room.mess");
        }
        let short = matches!(self.pages, Pages::Short | Pages::Circle);
        if let Some(before) = from.strip_prefix("before-").filter(|_| short) {
            return json!({ "start": from, "chunk": [], "end": format!("more-{before}") });
        }
        let before: usize = from.rsplit('-').next().unwrap().parse().unwrap();
        let limit = if short { 1 } else { limit };
        let chunk: Vec<Value> = backlog(room)[..before].iter().rev().take(limit).cloned().collect();
        let mut page = json!({ "start": from, "chunk": chunk });
        if (short || self.room_cap) && before > 0 {
            let back = self.pages == Pages::Circle && before == 2;
            page["end"] = json!(if back { "before-3".to_string() } else { format!("more-{}", before - 1) });
        }
        page
    }

    fn answer(&self, path: &str, query: &HashMap<String, String>) -> (StatusCode, Value) {
        let room = path.split('/').find(|part| part.starts_with('!')).unwrap_or_default();
        if path.ends_with("/sync") {
            if self.rough {
                let only = |room: &str| self.asked("/sync").iter().filter(|query| query["filter"].contains(room)).count() == 1 && query["filter"].contains(room);
                if only("!dm:x") {
                    return (StatusCode::OK, json!("{ \"next_ba"));
                }
                if only("!gone:x") {
                    return (StatusCode::UNAUTHORIZED, json!({ "errcode": "M_UNKNOWN_TOKEN", "error": "signing in again" }));
                }
            }
            return (StatusCode::OK, self.sync(query));
        }
        if path.ends_with("/messages") {
            if room == "!gone:x" {
                return (StatusCode::FORBIDDEN, json!({ "errcode": "M_FORBIDDEN", "error": "not yours" }));
            }
            // The first question meets a server error that passes.
            if !self.room_cap && !self.large_history && self.pages != Pages::Cut && self.asked("/messages").len() == 1 {
                return (StatusCode::SERVICE_UNAVAILABLE, json!({ "errcode": "M_UNKNOWN" }));
            }
            assert_eq!((query["dir"].as_str(), query["to"].as_str()), ("b", "1"), "only what came after the last sync");
            return (StatusCode::OK, self.page(room, query));
        }
        if path.ends_with("/joined_rooms") {
            return (StatusCode::OK, json!({ "joined_rooms": ["!dm:x", "!secret:x", "!crowd:x", "!gone:x", "!quiet:x"] }));
        }
        if path.ends_with("/state") {
            let people = [BOT, OWNER, "@other:x"];
            let people = &people[..if room == "!crowd:x" { 3 } else { 2 }];
            let mut state: Vec<Value> = people.iter().map(|user| json!({ "type": "m.room.member", "state_key": user, "content": { "membership": "join" } })).collect();
            state.push(json!({ "type": "m.room.join_rules", "state_key": "", "content": { "join_rule": "invite" } }));
            state.push(json!({ "type": "m.room.history_visibility", "state_key": "", "content": { "history_visibility": "invited" } }));
            return (StatusCode::OK, json!(state));
        }
        (StatusCode::OK, json!({ "event_id": "$sent" }))
    }

    /// Runs the bridge from the sync `since` until it has taken the sync after the backlog: the
    /// messages it read, and the rooms it left.
    async fn run(&self, since: Option<&str>) -> (Vec<String>, BTreeSet<String>) {
        let stand = self.clone();
        let last = if self.successive { "4" } else { "3" };
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let url = reqwest::Url::parse(&format!("http://x{uri}")).unwrap();
            let path = url.path().replace("%21", "!").replace("%3A", ":");
            let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
            stand.asked.lock().unwrap().push((path.clone(), query.clone()));
            let (status, answer) = stand.answer(&path, &query);
            async move {
                // An idle long poll.
                if query.get("since").is_some_and(|since| since == "3") {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                (status, answer.as_str().map_or_else(|| answer.to_string(), str::to_string))
            }
        });
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().to_path_buf();
        let config = json!({ "homeserver": root, "server_name": "x", "user_id": BOT, "access_token": "token", "allowed": [OWNER] });
        write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
        let mut state = MatrixState { next_batch: since.map(str::to_string), ..MatrixState::default() };
        state.rooms.insert(OWNER.into(), "!dm:x".into());
        state.save(&dir).unwrap();
        let (hub, mut inbound) = mpsc::unbounded_channel();
        let (syncer, _renderer) = ragon_chat::matrix::pair_for_tests(MatrixApi::new(&root, "token"), dir.clone(), BOT, hub);
        let task = tokio::spawn(syncer.with_accounts(false).run());
        let moved = tokio::time::timeout(Duration::from_secs(20), async {
            while MatrixState::load(&dir).next_batch.as_deref() != Some(last) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        task.abort();
        moved.expect("the bridge never got past the large batch");
        let read = std::iter::from_fn(|| inbound.try_recv().ok())
            .map(|message| match message {
                Inbound::Text { chat, text } => format!("{chat} {text}"),
                other => panic!("{other:?}"),
            })
            .collect();
        let left = self.asked.lock().unwrap().iter().filter_map(|(path, _)| path.strip_suffix("/leave")?.rsplit('/').next().map(str::to_string)).collect();
        (read, left)
    }
}

/// The encrypted room, and the one that somebody else came into.
fn not_private() -> BTreeSet<String> {
    ["!crowd:x".to_string(), "!secret:x".to_string()].into()
}

#[tokio::test]
async fn a_matrix_batch_with_too_much_member_state_is_taken_without_it() {
    let stand = Backlog::default();
    let (mut read, left) = stand.run(Some("1")).await;
    assert_eq!(read.pop().as_deref(), Some("matrix:!dm:x message 5"), "the sync after it is read too");
    let whole = ["!dm:x message 1", "!dm:x message 2", "!dm:x message 3", "!dm:x message 4", "!gone:x message 41", "!gone:x message 42"];
    assert_eq!(read, whole.map(|line| format!("matrix:{line}")));
    assert_eq!(left, not_private());
    assert!(stand.asked("/messages").is_empty());
}

#[tokio::test]
async fn a_matrix_backlog_larger_than_the_limit_is_read_room_by_room() {
    let stand = Backlog { long: true, ..Backlog::default() };
    let (mut read, left) = stand.run(Some("1")).await;
    assert_eq!(read.pop().as_deref(), Some("matrix:!dm:x message 5"), "the sync after it is read too");
    // Each once and in order; the room whose older events the homeserver refuses holds up nothing.
    let parts = ["!dm:x message 1", "!dm:x message 2", "!dm:x message 3", "!dm:x message 4", "!gone:x message 42"];
    assert_eq!(read, parts.map(|line| format!("matrix:{line}")));
    assert_eq!(left, not_private());
}

#[tokio::test]
async fn a_first_matrix_sync_larger_than_the_limit_answers_nothing_old() {
    for long in [false, true] {
        let stand = Backlog { long, ..Backlog::default() };
        let (read, left) = stand.run(None).await;
        assert_eq!(read, ["matrix:!dm:x message 5"]);
        assert_eq!(left, BTreeSet::from(["!secret:x".to_string()]));
        assert!(stand.asked("/messages").is_empty());
    }
}

/// The messages of the direct chat among `read`, in the order the bridge took them.
fn direct(read: &[String]) -> Vec<&str> {
    read.iter().filter_map(|line| line.strip_prefix("matrix:!dm:x message ")).collect()
}

#[tokio::test]
async fn a_matrix_backlog_in_short_pages_is_read_to_its_end_and_in_order() {
    let stand = Backlog { long: true, pages: Pages::Short, ..Backlog::default() };
    let (read, left) = stand.run(Some("1")).await;
    assert_eq!(direct(&read), ["1", "2", "3", "4", "5"]);
    assert_eq!(left, not_private());
    let since: Vec<String> = stand.asked("/sync").iter().map(|query| query["since"].clone()).collect();
    assert_eq!(since[..4], ["1", "1", "1", "2"], "the cursor moves once, past the whole batch");
    // Message 5 ends the run, so the request after it may not have been sent yet.
    assert!(since.get(4).is_none_or(|next| next == "3"), "{since:?}");
}

#[tokio::test]
async fn matrix_pages_that_lead_nowhere_end_the_backlog() {
    let stand = Backlog { long: true, pages: Pages::Circle, ..Backlog::default() };
    let (read, _) = stand.run(Some("1")).await;
    assert_eq!(direct(&read), ["2", "3", "4", "5"], "no message is taken twice");
    let stand = Backlog { long: true, pages: Pages::Endless, ..Backlog::default() };
    let (read, _) = stand.run(Some("1")).await;
    assert_eq!(direct(&read), ["4", "5"]);
    let asked = stand.asked("/messages").len();
    assert!((10..=200).contains(&asked), "{asked} requests");
}

#[tokio::test]
async fn a_matrix_page_that_breaks_off_is_asked_for_again() {
    let stand = Backlog { long: true, pages: Pages::Cut, ..Backlog::default() };
    let (read, _) = stand.run(Some("1")).await;
    assert_eq!(direct(&read), ["1", "2", "3", "4", "5"]);
}

#[tokio::test]
async fn a_matrix_batch_too_large_with_one_event_a_room_is_taken_one_room_at_a_time() {
    for invited in [false, true] {
        let stand = Backlog { vast: true, invited, ..Backlog::default() };
        let (read, left) = stand.run(Some("1")).await;
        // Message 5 is in the room's own sync and in the next one.
        assert_eq!(direct(&read), ["1", "2", "3", "4", "5"]);
        let gone: Vec<&String> = read.iter().filter(|line| line.contains("!gone:x")).collect();
        assert_eq!(gone, ["matrix:!gone:x message 41", "matrix:!gone:x message 42"]);
        assert_eq!(left, not_private());
        // Invites that are themselves too large are left where they are.
        assert_eq!(stand.asked("/join/!new:x").len(), usize::from(!invited));
    }
}

#[tokio::test]
async fn a_first_matrix_sync_too_large_with_one_event_a_room_answers_nothing_old() {
    let stand = Backlog { vast: true, ..Backlog::default() };
    let (read, left) = stand.run(None).await;
    // Message 5 came while the first sync was taken: it is answered, by the sync after it.
    assert_eq!(direct(&read), ["5"]);
    assert_eq!(read.len(), 1);
    assert_eq!(left, BTreeSet::from(["!secret:x".to_string()]));
}

#[tokio::test]
async fn a_matrix_batch_taken_one_room_at_a_time_survives_a_break() {
    let stand = Backlog { vast: true, rough: true, ..Backlog::default() };
    let (mut read, left) = stand.run(Some("1")).await;
    // The refused room is read with the next try, which takes nothing twice.
    read.sort();
    let all = ["!dm:x message 1", "!dm:x message 2", "!dm:x message 3", "!dm:x message 4", "!dm:x message 5", "!gone:x message 41", "!gone:x message 42"];
    assert_eq!(read, all.map(|line| format!("matrix:{line}")));
    assert_eq!(left, not_private());
}


#[tokio::test]
async fn a_matrix_room_over_the_cap_is_recovered_in_smaller_pages() {
    let stand = Backlog { vast: true, room_cap: true, ..Backlog::default() };
    let (read, left) = stand.run(Some("1")).await;
    assert_eq!(direct(&read), ["1", "2", "3", "4", "5"]);
    assert_eq!(left, not_private());
}

#[tokio::test]
async fn a_matrix_history_over_the_recovery_budget_retries_the_same_cursor() {
    let stand = Backlog { long: true, large_history: true, pages: Pages::Short, ..Backlog::default() };
    let (read, _) = stand.run(Some("1")).await;
    assert_eq!(direct(&read), ["1", "2", "3", "4", "5"]);
    let requests = stand.asked("/sync");
    let cursors: Vec<_> = requests.iter().map(|query| query["since"].as_str()).collect();
    assert!(cursors.starts_with(&["1", "1", "1", "1", "1", "1", "2"]), "{cursors:?}");
}

#[tokio::test]
async fn successive_matrix_room_recoveries_expire_old_overlap_ids() {
    let stand = Backlog { vast: true, successive: true, ..Backlog::default() };
    let (read, _) = stand.run(Some("1")).await;
    // The second batch repeats 5, and the third repeats 6. The third also returns 1
    // as a fixture sentinel to expose whether the first batch's overlap still applies.
    assert_eq!(direct(&read), ["1", "2", "3", "4", "5", "6", "1"]);
}
