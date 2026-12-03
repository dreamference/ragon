//! T30: limits per user, group and fleet (Admin UI §12.4, RQ-29.1, RQ-29.2, RQ-60.1). A mocked
//! clock (a plain number of seconds); no file, no network.

use ragon_web_server::limits::Limits;
use ragon_web_server::limits::Verdict;

// 2026-12-03 10:00:00 UTC.
const NOW: u64 = 1_796_292_000;

fn table(fleet: &str, groups: &str, users: &str) -> Limits {
    let json = format!(r#"{{"version":1,"fleet":{fleet},"groups":{groups},"users":{users}}}"#);
    Limits::parse(&json).expect("table parses")
}

fn refused(v: Verdict) -> String {
    match v {
        Verdict::Refuse(m) => m,
        Verdict::Allow => panic!("expected a refusal"),
    }
}

const NONE: &str = r#"{"sessions":null,"tokensPerDay":null}"#;

#[test]
fn no_limit_anywhere_allows() {
    let t = table(NONE, "{}", "{}");
    assert_eq!(t.check_start("ann", 50, 10_000_000_000, NOW), Verdict::Allow);
}

#[test]
fn precedence_is_user_then_group_then_fleet() {
    let t = table(
        r#"{"sessions":4,"tokensPerDay":1000}"#,
        r#"{"team":{"members":["ann","bob"],"sessions":2,"tokensPerDay":null}}"#,
        r#"{"ann":{"sessions":null,"tokensPerDay":0}}"#,
    );
    let ann = t.effective("ann").unwrap();
    assert_eq!((ann.sessions, ann.tokens_per_day), (Some(2), Some(0)));
    let bob = t.effective("bob").unwrap();
    assert_eq!((bob.sessions, bob.tokens_per_day), (Some(2), Some(1000)));
    let zed = t.effective("zed").unwrap();
    assert_eq!((zed.sessions, zed.tokens_per_day), (Some(4), Some(1000)));
}

#[test]
fn sessions_limit_message_names_the_limit() {
    let t = table(r#"{"sessions":2,"tokensPerDay":null}"#, "{}", "{}");
    assert_eq!(t.check_start("ann", 1, 0, NOW), Verdict::Allow);
    let m = refused(t.check_start("ann", 2, 0, NOW));
    assert!(m.contains("2 sessions at once"), "{m}");
}

#[test]
fn tokens_limit_message_names_limit_and_reset_time() {
    let t = table(r#"{"sessions":null,"tokensPerDay":1000}"#, "{}", "{}");
    assert_eq!(t.check_start("ann", 0, 999, NOW), Verdict::Allow);
    let m = refused(t.check_start("ann", 0, 1000, NOW));
    assert!(m.contains("1000 tokens"), "{m}");
    assert!(m.contains("2026-12-04 00:00 UTC"), "{m}");
    // One second before midnight still resets at that midnight; the next second is a new day.
    let late = 1_796_342_399;
    assert!(refused(t.check_start("ann", 0, 1000, late)).contains("2026-12-04 00:00"));
    assert!(refused(t.check_start("ann", 0, 1000, late + 1)).contains("2026-12-05 00:00"));
}

#[test]
fn zero_is_a_limit_not_unset() {
    let t = table(r#"{"sessions":0,"tokensPerDay":null}"#, "{}", "{}");
    assert!(matches!(t.check_start("ann", 0, 0, NOW), Verdict::Refuse(_)));
}

#[test]
fn a_user_in_two_groups_gets_the_stricter_limit() {
    let t = table(
        NONE,
        r#"{"a":{"members":["ann"],"sessions":5,"tokensPerDay":null},"b":{"members":["ann"],"sessions":3,"tokensPerDay":50}}"#,
        "{}",
    );
    let e = t.effective("ann").unwrap();
    assert_eq!((e.sessions, e.tokens_per_day), (Some(3), Some(50)));
}

#[test]
fn a_missing_or_damaged_table_refuses_everything() {
    for json in [None, Some(""), Some("{"), Some(r#"{"version":2,"fleet":{"sessions":null,"tokensPerDay":null},"groups":{},"users":{}}"#)] {
        let t = Limits::from_json_or_closed(json);
        assert!(matches!(t.check_start("ann", 0, 0, NOW), Verdict::Refuse(_)), "{json:?}");
    }
}

#[test]
fn out_of_range_unknown_field_and_bad_names_are_refused_at_parse() {
    let bad = [
        r#"{"version":1,"fleet":{"sessions":65,"tokensPerDay":null},"groups":{},"users":{}}"#,
        r#"{"version":1,"fleet":{"sessions":null,"tokensPerDay":100000001},"groups":{},"users":{}}"#,
        r#"{"version":1,"fleet":{"sessions":-1,"tokensPerDay":null},"groups":{},"users":{}}"#,
        r#"{"version":1,"fleet":{"sessions":null,"tokensPerDay":null,"x":1},"groups":{},"users":{}}"#,
        r#"{"version":1,"fleet":{"sessions":null,"tokensPerDay":null},"groups":{"a b":{"members":[],"sessions":null,"tokensPerDay":null}},"users":{}}"#,
        r#"{"version":1,"fleet":{"sessions":null,"tokensPerDay":null},"groups":{},"users":{"../x":{"sessions":1,"tokensPerDay":null}}}"#,
    ];
    for json in bad {
        assert!(Limits::parse(json).is_err(), "{json}");
    }
}

#[test]
fn a_name_that_breaks_the_rule_is_refused_even_with_no_limits() {
    let t = table(NONE, "{}", "{}");
    assert!(matches!(t.check_start("a b", 0, 0, NOW), Verdict::Refuse(_)));
    assert!(matches!(t.check_start("", 0, 0, NOW), Verdict::Refuse(_)));
}

#[test]
fn the_table_python_writes_parses() {
    let json = r#"{"fleet":{"sessions":null,"tokensPerDay":null},"groups":{"team":{"members":["ann"],"sessions":2,"tokensPerDay":null}},"users":{},"version":1}"#;
    assert!(Limits::parse(json).is_ok());
}
