//! The `ragon` that the image search tool asks about the air gap is one full path, or none: without
//! it the gap counts as closed and nothing starts. The tool runs as a session runs it, in a project
//! that holds a `ragon` which would answer "off". The stand-ins are copies of this test (no harness).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[path = "../../tests/support/own_main.rs"]
mod own_main;

const ASKED: &str = "RAGON_LAUNCHER_ASKED";

fn main() {
    let own = std::env::current_exe().unwrap();
    if own.file_stem().unwrap() == "ragon" {
        let folder = own.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        let mut asked = std::fs::OpenOptions::new().append(true).create(true).open(std::env::var_os(ASKED).unwrap()).unwrap();
        writeln!(asked, "{folder} {}", std::env::args().nth(1).unwrap_or_default()).unwrap();
        println!("{{\"level\": \"off\"}}");
        // The sidecar's start is refused, so the tool answers without its wait.
        std::process::exit(i32::from(std::env::args().nth(1).as_deref() == Some("server")));
    }
    own_main::run(&[
        ("a_launcher_without_its_full_path_leaves_the_air_gap_closed", a_launcher_without_its_full_path_leaves_the_air_gap_closed),
        ("the_installed_launcher_is_asked", the_installed_launcher_is_asked),
    ]);
}

/// Runs one test with the stand-ins' folder and a way to call the tool with a launcher, which gives
/// the tool's answer and what the stand-ins were asked.
fn with_stand_ins(test: impl FnOnce(&Path, &dyn Fn(&str) -> (String, String))) {
    let own = std::env::current_exe().unwrap();
    let root = std::env::temp_dir().join(format!("ragon-image-launcher-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let name = launcher_name();
    for folder in ["project", "installed", "node"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
        std::fs::copy(&own, root.join(folder).join(&name)).unwrap();
    }
    let asked = root.join("asked");
    let run = |launcher: &str| {
        let _ = std::fs::remove_file(&asked);
        let mut tool = Command::new(env!("CARGO_BIN_EXE_ragon-image-search"))
            .args(["mcp", "--ragon", launcher])
            .current_dir(root.join("project"))
            .env("PATH", ".")
            .env("HOME", &root)
            .env("USERPROFILE", &root)
            .env("RAGON_NODE_DIR", root.join("node"))
            .env(ASKED, &asked)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let call = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"image_search","arguments":{"queries":["cats"]}}}"#;
        writeln!(tool.stdin.take().unwrap(), "{call}").unwrap();
        let out = tool.wait_with_output().unwrap();
        (String::from_utf8_lossy(&out.stdout).into_owned(), std::fs::read_to_string(&asked).unwrap_or_default())
    };
    test(&root, &run);
    let _ = std::fs::remove_dir_all(&root);
}

fn launcher_name() -> String {
    format!("ragon{}", std::env::consts::EXE_SUFFIX)
}

fn a_launcher_without_its_full_path_leaves_the_air_gap_closed() {
    with_stand_ins(|root, run| {
        let name = launcher_name();
        let missing = root.join("nowhere").join(&name);
        for launcher in ["ragon", &name, "./ragon", "", missing.to_str().unwrap()] {
            let (answer, asked) = run(launcher);
            assert!(answer.contains("/airgapped on"), "{launcher:?}: {answer}");
            assert_eq!(asked, "", "{launcher:?} started the project's own program");
        }
    });
}

fn the_installed_launcher_is_asked() {
    with_stand_ins(|root, run| {
        let (answer, asked) = run(root.join("installed").join(launcher_name()).to_str().unwrap());
        assert!(asked.starts_with("installed airgapped\n"), "{asked}");
        assert!(asked.contains("installed server\n"), "the sidecar's start: {asked}");
        assert!(!answer.contains("/airgapped on"), "{answer}");
    });
}
