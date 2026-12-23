//! What masking keeps on disk and how it behaves when the disk or the files are not as expected:
//! state files that do not read, a folder that cannot be written, the 30-day pruning, and the
//! digest path reader. Complements `fuzz.rs` and the in-crate tests.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ragon_masking::dropping::{DropPolicy, DropState, drop_with, dropped_dir};
use ragon_masking::window::{self, Window, hide_with, hidden_dir, raw_path};
use ragon_masking::{KEEP_DAYS, State, copy_path, prune, save_copy};
use serde_json::{Value, json};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ragon-masking-persist-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn later() -> SystemTime {
    SystemTime::now() + Duration::from_secs((KEEP_DAYS + 1) * 86_400)
}

fn history(calls: usize) -> Vec<Value> {
    let mut out = vec![json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "go"}]})];
    for n in 0..calls {
        let id = format!("call_{n:03}");
        out.push(json!({"type": "function_call", "name": "exec_command", "arguments": "{\"cmd\":\"make\"}", "call_id": id}));
        let body = format!("line of output {n}\n").repeat(40);
        out.push(json!({"type": "function_call_output", "call_id": id,
                        "output": format!("Process exited with code 0\nOutput:\n{body}")}));
    }
    out
}

#[test]
fn the_digest_path_is_read_between_its_two_markers_or_not_at_all() {
    let ok = "x\nthe full output is in /tmp/a b/raw.log (read lines with: sed)\n";
    assert_eq!(raw_path(ok), Some(PathBuf::from("/tmp/a b/raw.log")));
    // the first mention wins
    let twice = "the full output is in /one (read lines 1)\nthe full output is in /two (read lines 2)";
    assert_eq!(raw_path(twice), Some(PathBuf::from("/one")));
    // Windows paths read whole
    assert_eq!(
        raw_path("the full output is in C:\\Users\\x\\raw.log (read lines"),
        Some(PathBuf::from("C:\\Users\\x\\raw.log"))
    );
    for text in [
        "",
        "the full output is in ",
        "the full output is in /tmp/raw.log",
        "the full output is in  (read lines",
        "the full output is in/tmp/raw.log (read lines",
        "(read lines the full output is in /tmp/x",
    ] {
        assert_eq!(raw_path(text), None, "{text:?}");
    }
}

#[test]
fn a_state_file_that_does_not_read_is_an_empty_state_and_is_replaced_whole_by_the_next_save() {
    let scratch = Scratch::new("state");
    let dir = scratch.path();
    for garbage in ["", "{", "[]", "null", "{\"masked\":5}", "\u{feff}{\"masked\":[]}", "{\"masked\":[\"a\"]"] {
        std::fs::write(dir.join("k.json"), garbage).unwrap();
        assert_eq!(State::load(dir, "k"), State::default(), "{garbage:?}");
    }
    // a missing field reads as its default
    std::fs::write(dir.join("k.json"), "{\"masked\":[\"a\"]}").unwrap();
    assert_eq!(State::load(dir, "k").masked.len(), 1);
    assert_eq!(State::load(dir, "k").after_last_move, None);
    let mut state = State::default();
    state.masked.insert("b".into());
    state.after_last_move = Some(7);
    state.save(dir, "k").unwrap();
    assert_eq!(State::load(dir, "k"), state);
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "the staging file is renamed away");
}

#[test]
fn a_drop_state_reads_with_its_default_and_never_reads_another_segments_file() {
    let scratch = Scratch::new("dropstate");
    let dir = scratch.path();
    std::fs::write(dir.join("a.json"), "{}").unwrap();
    assert_eq!(DropState::load(dir, "a"), DropState::default());
    std::fs::write(dir.join("b.json"), "not json").unwrap();
    assert_eq!(DropState::load(dir, "b"), DropState::default());
    let mut state = DropState::default();
    state.dropped.insert("c1".into(), "[gone]".into());
    state.save(dir, "../a").unwrap();
    assert_eq!(DropState::load(dir, "../a"), state);
    assert_eq!(DropState::load(dir, "a"), DropState::default(), "'../a' does not name a.json");
    assert!(!dir.parent().unwrap().join("a.json").exists());
}

#[test]
fn a_state_that_cannot_be_written_is_an_error_and_not_a_panic() {
    let scratch = Scratch::new("blocked");
    let file = scratch.path().join("not-a-folder");
    std::fs::write(&file, "x").unwrap();
    assert!(State::default().save(&file, "k").is_err());
    assert!(DropState::default().save(&file.join("deeper"), "k").is_err());
    assert!(save_copy(&file, &json!({"call_id": "c", "output": "text"})).is_err());
}

#[test]
fn a_saved_copy_needs_a_call_id_and_is_never_rewritten() {
    let scratch = Scratch::new("copy");
    let dir = scratch.path();
    assert!(save_copy(dir, &json!({"output": "text"})).is_err());
    assert!(save_copy(dir, &json!({"call_id": 7, "output": "text"})).is_err());
    save_copy(dir, &json!({"call_id": "c1", "output": "first"})).unwrap();
    save_copy(dir, &json!({"call_id": "c1", "output": "second"})).unwrap();
    assert_eq!(std::fs::read_to_string(copy_path(dir, "c1")).unwrap(), "first");
}

#[test]
fn dropping_that_cannot_write_its_state_changes_nothing_and_lets_the_summary_run() {
    let scratch = Scratch::new("dropfail");
    let file = scratch.path().join("blocker");
    std::fs::write(&file, "x").unwrap();
    let mut items = history(60);
    let before = items.clone();
    assert!(!drop_with(&DropPolicy::for_limit(44_000), &file.join("dropped"), &mut items, 44_000, |v| v));
    assert_eq!(items, before);
}

#[test]
fn hiding_that_cannot_write_its_copy_sends_the_output_as_it_was() {
    let scratch = Scratch::new("hidefail");
    let file = scratch.path().join("blocker");
    std::fs::write(&file, "x").unwrap();
    let mut items = history(14);
    let before = items.clone();
    hide_with(&Window::default(), &file.join("hidden"), &mut items, &|v: &mut Value| v);
    assert_eq!(items, before);
}

#[test]
fn an_output_with_no_call_id_is_never_hidden() {
    let scratch = Scratch::new("noid");
    let mut items = history(14);
    for item in &mut items {
        if let Some(fields) = item.as_object_mut() {
            fields.remove("call_id");
        }
    }
    let before = items.clone();
    hide_with(&Window::default(), &scratch.path().join("hidden"), &mut items, &|v: &mut Value| v);
    assert_eq!(items, before);
}

#[test]
fn hidden_copies_are_pruned_by_age_and_a_folder_in_the_way_is_not_counted() {
    let scratch = Scratch::new("hiddenprune");
    let home = scratch.path();
    assert_eq!(window::prune(home, SystemTime::now()), 0, "no folder, nothing to prune");
    let dir = hidden_dir(home);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    assert_eq!(window::prune(home, SystemTime::now()), 0, "fresh copies stay");
    assert_eq!(window::prune(home, later()), 2);
    assert!(dir.join("sub").is_dir());
    assert!(!dir.join("a.txt").exists());
}

#[test]
fn old_segments_go_with_their_copies_and_unrelated_files_stay() {
    let scratch = Scratch::new("prune");
    let home = scratch.path();
    assert_eq!(prune(home, later()), 0, "no masking folder");
    let dir = home.join("masking");
    let mut state = State::default();
    state.masked.insert("c1".into());
    state.masked.insert("gone-already".into());
    state.save(&dir, "seg1").unwrap();
    std::fs::write(dir.join("seg2.json"), "not json").unwrap();
    std::fs::write(dir.join("notes.txt"), "keep").unwrap();
    save_copy(&dir, &json!({"call_id": "c1", "output": "text"})).unwrap();
    save_copy(&dir, &json!({"call_id": "other", "output": "text"})).unwrap();
    let mut dropped = DropState::default();
    dropped.dropped.insert("d".into(), "[x]".into());
    dropped.save(&dropped_dir(home), "seg3").unwrap();

    assert_eq!(prune(home, SystemTime::now()), 0, "nothing is old yet");
    assert!(dir.join("seg1.json").exists());

    assert_eq!(prune(home, later()), 2, "seg1 and the unreadable seg2");
    assert!(!dir.join("seg1.json").exists());
    assert!(!dir.join("seg2.json").exists());
    assert!(!copy_path(&dir, "c1").exists(), "the copy a state names goes");
    assert!(copy_path(&dir, "other").exists(), "a copy no state names is left");
    assert!(dir.join("notes.txt").exists());
    assert!(!dropped_dir(home).join("seg3.json").exists());
}
