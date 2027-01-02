//! `server setup` on the built program, with the readings of a file: one report for a Mac and for a
//! Windows PC, and nothing changed by reading it (tracker #4442).

use std::process::{Command, Output};

use ragon_supervisor::json::{self, Value};

#[cfg(unix)]
const LAPTOP: &str = r#""AC Power:\n Sleep On Power Button 1\n sleep                15\n womp                 0\nBattery Power:\n sleep                1\n""#;

fn setup(name: &str, readings: &str, words: &[&str]) -> Output {
    let folder = std::env::temp_dir().join(format!("ragon-host-setup-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("readings.json");
    std::fs::write(&file, readings).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ragon-supervisor"));
    let out = command.args(["server", "setup"]).args(words).arg(&file).output().unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    out
}

fn plan(name: &str, readings: &str) -> (Option<i32>, String) {
    let out = setup(name, readings, &["--plan", "--readings"]);
    (out.status.code(), String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"))
}

#[cfg(unix)]
fn mac(custom: &str, batt: &str, limit: &str) -> String {
    format!(r#"{{"system": "mac", "pmset_custom": {custom}, "pmset_batt": "{batt}", "gpu_limit_mb": "{limit}"}}"#)
}

#[cfg(unix)]
#[test]
fn a_mac_gets_its_power_settings_named_with_now_and_after() {
    let desktop = r#""AC Power:\n sleep 10\n autorestart 0\n womp 1\n""#;
    let (code, said) = plan("desktop", &mac(desktop, "Now drawing from 'AC Power'", "0\\n"));
    assert_eq!(code, Some(3), "{said}");
    for line in [
        "  change   sleep on mains power, in minutes, 0 is never (pmset sleep): 10 now, 0 after",
        "  change   start again after a power cut (pmset autorestart): 0 now, 1 after",
        "  right    wake for network access (pmset womp): 1",
        "  note     memory limit of the GPU: macOS's default; Ragon reads it and never changes it",
        "Nothing was changed.",
        "To set it later, run `sudo ragon server setup`.",
    ] {
        assert!(said.lines().any(|said| said == line), "{line} is not in:\n{said}");
    }
    assert!(!said.contains("battery"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_mac_as_it_must_be_has_nothing_to_do_and_a_limit_set_by_hand_stays() {
    let right = r#""AC Power:\n sleep 0\n autorestart 1\n womp 1\n""#;
    let (code, said) = plan("right", &mac(right, "Now drawing from 'Battery Power'", "57344"));
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("Everything is right. Nothing to do."), "{said}");
    assert!(said.contains("set by hand to 57344 MB; Ragon reads it and never changes it"), "{said}");
    assert!(said.contains("battery; the node serves while it is on mains power"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_laptop_is_read_by_its_mains_settings_and_has_no_restart_after_a_power_cut() {
    let (code, said) = plan("laptop", &mac(LAPTOP, "Now drawing from 'AC Power'", "0"));
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains("(pmset sleep): 15 now, 0 after"), "{said}");
    assert!(said.contains("(pmset autorestart): this Mac does not have it"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_mac_that_names_no_power_settings_is_missing_something_and_changes_nothing() {
    let (code, said) = plan("silent", &mac(r#""""#, "", ""));
    assert_eq!(code, Some(4), "{said}");
    assert!(said.contains("  missing  power settings: could not be read"), "{said}");
    assert!(said.contains("Nothing was changed: Ragon cannot set what is missing."), "{said}");
}

#[test]
fn mac_readings_work_on_every_platform() {
    let readings = r#"{"system":"mac","pmset_custom":"AC Power:\n sleep 10\n womp 1\n","pmset_batt":"Now drawing from 'AC Power'","gpu_limit_mb":"0"}"#;
    let (code, said) = plan("mac-on-windows", readings);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains("(pmset sleep): 10 now, 0 after"), "{said}");
}

const PC: &str = r#"{"system": "windows", "memory": {"administrator": true, "graphics_chip": true,
    "dedicated_mib": 1872, "physical_mib": 128682, "commit_used_mib": 10079, "page_file_active_mib": 30720,
    "page_files": ["?:\\pagefile.sys"], "graphics_mib": 2048, "graphics_options_mib": [2048, 98304],
    "system_drive": "C:", "free_mib": 1500000, "encryption_on": false, "restart_pending": false}}"#;

#[test]
fn a_windows_pc_gets_the_same_report_with_its_memory_and_the_restart() {
    let (code, said) = plan("pc", PC);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.starts_with("What this node needs of its computer:\n"), "{said}");
    assert!(said.contains("  change   the memory for the Advisor:"), "{said}");
    assert!(said.contains("graphics memory: 2 GB now, 96 GB after."), "{said}");
    assert!(said.contains("Then Windows restarts once."), "{said}");
    assert!(said.contains("Nothing was changed."), "{said}");
}

#[test]
fn a_windows_pc_shows_its_memory_plan_without_rights() {
    let readings = PC.replace(r#""administrator": true"#, r#""administrator": false"#).replace(r#""encryption_on": false"#, r#""encryption_on": null"#);
    let (code, said) = plan("no-rights", &readings);
    assert_eq!(code, Some(3), "{said}");
    assert!(said.contains("graphics memory: 2 GB now, 96 GB after."), "{said}");
    assert!(said.contains("Nothing was changed."), "{said}");
}

#[test]
fn a_windows_pc_without_the_graphics_chip_works_without_the_memory() {
    let (code, said) = plan("no-chip", &PC.replace(r#""graphics_chip": true"#, r#""graphics_chip": false"#));
    assert_eq!(code, Some(4), "{said}");
    assert!(said.contains("(the node works without them)"), "{said}");
    assert!(said.contains("no supported graphics chip"), "{said}");
}

/// A file with readings can only be planned with: the yes is for the computer this runs on.
#[test]
fn readings_never_go_with_a_yes() {
    let out = setup("yes", PC, &["--yes", "--readings"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--readings needs --plan"));
}

/// `install.sh` and `install.ps1` learn from this answer whether the program knows `server setup`. The test of
/// the Mac install gives the same file in the program's place.
#[test]
fn server_help_is_as_the_installers_tests_have_it() {
    let known = json::parse(include_str!("server-help.json")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ragon-supervisor")).args(["server", "--help"]).output().unwrap();
    assert_eq!(out.status.code().map(i64::from), known.get("exit").and_then(Value::as_u64).map(|code| code as i64));
    assert_eq!(String::from_utf8_lossy(&out.stderr), known.get("stderr").and_then(Value::as_str).unwrap());
    assert_eq!(String::from_utf8_lossy(&out.stdout), known.get("stdout").and_then(Value::as_str).unwrap());
}
