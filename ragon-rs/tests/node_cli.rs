#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::path::Path;
use std::process::Command;

fn node_command(home: &Path) -> Command {
    // HOME is the home of a case already, so the harness starts no other one for it.
    let case = home.join("test-case");
    std::fs::write(&case, "node_cli_child").unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .env("RAGON_TEST_CASE_FILE", case)
        .args(["--exact", "node_cli_child", "--nocapture"])
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("CODEX_HOME", home.join(".ragon"))
        .current_dir(home);
    command
}

#[test]
fn node_cli_child() {
    if let Ok(args) = std::env::var("RAGON_NODE_CLI_TEST_ARGS") {
        let args = args.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        std::process::exit(runtime.block_on(ragon_launcher::node::run_cli(&args)));
    }
}

#[test]
fn node_help_lists_request_only_when_enabled() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join(".config/dreamference/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    // Without a settings file pairing by request is on, as the command itself reads it (#385).
    for (settings, enabled) in [
        (None, true),
        (Some("[features]\nnode_pairing_v2 = false\n"), false),
        (Some("[features]\nnode_pairing_v2 = true\n"), true),
    ] {
        if let Some(settings) = settings {
            std::fs::write(&config, settings).unwrap();
        }
        let out = node_command(home.path())
            .env("RAGON_NODE_CLI_TEST_ARGS", "--help")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        // Elsewhere than on Windows and macOS `request` is no command of `ragon node`.
        let listed = enabled && cfg!(any(windows, target_os = "macos"));
        assert_eq!(stdout.contains("ragon node request"), listed, "{stdout}");
    }
}

#[test]
fn node_usage_lists_request_only_where_it_is_a_command() {
    use ragon_launcher::node::{usage_on, Request};

    let request = ["request".to_string()];
    for (no_python, switched_on, listed) in
        [(true, true, true), (true, false, false), (false, true, false), (false, false, false)]
    {
        let usage = usage_on(no_python, switched_on);
        assert_eq!(usage.contains("ragon node request"), listed, "{no_python} {switched_on}: {usage}");
        // The help never names a command that the same machine answers with the help.
        let known = Request::from_args_on(&request, no_python, false) != Request::Usage;
        assert!(known || !listed, "{no_python} {switched_on}");
    }
}

#[cfg(unix)]
#[test]
fn node_pair_reports_ssh_failure() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let key = ragon_launcher::node_pairing::key_path(home.path());
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, "fixture private key").unwrap();
    std::fs::write(
        key.with_extension("pub"),
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\n",
    )
    .unwrap();
    let ssh = home.path().join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nprintf '%s\\n' 'debug output' 'ssh: Could not resolve hostname fixture.invalid' >&2\nexit 255\n",
    )
    .unwrap();
    std::fs::set_permissions(ssh, std::fs::Permissions::from_mode(0o700)).unwrap();

    let out = node_command(home.path())
        .env("RAGON_NODE_CLI_TEST_ARGS", "pair fixture@fixture.invalid")
        .env("PATH", home.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("Could not resolve hostname"), "{stderr}");
    assert!(!stderr.contains("did not report a node id"), "{stderr}");
    assert!(!stderr.contains("debug output"), "{stderr}");
}
