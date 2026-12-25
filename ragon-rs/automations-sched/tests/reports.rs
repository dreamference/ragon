//! What the messenger bridges are handed by `GET /api/automations/reports` (§4.7): each result once,
//! only one that was finished off the air gap, and nothing at all when that cannot be verified.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ragon_automations::{AutomationStore, RunRecord, RunState};
use ragon_automations_sched::engine::Control;
use ragon_automations_sched::{Api, ApiResponse};
use serde_json::{Value, json};
use tempfile::TempDir;

const NOW: i64 = 1_796_083_200_000;
const ID: &str = "daily-check";

struct Rig {
    dir: TempDir,
    store: AutomationStore,
    api: Api,
}

fn api(store: &AutomationStore, airgapped: impl Fn() -> bool + Send + Sync + 'static) -> Api {
    Api::new(store.clone(), "box-a", Arc::new(Control::default()), Arc::new(|| {}), Arc::new(airgapped))
}

fn rig() -> Rig {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    let rig = Rig { api: api(&store, || false), dir, store };
    rig.automation(ID);
    rig
}

impl Rig {
    fn call(&self, method: &str, path: &str, query: &[(&str, &str)], body: &Value) -> ApiResponse {
        let query: HashMap<String, String> = query.iter().map(|(key, value)| ((*key).to_string(), (*value).to_string())).collect();
        self.api.handle(method, path, &query, body.to_string().as_bytes(), NOW).expect("an automations route")
    }

    /// An automation whose results go to the bridges.
    fn automation(&self, id: &str) {
        let created = self.call("POST", "/api/automations", &[], &json!({
            "id": id, "kind": "cron", "name": id, "prompt": "Check.", "status": "ACTIVE",
            "rrule": "RRULE:FREQ=HOURLY;INTERVAL=1", "cwds": [], "model": null,
            "reasoning_effort": null, "target_thread_id": null, "destination": null
        }));
        assert_eq!(created.status, 201, "{:?}", created.body);
        let switched = self.call("PATCH", &format!("/api/automations/{id}"), &[], &json!({"sidecar": {"bridge": true}}));
        assert_eq!(switched.status, 200, "{:?}", switched.body);
    }

    fn poll(&self, after: i64) -> ApiResponse {
        self.call("GET", "/api/automations/reports", &[("after", &after.to_string())], &Value::Null)
    }

    fn save(&self, record: &RunRecord) {
        self.store.save_run(record).unwrap();
    }

    fn index(&self) -> PathBuf {
        self.store.sidecars_root().join(".report-index")
    }

    fn eligible(&self, run: &str) -> Value {
        let text = std::fs::read_to_string(self.store.run_record_path(ID, run)).unwrap();
        serde_json::from_str::<Value>(&text).unwrap()["report_eligible"].clone()
    }
}

/// A finished run with findings, saved at `/airgapped off` when `eligible`.
fn result(run: &str, automation: &str, ended: i64, eligible: bool) -> RunRecord {
    let mut record = RunRecord::starting(run, automation, NOW - 60_000, NOW - 60_000, Some("box-a".to_string()));
    record.state = RunState::Done;
    record.ended_at_ms = Some(ended);
    record.findings = true;
    record.final_message = Some("found something".to_string());
    let mut value = serde_json::to_value(&record).unwrap();
    value["report_eligible"] = json!(eligible);
    serde_json::from_value(value).unwrap()
}

fn finished(run: &str, ended: i64) -> RunRecord {
    result(run, ID, ended, true)
}

fn ids(response: &ApiResponse) -> Vec<String> {
    let reports = response.body["reports"].as_array().unwrap_or_else(|| panic!("{:?}", response.body));
    reports.iter().map(|report| report["run_id"].as_str().unwrap().to_owned()).collect()
}

fn refused(response: &ApiResponse) {
    assert_eq!(response.status, 503, "{:?}", response.body);
    assert!(response.body.get("reports").is_none() && response.body.get("latest").is_none(), "{:?}", response.body);
}

#[test]
fn a_result_finished_on_the_air_gap_stays_local_after_it_ends() {
    let rig = rig();
    rig.save(&result("secret", ID, NOW, false));
    assert_eq!(ids(&rig.poll(0)), Vec::<String>::new());
    rig.save(&finished("later", NOW + 5_000));
    assert_eq!(ids(&rig.poll(0)), ["later"]);
    let desktop = rig.call("GET", "/api/automations/reports", &[("desktop", "1")], &Value::Null);
    assert_eq!(ids(&desktop), ["secret", "later"], "the desktop app is on this machine");
}

#[test]
fn an_air_gap_switched_on_while_the_reports_are_gathered_holds_them_all() {
    let mut rig = rig();
    rig.save(&finished("check", NOW));
    let asked = AtomicBool::new(false);
    rig.api = api(&rig.store, move || asked.swap(true, Ordering::SeqCst));
    assert_eq!(rig.poll(0).body, json!({ "reports": [], "latest": 0, "airgapped": true }));
}

#[test]
fn a_report_is_bounded() {
    let rig = rig();
    let mut record = finished("big", NOW);
    record.final_message = Some("A".repeat(2_000_000));
    record.error = Some("B".repeat(2_000_000));
    rig.save(&record);
    let desktop = rig.call("GET", "/api/automations/reports", &[("desktop", "1")], &Value::Null);
    assert_eq!(ids(&desktop), ["big"]);
    let size = desktop.body.to_string().len();
    assert!(size < 200_000, "one report is {size} bytes");
}

#[test]
fn a_result_saved_after_the_cursor_passed_its_completion_is_still_delivered() {
    let rig = rig();
    rig.save(&finished("saved-first", NOW + 10));
    let first = rig.poll(1);
    assert_eq!(ids(&first), ["saved-first"]);
    rig.save(&finished("saved-late", NOW + 5));
    assert_eq!(ids(&rig.poll(first.body["latest"].as_i64().unwrap())), ["saved-late"]);
}

#[test]
fn a_run_saved_again_is_delivered_once_for_each_completion() {
    let rig = rig();
    rig.save(&finished("run", NOW));
    rig.save(&finished("run", NOW + 50));
    let first = rig.poll(1);
    assert_eq!(ids(&first), ["run"]);
    // An action in the inbox does not notify again.
    let latest = first.body["latest"].as_i64().unwrap();
    assert_eq!(rig.call("POST", "/api/automations/runs/run/read", &[], &Value::Null).status, 200);
    assert_eq!(ids(&rig.poll(latest)), Vec::<String>::new());
    rig.save(&finished("run", NOW + 90));
    assert_eq!(ids(&rig.poll(latest)), ["run"]);
}

/// Results of one millisecond, then more than one answer holds.
#[test]
fn a_large_backlog_is_handed_out_whole_and_once() {
    let rig = rig();
    for n in 0..300 {
        rig.save(&finished(&format!("result-{n}"), NOW));
    }
    let first = rig.poll(0);
    let head = first.body["bootstrap_latest"].as_i64().unwrap();
    assert!(head > first.body["latest"].as_i64().unwrap());
    assert_eq!(ids(&rig.poll(head)), Vec::<String>::new(), "a new bridge starts behind the backlog");
    let (mut after, mut seen) = (0, BTreeSet::new());
    while after != head {
        let page = rig.poll(after);
        assert_eq!(page.status, 200);
        assert!(page.body.to_string().len() <= 1024 * 1024 + 1024);
        for run in ids(&page) {
            assert!(seen.insert(run), "delivered twice");
        }
        let next = page.body["latest"].as_i64().unwrap();
        assert!(next > after);
        after = next;
    }
    assert_eq!(seen, (0..300).map(|n| format!("result-{n}")).collect());
}

/// Ten large records are not read in one poll, and the next one goes on where it stopped.
#[test]
fn a_poll_reads_a_bounded_amount_and_resumes_before_the_next_record() {
    let rig = rig();
    for n in 0..11 {
        let mut record = finished(&format!("large-{n}"), NOW + n);
        record.final_message = Some("x".repeat(7 * 1024 * 1024));
        rig.save(&record);
    }
    let first = rig.poll(0);
    let mut all = ids(&first);
    assert!(!all.is_empty() && all.len() < 11, "{all:?}");
    assert_eq!(first.body["reports"][all.len() - 1]["cursor"], first.body["latest"]);
    all.extend(ids(&rig.poll(first.body["latest"].as_i64().unwrap())));
    assert_eq!(all, (0..11).map(|n| format!("large-{n}")).collect::<Vec<_>>());
}

/// Records from before the index carry no word on the air gap: they stay local, and a damaged one
/// among them does not hold up what is new.
#[test]
fn older_records_are_neither_opened_nor_delivered() {
    let rig = rig();
    rig.save(&finished("new", NOW + 10));
    let mut old = serde_json::to_value(finished("old", NOW)).unwrap();
    old.as_object_mut().unwrap().remove("report_eligible");
    std::fs::write(rig.store.run_record_path(ID, "old"), old.to_string()).unwrap();
    std::fs::write(rig.store.run_record_path(ID, "damaged"), "broken").unwrap();
    let page = rig.poll(0);
    assert_eq!((page.status, ids(&page)), (200, vec!["new".to_string()]));
    // Read in the inbox: that says nothing about the level it was finished at.
    assert_eq!(rig.call("POST", "/api/automations/runs/old/read", &[], &Value::Null).status, 200);
    assert_eq!(ids(&rig.poll(0)), ["new"]);
}

#[test]
fn a_damaged_record_or_an_unreadable_automation_hands_out_nothing() {
    let rig = rig();
    let record = finished("check", NOW);
    rig.save(&record);
    let path = rig.store.run_record_path(ID, "check");
    std::fs::write(&path, "broken").unwrap();
    refused(&rig.poll(0));
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(8 * 1024 * 1024 + 1).unwrap();
    refused(&rig.poll(0));
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let sidecar = rig.store.sidecar_toml_path(ID);
    let good = std::fs::read(&sidecar).unwrap();
    std::fs::write(&sidecar, "notify = 'private-policy-text'").unwrap();
    let response = rig.poll(0);
    refused(&response);
    assert!(!response.body.to_string().contains("private-policy-text"));
    std::fs::write(&sidecar, good).unwrap();
    assert_eq!(ids(&rig.poll(0)), ["check"]);
}

#[test]
fn deleted_and_foreign_runs_do_not_hold_up_the_others() {
    let rig = rig();
    for id in ["deleted", "foreign", "local"] {
        rig.automation(id);
        let mut record = result(&format!("run-{id}"), id, NOW, true);
        if id == "foreign" {
            record.machine = Some("box-b".to_owned());
        }
        rig.save(&record);
    }
    std::fs::remove_file(rig.store.automation_toml_path("deleted")).unwrap();
    std::fs::write(rig.store.sidecar_toml_path("foreign"), "notify = [").unwrap();
    let page = rig.poll(0);
    assert_eq!((page.status, ids(&page)), (200, vec!["run-local".to_string()]));
}

/// A completion after the year 9999 would put every later result behind it for good.
#[test]
fn a_completion_time_out_of_range_is_never_indexed() {
    let rig = rig();
    rig.save(&finished("far", 253_402_300_800_000));
    let page = rig.poll(0);
    assert_eq!((page.status, ids(&page)), (200, Vec::new()));
    assert_eq!(rig.eligible("far"), json!(false), "kept, and local");
    rig.save(&finished("next", NOW));
    assert_eq!(ids(&rig.poll(1)), ["next"]);
}

/// The index under a second name, or a link in its place, is not the file this store wrote.
#[cfg(unix)]
#[test]
fn a_linked_index_hands_out_nothing_and_is_not_written() {
    for symbolic in [false, true] {
        let rig = rig();
        rig.save(&finished("pending", NOW));
        assert_eq!(ids(&rig.poll(1)), ["pending"]);
        let other = rig.dir.path().join("other-name");
        if symbolic {
            std::fs::rename(rig.index(), &other).unwrap();
            std::os::unix::fs::symlink(&other, rig.index()).unwrap();
        } else {
            std::fs::hard_link(rig.index(), &other).unwrap();
        }
        let before = std::fs::read(&other).unwrap();
        refused(&rig.poll(1));
        // The run keeps its record; it only does not go to a messenger.
        rig.save(&finished("blocked", NOW + 1));
        assert_eq!(rig.eligible("blocked"), json!(false));
        assert_eq!(std::fs::read(&other).unwrap(), before);
    }
}

#[cfg(unix)]
#[test]
fn a_linked_run_folder_or_record_is_not_read() {
    let rig = rig();
    rig.save(&finished("check", NOW));
    let (path, moved) = (rig.store.run_record_path(ID, "check"), rig.dir.path().join("moved.json"));
    std::fs::rename(&path, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &path).unwrap();
    refused(&rig.poll(0));
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(&moved, &path).unwrap();
    let (runs, folder) = (rig.store.runs_dir(ID), rig.dir.path().join("moved-runs"));
    std::fs::rename(&runs, &folder).unwrap();
    std::os::unix::fs::symlink(&folder, &runs).unwrap();
    refused(&rig.poll(0));
}
