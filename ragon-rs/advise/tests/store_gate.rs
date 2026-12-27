//! Gaps in the advisor crate's local record and the verdict gate's completion wording: the log line
//! shape and cut, the content-free call record that survives a restart, calendar edges of the
//! timestamp, and which last messages count as "done".
use ragon_advise::gate::{Consult, verdict};
use ragon_advise::rollout::Item;
use ragon_advise::store::{State, Store, iso};
use serde_json::Value;

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("advise-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_log_line_is_one_line_cut_at_500_characters_and_appends_across_a_restart() {
    let dir = scratch("log");
    Store::new(&dir).log("s1", "stuck", "timeout", "first\nsecond\nthird");
    // A second Store over the same directory (a new process) appends, never truncates.
    let long = "é".repeat(700);
    Store::new(&dir).log("s1", "verdict", "skipped", &long);
    let text = std::fs::read_to_string(dir.join("s1.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "a newline in the reason does not split the line");
    assert!(lines[0].ends_with(" stuck timeout first second third"), "{}", lines[0]);
    let stamp = lines[0].split(' ').next().unwrap();
    assert!(stamp.len() == 20 && stamp.ends_with('Z') && stamp.as_bytes()[10] == b'T', "{stamp}");
    let reason = lines[1].split_once(" verdict skipped ").unwrap().1;
    assert_eq!(reason.chars().count(), 500, "the cut counts characters, not bytes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_call_record_keeps_times_and_outcomes_only_and_the_retry_line_follows_it() {
    let dir = scratch("calls");
    let store = Store::new(&dir);
    store.record_call("../s/2", "stuck", 2, "timeout", 1234);
    Store::new(&dir).record_retry("../s/2", "stuck", true);
    Store::new(&dir).record_retry("s2", "verdict", false);
    let text = std::fs::read_to_string(dir.join("calls.jsonl")).unwrap();
    let rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["session"], "s2", "the session id is the sanitised one");
    assert_eq!((rows[0]["kind"].as_str(), rows[0]["round"].as_u64(), rows[0]["outcome"].as_str(), rows[0]["ms"].as_u64()),
        (Some("stuck"), Some(2), Some("timeout"), Some(1234)));
    assert!(rows[0]["retry_passed"].is_null());
    assert_eq!((rows[1]["event"].as_str(), rows[1]["retry_passed"].as_bool()), (Some("retry"), Some(true)));
    assert_eq!((rows[2]["kind"].as_str(), rows[2]["retry_passed"].as_bool()), (Some("verdict"), Some(false)));
    let mut keys: Vec<&String> = rows[0].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["kind", "ms", "outcome", "retry_passed", "round", "session", "ts"], "no content field");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_timestamp_is_right_on_leap_days_century_years_and_the_end_of_a_year() {
    assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z", "2000 is a leap year");
    assert_eq!(iso(951_868_800), "2000-03-01T00:00:00Z");
    assert_eq!(iso(1_709_209_599), "2024-02-29T12:26:39Z");
    assert_eq!(iso(1_704_067_199), "2023-12-31T23:59:59Z");
    assert_eq!(iso(1_704_067_200), "2024-01-01T00:00:00Z");
    assert_eq!(iso(4_107_542_400), "2100-03-01T00:00:00Z", "2100 is not a leap year");
}

fn patched_turn(last: &str) -> Vec<Item> {
    vec![
        Item::User("do it".into()),
        Item::Patch { id: "p".into(), text: "*** Update File: a.rs".into(), refused: false },
        Item::Assistant(last.into()),
    ]
}

#[test]
fn the_last_message_counts_as_done_by_its_words_not_its_case_and_never_when_it_asks() {
    let state = State::default();
    for done in ["All DONE.", "  Implemented the fix  ", "this now works", "All tests pass"] {
        assert_eq!(verdict(&patched_turn(done), &state, false, false), Ok(Consult::Verdict), "{done}");
    }
    for not_done in ["Is it finished?", "still looking at it", "Should I continue?  "] {
        assert!(verdict(&patched_turn(not_done), &state, false, false).is_err(), "{not_done}");
    }
    // The newest assistant message decides, not an earlier one.
    let mut items = patched_turn("done");
    items.push(Item::Assistant("one more thing to check".into()));
    assert!(verdict(&items, &state, false, false).is_err());
}
