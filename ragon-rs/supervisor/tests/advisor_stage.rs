//! The service that runs a half of the Advisor pair (tracker #2953), with a shell script in the place
//! of the engine's stage program: what it is started with, what a stop, a restart and its own end
//! give the service manager, and what the launcher and `advisor status` see meanwhile.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ragon_supervisor::advisor_answers::{PAIR, STATE, since_boot};
use ragon_supervisor::advisor_stage::{ENGINE_LOG, LINK, RUN, STAGE, run, this_start};
use ragon_supervisor::json::{self, Value};
use sha2::Digest as _;

const LINK_PORT: u16 = 7611;
/// Ends when its input closes, as the engine does.
const WAITS: &str = "while read -r line; do :; done; echo closed >> \"$box/heard\"; exit 0";
/// Answers each job with its own number; `lose` in it loses the other half, for that answer alone.
const ANSWERS: &str = r#"echo '{"state":"up"}'
while read -r line; do
  id=$(printf '%s' "$line" | sed 's/.*"id": *\([0-9]*\).*/\1/')
  printf '%s\n' "$line" >> "$box/heard"
  case "$line" in
    *lose*) echo '{"state":"down","why":"the link was lost"}'
            echo "{\"id\":$id,\"error\":\"link\",\"why\":\"the link was lost\"}"
            until [ -e "$box/back" ]; do sleep 0.05; done
            echo '{"state":"up"}' ;;
    *slow*) until [ -e "$box/go" ]; do sleep 0.05; done
            echo "{\"id\":$id,\"text\":\"at last\",\"end\":\"stop\"}" ;;
    *) echo "{\"id\":7777,\"text\":\"another's\"}"
       echo "{\"id\":$id,\"text\":\"answer $id \\\"quoted\\\"\",\"end\":\"stop\"}" ;;
  esac
done"#;

struct TestBox {
    root: PathBuf,
    front: u16,
}

impl TestBox {
    fn new(name: &str, engine: &str) -> TestBox {
        let root = std::env::temp_dir().join(format!("ragon-advisor-stage-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in [PAIR, LINK, RUN] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join(PAIR).join(STATE), "").unwrap();
        let front = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let made = TestBox { root, front };
        let digest = made.program("engine", engine);
        made.stage(LINK, "engine", &digest);
        made
    }

    /// Writes a stand-in. `cp` makes the program: this process never has it open for writing, which
    /// would refuse its start while another test forks.
    fn program(&self, name: &str, body: &str) -> String {
        let text = format!("#!/bin/sh\nbox='{}'\necho \"$RAGON_ADVISOR_WINDOWS_PAIR $*\" >> \"$box/{name}.started\"\n{body}\n", self.root.display());
        let (draft, program) = (self.root.join("draft"), self.root.join(name));
        std::fs::write(&draft, &text).unwrap();
        assert!(Command::new("cp").args([&draft, &program]).status().unwrap().success());
        assert!(Command::new("chmod").arg("755").arg(&program).status().unwrap().success());
        sha2::Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn stage(&self, folder: &str, engine: &str, build: &str) {
        let engine = self.root.join(engine);
        let text = format!(r#"{{"engine":"{}","build":"{build}","manifest":"m1","split":"24","node":"{}"}}"#, engine.display(), "a".repeat(32));
        std::fs::write(self.root.join(folder).join(STAGE), text).unwrap();
    }

    fn start(&self, half: u8, found: Option<&'static str>) -> Service {
        let stop = Arc::new(AtomicBool::new(false));
        let words = ["--stage", &half.to_string(), "--model-dir", "/models/a half", "--peer", "stage-peer"].map(String::from);
        let (root, front, stopped) = (self.root.clone(), self.front, stop.clone());
        let body = std::thread::spawn(move || {
            run(&root, &words, (LINK_PORT, front), &|stage| {
                assert_eq!((stage.peer.as_str(), stage.node.len()), ("stage-peer", 32));
                found.map(String::from)
            }, &stopped)
        });
        Service { stop, body }
    }

    fn told(&self) -> Option<Value> {
        json::parse(&std::fs::read_to_string(self.root.join(PAIR).join(STATE)).unwrap()).ok()
    }

    fn state(&self) -> (String, String) {
        let told = self.told();
        let text = |name: &str| told.as_ref().and_then(|told| told.get(name)).and_then(Value::as_str).unwrap_or("").to_string();
        (text("state"), text("why"))
    }

    fn wait_for(&self, state: &str) {
        let start = Instant::now();
        while self.state().0 != state {
            assert!(start.elapsed() < Duration::from_secs(20), "{:?} instead of {state}", self.state());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join(name)).unwrap_or_default()
    }

    fn http(&self, request: &str, body: &str) -> (u16, String) {
        ask(self.front, request, body)
    }

    fn chat(&self, says: &str) -> (u16, String) {
        self.http("POST /v1/chat/completions", &chat(says))
    }
}

impl Drop for TestBox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn chat(says: &str) -> String {
    format!(r#"{{"model":"glm-5.3-advisor","messages":[{{"role":"user","content":"{says}"}}],"max_tokens":9}}"#)
}

fn begin_request(port: u16, request: &str, body: &str) -> TcpStream {
    let mut to = TcpStream::connect(("127.0.0.1", port)).unwrap();
    to.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(to, "{request} HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    to
}

fn ask(port: u16, request: &str, body: &str) -> (u16, String) {
    let mut to = begin_request(port, request, body);
    let mut answer = String::new();
    to.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
}

struct Service {
    stop: Arc<AtomicBool>,
    body: JoinHandle<i32>,
}

impl Service {
    fn stop(self) -> i32 {
        self.stop.store(true, Ordering::SeqCst);
        self.body.join().unwrap()
    }

    fn end(self) -> i32 {
        self.body.join().unwrap()
    }
}

#[test]
fn the_back_listens_until_a_stop_and_starts_again() {
    let node = TestBox::new("back", &format!("echo '{{\"state\":\"loading\"}}'; echo '{{\"state\":\"listening\",\"port\":7611}}'; echo trouble >&2; {WAITS}"));
    for times in 1..=2 {
        let service = node.start(1, None);
        node.wait_for("listening");
        let told = node.told().unwrap();
        let field = |name: &str| told.get(name).and_then(Value::as_str).unwrap().to_string();
        assert_eq!((told.get("half").and_then(Value::as_u64), field("manifest"), field("split")), (Some(1), "m1".into(), "24".into()));
        assert_eq!(field("start"), this_start(), "which start of the service says it");
        let at = Duration::from_millis(told.get("at").and_then(Value::as_u64).unwrap());
        assert!(since_boot().checked_sub(at).is_some_and(|age| age < Duration::from_secs(20)), "{at:?} by the clock that nobody corrects");
        assert_eq!(service.stop(), 0);
        assert_eq!(node.state(), ("stopped".into(), String::new()));
        assert_eq!(node.read("heard"), "closed\n".repeat(times), "the engine ended by itself, its input closed");
    }
    let link = node.root.join(LINK);
    let line = format!(
        "1 --mode serve --stage 1 --stage-cuts 24 --manifest-sha256 m1 --ckpt /models/a half --listen :7611 --link-key {0}/link.key --link-peers {0}/link.peers\n",
        link.display()
    );
    assert_eq!(node.read("engine.started"), line.repeat(2));
    assert_eq!(node.read(&format!("{RUN}/{ENGINE_LOG}")), "trouble\n");
}

#[test]
fn the_service_ends_with_the_exit_code_of_its_stage() {
    for (says, code) in [("exit 75", 75), ("exit 3", 3), ("exit 0", 1), ("kill -9 $$", 1)] {
        let node = TestBox::new(&format!("ends-{}", says.replace([' ', '$'], "")), says);
        assert_eq!(node.start(1, None).end(), code, "{says}");
        assert_eq!(node.state(), ("stopped".into(), format!("the engine ended with exit code {code}")));
    }
}

#[test]
fn a_stage_that_keeps_running_after_a_stop_is_killed() {
    let node = TestBox::new("deaf", "echo '{\"state\":\"listening\"}'; echo $$ > \"$box/pid\"; exec sleep 300");
    let service = node.start(1, None);
    node.wait_for("listening");
    assert_eq!(service.stop(), 0);
    let alive = Command::new("kill").args(["-0", node.read("pid").trim()]).output().unwrap();
    assert!(!alive.status.success(), "the engine still runs");
}

#[test]
fn only_the_program_that_setup_recorded_is_started() {
    let node = TestBox::new("program", WAITS);
    let other = node.program("other", WAITS);
    // What the service itself may write names no program.
    for folder in [RUN, PAIR] {
        node.stage(folder, "other", &other);
    }
    node.stage(LINK, "engine", &other);
    assert_eq!(node.start(1, None).end(), 1);
    assert!(node.state().1.contains("not the one that setup recorded"), "{:?}", node.state());
    std::fs::remove_file(node.root.join(LINK).join(STAGE)).unwrap();
    assert_eq!(node.start(1, None).end(), 1);
    assert_eq!((node.read("engine.started"), node.read("other.started")), (String::new(), String::new()));
}

#[test]
fn the_front_says_that_it_waits_while_nobody_knows_where_the_other_half_is() {
    let node = TestBox::new("lost", ANSWERS);
    let service = node.start(0, None);
    node.wait_for("down");
    assert_eq!(node.state().1, "stage-peer was not found on the network");
    assert_eq!(node.chat("hello"), (503, r#"{"error": "stage-peer was not found on the network"}"#.into()));
    assert_eq!(service.stop(), 0);
    assert_eq!(node.read("engine.started"), "");
}

#[test]
fn the_front_answers_the_launcher_while_the_pair_is_up() {
    let node = TestBox::new("front", ANSWERS);
    let service = node.start(0, Some("10.0.0.7"));
    node.wait_for("up");
    assert!(node.read("engine.started").contains(" --mode drive --stage 0 "));
    assert!(node.read("engine.started").contains(" --peer 10.0.0.7:7611 "));
    assert!(node.read("engine.started").ends_with(" --tokenizer /models/a half/tokenizer.json\n"));
    let (code, models) = node.http("GET /v1/models", "");
    assert!(code == 200 && models.contains(r#""id": "glm-5.3-advisor""#) && models.contains(r#""state": "ready""#), "{models}");
    let (code, text) = node.chat("hello");
    let answer = json::parse(&text).unwrap();
    let message = answer.get("choices").and_then(Value::as_array).and_then(|all| all[0].get("message")).and_then(|message| message.get("content"));
    assert_eq!((code, message.and_then(Value::as_str)), (200, Some("answer 1 \"quoted\"")));
    let job = json::parse(node.read("heard").trim()).unwrap();
    assert_eq!(job.get("max_new").and_then(Value::as_u64), Some(9));
    assert!(job.get("messages").and_then(Value::as_array).is_some_and(|messages| messages.len() == 1));
    let (code, events) = node.http("POST /v1/chat/completions", &chat("hello").replace("\"max_tokens\"", "\"stream\":true,\"max_tokens\""));
    assert_eq!((code, events.as_str()), (200, "data: {\"choices\": [{\"index\": 0, \"delta\": {\"content\": \"answer 2 \\\"quoted\\\"\"}}]}\n\ndata: [DONE]\n\n"));
    for (request, body, code) in [("GET /else", "", 404), ("POST /v1/models", "", 404), ("POST /v1/chat/completions", "{", 400), ("POST /v1/chat/completions", "", 400)] {
        assert_eq!(node.http(request, body).0, code, "{request} {body}");
    }
    assert_eq!(service.stop(), 0);
}

#[test]
fn a_second_question_is_refused_while_one_is_answered() {
    let node = TestBox::new("busy", ANSWERS);
    let service = node.start(0, Some("10.0.0.7"));
    node.wait_for("up");
    let port = node.front;
    let first = std::thread::spawn(move || ask(port, "POST /v1/chat/completions", &chat("slow")));
    while !node.read("heard").contains("slow") {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(node.chat("hello"), (429, r#"{"error": "busy"}"#.into()));
    std::fs::write(node.root.join("go"), "").unwrap();
    assert_eq!(first.join().unwrap().0, 200);
    assert_eq!(node.chat("hello").0, 200);
    assert_eq!(service.stop(), 0);
}

#[test]
#[ignore = "bug #6710"]
fn caller_disconnect_cancels_only_its_question() {
    let node = TestBox::new("cancel", r#"echo '{"state":"up"}'
while read -r line; do
    case "$line" in
        *abandoned*) echo "$line" > "$box/question" ;;
        '{"cancel":1}')
            echo "$line" > "$box/cancel"
            until [ -e "$box/ack" ]; do sleep 0.02; done
            echo '{"id":1,"error":"cancelled"}' ;;
        *followup*) echo '{"id":2,"text":"next answer"}' ;;
    esac
done"#);
    let service = node.start(0, Some("localhost"));
    node.wait_for("up");
    let caller = begin_request(node.front, "POST /v1/chat/completions", &chat("abandoned"));
    let start = Instant::now();
    while node.read("question").trim().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let question = node.read("question");
    drop(caller);
    let start = Instant::now();
    while node.read("cancel").trim().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let cancel = node.read("cancel");
    let busy = node.chat("followup").0;
    std::fs::write(node.root.join("ack"), "").unwrap();
    let start = Instant::now();
    let followup = loop {
        let reply = node.chat("followup");
        if reply.0 != 429 || start.elapsed() >= Duration::from_secs(5) {
            break reply;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(service.stop(), 0);
    let question = json::parse(question.trim()).expect("stage did not receive the question");
    assert_eq!(question.get("id").and_then(Value::as_u64), Some(1));
    assert_eq!(cancel.trim(), r#"{"cancel":1}"#, "stage did not receive cancellation for the abandoned question");
    assert_eq!(busy, 429, "admit the next question only after the stage acknowledges cancellation");
    assert_eq!(followup.0, 200);
    assert!(followup.1.contains("next answer"));
    assert_eq!(node.read("engine.started").lines().count(), 1);
}

#[test]
fn a_back_lost_in_the_middle_costs_one_answer_and_is_said() {
    let node = TestBox::new("middle", ANSWERS);
    let service = node.start(0, Some("10.0.0.7"));
    node.wait_for("up");
    let lost = (503, r#"{"error": "the link was lost"}"#.to_string());
    assert_eq!(node.chat("lose"), lost);
    node.wait_for("down");
    assert_eq!(node.state().1, "the link was lost");
    assert_eq!(node.chat("hello"), lost, "a question meanwhile is refused at once");
    assert!(node.http("GET /v1/models", "").1.contains(r#""state": "loading""#));
    std::fs::write(node.root.join("back"), "").unwrap();
    node.wait_for("up");
    assert_eq!(node.chat("hello").0, 200);
    assert_eq!(service.stop(), 0);
}

/// A question larger than the pipe holds, to an engine that reads none of it: the write never returns.
#[test]
fn a_stop_ends_an_engine_that_does_not_read_a_long_question() {
    let node = TestBox::new("unread", "echo '{\"state\":\"up\"}'; echo $$ > \"$box/pid\"; exec sleep 300");
    let service = node.start(0, Some("10.0.0.7"));
    node.wait_for("up");
    let port = node.front;
    std::thread::spawn(move || ask(port, "POST /v1/chat/completions", &chat(&"x".repeat(300_000))));
    std::thread::sleep(Duration::from_secs(2));
    let start = Instant::now();
    service.stop.store(true, Ordering::SeqCst);
    while !service.body.is_finished() && start.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let done = service.body.is_finished();
    let pid = node.read("pid");
    let alive = Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success();
    let _ = Command::new("kill").args(["-9", pid.trim()]).output();
    assert!(done && !alive, "after {:?}: service ended {done}, engine alive {alive}, says {:?}", start.elapsed(), node.state());
}

#[test]
fn a_stop_ends_an_engine_that_does_not_answer_a_short_question() {
    let node = TestBox::new("unanswered", "echo '{\"state\":\"up\"}'; exec sleep 300");
    let service = node.start(0, Some("10.0.0.7"));
    node.wait_for("up");
    let port = node.front;
    std::thread::spawn(move || ask(port, "POST /v1/chat/completions", &chat("short")));
    std::thread::sleep(Duration::from_secs(2));
    let start = Instant::now();
    assert_eq!(service.stop(), 0);
    assert!(start.elapsed() < Duration::from_secs(15), "{:?}", start.elapsed());
}
