//! Branching helpers of the digest crate that the end-to-end tests reach only on their main path:
//! the structured-output test, the retelling cut, the window cap and the runner's own counts.

use ragon_digest::model::{MAX_WINDOWS, PROMPT_LINES, RETELLING_CHARS, retelling, windows};
use ragon_digest::select::runner_summary;
use ragon_digest::structured;

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn machine_formats_and_diffs_are_structured_and_plain_logs_are_not() {
    assert!(structured(b"{\"a\": 1, \"b\": [1, 2]}\n"));
    assert!(structured(b"  [1, 2, 3]\n"));
    assert!(structured(b"[{\"a\": 1}]"));
    assert!(structured(b"{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n"), "json lines");
    assert!(structured(b"diff --git a/x b/x\nindex 1..2\n"));
    assert!(structured(b"--- a/x\n+++ b/x\n@@ -1 +1 @@\n"));
    // A brace-led line with no closing brace at the end is not JSON.
    assert!(!structured(b"{ this is a log line\nand more text\n"));
    // A bracket log prefix is not a JSON array.
    assert!(!structured(b"[INFO] starting\n[INFO] done\n"));
    assert!(!structured(b"error: could not compile\nwarning: unused\n"));
    assert!(!structured(b""));
}

#[test]
fn csv_needs_five_rows_with_the_same_separator_count() {
    let csv = "a,b,c\n1,2,3\n4,5,6\n7,8,9\n10,11,12\n";
    assert!(structured(csv.as_bytes()));
    assert!(structured(csv.replace(',', "\t").as_bytes()), "tsv");
    assert!(!structured(b"a,b,c\n1,2,3\n4,5,6\n7,8,9\n"), "four rows are too few");
    assert!(!structured(b"a,b,c\n1,2,3\n4,5\n7,8,9\n10,11,12\n"), "a ragged row");
    assert!(!structured(b"a,b\n1,2\n3,4\n5,6\n7,8\n"), "one separator is prose, not a table");
}

#[test]
fn the_retelling_stops_at_the_second_sentence_and_not_at_a_decimal_point() {
    assert_eq!(retelling("One. Two. Three."), "One. Two.");
    assert_eq!(retelling("Took 3.5 seconds. Then failed! Ignored."), "Took 3.5 seconds. Then failed!");
    assert_eq!(retelling("  spread\n over   lines.\n\nSecond one?  Third"), "spread over lines. Second one?");
    assert_eq!(retelling("没有错误。 全部通过。 多余的"), "没有错误。 全部通过。");
    assert_eq!(retelling("no full stop at all"), "no full stop at all");
    assert_eq!(retelling(""), "");
}

#[test]
fn an_overlong_retelling_is_cut_with_an_ellipsis_within_its_limit() {
    let long = "x".repeat(RETELLING_CHARS * 2);
    let cut = retelling(&long);
    assert_eq!(cut.chars().count(), RETELLING_CHARS);
    assert!(cut.ends_with('…'));
    let exact = "y".repeat(RETELLING_CHARS);
    assert_eq!(retelling(&exact), exact, "a text at the limit is kept whole");
    let wide = "é".repeat(RETELLING_CHARS + 5);
    assert_eq!(retelling(&wide).chars().count(), RETELLING_CHARS, "cut on a character, not a byte");
}

#[test]
fn many_windows_keep_the_first_the_last_and_those_with_an_error() {
    let total = PROMPT_LINES * 7 + 10;
    let mut all: Vec<String> = (0..total).map(|i| format!("plain line {i}")).collect();
    // Windows are chunks of PROMPT_LINES: put an error in chunk 5 only.
    let error_at = PROMPT_LINES * 5 + 3;
    all[error_at] = "error[E0308]: mismatched types".to_string();
    let got = windows(&all);
    assert_eq!(got.len(), MAX_WINDOWS.min(got.len()));
    assert!(got.len() <= MAX_WINDOWS);
    assert_eq!(got[0][0], 0, "the first window is kept");
    assert_eq!(*got.last().unwrap().last().unwrap(), total - 1, "the last window is kept");
    assert!(got.iter().any(|w| w.contains(&error_at)), "the window with the error is kept");
    let mut flat: Vec<usize> = got.iter().flatten().copied().collect();
    let before = flat.clone();
    flat.sort_unstable();
    assert_eq!(flat, before, "windows stay in order");
}

#[test]
fn a_short_output_is_one_window_holding_every_line() {
    let all = lines(&["a", "b", "c"]);
    assert_eq!(windows(&all), vec![vec![0, 1, 2]]);
    assert_eq!(windows(&[]), vec![Vec::<usize>::new()]);
}

#[test]
fn the_runner_summary_reports_only_runs_with_failures_and_the_last_counts_line() {
    let rust = lines(&["running 3 tests", "test result: FAILED. 2 passed; 1 failed; 0 ignored"]);
    assert_eq!(runner_summary(&rust).as_deref(), Some("1 failed, 2 passed"));
    let pytest = lines(&["=========== 2 failed, 5 passed in 1.20s ==========="]);
    assert_eq!(runner_summary(&pytest).as_deref(), Some("2 failed, 5 passed"));
    let jest = lines(&["Tests:       3 failed, 7 total"]);
    assert_eq!(runner_summary(&jest).as_deref(), Some("3 failed"), "an absent part is left out");
    let green = lines(&["test result: ok. 9 passed; 0 failed; 0 ignored"]);
    assert_eq!(runner_summary(&green), None, "no failures, no counts");
    let go = lines(&["FAIL\texample.com/pkg\t0.01s"]);
    assert_eq!(runner_summary(&go), None);
    let two = lines(&["test result: FAILED. 1 passed; 4 failed;", "test result: FAILED. 8 passed; 2 failed;"]);
    assert_eq!(runner_summary(&two).as_deref(), Some("2 failed, 8 passed"), "the last line wins");
}
