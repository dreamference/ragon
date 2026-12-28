//! NetBird's client is asked by its name. A project's own `netbird` in the working folder must not
//! answer: the asking runs again in a process of its own, in a project folder that holds one. The
//! stand-ins are copies of this test (no harness), and each says which folder it lies in.

use std::path::Path;
use std::process::Command;

#[path = "../../tests/support/own_main.rs"]
mod own_main;

const CASE: &str = "RAGON_LOCATOR_CASE";

fn main() {
    let own = std::env::current_exe().unwrap();
    if own.file_stem().unwrap() == "netbird" {
        println!("from {}", own.parent().unwrap().file_name().unwrap().to_string_lossy());
        return;
    }
    if std::env::var_os(CASE).is_some() {
        println!("netbird said {:?}", ragon_node_locator::netbird_status());
        return;
    }
    own_main::run(&[("the_projects_own_netbird_is_not_asked", the_projects_own_netbird_is_not_asked)]);
}

fn the_projects_own_netbird_is_not_asked() {
    let own = std::env::current_exe().unwrap();
    let root = std::env::temp_dir().join(format!("ragon-locator-programs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["project", "tools"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
        std::fs::copy(&own, root.join(folder).join(format!("netbird{}", std::env::consts::EXE_SUFFIX))).unwrap();
    }
    let tools = root.join("tools");
    let asked = |path: &[&Path]| {
        let out = Command::new(&own)
            .current_dir(root.join("project"))
            .env(CASE, "1")
            .env("PATH", std::env::join_paths(path).unwrap())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let mut entries = vec![".".to_string(), String::new(), "../project".to_string()];
    if cfg!(windows) {
        // The project without its drive: `C:\\x` as `\\x`.
        entries.push(root.join("project").display().to_string()[2..].to_string());
    }
    let said: Vec<_> = entries
        .iter()
        .map(|entry| (entry, asked(&[Path::new(entry), &tools]), asked(&[Path::new(entry)])))
        .collect();
    let _ = std::fs::remove_dir_all(&root);
    for (entry, both, alone) in said {
        assert!(both.contains("netbird said Some(\"from tools"), "PATH entry {entry:?}: {both}");
        assert!(alone.contains("netbird said") && !alone.contains("from project"), "PATH entry {entry:?} alone: {alone}");
    }
}
