//! Edge cases the other test files leave out: the answer schema, the state file across restarts and
//! from older shapes, the log and call record, the gate's exhausted branch and the rollout reader.
use ragon_advise::gate::{self, Consult};
use ragon_advise::hook::Level;
use ragon_advise::resolve::{hook_registration, parse_level, status, status_message, Peer, Resolved, Source};
use ragon_advise::rollout::{Item, Rollout, parse};
use ragon_advise::schema::{Verdict, parse as parse_answer};
use ragon_advise::store::{CommandState, State, Store, iso, slot};

/// The gate for commands that ended in the order they were called.
fn stuck(items: &[Item], state: &State) -> Option<Consult> {
    let rollout = Rollout { items: items.to_vec(), ended: (0..items.len()).collect(), ..Rollout::default() };
    gate::stuck(&rollout, items.len().checked_sub(1)?, state)
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("advise-gaps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn cmd(command: &str, code: i64) -> Item {
    Item::Command { id: "c".into(), command: command.into(), output: Some(format!("Process exited with code {code}")) }
}

#[test]
fn the_iso_time_is_right_on_leap_days_and_year_ends() {
    assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(iso(1_709_164_799), "2024-02-28T23:59:59Z");
    assert_eq!(iso(1_709_164_800), "2024-02-29T00:00:00Z");
    assert_eq!(iso(1_709_251_200), "2024-03-01T00:00:00Z");
    assert_eq!(iso(4_102_444_799), "2099-12-31T23:59:59Z");
    assert_eq!(iso(4_102_444_800), "2100-01-01T00:00:00Z");
    assert_eq!(iso(4_107_542_400), "2100-03-01T00:00:00Z", "2100 is not a leap year");
}

#[test]
fn an_answer_is_refused_for_each_missing_or_mistyped_field() {
    let bad = [
        r#"{"findings":[],"next_step":""}"#,
        r#"{"verdict":"ACCEPT","findings":[],"next_step":""}"#,
        r#"{"verdict":"accept","next_step":""}"#,
        r#"{"verdict":"accept","findings":{},"next_step":""}"#,
        r#"{"verdict":"accept","findings":[{"file":"a.rs"}],"next_step":""}"#,
        r#"{"verdict":"accept","findings":[{"text":5}],"next_step":""}"#,
        r#"{"verdict":"accept","findings":[]}"#,
        r#"{"verdict":"accept","findings":[],"next_step":null}"#,
        "} not an object {",
        "{ never closed",
        "",
    ];
    for text in bad {
        assert!(parse_answer(text).is_err(), "{text}");
    }
}

#[test]
fn an_answer_with_prose_around_it_keeps_the_outer_object_and_odd_fields_default() {
    let text = r#"Sure. {"verdict":"unsure","findings":[{"text":"look","line":"3","file":7}],"next_step":"  go  "} Hope that helps"#;
    let answer = parse_answer(text).unwrap();
    assert_eq!(answer.verdict, Verdict::Unsure);
    assert_eq!((answer.findings[0].file.as_str(), answer.findings[0].line), ("", None), "a string line and a number file are dropped, not errors");
    assert_eq!(answer.render(), "- look\nNext step: go");
    let empty = parse_answer(r#"{"verdict":"accept","findings":[],"next_step":"   "}"#).unwrap();
    assert_eq!(empty.render(), "", "nothing to say renders as nothing");
}

#[test]
fn the_answer_size_limit_counts_characters_not_bytes() {
    let fill = "é".repeat(3_400);
    let ok = format!(r#"{{"verdict":"accept","findings":[],"next_step":"{fill}"}}"#);
    assert!(ok.len() > 3_500 && ok.chars().count() <= 3_500);
    assert!(parse_answer(&ok).is_ok(), "3400 two-byte characters are within 700 tokens");
    let over = format!(r#"{{"verdict":"accept","findings":[],"next_step":"{}"}}"#, "é".repeat(3_500));
    assert!(parse_answer(&over).is_err());
}

#[test]
fn a_state_file_from_an_older_shape_loads_with_defaults_and_a_new_run_resumes_it() {
    let d = dir("older");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("s1.state.json"), r#"{"head":"abc","commands":{"make":{"rounds":1,"advice":"x"}},"blocked_turns":[2,"no",3]}"#).unwrap();
    let state = Store::new(&d).load("s1").unwrap();
    assert_eq!((state.head.as_str(), state.consult_at, state.diff_hash.as_str()), ("abc", 0, ""));
    assert_eq!(state.commands["make"], CommandState { rounds: 1, at: 0, advice: "x".into(), told: false, ..CommandState::default() });
    assert_eq!(state.blocked_turns, vec![2, 3], "an entry that is not a number is skipped");
    assert_eq!(state.pending, None);
    std::fs::write(d.join("s2.state.json"), r#"{"pending":{"call":"c","key":"make"}}"#).unwrap();
    assert_eq!(Store::new(&d).load("s2").unwrap().pending, Some(("c".into(), "make".into(), 0)));
    std::fs::write(d.join("s3.state.json"), r#"{"pending":{"key":"make"}}"#).unwrap();
    assert_eq!(Store::new(&d).load("s3").unwrap().pending, None, "a pending entry without its call id is not kept");
    std::fs::write(d.join("s4.state.json"), "[1,2]").unwrap();
    let odd = Store::new(&d).load("s4").unwrap();
    assert_ne!(odd.untimed_until_ms, 0, "it does not say when an answer was over, so it goes by when it was written");
    assert_eq!(State { untimed_until_ms: 0, ..odd }, State::default(), "valid JSON of the wrong shape is an empty state");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_long_session_id_is_cut_at_eighty_characters_and_a_second_store_sees_the_first_ones_state() {
    let d = dir("long");
    let id = "a".repeat(120);
    let first = Store::new(&d);
    first.update(&id, "", |saved| *saved = State { consult_at: 4, ..State::default() });
    assert!(d.join(format!("{}.state.json", "a".repeat(80))).exists());
    let second = Store::new(&d);
    assert_eq!(second.load(&"a".repeat(80)).unwrap().consult_at, 4, "a restart finds the state under the cut name");
    assert_eq!(second.load("../..").unwrap_err().kind(), std::io::ErrorKind::NotFound, "an id of only separators falls back to the fixed name, which was never saved");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_log_and_the_call_record_append_across_restarts_without_content() {
    let d = dir("log");
    Store::new(&d).log("s", "stuck", "timeout", &format!("line one\nline two {}", "z".repeat(800)));
    Store::new(&d).log("s", "verdict", "skipped", "second");
    let log = std::fs::read_to_string(d.join("s.log")).unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2, "the newline inside a reason does not start a second line");
    assert!(lines[0].contains("stuck timeout line one line two"));
    assert!(lines[0].len() < 560, "a reason is cut at 500 characters: {}", lines[0].len());
    assert!(lines[1].ends_with("verdict skipped second"));
    Store::new(&d).record_call("s", "stuck", 2, "timeout", 1500);
    Store::new(&d).record_retry("s", "stuck", false);
    let calls: Vec<serde_json::Value> = std::fs::read_to_string(d.join("calls.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((calls[0]["round"].as_u64(), calls[0]["ms"].as_u64(), calls[0]["outcome"].as_str()), (Some(2), Some(1500), Some("timeout")));
    assert!(calls[0]["retry_passed"].is_null());
    assert_eq!((calls[1]["event"].as_str(), calls[1]["retry_passed"].as_bool()), (Some("retry"), Some(false)));
    assert!(calls.iter().all(|c| c.get("reason").is_none() && c.get("advice").is_none()), "no content in the record");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_spent_command_is_told_once_and_a_passing_last_item_never_consults() {
    let mut state = State::default();
    state.commands.insert(slot("make"), CommandState { rounds: 2, at: 0, advice: "a".into(), told: false, ..CommandState::default() });
    let items = [cmd("make", 1)];
    assert_eq!(stuck(&items, &state), Some(Consult::Exhausted { key: "make".into() }));
    state.commands.get_mut(&slot("make")).unwrap().told = true;
    assert_eq!(stuck(&items, &state), None, "the user was told: no further call or notice");
    state.commands.get_mut(&slot("make")).unwrap().told = false;
    assert_eq!(stuck(&[cmd("make", 1), cmd("make", 0)], &state), None, "the last run passed");
    let mut second = State::default();
    second.commands.insert(slot("make"), CommandState { rounds: 1, at: 0, advice: "try X".into(), told: false, ..CommandState::default() });
    assert_eq!(
        stuck(&items, &second),
        Some(Consult::Stuck { key: "make".into(), round: 2, prior: Some("try X".into()) }),
        "one failure after advice asks for the second round with the advice"
    );
    assert_eq!(stuck(&[Item::Assistant("hi".into())], &State::default()), None, "an item that is not a command");
    let no_code = Item::Command { id: "c".into(), command: "make".into(), output: Some("killed".into()) };
    assert_eq!(stuck(&[no_code.clone(), no_code.clone(), no_code], &State::default()), None, "no exit code is not a failure");
}

#[test]
fn the_rollout_reader_skips_what_it_cannot_use() {
    let lines = [
        "not json".to_string(),
        r#"{"type":"event_msg","payload":{"type":"message","role":"user","content":"ignored"}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"a"},{"type":"x"},{"text":"b"}]}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":"   "}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":"rules"}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"function_call","call_id":"k","arguments":"{\"cmd\":5}"}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"function_call","call_id":"k","arguments":"{not json"}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"function_call","call_id":"w","arguments":"{\"command\":[\"git\",\"status\"]}"}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"other","output":"orphan"}}"#.to_string(),
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"w","output":{"exit":1}}}"#.to_string(),
    ];
    let items = parse(&lines.join("\n")).items;
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0], Item::User("a\nb".into()), "parts without text are dropped");
    assert_eq!(items[1], Item::Command { id: "w".into(), command: "git status".into(), output: Some(r#"{"exit":1}"#.into()) });
    assert_eq!(parse("").items, Vec::<Item>::new());
}

#[test]
fn an_output_goes_to_the_latest_call_with_its_id_and_a_later_call_does_not_get_an_earlier_output() {
    let call = |id: &str, c: &str| format!(r#"{{"type":"response_item","payload":{{"type":"function_call","call_id":"{id}","arguments":"{{\"cmd\":\"{c}\"}}"}}}}"#);
    let out = |id: &str, o: &str| format!(r#"{{"type":"response_item","payload":{{"type":"custom_tool_call_output","call_id":"{id}","output":"{o}"}}}}"#);
    let items = parse(&[call("1", "a"), call("1", "b"), out("1", "done")].join("\n")).items;
    let outputs: Vec<Option<&str>> = items.iter().map(|i| if let Item::Command { output, .. } = i { output.as_deref() } else { None }).collect();
    assert_eq!(outputs, vec![None, Some("done")]);
}

#[test]
fn the_level_word_is_trimmed_and_any_other_word_means_auto() {
    assert_eq!(parse_level(Some("  OFF ")), Level::Off);
    assert_eq!(parse_level(Some("Verdict")), Level::Verdict);
    for other in [Some("on"), Some(""), Some("offf"), None] {
        assert_eq!(parse_level(other), Level::Auto, "{other:?}");
    }
}

#[test]
fn the_registered_hooks_carry_a_timeout_and_a_wait_in_whole_minutes() {
    let resolved = Resolved { peer: Peer { name: "spark".into(), url: "u".into(), advisor: true }, source: Source::Config };
    let entries = hook_registration(Some(&resolved), Level::Auto, "ragon", 210);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["command"], "ragon advise --hook PostToolUse");
    assert_eq!(entries[1]["timeout_sec"], 210);
    assert_eq!(entries[1]["statusMessage"], status_message("spark", 3));
    assert_eq!(hook_registration(Some(&resolved), Level::Verdict, "ragon", 31)[0]["statusMessage"], status_message("spark", 1), "a minute at least");
    assert_eq!(hook_registration(Some(&resolved), Level::Auto, "ragon", 0)[0]["statusMessage"], status_message("spark", 1), "a timeout under 30 s does not underflow");
    assert_eq!(hook_registration(Some(&resolved), Level::Auto, "ragon", 1230)[0]["statusMessage"], status_message("spark", 20));
    assert!(status(Some(&resolved), Level::Off).contains("advisor.level is off"));
}
