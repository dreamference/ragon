//! `ragon-forge task-xml` writes the bytes its declaration names: UTF-16LE with a byte-order mark,
//! to `--out` and to stdout alike, and an XML parser reads them as a task.

use std::process::Command;

fn decode(bytes: &[u8]) -> String {
    assert_eq!(&bytes[..2], [0xFF, 0xFE], "a UTF-16LE byte-order mark");
    let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    assert_eq!(bytes.len() % 2, 0);
    String::from_utf16(&units).expect("UTF-16 throughout")
}

fn parse(text: &str) {
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>"));
    let doc = roxmltree::Document::parse(text).expect("a parser reads the decoded bytes");
    let task = doc.root_element();
    assert_eq!(task.tag_name().name(), "Task");
    let user = task.descendants().find(|n| n.has_tag_name("UserId")).and_then(|n| n.text());
    assert_eq!(user, Some("NT SERVICE\\ragon-node"));
    let start = task.descendants().find(|n| n.has_tag_name("StartBoundary")).and_then(|n| n.text());
    assert_eq!(start, Some("2026-12-16T10:05:00"));
}

#[test]
fn the_task_file_is_utf16_as_declared() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("backup.xml");
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ragon-forge"))
            .args(["task-xml", "backup", "--account", "NT SERVICE\\ragon-node", "--program", "C:\\r\\ragon-forge.exe"])
            .args(["--start", "2026-12-16T10:05:00"])
            .args(extra)
            .output()
            .unwrap()
    };
    let to_file = run(&["--out", out.to_str().unwrap()]);
    assert!(to_file.status.success(), "{}", String::from_utf8_lossy(&to_file.stderr));
    let file = std::fs::read(&out).unwrap();
    parse(&decode(&file));
    let to_stdout = run(&[]);
    assert!(to_stdout.status.success());
    assert_eq!(to_stdout.stdout, file, "stdout carries the same bytes");
    // The check task's drill on December 16 runs on December 16 (one run), from the CLI's bytes.
    let check = dir.path().join("check.xml");
    let made = Command::new(env!("CARGO_BIN_EXE_ragon-forge"))
        .args(["task-xml", "check", "--account", "NT SERVICE\\ragon-node", "--start", "2026-12-16T10:05:00"])
        .arg("--out")
        .arg(&check)
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let text = decode(&std::fs::read(&check).unwrap());
    parse(&text);
    let doc = roxmltree::Document::parse(&text).unwrap();
    let trigger = doc.descendants().find(|n| n.has_tag_name("Triggers")).unwrap();
    let kinds: Vec<&str> = trigger.children().filter(|n| n.is_element()).map(|n| n.tag_name().name()).collect();
    assert_eq!(kinds, ["TimeTrigger"], "{text}");
    assert!(!text.contains("<Day>1</Day>"));
    // A UTF-8 reading of the bytes, what the earlier output was, is not the file.
    assert!(std::str::from_utf8(&file).map_or(true, |t| !t.starts_with("<?xml")));
}
