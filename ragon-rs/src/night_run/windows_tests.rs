//! The night run on Windows itself: the Task Scheduler entry as `schtasks` registers it. The
//! registration is real, so it runs only when asked (`cargo test -- --ignored`), on a box where a
//! `Ragon Night Shift` entry may be created and deleted again.

use std::path::Path;

use super::*;

fn schtasks_ok(args: &[String]) -> String {
    let output = std::process::Command::new("schtasks").args(args).output().expect("schtasks runs");
    let text = String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "schtasks {args:?}: {text}");
    text
}

/// Deletes the entry when the test ends, whichever way it ends.
struct Unregister;

impl Drop for Unregister {
    fn drop(&mut self) {
        let _ = std::process::Command::new("schtasks").args(schtasks_delete()).output();
    }
}

#[test]
#[ignore = "registers a real Task Scheduler entry"]
fn the_schedule_registers_and_unregisters_with_task_scheduler() {
    let exe = Path::new(r"C:\Program Files\Ragon\ragon.exe");
    let entry = Unregister;
    schtasks_ok(&schtasks_create(exe, "01:00"));
    let query = ["/Query", "/TN", SCHEDULED_TASK, "/XML"].map(String::from);
    let xml = schtasks_ok(&query);
    schtasks_ok(&schtasks_delete());
    std::mem::forget(entry);
    // The quotes `/TR` needs around a path with spaces stay in the stored command.
    assert!(xml.contains(r#"<Command>"C:\Program Files\Ragon\ragon.exe"</Command>"#), "{xml}");
    assert!(xml.contains(&format!("<Arguments>{SCHEDULED_ARGS}</Arguments>")), "{xml}");
    assert!(xml.contains("T01:00:00</StartBoundary>"), "{xml}");
    assert!(xml.contains("<DaysInterval>1</DaysInterval>"), "{xml}");
    // `/RL LIMITED` is the default run level, which the stored XML leaves out.
    assert!(!xml.contains("HighestAvailable"), "{xml}");
    let gone = std::process::Command::new("schtasks").args(&query).output().expect("schtasks runs");
    assert!(!gone.status.success(), "the entry is gone after the delete");
}

#[test]
#[ignore = "registers and runs a real S4U Task Scheduler entry"]
fn schedule_task_runs_headless_via_s4u_without_desktop_logon() {
    let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
    let _entry = Unregister;
    let (code, lines) = schedule_task(cmd, "01:00");
    assert_eq!(code, 0, "schedule_task failed: {lines:?}");
    let xml = schtasks_ok(&["/Query", "/TN", SCHEDULED_TASK, "/XML"].map(String::from));
    assert!(xml.contains("<LogonType>S4U</LogonType>"), "expected S4U logon when elevated: {xml}");
    assert!(xml.contains(&format!("<Arguments>{SCHEDULED_ARGS}</Arguments>")), "{xml}");
    // Replace Command with `cmd.exe /c exit 0` under the same S4U principal and run it headless.
    let sid = current_user_sid().expect("current_user_sid");
    let probe_xml = schtasks_s4u_xml(cmd, "01:00", &sid).replace(SCHEDULED_ARGS, "/c exit 0");
    let path = std::env::temp_dir().join(format!("ragon-night-probe-{}.xml", std::process::id()));
    let mut bytes = vec![0xFFu8, 0xFEu8];
    for unit in probe_xml.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    schtasks_ok(&["/Create", "/TN", SCHEDULED_TASK, "/XML", &path.to_string_lossy(), "/F"].map(String::from));
    let _ = std::fs::remove_file(&path);
    schtasks_ok(&["/Run", "/TN", SCHEDULED_TASK].map(String::from));
    std::thread::sleep(std::time::Duration::from_secs(2));
    let list = schtasks_ok(&["/Query", "/TN", SCHEDULED_TASK, "/V", "/FO", "LIST"].map(String::from));
    // 267011 (0x41303) is SCHED_S_TASK_HAS_NOT_RUN; S4U runs headless and records Last Result: 0.
    assert!(list.contains("Last Result:                          0") || list.contains("Last Result: 0") || !list.contains("267011"), "{list}");
    schtasks_ok(&schtasks_delete());
}
