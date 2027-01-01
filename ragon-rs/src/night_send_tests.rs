//! The Windows client's sender (`night_send.rs`) against a fake transport: what it asks a node, and
//! what the queue records for each answer, as `NightShiftRemote.hand_off`, `submit`, `collect` and
//! `_bring_back` do.

use super::*;
use std::cell::RefCell;
#[cfg(unix)]
use std::process::Command;

const ID: &str = "20261214-0900-abc";
const BASE: &str = "0123456789abcdef0123456789abcdef01234567";
const SENDER: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-night-send-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_default();
    dir
}

fn record() -> Record {
    Record {
        node: "11111111-1111-4111-8111-111111111111".into(),
        name: "spark".into(),
        user: "ragon".into(),
        ssh_port: 22,
        address: None,
        overlay_name: None,
        address_fixed: false,
    }
}

/// A queue with one task in `status`, for repository `repo`.
fn queue(name: &str, status: &str, text: &str, extra: Value) -> (PathBuf, PathBuf) {
    let root = scratch(name);
    let dir = root.join("night");
    std::fs::create_dir_all(dir.join("tasks")).unwrap_or_default();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap_or_default();
    let mut task = json!({
        "id": ID, "repo": repo.to_string_lossy(), "base": BASE, "branch": format!("night/{ID}"), "task": text,
        "test": "cargo test", "on": "spark", "status": status,
        "history": [{"at": "2026-12-14T09:00:00+00:00", "status": "queued"}],
        "attempts": 0, "result": null,
    });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        task[key] = value;
    }
    std::fs::write(dir.join("tasks").join(format!("{ID}.json")), task.to_string()).unwrap_or_default();
    (dir, repo)
}

fn task(dir: &Path) -> Value {
    read_task(&dir.join("tasks").join(format!("{ID}.json"))).expect("the task")
}

/// A transport that answers from closures and remembers every call as a line.
struct Fake {
    paired: bool,
    address: Option<String>,
    calls: RefCell<Vec<String>>,
    inputs: RefCell<Vec<Option<String>>>,
    node_answer: Box<dyn Fn(&str, Option<&str>) -> Reply>,
    git_answer: Box<dyn Fn(&[String]) -> Reply>,
}

impl Fake {
    fn new(node_answer: impl Fn(&str, Option<&str>) -> Reply + 'static) -> Fake {
        Fake {
            paired: true,
            address: Some("192.0.2.7".into()),
            calls: RefCell::new(Vec::new()),
            inputs: RefCell::new(Vec::new()),
            node_answer: Box::new(node_answer),
            git_answer: Box::new(|args| Reply { stdout: if args[0] == "diff" { " a.txt | 1 +\n".into() } else { "x".into() }, ..Reply::default() }),
        }
    }
    fn git_says(mut self, answer: impl Fn(&[String]) -> Reply + 'static) -> Fake {
        self.git_answer = Box::new(answer);
        self
    }
    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

impl Transport for Fake {
    fn find(&self, name: &str) -> Result<Option<Record>, String> {
        Ok((self.paired && record().named(&name.to_lowercase())).then(record))
    }
    fn address(&self, _: &Record) -> Option<String> {
        self.address.clone()
    }
    fn node(&self, _: &Record, request: &str, input: Option<&str>) -> Reply {
        self.calls.borrow_mut().push(format!("node {request}"));
        self.inputs.borrow_mut().push(input.map(str::to_string));
        (self.node_answer)(request, input)
    }
    fn git(&self, _: &Path, args: &[String], remote: Option<&Record>) -> Reply {
        self.calls.borrow_mut().push(format!("git{} {}", if remote.is_some() { " (node)" } else { "" }, args.join(" ")));
        (self.git_answer)(args)
    }
    fn identity(&self) -> (String, String) {
        (SENDER.into(), "winbox".into())
    }
    fn airgapped(&self, _: &Path) -> String {
        "off".into()
    }
}

fn ok(body: Value) -> Reply {
    Reply { code: 0, stdout: format!("{body}\n"), stderr: String::new() }
}

fn refused(error: &str) -> Reply {
    Reply { code: 2, stdout: format!("{}\n", json!({ "error": error })), stderr: String::new() }
}

fn decode(argument: &str) -> Value {
    let bytes = base64::engine::general_purpose::URL_SAFE.decode(argument).expect("base64");
    serde_json::from_slice(&bytes).expect("json")
}

fn tasks_of(dir: &Path) -> Vec<Value> {
    tasks(dir, None)
}

// -- the pure pieces ---------------------------------------------------------------------------

#[test]
fn a_repository_is_named_as_the_python_sender_names_it() {
    let vector: Value = serde_json::from_str(include_str!("../vectors/night-repo-slugs.json")).expect("the vector");
    let cases = vector["cases"].as_array().expect("cases");
    assert!(cases.len() >= 8);
    for case in cases {
        let slug = repo_slug(&text(case, "sender"), &text(case, "path"));
        assert_eq!(slug, text(case, "slug"), "{case}");
        let path = format!("/jobs/{slug}.git");
        assert_eq!(ragon_supervisor::job_cli::job_repo_slug(&path), Some(slug.as_str()), "{case}");
    }
}

#[test]
fn the_node_accepts_the_name_of_a_checkout_with_a_non_ascii_folder() {
    for folder in ["naïve repo", "Résumé", "日本", "é_x"] {
        let slug = repo_slug(SENDER, &format!("/srv/ragon-vectors/{folder}"));
        let path = format!("/jobs/{slug}.git");
        assert_eq!(ragon_supervisor::job_cli::job_repo_slug(&path), Some(slug.as_str()), "{folder}");
    }
}

#[test]
fn the_request_has_the_keys_the_python_sender_sends_and_the_node_accepts_it() {
    let slug = repo_slug(SENDER, "/work/demo");
    let root = scratch("check");
    let jobs = root.join("state").join("jobs");
    let sender = root.join("sender");
    std::fs::create_dir_all(&sender).unwrap_or_default();
    let git = |dir: &Path, args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(dir).args(args).output().expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    for args in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@t"], &["config", "user.name", "t"], &["commit", "-q", "--allow-empty", "-m", "base"]] {
        git(&sender, args);
    }
    let base = git(&sender, &["rev-parse", "HEAD"]);
    let bare = jobs.join("repos").join(format!("{slug}.git"));
    std::fs::create_dir_all(&bare).unwrap_or_default();
    git(&bare, &["init", "-q", "--bare"]);
    git(&sender, &["push", "-q", &bare.to_string_lossy(), "HEAD:refs/night/x"]);

    let queued = json!({"id": ID, "base": base, "task": "Add a line to hello.txt", "test": null});
    let request = request_for(&queued, &slug, "off", ("Sender", "sender@example.invalid"), (SENDER, "winbox"));
    let keys: std::collections::BTreeSet<&str> = request.as_object().expect("object").keys().map(String::as_str).collect();
    assert_eq!(keys, ["airgapped", "author", "base", "id", "repo", "sender", "sender_name", "task", "test"].into_iter().collect());
    assert_eq!(request["author"], json!({"name": "Sender", "email": "sender@example.invalid"}));
    let places = crate::night_node::Places::for_jobs(&jobs);
    let record = crate::night_node::check(&places, &decode(&payload(&request))).expect("the node takes it");
    assert_eq!(record["id"], ID);
    assert_eq!(record["base"], base);
    assert_eq!(record["remote"]["sender"], SENDER);
    // a task with a test and a sealed sender is refused by the node's own rule, not by this one
    let sealed = request_for(&queued, &slug, "on", ("", ""), (SENDER, "winbox"));
    assert!(crate::night_node::check(&places, &sealed).is_err());
}

#[test]
fn git_reaches_the_node_through_a_command_sh_can_read_with_a_path_that_has_a_space() {
    let key = Path::new("C:\\Users\\a b\\.ssh\\ragon-node_ed25519");
    let known = Path::new("C:\\Users\\a b\\.config\\dreamference\\nodes\\known_hosts");
    let command = git_ssh_command(&crate::node_pairing::ssh_options(key, known, "n1", 2222));
    assert!(command.starts_with("ssh '-i' 'C:/Users/a b/.ssh/ragon-node_ed25519' "), "{command}");
    assert!(command.contains("'UserKnownHostsFile=C:/Users/a b/.config/dreamference/nodes/known_hosts'"), "{command}");
    assert!(command.contains("'HostKeyAlias=ragon-node-n1'") && command.contains("'StrictHostKeyChecking=yes'"), "{command}");
    assert!(!command.contains("2222") && !command.contains("'-p'"), "the port is in the URL: {command}");
    assert!(!command.contains('\\'), "{command}");
    // A quote in a path stays one word.
    let odd = git_ssh_command(&["-i".into(), "/tmp/it's here/key".into()]);
    assert_eq!(odd, "ssh '-i' '/tmp/it'\\''s here/key'");
}

#[cfg(unix)]
#[test]
fn sh_splits_the_git_ssh_command_into_the_words_that_were_quoted() {
    let options: Vec<String> = ["-i", "/tmp/a b/it's key", "-o", "UserKnownHostsFile=/tmp/a b/known_hosts", "-p", "22", "-o", "BatchMode=yes"].map(String::from).to_vec();
    let command = git_ssh_command(&options);
    let out = std::process::Command::new("sh").arg("-c").arg(format!("printf '%s\\n' {}", &command["ssh ".len()..])).output().expect("sh");
    let words: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
    assert_eq!(words, ["-i", "/tmp/a b/it's key", "-o", "UserKnownHostsFile=/tmp/a b/known_hosts", "-o", "BatchMode=yes"]);
}

#[test]
fn the_url_brackets_an_ipv6_address_and_carries_the_port_and_the_slug() {
    let mut node = record();
    node.ssh_port = 2200;
    assert_eq!(git_url(&node, "192.0.2.7", "demo-1a2b3c4d5e"), "ssh://ragon@192.0.2.7:2200/jobs/demo-1a2b3c4d5e.git");
    assert_eq!(git_url(&node, "fe80::1", "d-1"), "ssh://ragon@[fe80::1]:2200/jobs/d-1.git");
}

#[test]
fn a_record_by_the_rust_pairing_has_no_address_and_is_found_by_name_id_or_prefix() {
    let paired = Record::from_json(&crate::node_pairing::record_json("11111111-1111-4111-8111-111111111111", "Spark", "ragon", 2200)).expect("record");
    assert_eq!((paired.address.clone(), paired.ssh_port), (None, 2200));
    assert!(paired.named("spark") && paired.named("11111111-1111-4111-8111-111111111111") && paired.named("1111"));
    assert!(!paired.named("111") && !paired.named("other") && !paired.named(""));
    assert!(Record::from_json(&json!({"node": "../x", "name": "n"})).is_none());
    let old = Record::from_json(&json!({"node": "n1", "name": "box", "user": "u", "ssh_port": 22, "address": "192.0.2.9"})).expect("record");
    assert_eq!(old.address.as_deref(), Some("192.0.2.9"));
    assert!(old.named("192.0.2.9"));
}

#[test]
fn a_node_answers_with_its_last_json_line_and_a_branch_must_be_a_plain_night_branch() {
    assert_eq!(json_line("noise\n{\"a\":1}\nmore"), Some(json!({"a": 1})));
    assert_eq!(json_line("{\"a\":1}\n{broken"), None);
    assert_eq!(json_line("[1]"), None);
    assert!(plain_branch("night/20261214-0900-abc"));
    for bad in ["main", "night/", "night/../x", "night/a b", "night/-x;y", "refs/heads/night/a"] {
        assert!(!plain_branch(bad), "{bad}");
    }
}

#[test]
fn every_client_without_a_runner_is_the_sender() {
    assert!(!is_sender(true));
    assert!(is_sender(false));
}

// -- handing a task over -----------------------------------------------------------------------

#[test]
fn a_task_is_pushed_then_submitted_and_becomes_sent() {
    let (dir, repo) = queue("sent", "queued", "Fix the flaky test", json!({}));
    let transport = Fake::new(|_, _| ok(json!({"status": "queued", "note": "its night run starts it within a minute"})));
    let lines = hand_off(&dir, &transport, &tasks_of(&dir));
    let calls = transport.calls();
    let slug = repo_slug(SENDER, &real_path(&repo));
    assert!(calls[0].starts_with("git (node) push --quiet ssh://ragon@192.0.2.7:22/jobs/"), "{calls:?}");
    assert!(calls[0].contains(&format!("{slug}.git {BASE}:refs/night/{ID}")), "{calls:?}");
    let submitted = calls.iter().find(|call| call.starts_with("node night-submit ")).expect("a submit");
    let request = decode(submitted.trim_start_matches("node night-submit "));
    assert_eq!((request["id"].as_str(), request["repo"].as_str(), request["base"].as_str()), (Some(ID), Some(slug.as_str()), Some(BASE)));
    assert_eq!((request["task"].as_str(), request["test"].as_str(), request["airgapped"].as_str()), (Some("Fix the flaky test"), Some("cargo test"), Some("off")));
    assert_eq!((request["sender"].as_str(), request["sender_name"].as_str()), (Some(SENDER), Some("winbox")));
    let held = task(&dir);
    assert_eq!(held["status"], "sent");
    assert_eq!(held["sent_to"], json!({"node": record().node, "name": "spark", "slug": slug}));
    assert_eq!(held["history"].as_array().map(Vec::len), Some(2));
    assert_eq!(held["history"][1]["note"], "handed to spark");
    assert!(lines.iter().any(|line| line.contains("handed to spark")) && lines.iter().any(|line| line.contains("starts it within a minute")), "{lines:?}");
}

#[test]
fn a_drop_during_the_hand_off_reaches_the_node() {
    let (dir, _repo) = queue("drop-in-hand-off", "queued", "Fix the flaky test", json!({}));
    let held = dir.clone();
    let transport = Fake::new(move |request, _| {
        if request.starts_with("night-submit ") {
            // `/night drop` in another ragon while the node is answering.
            transition(&held, ID, &["queued"], "cancelled", None, &[]);
            return ok(json!({"status": "queued"}));
        }
        ok(json!({"status": "cancel-requested"}))
    });
    hand_off(&dir, &transport, &tasks_of(&dir));
    let calls = transport.calls();
    assert!(calls.contains(&format!("node night-cancel {ID}")), "{calls:?}");
    // Held by the node until it answers that it stopped, so a later run asks again.
    let held = task(&dir);
    assert_eq!((held["status"].as_str(), held["sent_to"]["node"].as_str()), (Some("cancel-requested"), Some(record().node.as_str())));
}

#[test]
fn a_hand_off_another_sender_already_recorded_is_not_cancelled() {
    let (dir, _repo) = queue("sent-meanwhile", "queued", "Fix the flaky test", json!({}));
    let held = dir.clone();
    let transport = Fake::new(move |_, _| {
        transition(&held, ID, &["queued"], "sent", None, &[]);
        ok(json!({"status": "queued"}))
    });
    hand_off(&dir, &transport, &tasks_of(&dir));
    let calls = transport.calls();
    assert!(!calls.iter().any(|call| call.contains("night-cancel")), "{calls:?}");
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn a_node_that_does_not_answer_leaves_the_task_queued_with_a_note_once() {
    let (dir, _) = queue("silent", "queued", "Fix it", json!({}));
    let transport = Fake::new(|_, _| Reply::lost("connection timed out"));
    let lines = hand_off(&dir, &transport, &tasks_of(&dir));
    assert!(lines[0].contains("spark did not answer"), "{lines:?}");
    assert_eq!(task(&dir)["status"], "queued");
    let history = task(&dir)["history"].as_array().cloned().unwrap_or_default();
    assert_eq!(history.len(), 2);
    assert!(history[1]["note"].as_str().is_some_and(|note| note.contains("did not answer")));
    // The next start asks again and writes no second note.
    hand_off(&dir, &transport, &tasks_of(&dir));
    assert_eq!(task(&dir)["history"].as_array().map(Vec::len), Some(2));
    // and when the node answers then, it is sent
    let answering = Fake::new(|_, _| ok(json!({"status": "queued"})));
    hand_off(&dir, &answering, &tasks_of(&dir));
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn a_push_that_fails_or_a_node_off_the_network_leaves_the_task_queued() {
    let (dir, _) = queue("push", "queued", "Fix it", json!({}));
    let refused_push = Fake::new(|_, _| ok(json!({}))).git_says(|_| Reply { code: 128, stderr: "Permission denied (publickey).".into(), ..Reply::default() });
    let lines = hand_off(&dir, &refused_push, &tasks_of(&dir));
    assert!(lines[0].contains("could not reach spark") && lines[0].contains("Permission denied"), "{lines:?}");
    assert!(!refused_push.calls().iter().any(|call| call.starts_with("node ")), "nothing is submitted without the commit");
    assert_eq!(task(&dir)["status"], "queued");
    let mut away = Fake::new(|_, _| ok(json!({})));
    away.address = None;
    let lines = hand_off(&dir, &away, &tasks_of(&dir));
    assert!(lines[0].contains("not on the network"), "{lines:?}");
    assert!(away.calls().is_empty());
    assert_eq!(task(&dir)["status"], "queued");
}

#[test]
fn a_refused_task_fails_with_the_nodes_own_reason() {
    let (dir, _) = queue("refused", "queued", "Fix it", json!({}));
    let transport = Fake::new(|_, _| refused("the base commit was not pushed to this node before the task was sent"));
    hand_off(&dir, &transport, &tasks_of(&dir));
    let failed = task(&dir);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["result"]["last_message"], "spark refused the task: the base commit was not pushed to this node before the task was sent");
    assert_eq!(failed["result"]["node"], "spark");
    assert_eq!(failed["history"][1]["note"], "spark refused it");
}

#[test]
fn a_task_for_a_node_that_is_not_paired_fails_and_says_how_to_pair() {
    let (dir, _) = queue("unpaired", "queued", "Fix it", json!({}));
    let mut transport = Fake::new(|_, _| ok(json!({})));
    transport.paired = false;
    let lines = hand_off(&dir, &transport, &tasks_of(&dir));
    assert_eq!(task(&dir)["status"], "failed");
    let actual = text(&task(&dir)["result"], "last_message");
    let command = actual.split('`').nth(1).expect("quoted pairing command");
    let words: Vec<String> = command.split(' ').skip(1).map(String::from).collect();
    assert_ne!(
        crate::node::Request::from_args_on(&words[1..], true, false),
        crate::node::Request::Usage,
        "command in {actual:?} answers only with Usage on Mac/Windows",
    );
    assert_ne!(
        crate::node::Request::from_args_on(&words[1..], false, true),
        crate::node::Request::Usage,
        "command in {actual:?} answers only with Usage on a Linux client",
    );
    let expected = "spark is not a paired node: pair once with `ragon node pair <user@host> [port]`, then queue the task again.";
    assert_eq!(actual, expected);
    assert_eq!(lines, vec![format!("{ID}: {expected}")]);
    assert!(transport.calls().is_empty());
}

/// Tracker #1964: the first of the two got the task.
#[test]
fn a_task_for_a_name_of_two_nodes_goes_to_neither_and_names_both() {
    let nodes = crate::node_pairing::nodes_dir(&crate::node_pairing::home().unwrap());
    std::fs::create_dir_all(&nodes).unwrap();
    let ids = ["11111111-1111-4111-8111-111111111111", "11111111-2222-4222-8222-222222222222"];
    for id in ids {
        let record = json!({"node": id, "name": "spark", "user": "ragon", "address": "spark.invalid"});
        std::fs::write(nodes.join(format!("{id}.json")), record.to_string()).unwrap();
    }
    for (status, name, wanted) in [("queued", "two", "spark"), ("queued", "two-ids", "11111111"), ("sent", "two-sent", "spark")] {
        let (dir, _) = queue(name, status, "Fix it", json!({"on": wanted}));
        let lines = send_all(&dir, &Real::new(), None);
        assert!(lines.len() == 1 && ids.iter().all(|id| lines[0].contains(id)), "{lines:?}");
        assert_eq!(task(&dir)["status"], status);
    }
}

#[test]
fn a_long_request_goes_on_standard_input() {
    let (dir, _) = queue("long", "queued", &"x".repeat(40_000), json!({}));
    let transport = Fake::new(|_, _| ok(json!({"status": "queued"})));
    hand_off(&dir, &transport, &tasks_of(&dir));
    let submits: Vec<String> = transport.calls().into_iter().filter(|call| call.starts_with("node night-submit")).collect();
    assert_eq!(submits, vec!["node night-submit -".to_string()]);
    let input = transport.inputs.borrow().iter().flatten().next().cloned().expect("a request on stdin");
    assert_eq!(decode(&input)["task"].as_str().map(str::len), Some(40_000));
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn an_older_node_that_refuses_the_dash_as_base64_is_sent_the_argument_instead() {
    let (dir, _) = queue("old", "queued", &"y".repeat(40_000), json!({}));
    let transport = Fake::new(|request, input| {
        if input.is_some() { refused("Incorrect padding (not valid base64)") } else if request.starts_with("night-submit ") { ok(json!({"status": "queued"})) } else { ok(json!({})) }
    });
    hand_off(&dir, &transport, &tasks_of(&dir));
    let submits: Vec<String> = transport.calls().into_iter().filter(|call| call.starts_with("node night-submit")).collect();
    assert_eq!(submits.len(), 2, "{submits:?}");
    assert_eq!(submits[0], "node night-submit -");
    assert!(submits[1].len() > 40_000 && !submits[1].ends_with(" -"));
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn another_refusal_of_a_long_request_is_not_retried_and_ssh_failing_is_not_a_refusal() {
    let (dir, _) = queue("long-refused", "queued", &"z".repeat(40_000), json!({}));
    let transport = Fake::new(|_, _| refused("not a task id"));
    hand_off(&dir, &transport, &tasks_of(&dir));
    assert_eq!(transport.calls().iter().filter(|call| call.starts_with("node night-submit")).count(), 1);
    assert_eq!(task(&dir)["status"], "failed");
    let (dir, _) = queue("long-lost", "queued", &"z".repeat(40_000), json!({}));
    let transport = Fake::new(|_, _| Reply { code: SSH_FAILED, stdout: "{\"error\":\"base64\"}\n".into(), stderr: String::new() });
    hand_off(&dir, &transport, &tasks_of(&dir));
    assert_eq!(transport.calls().iter().filter(|call| call.starts_with("node night-submit")).count(), 1);
    assert_eq!(task(&dir)["status"], "queued");
}

#[test]
fn a_task_that_is_not_for_a_node_or_not_queued_is_left_alone() {
    let (dir, _) = queue("alone", "queued", "Fix it", json!({"on": null}));
    let transport = Fake::new(|_, _| ok(json!({})));
    assert!(hand_off(&dir, &transport, &tasks_of(&dir)).is_empty());
    let (dir, _) = queue("running", "running", "Fix it", json!({}));
    assert!(hand_off(&dir, &transport, &tasks_of(&dir)).is_empty());
    assert!(transport.calls().is_empty());
}

// -- collecting --------------------------------------------------------------------------------

fn sent(name: &str, status: &str) -> (PathBuf, PathBuf) {
    queue(name, status, "Fix it", json!({"sent_to": {"node": record().node, "name": "spark", "slug": "repo-1a2b3c4d5e"}}))
}

#[test]
fn a_task_still_running_on_the_node_stays_sent() {
    let (dir, _) = sent("running-there", "sent");
    let transport = Fake::new(|_, _| ok(json!({"status": "running", "result": null, "attempts": 1})));
    assert!(collect(&dir, &transport, &tasks_of(&dir)).is_empty());
    assert_eq!(transport.calls(), vec![format!("node night-status {ID}")]);
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn a_finished_task_has_its_branch_fetched_the_node_told_and_the_result_copied() {
    let (dir, repo) = sent("done", "sent");
    let result = json!({"branch": format!("night/{ID}"), "last_message": "Added the line.", "test_result": "passed"});
    let transport = Fake::new(move |request, _| if request.starts_with("night-status") { ok(json!({"status": "done", "result": result.clone(), "attempts": 1})) } else { ok(json!({"status": "done"})) });
    let lines = collect(&dir, &transport, &tasks_of(&dir));
    let calls = transport.calls();
    assert_eq!(calls[0], format!("node night-status {ID}"));
    assert_eq!(calls[1], format!("git (node) fetch --quiet ssh://ragon@192.0.2.7:22/jobs/repo-1a2b3c4d5e.git +refs/heads/night/{ID}:refs/heads/night/{ID}"));
    assert_eq!(calls[2], format!("git diff --stat {BASE}..night/{ID}"));
    assert_eq!(calls[3], format!("node night-fetched {ID}"));
    let done = task(&dir);
    assert_eq!(done["status"], "done");
    assert_eq!(done["result"]["branch"], format!("night/{ID}"));
    assert_eq!(done["result"]["node"], "spark");
    assert_eq!(done["result"]["last_message"], "Added the line.");
    assert_eq!(done["result"]["diff_stat"], " a.txt | 1 +");
    assert_eq!(done["history"].as_array().and_then(|h| h.last()).map(|entry| text(entry, "note")), Some("came back from spark".to_string()));
    assert!(lines[0].contains("done") && lines[0].contains("spark"), "{lines:?}");
    // and the branch is for `/night apply`, which takes the result's branch
    assert_eq!(repo, PathBuf::from(text(&done, "repo")));
}

#[test]
fn a_task_without_a_branch_is_finished_without_a_fetch() {
    let (dir, _) = sent("no-change", "sent");
    let transport = Fake::new(|request, _| if request.starts_with("night-status") { ok(json!({"status": "no-change", "result": {"last_message": "Nothing to do."}})) } else { ok(json!({})) });
    collect(&dir, &transport, &tasks_of(&dir));
    assert_eq!(transport.calls(), vec![format!("node night-status {ID}"), format!("node night-fetched {ID}")]);
    assert_eq!(task(&dir)["status"], "no-change");
    assert_eq!(task(&dir)["result"]["node"], "spark");
}

#[test]
fn a_branch_that_cannot_be_fetched_leaves_the_task_sent_with_a_note_and_the_node_not_told() {
    let (dir, _) = sent("fetch-fails", "sent");
    let result = json!({"branch": format!("night/{ID}"), "last_message": "Added the line."});
    let transport = Fake::new(move |request, _| if request.starts_with("night-status") { ok(json!({"status": "done", "result": result.clone()})) } else { ok(json!({})) })
        .git_says(|args| if args[0] == "fetch" { Reply { code: 128, stderr: "fatal: unable to access".into(), ..Reply::default() } } else { Reply::default() });
    collect(&dir, &transport, &tasks_of(&dir));
    assert!(!transport.calls().iter().any(|call| call.contains("night-fetched")));
    let held = task(&dir);
    assert_eq!(held["status"], "sent");
    assert!(held["result"].get("branch").is_none());
    assert!(text(&held["result"], "last_message").contains("could not be fetched: fatal: unable to access"), "{held}");
    assert_eq!(held["history"].as_array().and_then(|h| h.last()).map(|entry| text(entry, "note")), Some("fetch failed".to_string()));
    // the node is asked again next time, and a fetch that works then finishes the task
    let again = Fake::new({
        let result = json!({"branch": format!("night/{ID}"), "last_message": "Added the line."});
        move |request, _| if request.starts_with("night-status") { ok(json!({"status": "done", "result": result.clone()})) } else { ok(json!({})) }
    });
    collect(&dir, &again, &tasks_of(&dir));
    assert_eq!(task(&dir)["status"], "done");
}

#[test]
fn a_branch_the_node_names_oddly_is_not_fetched() {
    let (dir, _) = sent("odd-branch", "sent");
    let transport = Fake::new(|request, _| if request.starts_with("night-status") { ok(json!({"status": "done", "result": {"branch": "main"}})) } else { ok(json!({})) });
    collect(&dir, &transport, &tasks_of(&dir));
    assert!(!transport.calls().iter().any(|call| call.contains("fetch")), "{:?}", transport.calls());
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn a_dropped_task_has_the_node_told_to_stop_it_first() {
    let (dir, _) = sent("cancel", "cancel-requested");
    let transport = Fake::new(|request, _| if request.starts_with("night-status") { ok(json!({"status": "cancelled", "result": null})) } else { ok(json!({"status": "cancel-requested"})) });
    collect(&dir, &transport, &tasks_of(&dir));
    assert_eq!(transport.calls()[0], format!("node night-cancel {ID}"));
    assert_eq!(task(&dir)["status"], "cancelled");
    // a task that finished meanwhile is cancelled all the same: the user's drop wins
    let (dir, _) = sent("cancel-late", "cancel-requested");
    let finished = Fake::new(|request, _| if request.starts_with("night-status") { ok(json!({"status": "done", "result": null})) } else { ok(json!({})) });
    collect(&dir, &finished, &tasks_of(&dir));
    assert_eq!(task(&dir)["status"], "cancelled");
}

#[test]
fn a_node_that_does_not_answer_is_asked_once_and_its_tasks_stay_sent() {
    let (dir, _) = sent("quiet", "sent");
    let second = "20261214-0901-def";
    let mut other: Value = task(&dir);
    other["id"] = json!(second);
    std::fs::write(dir.join("tasks").join(format!("{second}.json")), other.to_string()).unwrap_or_default();
    let transport = Fake::new(|_, _| Reply::lost("timed out"));
    let lines = collect(&dir, &transport, &tasks_of(&dir));
    assert_eq!(transport.calls().len(), 1, "the second task is not asked of a node that is silent");
    assert!(lines[0].contains("spark did not answer about its tasks; they stay sent."), "{lines:?}");
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn a_task_the_node_does_not_know_does_not_block_the_next() {
    let (dir, _) = sent("unknown-first", "sent");
    let second = "20261214-0901-def";
    let mut other: Value = task(&dir);
    other["id"] = json!(second);
    other["branch"] = json!(format!("night/{second}"));
    std::fs::write(dir.join("tasks").join(format!("{second}.json")), other.to_string()).unwrap_or_default();

    let node_places = crate::night_node::Places::for_jobs(&dir.join("empty-node-jobs"));
    let (unknown_code, unknown_body) =
        crate::night_node::serve(&node_places, "night-status", &[ID.to_string()], chrono::Local::now()).expect("served");
    assert_eq!((unknown_code, &unknown_body), (1, &json!({"error": "no such task from another node"})));
    let unknown = Reply { code: unknown_code, stdout: format!("{unknown_body}\n"), stderr: String::new() };

    let second_result = json!({"branch": format!("night/{second}"), "last_message": "Added the line.", "test_result": "passed"});
    let transport = Fake::new(move |request, _| {
        if request == format!("night-status {ID}") {
            unknown.clone()
        } else if request == format!("night-status {second}") {
            ok(json!({"status": "done", "result": second_result.clone(), "attempts": 1}))
        } else {
            ok(json!({"status": "done"}))
        }
    });
    let lines = collect(&dir, &transport, &tasks_of(&dir));

    // Other exit-1 errors must still leave their task sent rather than marking it failed.
    let (other_dir, _) = sent("other-exit-one", "sent");
    let other_transport = Fake::new(|_, _| Reply {
        code: 1,
        stdout: format!("{}\n", json!({"error": "temporary store read error"})),
        stderr: String::new(),
    });
    collect(&other_dir, &other_transport, &tasks_of(&other_dir));
    assert_eq!(task(&other_dir)["status"], "sent");

    let second_after = read_task(&dir.join("tasks").join(format!("{second}.json"))).expect("second task");
    let first_after = task(&dir);
    assert_eq!(
        second_after["status"],
        "done",
        "second task was not brought back: lines={lines:?}, calls={:?}",
        transport.calls()
    );
    assert_eq!(second_after["result"]["branch"], format!("night/{second}"));
    assert_eq!(second_after["result"]["node"], "spark");
    assert!(transport.calls().contains(&format!("node night-fetched {second}")));
    assert_eq!(first_after["status"], "failed", "unknown first task stayed active: {first_after}");
}

#[test]
fn a_node_that_is_no_longer_paired_leaves_the_task_sent_with_a_note() {
    let (dir, _) = sent("unpaired-later", "sent");
    let mut transport = Fake::new(|_, _| ok(json!({})));
    transport.paired = false;
    let lines = collect(&dir, &transport, &tasks_of(&dir));
    assert!(lines[0].contains("no longer paired"), "{lines:?}");
    assert!(transport.calls().is_empty());
    assert_eq!(task(&dir)["status"], "sent");
}

#[test]
fn a_task_another_run_already_finished_is_not_written_over() {
    let (dir, _) = sent("raced", "sent");
    let listed = tasks_of(&dir);
    let _ = update_task(&dir, ID, |task| {
        set_status(task, "done", Some("came back from spark"));
        Ok(())
    });
    let transport = Fake::new(|_, _| ok(json!({"status": "failed", "result": {"last_message": "late"}})));
    collect(&dir, &transport, &listed);
    assert!(transport.calls().is_empty(), "a finished task is not asked about");
    assert_eq!(task(&dir)["status"], "done");
}

#[test]
fn the_sender_sees_work_only_where_a_task_waits_for_or_sits_with_a_node() {
    let (dir, repo) = queue("work", "done", "Fix it", json!({}));
    assert!(!has_work(&dir, None));
    for (status, work) in [("queued", true), ("sent", true), ("cancel-requested", true), ("failed", false)] {
        let _ = update_task(&dir, ID, |task| {
            task["status"] = json!(status);
            Ok(())
        });
        assert_eq!(has_work(&dir, Some(&repo)), work, "{status}");
        assert_eq!(has_work(&dir, Some(Path::new("/elsewhere"))), false, "{status}");
    }
}

#[test]
fn send_all_hands_over_and_then_asks_about_the_task_it_just_sent() {
    let (dir, _) = queue("all", "queued", "Fix it", json!({}));
    let transport = Fake::new(|request, _| if request.starts_with("night-status") { ok(json!({"status": "running", "result": null})) } else { ok(json!({"status": "queued"})) });
    send_all(&dir, &transport, None);
    let calls = transport.calls();
    assert!(calls[0].starts_with("git (node) push"), "{calls:?}");
    assert!(calls.iter().any(|call| call.starts_with("node night-submit ")));
    assert_eq!(calls.last().map(String::as_str), Some(format!("node night-status {ID}").as_str()));
    assert_eq!(task(&dir)["status"], "sent");
}

#[cfg(unix)]
#[test]
fn a_node_that_never_answers_is_given_up_on() {
    let quick = Command::new("sh").args(["-c", "echo answered; echo said >&2"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let output = wait_bounded(quick, Duration::from_secs(10)).unwrap();
    assert_eq!((String::from_utf8_lossy(&output.stdout).as_ref(), String::from_utf8_lossy(&output.stderr).as_ref()), ("answered\n", "said\n"));
    let hung = Command::new("sleep").arg("30").stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let started = std::time::Instant::now();
    let error = wait_bounded(hung, Duration::from_millis(300)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_last_resort_is_the_name_then_its_local_form() {
    assert_eq!(last_resort_host("amd-box", false, |_| false), "amd-box.local");
    assert_eq!(last_resort_host("amd-box", false, |_| true), "amd-box");
    assert_eq!(last_resort_host("amd-box", true, |_| false), "amd-box");
    assert_eq!(last_resort_host("amd-box.lan", false, |_| false), "amd-box.lan");
    assert_eq!(last_resort_host("", false, |_| false), "");
}

/// The addresses of a sender that has found this one already.
#[cfg(unix)]
fn found(record: &Record) -> Mutex<HashMap<String, Option<String>>> {
    Mutex::new(HashMap::from([(Real::way(record), Some("node.invalid".to_string()))]))
}

/// The record that 0.9.10 left of a pairing (#1871), and an `ssh` that plays its node.
#[cfg(unix)]
pub(crate) const NODE: &str = "11111111-1111-4111-8111-111111111111";

#[cfg(unix)]
pub(crate) struct OldPairing {
    home: PathBuf,
}

#[cfg(unix)]
impl OldPairing {
    pub(crate) fn new() -> OldPairing {
        use std::os::unix::fs::PermissionsExt as _;
        let home = crate::node_pairing::home().unwrap();
        let bin = home.join("bin");
        for dir in [&bin, &crate::node_pairing::nodes_dir(&home)] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let ssh = bin.join("ssh");
        let log = "for cmd; do :; done\necho \"${cmd%% *}\" >> \"$HOME/asked\"\nif [ \"$cmd\" = info ]; then . \"$HOME/says\"; fi\n";
        std::fs::write(&ssh, format!("#!/bin/sh\n{log}")).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var("PATH").unwrap();
        if !path.starts_with(&bin.display().to_string()) {
            // SAFETY: each case is a process of its own, and no other thread runs yet.
            unsafe { std::env::set_var("PATH", format!("{}:{path}", bin.display())) };
        }
        let _ = std::fs::remove_file(home.join("asked"));
        let old = OldPairing { home };
        old.save(&json!({"node": NODE, "name": "spark", "user": "anna", "ssh_port": 22}));
        old.says(&json!({"node": NODE}).to_string(), "");
        old
    }

    fn path(&self) -> PathBuf {
        crate::node_pairing::nodes_dir(&self.home).join(format!("{NODE}.json"))
    }

    fn save(&self, record: &Value) {
        std::fs::write(self.path(), record.to_string()).unwrap();
    }

    /// What the node answers to `info`, after the shell command `first`.
    pub(crate) fn says(&self, info: &str, first: &str) {
        std::fs::write(self.home.join("says"), format!("{first}\necho '{info}'\n")).unwrap();
    }

    pub(crate) fn record(&self) -> Value {
        std::fs::read_to_string(self.path()).map_or(Value::Null, |text| serde_json::from_str(&text).unwrap())
    }

    pub(crate) fn asked(&self) -> Vec<String> {
        std::fs::read_to_string(self.home.join("asked")).unwrap_or_default().lines().map(String::from).collect()
    }

    /// Sends the node one request; the sender has its address already.
    fn send(&self) -> Reply {
        let real = Real { addresses: found(&Record { user: "anna".into(), ..record() }) };
        real.node(&Record { user: "anna".into(), ..record() }, "night-submit e30=", None)
    }
}

#[cfg(unix)]
#[test]
fn an_older_pairing_is_asked_who_it_is_before_its_first_request_and_push() {
    let old = OldPairing::new();
    assert_eq!((old.send().code, old.send().code), (0, 0));
    assert_eq!(old.asked(), ["info", "night-submit", "night-submit"]);
    assert_eq!(old.record()["checked_after_upgrade"], true);

    let old = OldPairing::new();
    old.says(r#"{"node": "99999999-2222-4333-8444-555555555555"}"#, "");
    let (root, node) = (scratch("older"), Record { user: "anna".into(), ..record() });
    let real = Real { addresses: found(&node) };
    assert!(ragon_safegit::command(&root, &["init", "--quiet"]).unwrap().status().unwrap().success());
    let pushed = real.git(&root, &["ls-remote".into(), git_url(&node, "node.invalid", "repo")], Some(&node));
    assert_ne!(pushed.code, 0);
    assert_eq!(old.asked(), ["info"], "{}", pushed.stderr);
    assert_eq!(old.record()["unconfirmed"], true);
    assert!(Real::new().find("spark").unwrap().is_none());
}

/// Nothing is sent, and the pairing stays as it is, after an answer that proves nothing.
#[cfg(unix)]
#[test]
fn an_older_pairing_stays_paired_after_an_answer_that_names_no_other_machine() {
    let other = "99999999-2222-4333-8444-555555555555";
    for info in [r#"{"node": true}"#, r#"{"node": 7}"#, r#"{"node": "spark"}"#, r#"{"node": ""}"#, "{}", "hello", &format!("{{\"node\": \"{other}x\"}}")] {
        let old = OldPairing::new();
        let before = old.record();
        old.says(info, "");
        assert_eq!((old.send().code, old.asked()), (SSH_FAILED, vec!["info".to_string()]), "{info}");
        assert_eq!(old.record(), before, "{info}");
    }
}

/// The way to the node changed after the sender chose it: the answer from the old one says nothing.
#[cfg(unix)]
#[test]
fn an_older_pairing_with_another_way_than_the_sender_chose_is_sent_nothing() {
    let before = json!({"node": NODE, "name": "spark", "user": "anna", "ssh_port": 22, "address": "node.invalid", "address_fixed": true});
    let chosen = Record { user: "anna".into(), address: Some("node.invalid".into()), address_fixed: true, ..record() };
    for (key, value) in [("address", json!("other.invalid")), ("address_fixed", json!(false)), ("overlay_name", json!("spark.overlay.invalid"))] {
        for info in [json!({"node": NODE}), json!({"node": "99999999-2222-4333-8444-555555555555"})] {
            let old = OldPairing::new();
            old.says(&info.to_string(), "");
            let mut now = before.clone();
            now[key] = value.clone();
            old.save(&now);
            let real = Real { addresses: found(&chosen) };
            let answer = real.node(&chosen, "night-submit e30=", None);
            assert_eq!((answer.code, old.asked().len(), old.record()), (SSH_FAILED, 0, now), "{key}");
            old.save(&before);
            old.says(&json!({"node": NODE}).to_string(), "");
            assert_eq!(real.node(&chosen, "night-submit e30=", None).code, 0);
        }
    }
}

/// The second task of a night after the way changed: its record is read afresh, and so is the address.
#[cfg(unix)]
#[test]
fn an_address_found_for_an_earlier_way_is_not_asked_for_a_later_one() {
    let chosen = Record { user: "anna".into(), address: Some("node.invalid".into()), address_fixed: true, ..record() };
    let real = Real { addresses: found(&chosen) };
    assert_eq!(real.address(&chosen).as_deref(), Some("node.invalid"));
    assert_eq!(real.address(&Record { address: Some("node.invalid".into()), name: "renamed".into(), ..chosen.clone() }).as_deref(), Some("node.invalid"));
    let later = Record { address: Some("other.invalid".into()), ..chosen };
    assert_eq!(real.address(&later).as_deref(), Some("other.invalid"));
}

/// A result counts for the record that was asked only.
#[cfg(unix)]
#[test]
fn an_older_pairing_that_goes_or_changes_while_it_is_asked_is_sent_nothing() {
    let other = r#"{"node": "99999999-2222-4333-8444-555555555555"}"#;
    let own = json!({"node": NODE}).to_string();
    let news = [
        json!({"node": NODE, "name": "spark", "user": "bert", "ssh_port": 22}),
        json!({"node": NODE, "name": "spark", "user": "anna", "ssh_port": 2200}),
        json!({"node": NODE, "name": "spark", "user": "anna", "ssh_port": 22, "membership": "new"}),
    ];
    for info in [own.as_str(), other] {
        let old = OldPairing::new();
        old.says(info, &format!("rm '{}'", old.path().display()));
        let answer = old.send();
        assert_eq!((answer.code, old.asked(), old.record()), (SSH_FAILED, vec!["info".to_string()], Value::Null));
        assert!(answer.stderr.contains("Nothing was sent"), "{}", answer.stderr);
        for new in &news {
            let old = OldPairing::new();
            old.says(info, &format!("echo '{new}' > '{}'", old.path().display()));
            let answer = old.send();
            assert_eq!((answer.code, old.asked()), (SSH_FAILED, vec!["info".to_string()]), "{new}");
            assert!(answer.stderr.contains("Nothing was sent"), "{}", answer.stderr);
            assert_eq!(&old.record(), new);
        }
    }
}

#[cfg(unix)]
#[test]
fn shallow_repo_is_explained_before_upload() {
    let (dir, repo) = queue("shallow", "queued", "Fix the flaky test", json!({}));
    let git = |args: &[&str]| {
        let out = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    for args in [&["init", "-q"][..], &["commit", "-q", "--allow-empty", "-m", "one"], &["commit", "-q", "--allow-empty", "-m", "two"]] {
        git(args);
    }
    let head = git(&["rev-parse", "HEAD"]);
    // What a depth-one clone records: history stops at this commit.
    std::fs::write(repo.join(".git").join("shallow"), format!("{head}\n")).expect("shallow");
    let empty = repo.with_file_name("node.git");
    Command::new("git").args(["init", "-q", "--bare"]).arg(&empty).output().expect("git");
    queue_base(&dir, &head);
    let (from, to) = (repo.clone(), empty.clone());
    let transport = Fake::new(|_, _| ok(json!({"status": "queued"}))).git_says(move |args| {
        if args[0] != "push" {
            return Reply::default();
        }
        // The real push, to a repository on this disk in the node's place.
        let out = Command::new("git").arg("-C").arg(&from).args(["push", "--quiet"]).arg(&to).arg(&args[3]).output().expect("git");
        Reply { code: out.status.code().unwrap_or(1), stdout: String::new(), stderr: String::from_utf8_lossy(&out.stderr).into_owned() }
    });
    let lines = hand_off(&dir, &transport, &tasks_of(&dir));
    assert!(lines.iter().any(|line| line.contains("shallow clone") && line.contains("git fetch --unshallow")), "{lines:?}");
    assert_eq!(task(&dir)["status"], "queued");
    assert!(!transport.calls().iter().any(|call| call.starts_with("node ")), "nothing is submitted");
}

#[cfg(unix)]
fn queue_base(dir: &Path, base: &str) {
    let mut record = task(dir);
    record["base"] = json!(base);
    std::fs::write(dir.join("tasks").join(format!("{ID}.json")), record.to_string()).expect("task");
}
