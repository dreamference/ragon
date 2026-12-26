//! `ragon advise` at air gap `on` (tracker #3190): the launcher reads the level before it looks for
//! an advisor, so the local network is not searched for nodes and only the setup recorded on this
//! box (the paired local node) can be consulted.
//!
//! This test executable is its own `ragon`: called with `--advise` it runs the launcher's
//! `ragon advise …` (`advise::run_cli`) in a disposable home.

use std::process::{Command, Output, Stdio};

#[path = "support/own_main.rs"]
mod own_main;

const NOT_SEARCHED: &str = "airgapped is on: the local network was not searched for nodes";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--advise") {
        std::process::exit(ragon_launcher::advise::run_cli(&args[1..]));
    }
    let tests: &[(&str, fn())] = &[
        ("at air gap on ragon advise --status does not search the network for nodes", status_does_not_search),
        ("at air gap on a question with no setup on this box is refused", question_without_setup_is_refused),
    ];
    own_main::run(tests);
}

fn run(level: &str, args: &[&str]) -> (Output, tempfile::TempDir) {
    let root = tempfile::Builder::new().prefix("ragon-advise-airgapped-").tempdir().unwrap();
    for dir in ["home", "run", "tmp"] {
        std::fs::create_dir_all(root.path().join(dir)).unwrap();
    }
    let home = root.path().join("home");
    let out = Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("CODEX_HOME", home.join(".ragon"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_RUNTIME_DIR", root.path().join("run"))
        .env("TMPDIR", root.path().join("tmp"))
        .env("DREAMFERENCE_RAGON_AIRGAPPED", level)
        .current_dir(root.path())
        .arg("--advise")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (out, root)
}

fn status_does_not_search() {
    let (out, _root) = run("on", &["--status"]);
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(said.lines().last() == Some(NOT_SEARCHED), "{said}");
    assert!(said.contains("advisor node: none"), "{said}");
}

fn question_without_setup_is_refused() {
    let (out, _root) = run("on", &["What changed?"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).trim().is_empty(), "nothing was answered: {out:?}");
}
