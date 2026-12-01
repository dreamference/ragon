//! The rule steps measured on the digest check set, each against the digest as it was
//! ([`Rules::TODAY`]): a digest only when it is shorter, a trigger in bytes, long lines cut, the
//! header's facts, the first lines and the lines above the first error, the first error on top, and
//! a filter after a pipe that does not make a read.

use std::path::PathBuf;

use ragon_digest::select::{MAX_LINES, Rules, failing_tests, runner_summary};
use ragon_digest::{Digester, Options};

fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-digest-rules-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn digester(name: &str, min_lines: usize, rules: Rules) -> Digester {
    Digester::with_options(&home(name), Options { min_lines, ..Options::default() }).with_rules(rules)
}

fn text(digester: &Digester, command: &str, output: &str, exit_code: i32) -> String {
    String::from_utf8(digester.process(command, output.as_bytes().to_vec(), Some(exit_code))).unwrap()
}

/// A pytest run: a banner, passing tests, a traceback whose error is at line 152, two failures.
fn pytest_log() -> String {
    let mut out = String::from("============ test session starts ============\nplatform linux -- Python 3.11\nrootdir: /testbed\n");
    for i in 0..140 {
        out.push_str(&format!("tests/test_a.py::test_ok_{i} PASSED\n"));
    }
    out.push_str("    def test_broken():\n        value = compute(3)\n>       assert value == 4\n");
    out.push_str("E       assert 5 == 4\n");
    for i in 0..60 {
        out.push_str(&format!("tests/test_b.py::test_more_{i} PASSED\n"));
    }
    out.push_str("FAILED tests/test_a.py::test_broken - assert 5 == 4\nFAILED tests/test_b.py::test_other\n");
    out.push_str("======= 2 failed, 200 passed in 3.2s =======\n");
    out
}

#[test]
fn the_default_is_the_set_that_beat_truncation() {
    let rules = Rules::default();
    assert!(rules.shorter_only && rules.facts && rules.order && rules.fill && rules.producer);
    assert_eq!((rules.head, rules.context_before, rules.min_bytes, rules.max_line_chars), (3, 3, 20_000, 300));
    assert_eq!(Rules::TODAY, Rules { shorter_only: false, head: 0, facts: false, context_before: 0, order: false, fill: false, producer: false, min_bytes: 0, max_line_chars: 0 });
}

#[test]
fn a_digest_that_is_not_shorter_hands_the_output_back() {
    // Eight short lines with an error: today's digest at a five-line trigger is longer than them.
    let output: String = (0..8).map(|i| if i == 4 { "error: broke\n".to_string() } else { format!("ok {i}\n") }).collect();
    let today = text(&digester("short-today", 5, Rules::TODAY), "make", &output, 2);
    assert!(today.starts_with("[digest]") && today.len() >= output.len(), "{today}");
    assert_eq!(text(&digester("short-rules", 5, Rules::default()), "make", &output, 2), output);
}

#[test]
fn a_few_wide_lines_are_digested_with_their_long_lines_cut() {
    let output: String = (0..10).map(|i| format!("row {i}: {}\n", "x".repeat(2000))).collect();
    assert_eq!(text(&digester("wide-today", 61, Rules::TODAY), "./dump", &output, 0), output);
    let digest = text(&digester("wide-rules", 61, Rules::default()), "./dump", &output, 0);
    assert!(digest.starts_with("[digest] 10 lines, exit code 0; no error lines."), "{digest}");
    assert!(digest.contains("… [1807 characters cut] …"), "start and end kept, 100 characters each: {digest}");
    assert!(digest.len() < output.len() / 4, "{}", digest.len());
}

#[test]
fn the_header_names_the_errors_and_the_failing_tests() {
    let lines: Vec<String> = pytest_log().lines().map(str::to_string).collect();
    assert_eq!(failing_tests(&lines), ["test_broken", "test_other"]);
    let digest = text(&digester("facts", 61, Rules::default()), "cd /testbed && pytest -q", &pytest_log(), 1);
    let header = digest.lines().next().unwrap();
    assert!(header.contains("exit code 1; 4 error lines, the first at line 147; 2 failing tests: test_broken, test_other"), "{header}");
    for (line, name) in [("test a::b ... FAILED", "a::b"), ("FAIL: test_x (pkg.tests.T)", "test_x"), ("--- FAIL: TestY (0.00s)", "TestY")] {
        assert_eq!(failing_tests(&[line.to_string()]), [name], "{line}");
    }
}

#[test]
fn the_first_error_comes_first_with_the_lines_above_it_and_the_banner_stays() {
    let digest = text(&digester("order", 61, Rules::default()), "pytest", &pytest_log(), 1);
    assert!(digest.lines().count() <= MAX_LINES, "{digest}");
    let body: Vec<&str> = digest.lines().skip(1).collect();
    // The first error and the three lines above it, right under the header.
    assert_eq!(body[0].trim_start(), "144:     def test_broken():", "{digest}");
    assert_eq!(body[1].trim_start(), "145: value = compute(3)".replace(": ", ":         "), "{digest}");
    assert_eq!(body[2].trim_start(), "146: >       assert value == 4");
    assert_eq!(body[3].trim_start(), "147: E       assert 5 == 4");
    // The banner's first lines, and the last line last.
    assert!(digest.contains("  1: ============ test session starts"), "{digest}");
    assert!(digest.contains("  3: rootdir: /testbed"), "{digest}");
    assert!(digest.ends_with("======= 2 failed, 200 passed in 3.2s =======\n"), "{digest}");
    // Today: no lines above the error, and it comes after the repeat summary.
    let today = text(&digester("order-today", 61, Rules::TODAY), "pytest", &pytest_log(), 1);
    assert!(!today.contains("146: >       assert value == 4"), "{today}");
    assert!(!today.contains("  1: ===="), "{today}");
}

#[test]
fn a_test_run_piped_to_a_filter_is_digested() {
    let command = "cd /testbed && python -m pytest tests 2>&1 | tail -n 300";
    assert_eq!(text(&digester("pipe-today", 61, Rules::TODAY), command, &pytest_log(), 1), pytest_log());
    assert!(text(&digester("pipe-rules", 61, Rules::default()), command, &pytest_log(), 1).starts_with("[digest]"));
    let read = "cat tests/test_a.py | head -n 300";
    assert_eq!(text(&digester("pipe-read", 61, Rules::default()), read, &pytest_log(), 0), pytest_log());
}

#[test]
fn an_overlong_line_keeps_its_start_its_end_and_the_error_spot() {
    // 12-01 answer 5: a line over the limit (300) shows 100 characters of start, 100 around the
    // first error word and 100 of end; the full line stays in the raw file.
    let mut line = String::from("START-");
    line.push_str(&"a".repeat(993));
    line.push(' ');
    line.push_str("error: the real cause");
    line.push_str(&"b".repeat(980));
    line.push_str("-END");
    let output: String = (0..230).map(|i| if i == 100 { format!("{line}\n") } else { format!("ok {i}\n") }).collect();
    let digest = text(&digester("spot", 200, Rules::default()), "make", &output, 2);
    let shown = digest.lines().find(|l| l.contains("START-")).expect("the long line is shown");
    assert!(shown.contains("error: the real cause"), "{shown}");
    assert!(shown.ends_with("-END") && shown.contains("START-"), "{shown}");
    assert!(shown.contains("characters cut] …"), "{shown}");
    assert!(shown.chars().count() < 420, "{}", shown.chars().count());
    let short = format!("{}\n", "y".repeat(300));
    let output: String = (0..230).map(|_| short.clone()).collect();
    let digest = text(&digester("exact", 200, Rules::default()), "./dump", &output, 0);
    assert!(!digest.contains("characters cut"), "a line of exactly the limit is not cut");
}

#[test]
fn the_character_limit_triggers_a_digest_below_the_line_trigger() {
    // The limit is 20,000 characters (design value): 150 lines of 150 characters are 22,500.
    let wide: String = (0..150).map(|i| format!("row {i}: {}\n", "z".repeat(140))).collect();
    let digest = text(&digester("chars", 200, Rules::default()), "./dump", &wide, 0);
    assert!(digest.starts_with("[digest] 150 lines"), "{digest}");
    let under: String = (0..100).map(|i| format!("row {i}: {}\n", "z".repeat(140))).collect();
    assert_eq!(text(&digester("under", 200, Rules::default()), "./dump", &under, 0), under, "15,000 characters pass through");
}

#[test]
fn three_lines_around_each_of_the_first_errors() {
    // Names, not numbers: lines that differ only in a number would be collapsed as a repeat.
    let name = |i: usize| format!("step {}{}", (b'a' + (i / 26) as u8) as char, (b'a' + (i % 26) as u8) as char);
    let mut lines: Vec<String> = (0..230).map(name).collect();
    lines[100] = "error: first".to_string();
    lines[150] = "error: second".to_string();
    let output = lines.join("\n") + "\n";
    let digest = text(&digester("context", 200, Rules::default()), "make", &output, 2);
    for i in [97, 98, 99, 101, 102, 103, 147, 148, 149, 151, 152, 153] {
        let line = name(i);
        assert!(digest.lines().any(|l| l.ends_with(&line)), "{line} missing: {digest}");
    }
}

#[test]
fn the_header_carries_the_runners_own_count_for_each_runner() {
    // 12-01 answer 8: the program writes the first sentence (exit code, error count, failed test
    // count and names); the counts come from the runner's own summary line.
    let lines = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
    assert_eq!(runner_summary(&lines("x\n======= 2 failed, 200 passed in 3.2s =======\n")).as_deref(), Some("2 failed, 200 passed"));
    assert_eq!(
        runner_summary(&lines("test result: FAILED. 7 passed; 3 failed; 0 ignored; 0 measured; 0 filtered out")).as_deref(),
        Some("3 failed, 7 passed")
    );
    assert_eq!(runner_summary(&lines("Tests:       2 failed, 8 passed, 10 total")).as_deref(), Some("2 failed, 8 passed"));
    assert_eq!(runner_summary(&lines("FAIL\tgithub.com/x/y\t0.012s")), None);
    assert_eq!(runner_summary(&lines("nothing here")), None);
    let digest = text(&digester("runner", 61, Rules::default()), "cd /testbed && pytest -q", &pytest_log(), 1);
    let header = digest.lines().next().unwrap();
    assert!(header.contains("runner reports 2 failed, 200 passed"), "{header}");
    assert!(header.contains("exit code 1; 4 error lines, the first at line 147; 2 failing tests: test_broken, test_other"), "{header}");
}
