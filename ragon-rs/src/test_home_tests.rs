//! The process every launcher test runs in (`test_home.rs`) always ends.

use std::process::Command;
use std::time::{Duration, Instant};

use super::launcher_test_home::{inside, run};

/// A case that says a word and ends, and leaves a program of 30 seconds with its outputs open.
fn leaves_a_program_behind() -> Command {
    let mut command = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    if cfg!(windows) {
        command.args(["/c", "echo said& start /b ping -n 30 127.0.0.1"]);
    } else {
        command.args(["-c", "echo said; sleep 30 &"]);
    }
    command
}

/// Tracker #1606: on Windows a failed test left its server, which held the test's output open, and
/// the run waited for it until the job's own limit.
#[test]
fn a_program_that_a_case_leaves_does_not_hold_the_run() {
    let folder = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let (status, said) = run(
        &mut leaves_a_program_behind(),
        Duration::from_secs(60),
        folder.path(),
    );
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "waited for the program that was left"
    );
    assert!(status.unwrap().success() && said.contains("said"), "{said}");
}

#[test]
fn a_case_that_does_not_end_is_stopped_at_its_limit_and_says_what_it_wrote() {
    let folder = tempfile::tempdir().unwrap();
    let mut command = if cfg!(windows) {
        Command::new("ping")
    } else {
        Command::new("sh")
    };
    command.args(if cfg!(windows) {
        ["-n", "60", "127.0.0.1"]
    } else {
        ["-c", "echo 127.0.0.1; exec sleep 60", ""]
    });
    let started = Instant::now();
    let (status, said) = run(&mut command, Duration::from_secs(3), folder.path());
    assert!(status.is_none() && started.elapsed() < Duration::from_secs(15));
    assert!(said.contains("127.0.0.1"), "{said}");
}

/// Tracker #1808: a Mac's temporary folder is a link, and a case that named the folder behind it for
/// its home started itself again and again.
#[cfg(unix)]
#[test]
fn a_home_named_by_the_folder_behind_a_link_is_the_cases_own() {
    let folder = tempfile::tempdir().unwrap();
    let real = folder.path().canonicalize().unwrap().join("real");
    let link = folder.path().join("link");
    std::fs::create_dir_all(real.join("home")).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(inside(&link.join("home"), &link));
    assert!(inside(&real.join("home"), &link));
    assert!(!inside(folder.path(), &link));
}
