//! The `/api/automations` handlers against the store (§4.1).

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
    let store = AutomationStore::new(dir.path());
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
    record.report_eligible = true;
    record.final_message = Some("found something".to_string());
    record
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

    // Default notify = findings: only run-1.
    let reports = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    let names: Vec<&str> = reports.body["reports"].as_array().unwrap().iter().map(|item| item["run_id"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["run-1"]);
    let latest = reports.body["latest"].as_i64().unwrap();
    assert!(call(&rig, "GET", "/api/automations/reports", &[("after", &latest.to_string())], Value::Null).body["reports"].as_array().unwrap().is_empty());

    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"notify": "always"}}));
    assert_eq!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().len(), 2);
    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"notify": "never"}}));
    assert!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"].as_array().unwrap().is_empty());

    call(&rig, "PATCH", "/api/automations/daily-check", &[], json!({"sidecar": {"notify": "always"}}));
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

    // Scheduled earlier, ended later: reports follow completion stamp order, not scheduled order.
    let mut slow = finished("run-slow", "audit-deps", NOW, true);
    slow.ended_at_ms = Some(NOW + 9_000);
    slow.final_message = Some("\n  Two vulnerable crates found  \n\nDetails follow".to_string());
    rig.store.save_run(&slow).unwrap();

    let mut huge = finished("run-fast", "audit-deps", NOW + 2_000, true);
    huge.ended_at_ms = Some(NOW + 3_000);
    huge.final_message = Some("x".repeat(5_000));
    rig.store.save_run(&huge).unwrap();

    let res = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(res.status, 200);
    assert_eq!(res.body["latest"], NOW + 9_000, "foreign-node and foreign-machine runs do not advance latest");
    let items = res.body["reports"].as_array().unwrap();
    assert_eq!(items.len(), 2, "night kind and foreign runs are excluded from /api/automations/reports");
    assert_eq!(items[0]["run_id"], "run-fast");
    assert_eq!(items[1]["run_id"], "run-slow");

    let capped = items[0]["text"].as_str().unwrap();
    assert_eq!(capped.chars().count(), ragon_automations_sched::api::REPORT_CHARS);
    assert!(capped.starts_with("**Audit dependencies** (app, lib)\n"));
    assert!(capped.ends_with("\nragon://automations/run-fast"), "{capped}");

    assert_eq!(items[1]["project"], "app, lib");
    assert_eq!(items[1]["summary"], "Two vulnerable crates found");
    assert_eq!(items[1]["link"], "ragon://automations/run-slow");
    assert_eq!(items[1]["stamp_ms"], NOW + 9_000);
    assert_eq!(
        items[1]["text"],
        "**Audit dependencies** (app, lib)\nTwo vulnerable crates found\nragon://automations/run-slow"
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
    git_cmd(&repo, &["init", "-q"]);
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
    git_cmd(&other, &["init", "-q"]);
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
    let rig = rig();
    let work = TempDir::new().unwrap();
    let repo = work.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git_cmd(&repo, &["init", "-q"]);
    std::fs::write(repo.join("lib.rs"), "one\n").unwrap();
    git_cmd(&repo, &["add", "-A"]);
    git_cmd(&repo, &["commit", "-q", "-m", "initial"]);
    let mut auto = standalone("fix-answer");
    auto["cwds"] = json!([repo.to_string_lossy()]);
    assert_eq!(call(&rig, "POST", "/api/automations", &[], auto).status, 201);
    let wt = rig._dir.path().join("session-worktrees").join(run);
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

#[test]
fn a_symlinked_worktree_is_refused() {
    let (rig, work, repo, wt) = managed_rig("run-2");
    let real = work.path().join("real");
    git_cmd(&repo, &["worktree", "add", "-q", real.to_str().unwrap(), "-b", "automation/fix-answer/run-2", "HEAD"]);
    std::os::unix::fs::symlink(&real, &wt).unwrap();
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
    git_cmd(&repo, &["init", "-q"]);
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
    git_cmd(&repo, &["init", "-q"]);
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

// Red-team pass 2 regressions (w2-x-ad): D4 airgapped cursor, D11 bounded report

/// A5: while `/airgapped` is on, reports are empty and the cursor does not advance; the runs of the airgapped
/// period must not reach the bridges when it is lifted.
#[test]
fn a5_airgapped_period_results_are_not_pushed_after_it_ends() {
    let rig = rig();
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("leak")).status, 201);
    rig.airgapped.store(true, Ordering::SeqCst);
    let mut rec = RunRecord::starting("leak-run-1", "leak", NOW, NOW, Some("box-a".into()));
    rec.state = ragon_automations::RunState::Done;
    rec.findings = true;
    rec.final_message = Some("local-only secret: sk-test-123".into());
    rec.ended_at_ms = Some(NOW + 1000);
    rig.store.save_run(&rec).unwrap();
    let during = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    assert_eq!(during.body["reports"].as_array().map(Vec::len), Some(0));
    rig.airgapped.store(false, Ordering::SeqCst);
    let after = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    let leaked = after.body["reports"].as_array().map(|r| r.iter().any(|x| x["final_message"].as_str().is_some_and(|m| m.contains("sk-test-123")))).unwrap_or(false);
    assert!(!leaked, "a result produced under /airgapped on was handed to the bridges after airgapped went off");
}

/// A6: a report pushed to a bridge is bounded in size.
#[test]
fn a6_report_payload_is_bounded() {
    let rig = rig();
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("big")).status, 201);
    let mut rec = RunRecord::starting("big-run-1", "big", NOW, NOW, Some("box-a".into()));
    rec.state = ragon_automations::RunState::Done;
    rec.findings = true;
    rec.report_eligible = true;
    rec.final_message = Some("A".repeat(3_000_000));
    rec.error = Some("B".repeat(3_000_000));
    rec.ended_at_ms = Some(NOW + 1000);
    rig.store.save_run(&rec).unwrap();
    let r = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    assert_eq!(r.body["reports"].as_array().unwrap().len(), 1);
    let size = r.body.to_string().len();
    assert!(size < 200_000, "one report is {size} bytes");
}


/// A local completion between ticks remains local even when a bridge polls from the beginning.
#[test]
fn a5b_results_finished_in_an_airgapped_period_stay_local_without_any_poll_in_it() {
    let rig = rig();
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone("leak2")).status, 201);
    rig.airgapped.store(true, Ordering::SeqCst);
    let mut rec = RunRecord::starting("leak2-run-1", "leak2", NOW, NOW, Some("box-a".into()));
    rec.state = ragon_automations::RunState::Done;
    rec.findings = true;
    rec.final_message = Some("local-only secret".into());
    rec.ended_at_ms = Some(NOW + 1000);
    rig.store.save_run(&rec).unwrap();
    rig.airgapped.store(false, Ordering::SeqCst);
    let after = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    assert_eq!(after.body["reports"].as_array().map(Vec::len), Some(0), "{:?}", after.body);
    // A run that finishes after the period is reported.
    let mut later = RunRecord::starting("leak2-run-2", "leak2", NOW + 5000, NOW + 5000, Some("box-a".into()));
    later.state = ragon_automations::RunState::Failed;
    later.findings = true;
    later.report_eligible = true;
    later.error = Some("boom".into());
    later.ended_at_ms = Some(NOW + 6000);
    rig.store.save_run(&later).unwrap();
    let again = call(&rig, "GET", "/api/automations/reports", &[("after", "0")], Value::Null);
    assert_eq!(again.body["reports"].as_array().map(Vec::len), Some(1), "{:?}", again.body);
}

#[test]
fn legacy_and_failed_result_writes_cannot_deliver_after_restart() {
    let mut rig = rig();
    let id = "daily-check";
    assert_eq!(call(&rig, "POST", "/api/automations", &[], standalone(id)).status, 201);
    let record = finished("old", id, NOW, true);
    rig.store.save_run(&record).unwrap();
    let mut legacy = serde_json::to_value(&record).unwrap();
    legacy.as_object_mut().unwrap().remove("report_eligible");
    std::fs::write(rig.store.run_record_path(id, "old"), legacy.to_string()).unwrap();

    // A corrupt legacy floor cannot confer affirmative evidence of eligibility.
    let floor = rig.store.sidecars_root().join("airgapped-floor.json");
    std::fs::write(&floor, "partial").unwrap();
    // Force atomic replacement of a second result to fail.
    std::fs::create_dir(rig.store.run_record_path(id, "failed-write")).unwrap();
    assert!(rig.store.save_run(&finished("failed-write", id, NOW + 1, true)).is_err());

    let restart = || Api::new(AutomationStore::new(rig._dir.path()), "box-a",
        Arc::new(Control::default()), Arc::new(|| {}), Arc::new(|| false));
    rig.api = restart();
    let reports = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(reports.status, 200);
    assert_eq!(reports.body["reports"], json!([]));
    assert!(!rig.store.load_run(id, "old").unwrap().report_eligible);
    assert!(rig.store.load_run(id, "failed-write").is_err());
    // An unreadable old floor and a later inbox action must not reclassify the legacy run.
    std::fs::remove_file(&floor).unwrap();
    std::fs::create_dir(&floor).unwrap();
    assert_eq!(call(&rig, "POST", "/api/automations/runs/old/read", &[], Value::Null).status, 200);
    rig.api = restart();
    assert_eq!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"], json!([]));
}

#[test]
fn report_overflow_or_invalid_policy_returns_no_batch() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    let record = finished("check", id, NOW, true);
    rig.store.save_run(&record).unwrap();
    let path = rig.store.run_record_path(id, "check");
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(8 * 1024 * 1024 + 1).unwrap();
    let reports = || call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    let response = reports();
    assert_eq!(response.status, 503);
    assert!(response.body.get("reports").is_none());
    drop(file);
    rig.store.save_run(&record).unwrap();
    let sidecar = rig.store.sidecar_toml_path(id);
    std::fs::write(&sidecar, "notify = 'private-policy-text'").unwrap();
    let response = reports();
    assert!(response.status >= 400);
    assert!(response.body.get("reports").is_none());
    assert!(!response.body.to_string().contains("private-policy-text"));
    std::fs::write(sidecar, "notify = \"always\"").unwrap();
    assert_eq!(reports().body["reports"].as_array().unwrap().len(), 1);
}

#[test]
fn large_backlog_pages_deliver_every_result_once() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    // Same completion millisecond across response boundaries.
    for n in 0..200 {
        let mut record = finished(&format!("result-{n}"), id, NOW, true);
        record.final_message = Some("A".repeat(4_000));
        rig.store.save_run(&record).unwrap();
    }
    let poll = |after: i64| call(&rig, "GET", "/api/automations/reports", &[("after", &after.to_string())], Value::Null);
    let first = poll(0);
    assert_eq!(first.status, 200);
    let head = first.body["bootstrap_latest"].as_i64().unwrap();
    assert!(head > first.body["latest"].as_i64().unwrap());
    assert_eq!(poll(head).body["reports"], json!([]));
    let mut after = 0;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..200 {
        let response = poll(after);
        assert_eq!(response.status, 200);
        assert!(response.body.to_string().len() <= 1024 * 1024);
        for item in response.body["reports"].as_array().unwrap() {
            assert!(seen.insert(item["run_id"].as_str().unwrap().to_owned()));
        }
        let next = response.body["latest"].as_i64().unwrap();
        assert!(next > after);
        after = next;
        if after == head { break; }
    }
    assert_eq!(after, head);
    assert_eq!(seen, (0..200).map(|n| format!("result-{n}")).collect());
    // An update to the inbox cannot repeatedly notify a bridge.
    call(&rig, "POST", "/api/automations/runs/result-0/read", &[], Value::Null);
    assert_eq!(poll(head).body["reports"], json!([]));
}

#[test]
fn historical_runs_before_cursor_do_not_consume_the_poll_budget() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let fixture = rig();
    call(&fixture, "POST", "/api/automations", &[], standalone("daily-check"));
    let id = "daily-check";
    std::fs::create_dir_all(store.automation_dir(id)).unwrap();
    std::fs::copy(fixture.store.automation_toml_path(id), store.automation_toml_path(id)).unwrap();
    std::fs::create_dir_all(store.runs_dir(id)).unwrap();
    // Legacy files precede the index. Startup backfills them, including the fresh record.
    for n in 0..16_401 {
        let run = format!("run-{n}");
        let record = finished(&run, id, NOW + n, true);
        std::fs::write(store.run_record_path(id, &run), serde_json::to_vec(&record).unwrap()).unwrap();
    }
    let api = Api::new(store.clone(), "box-a", Arc::default(), Arc::new(|| {}), Arc::new(|| false));
    let rig = Rig { api, store, _dir: dir, ..fixture };
    // A subsequently damaged OLD record must not even be opened for this poll.
    std::fs::write(rig.store.run_record_path(id, "run-0"), b"broken").unwrap();
    let after = NOW + 16_399 + 1000;
    let res = call(&rig, "GET", "/api/automations/reports", &[("after", &after.to_string())], Value::Null);
    assert_eq!(res.status, 200);
    assert_eq!(res.body["reports"].as_array().unwrap().len(), 1);
    assert_eq!(res.body["reports"][0]["run_id"], "run-16400");
    assert_eq!(res.body["latest"], after + 1);
}

#[test]
fn aggregate_read_budget_resumes_before_the_next_large_record() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    for n in 0..11 {
        let mut record = finished(&format!("large-{n}"), id, NOW + n, true);
        record.final_message = Some("x".repeat(7 * 1024 * 1024));
        rig.store.save_run(&record).unwrap();
    }
    let first = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(first.status, 200);
    let reports = first.body["reports"].as_array().unwrap();
    assert!(!reports.is_empty() && reports.len() < 11);
    let after = first.body["latest"].as_i64().unwrap();
    assert_eq!(reports.last().unwrap()["cursor"], after);
    let second = call(&rig, "GET", "/api/automations/reports", &[("after", &after.to_string())], Value::Null);
    assert_eq!(second.status, 200);
    let all: Vec<_> = reports.iter().chain(second.body["reports"].as_array().unwrap())
        .map(|report| report["run_id"].as_str().unwrap()).collect();
    assert_eq!(all, (0..11).map(|n| format!("large-{n}")).collect::<Vec<_>>());
}

#[cfg(unix)]
#[test]
fn substituted_report_index_blocks_delivery_and_preserves_the_link_target() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("pending", id, NOW, true)).unwrap();
    let index = rig.store.sidecars_root().join(".report-index");
    let other = tempfile::tempdir().unwrap();
    let target = other.path().join("unrelated");
    std::fs::write(&target, b"private").unwrap();
    std::fs::remove_file(&index).unwrap();
    std::os::unix::fs::symlink(&target, &index).unwrap();
    let response = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(response.status, 503);
    assert!(response.body.get("reports").is_none());
    assert!(response.body.get("latest").is_none());
    assert!(rig.store.save_run(&finished("blocked", id, NOW + 1, true)).is_err());
    assert!(!rig.store.run_record_path(id, "blocked").exists());
    assert_eq!(std::fs::read(&target).unwrap(), b"private");
}

#[cfg(unix)]
#[test]
fn linked_run_directory_cannot_redirect_a_result_write_or_bridge_read() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    let record = finished("check", id, NOW, true);
    rig.store.save_run(&record).unwrap();
    let runs = rig.store.runs_dir(id);
    let other = tempfile::tempdir().unwrap();
    let moved = other.path().join("runs");
    std::fs::rename(&runs, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &runs).unwrap();
    assert!(rig.store.save_run(&finished("redirected", id, NOW + 1, true)).is_err());
    assert!(!moved.join("redirected.json").exists());
    let response = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert!(response.status >= 400);
    assert!(response.body.get("reports").is_none());
}

#[test]
fn airgap_enabled_during_selection_suppresses_the_whole_batch() {
    let mut rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("check", id, NOW, true)).unwrap();
    let sampled = AtomicBool::new(false);
    rig.api = Api::new(rig.store.clone(), "box-a", rig.control.clone(),
        Arc::new(|| {}), Arc::new(move || sampled.swap(true, Ordering::SeqCst)));
    let response = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(response.body, json!({ "reports": [], "latest": 0, "airgapped": true }));
}

#[cfg(unix)]
#[test]
fn inbox_action_cannot_turn_a_linked_record_into_an_eligible_result() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("check", id, NOW, true)).unwrap();
    let path = rig.store.run_record_path(id, "check");
    let other = tempfile::tempdir().unwrap();
    let target = other.path().join("foreign.json");
    std::fs::rename(&path, &target).unwrap();
    let original = std::fs::read(&target).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let response = call(&rig, "POST", "/api/automations/runs/check/read", &[], Value::Null);
    assert!(response.status >= 400);
    assert!(path.is_symlink());
    assert_eq!(std::fs::read(&target).unwrap(), original);
    let response = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(response.status, 503);
    assert!(response.body.get("reports").is_none());
}

#[test]
fn oversized_terminal_write_preserves_the_previous_record_and_removes_its_temp() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    let initial = RunRecord::starting("check", id, NOW, NOW, None);
    rig.store.save_run(&initial).unwrap();
    let mut result = finished("check", id, NOW, true);
    result.final_message = Some("x".repeat(8 * 1024 * 1024));
    assert!(rig.store.save_run(&result).is_err());
    assert_eq!(rig.store.load_run(id, "check").unwrap(), initial);
    assert_eq!(std::fs::read_dir(rig.store.runs_dir(id)).unwrap().count(), 1);
    assert_eq!(call(&rig, "GET", "/api/automations/reports", &[], Value::Null).body["reports"], json!([]));
}

#[test]
fn deleted_and_foreign_runs_do_not_block_local_reports() {
    let rig = rig();
    for id in ["deleted", "foreign", "local"] {
        call(&rig, "POST", "/api/automations", &[], standalone(id));
        let mut record = finished(&format!("run-{id}"), id, NOW, true);
        if id == "foreign" { record.machine = Some("box-b".to_owned()); }
        rig.store.save_run(&record).unwrap();
    }
    std::fs::remove_file(rig.store.automation_toml_path("deleted")).unwrap();
    std::fs::write(rig.store.sidecar_toml_path("foreign"), "notify = [").unwrap();
    let response = call(&rig, "GET", "/api/automations/reports", &[], Value::Null);
    assert_eq!(response.status, 200);
    let reports = response.body["reports"].as_array().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["run_id"], "run-local");
}

fn report_ids(response: &ApiResponse) -> Vec<String> {
    response.body["reports"].as_array().unwrap().iter()
        .map(|r| r["run_id"].as_str().unwrap().to_owned()).collect()
}

// G1: a result saved after a bridge's cursor passed its completion time is still delivered.
#[test]
fn a_result_saved_after_the_cursor_passed_its_completion_is_still_delivered() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("saved-first", id, NOW + 10, true)).unwrap();
    let first = call(&rig, "GET", "/api/automations/reports", &[("after", "1")], Value::Null);
    assert_eq!(report_ids(&first), vec!["saved-first".to_string()]);
    let after = first.body["latest"].as_i64().unwrap().to_string();
    rig.store.save_run(&finished("saved-late", id, NOW + 5, true)).unwrap();
    let second = call(&rig, "GET", "/api/automations/reports", &[("after", &after)], Value::Null);
    assert_eq!(report_ids(&second), vec!["saved-late".to_string()]);
}

// G3: with a full response and a continuation, nothing between the pages is skipped.
#[test]
fn a_full_response_with_a_continuation_skips_nothing() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    for n in 0..300 {
        let mut record = finished(&format!("result-{n}"), id, NOW + n, true);
        record.final_message = Some("A".repeat(4_000));
        rig.store.save_run(&record).unwrap();
    }
    let mut after = 1;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..400 {
        let response = call(&rig, "GET", "/api/automations/reports", &[("after", &after.to_string())], Value::Null);
        assert_eq!(response.status, 200);
        for run in report_ids(&response) {
            assert!(seen.insert(run), "delivered twice");
        }
        let next = response.body["latest"].as_i64().unwrap();
        if next == after { break; }
        assert!(next > after);
        after = next;
    }
    assert_eq!(seen, (0..300).map(|n| format!("result-{n}")).collect());
}

// G2: a hard-linked (otherwise valid) report index is refused like a symlink.
#[cfg(unix)]
#[test]
fn hard_linked_report_index_blocks_delivery_and_leaves_the_other_link_untouched() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("pending", id, NOW, true)).unwrap();
    // The index is a valid database now; a second name for it must still be refused.
    let ok = call(&rig, "GET", "/api/automations/reports", &[("after", "1")], Value::Null);
    assert_eq!(ok.status, 200);
    let index = rig.store.sidecars_root().join(".report-index");
    let other = tempfile::tempdir().unwrap();
    let alias = other.path().join("alias");
    std::fs::hard_link(&index, &alias).unwrap();
    let before = std::fs::read(&alias).unwrap();
    let response = call(&rig, "GET", "/api/automations/reports", &[("after", "1")], Value::Null);
    assert_eq!(response.status, 503);
    assert!(response.body.get("reports").is_none());
    assert!(response.body.get("latest").is_none());
    assert!(rig.store.save_run(&finished("blocked", id, NOW + 1, true)).is_err());
    assert!(!rig.store.run_record_path(id, "blocked").exists());
    assert_eq!(std::fs::read(&alias).unwrap(), before);
}

// G4: a re-saved run with a new completion time is delivered once, not at its stale position.
#[test]
fn a_resaved_run_with_a_new_completion_is_delivered_once() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("r", id, NOW, true)).unwrap();
    rig.store.save_run(&finished("r", id, NOW + 50, true)).unwrap();
    let response = call(&rig, "GET", "/api/automations/reports", &[("after", "1")], Value::Null);
    assert_eq!(report_ids(&response), vec!["r".to_string()]);
}

// G5: an index that could not be built from an unverifiable legacy record delivers nothing.
#[test]
fn an_unverifiable_legacy_record_leaves_the_index_not_ready_and_polls_503() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    rig.store.save_run(&finished("good", id, NOW, true)).unwrap();
    // A pre-index store: no index, one valid record and one unverifiable one.
    std::fs::remove_file(rig.store.sidecars_root().join(".report-index")).unwrap();
    std::fs::write(rig.store.run_record_path(id, "bad"), "broken").unwrap();
    let api = Api::new(AutomationStore::new(rig._dir.path()), "box-a", Arc::new(Control::default()),
        Arc::new(|| {}), Arc::new(|| false));
    let query: HashMap<String, String> = HashMap::new();
    let response = api.handle("GET", "/api/automations/reports", &query, &[], NOW).expect("a route");
    assert_eq!(response.status, 503);
    assert!(response.body.get("reports").is_none());
    assert!(response.body.get("latest").is_none());
}

// G6: a completion time outside the supported range is refused and never indexed.
#[test]
fn an_out_of_range_completion_time_is_refused_and_not_delivered() {
    let rig = rig();
    let id = "daily-check";
    call(&rig, "POST", "/api/automations", &[], standalone(id));
    let mut record = finished("far", id, NOW, true);
    record.ended_at_ms = Some(253_402_300_800_000);
    assert!(rig.store.save_run(&record).is_err());
    assert!(!rig.store.run_record_path(id, "far").exists());
    let response = call(&rig, "GET", "/api/automations/reports", &[("after", "1")], Value::Null);
    assert_eq!(response.status, 200);
    assert_eq!(response.body["reports"], json!([]));
}
