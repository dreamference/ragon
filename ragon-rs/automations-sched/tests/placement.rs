//! AX1 (AU-1): where a run goes. A node-placed run is asked of the primary; a computer-placed run
//! stays on its computer and is skipped with a note when the computer was off. Stand-ins for the
//! primary and for a second node: no network, no account.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, Placement, RunRecord, RunState, Sidecar,
};
use ragon_automations_sched::api::Api;
use ragon_automations_sched::engine::{
    Control, Machine, PlaceOutcome, REASON_COMPUTER_OFF, REASON_PRIMARY_DOWN, Scheduler, Settings,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: i64 = 1_796_083_200_000;
const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const HOURLY: &str = "RRULE:FREQ=HOURLY;INTERVAL=1";

/// One node's machine: what it runs, and what the stand-in primary says when it is asked.
struct Node {
    started: Vec<String>,
    answers: Arc<Mutex<Vec<PlaceOutcome>>>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Node {
    fn new(answers: Vec<PlaceOutcome>) -> Self {
        Self { started: Vec::new(), answers: Arc::new(Mutex::new(answers)), asked: Arc::new(Mutex::new(Vec::new())) }
    }
}

impl Machine for Node {
    fn running(&self, _night: bool) -> usize {
        0
    }
    fn automation_running(&self, _id: &str) -> bool {
        false
    }
    fn benchmark(&self) -> Option<String> {
        None
    }
    fn model_up(&self) -> bool {
        true
    }
    fn project_problem(&self, _file: &AutomationFile) -> Option<String> {
        None
    }
    fn place(&self, _file: &AutomationFile, _sidecar: &Sidecar, run_id: &str) -> PlaceOutcome {
        self.asked.lock().unwrap().push(run_id.to_string());
        let mut answers = self.answers.lock().unwrap();
        if answers.len() > 1 { answers.remove(0) } else { answers[0].clone() }
    }
    fn start(&mut self, _file: &AutomationFile, _sidecar: &Sidecar, record: &RunRecord) -> Result<(), String> {
        self.started.push(record.run_id.clone());
        Ok(())
    }
}

fn definition(id: &str) -> AutomationCreate {
    AutomationCreate {
        id: Some(id.to_string()),
        kind: AutomationKind::Cron,
        name: id.to_string(),
        prompt: "Check the build.".to_string(),
        status: AutomationStatus::Active,
        rrule: HOURLY.to_string(),
        cwds: Vec::new(),
        model: None,
        reasoning_effort: None,
        target_thread_id: None,
        destination: None,
        extra: BTreeMap::new(),
    }
}

fn sidecar(placement: Option<Placement>, node: &str) -> Sidecar {
    Sidecar { node: Some(node.to_string()), placement, ..Sidecar::default() }
}

struct Site {
    _dir: TempDir,
    store: AutomationStore,
    scheduler: Scheduler,
    control: Control,
    machine: Node,
}

fn site(name: &str, placement: Option<Placement>, answers: Vec<PlaceOutcome>) -> Site {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let file = AutomationFile::new(definition("watch"), T0).unwrap();
    store.create(&file, Some(&sidecar(placement, name))).unwrap();
    let scheduler = Scheduler::new(store.clone(), Settings::new(name, "UTC"));
    Site { _dir: dir, store, scheduler, control: Control::default(), machine: Node::new(answers) }
}

impl Site {
    fn tick(&mut self, at: i64) -> ragon_automations_sched::TickReport {
        self.scheduler.tick(&mut self.machine, &self.control, at).unwrap()
    }
    fn runs(&self) -> Vec<RunRecord> {
        self.store.list_runs(Some("watch"), None).unwrap()
    }
}

#[test]
fn a_node_run_asks_the_primary_and_a_run_placed_elsewhere_is_not_started_here() {
    let mut site = site("box-a", Some(Placement::Node), vec![PlaceOutcome::Placed("box-b".into())]);
    site.tick(T0 + 10 * MIN);
    let report = site.tick(T0 + HOUR + 5 * MIN);
    assert_eq!(report.placed.len(), 1);
    assert_eq!(report.placed[0].1, "box-b");
    assert!(site.machine.started.is_empty(), "the run went to another node");
    assert_eq!(site.machine.asked.lock().unwrap().len(), 1);
    // The same due time is not placed twice.
    site.tick(T0 + HOUR + 10 * MIN);
    assert_eq!(site.machine.asked.lock().unwrap().len(), 1);
}

#[test]
fn a_run_the_primary_leaves_here_starts_here() {
    let mut site = site("box-a", Some(Placement::Node), vec![PlaceOutcome::Local]);
    site.tick(T0 + 10 * MIN);
    site.tick(T0 + HOUR + 5 * MIN);
    assert_eq!(site.machine.started.len(), 1);
}

#[test]
fn a_refused_placement_is_skipped_with_the_reason() {
    let mut site = site("box-a", Some(Placement::Node), vec![PlaceOutcome::Refused("no node holds the repository".into())]);
    site.tick(T0 + 10 * MIN);
    site.tick(T0 + HOUR + 5 * MIN);
    assert!(site.machine.started.is_empty());
    let runs = site.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Skipped);
    assert_eq!(runs[0].skip_reason.as_deref(), Some("no node holds the repository"));
}

#[test]
fn an_unreachable_primary_never_runs_the_job_locally_and_ends_in_a_skip() {
    let mut site = site("box-a", Some(Placement::Node), vec![PlaceOutcome::Unreachable]);
    site.tick(T0 + 10 * MIN);
    site.tick(T0 + HOUR + 5 * MIN);
    site.tick(T0 + HOUR + 20 * MIN);
    assert!(site.machine.started.is_empty());
    assert!(site.runs().is_empty(), "it is still waiting for the primary");
    site.tick(T0 + HOUR + 40 * MIN);
    assert!(site.machine.started.is_empty());
    let runs = site.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].skip_reason.as_deref(), Some(REASON_PRIMARY_DOWN));
}

#[test]
fn a_primary_back_within_the_window_places_the_waiting_run() {
    let mut site = site("box-a", Some(Placement::Node), vec![PlaceOutcome::Unreachable, PlaceOutcome::Placed("box-b".into())]);
    site.tick(T0 + 10 * MIN);
    site.tick(T0 + HOUR + 5 * MIN);
    let report = site.tick(T0 + HOUR + 10 * MIN);
    assert_eq!(report.placed.len(), 1);
    // The run id asked for is the same one each time.
    let asked = site.machine.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0], asked[1]);
}

#[test]
fn a_computer_run_is_never_asked_of_the_primary() {
    let mut site = site("laptop", Some(Placement::Computer), vec![PlaceOutcome::Placed("box-b".into())]);
    site.tick(T0 + 10 * MIN);
    site.tick(T0 + HOUR + MIN);
    assert_eq!(site.machine.started.len(), 1);
    assert!(site.machine.asked.lock().unwrap().is_empty());
}

#[test]
fn a_computer_run_due_while_the_computer_was_off_is_skipped_with_a_note_and_not_caught_up() {
    let mut site = site("laptop", Some(Placement::Computer), vec![PlaceOutcome::Local]);
    site.tick(T0 + 10 * MIN);
    // Off from 00:10 until 03:30: three due times pass; none runs late.
    site.tick(T0 + 3 * HOUR + 30 * MIN);
    assert!(site.machine.started.is_empty());
    let runs = site.runs();
    assert!(runs.iter().any(|r| r.state == RunState::Skipped && r.skip_reason.as_deref() == Some(REASON_COMPUTER_OFF)));
    assert!(runs.iter().all(|r| r.state != RunState::Starting));
}

#[test]
fn a_node_scheduler_does_not_run_a_computer_automation_it_does_not_own() {
    let mut site = site("laptop", Some(Placement::Computer), vec![PlaceOutcome::Local]);
    site.scheduler = Scheduler::new(site.store.clone(), Settings::new("box-a", "UTC"));
    site.tick(T0 + 10 * MIN);
    site.tick(T0 + HOUR + 5 * MIN);
    assert!(site.machine.started.is_empty());
    assert!(site.runs().is_empty());
}

// -- the node that takes a placed run ---------------------------------------------------------

fn switch_on(codex_home: &std::path::Path) {
    std::fs::create_dir_all(codex_home).unwrap();
    std::fs::write(codex_home.join("config.toml"), "[features]\nautomations_wave2 = true\n").unwrap();
}

fn api_for(store: &AutomationStore, machine: &str, control: &Arc<Control>) -> Api {
    switch_on(store.codex_home());
    let api = Api::new(store.clone(), machine, control.clone(), Arc::new(|| {}), Arc::new(|| false));
    api.allow_placed_runs(true);
    api
}

fn placed_body(run_id: &str, from: &str, placement: Option<&str>) -> Vec<u8> {
    let mut body = serde_json::to_value(definition("watch")).unwrap();
    body["sidecar"] = match placement {
        Some(p) => json!({ "placement": p, "node": from }),
        None => json!({ "node": from }),
    };
    body["run_id"] = json!(run_id);
    body["from"] = json!(from);
    serde_json::to_vec(&body).unwrap()
}

fn post(api: &Api, path: &str, body: &[u8]) -> (u16, Value) {
    let response = api.handle("POST", path, &HashMap::new(), body, T0).expect("an automations route");
    (response.status, response.body)
}

#[test]
fn two_nodes_the_owner_is_offline_and_the_run_lands_on_the_other_node_with_its_result_in_the_inbox() {
    // Node B: its own store, its own scheduler, its own machine.
    let dir_b = TempDir::new().unwrap();
    let store_b = AutomationStore::new(dir_b.path());
    let control_b = Arc::new(Control::default());
    let api_b = api_for(&store_b, "box-b", &control_b);
    let mut scheduler_b = Scheduler::new(store_b.clone(), Settings::new("box-b", "UTC"));
    let mut machine_b = Node::new(vec![PlaceOutcome::Local]);

    // The owner A asked the primary; the primary handed the run to B (the stand-in does it here).
    let (status, body) = post(&api_b, "/api/automations/placed", &placed_body("run-from-a-1", "box-a", Some("node")));
    assert_eq!(status, 202, "{body}");
    let id = body["automation"].as_str().unwrap().to_string();
    assert_eq!(id, "placed-5-box-a-watch");

    // B's scheduler takes the run up and starts it; B's own scheduler needs no client or owner.
    let tick = scheduler_b.tick(&mut machine_b, &control_b, T0 + MIN).unwrap();
    assert_eq!(tick.started, vec!["run-from-a-1".to_string()]);
    assert_eq!(machine_b.started, vec!["run-from-a-1".to_string()]);

    // The result reaches the inbox: B finishes the run and its run list shows it.
    let mut record = store_b.load_run(&id, "run-from-a-1").unwrap();
    assert_eq!(record.machine.as_deref(), Some("box-b"));
    record.state = RunState::Done;
    record.final_message = Some("all green".into());
    store_b.save_run(&record).unwrap();
    let listed = api_b.handle("GET", "/api/automations/runs", &HashMap::new(), b"", T0 + 2 * MIN).unwrap();
    let runs = listed.body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["state"], "done");
    assert_eq!(runs[0]["final_message"], "all green");

    // The copy is paused: its own schedule never fires it a second time.
    let copy = store_b.load(&id).unwrap();
    assert_eq!(copy.file.as_ref().unwrap().status, AutomationStatus::Paused);
    assert_eq!(copy.sidecar.placed_from.as_deref(), Some("box-a"));
    scheduler_b.tick(&mut machine_b, &control_b, T0 + 3 * HOUR).unwrap();
    assert_eq!(machine_b.started.len(), 1);
}

#[test]
fn a_placed_run_is_refused_unless_it_is_node_placed_with_plain_names_and_new() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", None)).0, 400);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("computer"))).0, 400);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-b", Some("node"))).0, 400, "from itself");
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("../r1", "box-a", Some("node"))).0, 400);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box a/..", Some("node"))).0, 400);
    assert!(store.list().unwrap().is_empty(), "nothing was kept");
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 202);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 409, "a replayed run id");
}

#[test]
fn a_node_that_was_not_set_up_for_placement_refuses_every_placed_run() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let api = Api::new(store.clone(), "box-b", Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false));
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 403);
    assert!(store.list().unwrap().is_empty());
}

#[test]
fn a_placed_run_cannot_overwrite_an_automation_of_this_node() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let own = AutomationFile::new(definition("placed-5-box-a-watch"), T0).unwrap();
    store.create(&own, Some(&sidecar(Some(Placement::Computer), "box-b"))).unwrap();
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 409);
    assert_eq!(store.load("placed-5-box-a-watch").unwrap().sidecar.placement, Some(Placement::Computer));
}

// -- the creation question --------------------------------------------------------------------

#[test]
fn creating_without_the_placement_answer_is_refused_and_the_answer_is_stored() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-a", &control);
    let mut body = serde_json::to_value(definition("one")).unwrap();
    let (status, answer) = post(&api, "/api/automations", body.to_string().as_bytes());
    assert_eq!(status, 400, "{answer}");
    assert!(answer["error"].as_str().unwrap_or_default().contains("placement is required"), "{answer}");
    body["sidecar"] = json!({ "placement": "somewhere" });
    assert_eq!(post(&api, "/api/automations", body.to_string().as_bytes()).0, 400);
    for (id, choice) in [("one", "node"), ("two", "computer")] {
        let mut body = serde_json::to_value(definition(id)).unwrap();
        body["sidecar"] = json!({ "placement": choice });
        assert_eq!(post(&api, "/api/automations", body.to_string().as_bytes()).0, 201);
        let want = Placement::parse(choice);
        assert_eq!(store.load(id).unwrap().sidecar.placement, want);
    }
    assert!(store.list().unwrap().len() == 2);
}

#[test]
fn the_answer_cannot_be_changed_afterwards_and_placed_from_cannot_be_forged() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-a", &control);
    let mut body = serde_json::to_value(definition("one")).unwrap();
    body["sidecar"] = json!({ "placement": "node" });
    assert_eq!(post(&api, "/api/automations", body.to_string().as_bytes()).0, 201);
    let patch = |value: Value| {
        api.handle("PATCH", "/api/automations/one", &HashMap::new(), value.to_string().as_bytes(), T0).unwrap().status
    };
    assert_eq!(patch(json!({ "sidecar": { "placement": "computer" } })), 400);
    assert_eq!(patch(json!({ "sidecar": { "placed_from": "box-z" } })), 400);
    assert_eq!(patch(json!({ "sidecar": { "notify": "never" } })), 200);
    assert_eq!(store.load("one").unwrap().sidecar.placement, Some(Placement::Node));
    let mut forged = serde_json::to_value(definition("two")).unwrap();
    forged["sidecar"] = json!({ "placement": "node", "placed_from": "box-z" });
    assert_eq!(post(&api, "/api/automations", forged.to_string().as_bytes()).0, 400);
}

#[test]
fn two_origins_whose_names_run_together_never_share_a_copy() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    let body = |from: &str, id: &str, prompt: &str, run: &str| {
        let mut value = serde_json::to_value(definition(id)).unwrap();
        value["prompt"] = json!(prompt);
        value["sidecar"] = json!({ "placement": "node", "node": from });
        value["run_id"] = json!(run);
        value["from"] = json!(from);
        serde_json::to_vec(&value).unwrap()
    };
    // ("a-b", "c") and ("a", "b-c") would both have been `placed-a-b-c`.
    assert_eq!(post(&api, "/api/automations/placed", &body("a-b", "c", "first", "r1")).0, 202);
    assert_eq!(post(&api, "/api/automations/placed", &body("a", "b-c", "second", "r2")).0, 202);
    let mut prompts: Vec<String> = store.list().unwrap().into_iter().map(|a| a.file.unwrap().prompt).collect();
    prompts.sort();
    assert_eq!(prompts, ["first", "second"], "each origin has its own copy");
    // The same origin again refreshes only its own copy (the first run was taken up meanwhile).
    control.take_requested();
    assert_eq!(post(&api, "/api/automations/placed", &body("a-b", "c", "first-v2", "r3")).0, 202);
    let mut prompts: Vec<String> = store.list().unwrap().into_iter().map(|a| a.file.unwrap().prompt).collect();
    prompts.sort();
    assert_eq!(prompts, ["first-v2", "second"]);
}

#[test]
fn a_copy_of_one_origin_is_not_overwritten_by_another_origin() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let api = api_for(&store, "box-b", &Arc::new(Control::default()));
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 202);
    // Plant the name another origin maps to, as a copy of box-a, and ask as box-c: refused, unchanged.
    let copy = store.load("placed-5-box-a-watch").unwrap();
    let mut forged = copy.file.clone().unwrap();
    forged.id = "placed-5-box-c-watch".to_string();
    store.create(&forged, Some(&copy.sidecar)).unwrap();
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r2", "box-c", Some("node"))).0, 409);
    assert_eq!(store.load("placed-5-box-c-watch").unwrap().sidecar.placed_from.as_deref(), Some("box-a"));
}

// -- the production machine (fix of the review of #197) ---------------------------------------

struct StandInPrimary {
    answer: PlaceOutcome,
    asked: Mutex<Vec<String>>,
}

impl ragon_automations_sched::host::Primary for StandInPrimary {
    fn place(&self, _file: &AutomationFile, _sidecar: &Sidecar, run_id: &str) -> PlaceOutcome {
        self.asked.lock().unwrap().push(run_id.to_string());
        self.answer.clone()
    }
}

fn host_site(primary: Option<Arc<StandInPrimary>>) -> (TempDir, Scheduler, Control, ragon_automations_sched::host::HostMachine, AutomationStore) {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let file = AutomationFile::new(definition("watch"), T0).unwrap();
    store.create(&file, Some(&sidecar(Some(Placement::Node), "box-a"))).unwrap();
    switch_on(dir.path());
    let scheduler = Scheduler::new(store.clone(), Settings::new("box-a", "UTC"));
    let mut machine = ragon_automations_sched::host::HostMachine::new(dir.path(), dir.path())
        .with_model_host(Some("disabled:".into())).with_runner(vec!["true".into()]);
    if let Some(primary) = primary {
        machine = machine.with_primary(primary);
    }
    (dir, scheduler, Control::default(), machine, store)
}

#[test]
fn the_production_machine_without_a_primary_never_runs_a_node_placed_job_locally() {
    let (_dir, mut scheduler, control, mut machine, store) = host_site(None);
    scheduler.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    for at in [HOUR + 5 * MIN, HOUR + 20 * MIN, HOUR + 40 * MIN] {
        let report = scheduler.tick(&mut machine, &control, T0 + at).unwrap();
        assert!(report.started.is_empty(), "started without a primary decision");
    }
    let runs = store.list_runs(Some("watch"), None).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Skipped);
    assert_eq!(runs[0].skip_reason.as_deref(), Some(REASON_PRIMARY_DOWN));
}

#[test]
fn the_production_machine_follows_the_primary_through_the_real_scheduler_tick() {
    // Placed elsewhere: not started here.
    let primary = Arc::new(StandInPrimary { answer: PlaceOutcome::Placed("box-b".into()), asked: Mutex::new(Vec::new()) });
    let (_dir, mut scheduler, control, mut machine, _store) = host_site(Some(primary.clone()));
    scheduler.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    let report = scheduler.tick(&mut machine, &control, T0 + HOUR + 5 * MIN).unwrap();
    assert_eq!(report.placed.len(), 1);
    assert!(report.started.is_empty());
    assert_eq!(primary.asked.lock().unwrap().len(), 1);
    // A local placement probes only this test's health listener.
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    let health = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = health.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = health.accept().unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(3))).unwrap();
        let mut line = String::new();
        BufReader::new(&socket).read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "GET /health HTTP/1.1");
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
    });
    let primary = Arc::new(StandInPrimary { answer: PlaceOutcome::Local, asked: Mutex::new(Vec::new()) });
    let (_dir, mut scheduler, control, machine, _store) = host_site(Some(primary.clone()));
    let mut machine = machine.with_model_host(Some(format!("http://{addr}")));
    scheduler.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    let report = scheduler.tick(&mut machine, &control, T0 + HOUR + 5 * MIN).unwrap();
    drop(TcpStream::connect(addr));
    server.join().unwrap();
    assert_eq!(report.started.len(), 1);
    assert_eq!(primary.asked.lock().unwrap().len(), 1);
    // The primary cannot be reached: not started, not placed.
    let primary = Arc::new(StandInPrimary { answer: PlaceOutcome::Unreachable, asked: Mutex::new(Vec::new()) });
    let (_dir, mut scheduler, control, mut machine, _store) = host_site(Some(primary));
    scheduler.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    let report = scheduler.tick(&mut machine, &control, T0 + HOUR + 5 * MIN).unwrap();
    assert!(report.started.is_empty() && report.placed.is_empty());
}

#[test]
fn a_node_that_does_not_override_place_fails_closed() {
    struct Bare;
    impl Machine for Bare {
        fn running(&self, _night: bool) -> usize { 0 }
        fn automation_running(&self, _id: &str) -> bool { false }
        fn benchmark(&self) -> Option<String> { None }
        fn model_up(&self) -> bool { true }
        fn project_problem(&self, _file: &AutomationFile) -> Option<String> { None }
        fn start(&mut self, _f: &AutomationFile, _s: &Sidecar, _r: &RunRecord) -> Result<(), String> { Ok(()) }
    }
    let file = AutomationFile::new(definition("watch"), T0).unwrap();
    assert!(matches!(Bare.place(&file, &Sidecar::default(), "r1"), PlaceOutcome::Unreachable));
}

#[test]
fn a_second_handoff_while_one_waits_changes_neither_the_definition_nor_the_run_list() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 202);
    let id = "placed-5-box-a-watch";
    let before = store.load(id).unwrap();
    let mut second: Value = serde_json::from_slice(&placed_body("r2", "box-a", Some("node"))).unwrap();
    second["prompt"] = json!("Replace the pending prompt.");
    let (status, body) = post(&api, "/api/automations/placed", second.to_string().as_bytes());
    assert_eq!(status, 409, "{body}");
    let after = store.load(id).unwrap();
    assert_eq!(after.file.as_ref().unwrap().prompt, before.file.as_ref().unwrap().prompt);
    let runs = store.list_runs(Some(id), None).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].run_id, "r1");
    // The first run is still the one the loop takes up.
    let taken = control.take_requested();
    assert_eq!(taken.len(), 1);
    assert_eq!(taken[0].run_id, "r1");
}

#[test]
fn a_reserved_slot_is_invisible_to_the_loop_until_committed_and_can_be_released() {
    let control = Control::default();
    assert!(control.reserve_run("a", "r1"));
    assert!(control.take_requested().is_empty());
    assert!(!control.reserve_run("a", "r2"));
    control.release_run("a", "r1");
    assert!(control.request_run("a", "r3"));
    assert_eq!(control.take_requested().len(), 1);
}

#[test]
fn a_second_handoff_cannot_write_during_rollback_or_after_a_failed_restore() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    let id = "placed-5-box-a-watch";
    assert!(control.reserve_run(id, "r1"));
    let second = || post(&api, "/api/automations/placed", &placed_body("r2", "box-a", Some("node"))).0;
    for restore in [Err("storage unavailable"), Ok(())] {
        let result = control.rollback_run(id, "r1", || {
            assert_eq!(second(), 409);
            assert!(!store.automation_dir(id).exists());
            assert!(control.take_requested().is_empty());
            restore
        });
        assert_eq!(result, restore);
    }
    assert_eq!(second(), 202);
    assert_eq!(control.take_requested()[0].run_id, "r2");
}

#[test]
fn oversized_placement_and_full_queue_refuse_without_writing() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    let mut body = placed_body("r1", "box-a", Some("node"));
    body.resize(32 * 1024 + 1, b' ');
    assert_eq!(post(&api, "/api/automations/placed", &body).0, 413);
    for n in 0..256 {
        assert!(control.reserve_run(&format!("queued-{n}"), "r1"));
    }
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 409);
    assert!(control.take_requested().is_empty());
    assert!(!store.automation_dir("placed-5-box-a-watch").exists());
}

#[cfg(unix)]
#[test]
fn failed_run_record_write_restores_the_original_definition_before_retry() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let control = Arc::new(Control::default());
    let api = api_for(&store, "box-b", &control);
    let id = "placed-5-box-a-watch";
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 202);
    control.take_requested();
    let original = store.load(id).unwrap();
    let mut next: Value = serde_json::from_slice(&placed_body("r2", "box-a", Some("node"))).unwrap();
    next["prompt"] = json!("Second prompt");
    let runs = store.runs_dir(id);
    let saved = dir.path().join("saved-runs");
    std::fs::rename(&runs, &saved).unwrap();
    std::os::unix::fs::symlink(dir.path().join("unavailable"), &runs).unwrap();
    let status = post(&api, "/api/automations/placed", next.to_string().as_bytes()).0;
    std::fs::remove_file(&runs).unwrap();
    std::fs::rename(saved, &runs).unwrap();
    assert_eq!(status, 500);
    let restored = store.load(id).unwrap();
    assert_eq!(restored.file.unwrap().prompt, original.file.unwrap().prompt);
    assert_eq!(restored.sidecar, original.sidecar);
    assert!(control.take_requested().is_empty());
    assert_eq!(store.list_runs(Some(id), None).unwrap().len(), 1);
    assert_eq!(post(&api, "/api/automations/placed", next.to_string().as_bytes()).0, 202);
}

#[test]
fn with_the_switch_off_nothing_is_asked_placed_or_required() {
    // The loop: a node-placed automation runs on its owner, as every automation did before.
    let primary = Arc::new(StandInPrimary { answer: PlaceOutcome::Placed("box-b".into()), asked: Mutex::new(Vec::new()) });
    let (dir, mut scheduler, control, mut machine, store) = host_site(Some(primary.clone()));
    std::fs::write(dir.path().join("config.toml"), "[features]\nautomations_wave2 = false\n").unwrap();
    scheduler.tick(&mut machine, &control, T0 + 10 * MIN).unwrap();
    let report = scheduler.tick(&mut machine, &control, T0 + HOUR + 5 * MIN).unwrap();
    assert!(report.placed.is_empty());
    assert!(primary.asked.lock().unwrap().is_empty(), "the primary was asked with the switch off");
    // The stored answer is kept for when the switch comes back.
    assert_eq!(store.load("watch").unwrap().sidecar.placement, Some(Placement::Node));

    // The API: no question on create, an answer is refused by name, no placed run is taken.
    let other = TempDir::new().unwrap();
    let store = AutomationStore::new(other.path());
    let api = api_for(&store, "box-b", &Arc::new(Control::default()));
    std::fs::remove_file(other.path().join("config.toml")).unwrap();
    let mut body = serde_json::to_value(definition("one")).unwrap();
    assert_eq!(post(&api, "/api/automations", body.to_string().as_bytes()).0, 201);
    body["id"] = json!("two");
    body["sidecar"] = json!({ "placement": "node" });
    let (status, answer) = post(&api, "/api/automations", body.to_string().as_bytes());
    assert_eq!(status, 400);
    assert!(answer["error"].as_str().unwrap_or_default().contains("automations_wave2"), "{answer}");
    assert_eq!(post(&api, "/api/automations/placed", &placed_body("r1", "box-a", Some("node"))).0, 403);
    assert_eq!(store.list().unwrap().len(), 1);
}
