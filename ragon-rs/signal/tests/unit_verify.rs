//! The systemd units `ragon signal setup` writes, checked by the real `systemd-analyze verify`
//! (audit row 133): a key systemd does not know, a misspelt section or an unparsable value in
//! `unit::unit_text` / `unit::template_unit_text` fails here, where a string comparison of the
//! generated text would pass. Skipped where `systemd-analyze` is not installed.

#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

use ragon_signal::unit;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Verifies `text` as `file_name`; the complaints that concern the unit's own syntax. The binary and
/// the account do not exist on a build host, so those two complaints are not the unit's fault.
fn syntax_complaints(scratch: &Scratch, file_name: &str, text: &str) -> Option<Vec<String>> {
    std::fs::create_dir_all(&scratch.0).unwrap();
    let path = scratch.0.join(file_name);
    std::fs::write(&path, text).unwrap();
    let output = Command::new("systemd-analyze").arg("verify").arg(&path).output().ok()?;
    let report = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    Some(
        report
            .lines()
            .filter(|line| line.contains(file_name) || line.contains(&*scratch.0.to_string_lossy()))
            .filter(|line| {
                ["Unknown", "Failed to parse", "Invalid", "Missing", "Unit file", "Assignment outside", "Unknown section"]
                    .iter()
                    .any(|word| line.contains(word))
            })
            .map(str::to_string)
            .collect(),
    )
}

#[test]
fn the_generated_units_pass_systemd_analyze_verify_and_a_misspelt_key_does_not() {
    let scratch = Scratch(std::env::temp_dir().join(format!("ragon-signal-unit-verify-{}", std::process::id())));
    let first = unit::unit_text("768M", "256m");
    let Some(complaints) = syntax_complaints(&scratch, "ragon-signal.service", &first) else {
        eprintln!("systemd-analyze is not installed: skipped");
        return;
    };
    assert!(complaints.is_empty(), "systemd rejects the first unit: {complaints:?}");

    let template = unit::template_unit_text("768M", "256m");
    let complaints = syntax_complaints(&scratch, "ragon-signal@.service", &template).unwrap();
    assert!(complaints.is_empty(), "systemd rejects the template unit: {complaints:?}");

    // The checker itself can fail: the same unit with one key misspelt is reported.
    let bad = first.replace("MemoryMax=", "MemoryMaxx=");
    let complaints = syntax_complaints(&scratch, "ragon-signal-bad.service", &bad).unwrap();
    assert!(complaints.iter().any(|line| line.contains("MemoryMaxx")), "the verifier did not flag the bad key: {complaints:?}");
}
