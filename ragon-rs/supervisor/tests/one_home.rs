//! The node's default folders where `HOME` and the profile folder differ (#2973). A Mac node's are fixed.
#![cfg(not(target_os = "macos"))]

use ragon_supervisor::{cli::default_state_dir, job_cli::default_jobs_dir};

/// A Windows node's folders are under `ProgramData`, whatever home a shell names. Elsewhere they are in the one home folder
/// of every part of Ragon: `HOME`, and without it, or with it empty, the profile folder.
/// The only test of this file: it changes the environment of its process.
#[test]
fn the_nodes_folders_go_by_programdata_on_windows_and_by_the_one_home_elsewhere() {
    let root = std::env::temp_dir().join("ragon-one-home");
    let set = |name: &str, folder: Option<std::path::PathBuf>| match folder {
        // SAFETY: no other thread of this process reads the environment.
        Some(folder) => unsafe { std::env::set_var(name, folder) },
        // SAFETY: as above.
        None => unsafe { std::env::remove_var(name) },
    };
    for name in ["RAGON_JOBS_DIR", "CODEX_HOME", "XDG_STATE_HOME"] {
        set(name, None);
    }
    set("ProgramData", Some(root.join("data")));
    set("USERPROFILE", Some(root.join("profile")));
    for (home, chosen) in [(Some(root.join("home")), "home"), (Some("".into()), "profile"), (None, "profile")] {
        set("HOME", home.clone());
        let expected = if cfg!(windows) {
            let node = root.join("data").join("Ragon");
            (node.join("node"), node.join("jobs"))
        } else {
            (root.join(chosen).join(".local/state/ragon/node"), root.join(chosen).join(".ragon/jobs"))
        };
        assert_eq!((default_state_dir(), default_jobs_dir()), expected, "HOME={home:?}");
    }
}
