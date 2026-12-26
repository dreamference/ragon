//! Limits, environment, requirements and arguments (spec §4.4 steps 3 and 6, §4.9).

use std::path::{Path, PathBuf};

use ragon_automations_runner::cli::{app_server_command, parse_args};
use ragon_automations_runner::env::run_env;
use ragon_automations_runner::limits::Limits;
use ragon_automations_runner::permissions::{Requirements, approval_policy_param, describe_approval, describe_sandbox, windows_sandbox_holds};
use serde_json::json;

#[test]
fn the_scope_has_night_shifts_limits_and_node_jobs_task_limit() {
    // 30 minutes of work, 30 of waiting for a seat (ragon-tracker #1111) and the grace.
    let argv = Limits::new(None, None).scope_prefix("ragon-automation-r1");
    assert_eq!(&argv[..5], ["systemd-run", "--user", "--scope", "--quiet", "--collect"]);
    assert!(argv.contains(&"--unit=ragon-automation-r1".to_owned()));
    for prop in ["MemoryMax=8G", "MemorySwapMax=0", "CPUQuota=400%", "TasksMax=4096", "RuntimeMaxSec=3720"] {
        assert!(argv.windows(2).any(|w| w[0] == "-p" && w[1] == prop), "{prop} in {argv:?}");
    }
    assert_eq!(argv.last().unwrap(), "--");
}

#[test]
fn minutes_are_clamped_and_memory_is_validated() {
    assert_eq!(Limits::new(Some(0), None).max_minutes, 1);
    assert_eq!(Limits::new(Some(500), None).max_minutes, 90);
    assert_eq!(Limits::new(Some(10), None).deadline().as_secs(), 600);
    assert_eq!(Limits::new(None, Some("12G")).memory_max, "12G");
    for bad in ["", "G", "0", "8GB", "-1", "8G; rm"] {
        assert_eq!(Limits::new(None, Some(bad)).memory_max, "8G", "{bad}");
    }
}

#[test]
fn the_command_is_wrapped_only_where_a_scope_exists() {
    let limits = Limits::new(Some(5), None);
    let program = Path::new("install/ragon");
    let wrapped = app_server_command(program, &limits, Some("ragon-automation-r"));
    assert!(wrapped.iter().any(|arg| arg == "RuntimeMaxSec=2220"));
    let bare = app_server_command(program, &limits, None);
    assert_eq!(bare.len(), 2);
    assert_eq!(bare[0], program.as_os_str());
    assert_eq!(bare[1], "app-server");
    assert!(wrapped.ends_with(&bare));
}

#[cfg(target_os = "linux")]
#[test]
fn the_scope_command_preserves_native_program_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let program = Path::new(OsStr::from_bytes(b"install-\xff/ragon"));
    let limits = Limits::new(None, None);
    let bare = app_server_command(program, &limits, None);
    let wrapped = app_server_command(program, &limits, Some("ragon-automation-r"));
    assert_eq!(bare[0], program.as_os_str());
    assert!(wrapped.ends_with(&bare));
}

#[cfg(target_os = "linux")]
#[test]
fn the_runner_skips_a_native_argv_zero_before_parsing() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-automation-run-one"))
        .arg0(OsStr::from_bytes(b"install-\xff/ragon-automation-run-one"))
        .arg("--unknown")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown argument --unknown"));
}

#[test]
fn the_environment_names_the_codex_home_and_the_model_server() {
    let env = run_env(Path::new("/h/.ragon"), "a-1", Some("10.0.0.2:8000"), true);
    assert!(env.contains(&("CODEX_HOME".to_owned(), "/h/.ragon".to_owned())));
    assert!(env.contains(&("DREAMFERENCE_VLLM_HOST".to_owned(), "10.0.0.2:8000".to_owned())));
    assert!(env.contains(&("RAGON_AUTOMATION_ID".to_owned(), "a-1".to_owned())));
    assert!(env.contains(&("DREAMFERENCE_RAGON_AIRGAPPED".to_owned(), "on".to_owned())));
    // Nobody waits for a run: its requests go after those of people (ragon-tracker #1111).
    assert!(env.contains(&("DREAMFERENCE_RAGON_CLASS".to_owned(), "background".to_owned())));
    let env = run_env(Path::new("/h"), "a", None, false);
    assert!(env.iter().all(|(k, _)| k != "DREAMFERENCE_RAGON_AIRGAPPED"));
    assert!(env.contains(&("DREAMFERENCE_VLLM_HOST".to_owned(), "127.0.0.1".to_owned())));
}

#[test]
fn requirements_decide_only_whether_never_is_sent() {
    assert_eq!(approval_policy_param(&Requirements::default()), Some("never"));
    let from = |v| Requirements::from_response(&json!({"requirements": v}));
    assert_eq!(approval_policy_param(&from(json!({"allowedApprovalPolicies": ["never", "on-request"]}))), Some("never"));
    assert_eq!(approval_policy_param(&from(json!({"allowedApprovalPolicies": ["on-request"]}))), None);
    assert_eq!(approval_policy_param(&from(json!({"allowedApprovalPolicies": []}))), None);
    assert_eq!(approval_policy_param(&Requirements::from_response(&json!({"requirements": null}))), Some("never"));
    assert!(from(json!({"featureRequirements": {"in_app_local_automation": false}})).automations_disabled());
    assert!(!from(json!({"featureRequirements": {"in_app_local_automation": true}})).automations_disabled());
}

#[test]
fn descriptions_for_the_record() {
    assert_eq!(describe_sandbox(&json!({"type": "workspaceWrite", "networkAccess": false})), "workspace-write (network off)");
    assert_eq!(describe_approval(&json!("never")), "never");
    assert_eq!(describe_approval(&json!({"granular": {}})), "{\"granular\":{}}");
}

#[test]
fn run_one_arguments() {
    let a = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let got = parse_args(&a(&["r1", "--cwd-index", "2"]), Some("/c".to_owned()), None).unwrap();
    assert_eq!((got.run_id.as_str(), got.cwd_index, got.codex_home), ("r1", 2, PathBuf::from("/c")));
    let got = parse_args(&a(&["r1", "--automation", "x"]), None, Some(PathBuf::from("/home/u"))).unwrap();
    assert_eq!(got.codex_home, PathBuf::from("/home/u/.ragon"));
    assert_eq!(got.automation.as_deref(), Some("x"));
    assert!(parse_args(&a(&[]), Some("/c".to_owned()), None).is_err());
    assert!(parse_args(&a(&["r1", "--bogus"]), Some("/c".to_owned()), None).is_err());
    assert!(parse_args(&a(&["r1", "r2"]), Some("/c".to_owned()), None).is_err());
    assert!(parse_args(&a(&["r1"]), None, None).is_err());
}

#[test]
fn ragon_program_prefers_sibling_beside_runner_before_home_link() {
    use ragon_automations_runner::run::ragon_program_with;

    let tmp = tempfile::tempdir().unwrap();
    let ragon_name = if cfg!(windows) { "ragon.exe" } else { "ragon" };
    let runner_name =
        if cfg!(windows) { "ragon-automation-run-one.exe" } else { "ragon-automation-run-one" };
    let bin = tmp.path().join("install/bin");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    let sibling = bin.join(ragon_name);
    let home_link = home.join(".local/bin").join(ragon_name);
    std::fs::write(&sibling, b"installed sibling").unwrap();
    std::fs::write(&home_link, b"older home link").unwrap();
    let runner_exe = bin.join(runner_name);

    assert_eq!(
        ragon_program_with(None, Some(runner_exe.clone()), Some(home.clone())),
        sibling
    );
    assert_eq!(
        ragon_program_with(Some("/explicit/ragon".into()), Some(runner_exe.clone()), Some(home.clone())),
        PathBuf::from("/explicit/ragon")
    );
    std::fs::remove_file(&sibling).unwrap();
    assert_eq!(ragon_program_with(None, Some(runner_exe), Some(home)), home_link);
}

#[test]
fn the_browser_declaration_names_the_server_the_mode_and_the_home_before_app_server() {
    use ragon_automations_runner::cli::app_server_command_with;
    use ragon_automations_runner::env::{BROWSER_LOG, browser_declaration};
    // The browser crate's `unattended::LOG_ENV` is this literal; its own test pins the same one.
    assert_eq!(BROWSER_LOG, "RAGON_BROWSER_UNATTENDED_LOG");
    let program = Path::new("/opt/ragon/ragon");
    let flags = browser_declaration(program, Path::new("/h"));
    let text: Vec<String> = flags.iter().map(|f| f.to_string_lossy().into_owned()).collect();
    assert_eq!(text.len(), 8);
    for pair in text.chunks(2) {
        assert_eq!(pair[0], "-c");
    }
    assert_eq!(text[1], r#"mcp_servers.ragon_browser.command="/opt/ragon/ragon""#);
    assert_eq!(text[3], r#"mcp_servers.ragon_browser.args=["browser", "serve"]"#);
    assert_eq!(text[5], r#"mcp_servers.ragon_browser.env.RAGON_BROWSER_UNATTENDED_LOG="1""#);
    assert_eq!(text[7], r#"mcp_servers.ragon_browser.env.CODEX_HOME="/h""#);

    let limits = Limits::new(None, None);
    let argv = app_server_command_with(program, &flags, &limits, None);
    assert_eq!(argv.len(), 10);
    assert_eq!(argv[0], program.as_os_str());
    assert_eq!(argv[9], "app-server");
    // No flags: exactly the plain command, so an airgapped run has no browser.
    assert_eq!(app_server_command_with(program, &[], &limits, None), app_server_command(program, &limits, None));
}

#[test]
fn air_gap_level_fails_closed_for_a_run() {
    use ragon_airgapped::{FileRead, resolve_read};
    use ragon_automations_runner::run::level_counts_as_on;
    use std::path::PathBuf;
    let cfg = |text: FileRead| vec![(PathBuf::from("config.toml"), text)];
    // Nothing set: off.
    assert!(!level_counts_as_on(&resolve_read(None, None, &[])));
    assert!(!level_counts_as_on(&resolve_read(None, Some("off"), &[])));
    assert!(!level_counts_as_on(&resolve_read(None, None, &cfg(Ok("ragon_airgapped = \"off\"\n".into())))));
    // On.
    assert!(level_counts_as_on(&resolve_read(None, Some("on"), &[])));
    assert!(level_counts_as_on(&resolve_read(None, None, &cfg(Ok("ragon_airgapped = \"on\"\n".into())))));
    // Unreadable or invalid: on.
    assert!(level_counts_as_on(&resolve_read(None, None, &cfg(Err("permission denied".into())))));
    assert!(level_counts_as_on(&resolve_read(None, Some("maybe"), &[])));
    assert!(level_counts_as_on(&resolve_read(Some(&Err("io".into())), Some("off"), &[])));
}

#[test]
fn contained_sandbox_needs_the_network_off() {
    use ragon_automations_runner::permissions::policy_is_contained;
    use serde_json::json;
    assert!(policy_is_contained(&json!({"type": "workspaceWrite", "networkAccess": false})));
    assert!(policy_is_contained(&json!({"type": "readOnly"})));
    assert!(!policy_is_contained(&json!({"type": "workspaceWrite", "networkAccess": true})));
    assert!(!policy_is_contained(&json!({"type": "workspaceWrite"})));
    assert!(!policy_is_contained(&json!({"type": "readOnly", "networkAccess": true})));
    assert!(!policy_is_contained(&json!({"type": "dangerFullAccess"})));
}

#[test]
fn the_production_air_gap_reader_refuses_invalid_or_unbounded_inputs() {
    use ragon_automations_runner::run::{Host, SystemHost};
    use std::ffi::OsStr;
    use std::path::Path;
    use std::process::Command;
    use std::time::Duration;

    const CHILD: &str = "RAGON_AUTOMATION_READER_FIXTURE";
    if let Some(expected) = std::env::var_os(CHILD) {
        assert_eq!(SystemHost.airgapped_on(Path::new(".")), expected == "on");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let check = |environment: Option<&OsStr>, expected: &str| {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "the_production_air_gap_reader_refuses_invalid_or_unbounded_inputs",
        ])
        .current_dir(dir.path())
        .env_clear()
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .env(CHILD, expected);
        if let Some(value) = environment {
            cmd.env(ragon_airgapped::ENV_VAR, value);
        }
        let child = ragon_safegit::run(cmd, Duration::from_secs(3))
            .expect("the reader must return promptly");
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
    };
    check(None, "off");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        check(Some(OsStr::from_bytes(&[0xff])), "on");
    }
    check(Some(OsStr::new(&" ".repeat(257))), "on");
    let path = dir.path().join("dreamference.toml");
    let mut text = String::from("ragon_airgapped = \"off\"\n#");
    text.push_str(&" ".repeat(ragon_airgapped::AUTOMATION_CONFIG_LIMIT - text.len()));
    std::fs::write(&path, &text).unwrap();
    check(None, "off");
    text.push(' ');
    std::fs::write(&path, text).unwrap();
    check(None, "on");
    check(Some(OsStr::new("off")), "off");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    check(None, "on");
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, [0xff]).unwrap();
    check(None, "on");
    std::fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    {
        let other = dir.path().join("other.toml");
        std::fs::write(&other, "ragon_airgapped = \"off\"").unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        // A linked configuration is read like any other.
        check(None, "off");
        std::fs::write(&other, "ragon_airgapped = \"on\"").unwrap();
        check(None, "on");
        std::fs::remove_file(&path).unwrap();
        assert!(
            Command::new("mkfifo")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        check(None, "on");
        std::fs::remove_file(&path).unwrap();
        // A link to nothing is a tier that exists and cannot be read, not an absent one:
        // the file itself, or a folder on the way to it.
        let missing = dir.path().join("missing");
        std::os::unix::fs::symlink(&missing, &path).unwrap();
        check(None, "on");
        std::fs::remove_file(&path).unwrap();
        check(None, "off");
        std::os::unix::fs::symlink(&missing, dir.path().join(".config")).unwrap();
        check(None, "on");
    }
}

#[cfg(unix)]
#[test]
fn a_home_reached_through_a_link_is_the_owners_and_a_second_one_is_not() {
    use ragon_automations_runner::appserver::{candidate_sockets, is_owner_home};

    const CHILD: &str = "RAGON_TEST_LINKED_HOME";
    if let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) {
        // The shared socket is in `XDG_RUNTIME_DIR`, which this process was started with.
        let shared = dir.join("run/ragon/app-server.sock");
        assert_eq!(candidate_sockets(&dir.join("user/.ragon"), Some(&dir.join("link")), None)[0], shared);
        assert_ne!(candidate_sockets(&dir.join("user/other"), Some(&dir.join("link")), None)[0], shared);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (home, link) = (dir.path().join("user"), dir.path().join("link"));
    std::fs::create_dir(&home).unwrap();
    std::os::unix::fs::symlink(&home, &link).unwrap();
    // Before the first start `.ragon` is not there, afterwards it is.
    for made in [false, true] {
        if made {
            std::fs::create_dir_all(home.join(".ragon/users/7")).unwrap();
        }
        assert!(is_owner_home(&home.join(".ragon"), &link), "made: {made}");
        assert!(is_owner_home(&link.join(".ragon"), &home), "made: {made}");
        assert!(!is_owner_home(&home.join(".ragon/users/7"), &link), "made: {made}");
        assert!(!is_owner_home(&home.join("other"), &link), "made: {made}");
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_home_reached_through_a_link_is_the_owners_and_a_second_one_is_not"])
        .env(CHILD, dir.path())
        .env("XDG_RUNTIME_DIR", dir.path().join("run"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
#[test]
fn candidate_sockets_never_share_the_owner_socket_with_a_second_home() {
    use ragon_automations_runner::appserver::candidate_sockets;

    let home = Path::new("/tmp/test-home");
    let owner_codex = home.join(".ragon");
    let other_codex = home.join(".local/share/dreamference/users/7");

    let other_sockets = candidate_sockets(&other_codex, Some(home), None);
    assert_eq!(
        other_sockets,
        vec![
            other_codex.join("web/run/app-server.sock"),
            other_codex.join("app-server-control/app-server-control.sock"),
        ]
    );
    let explicit = candidate_sockets(&owner_codex, Some(home), Some(Path::new("/tmp/custom.sock")));
    assert_eq!(explicit, vec![PathBuf::from("/tmp/custom.sock")]);
}

#[test]
fn the_production_air_gap_reader_reads_the_chats_own_level() {
    use ragon_automations_runner::run::{Host, SystemHost};
    use std::path::Path;
    use std::process::Command;

    const CHILD: &str = "RAGON_AUTOMATION_CHAT_READER_FIXTURE";
    if let Some(expected) = std::env::var_os(CHILD) {
        assert_eq!(SystemHost.airgapped_in_thread("thr-x", Path::new(".")), expected == "on");
        // The folder's own answer never looks at a chat.
        assert!(!SystemHost.airgapped_on(Path::new(".")));
        return;
    }
    // (the chat's level file, the environment, what the turn runs at)
    for (level, environment, expected) in [
        (Some("on"), None, "on"),
        (Some("on"), Some("off"), "on"),
        (Some("not a level"), None, "on"),
        (Some(""), None, "on"),
        (Some("off"), None, "off"),
        (None, None, "off"),
        (None, Some("off"), "off"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex-home");
        let file = home.join(ragon_airgapped::SESSION_DIR).join("thr-x");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        if let Some(level) = level {
            std::fs::write(&file, level).unwrap();
        }
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "the_production_air_gap_reader_reads_the_chats_own_level"])
            .current_dir(dir.path())
            .env_clear()
            .env("HOME", dir.path())
            .env("USERPROFILE", dir.path())
            .env("CODEX_HOME", &home)
            .env(CHILD, expected);
        if let Some(value) = environment {
            cmd.env(ragon_airgapped::ENV_VAR, value);
        }
        let output = cmd.output().unwrap();
        assert!(
            output.status.success(),
            "{level:?} {environment:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}

/// A restriction of the wrong type is "nothing allowed", never "no restriction" (dreamference/ragon#264, D10).
#[test]
fn a_malformed_approval_restriction_allows_nothing() {
    for bad in [json!("on-request"), json!({"0": "on-request"}), json!(7), json!([5, null]), json!(["never", 5])] {
        let req = Requirements::from_response(&json!({"requirements": {"allowedApprovalPolicies": bad.clone()}}));
        assert!(approval_policy_param(&req).is_none(), "allowedApprovalPolicies = {bad} was read as unrestricted");
    }
    let absent = Requirements::from_response(&json!({"requirements": {"allowedApprovalPolicies": null}}));
    assert_eq!(approval_policy_param(&absent), Some("never"));
}

/// The switch under either spelling, once present, is on only as a real `true` (D10; `null` too, #462).
#[test]
fn a_malformed_feature_requirement_turns_automations_off() {
    for key in ["in_app_local_automation", "inAppLocalAutomation"] {
        for bad in [json!("false"), json!(0), json!({"enabled": false}), json!(null), json!(false)] {
            let req = Requirements::from_response(&json!({"requirements": {"featureRequirements": {key: bad.clone()}}}));
            assert!(req.automations_disabled(), "{key} = {bad}");
        }
        let on = Requirements::from_response(&json!({"requirements": {"featureRequirements": {key: true}}}));
        assert!(!on.automations_disabled(), "{key} = true");
    }
    let mixed = Requirements::from_response(&json!({"requirements": {"featureRequirements": {
        "inAppLocalAutomation": true, "in_app_local_automation": null
    }}}));
    assert!(mixed.automations_disabled());
    for none in [json!({}), json!({"featureRequirements": null}), json!({"featureRequirements": {}})] {
        assert!(!Requirements::from_response(&json!({"requirements": none})).automations_disabled());
    }
}

#[test]
fn the_runner_reads_every_case_of_the_shared_switch_table() {
    let table: serde_json::Value = serde_json::from_str(include_str!("../../automations-sched/tests/fixtures/automation_switch.json")).unwrap();
    for case in table["responses"].as_array().unwrap() {
        let req = Requirements::from_response(&json!({"requirements": case[0]}));
        assert_eq!(req.automations_disabled(), case[1].as_bool().unwrap(), "{}", case[0]);
    }
    // The whole answer: one that is not understood allows nothing (#2655).
    for case in table["answers"].as_array().unwrap() {
        let (req, off) = (Requirements::from_response(&case[0]), case[1].as_bool().unwrap());
        assert_eq!((req.automations_disabled(), req.allows_never()), (off, !off), "{}", case[0]);
    }
    for case in table["approvals"].as_array().unwrap() {
        let req = Requirements::from_response(&json!({"requirements": {"allowedApprovalPolicies": case[0]}}));
        assert_eq!(req.allows_never(), case[1].as_bool().unwrap(), "{}", case[0]);
    }
}

#[test]
fn only_the_elevated_windows_sandbox_that_is_set_up_holds_a_run() {
    let holds = |config: serde_json::Value, status: &str| windows_sandbox_holds(&json!({"config": config}), &json!({"status": status}));
    assert!(holds(json!({"windows": {"sandbox": "elevated"}}), "ready"));
    assert!(holds(json!({"features": {"elevated_windows_sandbox": true}}), "ready"));
    assert!(!holds(json!({"windows": {"sandbox": "elevated"}}), "updateRequired"));
    // The app-server calls these ready, and none of them takes a command's network away.
    assert!(!holds(json!({"windows": {"sandbox": "unelevated"}, "features": {"elevated_windows_sandbox": true}}), "ready"));
    assert!(!holds(json!({"windows": {"sandbox": "mxc"}}), "ready"));
    assert!(!holds(json!({"features": {"experimental_windows_sandbox": true}}), "ready"));
    assert!(!holds(json!({}), "ready"));
}
