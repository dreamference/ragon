//! AX1 follow-up: the scheduler's Machine::place asks the primary through its node's gate.
//! A stand-in gate scripts the answers; the receiving node is the real `Api` placed route.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use ragon_automations::{
    AutomationCreate, AutomationFile, AutomationKind, AutomationStatus, AutomationStore, Placement, Sidecar,
};
use ragon_automations_sched::api::Api;
use ragon_automations_sched::engine::{Control, Machine, PlaceOutcome};
use ragon_automations_sched::host::HostMachine;
use ragon_automations_sched::placing::{ASK_ROUTE, GateClient, INVENTORY_ROUTE, PrimaryLink};
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: i64 = 1_796_083_200_000;

/// The node's gate as a stand-in: records every post and answers from a script.
struct Gate {
    answer: Mutex<Option<Value>>,
    seen: Mutex<Vec<(String, Value)>>,
}

impl Gate {
    fn saying(answer: Option<Value>) -> Arc<Self> {
        Arc::new(Self { answer: Mutex::new(answer), seen: Mutex::new(Vec::new()) })
    }
}

impl GateClient for Gate {
    fn post(&self, route: &str, body: &Value) -> Option<Value> {
        self.seen.lock().unwrap().push((route.to_string(), body.clone()));
        self.answer.lock().unwrap().clone()
    }
}

fn file(cwds: Vec<String>) -> AutomationFile {
    AutomationFile::new(
        AutomationCreate {
            id: Some("watch".into()),
            kind: AutomationKind::Cron,
            name: "watch".into(),
            prompt: "Check the build.".into(),
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=HOURLY;INTERVAL=1".into(),
            cwds,
            model: Some("m".into()),
            reasoning_effort: None,
            target_thread_id: None,
            destination: None,
            extra: BTreeMap::new(),
        },
        T0,
    )
    .unwrap()
}

fn sidecar() -> Sidecar {
    Sidecar { placement: Some(Placement::Node), node: Some("box-a".into()), ..Sidecar::default() }
}

fn link(gate: &Arc<Gate>) -> PrimaryLink {
    PrimaryLink::new(gate.clone(), "alice", "box-a")
}

fn place(answer: Option<Value>) -> PlaceOutcome {
    let gate = Gate::saying(answer);
    link(&gate).place(&file(vec!["repo-1".into()]), &sidecar(), "run-1")
}

#[test]
fn the_primarys_clear_words_are_the_only_ways_to_run_or_skip() {
    assert_eq!(place(Some(json!({ "outcome": "local" }))), PlaceOutcome::Local);
    assert_eq!(place(Some(json!({ "outcome": "placed", "node": "box-b" }))), PlaceOutcome::Placed("box-b".into()));
    assert_eq!(
        place(Some(json!({ "outcome": "refused", "reason": "no node holds the repository" }))),
        PlaceOutcome::Refused("no node holds the repository".into())
    );
}

#[test]
fn every_doubt_is_unreachable_and_never_local() {
    for answer in [
        None,
        Some(json!({})),
        Some(json!({ "outcome": "unreachable" })),
        Some(json!({ "outcome": "LOCAL" })),
        Some(json!({ "outcome": "placed" })),
        Some(json!({ "outcome": "placed", "node": "" })),
        Some(json!({ "outcome": "refused" })),
        Some(json!({ "outcome": "refused", "reason": "" })),
        Some(json!({ "outcome": 3 })),
        Some(json!("local")),
        Some(json!({ "local": true, "node": "box-a" })),
    ] {
        assert_eq!(place(answer.clone()), PlaceOutcome::Unreachable, "{answer:?}");
    }
}

#[test]
fn a_refusal_reason_is_cut_to_a_sane_length() {
    let long = "x".repeat(5000);
    let PlaceOutcome::Refused(reason) = place(Some(json!({ "outcome": "refused", "reason": long }))) else { panic!() };
    assert_eq!(reason.len(), 200);
}

#[test]
fn the_request_names_the_account_the_run_and_the_folders_it_needs() {
    let gate = Gate::saying(Some(json!({ "outcome": "local" })));
    link(&gate).place(&file(vec!["repo-1".into(), "repo-2".into()]), &sidecar(), "run-9");
    let seen = gate.seen.lock().unwrap();
    let (route, request) = &seen[0];
    assert_eq!(route, ASK_ROUTE);
    assert_eq!(request["account"], "alice");
    assert_eq!(request["automation"], "watch");
    assert_eq!(request["run"], "run-9");
    assert_eq!(request["repos"], json!(["repo-1", "repo-2"]));
    assert_eq!(request["model"], "m");
    assert_eq!(request["payload"]["from"], "box-a");
    assert_eq!(request["payload"]["run_id"], "run-9");
}

#[test]
fn the_payload_is_what_the_receiving_nodes_placed_route_accepts() {
    let gate = Gate::saying(Some(json!({ "outcome": "local" })));
    link(&gate).place(&file(vec![]), &sidecar(), "run-9");
    let payload = gate.seen.lock().unwrap()[0].1["payload"].clone();
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let api = Api::new(store, "box-b", Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false));
    api.allow_placed_runs(true);
    let response = api.handle("POST", "/api/automations/placed", &HashMap::new(), &serde_json::to_vec(&payload).unwrap(), T0).unwrap();
    assert_eq!(response.status, 202, "{}", response.body);
}

#[test]
fn a_node_with_no_link_stays_standalone_and_a_node_with_a_dead_link_never_runs_unchecked() {
    let dir = TempDir::new().unwrap();
    let plain = HostMachine::new(dir.path(), dir.path());
    assert_eq!(plain.place(&file(vec![]), &sidecar(), "run-1"), PlaceOutcome::Local);
    let down = HostMachine::new(dir.path(), dir.path()).with_primary_link(link(&Gate::saying(None)));
    assert_eq!(down.place(&file(vec![]), &sidecar(), "run-1"), PlaceOutcome::Unreachable);
}

#[test]
fn the_inventory_goes_to_the_gate_and_only_an_ok_counts() {
    let gate = Gate::saying(Some(json!({ "ok": true })));
    assert!(link(&gate).report_inventory(&["repo-1".to_string()]));
    assert_eq!(gate.seen.lock().unwrap()[0], (INVENTORY_ROUTE.to_string(), json!({ "repos": ["repo-1"] })));
    for answer in [None, Some(json!({ "ok": false })), Some(json!({}))] {
        assert!(!link(&Gate::saying(answer)).report_inventory(&[]));
    }
}
