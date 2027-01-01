//! The `/api/automations` handlers against the store (§4.1).

#[cfg(unix)]
mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ragon_automations::{AutomationStore, RunRecord};
use ragon_automations_sched::api::{PairedOwners, indexed_automation};
use ragon_automations_sched::engine::Control;
use ragon_automations_sched::{Api, ApiResponse};
use serde_json::{Value, json};
use tempfile::TempDir;

const NOW: i64 = 1_796_083_200_000;

struct Rig {
    _dir: TempDir,
    store: AutomationStore,
    api: Api,
    control: Arc<Control>,
    woken: Arc<AtomicUsize>,
    airgapped: Arc<AtomicBool>,
}

fn rig() -> Rig {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    rig_with_home(dir, &home)
}

fn rig_with_home(dir: TempDir, home: &std::path::Path) -> Rig {
    let store = AutomationStore::new(home);
    let control = Arc::new(Control::default());
    let woken = Arc::new(AtomicUsize::new(0));
    let airgapped = Arc::new(AtomicBool::new(false));
    let (w, a) = (woken.clone(), airgapped.clone());
    let api = Api::new(store.clone(), "box-a", control.clone(), Arc::new(move || {
        w.fetch_add(1, Ordering::SeqCst);
    }), Arc::new(move || a.load(Ordering::SeqCst)));
    Rig { _dir: dir, store, api, control, woken, airgapped }
}

fn call(rig: &Rig, method: &str, path: &str, query: &[(&str, &str)], body: Value) -> ApiResponse {
    let query: HashMap<String, String> = query.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect();
    let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    rig.api.handle(method, path, &query, &bytes, NOW).expect("an automations route")
}

fn standalone(id: &str) -> Value {
    json!({
        "id": id, "kind": "cron", "name": id, "prompt": "Check.", "status": "ACTIVE",
        "rrule": "RRULE:FREQ=HOURLY;INTERVAL=1", "cwds": [], "model": null,
        "reasoning_effort": null, "target_thread_id": null, "destination": null
    })
}

#[test]
fn other_paths_are_not_ours() {
    let rig = rig();
    assert!(rig.api.handle("GET", "/api/night/status", &HashMap::new(), b"", NOW).is_none());
    assert!(rig.api.handle("GET", "/api/automationsx", &HashMap::new(), b"", NOW).is_none());
}

#[test]
fn create_list_patch_delete_round_trip() {
    let rig = rig();
    let created = call(&rig, "POST", "/api/automations", &[], standalone("daily-check"));
    assert_eq!(created.status, 201, "{:?}", created.body);
    assert_eq!(created.body["automation"]["sidecar"]["node"], "box-a", "owned by the machine it was created on");
    assert_eq!(rig.woken.load(Ordering::SeqCst), 1);

    let listed = call(&rig, "GET", "/api/automations", &[], Value::Null);
    assert_eq!(listed.status, 200);
    assert_eq!(listed.body["automations"].as_array().unwrap().len(), 1);
    assert_eq!(listed.body["automations"][0]["foreign"], false);

    let patched = call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"name": "Renamed", "status": "PAUSED", "sidecar": {"notify": "always"}}));
    assert_eq!(patched.status, 200, "{:?}", patched.body);
    assert_eq!(patched.body["automation"]["file"]["name"], "Renamed");
    assert_eq!(patched.body["automation"]["file"]["status"], "PAUSED");
    assert_eq!(patched.body["automation"]["sidecar"]["notify"], "always");
    assert_eq!(patched.body["automation"]["sidecar"]["node"], "box-a", "a patch of one key keeps the rest");
    assert_eq!(call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"max_minutes": 500}})).status, 400, "a limit of the sidecar holds on a patch too");

    let deleted = call(&rig, "DELETE", "/api/automations/daily-check", &[], Value::Null);
    assert_eq!(deleted.status, 200);
    assert_eq!(call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"name": "x"})).status, 404);
    assert!(rig.store.list().unwrap().is_empty());
}

#[test]
fn a_patch_with_null_clears_the_model_and_one_without_keeps_it() {
    let rig = rig();
    let mut body = standalone("daily-check");
    body["model"] = json!("custom/local-model");
    body["reasoning_effort"] = json!("high");
    assert_eq!(call(&rig, "POST", "/api/automations", &[], body).status, 201);
    let patch = |body: Value| {
        let patched = call(&rig, "PATCH", "/api/automations/daily-check", &[], body);
        assert_eq!(patched.status, 200, "{:?}", patched.body);
        patched.body["automation"]["file"].clone()
    };
    let kept = patch(json!({"name": "Renamed"}));
    assert_eq!((&kept["model"], &kept["reasoning_effort"]), (&json!("custom/local-model"), &json!("high")));
    let cleared = patch(json!({"model": null}));
    assert_eq!((&cleared["model"], &cleared["reasoning_effort"]), (&Value::Null, &json!("high")), "null clears the model alone (#1264)");
    assert_eq!(patch(json!({"reasoning_effort": null}))["reasoning_effort"], Value::Null);
}

#[test]
fn bad_input_is_400() {
    let rig = rig();
    assert_eq!(call(&rig, "POST", "/api/automations", &[], json!({"nonsense": true})).status, 400);
    let mut bad = standalone("x");
    bad["rrule"] = json!("not a rule");
    assert_eq!(call(&rig, "POST", "/api/automations", &[], bad).status, 400);
    let mut long = standalone("y");
    long["prompt"] = json!("a".repeat(32_001));
    assert_eq!(call(&rig, "POST", "/api/automations", &[], long).status, 400);
    let mut many = standalone("z");
    many["cwds"] = json!((0..11).map(|n| format!("/p{n}")).collect::<Vec<_>>());
    assert_eq!(call(&rig, "POST", "/api/automations", &[], many).status, 400);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("runs")).status, 400);
}

#[test]
fn the_active_limit_is_enforced_per_kind() {
    let rig = rig();
    for n in 0..50 {
        assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone(&format!("a{n}"))).status, 201);
    }
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("one-too-many")).status, 409);
    let mut paused = standalone("paused-ok");
    paused["status"] = json!("PAUSED");
    assert_eq!(call(&rig, "POST", "/api/automations", &[], paused).status, 201);
    assert_eq!(call(&rig, "PATCH", "/api/automations/paused-ok", &[], json!({"status": "ACTIVE"})).status, 409);
}

#[test]
fn a_foreign_automation_is_shown_and_not_edited() {
    let rig = rig();
    let mut body = standalone("theirs");
    body["sidecar"] = json!({"node": "box-b"});
    assert_eq!(call(&rig, "POST", "/api/automations", &[], body).status, 201);
    let listed = call(&rig, "GET", "/api/automations", &[], Value::Null);
    assert_eq!(listed.body["automations"][0]["foreign"], true);
    assert_eq!(listed.body["automations"][0]["owner"], "box-b");
    for (method, path) in [("PATCH", "/api/automations/theirs"), ("DELETE", "/api/automations/theirs"), ("POST", "/api/automations/theirs/run")] {
        let refused = call(&rig, method, path, &[], json!({"name": "x"}));
        assert_eq!(refused.status, 409, "{method} {path}");
        assert_eq!(refused.body["error"], "owned by box-b");
    }
}

/// The owner and the settings are in the sidecar: unread, nothing is changed or moved.
#[test]
fn an_unreadable_sidecar_refuses_a_patch_and_a_delete_and_keeps_both_files() {
    let rig = rig();
    call(&rig, "POST", "/api/automations", &[], standalone("daily-check"));
    let (file, sidecar) = (rig.store.automation_toml_path("daily-check"), rig.store.sidecar_toml_path("daily-check"));
    std::fs::write(&sidecar, "node = \"box-b\"\nmax_minutes = 45\nnotify = \"always\n").unwrap();
    let before = [std::fs::read(&file).unwrap(), std::fs::read(&sidecar).unwrap()];

    let listed = call(&rig, "GET", "/api/automations", &[], Value::Null);
    assert_eq!(listed.body["automations"][0]["valid"], json!(false));
    for (method, body) in [
        ("PATCH", json!({"name": "Renamed", "sidecar": {"notify": "findings"}})),
        ("PATCH", json!({"status": "PAUSED"})),
        ("DELETE", Value::Null),
    ] {
        let refused = call(&rig, method, "/api/automations/daily-check", &[], body);
        assert_eq!(refused.status, 409, "{method}: {:?}", refused.body);
        assert!(refused.body["error"].as_str().unwrap().contains("ragon.toml"), "{:?}", refused.body);
        assert_eq!([std::fs::read(&file).unwrap(), std::fs::read(&sidecar).unwrap()], before, "{method}");
    }
}

#[test]
fn run_now_queues_a_manual_run_and_wakes_the_loop() {
    let rig = rig();
    call(&rig, "POST", "/api/automations", &[], standalone("daily-check"));
    let accepted = call(&rig, "POST", "/api/automations/daily-check/run", &[], Value::Null);
    assert_eq!(accepted.status, 202);
    assert!(accepted.body["run_id"].as_str().unwrap().starts_with("run-"));
    assert_eq!(rig.woken.load(Ordering::SeqCst), 2);
    assert_eq!(call(&rig, "POST", "/api/automations/daily-check/run", &[], Value::Null).status, 409, "one waiting run at a time");
    assert_eq!(call(&rig, "POST", "/api/automations/nope/run", &[], Value::Null).status, 404);
    drop(rig.control);
}

fn finished(run: &str, automation: &str, at: i64, findings: bool) -> RunRecord {
    let mut record = RunRecord::starting(run, automation, at, at, Some("box-a".to_string()));
    record.state = ragon_automations::RunState::Done;
    record.ended_at_ms = Some(at + 1000);
    record.findings = findings;
    record.final_message = Some("found something".to_string());
    eligible(&record)
}

/// A result that was saved at `/airgapped off`: only such a one goes to a bridge.
fn eligible(record: &RunRecord) -> RunRecord {
    let mut value = serde_json::to_value(record).unwrap();
    value["report_eligible"] = json!(true);
    serde_json::from_value(value).unwrap()
}

#[test]
fn runs_actions_and_reports() {
    let rig = rig();
    call(&rig, "POST", "/api/automations", &[], standalone("daily-check"));
    rig.store.save_run(&finished("run-1", "daily-check", NOW, true)).unwrap();
    rig.store.save_run(&finished("run-2", "daily-check", NOW + 10_000, false)).unwrap();

    let runs = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    assert_eq!(runs.body["runs"].as_array().unwrap().len(), 2);
    let after = call(&rig, "GET", "/api/automations/runs", &[("after", &(NOW + 5_000).to_string())], Value::Null);
    assert_eq!(after.body["runs"].as_array().unwrap().len(), 1);

    let read = call(&rig, "POST", "/api/automations/runs/run-1/read", &[], Value::Null);
    assert_eq!(read.body["run"]["read"], true);
    let unread = call(&rig, "POST", "/api/automations/runs/run-1/read", &[], json!({"value": false}));
    assert_eq!(unread.body["run"]["read"], false);
    assert_eq!(call(&rig, "POST", "/api/automations/runs/run-1/pin", &[], Value::Null).body["run"]["pinned"], true);
    assert_eq!(call(&rig, "POST", "/api/automations/runs/run-1/archive", &[], Value::Null).body["run"]["archived"], true);
    assert_eq!(call(&rig, "POST", "/api/automations/runs/run-9/read", &[], Value::Null).status, 404);
    assert_eq!(call(&rig, "POST", "/api/automations/runs/run-1/apply", &[], Value::Null).status, 409);

    // The bridge switch is off by default: nothing is reported until it is set (AU-2).
    assert!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().is_empty());
    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"bridge": true}}));

    // Default notify = findings: only run-1.
    let reports = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    let names: Vec<&str> = reports.body["reports"].as_array().unwrap().iter().map(|item| item["run_id"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["run-1"]);
    let latest = reports.body["latest"].as_i64().unwrap();
    assert!(call(&rig, "GET", "/api/automations/reports", &[("after", &latest.to_string())], Value::Null).body["reports"].as_array().unwrap().is_empty());

    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"bridge": true, "notify": "always"}}));
    assert_eq!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().len(), 2);
    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"bridge": true, "notify": "never"}}));
    assert!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().is_empty());

    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"bridge": true, "notify": "always"}}));
    rig.airgapped.store(true, Ordering::SeqCst);
    let silent = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert!(silent.body["reports"].as_array().unwrap().is_empty(), "no notifications at /airgapped on");
    assert_eq!(silent.body["airgapped"], true);
}

#[test]
fn report_text_carries_name_project_summary_and_link_within_the_char_cap() {
    let rig = rig();
    let mut app_auto = standalone("audit-deps");
    app_auto["name"] = json!("Audit dependencies");
    app_auto["cwds"] = json!(["/work/app", "/work/lib"]);
    app_auto["sidecar"] = json!({ "bridge": true });
    assert_eq!(call(&rig, "POST", "/api/automations", &[], app_auto).status, 201);

    let mut night_auto = standalone("night-shift");
    night_auto["sidecar"] = json!({ "kind": "night", "role": "window", "window_end": "07:00" });
    assert_eq!(call(&rig, "POST", "/api/automations", &[], night_auto).status, 201);
    rig.store.save_run(&finished("run-night", "night-shift", NOW + 500, true)).unwrap();

    let mut foreign_auto = standalone("foreign-check");
    foreign_auto["sidecar"] = json!({ "node": "box-b" });
    assert_eq!(call(&rig, "POST", "/api/automations", &[], foreign_auto).status, 201);
    let mut foreign_node_run = finished("run-foreign-node", "foreign-check", NOW + 600, true);
    foreign_node_run.ended_at_ms = Some(NOW + 15_000);
    rig.store.save_run(&foreign_node_run).unwrap();

    let mut foreign_machine_run = finished("run-foreign-machine", "audit-deps", NOW + 700, true);
    foreign_machine_run.machine = Some("box-b".to_string());
    foreign_machine_run.ended_at_ms = Some(NOW + 20_000);
    rig.store.save_run(&foreign_machine_run).unwrap();

    // Reports to a bridge follow the order in which the results were saved, whatever ended first.
    let mut slow = finished("run-slow", "audit-deps", NOW, true);
    slow.ended_at_ms = Some(NOW + 9_000);
    slow.final_message = Some("\n  Two vulnerable crates found  \n\nDetails follow".to_string());
    slow.diff_stat = Some(" src/a.rs | 2 +-\n 3 files changed, 10 insertions(+), 1 deletion(-)".to_string());
    rig.store.save_run(&slow).unwrap();

    let mut huge = finished("run-fast", "audit-deps", NOW + 2_000, true);
    huge.ended_at_ms = Some(NOW + 3_000);
    huge.final_message = Some("x".repeat(5_000));
    rig.store.save_run(&huge).unwrap();

    let res = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(res.status, 200);
    let items = res.body["reports"].as_array().unwrap();
    assert_eq!(items.len(), 2, "night kind and foreign runs are excluded from /api/automations/reports");
    assert_eq!(items[0]["run_id"], "run-slow");
    assert_eq!(items[1]["run_id"], "run-fast");
    assert_eq!(res.body["latest"], items[1]["cursor"]);

    // A bridge gets counts and the title, never the run's message (AU-2).
    assert_eq!(items[1]["text"], "**Audit dependencies** (app, lib)\nDone, findings\nragon://automations/run-fast");
    assert!(items[1].get("final_message").is_none() && items[1].get("error").is_none());

    assert_eq!(items[0]["project"], "app, lib");
    assert_eq!(items[0]["summary"], "Done, 3 files changed, findings");
    assert_eq!(items[0]["link"], "ragon://automations/run-slow");
    assert_eq!(items[0]["stamp_ms"], NOW + 9_000);
    assert_eq!(
        items[0]["text"],
        "**Audit dependencies** (app, lib)\nDone, 3 files changed, findings\nragon://automations/run-slow"
    );
}

struct StubPeers {
    views: Vec<Value>,
    dispatched: Mutex<Vec<(String, String, String)>>,
}

impl StubPeers {
    fn new(views: Vec<Value>) -> Self {
        Self { views, dispatched: Mutex::new(Vec::new()) }
    }
}

impl PairedOwners for StubPeers {
    fn views(&self, _unavailable: Option<&mut Vec<String>>) -> Result<Vec<Value>, ApiResponse> {
        Ok(self.views.clone())
    }

    fn dispatch(&self, owner: &str, method: &str, path: &str, _body: &[u8]) -> ApiResponse {
        self.dispatched.lock().unwrap().push((owner.to_string(), method.to_string(), path.to_string()));
        if owner != "box-b" {
            return ApiResponse { status: 403, body: json!({ "error": "owner is not paired" }) };
        }
        ApiResponse { status: 202, body: json!({ "accepted": true, "run_id": "run-peer-1" }) }
    }
}

fn call_primary(rig: &Rig, peers: &dyn PairedOwners, method: &str, path: &str, body: Value) -> ApiResponse {
    let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    rig.api.handle_primary(peers, method, path, &HashMap::new(), &bytes, NOW).expect("an automations route")
}

#[test]
fn primary_index_rejects_non_string_nodes_and_accepts_legacy_records() {
    let rig = rig();
    for node in [json!(123), json!(false), json!([]), json!({})] {
        let peers = StubPeers::new(vec![json!({
            "id": "peer-job", "owner": "box-b", "sidecar": {"node": node},
        })]);
        let index = call_primary(&rig, &peers, "GET", "/api/automations/index", Value::Null);
        assert_eq!(index.status, 200);
        let err = indexed_automation(&index.body, "peer-job").unwrap_err();
        assert_eq!(err.status, 409);
        assert_eq!(err.body["error"], "automation ownership is ambiguous");
        for path in [
            "/api/automations/peer-job/run",
            "/api/automations/owners/box-b/entries/peer-job/run",
        ] {
            let res = call_primary(&rig, &peers, "POST", path, json!({}));
            assert_eq!(res.status, 409, "{path}: {:?}", res.body);
            assert_eq!(res.body["error"], "automation ownership is ambiguous");
        }
        assert!(peers.dispatched.lock().unwrap().is_empty());
    }

    for sidecar in [json!({"node": "box-a"}), json!({"node": null}), json!({})] {
        let index = json!({"automations": [{"id": "local", "owner": "box-a", "sidecar": sidecar}]});
        assert_eq!(indexed_automation(&index, "local").unwrap().0, "box-a");
    }
}

#[test]
fn primary_adapter_validates_local_mutations_patch_owner_and_owners_id() {
    let rig = rig();

    // Unscoped PATCH rejects foreign or empty/null sidecar node claims before mutating state.
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("local-only")).status, 201);
    let woken_after_create = rig.woken.load(Ordering::SeqCst);
    for (bad_node, expected_status) in [
        (json!("box-b"), 409),
        (json!(""), 400),
        (Value::Null, 400),
    ] {
        let body = json!({ "name": "Mutated", "sidecar": { "node": bad_node } });
        assert_eq!(call(&rig, "PATCH", "/api/automations/local-only", &[], body.clone()).status, expected_status);
        let empty_peers = StubPeers::new(Vec::new());
        assert_eq!(call_primary(&rig, &empty_peers, "PATCH", "/api/automations/local-only", body).status, expected_status);
    }
    let unchanged = rig.store.load("local-only").unwrap();
    assert_eq!(unchanged.file.unwrap().name, "local-only");
    assert_eq!(unchanged.sidecar.node.as_deref(), Some("box-a"));
    assert_eq!(rig.woken.load(Ordering::SeqCst), woken_after_create);

    // Primary-local ID mutations check index collisions and foreign ownership before mutating state.
    let colliding_peers = StubPeers::new(vec![
        json!({ "id": "local-only", "owner": "box-b", "foreign": true }),
        json!({ "id": "peer-only", "owner": "box-b", "foreign": true }),
    ]);
    for (method, path, body) in [
        ("PATCH", "/api/automations/local-only", json!({ "status": "PAUSED" })),
        ("DELETE", "/api/automations/local-only", Value::Null),
        ("POST", "/api/automations/local-only/run", json!({})),
    ] {
        let res = call_primary(&rig, &colliding_peers, method, path, body);
        assert_eq!(res.status, 409, "{method} {path}: {:?}", res.body);
        assert_eq!(res.body["error"], "automation ownership is ambiguous");
    }
    for (method, path, body) in [
        ("PATCH", "/api/automations/peer-only", json!({ "status": "PAUSED" })),
        ("DELETE", "/api/automations/peer-only", Value::Null),
        ("POST", "/api/automations/peer-only/run", json!({})),
    ] {
        let res = call_primary(&rig, &colliding_peers, method, path, body);
        assert_eq!(res.status, 409, "{method} {path}: {:?}", res.body);
        assert_eq!(res.body["error"], "owned by box-b");
    }
    assert!(colliding_peers.dispatched.lock().unwrap().is_empty());
    assert_eq!(rig.store.load("local-only").unwrap().file.unwrap().status.as_str(), "ACTIVE");
    assert_eq!(rig.woken.load(Ordering::SeqCst), woken_after_create);

    // Valid automation ID `owners` keeps its primary-local run/patch/delete routes alongside `/owners/<peer>/...`.
    let clean_peers = StubPeers::new(vec![json!({ "id": "peer-owners-task", "owner": "box-b", "foreign": true })]);
    assert_eq!(call_primary(&rig, &clean_peers, "POST", "/api/automations", standalone("owners")).status, 201);
    assert_eq!(
        call_primary(&rig, &clean_peers, "PATCH", "/api/automations/owners", json!({ "name": "Owners check" })).status,
        200
    );
    let local_run = call_primary(&rig, &clean_peers, "POST", "/api/automations/owners/run", json!({}));
    assert_eq!(local_run.status, 202, "{:?}", local_run.body);
    assert_eq!(local_run.body["accepted"], true);
    assert!(local_run.body["run_id"].as_str().unwrap().starts_with("run-"));

    let peer_run = call_primary(
        &rig,
        &clean_peers,
        "POST",
        "/api/automations/owners/box-b/entries/peer-owners-task/run",
        json!({}),
    );
    assert_eq!(peer_run.status, 202);
    assert_eq!(
        *clean_peers.dispatched.lock().unwrap(),
        vec![("box-b".to_string(), "POST".to_string(), "/api/automations/peer-owners-task/run".to_string())]
    );
    assert_eq!(call_primary(&rig, &clean_peers, "POST", "/api/automations/owners/other", json!({})).status, 404);
    assert_eq!(call_primary(&rig, &clean_peers, "DELETE", "/api/automations/owners", Value::Null).status, 200);
    assert!(rig.store.load("owners").is_err());
}

/// A repository that keeps line endings as written: Git for Windows turns them into CRLF by default.
fn init_repo(dir: &std::path::Path) {
    git_cmd(dir, &["init", "-q"]);
    git_cmd(dir, &["config", "core.autocrlf", "false"]);
}

fn git_cmd(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=Ragon", "-c", "user.email=ragon@localhost", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn apply_diff_and_discard_with_snapshot() {
    let rig = rig();
    let work = TempDir::new().unwrap();
    let repo = work.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    std::fs::write(repo.join("lib.rs"), "pub fn answer() -> i32 { 41 }\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "initial"]);

    let mut auto = standalone("fix-answer");
    auto["cwds"] = json!([repo.to_string_lossy()]);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], auto).status, 201);

    let wt = rig._dir.path().join("session-worktrees").join("run-42");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    let branch = "automation/fix-answer/run-42";
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
    // Uncommitted tracked edit + untracked file in the run's worktree (§4.4 step 7: nothing committed).
    std::fs::write(wt.join("lib.rs"), "pub fn answer() -> i32 { 42 }\n").unwrap();
    std::fs::write(wt.join("notes.txt"), "added note\n").unwrap();

    let mut rec = finished("run-42", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch.to_string());
    rec.diff_stat = Some("1 file changed, 1 insertion(+), 1 deletion(-)\n1 untracked file(s)".to_string());
    rig.store.save_run(&rec).unwrap();

    // Diff route shows both tracked and untracked changes.
    let diff_res = call(&rig, "GET", "/api/automations/runs/run-42/diff", &[], Value::Null);
    assert_eq!(diff_res.status, 200);
    let diff_str = diff_res.body["diff"].as_str().unwrap();
    assert!(diff_str.contains("+pub fn answer() -> i32 { 42 }"), "{diff_str}");
    assert!(diff_str.contains("+added note"), "{diff_str}");

    // Refuses an unrelated directory on apply.
    let other = work.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    init_repo(&other);
    assert_eq!(
        call(&rig, "POST", "/api/automations/runs/run-42/apply", &[], json!({ "cwd": other.to_string_lossy() })).status,
        403
    );

    // Conflict in target checkout leaves files untouched.
    std::fs::write(repo.join("lib.rs"), "pub fn answer() -> i32 { 99 }\n").unwrap();
    let conflict = call(&rig, "POST", "/api/automations/runs/run-42/apply", &[], Value::Null);
    assert_eq!(conflict.status, 409, "{:?}", conflict.body);
    assert_eq!(std::fs::read_to_string(repo.join("lib.rs")).unwrap(), "pub fn answer() -> i32 { 99 }\n");
    assert!(!repo.join("notes.txt").exists());

    // Clean checkout applies uncommitted changes cleanly without committing.
    git_cmd(&repo, &["checkout", "--", "lib.rs"]);
    let applied = call(&rig, "POST", "/api/automations/runs/run-42/apply", &[], Value::Null);
    assert_eq!(applied.status, 200, "{:?}", applied.body);
    assert_eq!(applied.body["applied"], true);
    assert_eq!(std::fs::read_to_string(repo.join("lib.rs")).unwrap(), "pub fn answer() -> i32 { 42 }\n");
    assert_eq!(std::fs::read_to_string(repo.join("notes.txt")).unwrap(), "added note\n");
    assert_eq!(git_cmd(&repo, &["rev-list", "--count", "HEAD"]), "1", "nothing committed by apply");

    // Pinned run refuses discard; unpinning allows discard after snapshotting refs/ragon/snapshots/run-42.
    assert_eq!(call(&rig, "POST", "/api/automations/runs/run-42/pin", &[], Value::Null).status, 200);
    let refused_pin = call(&rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
    assert_eq!(refused_pin.status, 409);
    assert!(wt.exists());

    assert_eq!(call(&rig, "POST", "/api/automations/runs/run-42/pin", &[], json!({ "value": false })).status, 200);
    let discarded = call(&rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
    assert_eq!(discarded.status, 200, "{:?}", discarded.body);
    assert_eq!(discarded.body["discarded"], true);
    assert_eq!(discarded.body["snapshot_ref"], "refs/ragon/snapshots/run-42");
    assert!(discarded.body["run"]["worktree"].is_null());
    assert!(discarded.body["run"]["branch"].is_null());
    assert!(!wt.exists(), "worktree removed");
    let branches = git_cmd(&repo, &["branch", "--list", branch]);
    assert!(branches.is_empty(), "branch removed: {branches}");

    // Snapshot ref preserved the uncommitted + untracked work, and diff still renders from snapshot!
    let snap_show = git_cmd(&repo, &["show", "--stat", "refs/ragon/snapshots/run-42"]);
    assert!(snap_show.contains("lib.rs") && snap_show.contains("notes.txt"), "{snap_show}");
    let after_discard_diff = call(&rig, "GET", "/api/automations/runs/run-42/diff", &[], Value::Null);
    assert_eq!(after_discard_diff.status, 200);
    assert!(after_discard_diff.body["diff"].as_str().unwrap().contains("+added note"));
}

/// A repository with one commit, an automation over it, and a run record that the test edits.
fn managed_rig(run: &str) -> (Rig, TempDir, std::path::PathBuf, std::path::PathBuf) {
    managed(rig(), run)
}

fn managed(rig: Rig, run: &str) -> (Rig, TempDir, std::path::PathBuf, std::path::PathBuf) {
    let work = TempDir::new().unwrap();
    let repo = work.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    std::fs::write(repo.join("lib.rs"), "one\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "initial"]);
    let mut auto = standalone("fix-answer");
    auto["cwds"] = json!([repo.to_string_lossy()]);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], auto).status, 201);
    let wt = rig.store.codex_home().join("session-worktrees").join(run);
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    (rig, work, repo, wt)
}

fn run_calls(rig: &Rig, run: &str) -> [(String, u16); 3] {
    let base = format!("/api/automations/runs/{run}");
    [
        ("diff".to_string(), call(rig, "GET", &format!("{base}/diff"), &[], Value::Null).status),
        ("apply".to_string(), call(rig, "POST", &format!("{base}/apply"), &[], Value::Null).status),
        ("discard".to_string(), call(rig, "POST", &format!("{base}/discard"), &[], Value::Null).status),
    ]
}

#[test]
fn moved_source_repo_preserves_worktree_result_actions() {
    for action in ["diff", "apply", "discard"] {
        let run = "run-moved";
        let (rig, work, repo, wt) = managed_rig(run);
        let branch = "automation/fix-answer/run-moved";
        git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
        std::fs::write(wt.join("lib.rs"), "changed after run
").unwrap();
        std::fs::write(wt.join("notes.txt"), "untracked changes
").unwrap();
        let other_wt = work.path().join("unrelated");
        git_cmd(&repo, &["worktree", "add", "-q", other_wt.to_str().unwrap(), "-b", "unrelated", "HEAD"]);
        let other_gitfile = std::fs::read(other_wt.join(".git")).unwrap();

        let mut record = finished(run, "fix-answer", NOW, true);
        record.worktree = Some(wt.to_str().unwrap().to_string());
        record.branch = Some(branch.to_string());
        rig.store.save_run(&record).unwrap();

        let moved = work.path().join("moved source");
        std::fs::rename(&repo, &moved).unwrap();
        let patch = call(&rig, "PATCH", "/api/automations/fix-answer", &[], json!({"cwds": [moved]}));
        assert_eq!(patch.status, 200, "{:?}", patch.body);

        let method = if action == "diff" { "GET" } else { "POST" };
        let response = call(&rig, method, &format!("/api/automations/runs/{run}/{action}"), &[], Value::Null);
        assert_eq!(response.status, 200, "{action}: {:?}", response.body);
        match action {
            "diff" => {
                let diff = response.body["diff"].as_str().unwrap();
                assert!(diff.contains("+changed after run") && diff.contains("+untracked changes"), "{diff}");
            }
            "apply" => {
                assert_eq!(std::fs::read_to_string(moved.join("lib.rs")).unwrap(), "changed after run
");
                assert_eq!(std::fs::read_to_string(moved.join("notes.txt")).unwrap(), "untracked changes
");
            }
            "discard" => {
                assert!(!wt.exists());
                let snapshot = "refs/ragon/snapshots/run-moved";
                assert_eq!(git_cmd(&moved, &["show", &format!("{snapshot}:notes.txt")]), "untracked changes");
                assert!(git_cmd(&moved, &["branch", "--list", branch]).is_empty());
            }
            _ => unreachable!(),
        }
        assert_eq!(std::fs::read(other_wt.join(".git")).unwrap(), other_gitfile);
        assert_eq!(git_cmd(&moved, &["branch", "--list", "unrelated"]).trim(), "+ unrelated");
    }
}

#[test]
fn apply_refuses_an_lfs_path_and_writes_nothing() {
    let rig = rig();
    let work = TempDir::new().unwrap();
    let repo = work.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    std::fs::write(repo.join("lib.rs"), "base\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "initial"]);

    let mut auto = standalone("fix-answer");
    auto["cwds"] = json!([repo.to_string_lossy()]);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], auto).status, 201);

    let wt = rig._dir.path().join("session-worktrees").join("run-42");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    let branch = "automation/fix-answer/run-42";
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
    std::fs::write(wt.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
    std::fs::write(wt.join("data.bin"), "version https://git-lfs.github.com/spec/v1\n").unwrap();

    let mut rec = finished("run-42", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch.to_owned());
    rig.store.save_run(&rec).unwrap();

    let refused = call(&rig, "POST", "/api/automations/runs/run-42/apply", &[], Value::Null);
    assert_eq!(refused.status, 409, "{:?}", refused.body);
    assert!(format!("{:?}", refused.body).contains("data.bin"), "{:?}", refused.body);
    assert!(!repo.join("data.bin").exists());
    assert!(!repo.join(".gitattributes").exists());
    assert!(wt.join("data.bin").exists());
}

#[test]
fn managed_retry_checkout_supports_diff_apply_and_discard() {
    let (rig, _work, repo, wt) = managed_rig("run-42-a2");
    let branch = "automation/fix-answer/run-42-a2";
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
    std::fs::write(wt.join("lib.rs"), "changed on retry\n").unwrap();

    let mut rec = finished("run-42", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch.to_owned());
    rec.attempts = 3;
    rig.store.save_run(&rec).unwrap();
    assert!(run_calls(&rig, "run-42").iter().all(|(_, status)| *status == 409));
    assert!(wt.is_dir());

    rec.attempts = 2;
    rig.store.save_run(&rec).unwrap();
    let diff = call(&rig, "GET", "/api/automations/runs/run-42/diff", &[], Value::Null);
    assert_eq!(diff.status, 200, "bug #5608: Diff must accept the completed retry: {:?}", diff.body);
    assert!(diff.body["diff"].as_str().unwrap().contains("+changed on retry"));

    let applied = call(&rig, "POST", "/api/automations/runs/run-42/apply", &[], Value::Null);
    assert_eq!(applied.status, 200, "{:?}", applied.body);
    assert_eq!(std::fs::read_to_string(repo.join("lib.rs")).unwrap(), "changed on retry\n");

    let discarded = call(&rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
    assert_eq!(discarded.status, 200, "{:?}", discarded.body);
    assert_eq!(discarded.body["discarded"], true);
    assert!(!wt.exists());
    assert!(git_cmd(&repo, &["branch", "--list", branch]).is_empty());
}

/// #5404: a discard removes the worktree of its run only, also when that folder is gone already. A
/// worktree of the user whose folder is elsewhere for now keeps its git data, and with it the commits no
/// branch has.
#[test]
fn discard_keeps_the_git_data_of_a_moved_worktree() {
    for folder_gone in [false, true] {
        let (rig, work, repo, wt) = managed_rig("run-42");
        let branch = "automation/fix-answer/run-42";
        git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
        let (own, away) = (work.path().join("own"), work.path().join("away"));
        git_cmd(&repo, &["worktree", "add", "-q", "--detach", own.to_str().unwrap()]);
        git_cmd(&own, &["commit", "-q", "--allow-empty", "-m", "only here"]);
        let commit = git_cmd(&own, &["rev-parse", "HEAD"]);
        std::fs::rename(&own, &away).unwrap();
        if folder_gone {
            std::fs::remove_dir_all(wt.parent().unwrap()).unwrap();
        }

        let mut rec = finished("run-42", "fix-answer", NOW, true);
        rec.worktree = Some(wt.to_string_lossy().into_owned());
        rec.branch = Some(branch.to_owned());
        rig.store.save_run(&rec).unwrap();
        let discarded = call(&rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
        assert_eq!(discarded.status, 200, "{:?}", discarded.body);

        // The run's own entry is gone, and only that.
        assert!(!wt.exists());
        assert!(git_cmd(&repo, &["branch", "--list", branch]).is_empty());
        let listed = git_cmd(&repo, &["worktree", "list", "--porcelain"]);
        assert!(!listed.contains("run-42"), "{listed}");
        assert!(listed.contains(&commit), "the moved worktree lost its git data: {listed}");
        std::fs::rename(&away, &own).unwrap();
        assert_eq!(git_cmd(&own, &["rev-parse", "HEAD"]), commit);
    }
}

/// A finished run whose worktree folder is gone, with git's entry for it still there.
fn run_without_its_folder() -> (Rig, TempDir, std::path::PathBuf, std::path::PathBuf) {
    let (rig, work, repo, wt) = managed_rig("run-42");
    let branch = "automation/fix-answer/run-42";
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
    let mut rec = finished("run-42", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch.to_owned());
    rig.store.save_run(&rec).unwrap();
    (rig, work, repo, wt)
}

fn assert_discarded(rig: &Rig, repo: &std::path::Path) {
    let discarded = call(rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
    assert_eq!(discarded.status, 200, "{:?}", discarded.body);
    assert!(git_cmd(repo, &["branch", "--list", "automation/fix-answer/run-42"]).is_empty());
    let listed = git_cmd(repo, &["worktree", "list", "--porcelain"]);
    assert!(!listed.contains("run-42"), "{listed}");
}

/// #5404: a locked entry whose folder is gone goes as a locked folder does, with `--force` twice.
#[test]
fn discard_removes_a_locked_entry_whose_folder_is_gone() {
    let (rig, _work, repo, wt) = run_without_its_folder();
    git_cmd(&repo, &["worktree", "lock", wt.to_str().unwrap()]);
    std::fs::remove_dir_all(&wt).unwrap();
    assert_discarded(&rig, &repo);
}

/// #5404: a discard git could not finish keeps the folder on the run, so the next one still removes the entry.
#[cfg(unix)]
#[test]
fn a_discard_that_could_not_remove_the_entry_can_be_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let (rig, _work, repo, wt) = run_without_its_folder();
    std::fs::remove_dir_all(&wt).unwrap();
    let entry = repo.join(".git/worktrees/run-42");
    std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root writes there anyway: nothing to show then.
    if std::fs::write(entry.join("probe"), "").is_ok() {
        return;
    }
    let refused = call(&rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
    std::fs::set_permissions(&entry, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(refused.status, 500, "{:?}", refused.body);
    assert_discarded(&rig, &repo);
}

/// #6685: a discard that could not delete the branch keeps what it saved: the next one does not move that ref.
#[test]
fn a_second_discard_after_a_failed_branch_delete_keeps_the_first_snapshot() {
    let (rig, repo, first) = run_whose_branch_could_not_be_deleted();
    assert_discarded(&rig.0, &repo);
    assert_kept(&repo, &first);
}

/// #6685: the same when the branch has a new commit by then: the snapshot and that commit both keep a ref.
#[test]
fn a_second_discard_keeps_the_first_snapshot_and_a_newer_branch_tip() {
    let (rig, repo, first) = run_whose_branch_could_not_be_deleted();
    let branch = "refs/heads/automation/fix-answer/run-42";
    let newer = git_cmd(&repo, &["commit-tree", "HEAD^{tree}", "-p", branch, "-m", "newer"]).trim().to_string();
    git_cmd(&repo, &["update-ref", branch, &newer]);
    assert_discarded(&rig.0, &repo);
    assert_kept(&repo, &first);
    assert_kept(&repo, &newer);
}

/// A discard of a run with uncommitted files that answered 500 on a locked branch ref, the lock gone
/// since. Answers the rig with its folder, the repository and the snapshot of that first discard.
fn run_whose_branch_could_not_be_deleted() -> ((Rig, TempDir), std::path::PathBuf, String) {
    let (rig, work, repo, wt) = run_without_its_folder();
    std::fs::write(wt.join("lib.rs"), "uncommitted\n").unwrap();
    let lock = repo.join(".git/refs/heads/automation/fix-answer/run-42.lock");
    std::fs::write(&lock, "").unwrap();
    let refused = call(&rig, "POST", "/api/automations/runs/run-42/discard", &[], Value::Null);
    assert_eq!(refused.status, 500, "{:?}", refused.body);
    std::fs::remove_file(&lock).unwrap();
    let first = git_cmd(&repo, &["rev-parse", "refs/ragon/snapshots/run-42"]).trim().to_string();
    assert_eq!(git_cmd(&repo, &["show", &format!("{first}:lib.rs")]).trim(), "uncommitted");
    ((rig, work), repo, first)
}

fn assert_kept(repo: &std::path::Path, commit: &str) {
    let refs = git_cmd(repo, &["for-each-ref", "--contains", commit, "refs/ragon/snapshots"]);
    assert!(!refs.trim().is_empty(), "no ref keeps {commit}");
}

#[test]
fn a_worktree_outside_the_managed_folder_is_refused_by_apply_discard_and_diff() {
    let (rig, work, repo, _) = managed_rig("run-1");
    let wt = work.path().join("elsewhere");
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "automation/fix-answer/run-1", "HEAD"]);
    std::fs::write(wt.join("lib.rs"), "two\n").unwrap();
    let mut rec = finished("run-1", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some("automation/fix-answer/run-1".into());
    rig.store.save_run(&rec).unwrap();
    for (what, status) in run_calls(&rig, "run-1") {
        assert_eq!(status, 409, "{what}");
    }
    assert!(wt.exists(), "nothing removed");
    assert!(!git_cmd(&repo, &["branch", "--list", "automation/fix-answer/run-1"]).is_empty());
    assert_eq!(std::fs::read_to_string(repo.join("lib.rs")).unwrap(), "one\n");
}

/// A link to a folder: a symbolic link, or on Windows a junction, which needs no privilege.
fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    }
}

#[test]
fn a_symlinked_worktree_is_refused() {
    let (rig, work, repo, wt) = managed_rig("run-2");
    let real = work.path().join("real");
    git_cmd(&repo, &["worktree", "add", "-q", real.to_str().unwrap(), "-b", "automation/fix-answer/run-2", "HEAD"]);
    link_dir(&real, &wt);
    let mut rec = finished("run-2", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some("automation/fix-answer/run-2".into());
    rig.store.save_run(&rec).unwrap();
    for (what, status) in run_calls(&rig, "run-2") {
        assert_eq!(status, 409, "{what}");
    }
    assert!(real.exists());
}

#[test]
fn a_foreign_branch_name_is_refused_and_survives() {
    let (rig, _work, repo, _) = managed_rig("run-3");
    git_cmd(&repo, &["branch", "precious"]);
    let mut rec = finished("run-3", "fix-answer", NOW, true);
    rec.branch = Some("precious".into());
    rig.store.save_run(&rec).unwrap();
    for (what, status) in run_calls(&rig, "run-3") {
        assert_eq!(status, 409, "{what}");
    }
    assert!(!git_cmd(&repo, &["branch", "--list", "precious"]).is_empty());
}

/// A finished run whose worktree has `staged only` in the index and `on_disk` in the file.
fn staged_run(run: &str, on_disk: &str) -> (Rig, TempDir, std::path::PathBuf, std::path::PathBuf) {
    let (rig, work, repo, wt) = managed_rig(run);
    let branch = format!("automation/fix-answer/{run}");
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", &branch, "HEAD"]);
    std::fs::write(wt.join("lib.rs"), "staged only\n").unwrap();
    git_cmd(&wt, &["add", "lib.rs"]);
    std::fs::write(wt.join("lib.rs"), on_disk).unwrap();
    let mut rec = finished(run, "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch);
    rig.store.save_run(&rec).unwrap();
    (rig, work, repo, wt)
}

#[cfg(any(unix, windows))]
#[test]
fn discard_retries_after_worktree_removal_fails() {
    let (rig, _work, repo, wt) = staged_run("run-retry", "edited before discard\n");
    let blocked = wt.join("blocked");
    std::fs::create_dir(&blocked).unwrap();
    let file = blocked.join("held.txt");
    std::fs::write(&file, "held edit\n").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o500)).unwrap();
    }
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(3).open(file).unwrap()
    };

    let discard = || call(&rig, "POST", "/api/automations/runs/run-retry/discard", &[], Value::Null);
    let first = discard();
    #[cfg(unix)]
    std::fs::set_permissions(&blocked, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    #[cfg(windows)]
    drop(held);

    assert_eq!(first.status, 500, "{:?}", first.body);
    assert_eq!(first.body["error"], "could not remove the run's worktree");
    assert!(wt.is_dir());
    let branch = "automation/fix-answer/run-retry";
    assert!(
        git_cmd(&repo, &["worktree", "list", "--porcelain"]).contains(&format!("branch refs/heads/{branch}")),
        "a failed removal must leave the worktree registered"
    );
    let snapshot = "refs/ragon/snapshots/run-retry";
    let saved = git_cmd(&repo, &["rev-parse", snapshot]);
    assert_eq!(git_cmd(&repo, &["show", &format!("{saved}:lib.rs")]), "edited before discard");
    assert_eq!(git_cmd(&repo, &["show", &format!("{saved}:blocked/held.txt")]), "held edit");
    let retry = discard();
    assert_eq!(retry.status, 200, "{:?}", retry.body);
    assert_eq!(retry.body["discarded"], true);
    assert!(!wt.exists());
    assert!(git_cmd(&repo, &["branch", "--list", branch]).is_empty());
    assert_eq!(git_cmd(&repo, &["rev-parse", snapshot]), saved);
}

#[test]
fn discard_keeps_a_staged_version_that_differs_from_the_file_on_disk() {
    for (run, on_disk) in [("run-staged-1", "one\n"), ("run-staged-2", "edited again\n")] {
        let (rig, _work, repo, wt) = staged_run(run, on_disk);
        let out = call(&rig, "POST", &format!("/api/automations/runs/{run}/discard"), &[], Value::Null);
        assert_eq!(out.status, 200, "{:?}", out.body);
        assert_eq!(out.body["discarded"], true);
        assert!(!wt.exists());
        let disk_ref = format!("refs/ragon/snapshots/{run}");
        let staged_ref = format!("{disk_ref}-staged");
        assert_eq!(out.body["snapshot_ref"], disk_ref.as_str());
        assert_eq!(out.body["staged_snapshot_ref"], staged_ref.as_str());
        assert_eq!(git_cmd(&repo, &["show", &format!("{disk_ref}:lib.rs")]), on_disk.trim());
        assert_eq!(git_cmd(&repo, &["show", &format!("{staged_ref}:lib.rs")]), "staged only");
    }
}

// Give the child its own PATH so the stand-in cannot affect parallel tests.
#[cfg(unix)]
fn discard_with_git(test: &str, legacy: bool, path_prefix: &str) {
    use std::process::Command;

    let dir = tempfile::Builder::new()
        .prefix(path_prefix)
        .tempdir()
        .unwrap();
    let shim = dir.path().join("git");
    let log = dir.path().join("git.log");
    common::script(&shim, 0o700, r#"#!/bin/sh
case " $* " in
    *" worktree list --porcelain -z ")
        echo nul >> "$RAGON_TEST_GIT_LOG"
        if [ "$RAGON_TEST_LEGACY_GIT" = 1 ]; then
            printf '%s\n' 'error: unknown switch z' >&2
            exit 129
        fi
        # Generate the NUL form even if the Git running the fixture is old.
        for arg do
            shift
            if [ "$arg" != -z ]; then set -- "$@" "$arg"; fi
        done
        result=$(PATH="$RAGON_TEST_REAL_GIT_PATH" git "$@") || exit "$?"
        printf '%s\n\n' "$result" | tr '\n' '\000'
        exit "$?"
        ;;
    *" worktree list --porcelain ") echo newline >> "$RAGON_TEST_GIT_LOG" ;;
esac
PATH="$RAGON_TEST_REAL_GIT_PATH" exec git "$@"
"#);

    let path = std::env::var_os("PATH").unwrap();
    let shim_path = std::env::join_paths(
        std::iter::once(dir.path().to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("RAGON_TEST_GIT_LOG", &log)
        .env("RAGON_TEST_LEGACY_GIT", if legacy { "1" } else { "0" })
        .env("RAGON_TEST_REAL_GIT_PATH", path)
        .env("PATH", shim_path)
        .env("TMPDIR", dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "child with legacy Git = {legacy}: {}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr),
    );
    let expected = if legacy {
        "nul\nnewline\nnul\nnewline\nnul\nnewline\n"
    } else {
        "nul\nnul\nnul\n"
    };
    assert_eq!(std::fs::read_to_string(log).unwrap(), expected);
}

#[cfg(unix)]
fn assert_discard_with_git() {
    let (rig, _work, repo, wt) = staged_run("run-compat", "on disk\n");
    // Discard must discover the main worktree from Git, even without a configured cwd.
    let patched = call(
        &rig,
        "PATCH",
        "/api/automations/fix-answer",
        &[],
        json!({ "cwds": [] }),
    );
    assert_eq!(patched.status, 200, "{:?}", patched.body);
    let out = call(
        &rig,
        "POST",
        "/api/automations/runs/run-compat/discard",
        &[],
        Value::Null,
    );
    assert_eq!(out.status, 200, "{:?}", out.body);
    assert_eq!(out.body["discarded"], true);
    assert!(!wt.exists());
    assert!(
        git_cmd(
            &repo,
            &["branch", "--list", "automation/fix-answer/run-compat"]
        )
        .is_empty()
    );
    assert_eq!(
        git_cmd(&repo, &["show", "refs/ragon/snapshots/run-compat:lib.rs"]),
        "on disk"
    );
    assert_eq!(
        git_cmd(
            &repo,
            &["show", "refs/ragon/snapshots/run-compat-staged:lib.rs"]
        ),
        "staged only"
    );
}

#[cfg(unix)]
#[test]
fn discard_retries_worktree_list_when_git_refuses_z() {
    if std::env::var_os("RAGON_TEST_GIT_LOG").is_some() {
        assert_discard_with_git();
        return;
    }
    discard_with_git(
        "discard_retries_worktree_list_when_git_refuses_z",
        true,
        "discard-",
    );
}

#[cfg(unix)]
#[test]
fn discard_preserves_spaces_in_both_worktree_list_formats() {
    if std::env::var_os("RAGON_TEST_GIT_LOG").is_some() {
        assert_discard_with_git();
        return;
    }
    for legacy in [false, true] {
        discard_with_git(
            "discard_preserves_spaces_in_both_worktree_list_formats",
            legacy,
            "discard with spaces ",
        );
    }
}

#[test]
fn discard_adds_no_staged_snapshot_when_the_file_on_disk_is_the_staged_one() {
    let (rig, _work, repo, wt) = staged_run("run-staged-3", "staged only\n");
    let out = call(&rig, "POST", "/api/automations/runs/run-staged-3/discard", &[], Value::Null);
    assert_eq!(out.status, 200, "{:?}", out.body);
    assert!(!wt.exists());
    assert!(out.body["staged_snapshot_ref"].is_null());
    assert_eq!(git_cmd(&repo, &["show", "refs/ragon/snapshots/run-staged-3:lib.rs"]), "staged only");
    assert!(git_cmd(&repo, &["for-each-ref", "refs/ragon/snapshots/run-staged-3-staged"]).is_empty());
}

#[test]
fn discard_is_refused_while_the_index_has_an_unresolved_conflict() {
    let (rig, _work, repo, wt) = staged_run("run-staged-4", "staged only\n");
    git_cmd(&wt, &["commit", "-q", "-m", "ours"]);
    std::fs::write(repo.join("lib.rs"), "theirs\n").unwrap();
    git_cmd(&repo, &["commit", "-q", "-am", "theirs"]);
    let theirs = git_cmd(&repo, &["rev-parse", "HEAD"]);
    let merge = std::process::Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["-c", "user.name=Ragon", "-c", "user.email=ragon@localhost", "merge", &theirs])
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge must conflict");
    assert_eq!(git_cmd(&wt, &["diff", "--name-only", "--diff-filter=U"]), "lib.rs");
    let out = call(&rig, "POST", "/api/automations/runs/run-staged-4/discard", &[], Value::Null);
    assert_eq!(out.status, 409, "{:?}", out.body);
    assert!(wt.exists(), "nothing removed");
    assert!(!git_cmd(&repo, &["branch", "--list", "automation/fix-answer/run-staged-4"]).is_empty());
}

/// A finished run in a detached worktree of a project that names the submodule `sub`.
fn run_with_submodule(run: &str) -> (Rig, TempDir, std::path::PathBuf, std::path::PathBuf) {
    let (rig, work, repo, wt) = managed_rig(run);
    let upstream = work.path().join("upstream");
    std::fs::create_dir_all(&upstream).unwrap();
    init_repo(&upstream);
    std::fs::write(upstream.join("sub.rs"), "one\n").unwrap();
    git_cmd(&upstream, &["add", "-A"]);
    git_cmd(&upstream, &["commit", "-q", "-m", "sub"]);
    git_cmd(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", upstream.to_str().unwrap(), "sub"]);
    std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "submodule"]);
    git_cmd(&repo, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap(), "HEAD"]);
    let mut rec = finished(run, "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rig.store.save_run(&rec).unwrap();
    (rig, work, repo, wt)
}

/// Discard answers 409 with the folder's name, and changes nothing.
fn assert_discard_refused(rig: &Rig, run: &str, repo: &std::path::Path, wt: &std::path::Path, folder: &str) {
    let out = call(rig, "POST", &format!("/api/automations/runs/{run}/discard"), &[], Value::Null);
    assert!(wt.exists(), "the worktree is gone: {:?}", out.body);
    assert_eq!(out.status, 409, "{:?}", out.body);
    let said = out.body["error"].as_str().unwrap();
    assert!(said.starts_with(&format!("not discarded: {folder} ")), "{said}");
    assert!(git_cmd(repo, &["for-each-ref", "refs/ragon/snapshots"]).is_empty(), "no snapshot of a refused discard");
    let kept = rig.store.find_run(run).unwrap().worktree;
    assert_eq!(kept.as_deref(), wt.to_str(), "the run keeps its worktree");
}

fn commit_in(dir: &std::path::Path) -> String {
    std::fs::write(dir.join("work.rs"), "work\n").unwrap();
    git_cmd(dir, &["add", "-A"]);
    git_cmd(dir, &["commit", "-q", "-m", "work"]);
    git_cmd(dir, &["rev-parse", "HEAD"])
}

#[test]
fn discard_is_refused_while_a_nested_repository_holds_work() {
    // In a folder git shows, and in one it ignores (which the snapshot leaves out without a word).
    for (run, folder) in [("run-nested-1", "lib"), ("run-nested-2", "build/lib")] {
        let (rig, _work, repo, wt) = run_with_submodule(run);
        let lib = wt.join(folder);
        std::fs::create_dir_all(&lib).unwrap();
        init_repo(&lib);
        let commit = commit_in(&lib);
        std::fs::write(lib.join("draft.rs"), "draft\n").unwrap();
        assert_discard_refused(&rig, run, &repo, &wt, folder);
        assert_eq!(git_cmd(&lib, &["rev-parse", "HEAD"]), commit);
        assert_eq!(std::fs::read_to_string(lib.join("draft.rs")).unwrap(), "draft\n");
    }
}

#[test]
fn discard_is_refused_while_a_nested_repository_has_a_commit_only_a_tag_names() {
    let (rig, work, repo, wt) = run_with_submodule("run-nested-3");
    let upstream = work.path().join("upstream");
    for (folder, bare) in [("build/clone", false), ("build/mirror.git", true)] {
        let clone = wt.join(folder);
        let kind = if bare { "--mirror" } else { "--no-hardlinks" };
        git_cmd(&wt, &["clone", "-q", kind, upstream.to_str().unwrap(), clone.to_str().unwrap()]);
        let commit = git_cmd(&clone, &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "tagged"]);
        git_cmd(&clone, &["tag", "kept", &commit]);
        assert_discard_refused(&rig, "run-nested-3", &repo, &wt, folder);
        assert_eq!(git_cmd(&clone, &["rev-parse", "kept"]), commit);
        std::fs::remove_dir_all(&clone).unwrap();
    }
}

#[test]
fn discard_is_refused_while_an_ignored_bare_repository_without_head_holds_a_commit() {
    let run = "run-damaged-bare";
    let folder = "build/damaged.git";
    let (rig, work, repo, wt) = run_with_submodule(run);
    let bare = wt.join(folder);
    let upstream = work.path().join("upstream");
    git_cmd(&wt, &["clone", "-q", "--bare", "--no-hardlinks", upstream.to_str().unwrap(), folder]);
    let commit = git_cmd(&bare, &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "recoverable"]);
    git_cmd(&bare, &["branch", "recoverable", &commit]);
    assert_eq!(git_cmd(&wt, &["check-ignore", folder]), folder);
    std::fs::remove_file(bare.join("HEAD")).unwrap();

    assert_discard_refused(&rig, run, &repo, &wt, folder);
    assert_eq!(
        std::fs::read_to_string(bare.join("refs/heads/recoverable")).unwrap().trim(),
        commit,
    );
}

/// A disk that ignores case may list a repository's own names in any case; `HEAD` is found as `Head` there.
fn assert_discard_refused_with_markers(run: &str, renames: &[(&str, &str)], without_head: bool) {
    let folder = "build/mirror.git";
    let (rig, work, repo, wt) = run_with_submodule(run);
    let bare = wt.join(folder);
    let upstream = work.path().join("upstream");
    git_cmd(&wt, &["clone", "-q", "--bare", "--no-hardlinks", upstream.to_str().unwrap(), folder]);
    let commit = git_cmd(&bare, &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "recoverable"]);
    git_cmd(&bare, &["branch", "recoverable", &commit]);
    git_cmd(&bare, &["repack", "-a", "-d", "-q"]);
    assert_eq!(git_cmd(&wt, &["check-ignore", folder]), folder);
    let head = std::fs::read(bare.join("HEAD")).unwrap();
    if without_head {
        std::fs::remove_file(bare.join("HEAD")).unwrap();
    }
    let rename_marker = |from: &str, to: &str| {
        let from = bare.join(from);
        let to = bare.join(to);
        // Use a distinct name so a case-insensitive lookup cannot turn the rename into a no-op.
        let intermediate = from.with_file_name("case-test-intermediate");
        std::fs::rename(&from, &intermediate).unwrap();
        std::fs::rename(&intermediate, &to).unwrap();
        assert!(std::fs::read_dir(to.parent().unwrap())
            .unwrap()
            .any(|entry| entry.unwrap().file_name() == to.file_name().unwrap()));
    };
    for (name, other) in renames {
        rename_marker(name, other);
    }

    assert_discard_refused(&rig, run, &repo, &wt, folder);
    for (name, other) in renames.iter().rev() {
        rename_marker(other, name);
    }
    std::fs::write(bare.join("HEAD"), head).unwrap();
    assert_eq!(git_cmd(&bare, &["rev-parse", "recoverable"]), commit);
}

#[test]
fn discard_is_refused_while_an_ignored_bare_repository_has_its_objects_under_another_case() {
    assert_discard_refused_with_markers("run-case-1", &[("objects", "Objects")], false);
}

#[test]
fn discard_is_refused_while_a_bare_repository_without_head_has_its_objects_under_another_case() {
    assert_discard_refused_with_markers("run-case-2", &[("objects", "Objects")], true);
}

#[test]
fn discard_is_refused_while_every_name_of_a_bare_repository_has_another_case() {
    let all = [("objects/pack", "objects/PACK"), ("objects", "OBJECTS"), ("refs", "Refs"), ("HEAD", "Head")];
    assert_discard_refused_with_markers("run-case-3", &all, false);
}

/// Refused before the names were compared without case, and to stay so.
#[test]
fn discard_is_refused_while_a_bare_repository_has_only_its_head_under_another_case() {
    assert_discard_refused_with_markers("run-case-4", &[("HEAD", "head")], false);
}

#[test]
fn discard_is_refused_while_a_nested_repository_has_no_commit_yet() {
    let (rig, _work, repo, wt) = run_with_submodule("run-nested-4");
    let lib = wt.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    init_repo(&lib);
    std::fs::write(lib.join("draft.rs"), "draft\n").unwrap();
    assert_discard_refused(&rig, "run-nested-4", &repo, &wt, "lib");
}

#[test]
fn discard_is_refused_while_a_submodule_has_a_commit_nobody_else_has() {
    let (rig, _work, repo, wt) = run_with_submodule("run-sub-1");
    git_cmd(&wt, &["-c", "protocol.file.allow=always", "submodule", "update", "-q", "--init"]);
    let sub = wt.join("sub");
    let commit = commit_in(&sub);
    assert_discard_refused(&rig, "run-sub-1", &repo, &wt, "sub");
    assert_eq!(git_cmd(&sub, &["rev-parse", "HEAD"]), commit);

    // Its folder emptied: the commit is now only in the git data that goes with the worktree.
    let git_dir = std::path::PathBuf::from(git_cmd(&sub, &["rev-parse", "--absolute-git-dir"]));
    git_cmd(&sub, &["tag", "kept"]);
    git_cmd(&wt, &["submodule", "deinit", "-q", "-f", "sub"]);
    git_cmd(&wt, &["reset", "-q", "--hard"]);
    assert_discard_refused(&rig, "run-sub-1", &repo, &wt, "sub");
    assert_eq!(git_cmd(&git_dir, &["rev-parse", "kept"]), commit);
}

#[test]
fn discard_is_refused_while_the_folder_of_a_submodule_not_checked_out_holds_a_file() {
    let (rig, _work, repo, wt) = run_with_submodule("run-sub-2");
    let note = wt.join("sub").join("note.txt");
    std::fs::write(&note, "note\n").unwrap();
    assert_discard_refused(&rig, "run-sub-2", &repo, &wt, "sub");
    assert_eq!(std::fs::read_to_string(note).unwrap(), "note\n");
}

/// Linux only: the file systems of macOS and Windows have no such name.
#[cfg(target_os = "linux")]
#[test]
fn discard_is_refused_while_the_folder_of_a_submodule_with_a_name_that_is_not_utf8_holds_a_file() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let (rig, _work, repo, wt) = run_with_submodule("run-sub-4");
    let name = std::ffi::OsStr::from_bytes(b"sub\xff");
    let mut link = format!("160000,{},", git_cmd(&wt, &["rev-parse", "HEAD:sub"])).into_bytes();
    link.extend_from_slice(name.as_bytes());
    let added = std::process::Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args(["update-index", "--add", "--cacheinfo"])
        .arg(std::ffi::OsString::from_vec(link))
        .status()
        .unwrap();
    assert!(added.success());
    git_cmd(&wt, &["commit", "-q", "-m", "a submodule whose name is not UTF-8"]);
    let note = wt.join(name).join("note.txt");
    std::fs::create_dir_all(wt.join(name)).unwrap();
    std::fs::write(&note, "note\n").unwrap();
    assert_discard_refused(&rig, "run-sub-4", &repo, &wt, "sub\u{fffd}");
    assert_eq!(std::fs::read_to_string(note).unwrap(), "note\n");
}

#[test]
fn discard_still_removes_a_worktree_whose_submodule_was_never_checked_out() {
    let (rig, _work, repo, wt) = run_with_submodule("run-sub-3");
    std::fs::write(wt.join("lib.rs"), "changed\n").unwrap();
    std::fs::create_dir_all(wt.join("build/objects")).unwrap();
    std::fs::write(wt.join("build/objects/a.o"), "x").unwrap();
    // The names a bare repository has, but as ordinary files, and as folders beside an ordinary HEAD.
    std::fs::create_dir_all(wt.join("notes")).unwrap();
    std::fs::write(wt.join("notes/objects"), "objects\n").unwrap();
    std::fs::write(wt.join("notes/refs"), "refs\n").unwrap();
    for (file, text) in [
        ("game/objects/a.txt", "a"),
        ("game/refs/b.txt", "b"),
        ("game/HEAD", "heading"),
        ("play/Objects/a.txt", "a"),
        ("play/Refs/b.txt", "b"),
        ("play/Head", "heading"),
    ] {
        let file = wt.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let out = call(&rig, "POST", "/api/automations/runs/run-sub-3/discard", &[], Value::Null);
    assert_eq!(out.status, 200, "{:?}", out.body);
    assert!(!wt.exists());
    for (file, text) in [("lib.rs", "changed"), ("notes/objects", "objects"), ("notes/refs", "refs"), ("game/HEAD", "heading")] {
        assert_eq!(git_cmd(&repo, &["show", &format!("refs/ragon/snapshots/run-sub-3:{file}")]), text);
    }
}

/// A link is removed, never what it points to, so the repository it leads to is no reason to refuse.
#[test]
fn discard_still_removes_a_worktree_with_links_to_the_folders_of_a_bare_repository() {
    // Each folder has the names of a bare repository, in an ignored folder; git knows none of them.
    let cases: [(&str, &[&str], &[&str]); 4] = [
        ("run-link-1", &["Objects"], &["Head"]),
        ("run-link-2", &["objects", "refs"], &[]),
        ("run-link-3", &["refs"], &["HEAD", "objects/a.txt"]),
        ("run-link-4", &["objects"], &["refs/b.txt"]),
    ];
    let mut refused = Vec::new();
    for (run, links, files) in cases {
        let (rig, work, _repo, wt) = run_with_submodule(run);
        let store = work.path().join("store.git");
        let upstream = work.path().join("upstream");
        git_cmd(work.path(), &["clone", "-q", "--bare", "--no-hardlinks", upstream.to_str().unwrap(), "store.git"]);
        git_cmd(&store, &["repack", "-a", "-d", "-q"]);
        let commit = git_cmd(&store, &["rev-parse", "HEAD"]);
        let plain = wt.join("build/plain");
        std::fs::create_dir_all(&plain).unwrap();
        for file in files {
            let file = plain.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "ordinary\n").unwrap();
        }
        for link in links {
            link_dir(&store.join(link.to_ascii_lowercase()), &plain.join(link));
        }

        let out = call(&rig, "POST", &format!("/api/automations/runs/{run}/discard"), &[], Value::Null);
        if out.status != 200 || wt.exists() {
            refused.push((run, out.status, out.body));
        }
        assert_eq!(git_cmd(&store, &["rev-parse", "HEAD"]), commit);
        git_cmd(&store, &["fsck", "--strict"]);
    }
    assert!(refused.is_empty(), "{refused:?}");
}

#[test]
fn discard_keeps_a_branch_tip_that_differs_from_the_worktree_head() {
    let (rig, _work, repo, wt) = managed_rig("run-4");
    let branch = "automation/fix-answer/run-4";
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch, "HEAD"]);
    git_cmd(&wt, &["checkout", "-q", "--detach"]);
    std::fs::write(wt.join("lib.rs"), "branch work\n").unwrap();
    git_cmd(&wt, &["commit", "-q", "-am", "work"]);
    let tip = git_cmd(&wt, &["rev-parse", "HEAD"]);
    git_cmd(&repo, &["branch", "-f", branch, &tip]);
    git_cmd(&wt, &["checkout", "-q", "--detach", "HEAD~1"]);
    let mut rec = finished("run-4", "fix-answer", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch.into());
    rig.store.save_run(&rec).unwrap();
    let out = call(&rig, "POST", "/api/automations/runs/run-4/discard", &[], Value::Null);
    assert_eq!(out.status, 200, "{:?}", out.body);
    assert_eq!(git_cmd(&repo, &["rev-parse", "refs/ragon/snapshots/run-4-branch"]), tip);
    assert!(git_cmd(&repo, &["branch", "--list", branch]).is_empty());
}

#[test]
fn discard_without_a_worktree_deletes_the_branch_in_the_project_that_has_it() {
    let (rig, work, repo, wt) = managed_rig("run-6");
    let second = work.path().join("second");
    git_cmd(work.path(), &["clone", "-q", repo.to_str().unwrap(), second.to_str().unwrap()]);
    let mut auto = standalone("two-projects");
    auto["cwds"] = json!([repo.to_string_lossy(), second.to_string_lossy()]);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], auto).status, 201);
    let branch = "automation/two-projects/run-6";
    git_cmd(&second, &["branch", branch]);
    let tip = git_cmd(&second, &["rev-parse", branch]);
    let mut rec = finished("run-6", "two-projects", NOW, true);
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    rec.branch = Some(branch.into());
    rig.store.save_run(&rec).unwrap();

    let out = call(&rig, "POST", "/api/automations/runs/run-6/discard", &[], Value::Null);

    assert_eq!(out.status, 200, "{:?}", out.body);
    assert!(git_cmd(&second, &["branch", "--list", branch]).is_empty(), "the branch is gone");
    assert_eq!(out.body["snapshot_ref"], "refs/ragon/snapshots/run-6");
    assert_eq!(git_cmd(&second, &["rev-parse", "refs/ragon/snapshots/run-6"]), tip);
}

/// Bug #1551: macOS reaches its temporary folder, and some homes, through a symlink.
#[test]
fn a_run_whose_worktree_is_gone_is_still_ours_when_the_home_is_a_symlink() {
    let dir = TempDir::new().unwrap();
    let (real, home) = (dir.path().join("real"), dir.path().join("home"));
    std::fs::create_dir(&real).unwrap();
    link_dir(&real, &home);
    // Windows' redirection guard (on in an ssh session) follows no junction that an ordinary account
    // made (error 448), so there is no linked home to test.
    if cfg!(windows) && std::fs::metadata(home.join(".")).is_err_and(|e| e.raw_os_error() == Some(448)) {
        eprintln!("not run: Windows does not let this account follow the junction it made");
        return;
    }
    let (rig, work, repo, wt) = managed(rig_with_home(dir, &home), "run-8");
    let branch = "automation/fix-answer/run-8";
    let mut rec = finished("run-8", "fix-answer", NOW, true);
    rec.branch = Some(branch.into());
    let resolved = std::fs::canonicalize(&real).unwrap().join("session-worktrees/run-8");
    for ours in [wt.clone(), resolved] {
        git_cmd(&repo, &["branch", branch]);
        rec.worktree = Some(ours.to_string_lossy().into_owned());
        rig.store.save_run(&rec).unwrap();
        for (what, status) in run_calls(&rig, "run-8") {
            assert_eq!(status, 200, "{what} of {}", ours.display());
        }
        assert!(git_cmd(&repo, &["branch", "--list", branch]).is_empty(), "the branch is gone");
    }

    // Another folder that is gone stays refused, also when a symlink inside the home leads there.
    let outside = work.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    link_dir(&outside, &home.join("away"));
    git_cmd(&repo, &["branch", branch]);
    let refused = |foreign: std::path::PathBuf| {
        let mut rec = rec.clone();
        rec.worktree = Some(foreign.to_string_lossy().into_owned());
        rig.store.save_run(&rec).unwrap();
        for (what, status) in run_calls(&rig, "run-8") {
            assert_eq!(status, 409, "{what} of {}", foreign.display());
        }
        assert!(!git_cmd(&repo, &["branch", "--list", branch]).is_empty(), "the branch is kept");
    };
    for foreign in [outside.join("run-8"), home.join("away/run-8"), home.join("session-worktrees/run-9")] {
        refused(foreign);
    }
    // Windows takes `..` off the name before it looks, so there this names the run's own folder.
    #[cfg(unix)]
    refused(home.join("session-worktrees/gone/../run-8"));
    std::fs::remove_dir(home.join("session-worktrees")).unwrap();
    link_dir(&outside, &home.join("session-worktrees"));
    refused(wt);
}

#[test]
fn a_run_of_an_archived_night_task_is_still_shown_applied_and_discarded() {
    let (rig, _work, repo, _) = managed_rig("run-7");
    let base = git_cmd(&repo, &["rev-parse", "HEAD"]);
    let home = git_cmd(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    git_cmd(&repo, &["checkout", "-q", "-b", "night/t7"]);
    std::fs::write(repo.join("lib.rs"), "two\n").unwrap();
    git_cmd(&repo, &["commit", "-q", "-am", "night work"]);
    git_cmd(&repo, &["checkout", "-q", &home]);
    // Where `ragon-admin night archive` moves the task's file.
    let archive = rig._dir.path().join("night/archive/tasks");
    std::fs::create_dir_all(&archive).unwrap();
    let task = json!({ "repo": repo.to_string_lossy(), "base": base, "result": { "branch": "night/t7" } });
    std::fs::write(archive.join("t7.json"), task.to_string()).unwrap();
    let mut rec = finished("run-7", "fix-answer", NOW, true);
    rec.night_task_id = Some("t7".into());
    rec.branch = Some("other".into());
    rig.store.save_run(&rec).unwrap();
    for (what, status) in run_calls(&rig, "run-7") {
        assert_eq!(status, 409, "{what} of a branch the archived task does not name");
    }

    rec.branch = Some("night/t7".into());
    rig.store.save_run(&rec).unwrap();
    for (what, status) in run_calls(&rig, "run-7") {
        assert_eq!(status, 200, "{what}");
    }
    assert_eq!(std::fs::read_to_string(repo.join("lib.rs")).unwrap(), "two\n", "applied");
    assert!(git_cmd(&repo, &["branch", "--list", "night/t7"]).is_empty(), "discarded");
}

#[test]
fn night_records_need_the_task_branch_and_a_hex_base() {
    let (rig, _work, repo, _) = managed_rig("run-5");
    git_cmd(&repo, &["branch", "night/t1"]);
    git_cmd(&repo, &["branch", "other"]);
    let tasks = rig._dir.path().join("night/tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    let out_file = repo.join("pwned");
    std::fs::write(
        tasks.join("t1.json"),
        json!({ "repo": repo.to_string_lossy(), "base": format!("--output={}", out_file.display()), "result": { "branch": "night/t1" } }).to_string(),
    )
    .unwrap();
    let mut bad = finished("run-5", "fix-answer", NOW, true);
    bad.night_task_id = Some("t1".into());
    bad.branch = Some("other".into());
    rig.store.save_run(&bad).unwrap();
    for (what, status) in run_calls(&rig, "run-5") {
        assert_eq!(status, 409, "{what}");
    }
    assert!(!git_cmd(&repo, &["branch", "--list", "other"]).is_empty());

    let mut good = bad.clone();
    good.branch = Some("night/t1".into());
    rig.store.save_run(&good).unwrap();
    assert_eq!(call(&rig, "GET", "/api/automations/runs/run-5/diff", &[], Value::Null).status, 200);
    let _ = call(&rig, "POST", "/api/automations/runs/run-5/apply", &[], Value::Null);
    assert!(!out_file.exists(), "a non-hex base never reaches git");
}

#[test]
fn edited_record_ids_are_refused_without_touching_worktrees_or_branches() {
    let (rig, work, repo, _) = managed_rig("run-9");
    let wt = work.path().join("my-feature-wt");
    git_cmd(&repo, &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "my-feature", "HEAD"]);
    git_cmd(&repo, &["branch", "automation/fix-answer/run-9"]);
    std::fs::write(wt.join("lib.rs"), "two\n").unwrap();

    // run_id replaced by an absolute path inside runs/run-9.json.
    let mut rec = finished("run-9", "fix-answer", NOW, true);
    rec.run_id = wt.to_string_lossy().into_owned();
    rec.worktree = Some(wt.to_string_lossy().into_owned());
    let runs = rig.store.runs_dir("fix-answer");
    std::fs::create_dir_all(&runs).unwrap();
    std::fs::write(runs.join("run-9.json"), serde_json::to_string(&rec).unwrap()).unwrap();
    for (what, status) in run_calls(&rig, "run-9") {
        assert!(status == 404 || status == 409, "{what}: {status}");
    }
    assert!(wt.exists(), "worktree kept");
    assert_eq!(std::fs::read_to_string(repo.join("lib.rs")).unwrap(), "one\n");

    // A record in a foreign folder naming another automation, or a slash id.
    std::fs::remove_file(runs.join("run-9.json")).unwrap();
    let foreign = rig.store.runs_dir("foreign-b");
    std::fs::create_dir_all(&foreign).unwrap();
    for claimed in ["fix-answer", "nested/slash"] {
        let mut rec = finished("run-9", "fix-answer", NOW, true);
        rec.automation_id = claimed.into();
        rec.branch = Some(format!("automation/{claimed}/run-9"));
        std::fs::write(foreign.join("run-9.json"), serde_json::to_string(&rec).unwrap()).unwrap();
        for (what, status) in run_calls(&rig, "run-9") {
            assert!(status == 404 || status == 409, "{claimed} {what}: {status}");
        }
        assert!(!git_cmd(&repo, &["branch", "--list", "automation/fix-answer/run-9"]).is_empty());
    }
}

#[test]
fn night_shift_legacy_tasks_surface_in_inbox_support_actions_and_never_duplicate_reports() {
    let rig = rig();
    let work = TempDir::new().unwrap();
    let repo = work.path().join("night-repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    std::fs::write(repo.join("mod.py"), "X = 10\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "init"]);
    let base_sha = git_cmd(&repo, &["rev-parse", "HEAD"]);
    let default_branch = git_cmd(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);

    let task_id = "20261205-0300-f01";
    let night_branch = format!("night/{task_id}");
    git_cmd(&repo, &["checkout", "-q", "-b", &night_branch]);
    std::fs::write(repo.join("mod.py"), "X = 20\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "night commit"]);
    git_cmd(&repo, &["checkout", "-q", &default_branch]);

    let night_dir = rig.store.codex_home().join("night");
    std::fs::create_dir_all(night_dir.join("tasks")).unwrap();
    std::fs::create_dir_all(night_dir.join("logs")).unwrap();
    std::fs::write(
        night_dir.join("tasks").join(format!("{task_id}.json")),
        serde_json::to_vec(&json!({
            "id": task_id,
            "repo": repo.to_string_lossy(),
            "base": base_sha,
            "branch": night_branch,
            "task": "Set X to 20",
            "status": "done",
            "history": [
                { "at": "2026-12-05T03:00:00+00:00", "status": "queued" },
                { "at": "2026-12-05T03:05:00+00:00", "status": "running" },
                { "at": "2026-12-05T03:12:00+00:00", "status": "done" }
            ],
            "result": {
                "branch": night_branch,
                "best_of": { "chosen": 2 },
                "diff_stat": "1 file changed, 1 insertion(+), 1 deletion(-)"
            }
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(night_dir.join("logs").join(format!("{task_id}-a2.last.txt")), "Updated X to 20.\n").unwrap();
    std::fs::write(
        night_dir.join("logs").join(format!("{task_id}-a2.jsonl")),
        format!("{}\n", json!({ "type": "thread.started", "thread_id": "thread-night-a2" })),
    )
    .unwrap();

    // No-change task is archived at once (§4.6) and excluded from ?archived=false.
    std::fs::write(
        night_dir.join("tasks/20261205-0400-f02.json"),
        serde_json::to_vec(&json!({
            "id": "20261205-0400-f02",
            "repo": repo.to_string_lossy(),
            "task": "Check formatting",
            "status": "no-change",
            "history": [{ "at": "2026-12-05T04:00:00+00:00", "status": "no-change" }],
            "result": null
        }))
        .unwrap(),
    )
    .unwrap();

    let inbox = call(&rig, "GET", "/api/automations/runs", &[("archived", "false")], Value::Null);
    assert_eq!(inbox.status, 200);
    let inbox_runs = inbox.body["runs"].as_array().unwrap();
    assert_eq!(inbox_runs.len(), 1);
    let run_id = format!("night-{task_id}");
    assert_eq!(inbox_runs[0]["run_id"], run_id);
    assert_eq!(inbox_runs[0]["automation_id"], "night-shift");
    assert_eq!(inbox_runs[0]["thread_id"], "thread-night-a2");
    assert_eq!(inbox_runs[0]["final_message"], "Updated X to 20.");
    assert_eq!(inbox_runs[0]["night_repo"], repo.to_string_lossy().as_ref());
    assert_eq!(inbox_runs[0]["night_task"], "Set X to 20");

    let all_runs = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    assert_eq!(all_runs.body["runs"].as_array().unwrap().len(), 2);

    // Apply writes uncommitted changes onto the Night Shift task's repo even before `night-shift` automation.toml exists.
    let applied = call(&rig, "POST", &format!("/api/automations/runs/{run_id}/apply"), &[], Value::Null);
    assert_eq!(applied.status, 200, "{:?}", applied.body);
    assert_eq!(applied.body["applied"], true);
    assert_eq!(std::fs::read_to_string(repo.join("mod.py")).unwrap(), "X = 20\n");
    git_cmd(&repo, &["checkout", "--", "mod.py"]);

    // Mark read & pin materialize the run record under ragon-automations/night-shift/runs/ without duplicating it in GET /runs.
    assert_eq!(call(&rig, "POST", &format!("/api/automations/runs/{run_id}/read"), &[], json!({ "value": true })).status, 200);
    assert_eq!(call(&rig, "POST", &format!("/api/automations/runs/{run_id}/pin"), &[], json!({ "value": true })).status, 200);
    let dedup = call(&rig, "GET", "/api/automations/runs", &[("archived", "false")], Value::Null);
    assert_eq!(dedup.body["runs"].as_array().unwrap().len(), 1);
    assert_eq!(dedup.body["runs"][0]["read"], true);
    assert_eq!(dedup.body["runs"][0]["pinned"], true);
    assert_eq!(dedup.body["runs"][0]["night_task"], "Set X to 20");

    // Unpin + discard snapshots refs/ragon/snapshots/night-<id>, deletes night/<id>, and preserves diff via snapshot ref.
    assert_eq!(call(&rig, "POST", &format!("/api/automations/runs/{run_id}/pin"), &[], json!({ "value": false })).status, 200);
    let discarded = call(&rig, "POST", &format!("/api/automations/runs/{run_id}/discard"), &[], Value::Null);
    assert_eq!(discarded.status, 200, "{:?}", discarded.body);
    assert_eq!(discarded.body["discarded"], true);
    assert_eq!(discarded.body["snapshot_ref"], format!("refs/ragon/snapshots/{run_id}"));
    assert!(git_cmd(&repo, &["branch", "--list", &night_branch]).is_empty());

    let diff_after = call(&rig, "GET", &format!("/api/automations/runs/{run_id}/diff"), &[], Value::Null);
    assert_eq!(diff_after.status, 200);
    assert!(diff_after.body["diff"].as_str().unwrap().contains("+X = 20"));

    // Even if `automations/night-shift/automation.toml` exists WITHOUT `ragon.toml` sidecar, `/api/automations/reports` never emits Night Shift runs (§4.8).
    let ns_toml_dir = rig.store.codex_home().join("automations/night-shift");
    std::fs::create_dir_all(&ns_toml_dir).unwrap();
    std::fs::write(
        ns_toml_dir.join("automation.toml"),
        "version = 1\nid = \"night-shift\"\nkind = \"cron\"\nname = \"Night Shift\"\nprompt = \"Run\"\nstatus = \"ACTIVE\"\nrrule = \"FREQ=DAILY;BYHOUR=1;BYMINUTE=0\"\ncwds = []\ncreated_at = 1000\nupdated_at = 1000\n",
    )
    .unwrap();
    let reports = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    assert_eq!(reports.status, 200);
    assert_eq!(reports.body["reports"], json!([]));
}

#[test]
fn hostile_night_task_json_never_reaches_git() {
    let rig = rig();
    let work = TempDir::new().unwrap();
    let repo = work.path().join("night-repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    std::fs::write(repo.join("mod.py"), "X = 10\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "init"]);
    let default_branch = git_cmd(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    git_cmd(&repo, &["branch", "develop"]);
    let night_dir = rig.store.codex_home().join("night");
    std::fs::create_dir_all(night_dir.join("tasks")).unwrap();
    let out_file = work.path().join("x");

    let hostile = ["-D", "main", "master", "develop", &default_branch, "night/../main", "night/a b", "night/x.lock", "night/"];
    for (n, branch) in hostile.iter().enumerate() {
        let task_id = format!("20261205-0400-h{n:02}");
        std::fs::write(
            night_dir.join("tasks").join(format!("{task_id}.json")),
            serde_json::to_vec(&json!({
                "id": task_id,
                "repo": repo.to_string_lossy(),
                "base": format!("--output={}", out_file.display()),
                "branch": branch,
                "status": "done",
                "task": "hostile",
                "result": { "branch": branch, "last_message": "x" }
            }))
            .unwrap(),
        )
        .unwrap();
    }
    // Relative and `-`-leading repos are not used as roots.
    std::fs::write(
        night_dir.join("tasks/20261205-0400-r01.json"),
        serde_json::to_vec(&json!({
            "id": "20261205-0400-r01", "repo": "-C", "base": "HEAD", "status": "done", "task": "t",
            "result": { "branch": "night/20261205-0400-r01" }
        }))
        .unwrap(),
    )
    .unwrap();

    let runs = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    assert_eq!(runs.status, 200);
    for run in runs.body["runs"].as_array().unwrap() {
        let run_id = run["run_id"].as_str().unwrap().to_string();
        assert!(run["branch"].is_null() || run["branch"].as_str() == Some("night/20261205-0400-r01"), "{run}");
        for (verb, method) in [("discard", "POST"), ("apply", "POST"), ("diff", "GET")] {
            let _ = call(&rig, method, &format!("/api/automations/runs/{run_id}/{verb}"), &[], Value::Null);
        }
    }
    let branches = git_cmd(&repo, &["branch", "--list"]);
    assert!(branches.contains("develop") && branches.contains(&default_branch), "{branches}");
    assert!(!out_file.exists(), "a hostile base never reaches git");
}

#[test]
fn bridge_switch_is_off_by_default_and_the_desktop_keeps_its_own_notifications() {
    let rig = rig();
    call(&rig, "POST", "/api/automations", &[], standalone("daily-check"));
    let mut run = finished("run-1", "daily-check", NOW, true);
    run.diff_stat = Some(" 1 file changed, 2 insertions(+)".to_string());
    rig.store.save_run(&run).unwrap();

    // Off by default: a bridge gets nothing; the desktop still gets its finding with the message.
    assert!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().is_empty());
    let desktop = call(&rig, "GET", "/api/automations/reports", &[("desktop", "1")], Value::Null);
    assert_eq!(desktop.body["reports"][0]["summary"], "found something");
    assert_eq!(desktop.body["reports"][0]["final_message"], "found something");

    // Switched on: one line per finished run, counts and title only.
    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"bridge": true}}));
    let bridge = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    let items = bridge.body["reports"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["text"], "**daily-check**\nDone, 1 file changed, findings\nragon://automations/run-1");
    assert!(items[0].get("final_message").is_none());
    assert!(!items[0].to_string().contains("found something"));

    // Off again.
    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"bridge": false}}));
    assert!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().is_empty());
}

#[test]
fn heartbeat_active_cap_of_twenty_and_quiet_no_findings_reports() {
    let rig = rig();
    let hb = |id: &str, status: &str| {
        json!({
            "id": id,
            "kind": "heartbeat",
            "name": id,
            "prompt": "Check chat status.",
            "status": status,
            "rrule": "RRULE:FREQ=MINUTELY;INTERVAL=5",
            "cwds": [],
            "model": null,
            "reasoning_effort": null,
            "target_thread_id": format!("thr-{id}"),
            "destination": "thread"
        })
    };

    for n in 0..20 {
        let res = call(&rig, "POST", "/api/automations", &[], hb(&format!("hb-{n}"), "ACTIVE"));
        assert_eq!(res.status, 201, "{:?}", res.body);
    }
    let over = call(&rig, "POST", "/api/automations", &[], hb("hb-20", "ACTIVE"));
    assert_eq!(over.status, 409);
    assert!(
        over.body["error"].as_str().unwrap().contains("20 active heartbeat automations"),
        "{:?}",
        over.body
    );

    // Paused heartbeat can still be saved, while standalone cron keeps its own 50-slot cap.
    assert_eq!(call(&rig, "POST", "/api/automations", &[], hb("hb-paused", "PAUSED")).status, 201);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("cron-ok")).status, 201);

    // Quiet NO_FINDINGS heartbeat run is archived (excluded from inbox & reports), while findings surface.
    let mut quiet = RunRecord::starting("run-hb-quiet", "hb-0", NOW, NOW, Some("box-a".to_string()));
    quiet.state = ragon_automations::RunState::Done;
    quiet.ended_at_ms = Some(NOW + 1_000);
    quiet.thread_id = Some("thr-hb-0".to_string());
    quiet.final_message = Some("All clear.\nNO_FINDINGS".to_string());
    quiet.findings = false;
    quiet.archived = true;
    rig.store.save_run(&quiet).unwrap();

    let mut loud = RunRecord::starting("run-hb-loud", "hb-0", NOW + 5_000, NOW + 5_000, Some("box-a".to_string()));
    loud.state = ragon_automations::RunState::Done;
    loud.ended_at_ms = Some(NOW + 6_000);
    loud.thread_id = Some("thr-hb-0".to_string());
    loud.final_message = Some("Regression detected in test_login.".to_string());
    loud.findings = true;
    loud.archived = false;
    rig.store.save_run(&loud).unwrap();

    let inbox = call(&rig, "GET", "/api/automations/runs", &[("archived", "false")], Value::Null);
    let inbox_runs = inbox.body["runs"].as_array().unwrap();
    assert_eq!(inbox_runs.len(), 1);
    assert_eq!(inbox_runs[0]["run_id"], "run-hb-loud");
    assert_eq!(inbox_runs[0]["thread_id"], "thr-hb-0");

    let bridge = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    assert!(bridge.body["reports"].as_array().unwrap().is_empty());

    let reports = call(
        &rig, "GET", "/api/automations/reports", &[("after", "0"), ("desktop", "1")], Value::Null,
    );
    let report_items = reports.body["reports"].as_array().unwrap();
    assert_eq!(report_items.len(), 1);
    assert_eq!(report_items[0]["run_id"], "run-hb-loud");
}

/// One request to an API that `serve::prepare_on` made.
fn ask(api: &Api, method: &str, path: &str, body: Value) -> ApiResponse {
    let bytes = if body.is_null() { Vec::new() } else { body.to_string().into_bytes() };
    api.handle(method, path, &HashMap::new(), &bytes, NOW).expect("an automations route")
}

fn paused(id: &str) -> Value {
    let mut body = standalone(id);
    body["status"] = json!("PAUSED");
    body
}

/// Tracker #2590: until Windows admits the scheduler (the elevated sandbox), every answer says that
/// nothing runs automations here and nothing new is saved; once admitted the same API takes them.
#[tokio::test]
async fn windows_says_nothing_runs_until_the_scheduler_is_admitted() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let store = AutomationStore::new(&home);
    // What was saved before: one active and two paused automations.
    for body in [standalone("was-active"), paused("was-paused"), paused("to-delete")] {
        let seed = Api::open(&home, ragon_automations_sched::host::machine_name(&home), Arc::default(), Arc::new(|| {}), Arc::new(|| false));
        assert_eq!(ask(&seed, "POST", "/api/automations", body).status, 201);
    }
    let (prepared, api) = ragon_automations_sched::serve::prepare_on("windows", home.clone(), home.clone(), Arc::new(|| false));
    let says = |answer: &ApiResponse| answer.body["not_run_here"].as_str().is_some_and(|why| why.contains("Nothing on this PC runs scheduled automations now") && why.contains("sandbox"));

    let listed = ask(&api, "GET", "/api/automations", Value::Null);
    assert_eq!(listed.status, 200);
    assert_eq!(listed.body["automations"].as_array().unwrap().len(), 3, "the list stays whole");
    assert!(says(&listed), "list: {}", listed.body);

    for body in [standalone("new-active"), paused("new-paused")] {
        let id = body["id"].as_str().unwrap().to_owned();
        let refused = ask(&api, "POST", "/api/automations", body);
        // 409 and not 503: the desktop saves in its own store after a 503.
        assert_eq!(refused.status, 409, "create {id}: {}", refused.body);
        let why = refused.body["error"].as_str().unwrap();
        assert!(why.starts_with("The automation was not saved. Nothing on this PC runs"), "{why}");
        assert!(store.load(&id).is_err(), "{id} was written");
    }

    let refused = ask(&api, "PATCH", "/api/automations/was-paused", json!({ "status": "ACTIVE", "name": "renamed" }));
    assert_eq!(refused.status, 409, "resume: {}", refused.body);
    assert!(refused.body["error"].as_str().unwrap().starts_with("The automation was not resumed. Nothing on this PC runs"), "{}", refused.body);
    let kept = store.load("was-paused").unwrap().file.unwrap();
    assert_eq!((kept.status, kept.name.as_str()), (ragon_automations::AutomationStatus::Paused, "was-paused"));

    // An edit, a pause and a delete still work, and say it too.
    for (id, patch) in [("was-paused", json!({ "name": "renamed" })), ("was-active", json!({ "status": "ACTIVE", "name": "renamed" })), ("was-active", json!({ "status": "PAUSED" }))] {
        let changed = ask(&api, "PATCH", &format!("/api/automations/{id}"), patch.clone());
        assert_eq!(changed.status, 200, "{id} {patch}: {}", changed.body);
        assert!(says(&changed), "patch {id} {patch}: {}", changed.body);
    }
    let deleted = ask(&api, "DELETE", "/api/automations/to-delete", Value::Null);
    assert_eq!(deleted.status, 200);
    assert!(says(&deleted), "delete: {}", deleted.body);
    assert_eq!(ask(&api, "POST", "/api/automations/was-active/run", Value::Null).status, 503);

    // Admitted later: the same API object, no restart. This test does not await, so no tick runs.
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    let listed = ask(&api, "GET", "/api/automations", Value::Null);
    assert!(listed.body.get("not_run_here").is_none(), "{}", listed.body);
    let created = ask(&api, "POST", "/api/automations", standalone("new-active"));
    assert_eq!(created.status, 201, "{}", created.body);
    assert!(created.body.get("not_run_here").is_none(), "{}", created.body);
    let resumed = ask(&api, "PATCH", "/api/automations/was-paused", json!({ "status": "ACTIVE" }));
    assert_eq!(resumed.status, 200, "{}", resumed.body);
    assert!(resumed.body.get("not_run_here").is_none(), "{}", resumed.body);
    handle.stop();
}

/// Linux and macOS admit the scheduler a moment after `ragon web` starts: their answers stay as they are.
#[tokio::test]
async fn linux_and_mac_take_automations_before_the_scheduler_is_admitted() {
    for system in ["linux", "macos"] {
        let dir = TempDir::new().unwrap();
        let home = dir.path().to_path_buf();
        let (_prepared, api) = ragon_automations_sched::serve::prepare_on(system, home.clone(), home, Arc::new(|| false));
        let created = ask(&api, "POST", "/api/automations", paused("daily-check"));
        assert_eq!(created.status, 201, "{system}: {}", created.body);
        let resumed = ask(&api, "PATCH", "/api/automations/daily-check", json!({ "status": "ACTIVE" }));
        assert_eq!(resumed.status, 200, "{system}: {}", resumed.body);
        let listed = ask(&api, "GET", "/api/automations", Value::Null);
        let deleted = ask(&api, "DELETE", "/api/automations/daily-check", Value::Null);
        for answer in [&created, &resumed, &listed, &deleted] {
            assert!(answer.body.get("not_run_here").is_none(), "{system}: {}", answer.body);
        }
        assert_eq!(ask(&api, "POST", "/api/automations/daily-check/run", Value::Null).status, 503, "{system}");
    }
}

fn write_night_task(rig: &Rig, task_id: &str, status: &str) {
    let tasks = rig.store.codex_home().join("night/tasks");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::write(
        tasks.join(format!("{task_id}.json")),
        serde_json::to_vec(&json!({
            "id": task_id,
            "repo": "/nonexistent/night-repo",
            "task": "Fix flaky suite",
            "status": status,
            "history": [
                { "at": "2026-12-05T01:00:00+00:00", "status": "queued" },
                { "at": "2026-12-05T01:05:00+00:00", "status": status }
            ],
            "result": null
        }))
        .unwrap(),
    )
    .unwrap();
}

// Bug #2359.
#[test]
fn a_night_task_queued_by_a_repeating_automation_gets_a_run_with_its_result() {
    let rig = rig();
    let task_id = "20261205-0100-abc";
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("nightly-fix")).status, 201);
    // What the scheduler saves when a repeating automation queues a task: a finished, archived run that names the task.
    let mut template_run = finished("run-tmpl-1", "nightly-fix", NOW, false);
    template_run.archived = true;
    template_run.final_message = Some(format!("Queued {task_id}"));
    template_run.night_task_id = Some(task_id.to_owned());
    rig.store.save_run(&template_run).unwrap();
    write_night_task(&rig, task_id, "done");

    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    let runs = listed.body["runs"].as_array().unwrap();
    let night: Vec<&Value> = runs.iter().filter(|run| run["run_id"] == format!("night-{task_id}")).collect();
    assert_eq!(night.len(), 1, "the task's own run with its result: {runs:?}");
    assert_eq!(night[0]["state"], "done");
    assert_eq!(night[0]["findings"], true);
}

// Bug #2360.
#[test]
fn a_read_interrupted_night_run_takes_the_final_state_of_the_finished_task() {
    let rig = rig();
    let task_id = "20261205-0100-int";
    let run_id = format!("night-{task_id}");
    write_night_task(&rig, task_id, "interrupted");
    let marked = call(&rig, "POST", &format!("/api/automations/runs/{run_id}/read"), &[], json!({ "value": true }));
    assert_eq!(marked.status, 200, "{:?}", marked.body);
    assert_eq!(marked.body["run"]["state"], "timed_out");

    write_night_task(&rig, task_id, "done");
    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    let runs = listed.body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["state"], "done", "{:?}", runs[0]);
    assert!(runs[0]["error"].is_null(), "{:?}", runs[0]);
    assert_eq!(runs[0]["read"], false, "the finished result is unread again: {:?}", runs[0]);
    assert_eq!(runs[0]["archived"], false, "{:?}", runs[0]);
}

// Bug #2360: an archived interrupted run that finishes with a result is unarchived; pinned stays.
#[test]
fn an_archived_pinned_interrupted_night_run_that_finishes_is_unarchived_and_stays_pinned() {
    let rig = rig();
    let task_id = "20261205-0100-arc";
    let run_id = format!("night-{task_id}");
    write_night_task(&rig, task_id, "interrupted");
    for action in ["read", "archive", "pin"] {
        let done = call(&rig, "POST", &format!("/api/automations/runs/{run_id}/{action}"), &[], json!({ "value": true }));
        assert_eq!(done.status, 200, "{action}: {:?}", done.body);
    }
    write_night_task(&rig, task_id, "done");
    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    let runs = listed.body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["state"], "done", "{:?}", runs[0]);
    assert_eq!(runs[0]["read"], false, "{:?}", runs[0]);
    assert_eq!(runs[0]["archived"], false, "{:?}", runs[0]);
    assert_eq!(runs[0]["pinned"], true, "{:?}", runs[0]);
}

// Bug #2651: a read of an unchanged task neither brings back a discarded branch nor rewrites the machine.
#[test]
fn a_read_of_an_unchanged_night_task_keeps_a_discarded_branch_gone_and_the_stored_machine() {
    let rig = rig();
    let task_id = "20261205-0100-dis";
    let run_id = format!("night-{task_id}");
    write_night_task(&rig, task_id, "done");
    let path = rig.store.codex_home().join(format!("night/tasks/{task_id}.json"));
    let mut task: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    task["result"] = json!({ "branch": format!("night/{task_id}") });
    std::fs::write(&path, serde_json::to_vec(&task).unwrap()).unwrap();
    let marked = call(&rig, "POST", &format!("/api/automations/runs/{run_id}/read"), &[], json!({ "value": true }));
    assert_eq!(marked.status, 200, "{:?}", marked.body);
    assert_eq!(marked.body["run"]["branch"], format!("night/{task_id}"), "{:?}", marked.body);
    // What a discard leaves: no branch, no worktree; and the run was stored by another machine.
    let mut stored = rig.store.load_run("night-shift", &run_id).unwrap();
    stored.branch = None;
    stored.worktree = None;
    stored.machine = Some("box-b".to_owned());
    rig.store.save_run(&stored).unwrap();

    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    let runs = listed.body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert!(runs[0]["branch"].is_null(), "the discarded branch is not back: {:?}", runs[0]);
    assert_eq!(runs[0]["machine"], "box-b", "{:?}", runs[0]);
    assert_eq!(runs[0]["read"], true, "{:?}", runs[0]);
}

// Bug #2806: before 0.9.12 a run record carried the window end's clock as `ended_at_ms`, later than the task's last
// history entry. A read of the unchanged task keeps the person's marks and the discarded branch.
#[test]
fn a_run_stored_with_the_window_end_time_keeps_its_marks_and_its_discarded_branch() {
    let rig = rig();
    let task_id = "20261205-0100-old";
    let run_id = format!("night-{task_id}");
    write_night_task(&rig, task_id, "done");
    let path = rig.store.codex_home().join(format!("night/tasks/{task_id}.json"));
    let mut task: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    task["result"] = json!({ "branch": format!("night/{task_id}") });
    std::fs::write(&path, serde_json::to_vec(&task).unwrap()).unwrap();
    for action in ["read", "archive"] {
        let done = call(&rig, "POST", &format!("/api/automations/runs/{run_id}/{action}"), &[], json!({ "value": true }));
        assert_eq!(done.status, 200, "{action}: {:?}", done.body);
    }
    let mut stored = rig.store.load_run("night-shift", &run_id).unwrap();
    let window_end = stored.ended_at_ms.unwrap() + 3_600_000;
    stored.ended_at_ms = Some(window_end);
    stored.branch = None;
    rig.store.save_run(&stored).unwrap();

    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    let runs = listed.body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["read"], true, "{:?}", runs[0]);
    assert_eq!(runs[0]["archived"], true, "{:?}", runs[0]);
    assert!(runs[0]["branch"].is_null(), "the discarded branch is not back: {:?}", runs[0]);
    assert_eq!(runs[0]["ended_at_ms"], window_end, "{:?}", runs[0]);
}

#[test]
fn the_list_says_why_when_a_requirements_file_cannot_be_read() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let rig = rig_with_home(dir, &home);
    std::fs::write(home.join("requirements.toml"), "[features\n").unwrap();
    let listed = call(&rig, "GET", "/api/automations", &[], Value::Null);
    assert!(listed.body["not_run_here"].as_str().is_some_and(|why| why.contains("could not be read")), "{:?}", listed.body);
}

/// Bug #4155: where the scheduler is not admitted either, the list still names the requirements file,
/// as the desktop's own list does; the other answers go on saying that nothing runs.
#[tokio::test]
async fn the_list_names_an_unreadable_requirements_file_before_windows_admits_the_scheduler() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let (_prepared, api) = ragon_automations_sched::serve::prepare_on("windows", home.clone(), home.clone(), Arc::new(|| false));
    let says = |answer: ApiResponse| answer.body["not_run_here"].as_str().unwrap_or_default().to_owned();
    let file = home.join("requirements.toml");
    std::fs::write(&file, "[features\n").unwrap();
    let why = says(ask(&api, "GET", "/api/automations", Value::Null));
    assert!(why.starts_with(&format!("{} could not be read", file.display())), "{why}");
    std::fs::remove_file(&file).unwrap();
    let why = says(ask(&api, "GET", "/api/automations", Value::Null));
    assert!(why.starts_with("Nothing on this PC runs"), "{why}");
}

/// Bug #4155: of two files that cannot be read, the list names the one of CODEX_HOME, as the
/// desktop's own list does (`requirementsFiles` in ask.ts). It runs itself again, with a machine's
/// file of its own in that process's environment.
#[test]
fn the_list_names_the_requirements_file_the_desktop_names() {
    const VARIABLE: &str = "RAGON_REQUIREMENTS_TOML";
    const NAME: &str = "the_list_names_the_requirements_file_the_desktop_names";
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    if std::env::var_os("RAGON_TEST_LIST_CHILD").is_none() {
        let machines = home.join("machine.toml");
        std::fs::write(&machines, "[features\n").unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .env(VARIABLE, &machines)
            .env("RAGON_TEST_LIST_CHILD", "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && said.contains("1 passed"), "{said}");
        return;
    }
    let rig = rig_with_home(dir, &home);
    let why = || call(&rig, "GET", "/api/automations", &[], Value::Null).body["not_run_here"].as_str().unwrap().to_owned();
    let machines = std::env::var(VARIABLE).unwrap();
    assert!(why().starts_with(&machines), "{}", why());
    let own = home.join("requirements.toml");
    std::fs::write(&own, "[features\n").unwrap();
    assert!(why().starts_with(&own.display().to_string()), "{}", why());
}

#[cfg(unix)]
#[test]
fn run_completion_and_mark_preserve_latest_result_and_pin() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use ragon_automations::RunState;

    fn build_runner_bin() -> PathBuf {
        let profile_dir = Path::new(env!("CARGO_BIN_EXE_ragon-automations-serve")).parent().unwrap();
        let mut build = Command::new(env!("CARGO"));
        build
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../automations-runner"))
            .args(["build", "--bin", "ragon-automation-run-one", "--target-dir"])
            .arg(profile_dir.parent().unwrap())
            .env("AGREED_INTERFACE", "ragon-rs-automations@1")
            .env("AGREED_INTERFACE_IMPL", "real");
        if profile_dir.ends_with("release") {
            build.arg("--release");
        }
        let status = build.status().expect("cargo build ragon-automation-run-one");
        assert!(status.success(), "ragon-automation-run-one build failed: {status}");
        profile_dir.join("ragon-automation-run-one")
    }

    fn read_ws_frame(reader: &mut impl Read) -> Option<Value> {
        let mut h = [0u8; 2];
        reader.read_exact(&mut h).ok()?;
        let opcode = h[0] & 0x0f;
        let masked = (h[1] & 0x80) != 0;
        let mut len = (h[1] & 0x7f) as usize;
        if len == 126 {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).ok()?;
            len = u16::from_be_bytes(ext) as usize;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).ok()?;
            len = usize::try_from(u64::from_be_bytes(ext)).ok()?;
        }
        let mut mask = [0u8; 4];
        if masked {
            reader.read_exact(&mut mask).ok()?;
        }
        let mut data = vec![0u8; len];
        reader.read_exact(&mut data).ok()?;
        if masked {
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i & 3];
            }
        }
        if opcode == 0x8 {
            return None;
        }
        serde_json::from_slice(&data).ok()
    }

    fn write_ws_frame(writer: &mut impl Write, msg: &Value) {
        let payload = msg.to_string().into_bytes();
        let mut head = vec![0x81u8];
        if payload.len() < 126 {
            head.push(payload.len() as u8);
        } else {
            head.push(126);
            head.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        writer.write_all(&head).unwrap();
        writer.write_all(&payload).unwrap();
        writer.flush().unwrap();
    }

    fn spawn_paused_run(
        runner: &Path,
        home: &Path,
        store: &AutomationStore,
        automation_id: &str,
        run_id: &str,
        socket_path: &Path,
    ) -> (std::process::Child, mpsc::Sender<&'static str>, std::thread::JoinHandle<()>) {
        let _ = std::fs::remove_file(socket_path);
        let listener = UnixListener::bind(socket_path).unwrap();
        let (release_tx, release_rx) = mpsc::channel::<&'static str>();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
            stream.set_write_timeout(Some(Duration::from_secs(15))).unwrap();
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).unwrap();
                assert!(n > 0, "unexpected EOF in WebSocket handshake");
                if line == "\r\n" || line == "\n" {
                    break;
                }
            }
            writer
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
                .unwrap();
            writer.flush().unwrap();
            while let Some(msg) = read_ws_frame(&mut reader) {
                let Some(method) = msg.get("method").and_then(Value::as_str) else { continue };
                let Some(id) = msg.get("id") else { continue };
                match method {
                    "initialize" => write_ws_frame(&mut writer, &json!({"id": id, "result": {}})),
                    "configRequirements/read" => {
                        write_ws_frame(&mut writer, &json!({"id": id, "result": {"requirements": null}}));
                    }
                    "account/read" => {
                        write_ws_frame(&mut writer, &json!({"id": id, "result": {"account": null}}));
                    }
                    "thread/read" => write_ws_frame(
                        &mut writer,
                        &json!({"id": id, "result": {"thread": {"id": "thr-1", "status": {"type": "idle"}}}}),
                    ),
                    "thread/resume" => write_ws_frame(
                        &mut writer,
                        &json!({
                            "id": id,
                            "result": {
                                "thread": {"id": "thr-1", "status": {"type": "idle"}},
                                "sandbox": {"type": "readOnly"},
                                "approvalPolicy": "never"
                            }
                        }),
                    ),
                    "config/read" => write_ws_frame(
                        &mut writer,
                        &json!({"id": id, "result": {"config": {"sandbox_mode": "read-only"}, "origins": {}}}),
                    ),
                    "turn/start" => {
                        let client_id = msg["params"]["clientUserMessageId"].as_str().unwrap().to_owned();
                        write_ws_frame(
                            &mut writer,
                            &json!({"id": id, "result": {"turn": {"id": "turn-1", "status": "inProgress"}}}),
                        );
                        write_ws_frame(
                            &mut writer,
                            &json!({
                                "method": "item/started",
                                "params": {
                                    "threadId": "thr-1",
                                    "turnId": "turn-1",
                                    "item": {"type": "userMessage", "clientId": client_id}
                                }
                            }),
                        );
                        let final_text = release_rx.recv().unwrap();
                        write_ws_frame(
                            &mut writer,
                            &json!({
                                "method": "item/completed",
                                "params": {
                                    "threadId": "thr-1",
                                    "turnId": "turn-1",
                                    "item": {"type": "agentMessage", "text": final_text}
                                }
                            }),
                        );
                        write_ws_frame(
                            &mut writer,
                            &json!({
                                "method": "turn/completed",
                                "params": {
                                    "threadId": "thr-1",
                                    "turn": {"id": "turn-1", "status": "completed"}
                                }
                            }),
                        );
                        let _ = read_ws_frame(&mut reader);
                        break;
                    }
                    _ => write_ws_frame(&mut writer, &json!({"id": id, "result": {}})),
                }
            }
        });

        store
            .save_run(&RunRecord::starting(
                run_id,
                automation_id,
                NOW,
                NOW,
                Some("box-a".to_owned()),
            ))
            .unwrap();
        let child = Command::new(runner)
            .args([run_id, "--codex-home"])
            .arg(store.codex_home())
            .env("HOME", home)
            .env("CODEX_HOME", store.codex_home())
            .env("RAGON_APP_SERVER_SOCKET", socket_path)
            .spawn()
            .expect("spawn ragon-automation-run-one");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(rec) = store.load_run(automation_id, run_id)
                && rec.state == RunState::Running
                && rec.turn_id.as_deref() == Some("turn-1")
            {
                break;
            }
            assert!(Instant::now() < deadline, "runner did not reach Running state for {run_id}");
            std::thread::sleep(Duration::from_millis(10));
        }
        (child, release_tx, server)
    }

    let runner = build_runner_bin();
    let sock_dir = tempfile::Builder::new().prefix("rg-ws-").tempdir().unwrap();
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    std::fs::write(home.join("config.toml"), "[features]\nchat_heartbeats = true\n").unwrap();
    let store = AutomationStore::new(&home);
    let api = Arc::new(Api::new(
        store.clone(),
        "box-a",
        Arc::new(Control::default()),
        Arc::new(|| {}),
        Arc::new(|| false),
    ));
    let created = ask(
        &api,
        "POST",
        "/api/automations",
        json!({
            "id": "hb-pin",
            "kind": "heartbeat",
            "name": "hb-pin",
            "prompt": "Check chat status.",
            "status": "ACTIVE",
            "rrule": "RRULE:FREQ=MINUTELY;INTERVAL=5",
            "cwds": [],
            "model": null,
            "reasoning_effort": null,
            "target_thread_id": "thr-1",
            "destination": "thread"
        }),
    );
    assert_eq!(created.status, 201, "{:?}", created.body);

    // Interleaving 1: pin while the run is active, then let the runner complete.
    let (mut child1, release1, server1) =
        spawn_paused_run(&runner, &home, &store, "hb-pin", "run-1", &sock_dir.path().join("s1.sock"));
    let pin1 = ask(&api, "POST", "/api/automations/runs/run-1/pin", json!({"value": true}));
    assert_eq!(pin1.status, 200, "{:?}", pin1.body);
    assert!(store.load_run("hb-pin", "run-1").unwrap().pinned);
    release1.send("First completed result.").unwrap();
    assert!(child1.wait().unwrap().success());
    server1.join().unwrap();
    let stored1 = store.load_run("hb-pin", "run-1").unwrap();

    // Interleaving 2: hold the store lock so a concurrent mark waits on it (after its unlocked read
    // on unfixed code, or before a locked mark on fixed code), finish the run on a fresh lock file,
    // then let the mark finish.
    let (mut child2, release2, server2) =
        spawn_paused_run(&runner, &home, &store, "hb-pin", "run-2", &sock_dir.path().join("s2.sock"));
    let lock_path = store.codex_home().join("ragon-automations/.lock");
    let hold = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .unwrap();
    hold.lock().unwrap();
    #[cfg(target_os = "linux")]
    let hold_id = {
        use std::os::unix::fs::MetadataExt as _;
        let meta = hold.metadata().unwrap();
        (meta.dev(), meta.ino())
    };
    let api_for_mark = api.clone();
    let mark_thread = std::thread::spawn(move || {
        ask(&api_for_mark, "POST", "/api/automations/runs/run-2/pin", json!({"value": true}))
    });
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt as _;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let count = std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter(|entry| {
                    std::fs::metadata(entry.path())
                        .is_ok_and(|meta| (meta.dev(), meta.ino()) == hold_id)
                })
                .count();
            if count >= 2 {
                break;
            }
            assert!(Instant::now() < deadline, "mark thread did not open store lock");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    #[cfg(not(target_os = "linux"))]
    std::thread::sleep(Duration::from_millis(100));

    std::fs::remove_file(&lock_path).unwrap();
    release2.send("Second completed result.").unwrap();
    assert!(child2.wait().unwrap().success());
    server2.join().unwrap();
    let mid2 = store.load_run("hb-pin", "run-2").unwrap();
    assert_eq!(
        (mid2.state, mid2.final_message.as_deref()),
        (RunState::Done, Some("Second completed result."))
    );

    let _ = hold.unlock();
    drop(hold);
    let pin2 = mark_thread.join().unwrap();
    assert_eq!(pin2.status, 200, "{:?}", pin2.body);
    let stored2 = store.load_run("hb-pin", "run-2").unwrap();

    assert_eq!(
        (
            stored1.state,
            stored1.final_message.as_deref(),
            stored1.pinned,
            stored2.state,
            stored2.final_message.as_deref(),
            stored2.pinned,
        ),
        (
            RunState::Done,
            Some("First completed result."),
            true,
            RunState::Done,
            Some("Second completed result."),
            true,
        ),
        "run-1={stored1:?}, run-2={stored2:?}"
    );
}

/// The form previews the next runs in the zone of the scheduler that runs them (bug #6387).
#[test]
fn the_list_names_the_zone_of_the_schedules_this_machine_runs() {
    let rig = rig();
    let zone = ragon_automations_sched::host::local_timezone();
    let empty = call(&rig, "GET", "/api/automations", &[], Value::Null);
    assert_eq!(empty.body["timezone"], json!(zone), "a new automation has no row to read it from: {:?}", empty.body);

    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("mine")).status, 201);
    let mut theirs = standalone("theirs");
    theirs["sidecar"] = json!({"node": "box-b"});
    assert_eq!(call(&rig, "POST", "/api/automations", &[], theirs).status, 201);

    let listed = call(&rig, "GET", "/api/automations", &[], Value::Null);
    let view = |id: &str| listed.body["automations"].as_array().unwrap().iter().find(|view| view["id"] == id).unwrap().clone();
    assert_eq!(view("mine")["timezone"], json!(zone));
    assert_eq!(view("theirs")["timezone"], Value::Null, "another machine runs it: its zone is not this one's");
}

#[tokio::test]
async fn local_automation_survives_first_node_identity() {
    use std::time::{Duration, Instant};

    use ragon_automations::{AutomationFile, RunState, Sidecar};
    use ragon_automations_sched::engine::{Machine, Scheduler, SessionPool, Settings};
    use ragon_automations_sched::host::{acquire_instance_lock, machine_name};
    use ragon_automations_sched::serve::prepare_on;

    if std::env::var("RAGON_AUTOMATIONS_NODE").ok().is_some_and(|v| !v.trim().is_empty()) {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "local_automation_survives_first_node_identity", "--include-ignored", "--nocapture"])
            .env_remove("RAGON_AUTOMATIONS_NODE")
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(child.status.success(), "{said}");
        return;
    }

    struct ReadyMachine {
        started: Vec<String>,
    }

    impl Machine for ReadyMachine {
        fn running(&self, _night: bool) -> usize {
            self.started.len()
        }
        fn automation_running(&self, id: &str) -> bool {
            self.started.iter().any(|started| started == id)
        }
        fn benchmark(&self) -> Option<String> {
            None
        }
        fn session_pool(&self) -> SessionPool {
            SessionPool::Known(3)
        }
        fn model_up(&self) -> bool {
            true
        }
        fn project_problem(&self, _file: &AutomationFile) -> Option<String> {
            None
        }
        fn start(&mut self, file: &AutomationFile, _sidecar: &Sidecar, _record: &RunRecord) -> Result<(), String> {
            self.started.push(file.id.clone());
            Ok(())
        }
    }

    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let codex_home = home.join(".ragon");
    assert_eq!(machine_name(&home), "local");

    // Create a local automation before any node ID exists, plus an explicitly foreign one.
    {
        let (_prepared, api) = prepare_on("linux", codex_home.clone(), home.clone(), Arc::new(|| false));
        let created = ask(&api, "POST", "/api/automations", standalone("local-before-id"));
        assert_eq!(created.status, 201, "{:?}", created.body);
        assert_eq!(created.body["automation"]["sidecar"]["node"], "local");
        assert_eq!(created.body["automation"]["foreign"], false);

        let mut foreign = standalone("peer-owned");
        foreign["sidecar"] = json!({"node": "peer-node-2"});
        let foreign_created = ask(&api, "POST", "/api/automations", foreign);
        assert_eq!(foreign_created.status, 201, "{:?}", foreign_created.body);
        assert_eq!(foreign_created.body["automation"]["foreign"], true);

        // A run of that time names the machine as it was called then.
        let mut ended = RunRecord::starting("run-before-id", "local-before-id", NOW - 2, NOW - 2, Some("local".to_owned()));
        ended.state = RunState::Done;
        ended.ended_at_ms = Some(NOW - 1);
        AutomationStore::new(&codex_home).save_run(&ended).unwrap();
    }

    // Assign the machine its first stable node ID and reopen the local scheduler and API.
    let dreamference_dir = home.join(".config/dreamference");
    std::fs::create_dir_all(&dreamference_dir).unwrap();
    std::fs::write(dreamference_dir.join("node-id"), "11111111-1111-4111-8111-111111111111\n").unwrap();
    let assigned_id = machine_name(&home);
    assert_eq!(assigned_id, "11111111-1111-4111-8111-111111111111");

    let (prepared, _api) = prepare_on("linux", codex_home.clone(), home.clone(), Arc::new(|| false));
    let handle = prepared.start_with_runner_path(codex_home.join("no-runner"), None);
    handle.stop();
    let lock_path = AutomationStore::new(&codex_home).sidecars_root().join(".scheduler.lock");
    let stop_deadline = Instant::now() + Duration::from_secs(5);
    while acquire_instance_lock(&lock_path).is_none() {
        assert!(Instant::now() < stop_deadline, "prepared scheduler loop did not release lock");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let store = AutomationStore::new(&codex_home);
    let mut scheduler = Scheduler::new(
        store.clone(),
        Settings::load(&codex_home, assigned_id.clone(), "UTC".to_owned()),
    );
    let control = Arc::new(Control::default());
    // The test drives this scheduler directly after stopping the prepared loop.
    let api = Api::new(store, assigned_id, control.clone(), Arc::new(|| {}), Arc::new(|| false));
    let mut machine = ReadyMachine { started: Vec::new() };
    scheduler.tick(&mut machine, &control, NOW).unwrap();

    let listed = ask(&api, "GET", "/api/automations", Value::Null);
    assert_eq!(listed.status, 200, "{:?}", listed.body);
    let items = listed.body["automations"].as_array().unwrap();
    let local_view = items.iter().find(|item| item["id"] == "local-before-id").unwrap().clone();
    let foreign_view = items.iter().find(|item| item["id"] == "peer-owned").unwrap().clone();

    // Advance one hour so the hourly automation is due on the timer.
    scheduler.tick(&mut machine, &control, NOW + 3_600_000).unwrap();

    // Verify explicitly foreign sidecars remain refused after first node ID assignment.
    for (method, path) in [
        ("PATCH", "/api/automations/peer-owned"),
        ("DELETE", "/api/automations/peer-owned"),
        ("POST", "/api/automations/peer-owned/run"),
    ] {
        let refused = ask(&api, method, path, json!({"name": "Still theirs"}));
        assert_eq!(refused.status, 409, "{method} {path}: {:?}", refused.body);
        assert_eq!(refused.body["error"], "owned by peer-node-2");
    }
    assert_eq!(foreign_view["foreign"], true);
    assert!(foreign_view["next_due_ms"].is_null(), "{foreign_view:?}");

    // The pre-existing local automation stays local, gets scheduled on the timer, and accepts
    // Run now, update and delete.
    let run_now = ask(&api, "POST", "/api/automations/local-before-id/run", Value::Null);
    let patched = ask(&api, "PATCH", "/api/automations/local-before-id", json!({"name": "Adopted local"}));
    let old_run = ask(&api, "POST", "/api/automations/runs/run-before-id/pin", Value::Null);
    let deleted = ask(&api, "DELETE", "/api/automations/local-before-id", Value::Null);

    assert_eq!(
        run_now.status,
        202,
        "Run now failed: {:?}, view={local_view:?}, timer_started={:?}",
        run_now.body,
        machine.started
    );
    assert_eq!(local_view["foreign"], false, "{local_view:?}");
    assert!(local_view["next_due_ms"].as_i64().is_some(), "timer dropped next_due_ms: {local_view:?}");
    assert_eq!(machine.started, vec!["local-before-id".to_owned()]);
    assert_eq!(patched.status, 200, "{:?}", patched.body);
    assert_eq!(old_run.status, 200, "{:?}", old_run.body);
    assert_eq!(deleted.status, 200, "{:?}", deleted.body);
}

#[test]
fn the_first_identity_takes_over_once_and_only_from_a_stopped_scheduler() {
    use ragon_automations::Sidecar;
    use ragon_automations_sched::engine::{Scheduler, Settings};
    use ragon_automations_sched::host::{HostMachine, acquire_instance_lock};
    use ragon_automations_sched::serve::prepare_on;

    let dir = TempDir::new().unwrap();
    let codex_home = dir.path().join(".ragon");
    let store = AutomationStore::new(&codex_home);
    let owner = |id: &str| store.load(id).unwrap().sidecar.node.unwrap();
    let made_as = |id: &str, node: &str| {
        let sidecar = Sidecar { node: Some(node.to_owned()), ..Sidecar::default() };
        let api = Api::new(store.clone(), node.to_owned(), Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false));
        assert_eq!(ask(&api, "POST", "/api/automations", standalone(id)).status, 201);
        store.save_sidecar(id, &sidecar).unwrap();
    };
    let start = |name: &str| {
        let mut scheduler = Scheduler::new(store.clone(), Settings::new(name, "UTC"));
        let mut machine = HostMachine::new(dir.path(), &codex_home);
        scheduler.tick(&mut machine, &Control::default(), NOW).unwrap();
    };

    made_as("before", "local");
    made_as("theirs", "box-b");
    start("local");
    assert_eq!(owner("before"), "local");

    // A loop that still runs without an identity keeps its entries.
    std::fs::create_dir_all(dir.path().join(".config/dreamference")).unwrap();
    std::fs::write(dir.path().join(".config/dreamference/node-id"), "box-a\n").unwrap();
    let lock = acquire_instance_lock(&store.sidecars_root().join(".scheduler.lock")).expect("no loop runs");
    drop(prepare_on("linux", codex_home.clone(), dir.path().to_path_buf(), Arc::new(|| false)));
    assert_eq!(owner("before"), "local");
    drop(lock);

    start("box-a");
    assert_eq!((owner("before"), owner("theirs")), ("box-a".to_owned(), "box-b".to_owned()));

    // Only the first identity, once: neither a later start nor a second identity takes an entry.
    made_as("copied", "local");
    start("box-a");
    start("box-c");
    assert_eq!((owner("before"), owner("copied")), ("box-a".to_owned(), "local".to_owned()));
}

/// A machine whose automations were made before it had a node identity, and the identity it gets.
struct BeforeIdentity {
    dir: TempDir,
    store: AutomationStore,
}

impl BeforeIdentity {
    fn new(ids: &[&str]) -> Self {
        let dir = TempDir::new().unwrap();
        let store = AutomationStore::new(dir.path().join(".ragon"));
        let made = Self { dir, store };
        for id in ids {
            made.add(id);
        }
        made
    }

    fn api(&self, machine: &str) -> Api {
        Api::new(self.store.clone(), machine, Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false))
    }

    fn add(&self, id: &str) {
        assert_eq!(ask(&self.api("local"), "POST", "/api/automations", standalone(id)).status, 201);
        assert_eq!(self.owner(id), "local");
    }

    fn owner(&self, id: &str) -> String {
        self.store.load(id).unwrap().sidecar.node.unwrap()
    }

    fn assign(&self, identity: &str) {
        let folder = self.dir.path().join(".config/dreamference");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("node-id"), identity).unwrap();
    }

    /// The first tick of a scheduler of this name.
    fn start(&self, name: &str) {
        use ragon_automations_sched::engine::{Scheduler, Settings};
        let mut machine = ragon_automations_sched::host::HostMachine::new(self.dir.path(), self.store.codex_home());
        let mut scheduler = Scheduler::new(self.store.clone(), Settings::new(name, "UTC"));
        scheduler.tick(&mut machine, &Control::default(), NOW).unwrap();
    }

    /// Runs `work` while the test holds the store's writer lock, and `meanwhile` once `work` has read
    /// what it reads before the lock.
    fn while_it_waits_for_the_store(&self, work: impl FnOnce() + Send, meanwhile: impl FnOnce()) {
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(self.store.lock_path()).unwrap();
        lock.lock().unwrap();
        std::thread::scope(|scope| {
            let working = scope.spawn(work);
            std::thread::sleep(std::time::Duration::from_secs(1));
            assert!(!working.is_finished(), "nothing waited for the store's lock");
            meanwhile();
            lock.unlock().unwrap();
        });
    }

    fn write_sidecar(&self, id: &str, text: &str) {
        std::fs::write(self.store.sidecar_toml_path(id), text).unwrap();
    }
}

#[test]
fn a_change_made_while_the_first_identity_takes_over_is_kept() {
    let machine = BeforeIdentity::new(&["edited", "given-away", "plain"]);
    machine.assign("box-a");
    machine.while_it_waits_for_the_store(
        || machine.start("box-a"),
        || {
            machine.write_sidecar("edited", "node = \"local\"\nrun_in = \"local\"\n");
            machine.write_sidecar("given-away", "node = \"box-b\"\n");
        },
    );
    let edited = machine.store.load("edited").unwrap().sidecar;
    assert_eq!(edited.run_in, Some(ragon_automations::RunMode::Local), "the edit was lost");
    assert_eq!(edited.node.as_deref(), Some("box-a"));
    assert_eq!(machine.owner("given-away"), "box-b");
    assert_eq!(machine.owner("plain"), "box-a");
}

#[test]
fn a_writer_from_before_the_first_identity_does_not_give_the_automation_back() {
    let machine = BeforeIdentity::new(&["patched", "saved"]);
    let old_api = machine.api("local");
    let old_sidecar = machine.store.load("saved").unwrap().sidecar;

    // The old process read the entry, and the take-over is done before it writes.
    machine.while_it_waits_for_the_store(
        || {
            let answer = ask(&old_api, "PATCH", "/api/automations/patched", json!({"sidecar": {"run_in": "local"}}));
            assert_eq!(answer.status, 200, "{:?}", answer.body);
        },
        || machine.write_sidecar("patched", "node = \"box-a\"\n"),
    );
    let patched = machine.store.load("patched").unwrap().sidecar;
    assert_eq!(patched.node.as_deref(), Some("box-a"), "the old name came back");
    assert_eq!(patched.run_in, Some(ragon_automations::RunMode::Local), "the change was lost");

    // `ragon automations edit` writes the sidecar it read before the editor was opened.
    machine.assign("box-a");
    machine.start("box-a");
    machine.store.save_sidecar("saved", &old_sidecar).unwrap();
    assert_eq!(machine.owner("saved"), "box-a");
}

#[test]
fn an_automation_that_could_not_be_read_is_taken_over_at_a_later_start() {
    let machine = BeforeIdentity::new(&["broken", "fine"]);
    let settings = std::fs::read_to_string(machine.store.sidecar_toml_path("broken")).unwrap();
    machine.write_sidecar("broken", "node = ");
    machine.assign("box-a");
    machine.start("box-a");
    assert_eq!(machine.owner("fine"), "box-a");

    machine.write_sidecar("broken", &settings);
    machine.add("copied-later");
    machine.start("box-c");
    assert_eq!(machine.owner("broken"), "local", "only the first identity takes it over");
    machine.start("box-a");
    assert_eq!(machine.owner("broken"), "box-a");
    assert_eq!(machine.owner("copied-later"), "local", "it was not there at the first identity");
}

#[test]
fn a_name_set_for_one_start_is_not_the_first_identity() {
    use ragon_automations_sched::host::machine_name;
    use ragon_automations_sched::serve::prepare_on;

    const HOME: &str = "RAGON_TEST_ONE_START_HOME";
    if let Some(home) = std::env::var_os(HOME).map(std::path::PathBuf::from) {
        let codex_home = home.join(".ragon");
        drop(prepare_on("linux", codex_home.clone(), home.clone(), Arc::new(|| false)));
        let mut machine = ragon_automations_sched::host::HostMachine::new(&home, &codex_home);
        let settings = ragon_automations_sched::engine::Settings::new(machine_name(&home), "UTC");
        assert_eq!(settings.machine, "for-one-start");
        ragon_automations_sched::engine::Scheduler::new(AutomationStore::new(&codex_home), settings)
            .tick(&mut machine, &Control::default(), NOW)
            .unwrap();
        return;
    }

    let machine = BeforeIdentity::new(&["mine"]);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_name_set_for_one_start_is_not_the_first_identity", "--nocapture"])
        .env("RAGON_AUTOMATIONS_NODE", "for-one-start")
        .env(HOME, machine.dir.path())
        .output()
        .unwrap();
    assert!(child.status.success(), "{}", String::from_utf8_lossy(&child.stderr));

    machine.assign("box-a");
    machine.start("box-a");
    assert_eq!(machine.owner("mine"), "box-a");
}

/// A live scheduler of the machine's store that takes nothing: its loop ticks once and is then not driven.
fn idle_scheduler(machine: &BeforeIdentity) -> tokio::runtime::Runtime {
    use ragon_automations_sched::engine::Settings;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let codex_home = machine.store.codex_home();
        let host = ragon_automations_sched::host::HostMachine::new(machine.dir.path(), codex_home);
        ragon_automations_sched::serve::spawn(codex_home.to_path_buf(), Settings::new("local", "UTC"), host);
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !machine.store.scheduler_state_path().exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the scheduler did not tick");
    });
    runtime
}

/// Asks for a run of `asked` through the API, with a `Control` of its own as another process has.
fn run_now_elsewhere(machine: &BeforeIdentity) -> u16 {
    ask(&machine.api("local"), "POST", "/api/automations/asked/run", Value::Null).status
}

#[test]
fn a_waiting_run_request_is_seen_by_every_entry_point() {
    use ragon_automations_sched::engine::leave_run_request;

    let machine = BeforeIdentity::new(&["asked"]);
    let _scheduler = idle_scheduler(&machine);
    let codex_home = machine.store.codex_home();
    assert!(leave_run_request(codex_home, "asked", NOW).expect("the loop runs").is_ok());
    assert_eq!(run_now_elsewhere(&machine), 409);
    std::fs::remove_dir_all(machine.store.sidecars_root().join(".requests")).unwrap();
    assert_eq!(run_now_elsewhere(&machine), 202);
    assert!(leave_run_request(codex_home, "asked", NOW).expect("the loop runs").is_err());
}

#[test]
fn run_requests_at_the_same_moment_are_admitted_once() {
    use ragon_automations_sched::engine::leave_run_request;

    let machine = BeforeIdentity::new(&["asked"]);
    let _scheduler = idle_scheduler(&machine);
    let codex_home = machine.store.codex_home();
    let requests = machine.store.sidecars_root().join(".requests");
    for round in 0..50 {
        let (together, accepted) = (std::sync::Barrier::new(8), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for caller in 0..8 {
                let (together, accepted, machine) = (&together, &accepted, &machine);
                scope.spawn(move || {
                    together.wait();
                    let taken = if caller % 2 == 0 {
                        leave_run_request(codex_home, "asked", NOW).expect("the loop runs").is_ok()
                    } else {
                        run_now_elsewhere(machine) == 202
                    };
                    accepted.fetch_add(usize::from(taken), Ordering::SeqCst);
                });
            }
        });
        assert_eq!(accepted.into_inner(), 1, "round {round}");
        assert_eq!(std::fs::read_dir(&requests).unwrap().count(), 1, "round {round}");
        std::fs::remove_dir_all(&requests).unwrap();
    }
}

// Tracker #2661: a scheduler that was stopped runs nothing more, so its API takes no "run now" any more.
#[tokio::test]
async fn a_run_now_is_refused_after_the_scheduler_has_stopped() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let (prepared, api) = ragon_automations_sched::serve::prepare_on(std::env::consts::OS, home.clone(), home.clone(), Arc::new(|| false));
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    assert_eq!(ask(&api, "POST", "/api/automations", paused("later")).status, 201);
    handle.stop();
    let refused = async {
        while ask(&api, "POST", "/api/automations/later/run", Value::Null).status != 503 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), refused).await.expect("the stopped scheduler still takes runs");
}

// Tracker #2661: nobody holds the scheduler's lock and it cannot be taken, so no loop would take the run up.
#[tokio::test]
async fn a_run_now_is_refused_while_the_scheduler_cannot_take_its_lock() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let lock = AutomationStore::new(&home).sidecars_root().join(".scheduler.lock");
    std::fs::create_dir_all(&lock).unwrap();
    let (prepared, api) = ragon_automations_sched::serve::prepare_on(std::env::consts::OS, home.clone(), home.clone(), Arc::new(|| false));
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    assert_eq!(ask(&api, "POST", "/api/automations", paused("later")).status, 201);
    let refused = ask(&api, "POST", "/api/automations/later/run", Value::Null);
    assert_eq!(refused.status, 503, "{:?}", refused.body);
    std::fs::remove_dir(&lock).unwrap();
    let taken = async {
        while ask(&api, "POST", "/api/automations/later/run", Value::Null).status != 202 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), taken).await.expect("runs are taken again once the lock is");
    handle.stop();
}

// Tracker #2661: while another scheduler holds the lock its standby takes runs, and runs them itself after the handover.
#[tokio::test]
async fn a_standby_takes_a_run_now_and_runs_it_after_the_handover() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let store = AutomationStore::new(&home);
    let holder = ragon_automations_sched::host::acquire_instance_lock(&store.sidecars_root().join(".scheduler.lock")).expect("no other scheduler");
    let live = std::fs::File::create(store.sidecars_root().join(".scheduler.live")).unwrap();
    live.lock().unwrap();
    let (prepared, api) = ragon_automations_sched::serve::prepare_on(std::env::consts::OS, home.clone(), home.clone(), Arc::new(|| false));
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    assert_eq!(ask(&api, "POST", "/api/automations", paused("later")).status, 201);
    let accepted = ask(&api, "POST", "/api/automations/later/run", Value::Null);
    assert_eq!(accepted.status, 202, "{:?}", accepted.body);
    let run_id = accepted.body["run_id"].as_str().unwrap().to_owned();
    let taken_up = || {
        store.load_run("later", &run_id).is_ok()
            || std::fs::read_to_string(store.sidecars_root().join("queue.json")).is_ok_and(|queue| queue.contains(&run_id))
    };
    assert!(!taken_up(), "the standby itself runs nothing");
    drop(live);
    drop(holder);
    let handover = async {
        while !taken_up() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), handover).await.expect("the standby takes the run up");
    handle.stop();
}

// #2661: an earlier observation of a holder cannot admit a request after the lock is lost.
#[tokio::test]
async fn a_standby_refuses_run_now_if_the_lock_becomes_unusable() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let store = AutomationStore::new(&home);
    let lock = store.sidecars_root().join(".scheduler.lock");
    let holder = ragon_automations_sched::host::acquire_instance_lock(&lock).unwrap();
    let live = std::fs::File::create(store.sidecars_root().join(".scheduler.live")).unwrap();
    live.lock().unwrap();
    let (prepared, api) = ragon_automations_sched::serve::prepare_on(
        std::env::consts::OS, home.clone(), home.clone(), Arc::new(|| false),
    );
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    assert_eq!(ask(&api, "POST", "/api/automations", paused("later")).status, 201);
    drop(live);
    drop(holder);
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    // The current-thread runtime has given the standby no chance to retry the lock.
    let response = ask(&api, "POST", "/api/automations/later/run", Value::Null);
    assert_eq!(response.status, 503, "{:?}", response.body);
    assert!(!store.sidecars_root().join(".requests").exists());
    handle.stop();
}
