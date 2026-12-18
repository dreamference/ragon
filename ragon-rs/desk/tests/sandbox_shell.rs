//! The desk `PATH` reaches a sandboxed shell: a real `ragon sandbox` (bubblewrap on Linux) runs
//! `command -v python3` and `python3 -c "import sys; print(sys.executable)"` in a desk folder and in
//! a code project. Off by default (it needs an installed `ragon` and user namespaces); run with
//! `RAGON_SANDBOX_TEST=<path to ragon> cargo test -p ragon-desk --test sandbox_shell -- --nocapture`.
//! The command line is the one the launcher passes: `-c shell_environment_policy.set.PATH="…"`,
//! built by the crate's own functions. macOS (Seatbelt) and Windows (the restricted token) take the
//! same environment map from `create_env`; see the job report.

#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use ragon_desk::shell_path::{self, Platform};

fn ragon() -> Option<String> {
    std::env::var("RAGON_SANDBOX_TEST").ok().filter(|path| !path.is_empty())
}

/// What the shell printed for the two commands, one line each.
fn run(ragon: &str, codex_home: &Path, folder: &Path, setting: Option<&str>, shell: &[&str]) -> Vec<String> {
    let mut command = Command::new(ragon);
    command.env("CODEX_HOME", codex_home).current_dir(folder).arg("sandbox");
    if let Some(setting) = setting {
        command.args(["-c", setting]);
    }
    command.args(shell).arg("command -v python3; python3 -c 'import sys; print(sys.executable)'");
    let output = command.output().expect("start ragon sandbox");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect()
}

#[test]
fn a_sandboxed_shell_finds_the_desk_python_first_in_a_desk_folder_only() {
    let Some(ragon) = ragon() else {
        eprintln!("skipped: RAGON_SANDBOX_TEST names no ragon");
        return;
    };
    let system = Command::new("sh").args(["-c", "command -v python3"]).output().unwrap();
    let system = String::from_utf8_lossy(&system.stdout).trim().to_string();
    if system.is_empty() {
        eprintln!("skipped: no python3 on this machine");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    fs::create_dir_all(home.join("desk/bin")).unwrap();
    let desk_python = home.join("desk/bin/python3");
    symlink(&system, &desk_python).unwrap();
    let desk_folder = root.path().join("budget");
    let code_folder = root.path().join("app");
    fs::create_dir_all(&desk_folder).unwrap();
    fs::create_dir_all(&code_folder).unwrap();
    fs::write(code_folder.join("Cargo.toml"), b"").unwrap();

    let inherited = std::env::var("PATH").ok();
    let desk_path = shell_path::override_for_folder(&home, &desk_folder, None, inherited.as_deref(), Platform::host()).expect("a desk folder");
    let setting = shell_path::config_setting(&desk_path);
    assert!(shell_path::override_for_folder(&home, &code_folder, None, inherited.as_deref(), Platform::host()).is_none());

    let wanted = desk_python.to_string_lossy().into_owned();
    for shell in [&["sh", "-c"][..], &["bash", "-lc"][..]] {
        let in_desk = run(&ragon, &home, &desk_folder, Some(&setting), shell);
        assert_eq!(in_desk, [wanted.clone(), wanted.clone()], "{shell:?}");
        // A code project: no override, the user's own python3 stays first.
        let in_code = run(&ragon, &home, &code_folder, None, shell);
        assert_eq!(in_code[0], in_code[1]);
        assert!(!in_code[0].starts_with(&*home.to_string_lossy()), "{in_code:?}");
    }
}
