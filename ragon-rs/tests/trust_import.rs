//! What the system's own trust command receives when a primary's certificate is imported.
//! Alone in its program: it sets `HOME`, `PATH` and `TMPDIR`.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use ragon_launcher::auth::{pin, trust_replaced};

/// The pin is replaced, and then removed, between the check and the command's own read. The command
/// still gets the certificate the user said yes to, also when it takes longer than a start waits.
#[test]
fn the_trust_command_receives_the_checked_certificate_and_no_later_pin() {
    let outer = tempfile::tempdir().unwrap();
    // Linux takes any bytes in a folder's name; the commands must get exactly these.
    #[cfg(target_os = "linux")]
    let dir = outer.path().join(std::ffi::OsStr::from_bytes(b"not-\xff-unicode"));
    #[cfg(not(target_os = "linux"))]
    let dir = outer.path().join("plain");
    let home = dir.join("home");
    let tools = outer.path().join("tools");
    let received = outer.path().join("received");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    // A folder its group could change, itself or one above it, is not used, and the account's umask
    // may allow that.
    for folder in [outer.path(), &dir] {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let codex_home = home.join(".ragon");
    let held = pin::path(&codex_home, "n1");
    let path = std::env::join_paths(std::iter::once(tools.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    // SAFETY: the only test of this program, before it starts a thread.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("PATH", path);
        std::env::set_var("TMPDIR", &dir);
        std::env::set_var("HELD", &held);
        std::env::set_var("RECEIVED", &received);
    }
    for (meanwhile, body, slow) in
        [("printf another > \"$HELD\"", "Rklyc3Q=", false), ("rm \"$HELD\"", "U2Vjb25k", false), ("rm \"$HELD\"; sleep 9", "VGhpcmQh", true)]
    {
        let tool = tools.join(if cfg!(target_os = "linux") { "certutil" } else { "security" });
        let script = format!("#!/bin/sh\n{meanwhile}\nfor file; do :; done\ncat \"$file\" > \"$RECEIVED\"\n");
        std::fs::write(&tool, script).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let presented = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
        let replaced =
            pin::Replaced { host: "ragon.local".into(), node_id: "n1".into(), node_name: "box".into(), former: None, presented: presented.clone() };
        let started = Instant::now();
        trust_replaced(&codex_home, &replaced).unwrap();
        if slow {
            assert!(started.elapsed() < Duration::from_secs(8) && !received.exists(), "the start waited for the command");
            while std::fs::read_to_string(&received).ok().as_ref() != Some(&presented) {
                assert!(started.elapsed() < Duration::from_secs(60), "the command lost its file");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        assert_ne!(std::fs::read_to_string(&held).ok().as_ref(), Some(&presented), "the stand-in changed the pin");
        assert_eq!(std::fs::read_to_string(&received).unwrap(), presented, "after: {meanwhile}");
        std::fs::remove_file(&received).unwrap();
    }
    // Its private folder goes once the command has ended.
    let left = || std::fs::read_dir(&dir).unwrap().flatten().any(|entry| entry.file_name() != "home");
    let started = Instant::now();
    while left() {
        assert!(started.elapsed() < Duration::from_secs(30), "the private folder stays");
        std::thread::sleep(Duration::from_millis(50));
    }
}
