//! `ragon delegate ledger` and `ragon delegate classes` run as a user runs them: the built binary
//! over a ledger file in a temporary `CODEX_HOME`.

use std::path::PathBuf;
use std::process::Command;

fn run(codex_home: &PathBuf, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-delegate"))
        .args(args)
        .env("CODEX_HOME", codex_home)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

/// The words of the table row that starts with `first`.
fn row<'a>(table: &'a str, first: &str) -> Vec<&'a str> {
    table
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|words| words.first() == Some(&first))
        .unwrap_or_else(|| panic!("no row {first} in:\n{table}"))
}

#[test]
fn ledger_prints_the_counts_of_the_written_ledger_plain_and_as_json() {
    let home = std::env::temp_dir().join(format!("ragon-delegate-ledger-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join("claude-plugin")).unwrap();
    let ledger = [
        r#"{"kind":"task","id":"a","class":"T1","status":"pass"}"#,
        r#"{"kind":"task","id":"b","class":"T1","status":"pass"}"#,
        r#"{"kind":"task","id":"c","class":"T1","status":"pass"}"#,
        r#"{"kind":"task","id":"d","class":"T1","status":"fail"}"#,
        r#"{"kind":"task","id":"e","class":"T1","status":"error"}"#,
        r#"{"kind":"task","id":"f","class":"T2","status":"pass"}"#,
        r#"{"kind":"verdict","id":"a","class":"T1","verdict":"reject"}"#,
        r#"{"kind":"verdict","id":"a","class":"T1","verdict":"accept"}"#,
        r#"{"kind":"verdict","id":"b","class":"T1","verdict":"reject"}"#,
        r#"{"kind":"verdict","id":"f","class":"T2","verdict":"reverted"}"#,
    ];
    std::fs::write(
        home.join("claude-plugin/ledger.jsonl"),
        ledger.join("\n") + "\n",
    )
    .unwrap();

    let (code, table, err) = run(&home, &["ledger"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(row(&table, "CLASS")[1..4], ["TASKS", "ACCEPTED", "PENDING"]);
    // CLASS TASKS ACCEPTED PENDING REJ(verify) REJ(review) REVERTED RATE GATE
    assert_eq!(
        row(&table, "T1"),
        ["T1", "4", "1", "1", "1", "1", "0", "33%", "not", "met"]
    );
    assert_eq!(
        row(&table, "T2"),
        ["T2", "1", "0", "0", "0", "0", "1", "0%", "not", "met"]
    );
    assert_eq!(
        row(&table, "T3"),
        ["T3", "0", "0", "0", "0", "0", "0", "-", "not", "met"]
    );

    let (code, out, err) = run(&home, &["ledger", "--json"]);
    assert_eq!(code, Some(0), "{err}");
    let stats: serde_json::Value = serde_json::from_str(&out).unwrap();
    let t1 = &stats[0];
    assert_eq!(
        [
            &t1["class"],
            &t1["tasks"],
            &t1["accepted"],
            &t1["pending"],
            &t1["rejected_verification"],
            &t1["rejected_review"]
        ],
        [
            &"T1".into(),
            &4.into(),
            &1.into(),
            &1.into(),
            &1.into(),
            &1.into()
        ] as [&serde_json::Value; 6],
        "{stats}"
    );
    assert_eq!(stats.as_array().unwrap().len(), 5, "{stats}");

    // A verdict recorded with `ragon delegate verdict` is in the next reading.
    let (code, _, err) = run(&home, &["verdict", "c", "accept"]);
    assert_eq!(code, Some(0), "{err}");
    let (_, table, _) = run(&home, &["ledger"]);
    assert_eq!(
        row(&table, "T1"),
        ["T1", "4", "2", "0", "1", "1", "0", "50%", "not", "met"]
    );

    let (code, _, err) = run(&home, &["ledger", "--bogus"]);
    assert_eq!(code, Some(2));
    assert!(
        err.contains("usage: ragon delegate ledger [--json]"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn classes_prints_one_row_for_each_class_plain_and_as_json() {
    let home = std::env::temp_dir().join(format!("ragon-delegate-classes-{}", std::process::id()));
    let (code, table, err) = run(&home, &["classes"]);
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(
        row(&table, "CLASS"),
        ["CLASS", "TOOL", "MODEL", "STATUS", "NOTE"]
    );
    assert_eq!(row(&table, "W1")[1..3], ["watch", "no"]);
    assert_eq!(row(&table, "L1")[1..3], ["lookup", "no"]);
    assert_eq!(row(&table, "T1")[1..3], ["task", "yes"]);
    assert_eq!(
        table.lines().count(),
        ragon_delegate::classes::CLASSES.len() + 1,
        "{table}"
    );

    let (code, out, err) = run(&home, &["classes", "--json"]);
    assert_eq!(code, Some(0), "{err}");
    let listed: serde_json::Value = serde_json::from_str(&out).unwrap();
    let codes: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|class| class["code"].as_str())
        .collect();
    for class in ["W1", "L1", "T1", "T5"] {
        assert!(codes.contains(&class), "{class} missing: {codes:?}");
    }
    assert_eq!(
        codes.len(),
        table.lines().count() - 1,
        "the two forms differ: {codes:?}"
    );

    let (code, _, err) = run(&home, &["classes", "--bogus"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("unknown option"), "{err}");
}

/// `ragon update` asks the delegate beside `ragon` for its release (tracker #1905).
#[test]
fn version_names_the_release_the_program_was_built_as() {
    let release = option_env!("RAGON_VERSION").filter(|v| !v.is_empty()).unwrap_or("source");
    let (code, out, err) = run(&std::env::temp_dir(), &["--version"]);
    assert_eq!((code, out), (Some(0), format!("ragon-delegate {release}\n")), "{err}");
}
