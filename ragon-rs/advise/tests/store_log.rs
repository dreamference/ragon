//! The advisor's session log, the local call record and the clock text, which only the whole-session
//! hook tests touched until now.
use ragon_advise::store::{State, Store, iso, now};
use ragon_advise::stub::Mode;
use serde_json::Value;

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("advise-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn a_log_line_is_one_line_with_the_time_kind_outcome_and_a_reason_cut_at_500_characters() {
    let dir = scratch("log");
    let store = Store::new(&dir);
    store.log("s1", "stuck", "skipped", "first\nsecond\nthird");
    store.log("s1", "verdict", "timeout", &"é".repeat(900));
    let text = std::fs::read_to_string(dir.join("s1.log")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "a newline in the reason must not split the line: {text}");
    let first: Vec<&str> = lines[0].splitn(4, ' ').collect();
    assert_eq!(&first[1..], ["stuck", "skipped", "first second third"]);
    assert!(first[0].ends_with('Z') && first[0].len() == 20 && first[0].as_bytes()[10] == b'T', "{}", first[0]);
    let reason = lines[1].splitn(4, ' ').nth(3).unwrap();
    assert_eq!(reason.chars().count(), 500, "counted in characters, not bytes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_call_record_appends_one_json_line_per_call_and_per_retry_without_content() {
    let dir = scratch("calls");
    let store = Store::new(&dir);
    store.record_call("a/b", "stuck", 2, "answered", 1_234);
    store.record_retry("a/b", "stuck", false);
    store.record_retry("other", "verdict", true);
    let text = std::fs::read_to_string(dir.join("calls.jsonl")).unwrap();
    let rows: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(rows.len(), 3, "every call appends, none overwrites: {text}");
    assert_eq!(rows[0]["session"], "ab", "the id is cleaned the same way as the file names");
    assert_eq!((rows[0]["kind"].as_str(), rows[0]["round"].as_u64(), rows[0]["ms"].as_u64()), (Some("stuck"), Some(2), Some(1_234)));
    assert!(rows[0]["retry_passed"].is_null() && rows[0].get("event").is_none());
    assert_eq!((rows[1]["event"].as_str(), rows[1]["retry_passed"].as_bool()), (Some("retry"), Some(false)));
    assert_eq!(rows[2]["retry_passed"].as_bool(), Some(true));
    assert_eq!(rows[2]["session"], "other");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_session_id_keeps_only_safe_characters_and_at_most_80_of_them() {
    let dir = scratch("safe");
    let store = Store::new(&dir);
    let long = format!("{}{}", "a".repeat(80), "b".repeat(20));
    store.update(&long, "", |saved| *saved = State::default());
    assert!(dir.join(format!("{}.state.json", "a".repeat(80))).exists());
    assert_eq!(store.load(&"a".repeat(80)).unwrap(), State::default(), "the cut id is the same session");
    store.update("ü/ ../é", "", |saved| *saved = State::default());
    assert!(dir.join("session.state.json").exists(), "an id with nothing safe in it falls back to a fixed name");
    store.update("ok-1_2", "", |saved| *saved = State::default());
    assert!(dir.join("ok-1_2.state.json").exists(), "dash and underscore stay");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_store_that_cannot_write_never_panics_and_loads_nothing() {
    let dir = scratch("blocked");
    std::fs::write(&dir, "a file where the directory should be").unwrap();
    let store = Store::new(&dir);
    store.update("s", "", |saved| *saved = State::default());
    store.log("s", "stuck", "timeout", "x");
    store.record_call("s", "stuck", 1, "timeout", 5);
    store.record_retry("s", "stuck", true);
    assert!(store.load("s").is_err());
    assert!(dir.is_file(), "nothing replaced the blocking file");
    let _ = std::fs::remove_file(&dir);
}

#[test]
fn the_clock_text_is_right_on_leap_days_century_years_and_the_last_second() {
    assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z", "2000 is a leap year");
    assert_eq!(iso(951_868_800), "2000-03-01T00:00:00Z");
    assert_eq!(iso(1_709_164_800), "2024-02-29T00:00:00Z");
    assert_eq!(iso(1_709_251_199), "2024-02-29T23:59:59Z");
    assert_eq!(iso(4_107_542_400), "2100-03-01T00:00:00Z", "2100 is not a leap year");
    assert_eq!(iso(946_684_799), "1999-12-31T23:59:59Z");
    assert!(now() > 1_766_000_000, "the clock is read from the system");
}

#[test]
fn the_stub_mode_names_are_exact_and_an_unknown_one_is_none() {
    for (name, ok) in [("normal", true), ("never", true), ("loading", true), ("busy", true), ("dead", true),
        ("Normal", false), (" busy", false), ("", false), ("slow", false)] {
        assert_eq!(Mode::parse(name).is_some(), ok, "{name:?}");
    }
}
