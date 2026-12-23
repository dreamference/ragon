//! Matrix group rooms (MESSENGER_GROUPS GR6) against a stand-in homeserver, and the adapter's output
//! driven into the real hub with a stand-in agent: never a homeserver, never beyond loopback.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use ragon_chat::agent::AgentCommand;
use ragon_chat::agent::AgentHandle;
use ragon_chat::bindings::Binding;
use ragon_chat::bindings::Bindings;
use ragon_chat::groups::Change;
use ragon_chat::groups::Folder;
use ragon_chat::groups::Groups;
use ragon_chat::groups::Role;
use ragon_chat::groups::run_command;
use ragon_chat::hub::Hub;
use ragon_chat::hub::HubConfig;
use ragon_chat::hub::Inbound;
use ragon_chat::hub::Outbound;
use ragon_chat::matrix::MatrixApi;
use ragon_chat::matrix::Syncer;
use ragon_chat::store::MatrixConfig;
use ragon_chat::store::MatrixState;
use ragon_chat::store::write_private;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

const BOT: &str = "@ragon:node.example";
const OWNER: &str = "@owner:node.example";
const FRIEND: &str = "@friend:node.example";
const EVE: &str = "@eve:node.example";
const ROOM: &str = "!team:node.example";
const CHAT: &str = "matrix:!team:node.example";

#[derive(Clone, Default)]
struct Stand {
    calls: Arc<Mutex<Vec<(String, Value)>>>,
    /// Who is in or invited to each room (percent-encoded as in the path); none: the homeserver fails.
    members: Arc<Mutex<HashMap<String, Vec<(&'static str, &'static str)>>>>,
    /// Once a request whose path has this in it arrived, Eve is invited to every room.
    invited_by: Arc<Mutex<Option<&'static str>>>,
}

impl Stand {
    fn calls(&self, part: &str) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().iter().filter(|(path, _)| path.contains(part)).cloned().collect()
    }
    fn people(&self, room: &str, people: &[(&'static str, &'static str)]) {
        self.members.lock().unwrap().insert(ragon_chat::matrix::encode(room), people.to_vec());
    }
}

async fn rest(State(stand): State<Stand>, method: Method, uri: Uri, body: Bytes) -> (StatusCode, Json<Value>) {
    let path = uri.path().to_string();
    let sent = {
        let mut calls = stand.calls.lock().unwrap();
        calls.push((format!("{method} {path}"), serde_json::from_slice(&body).unwrap_or(Value::Null)));
        calls.iter().filter(|(path, _)| path.contains("/send/")).count()
    };
    if path.ends_with("/members") {
        let room = path.split('/').rev().nth(1).unwrap_or_default().to_string();
        let invited = stand.invited_by.lock().unwrap().is_some_and(|part| !stand.calls(part).is_empty());
        let Some(mut people) = stand.members.lock().unwrap().get(&room).cloned() else {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "errcode": "M_UNKNOWN", "error": "down" })));
        };
        if invited {
            people.push((EVE, "invite"));
        }
        let chunk: Vec<Value> = people.iter().map(|(user, is)| json!({ "type": "m.room.member", "state_key": user, "content": { "membership": is } })).collect();
        return (StatusCode::OK, Json(json!({ "chunk": chunk })));
    }
    let answer = if path.ends_with("/event/%24from-bot") {
        json!({ "sender": BOT })
    } else if path.contains("/event/") {
        json!({ "sender": EVE })
    } else {
        json!({ "event_id": format!("$e{sent}"), "content_uri": "mxc://node.example/up" })
    };
    (StatusCode::OK, Json(answer))
}

struct Rig {
    stand: Stand,
    api: MatrixApi,
    dir: PathBuf,
    config: MatrixConfig,
    syncer: Syncer,
    renderer: ragon_chat::matrix::Renderer,
    inbound: mpsc::UnboundedReceiver<Inbound>,
}

async fn rig(tag: &str, groups: bool) -> Rig {
    let stand = Stand::default();
    let app = Router::new().fallback(rest).with_state(stand.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("ragon-chat-mxg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let config = json!({ "homeserver": root, "server_name": "node.example", "user_id": BOT, "access_token": "bot-token", "allowed": [OWNER] });
    write_private(&MatrixConfig::path(&dir), &config.to_string()).unwrap();
    let mut bindings = Bindings::default();
    bindings.bind("matrix", OWNER, Binding { username: "ada".into(), key: "sk-ragon-test".into(), chat: "matrix:!dm:x".into() });
    bindings.save(&dir).unwrap();
    let config = MatrixConfig::load(&dir).unwrap();
    let (hub, inbound) = mpsc::unbounded_channel();
    let api = MatrixApi::new(&root, "bot-token");
    let (syncer, renderer) = ragon_chat::matrix::pair_for_tests(api.clone(), dir.clone(), BOT, hub);
    let (syncer, renderer) = (syncer.with_groups(groups), renderer.with_groups(groups));
    stand.people(ROOM, &[(BOT, "join"), (OWNER, "join"), (FRIEND, "join"), (EVE, "join")]);
    Rig { stand, api, dir, config, syncer, renderer, inbound }
}

impl Rig {
    async fn events(&self, room: &str, count: Option<u64>, events: Vec<Value>) {
        let summary = count.map_or(json!({}), |count| json!({ "m.joined_member_count": count }));
        let body = json!({ "next_batch": "s", "rooms": { "join": { room: { "summary": summary, "timeline": { "events": events } } } } });
        self.syncer.handle(&self.config, &body, false).await;
    }
    fn allow(&self, members: &[&str]) {
        assert!(Groups::apply(&self.dir, &Change::Allow { chat: CHAT, name: "Team" }).unwrap());
        for user in members {
            assert!(Groups::apply(&self.dir, &Change::AddMember { chat: CHAT, user }).unwrap());
        }
    }
    fn heard(&mut self) -> Vec<Inbound> {
        std::iter::from_fn(|| self.inbound.try_recv().ok()).collect()
    }
}

fn message(sender: &str, content: Value) -> Value {
    json!({ "type": "m.room.message", "sender": sender, "event_id": "$m", "content": content })
}

fn plain(sender: &str, body: &str) -> Value {
    message(sender, json!({ "msgtype": "m.text", "body": body }))
}

fn tag(sender: &str, body: &str) -> Value {
    message(sender, json!({ "msgtype": "m.text", "body": format!("{BOT}: {body}"), "m.mentions": { "user_ids": [BOT] } }))
}

fn group(sender: &str, text: &str) -> Inbound {
    Inbound::Group { chat: CHAT.into(), sender: sender.into(), tagged: true, text: text.into() }
}

#[test]
fn matrix_groups_need_both_switches_on() {
    use ragon_chat::cli::groups_on;
    let on = |features: &str, chat: &str| groups_on(&format!("[features]\n{features}\n[chat]\n{chat}\n"), "matrix_groups");
    assert!(!groups_on("", "matrix_groups"));
    assert!(!on("messenger_groups = true", ""));
    assert!(!on("messenger_groups = true", "telegram_groups = true"));
    assert!(!on("", "matrix_groups = true"));
    assert!(!on("messenger_groups = false", "matrix_groups = true"));
    assert!(on("messenger_groups = true", "matrix_groups = true"));
}

#[tokio::test]
async fn with_groups_off_the_bot_leaves_a_room_with_a_third_member_and_asks_nothing() {
    let mut rig = rig("off", false).await;
    rig.events(ROOM, Some(4), vec![tag(OWNER, "hello")]).await;
    assert!(rig.heard().is_empty());
    assert_eq!(rig.stand.calls("/leave").len(), 1);
    assert_eq!(rig.stand.calls("/send/")[0].1["body"], "Ragon talks one to one only, so it is leaving this room.");
    rig.events("!two:x", None, vec![plain(OWNER, "hello")]).await;
    assert_eq!(rig.heard(), vec![Inbound::Text { chat: "matrix:!two:x".into(), text: "hello".into() }]);
    assert!(rig.stand.calls("/members").is_empty());
}

/// A room that was a group while groups were on is not read as a direct one once they are off, though
/// the homeserver does not repeat the member count.
#[tokio::test]
async fn turning_groups_off_makes_the_bot_leave_the_group_it_was_in() {
    let mut on = rig("turned-off", true).await;
    on.events(ROOM, Some(4), vec![]).await;
    assert!(on.stand.calls("/leave").is_empty() && on.stand.calls("/send/").is_empty(), "it stays and says nothing");
    let (hub, mut inbound) = mpsc::unbounded_channel();
    let (off, _) = ragon_chat::matrix::pair_for_tests(on.api.clone(), on.dir.clone(), BOT, hub);
    on.syncer = off;
    on.events(ROOM, None, vec![plain(OWNER, "private question")]).await;
    assert!(inbound.try_recv().is_err());
    assert_eq!(on.stand.calls("/leave").len(), 1);
    assert_eq!(Bindings::load(&on.dir).get("matrix", OWNER).unwrap().chat, "matrix:!dm:x");
}

#[tokio::test]
async fn only_a_tag_or_a_reply_to_the_bot_is_read() {
    let mut rig = rig("tags", true).await;
    rig.allow(&[]);
    let text = |extra: Value| {
        let mut content = json!({ "msgtype": "m.text", "body": "words" });
        content.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        message(EVE, content)
    };
    let mention = json!({ "user_ids": [BOT] });
    let ignored = vec![
        plain(EVE, "between us"),
        plain(EVE, &format!("{BOT} a name in the text is no mention")),
        text(json!({ "m.mentions": { "user_ids": [FRIEND] } })),
        text(json!({ "m.mentions": { "room": true } })),
        text(json!({ "m.mentions": mention, "msgtype": "m.notice" })),
        text(json!({ "m.mentions": mention, "m.relates_to": { "rel_type": "m.replace", "event_id": "$m" } })),
        text(json!({ "m.relates_to": { "m.in_reply_to": { "event_id": "$from-eve" } } })),
        text(json!({ "m.relates_to": { "rel_type": "m.thread", "is_falling_back": true, "m.in_reply_to": { "event_id": "$from-bot" } } })),
        tag(BOT, "my own"),
        tag(EVE, ""),
        text(json!({ "m.mentions": mention, "msgtype": "m.image", "url": "mxc://node.example/1" })),
    ];
    rig.events(ROOM, None, ignored).await;
    assert_eq!(rig.heard(), vec![]);
    let read = vec![
        tag(EVE, "what is new?"),
        message(FRIEND, json!({ "msgtype": "m.text", "body": "> <@ragon:node.example> secret words\n\nand then?", "m.relates_to": { "m.in_reply_to": { "event_id": "$from-bot" } } })),
        message(FRIEND, json!({ "msgtype": "m.image", "filename": "a.png", "body": "ragon: what is this?", "url": "mxc://node.example/1", "m.mentions": mention })),
        tag(EVE, "/stop"),
    ];
    rig.events(ROOM, None, read).await;
    let stop = Inbound::GroupStop { chat: CHAT.into(), sender: EVE.into() };
    assert_eq!(rig.heard(), vec![group(EVE, "what is new?"), group(FRIEND, "and then?"), group(FRIEND, "what is this?\n\n[left out, not read: attachments]"), stop]);
    assert!(rig.stand.calls("/media/").is_empty(), "files in a group are not fetched");
}

#[tokio::test]
async fn messages_from_before_the_bot_joined_are_not_answered() {
    let mut rig = rig("history", true).await;
    let joined = json!({ "type": "m.room.member", "sender": BOT, "state_key": BOT, "content": { "membership": "join" } });
    let renamed = json!({ "type": "m.room.member", "sender": BOT, "state_key": BOT, "content": { "membership": "join", "displayname": "R" }, "unsigned": { "prev_content": { "membership": "join" } } });
    rig.events(ROOM, Some(4), vec![tag(OWNER, "old"), joined, tag(OWNER, "new"), renamed]).await;
    assert_eq!(rig.heard(), vec![group(OWNER, "new")]);
}

/// The owner writes before the others accepted: they will read the answer, so it is a group already.
#[tokio::test]
async fn invited_people_make_a_group_and_the_pairing_does_not_move_there() {
    let mut rig = rig("invited", true).await;
    rig.stand.people(ROOM, &[(BOT, "join"), (OWNER, "join"), (FRIEND, "invite"), (EVE, "leave")]);
    rig.events(ROOM, Some(2), vec![plain(OWNER, "hello all"), tag(OWNER, "hello")]).await;
    assert_eq!(rig.heard(), vec![group(OWNER, "hello")]);
    assert_eq!(Bindings::load(&rig.dir).get("matrix", OWNER).unwrap().chat, "matrix:!dm:x");
    rig.events(ROOM, None, vec![tag(FRIEND, "me too")]).await;
    assert_eq!(rig.heard(), vec![group(FRIEND, "me too")]);
    assert_eq!(rig.stand.calls("/members").len(), 1, "a known group is not asked about again");
}

#[tokio::test]
async fn direct_conversations_work_as_before_with_groups_on() {
    let mut rig = rig("direct", true).await;
    rig.stand.people("!dm:x", &[(BOT, "join"), (OWNER, "join"), (EVE, "leave")]);
    rig.events("!dm:x", None, vec![plain(OWNER, "hello")]).await;
    rig.stand.people("!other:x", &[(BOT, "join"), (OWNER, "join")]);
    rig.events("!other:x", None, vec![plain(OWNER, "over here")]).await;
    let text = |chat: &str, text: &str| Inbound::Text { chat: chat.into(), text: text.into() };
    assert_eq!(rig.heard(), vec![text("matrix:!dm:x", "hello"), text("matrix:!other:x", "over here")]);
    assert_eq!(Bindings::load(&rig.dir).get("matrix", OWNER).unwrap().chat, "matrix:!other:x");
}

/// Private answers and approvals go to a direct room, so it never turns into a group.
#[tokio::test]
async fn a_direct_room_cannot_become_a_group() {
    let mut rig = rig("private", true).await;
    let mut state = MatrixState::load(&rig.dir);
    state.rooms.insert(OWNER.into(), "!opened:x".into());
    state.save(&rig.dir).unwrap();
    write_private(&rig.dir.join("threads.json"), &json!({ "chats": { "matrix:!earlier:x": { "current": "t1", "recent": [{ "id": "t1", "name": "private" }] } } }).to_string()).unwrap();
    for room in ["!dm:x", "!opened:x", "!earlier:x"] {
        let (code, line) = run_command(&rig.dir, "matrix", &["allow".to_string(), room.to_string()]);
        assert!(code == 1 && line.contains("direct conversation"), "{room}: {line}");
        rig.events(room, Some(3), vec![tag(OWNER, "hello")]).await;
    }
    assert!(rig.heard().is_empty());
    assert_eq!(rig.stand.calls("/leave").len(), 3);
    assert!(rig.stand.calls("/send/").iter().all(|(_, body)| body["body"].as_str().unwrap().contains("Create a new room")));
    assert_eq!(run_command(&rig.dir, "matrix", &["allow".to_string(), ROOM.to_string()]).0, 0);
}

/// The joined count stays two while a third person is only invited.
#[tokio::test]
async fn a_direct_room_somebody_is_invited_to_is_left_before_anything_is_read() {
    let mut rig = rig("invited-direct", true).await;
    rig.stand.people("!dm:x", &[(BOT, "join"), (OWNER, "join"), (EVE, "invite")]);
    rig.events("!dm:x", Some(2), vec![plain(OWNER, "something private")]).await;
    assert!(rig.heard().is_empty());
    assert_eq!(rig.stand.calls("/leave").len(), 1);
    let invite = json!({ "type": "m.room.member", "sender": OWNER, "state_key": EVE, "content": { "membership": "invite" } });
    rig.events("!dm:x", None, vec![invite]).await;
    assert_eq!(rig.stand.calls("/leave").len(), 2, "the invitation alone is enough");
}

/// A new room's first batch may hold only joins and invitations: the pairing stays where it was, and
/// the room is a group once more people are in it.
#[tokio::test]
async fn joining_and_inviting_do_not_move_the_pairing() {
    let mut rig = rig("members-only", true).await;
    let member = |who: &str, is: &str| json!({ "type": "m.room.member", "sender": OWNER, "state_key": who, "content": { "membership": is } });
    rig.stand.people(ROOM, &[(BOT, "join"), (OWNER, "join")]);
    rig.events(ROOM, Some(2), vec![member(OWNER, "join")]).await;
    assert_eq!(Bindings::load(&rig.dir).get("matrix", OWNER).unwrap().chat, "matrix:!dm:x");
    rig.stand.people(ROOM, &[(BOT, "join"), (OWNER, "join"), (FRIEND, "invite")]);
    rig.events(ROOM, None, vec![member(FRIEND, "invite")]).await;
    rig.events(ROOM, None, vec![tag(OWNER, "hello")]).await;
    assert_eq!(rig.heard(), vec![group(OWNER, "hello")]);
    assert_eq!(Bindings::load(&rig.dir).get("matrix", OWNER).unwrap().chat, "matrix:!dm:x");
    assert!(rig.stand.calls("/leave").is_empty());
}

/// An answer or approval that was under way when somebody was invited is not sent there, nor one whose
/// readers cannot be checked; a group gets its own.
#[tokio::test]
async fn a_private_answer_is_not_sent_once_somebody_else_is_invited() {
    let rig = rig("pending-output", true).await;
    let answer = |chat: &str| Outbound::Message { chat: chat.into(), markdown: "private".into() };
    let approval = || Outbound::Approval { chat: "matrix:!dm:x".into(), id: "3".into(), text: "Run `make`?".into(), options: vec!["Approve once".into(), "Decline".into()] };
    rig.renderer.render(answer("matrix:!dm:x")).await;
    assert!(rig.stand.calls("/send/").is_empty(), "the members could not be read");
    rig.stand.people("!dm:x", &[(BOT, "join"), (OWNER, "join")]);
    rig.renderer.render(answer("matrix:!dm:x")).await;
    rig.renderer.render(approval()).await;
    assert_eq!(rig.stand.calls("/send/").len(), 2);
    rig.stand.people("!dm:x", &[(BOT, "join"), (OWNER, "join"), (EVE, "invite")]);
    rig.renderer.render(answer("matrix:!dm:x")).await;
    rig.renderer.render(approval()).await;
    assert_eq!(rig.stand.calls("/send/").len(), 2);
    rig.events(ROOM, Some(4), vec![]).await;
    rig.renderer.render(answer(CHAT)).await;
    assert_eq!(rig.stand.calls("/send/").len(), 3);
}

/// Two people are not proof: the one the room is with can leave after inviting somebody.
#[tokio::test]
async fn a_direct_rooms_next_occupant_gets_nothing_of_the_first() {
    let mut rig = rig("replaced", true).await;
    let answer = |chat: &str| Outbound::Message { chat: chat.into(), markdown: "private".into() };
    // A room the user made: it is with the one who first wrote in it, on a node without accounts too.
    rig.syncer = rig.syncer.with_accounts(false);
    rig.stand.people("!made:x", &[(BOT, "join"), (OWNER, "join")]);
    rig.renderer.render(answer("matrix:!made:x")).await;
    assert!(rig.stand.calls("/send/").is_empty(), "nobody is on record for the room yet");
    rig.events("!made:x", None, vec![plain(OWNER, "hello")]).await;
    assert_eq!(rig.heard().len(), 1);
    rig.renderer.render(answer("matrix:!made:x")).await;
    assert_eq!(rig.stand.calls("/send/").len(), 1);
    for room in ["!made:x", "!dm:x"] {
        rig.stand.people(room, &[(BOT, "join"), (OWNER, "leave"), (EVE, "join")]);
        rig.renderer.render(answer(&format!("matrix:{room}"))).await;
        assert_eq!(rig.stand.calls("/send/").iter().filter(|(_, body)| body["body"] == "private").count(), 1, "{room}");
        rig.events(room, None, vec![plain(EVE, "what was it?")]).await;
        assert!(rig.heard().is_empty());
    }
    assert_eq!(rig.stand.calls("/leave").len(), 2);
}

/// Somebody is invited while a file is uploaded or after the first part of a long answer.
#[tokio::test]
async fn who_reads_a_direct_room_is_checked_before_every_message() {
    let both = [(BOT, "join"), (OWNER, "join")];
    let long = rig("late-part", true).await;
    long.stand.people("!dm:x", &both);
    *long.stand.invited_by.lock().unwrap() = Some("/send/");
    long.renderer.render(Outbound::Message { chat: "matrix:!dm:x".into(), markdown: "word ".repeat(ragon_chat::matrix::MESSAGE_LIMIT / 2) }).await;
    assert_eq!(long.stand.calls("/send/").len(), 1, "the parts after the invitation stay here");
    let file = rig("late-file", true).await;
    file.stand.people("!dm:x", &both);
    *file.stand.invited_by.lock().unwrap() = Some("/upload");
    file.renderer.render(Outbound::File { chat: "matrix:!dm:x".into(), name: "a.txt".into(), bytes: b"private".to_vec() }).await;
    assert_eq!(file.stand.calls("/upload").len(), 1);
    assert!(file.stand.calls("/send/").is_empty(), "neither the file nor a line about it");
}

#[tokio::test]
async fn a_room_whose_members_cannot_be_read_gets_no_answer_and_is_told() {
    let mut rig = rig("unreadable", true).await;
    rig.events("!unknown:x", None, vec![plain(OWNER, "hello")]).await;
    assert!(rig.heard().is_empty());
    assert!(rig.stand.calls("/send/")[0].1["body"].as_str().unwrap().contains("could not check who is in this room"));
    assert_eq!(Bindings::load(&rig.dir).get("matrix", OWNER).unwrap().chat, "matrix:!dm:x");
}

type Requests = Arc<Mutex<Vec<(String, Value)>>>;

fn agent() -> (AgentHandle, Requests) {
    let (link, mut commands) = AgentHandle::channel();
    let requests = Requests::default();
    let log = requests.clone();
    tokio::spawn(async move {
        while let Some(command) = commands.recv().await {
            match command {
                AgentCommand::Request { method, params, reply, .. } => {
                    let result = match method.as_str() {
                        "thread/start" => json!({ "thread": { "id": "work" } }),
                        "turn/start" => json!({ "turn": { "id": "turn", "status": "inProgress", "items": [] } }),
                        _ => json!({}),
                    };
                    log.lock().unwrap().push((method, params));
                    let _ = reply.send(Ok(result));
                }
                AgentCommand::Web { reply, .. } => {
                    let _ = reply.send(Ok(json!({ "level": "off" })));
                }
                AgentCommand::Respond { id, result } => log.lock().unwrap().push((format!("answer {id}"), result)),
                _ => {}
            }
        }
    });
    (link, requests)
}

/// The shared group suite (§9.1 GR4 to GR8) from the homeserver to the agent and back: an unknown
/// group is told once, a stranger starts nothing, a named member's task runs in the group's folder,
/// and its approval counts from a named member's reaction only.
#[tokio::test]
async fn a_group_room_reaches_the_agent_and_a_named_members_reaction_approves() {
    let mut rig = rig("hub", true).await;
    let (link, requests) = agent();
    let mut config = HubConfig::new(rig.dir.clone());
    config.messenger_groups = true;
    let mut hub = Hub::new(config, link, Box::new(|| false));
    let (out, mut shown) = mpsc::unbounded_channel();
    hub.add_adapter("matrix", out);
    macro_rules! say {
        ($event:expr) => {{
            rig.events(ROOM, None, vec![$event]).await;
            for inbound in rig.heard() {
                hub.on_inbound(inbound).await;
            }
            while let Ok(out) = shown.try_recv() {
                rig.renderer.render(out).await;
            }
        }};
    }
    let started = |method: &str| requests.lock().unwrap().iter().filter(|(name, _)| name == method).map(|(_, params)| params.clone()).collect::<Vec<_>>();

    say!(tag(OWNER, "hello"));
    say!(tag(OWNER, "hello again"));
    let told = rig.stand.calls("/send/");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].1["body"].as_str().unwrap().contains(&format!("ragon chat matrix group allow {ROOM}")));

    rig.allow(&[FRIEND]);
    let folder = Folder { repo: "team/site".into(), path: rig.dir.join("site").display().to_string() };
    assert!(Groups::apply(&rig.dir, &Change::SetFolder { chat: CHAT, folder: &folder }).unwrap());
    say!(tag(EVE, "delete it all"));
    assert!(started("thread/start").is_empty() && started("turn/start").is_empty());

    say!(tag(FRIEND, "fix the title"));
    assert_eq!(hub.turn_role("work"), Some(Role::Member));
    assert_eq!(started("thread/start")[0]["cwd"], folder.path.as_str());
    assert_eq!(started("turn/start")[0]["input"][0]["text"], "fix the title");

    let ask = json!({ "threadId": "work", "turnId": "turn", "itemId": "i", "command": "make", "cwd": folder.path });
    hub.on_event(json!({ "id": 7, "method": "item/commandExecution/requestApproval", "params": ask })).await;
    let mut posted = false;
    while let Ok(out) = shown.try_recv() {
        posted |= matches!(out, Outbound::Approval { .. });
        rig.renderer.render(out).await;
    }
    assert!(posted, "the group is asked");
    let asked = format!("$e{}", rig.stand.calls("/send/").len());
    let react = |sender: &str| json!({ "type": "m.reaction", "sender": sender, "content": { "m.relates_to": { "rel_type": "m.annotation", "event_id": asked, "key": "✅" } } });
    say!(react(EVE));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(started("answer 7").is_empty(), "a stranger approves nothing");
    say!(react(FRIEND));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(started("answer 7"), vec![json!({ "decision": "accept" })]);

    say!(tag(EVE, "/stop"));
    assert!(started("turn/interrupt").is_empty());
    say!(tag(FRIEND, "/stop"));
    assert_eq!(started("turn/interrupt").len(), 1);
}
