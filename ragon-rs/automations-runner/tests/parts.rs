//! Limits, environment, requirements and arguments (spec §4.4 steps 3 and 6, §4.9).

use std::path::{Path, PathBuf};

use ragon_automations_runner::cli::{app_server_command, parse_args};
use ragon_automations_runner::env::run_env;
use ragon_automations_runner::limits::Limits;
use ragon_automations_runner::permissions::{Requirements, approval_policy_param, describe_approval, describe_sandbox};
use serde_json::json;

#[test]
fn the_scope_has_night_shifts_limits_and_node_jobs_task_limit() {
    let argv = Limits::new(None, None).scope_prefix("ragon-automation-r1");
    assert_eq!(&argv[..5], ["systemd-run", "--user", "--scope", "--quiet", "--collect"]);
    assert!(argv.contains(&"--unit=ragon-automation-r1".to_owned()));
    for prop in ["MemoryMax=8G", "MemorySwapMax=0", "CPUQuota=400%", "TasksMax=4096", "RuntimeMaxSec=1920"] {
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
    assert!(wrapped.iter().any(|arg| arg == "RuntimeMaxSec=420"));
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
fn the_browser_declaration_names_the_server_the_log_and_the_home_before_app_server() {
    use ragon_automations_runner::cli::app_server_command_with;
    use ragon_automations_runner::env::{BROWSER_LOG, browser_declaration};
    // The browser crate's `unattended::LOG_ENV` is this literal; its own test pins the same one.
    assert_eq!(BROWSER_LOG, "RAGON_BROWSER_UNATTENDED_LOG");
    let program = Path::new("/opt/ragon/ragon");
    let flags = browser_declaration(program, Path::new("/h/log.jsonl"), Path::new("/h"));
    let text: Vec<String> = flags.iter().map(|f| f.to_string_lossy().into_owned()).collect();
    assert_eq!(text.len(), 8);
    for pair in text.chunks(2) {
        assert_eq!(pair[0], "-c");
    }
    assert_eq!(text[1], r#"mcp_servers.ragon_browser.command="/opt/ragon/ragon""#);
    assert_eq!(text[3], r#"mcp_servers.ragon_browser.args=["browser", "serve"]"#);
    assert_eq!(text[5], r#"mcp_servers.ragon_browser.env.RAGON_BROWSER_UNATTENDED_LOG="/h/log.jsonl""#);
    assert_eq!(text[7], r#"mcp_servers.ragon_browser.env.CODEX_HOME="/h""#);

    let limits = Limits::new(None, None);
    let argv = app_server_command_with(program, &flags, &limits, None);
    assert_eq!(argv.len(), 10);
    assert_eq!(argv[0], program.as_os_str());
    assert_eq!(argv[9], "app-server");
    // No flags: exactly the plain command, so an airgapped run has no browser.
    assert_eq!(app_server_command_with(program, &[], &limits, None), app_server_command(program, &limits, None));
}

/// Makes the log the way the runner does, then appends `text` the way the browser server does.
fn made_log(path: &std::path::Path, text: &str) {
    use std::io::Write;
    ragon_automations_runner::env::prepare_browser_log(path).unwrap();
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

#[test]
fn a_hostile_log_is_capped_cleaned_and_consumed() {
    use ragon_automations_runner::env::{MAX_DENIALS, take_browser_denials};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.jsonl");
    let mut text = String::new();
    for i in 0..(MAX_DENIALS + 50) {
        text.push_str(&format!("{}\n", json!({"line": format!("denied {i}\u{7}")})));
    }
    text.push_str(&format!("{}\n", json!({"line": "x".repeat(1000)})));
    made_log(&path, &text);
    let lines = take_browser_denials(&path);
    assert_eq!(lines.len(), MAX_DENIALS);
    assert_eq!(lines[0], "denied 0 ");
    assert!(!path.exists());
    assert!(take_browser_denials(&path).is_empty());
    made_log(&path, &format!("{}\n", json!({"line": "y".repeat(1000)})));
    assert!(take_browser_denials(&path)[0].chars().count() <= 303);
}

#[test]
fn an_oversized_log_is_never_read_whole_and_a_path_not_made_here_gives_nothing() {
    use ragon_automations_runner::env::{MAX_LOG_BYTES, take_browser_denials};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.jsonl");
    made_log(&path, &format!("{}\n", json!({"line": "z".repeat((MAX_LOG_BYTES as usize) * 4)})));
    assert!(take_browser_denials(&path).is_empty());
    let path = dir.path().join("ok.jsonl");
    made_log(&path, &format!("{}\n", json!({"line": "first"})));
    assert_eq!(take_browser_denials(&path), vec!["first".to_owned()]);
    // A file, a directory or a link nobody here made is not read (fail closed).
    let plain = dir.path().join("plain.jsonl");
    std::fs::write(&plain, format!("{}\n", json!({"line": "leak"}))).unwrap();
    assert!(take_browser_denials(&plain).is_empty());
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    assert!(take_browser_denials(&sub).is_empty());
    #[cfg(unix)]
    {
        let target = dir.path().join("other.jsonl");
        std::fs::write(&target, format!("{}\n", json!({"line": "leak"}))).unwrap();
        let link = dir.path().join("link.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(take_browser_denials(&link).is_empty());
    }
}

#[test]
fn the_log_is_made_fresh_so_an_old_file_or_link_at_the_path_is_not_adopted() {
    use ragon_automations_runner::env::{prepare_browser_log, take_browser_denials};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.jsonl");
    std::fs::write(&path, format!("{}\n", json!({"line": "stale"}))).unwrap();
    prepare_browser_log(&path).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    assert!(take_browser_denials(&path).is_empty());
    #[cfg(unix)]
    {
        let target = dir.path().join("victim.txt");
        std::fs::write(&target, "keep\n").unwrap();
        let link = dir.path().join("l.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        prepare_browser_log(&link).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep\n");
        assert!(!std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    }
}

#[test]
fn a_different_regular_file_swapped_in_at_the_path_is_not_read() {
    use ragon_automations_runner::env::take_browser_denials;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.jsonl");
    made_log(&path, &format!("{}\n", json!({"line": "real"})));
    // The run replaces the path with another single-link regular file holding forged lines.
    let forged = dir.path().join("forged.jsonl");
    std::fs::write(&forged, format!("{}\n", json!({"line": "forged"}))).unwrap();
    std::fs::rename(&forged, &path).unwrap();
    assert_eq!(take_browser_denials(&path), vec!["real".to_owned()]);
    // And when the original holds nothing, the swapped-in file adds nothing.
    made_log(&path, "");
    std::fs::write(dir.path().join("f2"), format!("{}\n", json!({"line": "forged"}))).unwrap();
    std::fs::rename(dir.path().join("f2"), &path).unwrap();
    assert!(take_browser_denials(&path).is_empty());
}

#[cfg(unix)]
#[test]
fn a_log_hard_linked_after_the_run_is_not_read() {
    use ragon_automations_runner::env::take_browser_denials;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.jsonl");
    made_log(&path, &format!("{}\n", json!({"line": "real"})));
    std::fs::hard_link(&path, dir.path().join("alias.jsonl")).unwrap();
    assert!(take_browser_denials(&path).is_empty());
}

#[cfg(windows)]
#[test]
fn a_log_hard_linked_after_the_run_is_not_read_on_windows() {
    use ragon_automations_runner::env::take_browser_denials;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run.jsonl");
    made_log(&path, &format!("{}\n", json!({"line": "real"})));
    std::fs::hard_link(&path, dir.path().join("alias.jsonl")).unwrap();
    assert!(take_browser_denials(&path).is_empty());
}
