//! The account's conversation store, on scratch folders (specs/DREAMFERENCE_RAGON_CHAT.md, "Views").

use std::path::Path;

use ragon_views::APPROVAL_MS;
use ragon_views::Context;
use ragon_views::Note;
use ragon_views::Refusal;
use ragon_views::Store;
use ragon_views::View;
use serde_json::Value;
use serde_json::json;

const HOUR: u64 = 60 * 60 * 1000;

fn view(name: &str) -> View {
    let (messenger, topic) = name.split_once('/').map_or((name, None), |(messenger, topic)| (messenger, Some(topic.to_string())));
    View { messenger: messenger.to_string(), identity: format!("{messenger}-owner"), topic }
}

fn open(_: Option<&str>) -> bool {
    false
}

fn at(now: u64) -> Context<'static> {
    Context { now, home_after: Some(4 * HOUR), sealed: &open }
}

/// Runs a command as the web service does, erasures included.
fn run(store: &Store, name: &str, command: &str, args: Value, context: &Context) -> Result<Value, Refusal> {
    let view = view(name);
    let number = match command {
        "forget" => None,
        "delete" => Some(args["n"].as_u64().unwrap() as u32),
        _ => return store.command(&view, command, &args, context),
    };
    let erase = store.erase_begin(&view, number, args["confirm"].as_str().unwrap_or_default(), context)?;
    store.erase_end(erase, true, context)
}

fn ok(store: &Store, name: &str, command: &str, args: Value, context: &Context) -> Value {
    run(store, name, command, args, context).unwrap_or_else(|refusal| panic!("{name} {command}: {refusal:?}"))
}

fn refused(store: &Store, name: &str, command: &str, args: Value, context: &Context) -> &'static str {
    run(store, name, command, args, context).map_or_else(|refusal| refusal.code(), |answer| panic!("{name} {command}: {answer}"))
}

/// One question and its answer, in the session the view shows.
fn talk(store: &Store, name: &str, text: &str, thread: &str, context: &Context) -> Value {
    let started = ok(store, name, "say", json!({ "text": text }), context);
    assert_eq!(started["do"], "start", "{started}");
    ok(store, name, "bind", json!({ "turn": started["turn"], "thread": thread }), context);
    ok(store, name, "finish", json!({ "turn": started["turn"], "text": format!("answer to {text}") }), context);
    started
}

fn holds(answer: &Value, expected: &Value) -> bool {
    match (answer, expected) {
        (Value::Object(answer), Value::Object(expected)) => expected.iter().all(|(key, value)| answer.get(key).is_some_and(|got| holds(got, value))),
        (Value::Array(answer), Value::Array(expected)) => answer.len() == expected.len() && answer.iter().zip(expected).all(|(got, value)| holds(got, value)),
        _ => answer == expected,
    }
}

#[test]
fn the_common_sequence_holds_and_survives_a_restart_at_every_step() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../vectors/messenger-views.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (n, step) in fixture["steps"].as_array().unwrap().iter().enumerate() {
        let store = Store::open(dir.path()).unwrap();
        let args = step.get("args").cloned().unwrap_or(json!({}));
        match (run(&store, step["view"].as_str().unwrap(), step["command"].as_str().unwrap(), args, &at(1000 + n as u64)), step.get("refuse")) {
            (Err(refusal), Some(code)) => assert_eq!(refusal.code(), code, "step {n}: {step}"),
            (Ok(answer), None) => assert!(holds(&answer, &step["expect"]), "step {n}: {step}\nanswered {answer}"),
            (other, _) => panic!("step {n}: {step}\nanswered {other:?}"),
        }
    }
}

#[test]
fn a_silent_view_goes_home_and_another_stays() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    talk(&store, "telegram", "first", "h", &at(0));
    ok(&store, "telegram", "new", json!({}), &at(0));
    ok(&store, "signal", "use", json!({ "n": 1 }), &at(2 * HOUR));
    // A bridge that asks for notices is no person writing.
    ok(&store, "telegram", "notices", json!({}), &at(4 * HOUR - 1));
    let started = ok(&store, "telegram", "say", json!({ "text": "back" }), &at(4 * HOUR));
    assert_eq!((&started["session"], &started["returned"]), (&json!(0), &json!(true)));
    let status = ok(&store, "signal", "status", json!({}), &at(4 * HOUR));
    assert_eq!((&status["session"], &status["returned"]), (&json!(1), &json!(false)));

    let never = Context { now: 100 * HOUR, home_after: None, sealed: &open };
    assert_eq!(ok(&store, "signal", "status", json!({}), &never)["session"], 1, "0 turns the return off");
    // Choosing a session counts as writing, so the next message does not go home again.
    ok(&store, "signal", "use", json!({ "n": 1 }), &at(200 * HOUR));
    assert_eq!(ok(&store, "signal", "status", json!({}), &at(200 * HOUR + 1))["session"], 1);
}

#[test]
fn the_list_holds_the_ten_last_used() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    for n in 1..=12u64 {
        ok(&store, "signal", "new", json!({}), &at(n));
    }
    let listed = ok(&store, "telegram", "threads", json!({}), &at(20));
    let numbers: Vec<u64> = listed["threads"].as_array().unwrap().iter().map(|thread| thread["session"].as_u64().unwrap()).collect();
    assert_eq!(numbers, (3..=12).rev().collect::<Vec<_>>());
}

#[test]
fn history_shows_five_at_most_twenty_and_nothing_a_cut_write_left() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    for n in 0..12 {
        talk(&store, "signal", &format!("q{n}"), "h", &at(n));
    }
    let count = |args: Value| ok(&store, "telegram", "history", args, &at(50))["messages"].as_array().unwrap().len();
    assert_eq!((count(json!({})), count(json!({ "n": 7 })), count(json!({ "n": 500 }))), (5, 7, 20));
    assert_eq!(refused(&store, "telegram", "history", json!({ "n": 0 }), &at(50)), "bad_request");

    // A line whose index was never written does not count, and the next message replaces it.
    let file = dir.path().join("history/0.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("{\"role\":\"user\",\"te");
    std::fs::write(&file, text).unwrap();
    talk(&store, "signal", "after", "h", &at(60));
    let last = ok(&store, "telegram", "history", json!({ "n": 2 }), &at(61));
    assert_eq!((&last["messages"][0]["text"], &last["messages"][0]["at"], &last["messages"][0]["by"]), (&json!("after"), &json!(60), &json!("signal")));
}

#[test]
fn a_returning_view_hears_how_many_messages_it_missed_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    talk(&store, "telegram", "a", "h", &at(1));
    talk(&store, "signal", "b", "h", &at(2));
    talk(&store, "signal", "c", "h", &at(3));
    assert_eq!(talk(&store, "telegram", "d", "h", &at(4))["elsewhere"], 4);
    assert_eq!(talk(&store, "telegram", "e", "h", &at(5))["elsewhere"], 0);
}

#[test]
fn an_unanswered_approval_is_declined_after_ten_minutes_where_it_was_asked() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let turn = ok(&store, "telegram", "say", json!({ "text": "go" }), &at(0))["turn"].clone();
    let asked = ok(&store, "telegram", "ask", json!({ "turn": turn, "id": "r1", "text": "Run?", "choices": ["once", "no"] }), &at(5));
    let approval = asked["approval"].clone();
    assert_eq!(ok(&store, "telegram", "decision", json!({ "approval": approval }), &at(4 + APPROVAL_MS))["state"], "waiting");
    assert_eq!(refused(&store, "signal", "decision", json!({ "approval": approval }), &at(6)), "not_found", "only the asking bridge");
    let late = ok(&store, "signal", "answer", json!({ "approval": approval, "choice": "once" }), &at(5 + APPROVAL_MS));
    assert_eq!((&late["accepted"], &late["expired"]), (&json!(false), &json!(true)));
    assert_eq!(ok(&store, "telegram", "decision", json!({ "approval": approval }), &at(5 + APPROVAL_MS))["state"], "expired");
    assert_eq!(ok(&store, "telegram", "notices", json!({}), &at(5 + APPROVAL_MS))["events"][0]["kind"], "expired");
    assert_eq!(ok(&store, "signal", "notices", json!({}), &at(5 + APPROVAL_MS))["events"], json!([]));
}

/// The one place the owner's answer on the queue (O4) changes: a message is not taken, and nothing of it is kept.
#[test]
fn a_message_while_a_turn_runs_is_not_taken() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    ok(&store, "telegram", "say", json!({ "text": "one" }), &at(0));
    let busy = ok(&store, "signal", "say", json!({ "text": "two" }), &at(1));
    assert_eq!((&busy["do"], &busy["by"]), (&json!("busy"), &json!("telegram")));
    assert_eq!(ok(&store, "signal", "history", json!({}), &at(2))["messages"].as_array().unwrap().len(), 1);
}

#[test]
fn a_sealed_session_reaches_no_messenger_that_leaves_the_machine() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    talk(&store, "matrix", "opal home", "h", &at(1));
    ok(&store, "matrix", "new", json!({}), &at(2));
    let turn = ok(&store, "matrix", "say", json!({ "text": "opal secret", "files": ["opal.txt"] }), &at(3))["turn"].clone();
    ok(&store, "matrix", "bind", json!({ "turn": turn, "thread": "s" }), &at(3));
    ok(&store, "matrix", "ask", json!({ "turn": turn, "id": "r", "text": "opal?", "choices": ["once"] }), &at(3));
    ok(&store, "telegram", "use", json!({ "n": 1 }), &at(4));

    let sealed = |thread: Option<&str>| thread == Some("s");
    let on = Context { now: 5, home_after: None, sealed: &sealed };
    assert_eq!(ok(&store, "telegram", "status", json!({}), &on), json!({ "airgapped": true, "returned": false }));
    for (command, args) in [("history", json!({})), ("file", json!({ "n": 1 })), ("use", json!({ "n": 1 })), ("name", json!({ "text": "x" })), ("delete", json!({ "n": 1, "confirm": "DELETE" })), ("answer", json!({ "approval": format!("{turn}-r"), "choice": "once" }))] {
        assert_eq!(refused(&store, "telegram", command, args, &on), "not_found", "{command}");
    }
    let shown = [ok(&store, "telegram", "threads", json!({}), &on), ok(&store, "telegram", "find", json!({ "text": "opal" }), &on), ok(&store, "telegram", "stop", json!({}), &on)];
    assert_eq!(shown[0]["threads"].as_array().unwrap().len(), 1);
    assert_eq!(shown[1]["found"].as_array().unwrap().len(), 2, "Coordinatr's two messages stay to be found");
    assert_eq!(shown[2]["stopped"], false);
    assert!(!shown.iter().any(|answer| answer.to_string().contains("secret")), "{shown:?}");
    // Matrix stays on the machine and goes on.
    assert_eq!(ok(&store, "matrix", "history", json!({}), &on)["messages"][0]["text"], "opal secret");

    // The message is not taken, the session is left, and the next message starts another.
    assert_eq!(ok(&store, "telegram", "say", json!({ "text": "x" }), &on)["do"], "left");
    let next = ok(&store, "telegram", "say", json!({ "text": "y" }), &on);
    assert_eq!((&next["do"], &next["session"]), (&json!("start"), &json!(2)));
}

#[test]
fn a_sealed_coordinatr_keeps_its_view_waiting_and_its_notes_for_later() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    ok(&store, "telegram", "open", json!({}), &at(1));
    ok(&store, "matrix", "open", json!({}), &at(1));
    ok(&store, "telegram/7", "open", json!({}), &at(1));
    let note = |id: &str, at: u64| Note { id: id.to_string(), text: format!("report {id}"), at };
    store.add_notes("night", None, "a", vec![note("a", 10)], &at(20)).unwrap();
    // A second reader that saw the same start adds nothing twice.
    store.add_notes("night", None, "a", vec![note("a", 10)], &at(20)).unwrap();
    assert_eq!(store.cursor("night").unwrap().as_deref(), Some("a"));

    let everything = |_: Option<&str>| true;
    let on = Context { now: 30, home_after: None, sealed: &everything };
    assert_eq!(ok(&store, "telegram", "say", json!({ "text": "x" }), &on)["do"], "held");
    assert_eq!(ok(&store, "telegram", "notices", json!({}), &on)["notes"], json!([]));
    assert_eq!(ok(&store, "matrix", "notices", json!({}), &on)["notes"][0]["id"], "a");

    let told = ok(&store, "telegram", "notices", json!({}), &at(HOUR));
    assert_eq!((told["notes"].as_array().unwrap().len(), &told["notes"][0]["at"]), (1, &json!(10)), "its own time");
    ok(&store, "telegram", "seen", json!({ "note": told["notes"][0]["n"] }), &at(HOUR));
    assert_eq!(ok(&store, "telegram", "notices", json!({}), &at(HOUR))["notes"], json!([]), "once");
    assert_eq!(ok(&store, "telegram/7", "notices", json!({}), &at(HOUR))["notes"], json!([]), "once a messenger, not once a topic");
    // It is in Coordinatr's history, started no turn and counts as no message.
    let status = ok(&store, "telegram", "status", json!({}), &at(HOUR));
    assert_eq!((&status["session"], &status["running"]), (&json!(0), &Value::Null));
    assert_eq!(ok(&store, "telegram", "history", json!({}), &at(HOUR))["messages"][0]["role"], "note");
    assert_eq!(ok(&store, "telegram", "say", json!({ "text": "z" }), &at(HOUR))["elsewhere"], 0);
    // A messenger paired afterwards is told no old result.
    ok(&store, "signal", "open", json!({}), &at(HOUR));
    assert_eq!(ok(&store, "signal", "notices", json!({}), &at(HOUR))["notes"], json!([]));
}

#[test]
fn a_topic_is_a_session_of_its_own_and_keeps_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(ok(&store, "telegram/7", "open", json!({}), &at(0))["session"], 1);
    assert_eq!(ok(&store, "telegram", "open", json!({}), &at(0))["session"], 0);
    for (command, args) in [("home", json!({})), ("new", json!({})), ("use", json!({ "n": 0 }))] {
        assert_eq!(refused(&store, "telegram/7", command, args, &at(1)), "topic", "{command}");
    }
    assert_eq!(ok(&store, "telegram/7", "status", json!({}), &at(90 * HOUR))["session"], 1);
    ok(&store, "telegram/7", "close", json!({}), &at(90 * HOUR));
    assert_eq!(ok(&store, "signal", "use", json!({ "n": 1 }), &at(90 * HOUR))["session"], 1, "a closed topic leaves its session");
}

#[test]
fn unpairing_removes_the_view_and_its_topics_and_leaves_the_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    talk(&store, "telegram", "kept", "h", &at(0));
    ok(&store, "telegram/7", "open", json!({}), &at(0));
    ok(&store, "telegram", "close", json!({}), &at(1));
    assert_eq!(refused(&store, "telegram", "notices", json!({}), &at(1)), "not_found");
    assert_eq!(refused(&store, "telegram/7", "notices", json!({}), &at(1)), "not_found");
    assert_eq!(ok(&store, "signal", "threads", json!({}), &at(2))["threads"].as_array().unwrap().len(), 2);
    let again = ok(&store, "telegram", "open", json!({}), &at(3));
    assert_eq!((&again["first"], &again["messages"]), (&json!(true), &json!(2)));
}

#[test]
fn an_erasure_removes_the_words_from_the_disk_or_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    talk(&store, "telegram", "quartz", "h", &at(0));
    let everything = || {
        let mut text = std::fs::read_to_string(dir.path().join("index.json")).unwrap();
        for entry in std::fs::read_dir(dir.path().join("history")).unwrap() {
            text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
        }
        text
    };
    let telegram = view("telegram");
    let erase = store.erase_begin(&telegram, None, "FORGET", &at(1)).unwrap();
    assert_eq!(erase.thread.as_deref(), Some("h"));
    assert_eq!(refused(&store, "signal", "say", json!({ "text": "meanwhile" }), &at(1)), "busy");
    assert!(matches!(store.erase_begin(&telegram, None, "FORGET", &at(1)), Err(Refusal::Busy)));
    assert_eq!(store.erase_end(erase, false, &at(2)).unwrap()["erased"], false);
    assert!(everything().contains("quartz"), "the app-server kept the thread, so the words stay");

    ok(&store, "telegram", "say", json!({ "text": "running" }), &at(3));
    assert_eq!(refused(&store, "telegram", "forget", json!({ "confirm": "FORGET" }), &at(3)), "busy");
    ok(&store, "telegram", "stop", json!({}), &at(3));
    ok(&store, "telegram", "forget", json!({ "confirm": "FORGET" }), &at(4));
    assert!(!everything().contains("quartz"));
    assert_eq!(ok(&store, "telegram", "say", json!({ "text": "fresh" }), &at(5))["thread"], Value::Null);

    // The file an erasure cut short left is gone after the next start.
    std::fs::write(dir.path().join("history/9.jsonl"), "quartz\n").unwrap();
    drop(store);
    Store::open(dir.path()).unwrap();
    assert!(!everything().contains("quartz"));
}

/// Two web services of one home, one of them left running by an update: neither writes back what it read
/// before the other wrote, so no number is given twice.
#[test]
fn two_services_on_one_home_give_every_session_its_own_number() {
    let dir = tempfile::tempdir().unwrap();
    let stores = [Store::open(dir.path()).unwrap(), Store::open(dir.path()).unwrap()];
    let given = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for (store, name) in stores.iter().zip(["telegram", "signal"]) {
            let given = &given;
            scope.spawn(move || {
                for _ in 0..20 {
                    let number = ok(store, name, "new", json!({}), &at(1))["session"].as_u64().unwrap();
                    given.lock().unwrap().push(number);
                }
            });
        }
    });
    let mut given = given.into_inner().unwrap();
    given.sort_unstable();
    assert_eq!(given, (1..=40).collect::<Vec<_>>());
    let erase = stores[0].erase_begin(&view("matrix"), Some(7), "DELETE", &at(2)).unwrap();
    assert_eq!(refused(&stores[1], "signal", "use", json!({ "n": 7 }), &at(3)), "not_found");
    drop(erase);
    assert_eq!(ok(&stores[1], "signal", "use", json!({ "n": 7 }), &at(2 + ragon_views::ERASE_MS))["session"], 7, "an erasure that stopped in the middle");
}

#[test]
fn a_damaged_index_is_refused_and_kept() {
    for text in ["{", "{}", "{\"version\":2}"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.json"), text).unwrap();
        assert!(Store::open(dir.path()).is_err(), "{text}");
        assert_eq!(std::fs::read_to_string(dir.path().join("index.json")).unwrap(), text);
    }
}

#[cfg(unix)]
#[test]
fn the_files_are_the_owners_alone() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("account")).unwrap();
    talk(&store, "signal", "x", "h", &at(0));
    for (path, mode) in [("account", 0o700), ("account/history", 0o700), ("account/index.json", 0o600), ("account/history/0.jsonl", 0o600)] {
        assert_eq!(std::fs::metadata(dir.path().join(path)).unwrap().permissions().mode() & 0o777, mode, "{path}");
    }
}

#[test]
fn a_file_outside_the_sessions_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    for name in ["/etc/passwd", "../x", "a/../../x", "a\\b", "", "a//b"] {
        assert_eq!(refused(&store, "signal", "say", json!({ "text": "x", "files": [name] }), &at(0)), "bad_request", "{name}");
    }
}
