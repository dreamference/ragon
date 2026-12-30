//! compare and baseline on fixture result.json files under a temp HOME-like results root.
use ragon_profile::compare::{self, Verdict, judge};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ragon-profile-cmp-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn fixture(root: &Path, name: &str, decode: f64, ttft: f64, spread: f64, state: &str) {
    let r = json!({
        "schema": 1,
        "shape": {"name": "one-stream"},
        "workload_sha256": "w1",
        "machine": {"node": "n1"},
        "state": state,
        "figures": {
            "all": {"decode_tok_s": decode},
            "prose": {"ttft_s": {"median": ttft, "spread_pct": spread, "n": 3}},
        },
    });
    let d = root.join("runs").join(name);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("result.json"), serde_json::to_string_pretty(&r).unwrap()).unwrap();
    write_requests(root, name, 'a', 8);
}

fn verdict(root: &Path, a: &str, b: &str) -> (Verdict, String) {
    let load = |n: &str| -> Value {
        serde_json::from_str(&std::fs::read_to_string(root.join("runs").join(n).join("result.json")).unwrap()).unwrap()
    };
    let o = compare::compare(&load(a), &load(b), a, b).unwrap();
    (o.verdict, o.text)
}

#[test]
fn rule_thresholds() {
    // floor 0.5 %: 0.5 is within noise, 1.0 is in between, 2.1 is a regression
    assert_eq!(judge(0.5, 0.1, 0.2).0, Verdict::NoChange);
    assert_eq!(judge(1.0, 0.1, 0.2).0, Verdict::Unclear);
    assert_eq!(judge(2.1, 0.1, 0.2).0, Verdict::Regression);
    // noise 3 %: 5 % is in between (bar is 6 %), 6.5 % is a regression, -6.5 % is faster
    assert_eq!(judge(5.0, 3.0, 1.0).0, Verdict::Unclear);
    assert_eq!(judge(6.5, 3.0, 1.0).0, Verdict::Regression);
    assert_eq!(judge(-6.5, 3.0, 1.0).0, Verdict::Faster);
    assert_eq!(judge(1.0, 0.0, 0.0).1, 0.5);
}

#[test]
fn within_noise() {
    let r = tmp("noise");
    fixture(&r, "a", 100.0, 1.00, 0.3, "clean");
    fixture(&r, "b", 99.8, 1.003, 0.4, "clean");
    let (v, t) = verdict(&r, "a", "b");
    assert_eq!(v, Verdict::NoChange, "{t}");
    assert!(t.contains("verdict: no change") && !t.contains("ABBA"));
}

#[test]
fn regression() {
    let r = tmp("regr");
    fixture(&r, "a", 100.0, 1.00, 0.3, "clean");
    fixture(&r, "b", 100.0, 1.06, 0.3, "clean"); // TTFT 6 % worse
    let (v, t) = verdict(&r, "a", "b");
    assert_eq!(v, Verdict::Regression, "{t}");
    fixture(&r, "c", 94.0, 1.00, 0.3, "clean"); // decode 6 % lower
    assert_eq!(verdict(&r, "a", "c").0, Verdict::Regression);
}

#[test]
fn in_between_asks_for_another_pair() {
    let r = tmp("mid");
    fixture(&r, "a", 100.0, 1.00, 0.3, "clean");
    fixture(&r, "b", 98.5, 1.00, 0.3, "clean"); // 1.5 % lower: above noise, below 2 %
    let (v, t) = verdict(&r, "a", "b");
    assert_eq!(v, Verdict::Unclear, "{t}");
    assert!(t.contains("one more ABBA pair") && t.contains("ragon profile run one-stream"));
}

#[test]
fn faster_and_unclean_runs() {
    let r = tmp("fast");
    fixture(&r, "a", 100.0, 1.00, 0.3, "clean");
    fixture(&r, "b", 110.0, 0.9, 0.3, "clean");
    assert_eq!(verdict(&r, "a", "b").0, Verdict::Faster);
    fixture(&r, "t", 50.0, 2.0, 0.3, "throttled (reason mask 0x4)");
    let (_, t) = verdict(&r, "a", "t");
    assert!(t.starts_with("no verdict"), "{t}");
}

#[test]
fn baseline_round_trip() {
    let r = tmp("base");
    fixture(&r, "20261108T100000Z-one-stream", 100.0, 1.0, 0.3, "clean");
    fixture(&r, "dirty", 100.0, 1.0, 0.3, "production busy");
    assert_eq!(compare::baseline_get(&r, "n1", "one-stream"), None);
    assert!(compare::baseline_show(&r, "n1", None).contains("one-stream: none"));
    assert!(compare::baseline_set(&r, "dirty").is_err());
    compare::baseline_set(&r, "20261108T100000Z-one-stream").unwrap();
    assert_eq!(
        compare::baseline_get(&r, "n1", "one-stream").as_deref(),
        Some("20261108T100000Z-one-stream")
    );
    assert!(compare::baseline_show(&r, "n1", Some("one-stream")).contains("20261108T100000Z-one-stream"));
    assert_eq!(compare::baseline_get(&r, "other", "one-stream"), None);
    // through the CLI, with `baseline` as the base
    let args = |v: &[&str]| -> Vec<String> {
        let mut a: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        a.extend(["--out".into(), r.to_string_lossy().to_string()]);
        a
    };
    fixture(&r, "cand", 100.1, 1.0, 0.3, "clean");
    assert_eq!(ragon_profile::cli::run(&args(&["compare", "baseline", "cand"])), 0);
    fixture(&r, "slow", 90.0, 1.0, 0.3, "clean");
    assert_eq!(ragon_profile::cli::run(&args(&["compare", "baseline", "slow"])), 1);
}

#[test]
fn baseline_rejects_an_external_run_with_a_local_name_collision() {
    let root = tmp("collision-local");
    let other = tmp("collision-external");
    fixture(&root, "same", 100.0, 1.0, 0.3, "production busy");
    fixture(&other, "same", 100.0, 1.0, 0.3, "clean");
    let copied = other.join("runs/same/result.json");
    assert!(copied.is_file());
    assert!(compare::baseline_set(&root, copied.to_str().unwrap()).is_err());
    assert_eq!(compare::baseline_get(&root, "n1", "one-stream"), None);

    fixture(&root, "same", 100.0, 1.0, 0.3, "clean");
    let local = root.join("runs/same/result.json");
    assert!(compare::baseline_set(&root, local.to_str().unwrap()).is_ok());
    assert_eq!(compare::baseline_get(&root, "n1", "one-stream").as_deref(), Some("same"));
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_dir_all(other).unwrap();
}

#[test]
fn compare_refuses_two_unknown_node_ids() {
    let root = tmp("unknown-nodes");
    fixture(&root, "a", 100.0, 1.0, 0.3, "clean");
    fixture(&root, "b", 110.0, 1.0, 0.3, "clean");
    let result_file = |name| root.join("runs").join(name).join("result.json");
    for id in [json!("unknown"), json!(""), json!("  "), Value::Null] {
        for name in ["a", "b"] {
            let path = result_file(name);
            let mut r: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            r["machine"]["node"] = id.clone();
            std::fs::write(path, serde_json::to_vec(&r).unwrap()).unwrap();
        }
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-profile"))
            .args(["compare", "a", "b", "--out"])
            .arg(&root)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(1),
            "node {id}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("node identity is missing"));
    }
}

#[test]
fn baseline_cli_defaults_to_the_installed_node_id() {
    let root = tmp("installed-node");
    let id_file = if cfg!(windows) {
        root.join("Ragon/node-id")
    } else {
        root.join(".config/dreamference/node-id")
    };
    std::fs::create_dir_all(id_file.parent().unwrap()).unwrap();
    std::fs::write(&id_file, "n1\n").unwrap();
    fixture(&root, "a", 100.0, 1.0, 0.3, "clean");
    compare::baseline_set(&root, "a").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-profile"))
        .args(["baseline", "show", "--out"])
        .arg(&root)
        .env("HOME", &root)
        .env("ProgramData", &root)
        .env_remove("RAGON_NODE_ID")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&output.stdout).contains("n1 / one-stream: a"));
}

#[test]
fn compare_withholds_speed_verdict_for_different_counted_output() {
    let root = tmp("different-outputs");
    fixture(&root, "a", 100.0, 1.0, 0.3, "clean");
    fixture(&root, "b", 110.0, 1.0, 0.3, "clean");
    let compare = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_ragon-profile"))
            .args(["compare", "a", "b", "--out"])
            .arg(&root)
            .output()
            .unwrap()
    };
    for (hash, passes) in [('b', 8), ('a', 9)] {
        write_requests(&root, "b", hash, passes);
        let mismatch = compare();
        let text = String::from_utf8_lossy(&mismatch.stdout);
        assert_eq!(mismatch.status.code(), Some(2), "{text}");
        assert!(text.contains("not identical at request 1"), "{text}");
        assert!(!text.contains("faster"), "{text}");
    }

    write_requests(&root, "b", 'a', 8);
    let same = compare();
    assert_eq!(same.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&same.stdout).contains("verdict: faster"));

    std::fs::remove_file(root.join("runs/b/requests.jsonl")).unwrap();
    let missing = compare();
    assert_eq!(missing.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&missing.stdout).contains("faster"));
}

fn write_requests(root: &Path, name: &str, hash: char, passes: u64) {
    let rows = [
        json!({"rep": 0, "counted": false, "kind": "prose", "out_sha256": name.repeat(64)}),
        json!({"rep": 1, "counted": true, "kind": "prose",
               "out_sha256": hash.to_string().repeat(64), "verify_passes": passes}),
    ];
    let path = root.join("runs").join(name).join("requests.jsonl");
    std::fs::write(path, format!("{}\n{}\n", rows[0], rows[1])).unwrap();
}

#[test]
fn four_streams_speed_verdict_labels_a_batch_dependent_base() {
    let root = tmp("batch-dependent");
    fixture(&root, "a", 100.0, 1.0, 0.3, "clean");
    fixture(&root, "b", 110.0, 1.0, 0.3, "clean");
    for name in ["a", "b"] {
        let path = root.join("runs").join(name).join("result.json");
        let mut r: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        r["shape"]["name"] = json!("four-streams");
        r["figures"]["aggregate"]["span_tok_s"] = r["figures"]["all"]["decode_tok_s"].clone();
        if name == "a" {
            r["identical"] = json!("identity: batch-dependent");
        }
        std::fs::write(path, serde_json::to_vec(&r).unwrap()).unwrap();
    }
    write_requests(&root, "b", 'b', 8);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-profile"))
        .args(["compare", "a", "b", "--out"])
        .arg(&root)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("identity: batch-dependent"), "{text}");
}
