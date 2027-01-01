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

/// A homeserver with a valid backlog after the sync `1`: whole it is larger than the bridge reads.
#[derive(Clone, Default)]
struct Backlog {
    /// Whether it is too large without the member state too.
    long: bool,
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
        // Eve came in with a change that only the member state names.
        "!crowd:x" => vec![said(31, BOT), said(32, BOT)],
        "!gone:x" => vec![said(41, OWNER), said(42, OWNER)],
        _ => Vec::new(),
    }
}

impl Backlog {
    fn asked(&self, part: &str) -> Vec<HashMap<String, String>> {
        self.asked.lock().unwrap().iter().filter(|(path, _)| path.contains(part)).map(|(_, query)| query.clone()).collect()
    }

    fn sync(&self, query: &HashMap<String, String>) -> Value {
        match query.get("since").map(String::as_str) {
            Some("2") => return json!({ "next_batch": "3", "rooms": { "join": { "!dm:x": { "timeline": { "events": [said(5, OWNER)] } } } } }),
            Some("3") => return json!({ "next_batch": "3" }),
            _ => {}
        }
        let filter: Value = serde_json::from_str(&query["filter"]).unwrap();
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
        if members || (self.long && limit > 1) {
            let name = "a".repeat(60 * 1024);
            let many: Vec<Value> = (0..1100).map(|n| json!({ "type": "m.room.member", "state_key": format!("@u{n}:x"), "sender": BOT, "content": { "membership": "join", "displayname": name } })).collect();
            joined.insert("!hall:x".into(), json!({ "state": { "events": many }, "timeline": { "events": [] } }));
        }
        json!({ "next_batch": "2", "rooms": { "join": joined } })
    }

    fn answer(&self, path: &str, query: &HashMap<String, String>) -> (StatusCode, Value) {
        let room = path.split('/').find(|part| part.starts_with('!')).unwrap_or_default();
        if path.ends_with("/sync") {
            return (StatusCode::OK, self.sync(query));
        }
        if path.ends_with("/messages") {
            if room == "!gone:x" {
                return (StatusCode::FORBIDDEN, json!({ "errcode": "M_FORBIDDEN", "error": "not yours" }));
            }
            // The first question meets a server error that passes.
            if self.asked("/messages").len() == 1 {
                return (StatusCode::SERVICE_UNAVAILABLE, json!({ "errcode": "M_UNKNOWN" }));
            }
            assert_eq!((query["dir"].as_str(), query["to"].as_str()), ("b", "1"), "only what came after the last sync");
            let before: usize = query["from"].strip_prefix("before-").unwrap().parse().unwrap();
            let chunk: Vec<Value> = backlog(room)[..before].iter().rev().take(query["limit"].parse().unwrap()).cloned().collect();
            return (StatusCode::OK, json!({ "start": query["from"], "chunk": chunk }));
        }
        if path.ends_with("/state") {
            let people = [BOT, OWNER, "@eve:x"];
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
                (status, axum::Json(answer))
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
            while MatrixState::load(&dir).next_batch.as_deref() != Some("3") {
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
#[ignore = "bug #5199"]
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
#[ignore = "bug #5199"]
async fn a_matrix_backlog_larger_than_the_limit_is_read_room_by_room() {
    let stand = Backlog { long: true, ..Backlog::default() };
    let (mut read, left) = stand.run(Some("1")).await;
    assert_eq!(read.pop().as_deref(), Some("matrix:!dm:x message 5"), "the sync after it is read too");
    read.sort();
    // Each once; the room whose older events the homeserver refuses holds up nothing.
    let parts = ["!dm:x message 1", "!dm:x message 2", "!dm:x message 3", "!dm:x message 4", "!gone:x message 42"];
    assert_eq!(read, parts.map(|line| format!("matrix:{line}")));
    assert_eq!(left, not_private());
}

#[tokio::test]
#[ignore = "bug #5199"]
async fn a_first_matrix_sync_larger_than_the_limit_answers_nothing_old() {
    for long in [false, true] {
        let stand = Backlog { long, ..Backlog::default() };
        let (read, left) = stand.run(None).await;
        assert_eq!(read, ["matrix:!dm:x message 5"]);
        assert_eq!(left, BTreeSet::from(["!secret:x".to_string()]));
        assert!(stand.asked("/messages").is_empty());
    }
}
