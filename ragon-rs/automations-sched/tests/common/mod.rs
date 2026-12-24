//! Two things a test must do with care when tests beside it start programs. A child started at that moment
//! has a copy of every file this process holds open, for the instant until it runs its own program.
#![cfg(unix)]
#![allow(dead_code)] // Each test program uses its own part of it.

use std::path::Path;
use std::time::{Duration, Instant};

/// Writes a script through a shell. Had this process the file open for writing, so might such a child,
/// and the kernel would refuse to run the script ("Text file busy").
pub fn script(path: &Path, mode: u32, text: &str) {
    let wrote = std::process::Command::new("/bin/sh")
        .args(["-c", "printf %s \"$3\" > \"$1\" && chmod \"$2\" \"$1\"", "sh"])
        .arg(path)
        .args([&format!("{mode:o}"), text])
        .status()
        .unwrap();
    assert!(wrote.success(), "{wrote}");
}

/// Whether `free` holds within five seconds: such a child also still holds a lock dropped here.
pub fn soon(mut free: impl FnMut() -> bool) -> bool {
    let give_up = Instant::now() + Duration::from_secs(5);
    loop {
        if free() {
            return true;
        }
        if Instant::now() > give_up {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
