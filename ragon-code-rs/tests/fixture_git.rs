//! The fixtures' git leaves the developer's own git alone (tracker #4096).

mod common;

use std::process::Command;

/// Set in the copy of this test that runs under a developer's git variables.
const CHILD: &str = "RAGON_FIXTURE_GIT_CHILD";

#[test]
fn fixture_git_ignores_the_callers_repository_and_configuration() {
    if let Some(fixture) = std::env::var_os(CHILD) {
        let fixture = std::path::PathBuf::from(fixture);
        common::git(&fixture, &["init", "-q"]);
        std::fs::write(fixture.join("mine.txt"), "x\n").unwrap();
        common::git(&fixture, &["add", "-A"]);
        common::git(&fixture, &["commit", "-qm", "fixture"]);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let theirs = dir.path().join("theirs");
    let fixture = dir.path().join("fixture");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::create_dir_all(&fixture).unwrap();
    common::git(&theirs, &["init", "-q"]);
    std::fs::write(theirs.join("marker.txt"), "theirs\n").unwrap();
    // A hook of the developer's own configuration, which would refuse every commit.
    let hooks = dir.path().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(
        hooks.join("pre-commit"),
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .unwrap();
    let config = dir.path().join("gitconfig");
    std::fs::write(
        &config,
        format!("[core]\n\thooksPath = {}\n", common::slashed(&hooks)),
    )
    .unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "fixture_git_ignores_the_callers_repository_and_configuration",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD, &fixture)
        .env("GIT_DIR", theirs.join(".git"))
        .env("GIT_WORK_TREE", &theirs)
        .env("GIT_CONFIG_GLOBAL", &config)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(fixture.join(".git").is_dir(), "no repository of its own");
    let staged = Command::new("git")
        .args(["diff", "--cached", "--name-only"])
        .current_dir(&theirs)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&staged.stdout).trim(), "");
}

/// `#3928`: what Linux can prove of the Windows spellings.
#[test]
fn a_windows_path_is_handed_to_git_and_toml_as_a_person_spells_it() {
    for (given, plain) in [
        (r"\\?\C:\work\repo", r"C:\work\repo"),
        (r"\\?\UNC\server\share\repo", r"\\server\share\repo"),
        ("/home/u/repo", "/home/u/repo"),
    ] {
        assert_eq!(common::plain_path(given), plain);
        let table: toml::Table = format!("{}\nk = 1\n", common::project_table(given))
            .parse()
            .unwrap_or_else(|e| panic!("{given}: {e}"));
        let projects = table["projects"].as_table().unwrap();
        assert!(projects.contains_key(plain), "{projects:?}");
    }
}
