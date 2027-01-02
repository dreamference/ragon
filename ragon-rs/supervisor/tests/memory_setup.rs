//! `ragon server memory --plan --readings FILE` of the built program: what the Windows node's set-up
//! would change on a computer with these readings, and why it would not (tracker #4440). The form with
//! a readings file changes nothing, so it runs on every system.

use std::path::PathBuf;
use std::process::Command;

/// A 128 GB computer as it leaves the factory: 2 GB for graphics, a page file Windows manages.
const FACTORY: &str = r#"{
  "administrator": true, "graphics_chip": true, "dedicated_mib": 1872, "physical_mib": 128682,
  "commit_used_mib": 10079, "page_file_active_mib": 30720, "page_files": ["?:\\pagefile.sys"],
  "graphics_mib": 2048, "graphics_options_mib": [512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 98304],
  "system_drive": "C:", "free_mib": 1500000, "encryption_on": false, "restart_pending": false
}"#;

/// The same computer after the set-up.
const SET: &str = r#"{
  "administrator": true, "graphics_chip": true, "dedicated_mib": 98128, "physical_mib": 32426,
  "commit_used_mib": 10079, "page_file_active_mib": 75776, "page_files": ["C:\\pagefile.sys 75776 75776"],
  "graphics_mib": 98304, "graphics_options_mib": [2048, 98304],
  "system_drive": "C:", "free_mib": 1400000, "encryption_on": false, "restart_pending": false
}"#;

/// Runs the program on `readings` with each (`from`, `to`) replaced; its exit code and what it said.
fn plan(name: &str, readings: &str, changes: &[(&str, &str)]) -> (i32, String) {
    let mut text = readings.to_string();
    for (from, to) in changes {
        assert!(text.contains(from), "{from} is not in the readings");
        text = text.replace(from, to);
    }
    let folder = std::env::temp_dir().join(format!("ragon-memory-setup-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file: PathBuf = folder.join("readings.json");
    std::fs::write(&file, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-supervisor"))
        .args(["server", "memory", "--plan", "--readings"])
        .arg(&file)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap(), said)
}

fn has(said: &str, words: &[&str]) {
    for word in words {
        assert!(said.contains(word), "{word:?} is not in: {said}");
    }
}

#[test]
fn the_factory_values_are_named_with_both_changes_and_one_restart() {
    let (code, said) = plan("factory", FACTORY, &[]);
    assert_eq!(code, 3, "{said}");
    has(&said, &["graphics memory: 2 GB now, 96 GB after", "75776 MB", "managed by Windows", "restarts once", "Open programs are closed"]);
    assert!(!said.contains("restart of its own"), "{said}");
}

#[test]
fn both_values_right_asks_nothing() {
    let (code, said) = plan("right", SET, &[]);
    assert_eq!(code, 0, "{said}");
    has(&said, &["already"]);
    assert!(!said.contains("restart"), "{said}");
}

/// The first test box: its graphics memory is right, and the engine's own check named 75,776 MB there.
#[test]
fn only_the_page_file_is_named_when_the_graphics_memory_is_right() {
    let (code, said) = plan(
        "page",
        SET,
        &[(r#""page_file_active_mib": 75776"#, r#""page_file_active_mib": 30720"#), (r"C:\\pagefile.sys 75776 75776", r"?:\\pagefile.sys")],
    );
    assert_eq!(code, 3, "{said}");
    has(&said, &["75776 MB", "restarts once"]);
    assert!(!said.contains("graphics memory:"), "{said}");
}

/// A page file set by hand on another drive stays, and counts.
#[test]
fn a_page_file_on_another_drive_stays() {
    let (code, said) = plan(
        "other-drive",
        SET,
        &[
            (r#""page_file_active_mib": 75776"#, r#""page_file_active_mib": 20480"#),
            (r#""C:\\pagefile.sys 75776 75776""#, r#""C:\\pagefile.sys 4096 4096", "D:\\pagefile.sys 16384 16384""#),
        ],
    );
    assert_eq!(code, 3, "{said}");
    has(&said, &["59392 MB"]);
}

#[test]
fn a_page_file_set_but_not_in_use_needs_the_restart_alone() {
    let (code, said) = plan("waits", SET, &[(r#""page_file_active_mib": 75776"#, r#""page_file_active_mib": 30720"#)]);
    assert_eq!(code, 3, "{said}");
    has(&said, &["set already", "restarts once"]);
}

#[test]
fn a_restart_windows_waits_for_is_named_in_the_question() {
    let (code, said) = plan("pending", FACTORY, &[(r#""restart_pending": false"#, r#""restart_pending": true"#)]);
    assert_eq!(code, 3, "{said}");
    has(&said, &["Windows also waits for a restart of its own"]);
}

#[test]
fn every_reason_against_it_refuses_and_says_that_nothing_was_changed() {
    let cases: &[(&str, &str, &str, &str)] = &[
        ("chip", r#""graphics_chip": true"#, r#""graphics_chip": false"#, "no supported graphics chip"),
        ("option", "65536, 98304]", "65536]", "does not offer 96 GB"),
        ("way-back", "1024, 2048, 4096", "1024, 4096", "the way back"),
        ("disk", r#""free_mib": 1500000"#, r#""free_mib": 60000"#, "free space"),
        ("encryption", r#""encryption_on": false"#, r#""encryption_on": true"#, "BitLocker"),
        ("small", r#""physical_mib": 128682"#, r#""physical_mib": 63000"#, "64 GB"),
        ("no-interface", r#""graphics_mib": 2048"#, r#""graphics_mib": null"#, "Variable Graphics Memory"),
    ];
    for (name, from, to, why) in cases {
        let (code, said) = plan(name, FACTORY, &[(from, to)]);
        assert_eq!(code, 4, "{name}: {said}");
        has(&said, &[why, "Nothing was changed"]);
    }
}

/// A value that could not be read is never taken for a good one.
#[test]
fn what_cannot_be_read_refuses() {
    for (key, value) in [
        ("graphics_chip", "true"),
        ("dedicated_mib", "1872"),
        ("physical_mib", "128682"),
        ("commit_used_mib", "10079"),
        ("page_file_active_mib", "30720"),
        ("page_files", r#"["?:\\pagefile.sys"]"#),
        ("system_drive", r#""C:""#),
        ("free_mib", "1500000"),
        ("encryption_on", "false"),
        ("restart_pending", "false"),
    ] {
        let (code, said) = plan(key, FACTORY, &[(&format!(r#""{key}": {value}"#), &format!(r#""{key}": null"#))]);
        assert_eq!(code, 4, "{key}: {said}");
        has(&said, &["Nothing was changed"]);
    }
    let odd = [(r"?:\\pagefile.sys", r"C:\\pagefile.sys many")];
    let (code, said) = plan("odd", FACTORY, &odd);
    assert_eq!(code, 4, "{said}");
    has(&said, &["page file"]);
}

/// A readings file is for the form that changes nothing.
#[test]
fn a_readings_file_never_changes_a_computer() {
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-supervisor"))
        .args(["server", "memory", "--set-and-restart", "--readings", "x.json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    has(&String::from_utf8_lossy(&out.stderr), &["--readings needs --plan"]);
}

#[test]
fn a_plan_without_rights_shows_the_change() {
    for value in ["false", "null"] {
        let (code, said) = plan(value, FACTORY, &[("\"administrator\": true", &format!("\"administrator\": {value}"))]);
        assert_eq!(code, 3, "{said}");
        has(&said, &["graphics memory: 2 GB now, 96 GB after", "Nothing was changed"]);
    }
}

/// Windows answers a standard user's question about BitLocker with a refusal, so these are the readings
/// of a PC where nobody took administrator rights.
#[test]
fn a_plan_without_rights_shows_the_change_where_bitlocker_cannot_be_read() {
    for value in ["false", "null"] {
        let rights = format!(r#""administrator": {value}"#);
        let changes = [(r#""administrator": true"#, rights.as_str()), (r#""encryption_on": false"#, r#""encryption_on": null"#)];
        let (code, said) = plan(&format!("unread-{value}"), FACTORY, &changes);
        assert_eq!(code, 3, "{said}");
        has(&said, &["graphics memory: 2 GB now, 96 GB after", "BitLocker", "only an administrator", "Nothing was changed"]);
    }
}

/// The unread state alone is let through: protection that was read as on still refuses.
#[test]
fn a_plan_without_rights_still_names_what_is_against_it() {
    for (name, from, to, reason) in [
        ("protected", r#""encryption_on": false"#, r#""encryption_on": true"#, "BitLocker protection is on"),
        ("full", r#""free_mib": 1500000"#, r#""free_mib": 60000"#, "too little free space"),
    ] {
        let (code, said) = plan(name, FACTORY, &[(r#""administrator": true"#, r#""administrator": false"#), (from, to)]);
        assert_eq!(code, 4, "{said}");
        has(&said, &[reason, "Nothing was changed"]);
    }
}

#[test]
fn an_entry_with_a_multi_byte_first_character_is_not_understood() {
    let (code, said) = plan("page-file-bom", FACTORY, &[(r"?:\\pagefile.sys", r"\ufeffC:\\pagefile.sys 0 0")]);
    assert_eq!(code, 4, "{said}");
    has(&said, &["the page file's setting is not understood", "Nothing was changed"]);
}
