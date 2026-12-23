//! The desk `PATH` reaches a sandboxed shell: a real `ragon sandbox` (bubblewrap on Linux) runs
//! `command -v python3` and `python3 -c "import sys; print(sys.executable)"` in a desk folder and in
//! a code project. Off by default (it needs an installed `ragon` and user namespaces); run with
//! `RAGON_SANDBOX_TEST=<path to ragon> cargo test -p ragon-desk --test sandbox_shell -- --nocapture`.
//! The command line is the one the launcher passes: `-c shell_environment_policy.set.PATH="…"`,
//! built by the crate's own functions. macOS (Seatbelt) and Windows (the restricted token) take the
//! same environment map from `create_env`; see the job report.

#![cfg(any(target_os = "linux", target_os = "macos", windows))]

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use ragon_desk::shell_path::{self, Platform};

/// The `ragon` under test. A release-gate run (`RAGON_RELEASE_GATE=1`) must name one: the test then
/// fails instead of reporting `ok` without having run anything.
fn ragon() -> Option<String> {
    let ragon = std::env::var("RAGON_SANDBOX_TEST").ok().filter(|path| !path.is_empty());
    let gate = std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
    assert!(ragon.is_some() || !gate, "RAGON_RELEASE_GATE=1 but RAGON_SANDBOX_TEST names no ragon: this test would run nothing");
    ragon
}

/// What the shell printed for the two commands, one line each.
fn run(ragon: &str, codex_home: &Path, folder: &Path, setting: Option<&str>, shell: &[&str], script: &str) -> Vec<String> {
    let mut command = Command::new(ragon);
    command.env("CODEX_HOME", codex_home).current_dir(folder).arg("sandbox");
    if let Some(setting) = setting {
        command.args(["-c", setting]);
    }
    command.args(shell).arg(script);
    let output = command.output().expect("start ragon sandbox");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect()
}

/// What the same shell prints in the same folder without the sandbox.
#[cfg(unix)]
fn unsandboxed(folder: &Path, shell: &[&str], script: &str) -> Vec<String> {
    let output = Command::new(shell[0]).args(&shell[1..]).arg(script).current_dir(folder).output().expect("start the shell");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let lines: Vec<String> = String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect();
    assert!(!lines.is_empty(), "the shell printed nothing");
    lines
}

const UNIX_SCRIPT: &str = "command -v python3; python3 -c 'import sys; print(sys.executable)'";

#[cfg(unix)]
#[test]
fn a_sandboxed_shell_finds_the_desk_python_first_in_a_desk_folder_only() {
    let Some(ragon) = ragon() else {
        eprintln!("skipped: RAGON_SANDBOX_TEST names no ragon");
        return;
    };
    let system = Command::new("sh").args(["-c", "command -v python3"]).output().unwrap();
    let system = String::from_utf8_lossy(&system.stdout).trim().to_string();
    if system.is_empty() {
        assert!(std::env::var("RAGON_RELEASE_GATE").map_or(true, |v| v != "1"), "RAGON_RELEASE_GATE=1 but no python3 on this machine");
        eprintln!("skipped: no python3 on this machine");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    // macOS: the temporary folder is /var/..., a link to /private/var/..., and python prints the real path.
    let base = root.path().canonicalize().unwrap();
    let home = base.join("home");
    fs::create_dir_all(home.join("desk/bin")).unwrap();
    let desk_python = home.join("desk/bin/python3");
    symlink(&system, &desk_python).unwrap();
    let desk_folder = base.join("budget");
    let code_folder = base.join("app");
    fs::create_dir_all(&desk_folder).unwrap();
    fs::create_dir_all(&code_folder).unwrap();
    fs::write(code_folder.join("Cargo.toml"), b"").unwrap();

    let inherited = std::env::var("PATH").ok();
    let desk_path = shell_path::override_for_folder(&home, &desk_folder, None, inherited.as_deref(), Platform::host()).expect("a desk folder");
    let setting = shell_path::config_setting(&desk_path);
    assert!(shell_path::override_for_folder(&home, &code_folder, None, inherited.as_deref(), Platform::host()).is_none());

    let wanted = desk_python.to_string_lossy().into_owned();
    // What the desk python3 calls itself, asked without the sandbox (Apple's names its own path).
    let desk_reports = unsandboxed(&desk_folder, &["sh", "-c"], &format!("'{wanted}' -c 'import sys; print(sys.executable)'")).remove(0);
    // A macOS login shell rebuilds PATH from /etc/paths (path_helper), which puts /usr/bin ahead of the
    // desk bin: only `sh -c` is asserted there, `bash -lc` on Linux too.
    let shells: &[&[&str]] = if cfg!(target_os = "macos") { &[&["sh", "-c"]] } else { &[&["sh", "-c"], &["bash", "-lc"]] };
    for &shell in shells {
        let in_desk = run(&ragon, &home, &desk_folder, Some(&setting), shell, UNIX_SCRIPT);
        assert_eq!(in_desk, [wanted.clone(), desk_reports.clone()], "{shell:?}");
        // A code project: no override, the user's own python3 stays first: the shell answers what it
        // answers without the sandbox. (The two lines may differ: a macOS framework python3 reports
        // its path in the framework, not the one it was found by.)
        let in_code = run(&ragon, &home, &code_folder, None, shell, UNIX_SCRIPT);
        assert_eq!(in_code, unsandboxed(&code_folder, shell, UNIX_SCRIPT), "{shell:?}");
        assert!(!in_code[0].starts_with(&*home.to_string_lossy()), "{in_code:?}");
    }
}

/// Windows (the restricted token): a `python3.cmd` in the desk environment's `bin` answers `where python3`
/// first in a desk folder; in a code folder the desk directory is not on the `PATH` at all.
#[cfg(windows)]
#[test]
fn a_sandboxed_windows_shell_finds_the_desk_python_first_in_a_desk_folder_only() {
    let Some(ragon) = ragon() else {
        eprintln!("skipped: RAGON_SANDBOX_TEST names no ragon");
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    fs::create_dir_all(home.join("desk").join("bin")).unwrap();
    let desk_python = home.join("desk").join("bin").join("python3.cmd");
    fs::write(&desk_python, b"@echo desk\r\n").unwrap();
    let desk_folder = root.path().join("budget");
    let code_folder = root.path().join("app");
    fs::create_dir_all(&desk_folder).unwrap();
    fs::create_dir_all(&code_folder).unwrap();
    fs::write(code_folder.join("Cargo.toml"), b"").unwrap();

    let inherited = std::env::var("PATH").ok();
    let desk_path = shell_path::override_for_folder(&home, &desk_folder, None, inherited.as_deref(), Platform::host()).expect("a desk folder");
    let setting = shell_path::config_setting(&desk_path);
    assert!(shell_path::override_for_folder(&home, &code_folder, None, inherited.as_deref(), Platform::host()).is_none());

    let shell = &["cmd.exe", "/c"][..];
    let in_desk = run(&ragon, &home, &desk_folder, Some(&setting), shell, "where python3");
    // Resolved on both sides: the temporary folder may be named in its short 8.3 form, which `where` does not print.
    let first = in_desk.first().map(|line| fs::canonicalize(line.trim()).unwrap());
    assert_eq!(first, Some(fs::canonicalize(&desk_python).unwrap()), "{in_desk:?}");
    // `where` exits non-zero when nothing is found, which `run` rejects: a code folder may still have a python3.
    let in_code = Command::new(&ragon)
        .env("CODEX_HOME", &home)
        .current_dir(&code_folder)
        .args(["sandbox", "cmd.exe", "/c", "where python3"])
        .output()
        .expect("start ragon sandbox");
    assert!(!String::from_utf8_lossy(&in_code.stdout).to_lowercase().contains(&home.to_string_lossy().to_lowercase()), "{in_code:?}");
}

/// The same command line must still be sandboxed: under a read-only policy a write in the desk folder
/// is refused. A sandbox that runs the shell unconfined would pass the `PATH` tests above.
#[test]
fn a_sandboxed_shell_is_refused_a_write() {
    let Some(ragon) = ragon() else {
        eprintln!("skipped: RAGON_SANDBOX_TEST names no ragon");
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let folder = root.path().join("budget");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&folder).unwrap();
    let (shell, script): (&[&str], &str) = if cfg!(windows) {
        (&["cmd.exe", "/c"], "echo ran& (echo x > refused.txt) || echo refused")
    } else {
        (&["sh", "-c"], "echo ran; touch refused.txt || echo refused")
    };
    let lines = run(&ragon, &home, &folder, Some("sandbox_mode=\"read-only\""), shell, script);
    let lines: Vec<&str> = lines.iter().map(|line| line.trim()).collect();
    assert_eq!(lines, ["ran", "refused"], "the write was not refused");
    assert!(!folder.join("refused.txt").exists(), "a file was written through a read-only sandbox");
}
