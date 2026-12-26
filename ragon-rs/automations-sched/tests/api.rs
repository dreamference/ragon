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
    fn views(&self) -> Result<Vec<Value>, ApiResponse> {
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

// Bug #2719: a task handed to a paired node and not back yet has no result to show.
#[test]
fn a_night_task_sent_to_a_paired_node_is_not_a_failed_run() {
    let rig = rig();
    write_night_task(&rig, "20261205-0100-snt", "sent");
    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    assert_eq!(listed.body["runs"].as_array().unwrap().len(), 0, "{:?}", listed.body);
}

/// The record that a release before 0.9.12 stored for a task on its way to a paired node: "failed", with the error "sent".
fn store_old_sent_record(rig: &Rig, task_id: &str) -> std::path::PathBuf {
    write_night_task(rig, task_id, "stalled");
    let run_id = format!("night-{task_id}");
    let marked = call(rig, "POST", &format!("/api/automations/runs/{run_id}/pin"), &[], json!({ "value": true }));
    assert_eq!(marked.status, 200, "{:?}", marked.body);
    let mut old = rig.store.load_run("night-shift", &run_id).unwrap();
    old.error = Some("sent".to_owned());
    (old.read, old.archived) = (true, true);
    rig.store.save_run(&old).unwrap();
    rig.store.runs_dir("night-shift").join(format!("{run_id}.json"))
}

// Bug #2719: the stored "sent" failure is no result, neither in the list nor for one run, and the person's marks stay on it.
#[test]
fn an_old_stored_sent_failure_is_not_shown_while_the_task_is_away() {
    let rig = rig();
    let task_id = "20261205-0100-osf";
    let path = store_old_sent_record(&rig, task_id);
    for status in ["sent", "running", "queued"] {
        write_night_task(&rig, task_id, status);
        let before = std::fs::read(&path).unwrap();
        let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
        assert_eq!(listed.body["runs"].as_array().unwrap().len(), 0, "{status}: {:?}", listed.body);
        let one = call(&rig, "POST", &format!("/api/automations/runs/night-{task_id}/read"), &[], json!({ "value": false }));
        assert_eq!(one.status, 404, "{status}: {:?}", one.body);
        assert_eq!(std::fs::read(&path).unwrap(), before, "{status}: the stored marks");
    }
}

// Bug #2719: a real failure that ends in the same second as the hand-over replaces it, and the pin stays.
#[test]
fn the_result_of_a_sent_task_replaces_the_old_stored_failure_on_both_read_paths() {
    for (status, state, error) in [("stalled", "failed", json!("stalled")), ("done", "done", Value::Null)] {
        for listed in [true, false] {
            let rig = rig();
            let task_id = "20261205-0100-osr";
            store_old_sent_record(&rig, task_id);
            write_night_task(&rig, task_id, status);
            let run = if listed {
                let answer = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
                assert_eq!(answer.body["runs"].as_array().unwrap().len(), 1, "{:?}", answer.body);
                answer.body["runs"][0].clone()
            } else {
                let path = format!("/api/automations/runs/night-{task_id}/pin");
                call(&rig, "POST", &path, &[], json!({ "value": true })).body["run"].clone()
            };
            let case = format!("{status}, listed {listed}: {run}");
            assert_eq!((&run["state"], &run["error"]), (&json!(state), &error), "{case}");
            assert_eq!((&run["pinned"], &run["read"], &run["archived"]), (&json!(true), &json!(false), &json!(false)), "{case}");
        }
    }
}

// Bug #2719: the task was cleared away before anybody looked again; its result is in the archive.
#[test]
fn the_result_of_an_archived_task_replaces_the_old_stored_failure() {
    let rig = rig();
    let task_id = "20261205-0100-osa";
    store_old_sent_record(&rig, task_id);
    write_night_task(&rig, task_id, "done");
    let night = rig.store.codex_home().join("night");
    std::fs::create_dir_all(night.join("archive/tasks")).unwrap();
    let name = format!("{task_id}.json");
    std::fs::rename(night.join("tasks").join(&name), night.join("archive/tasks").join(&name)).unwrap();
    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    assert_eq!(listed.body["runs"][0]["state"], "done", "{:?}", listed.body);
}

// Bug #2719: marks put on the real result are not undone by later reads.
#[test]
fn a_person_can_mark_the_result_that_replaced_the_old_stored_failure() {
    let rig = rig();
    let task_id = "20261205-0100-osm";
    store_old_sent_record(&rig, task_id);
    write_night_task(&rig, task_id, "stalled");
    let marked = call(&rig, "POST", &format!("/api/automations/runs/night-{task_id}/read"), &[], json!({ "value": true }));
    assert_eq!(marked.status, 200, "{:?}", marked.body);
    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    let run = &listed.body["runs"][0];
    assert_eq!((&run["error"], &run["read"], &run["pinned"]), (&json!("stalled"), &json!(true), &json!(true)), "{run}");
}

// Bug #2719: the task comes back between two reads of one request, or is handed over again. Whichever state a read
// saw, "failed: sent" is none of them, in the list and for one run.
#[test]
fn a_task_that_changes_while_it_is_read_never_shows_the_old_stored_failure() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let rig = rig();
    let task_id = "20261205-0100-osc";
    let record = store_old_sent_record(&rig, task_id);
    let stored = std::fs::read(&record).unwrap();
    let task = rig.store.codex_home().join(format!("night/tasks/{task_id}.json"));
    let texts = ["sent", "done"].map(|status| {
        write_night_task(&rig, task_id, status);
        std::fs::read(&task).unwrap()
    });
    let stop = AtomicBool::new(false);
    let wrong = std::thread::scope(|scope| {
        scope.spawn(|| {
            let next = task.with_extension("next");
            for text in texts.iter().cycle() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::fs::write(&next, text).unwrap();
                // Windows refuses to replace a file that is being read.
                let _ = std::fs::rename(&next, &task);
            }
        });
        let old = |run: &Value| run["error"] == "sent";
        let wrong = (0..20_000).find_map(|_| {
            let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
            listed.body["runs"].as_array().unwrap().iter().find(|run| old(run)).cloned().or_else(|| {
                // The mark saves the run that was looked up; the old record is put back for the next round.
                let one = call(&rig, "POST", &format!("/api/automations/runs/night-{task_id}/pin"), &[], json!({ "value": true }));
                std::fs::write(&record, &stored).unwrap();
                old(&one.body["run"]).then(|| one.body["run"].clone())
            })
        });
        stop.store(true, Ordering::Relaxed);
        wrong
    });
    assert!(wrong.is_none(), "{wrong:?}");
}

// Bug #2719: nothing is known about a task whose file cannot be read, so its old record is no result either.
#[test]
fn an_old_stored_sent_failure_is_not_shown_while_its_task_cannot_be_read() {
    let rig = rig();
    let task_id = "20261205-0100-osu";
    let record = store_old_sent_record(&rig, task_id);
    let before = std::fs::read(&record).unwrap();
    std::fs::write(rig.store.codex_home().join(format!("night/tasks/{task_id}.json")), "{ \"status\": \"se").unwrap();
    let listed = call(&rig, "GET", "/api/automations/runs", &[], Value::Null);
    assert_eq!(listed.body["runs"].as_array().unwrap().len(), 0, "{:?}", listed.body);
    let one = call(&rig, "POST", &format!("/api/automations/runs/night-{task_id}/read"), &[], json!({ "value": true }));
    assert_eq!(one.status, 404, "{:?}", one.body);
    assert_eq!(std::fs::read(&record).unwrap(), before);
}

// Bug #2661: a scheduler that cannot take its lock dispatches nothing, on every system; the request is refused, not lost.
#[tokio::test]
async fn a_run_now_is_accepted_only_while_the_scheduler_holds_its_lock() {
    for system in ["linux", "windows"] {
        let dir = TempDir::new().unwrap();
        let home = dir.path().to_path_buf();
        let lock = home.join("ragon-automations/.scheduler.lock");
        std::fs::create_dir_all(&lock).unwrap();
        let (prepared, api) = ragon_automations_sched::serve::prepare_on(system, home.clone(), home.clone(), Arc::new(|| false));
        let seed = Api::open(&home, ragon_automations_sched::host::machine_name(&home), Arc::default(), Arc::new(|| {}), Arc::new(|| false));
        assert_eq!(ask(&seed, "POST", "/api/automations", paused("was-paused")).status, 201);
        let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
        let run = || ask(&api, "POST", "/api/automations/was-paused/run", Value::Null).status;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(run(), 503, "{system}: the lock cannot be taken");
        std::fs::remove_dir(&lock).unwrap();
        handle.wake();
        let mut left = 750;
        while run() != 202 {
            left -= 1;
            assert!(left > 0, "{system}: the scheduler has its lock and still refuses");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        handle.stop();
        let mut left = 500;
        while ragon_automations_sched::host::scheduler_runs(&home.join("ragon-automations")) {
            left -= 1;
            assert!(left > 0, "{system}: the scheduler does not end");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(run(), 503, "{system}: the lock is released");
    }
}

// Bug #2682: a run accepted just before the scheduler ends is kept for the next start under its id.
#[tokio::test]
async fn a_run_accepted_as_the_scheduler_ends_is_not_lost() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let root = home.join("ragon-automations");
    let mut accepted = Vec::new();
    // Whether the loop hears of the request or of its end first is open, so it is asked for a few times.
    for round in 0..12 {
        let (prepared, api) = ragon_automations_sched::serve::prepare_on("linux", home.clone(), home.clone(), Arc::new(|| false));
        let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
        if round == 0 {
            assert_eq!(ask(&api, "POST", "/api/automations", paused("was-paused")).status, 201);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let answer = ask(&api, "POST", "/api/automations/was-paused/run", Value::Null);
        handle.stop();
        assert_eq!(answer.status, 202, "{:?}", answer.body);
        accepted.push(answer.body["run_id"].as_str().unwrap().to_owned());
        let mut left = 500;
        while ragon_automations_sched::host::scheduler_runs(&root) {
            left -= 1;
            assert!(left > 0, "the scheduler does not end");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    let queue = std::fs::read_to_string(root.join("queue.json")).unwrap_or_default();
    for id in accepted {
        let recorded = root.join(format!("was-paused/runs/{id}.json")).exists();
        assert!(recorded || queue.contains(&id), "{id} was accepted and is gone");
    }
}

// Bug #2682: the same while the queue can neither be read nor written: the request ends with a record that says so.
#[tokio::test]
async fn a_run_accepted_while_the_queue_cannot_be_read_has_its_record_after_the_end() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let root = home.join("ragon-automations");
    std::fs::create_dir_all(root.join("queue.json")).unwrap();
    let (prepared, api) = ragon_automations_sched::serve::prepare_on("linux", home.clone(), home.clone(), Arc::new(|| false));
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    assert_eq!(ask(&api, "POST", "/api/automations", paused("was-paused")).status, 201);
    let answer = ask(&api, "POST", "/api/automations/was-paused/run", Value::Null);
    assert_eq!(answer.status, 202, "{:?}", answer.body);
    handle.stop();
    let mut left = 500;
    while ragon_automations_sched::host::scheduler_runs(&root) {
        left -= 1;
        assert!(left > 0, "the scheduler does not end");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(root.join("queue.json").is_dir());
    let record = std::fs::read_to_string(root.join(format!("was-paused/runs/{}.json", answer.body["run_id"].as_str().unwrap()))).expect("a record of the accepted run");
    let record: Value = serde_json::from_str(&record).unwrap();
    assert_eq!((&record["state"], &record["archived"]), (&json!("skipped"), &json!(false)), "{record}");
    assert!(record["error"].as_str().is_some_and(|why| why.contains("queue.json")), "{record}");
}

// Bug #2661: a scheduler that has ended is admitted no more: nothing is saved, resumed or accepted to run.
#[tokio::test]
async fn windows_says_nothing_runs_again_once_the_scheduler_has_ended() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().to_path_buf();
    let (prepared, api) = ragon_automations_sched::serve::prepare_on("windows", home.clone(), home.clone(), Arc::new(|| false));
    let handle = prepared.start_with_runner_path(home.join("no-runner"), None);
    assert_eq!(ask(&api, "POST", "/api/automations", paused("was-paused")).status, 201);
    handle.stop();
    let mut left = 500;
    while ask(&api, "GET", "/api/automations", Value::Null).body.get("not_run_here").is_none() {
        left -= 1;
        assert!(left > 0, "the API still says that a scheduler runs");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(ask(&api, "POST", "/api/automations", standalone("late")).status, 409);
    assert_eq!(ask(&api, "PATCH", "/api/automations/was-paused", json!({ "status": "ACTIVE" })).status, 409);
    assert_eq!(ask(&api, "POST", "/api/automations/was-paused/run", Value::Null).status, 503);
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
