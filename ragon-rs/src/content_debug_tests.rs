use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use codex_extension_api::ExtensionRegistry;
use codex_protocol::models::ResponseItem;
use codex_protocol::user_input::UserInput;
use serde_json::{Value, json};

use super::*;
use crate::turn_trace::Tracer;

const PROMPT: &str = "please check the marigold plan";
const ANSWER: &str = "the maple file is wrong";
const ARGUMENTS: &str = "{\"path\":\"/tmp/sequoia.txt\"}";
const WORDS: [&str; 3] = ["marigold", "maple", "sequoia"];
const IPC: &str = "00-01010101010101010101010101010101-0303030303030303-01";

fn item(value: Value) -> ResponseItem {
    serde_json::from_value(value).unwrap()
}

fn answer() -> Vec<ResponseItem> {
    vec![
        item(json!({ "type": "message", "role": "assistant",
            "content": [{ "type": "output_text", "text": ANSWER }] })),
        item(json!({ "type": "function_call", "name": "read", "arguments": ARGUMENTS, "call_id": "c1" })),
    ]
}

fn registry(store: &Store, tracer: Option<&'static Tracer>) -> ExtensionRegistry<()> {
    let mut builder = ExtensionRegistryBuilder::<()>::new();
    if let Some(tracer) = tracer {
        crate::turn_trace_hooks::install_on(&mut builder, tracer);
    }
    install_in(&mut builder, Some(store.clone()));
    builder.build()
}

/// The start of a turn as Codex tells its extensions; what they add to it.
fn begin(registry: &ExtensionRegistry<()>, thread: &str) -> usize {
    let data = ExtensionData::new(thread);
    let mut added = 0;
    for contributor in registry.turn_input_contributors() {
        let input = TurnInputContext {
            turn_id: "u1".into(),
            user_input: vec![UserInput::Text { text: PROMPT.into(), text_elements: Vec::new() }],
            environments: Vec::new(),
        };
        added += futures::executor::block_on(contributor.contribute(input, None, &data, &data, &data)).len();
    }
    added
}

/// One model request through every interceptor; the items that reach the session, and how many
/// interceptors there were.
fn ask(registry: &ExtensionRegistry<()>, thread: &str, kind: ModelRequestKind) -> (Vec<ResponseItem>, usize) {
    let events = answer().into_iter().map(|item| Ok(ResponseEvent::OutputItemDone(item)));
    let end = ResponseEvent::Completed {
        response_id: "r1".into(),
        token_usage: None,
        usage_metadata: None,
        end_turn: None,
    };
    let mut stream: ModelResponseStream =
        futures::stream::iter(events.chain([Ok(end)]).collect::<Vec<_>>()).boxed();
    let mut interceptors = 0;
    let mut metadata: Option<HashMap<String, String>> = None;
    for contributor in registry.model_request_contributors() {
        let input =
            ModelRequestInput { kind, thread_id: thread, client_metadata: &mut metadata, model: "m" };
        if let Some(interceptor) = contributor.request(input) {
            interceptors += 1;
            stream = interceptor.intercept(stream);
        }
    }
    assert!(metadata.is_none());
    let items = futures::executor::block_on(stream.collect::<Vec<_>>())
        .into_iter()
        .filter_map(|event| match event {
            Ok(ResponseEvent::OutputItemDone(item)) => Some(item),
            _ => None,
        })
        .collect();
    (items, interceptors)
}

fn lines(store: &Store) -> Vec<Value> {
    let mut found = Vec::new();
    for entry in store.list() {
        let text = std::fs::read_to_string(store.dir().join(format!("{}.jsonl", entry.id))).unwrap();
        found.extend(text.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()));
    }
    found
}

fn run(store: &Store, args: &[&str]) -> (i32, String) {
    let mut out = Vec::new();
    let args: Vec<String> = args.iter().map(ToString::to_string).collect();
    let code = run_in(store, &args, &mut out);
    (code, String::from_utf8(out).unwrap())
}

/// The files below `dir` that hold one of the sentinels' words.
fn holding(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(holding(&path));
        } else if path.is_file() {
            let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).to_lowercase();
            if WORDS.iter().any(|word| text.contains(word)) {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn a_turn_is_recorded_only_while_the_user_has_it_on_and_is_not_changed_by_it() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    let registry = registry(&store, None);

    assert_eq!(begin(&registry, "t1"), 0);
    assert_eq!(ask(&registry, "t1", ModelRequestKind::Generation), (answer(), 0));
    assert!(!store.dir().exists(), "off by default, and off leaves nothing");

    store.switch(true).unwrap();
    // The turn that ran already has no record; the next one does.
    assert_eq!(ask(&registry, "t1", ModelRequestKind::Generation).1, 0);
    assert_eq!(begin(&registry, "t1"), 0);
    assert_eq!(ask(&registry, "t1", ModelRequestKind::Generation), (answer(), 1));
    assert_eq!(ask(&registry, "another", ModelRequestKind::Generation).1, 0);
    let recorded = lines(&store);
    assert_eq!(recorded.iter().map(|l| l["kind"].as_str().unwrap()).collect::<Vec<_>>(), ["input", "answer", "answer"]);
    assert_eq!(recorded[0]["content"][0]["text"], PROMPT);
    assert_eq!(recorded[1]["content"]["content"][0]["text"], ANSWER);
    assert_eq!(recorded[2]["content"]["arguments"], ARGUMENTS);

    // Switched off in the middle of a turn: no more of it is kept, what is there stays.
    store.switch(false).unwrap();
    assert_eq!(ask(&registry, "t1", ModelRequestKind::Generation).0, answer());
    assert_eq!(lines(&store).len(), 3);
}

#[test]
fn a_turn_with_the_debug_store_on_leaves_no_text_in_the_traces_their_viewer_or_the_export() {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().join("t");
    let config = home.path().join("config.toml");
    std::fs::write(&config, "[features]\ntelemetry = true\n").unwrap();
    let writer = ragon_log::telemetry::Writer::start(true, &place).unwrap().unwrap();
    // What the exporter gets; ragon-rs/telemetry-export decodes what it sends of such lines.
    let exported = writer.follow();
    let tracer: &'static Tracer = Box::leak(Box::new(Tracer::new(Some((config, place.clone())))));
    let store = Store::new(home.path());
    store.switch(true).unwrap();
    let registry = registry(&store, Some(tracer));

    tracer.received("t1", Some(IPC)).started("u1");
    begin(&registry, "t1");
    assert_eq!(ask(&registry, "t1", ModelRequestKind::Generation), (answer(), 2));
    // The tool of the turn fails with the text of a file in its error.
    tracer.ended("u1", || json!(["failed", { "other": { "message": ARGUMENTS } }]));

    let traces = place.join("traces");
    let stored = || std::fs::read_dir(&traces).into_iter().flatten().flatten().any(|e| {
        std::fs::read_to_string(e.path()).is_ok_and(|text| text.contains("app-server.turn"))
    });
    for _ in 0..200 {
        if stored() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(stored(), "the turn was traced");
    // The writer keeps its lock file locked, and Windows lets nobody read a locked file. Ended, it has
    // also stored everything that arrived.
    drop(writer);
    let held = holding(home.path());
    assert_eq!(held.len(), 1, "{held:?}");
    assert!(held[0].starts_with(store.dir()));

    let trace = "01".repeat(16);
    let shown = [
        ragon_log::telemetry::view::overview(&place, now_ms(), 1).to_string(),
        ragon_log::telemetry::view::trace(&place, now_ms(), &trace).expect("the viewer has the trace").to_string(),
    ]
    .concat();
    assert!(shown.contains("app-server.turn"));
    assert!(WORDS.iter().all(|word| !shown.contains(word)), "{shown}");
    let exported = exported.iter().collect::<Vec<_>>().join("\n");
    assert!(exported.contains("app-server.turn"), "{exported}");
    assert!(WORDS.iter().all(|word| !exported.contains(word)), "{exported}");
}

#[test]
fn the_user_sees_each_record_with_its_size_and_deletes_it() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    assert_eq!(run(&store, &[]), (0, "content-debug is off.\nNo records.\n".into()));
    assert_eq!(line(&store), None);
    let (code, said) = run(&store, &["on"]);
    assert!(code == 0 && said.contains("up to 256.0 MiB") && said.contains(&store.dir().display().to_string()));
    assert!(line(&store).unwrap().contains("until you delete them"));
    for thread in ["t1", "t2", "t3"] {
        begin(&registry(&store, None), thread);
    }
    let records = store.list();
    let (_, listed) = run(&store, &["list"]);
    for record in &records {
        let row = listed.lines().find(|l| l.starts_with(&record.id)).unwrap();
        assert!(row.ends_with(&format!(" {} B", record.bytes)), "{row}");
    }
    assert!(listed.starts_with("content-debug is on.\n3 records, "));
    assert!(WORDS.iter().all(|word| !listed.contains(word)), "a list has no text");

    assert_eq!(run(&store, &["delete", &records[0].id]), (0, "Deleted 1 of 1.\n".into()));
    assert_eq!(run(&store, &["delete", &records[0].id]).0, 1);
    assert_eq!(store.list(), records[1..]);
    let (_, said) = run(&store, &["off"]);
    assert!(said.contains("2 records are still here"));
    for wrong in [&["delete"][..], &["delete", "--al"], &["clear"], &["on", "now"]] {
        assert_eq!(run(&store, wrong).0, 2, "{wrong:?}");
    }
    assert_eq!(run(&store, &["delete", "--all"]), (0, "Deleted 2 of 2.\n".into()));
    assert!(store.list().is_empty());
}

#[test]
fn a_failed_record_start_is_reported_after_the_store_is_reopened() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::new(home.path());
    assert_eq!(run(&store, &["on"]).0, 0);

    let lock = store.dir().join("lock");
    std::fs::create_dir(&lock).unwrap();
    begin(&registry(&store, None), "t1");
    assert!(store.list().is_empty());
    std::fs::remove_dir(&lock).unwrap();

    let reopened = Store::new(home.path());
    let (code, listed) = run(&reopened, &["list"]);
    assert_eq!(code, 0);
    assert!(listed.contains("A turn could not be recorded in full."), "{listed}");
    assert!(!listed.contains("Full:"), "{listed}");

    assert_eq!(run(&reopened, &["on"]).0, 0);
    begin(&registry(&reopened, None), "t2");
    let (_, listed) = run(&reopened, &["list"]);
    assert!(listed.contains("1 records,"), "{listed}");
    assert!(!listed.contains("A turn could not be recorded in full."), "{listed}");
}

#[test]
fn a_full_store_keeps_what_it_has_and_says_that_it_is_full() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::with_quota(home.path(), 400);
    store.switch(true).unwrap();
    let registry = registry(&store, None);
    begin(&registry, "t1");
    assert_eq!(ask(&registry, "t1", ModelRequestKind::Generation).0, answer());
    let kept = lines(&store);
    assert_eq!(kept[0]["content"][0]["text"], PROMPT);
    assert!(store.refused() > 0);
    assert!(line(&store).unwrap().contains("It is full"));
    assert!(run(&store, &["list"]).1.contains("Delete records to make room"));
    let id = store.list()[0].id.clone();
    run(&store, &["delete", &id]);
    assert!(!line(&store).unwrap().contains("It is full"));
}
