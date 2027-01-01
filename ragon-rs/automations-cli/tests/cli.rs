use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use chrono::{TimeZone, Utc};
use ragon_automations::{
    AutomationStore, MEMORY_WARN_BYTES, NightRole, RunMode, SchedulerState, Sidecar,
    SidecarKind,
};
use ragon_automations_cli::{Environment, Output, run_with_env};
use ragon_automations_cli::remote::ApiClient;
use ragon_automations_sched::{Api, ApiResponse};
use ragon_automations_sched::engine::Control;
use serde_json::{Value, json};
use tempfile::TempDir;

const UPSTREAM_FIXTURE: &str = include_str!("../../vectors/automations/automation.toml");

// The integration test executable doubles as the editor and runner on every host.
fn fixture_command(action: &str, args: &[&str]) -> Vec<String> {
    let executable = std::env::current_exe().unwrap();
    [
        executable.to_str().unwrap(),
        "--exact",
        "fixture_subprocess",
        "--",
        action,
    ]
    .into_iter()
    .chain(args.iter().copied())
    .map(str::to_owned)
    .collect()
}

fn replacing_editor(replacements: &[(&str, &str)]) -> Vec<String> {
    let args: Vec<&str> = replacements.iter().flat_map(|&(from, to)| [from, to]).collect();
    fixture_command("replace", &args)
}

#[test]
fn fixture_subprocess() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [exact, test, separator, action, rest @ ..] = args.as_slice() else {
        return;
    };
    if exact != "--exact" || test != "fixture_subprocess" || separator != "--" {
        return;
    }

    match (action.to_str().unwrap(), rest) {
        ("replace", [replacements @ .., path]) => {
            let mut pairs = replacements.chunks_exact(2);
            assert!(!replacements.is_empty() && pairs.remainder().is_empty());
            let mut text = std::fs::read_to_string(path).unwrap();
            for pair in &mut pairs {
                let from = pair[0].to_str().unwrap();
                let to = pair[1].to_str().unwrap();
                assert!(text.contains(from), "editor fixture could not find {from:?}");
                text = text.replacen(from, to, 1);
            }
            std::fs::write(path, text).unwrap();
        }
        ("fail", [path]) => {
            std::fs::write(path, "corrupt\n").unwrap();
            std::process::exit(1);
        }
        ("mark", [path, ..]) => {
            std::fs::write(path, "runner invoked\n").unwrap();
        }
        _ => panic!("invalid subprocess fixture arguments"),
    }
}

/// `$EDITOR` may be a name: it is the user's own program, not one that lies in the project the command
/// runs in. The case runs again in a process of its own, in a project that holds such a program.
#[test]
fn an_editor_named_without_a_folder_does_not_come_from_the_project() {
    const CASE: &str = "RAGON_EDITOR_CASE";
    const TOOL: &str = if cfg!(windows) { "tool.cmd" } else { "tool" };
    if let Some(root) = std::env::var_os(CASE) {
        let mut h = Harness::with_windows_scheduler();
        h.env.editor = vec![TOOL.to_string()];
        let added = h.run(&["add", "--id", "check", "--name", "Check", "--rrule", "FREQ=DAILY;BYHOUR=8;BYMINUTE=30", "--cwd", ".", "--paused", "--prompt", "look"]);
        assert_eq!(added.exit_code, 0, "{}", added.stderr);
        let edited = h.run(&["edit", "check"]);
        std::fs::write(Path::new(&root).join("said"), edited.stderr).unwrap();
        return;
    }
    let root = TempDir::new().unwrap();
    for folder in ["project", "tools"] {
        let tool = root.path().join(folder).join(TOOL);
        std::fs::create_dir(tool.parent().unwrap()).unwrap();
        let ran = root.path().join("ran");
        #[cfg(windows)]
        std::fs::write(&tool, format!("@echo off\r\n>>\"{}\" echo {folder}\r\n", ran.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&tool, format!("#!/bin/sh\necho {folder} >> '{}'\n", ran.display())).unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let ran = |folders: &[&Path]| {
        let _ = std::fs::remove_file(root.path().join("ran"));
        let case = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "an_editor_named_without_a_folder_does_not_come_from_the_project"])
            .current_dir(root.path().join("project"))
            .env(CASE, root.path())
            .env("PATH", std::env::join_paths(folders).unwrap())
            .output()
            .unwrap();
        assert!(case.status.success(), "{}", String::from_utf8_lossy(&case.stdout));
        std::fs::read_to_string(root.path().join("ran")).unwrap_or_default()
    };
    assert_eq!(ran(&[Path::new("."), &root.path().join("tools")]).trim_end(), "tools");
    assert_eq!(ran(&[Path::new(".")]), "");
    let said = std::fs::read_to_string(root.path().join("said")).unwrap();
    assert!(said.contains(&format!("{TOOL} was not found")), "{said}");
}

struct Harness {
    // Drop the lock before removing the temporary home.
    scheduler_lock: Option<std::fs::File>,
    _tmp: TempDir,
    pub env: Environment,
    pub repo_b: PathBuf,
}

impl Harness {
    fn new() -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let home = tmp.path().join("home");
        let codex_home = home.join(".ragon");
        let upstream_codex_home = home.join(".codex");
        let repo = tmp.path().join("project-a");
        let repo_b = tmp.path().join("project-b");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::create_dir_all(&upstream_codex_home).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();

        let env = Environment {
            home: home.clone(),
            codex_home: codex_home.clone(),
            upstream_codex_home,
            cwd: repo,
            machine: "node-alpha".to_string(),
            timezone: "UTC".to_string(),
            now_ms: Utc.with_ymd_and_hms(2026, 11, 30, 2, 40, 0).unwrap().timestamp_millis(),
            editor: Vec::new(),
            primary_api_url: None,
            local_web_port: 1, // closed port unless a test starts a listener
            api_cookie: None,
            runner_argv: None,
            system_requirements_path: Some(home.join("etc-requirements.toml")),
            airgapped: false,
        };
        Self { scheduler_lock: None, _tmp: tmp, env, repo_b }
    }

    fn with_windows_scheduler() -> Self {
        let mut h = Self::new();
        if cfg!(windows) {
            let path = h.store().sidecars_root().join(".scheduler.lock");
            h.scheduler_lock = Some(ragon_automations_sched::host::acquire_instance_lock(&path).expect("no other scheduler"));
        }
        h
    }

    fn store(&self) -> AutomationStore {
        AutomationStore::new(&self.env.codex_home)
    }

    fn run(&self, args: &[&str]) -> Output {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        run_with_env(&owned, &self.env)
    }
}

#[test]
fn help_and_unknown_arguments_are_strictly_checked() {
    let h = Harness::new();

    let empty = h.run(&[]);
    assert_eq!(empty.exit_code, 2);
    assert!(empty.stderr.contains("Usage: ragon automations"));

    for help_args in [
        &["help"][..],
        &["--help"][..],
        &["-h"][..],
        &["list", "--help"][..],
        &["doctor", "-h"][..],
    ] {
        let out = h.run(help_args);
        assert_eq!(out.exit_code, 0, "{help_args:?}: {}", out.stderr);
        assert!(out.stdout.contains("Usage: ragon automations"));
    }

    assert_eq!(h.run(&["bogus"]).exit_code, 2);
    assert_eq!(h.run(&["help", "extra"]).exit_code, 2);

    for cmd in ["list", "doctor", "import", "serve"] {
        assert_eq!(h.run(&[cmd, "--bogus"]).exit_code, 2, "{cmd} accepted --bogus");
        assert_eq!(h.run(&[cmd, "extra"]).exit_code, 2, "{cmd} accepted extra arg");
    }
    for cmd in ["show", "edit", "pause", "resume", "run", "rm"] {
        assert_eq!(h.run(&[cmd]).exit_code, 2, "{cmd} missing id");
        assert_eq!(h.run(&[cmd, "my-id", "extra"]).exit_code, 2, "{cmd} extra arg");
        assert_eq!(h.run(&[cmd, "my-id", "--bogus"]).exit_code, 2, "{cmd} --bogus");
    }
    assert_eq!(h.run(&["edit", "my-id", "--json"]).exit_code, 2);

    // `add` conflicting / missing flags
    assert_eq!(h.run(&["add", "--rrule", "FREQ=DAILY", "--cwd", ".", "--prompt", "hi"]).exit_code, 2);
    assert_eq!(h.run(&["add", "--name", "n", "--cwd", ".", "--prompt", "hi"]).exit_code, 2);
    assert_eq!(h.run(&["add", "--name", "n", "--rrule", "FREQ=DAILY", "--prompt", "hi"]).exit_code, 2);
    assert_eq!(h.run(&["add", "--name", "n", "--rrule", "FREQ=DAILY", "--cwd", "."]).exit_code, 2);
    assert_eq!(
        h.run(&[
            "add", "--name", "n", "--rrule", "FREQ=DAILY", "--cwd", ".", "--worktree", "--local", "--prompt", "hi"
        ])
        .exit_code,
        2
    );
    assert_eq!(
        h.run(&[
            "add", "--name", "n", "--rrule", "FREQ=DAILY", "--cwd", ".", "--prompt", "a", "--prompt-file", "b"
        ])
        .exit_code,
        2
    );
    assert_eq!(
        h.run(&[
            "add", "--name", "n", "--rrule", "FREQ=DAILY", "--cwd", ".", "--prompt", "a", "--unknown-flag"
        ])
        .exit_code,
        2
    );
}

#[test]
fn add_list_show_pause_resume_rm_lifecycle() {
    let mut h = Harness::with_windows_scheduler();
    let prompt_file = h._tmp.path().join("task-prompt.md");
    std::fs::write(&prompt_file, "\u{feff}Check failing tests; end with NO_FINDINGS if clean.").unwrap();

    let empty_list = h.run(&["list"]);
    assert_eq!(empty_list.exit_code, 0);
    assert_eq!(empty_list.stdout, "No automations.\n");

    let add_out = h.run(&[
        "add",
        "--name",
        "Daily CI triage",
        "--rrule",
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        "--cwd",
        ".",
        "--cwd",
        h.repo_b.to_str().unwrap(),
        "--worktree",
        "--model",
        "qwen3.8-27b-custom",
        "--effort",
        "high",
        "--notify",
        "always",
        "--catch-up",
        "once",
        "--catch-up-hours",
        "8",
        "--max-minutes",
        "45",
        "--prompt-file",
        prompt_file.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(add_out.exit_code, 0, "stderr: {}", add_out.stderr);
    let created: Value = serde_json::from_str(&add_out.stdout).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("daily-ci-triage"));
    assert_eq!(created["file"]["status"], "ACTIVE");
    assert_eq!(created["file"]["model"], "qwen3.8-27b-custom");
    assert_eq!(created["file"]["reasoning_effort"], "high");
    assert_eq!(created["file"]["prompt"], "Check failing tests; end with NO_FINDINGS if clean.");
    assert_eq!(created["file"]["extra"]["execution_environment"], "worktree");
    assert_eq!(created["sidecar"]["run_in"], "worktree");
    assert_eq!(created["sidecar"]["notify"], "always");
    assert_eq!(created["sidecar"]["catch_up_hours"], 8);
    assert_eq!(created["sidecar"]["max_minutes"], 45);
    assert_eq!(created["owner"], "node-alpha");
    assert_eq!(created["foreign"], false);

    let list_out = h.run(&["list"]);
    assert_eq!(list_out.exit_code, 0);
    assert!(list_out.stdout.contains(&id));
    assert!(list_out.stdout.contains("ACTIVE"));
    assert!(list_out.stdout.contains("next=2026-11-30T09:00:00Z"));

    let show_json_out = h.run(&["show", &id, "--json"]);
    assert_eq!(show_json_out.exit_code, 0);
    let shown: Value = serde_json::from_str(&show_json_out.stdout).unwrap();
    assert_eq!(shown["next_occurrences_ms"].as_array().unwrap().len(), 5);

    let show_txt = h.run(&["show", &id]);
    assert_eq!(show_txt.exit_code, 0);
    assert!(show_txt.stdout.contains("Daily CI triage"));
    assert!(show_txt.stdout.contains("qwen3.8-27b-custom"));
    assert!(show_txt.stdout.contains("Run in: worktree"));

    // Pause and resume advance time and preserve model, prompt, effort, cwds.
    h.env.now_ms += 5_000;
    let pause_out = h.run(&["pause", &id]);
    assert_eq!(pause_out.exit_code, 0);
    let paused_loaded = h.store().load(&id).unwrap();
    assert_eq!(paused_loaded.file.as_ref().unwrap().status.as_str(), "PAUSED");
    assert_eq!(paused_loaded.file.as_ref().unwrap().model.as_deref(), Some("qwen3.8-27b-custom"));

    h.env.now_ms += 5_000;
    let resume_out = h.run(&["resume", &id]);
    assert_eq!(resume_out.exit_code, 0);
    let resumed_loaded = h.store().load(&id).unwrap();
    assert_eq!(resumed_loaded.file.as_ref().unwrap().status.as_str(), "ACTIVE");
    assert_eq!(resumed_loaded.file.as_ref().unwrap().model.as_deref(), Some("qwen3.8-27b-custom"));
    assert_eq!(
        resumed_loaded.file.as_ref().unwrap().prompt,
        "Check failing tests; end with NO_FINDINGS if clean."
    );

    // Remove moves both automation folder and sidecar folder to automations-trash/.
    let rm_out = h.run(&["rm", &id, "--json"]);
    assert_eq!(rm_out.exit_code, 0);
    assert!(!h.store().automation_toml_path(&id).exists());
    assert!(!h.store().sidecar_toml_path(&id).exists());
    let rm_json: Value = serde_json::from_str(&rm_out.stdout).unwrap();
    assert!(Path::new(rm_json["trash_path"].as_str().unwrap()).exists());
}

#[test]
fn invalid_rrule_weekday_mon_is_refused_and_on_disk_invalid_never_crashes() {
    let h = Harness::new();

    // Row 45 (#36225): BYDAY=MON is refused with a message naming the rule and writes nothing.
    let bad = h.run(&[
        "add",
        "--name",
        "Bad weekday",
        "--rrule",
        "FREQ=WEEKLY;BYDAY=MON;BYHOUR=9;BYMINUTE=0",
        "--cwd",
        ".",
        "--prompt",
        "run check",
    ]);
    assert_eq!(bad.exit_code, 1);
    assert!(
        bad.stderr.contains("RRULE") || bad.stderr.contains("MON"),
        "stderr was: {}",
        bad.stderr
    );
    assert!(h.store().list().unwrap().is_empty());

    // Reserved route ids are refused.
    for reserved in ["runs", "reports"] {
        let out = h.run(&[
            "add",
            "--id",
            reserved,
            "--name",
            "Reserved",
            "--rrule",
            "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
            "--cwd",
            ".",
            "--prompt",
            "hi",
        ]);
        assert_eq!(out.exit_code, 1, "{reserved} should be refused");
    }

    // Hand-corrupted file on disk shows as INVALID in list & show and refuses resume & run.
    let bad_dir = h.store().automation_dir("broken-one");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(
        bad_dir.join("automation.toml"),
        "version = 1\nid = \"broken-one\"\nkind = \"cron\"\nname = \"Broken\"\nprompt = \"x\"\nstatus = \"PAUSED\"\nrrule = \"FREQ=WEEKLY;BYDAY=MON\"\ncwds = [\"/tmp\"]\ncreated_at = 1000\nupdated_at = 1000\n",
    )
    .unwrap();

    let list_out = h.run(&["list"]);
    assert_eq!(list_out.exit_code, 0);
    assert!(list_out.stdout.contains("broken-one\tINVALID"));

    let show_out = h.run(&["show", "broken-one"]);
    assert_eq!(show_out.exit_code, 0);
    assert!(show_out.stdout.contains("Status: INVALID"));
    assert!(show_out.stdout.contains("Validation error:"));

    assert_eq!(h.run(&["resume", "broken-one"]).exit_code, 1);
    assert_eq!(h.run(&["run", "broken-one"]).exit_code, 1);
}

#[test]
fn round_trip_edit_preserves_comments_order_and_unknown_keys_byte_for_byte() {
    let mut h = Harness::new();
    let id = "nightly-dependency-audit";
    let dir = h.store().automation_dir(id);
    std::fs::create_dir_all(&dir).unwrap();
    let toml_path = h.store().automation_toml_path(id);
    let original = UPSTREAM_FIXTURE.replace("\r\n", "\n");
    std::fs::write(&toml_path, &original).unwrap();

    // Step 1 (§6.3): edit `name` through `$EDITOR` (`ragon automations edit`).
    h.env.editor = replacing_editor(&[(
        "name = \"Nightly dependency audit\"",
        "name = \"Morning dependency audit\"",
    )]);
    h.env.now_ms = 1_796_111_222_333;

    let edit_out = h.run(&["edit", id]);
    assert_eq!(edit_out.exit_code, 0, "stderr: {}", edit_out.stderr);

    let after_name = std::fs::read_to_string(&toml_path).unwrap();
    let expected_after_name = original
        .replace(
            "name = \"Nightly dependency audit\"",
            "name = \"Morning dependency audit\"",
        )
        .replace(
            "updated_at = 1785467926206",
            "updated_at = 1796111222333",
        );
    assert_eq!(after_name, expected_after_name);

    // Step 2 (§6.3): edit `status` via `pause`. Every other byte (comments, order, unknown keys) stays equal.
    h.env.now_ms = 1_796_222_333_444;
    let pause_out = h.run(&["pause", id]);
    assert_eq!(pause_out.exit_code, 0, "stderr: {}", pause_out.stderr);

    let after_status = std::fs::read_to_string(&toml_path).unwrap();
    let expected_after_status = expected_after_name
        .replace("status = \"ACTIVE\"", "status = \"PAUSED\"")
        .replace(
            "updated_at = 1796111222333",
            "updated_at = 1796222333444",
        );
    assert_eq!(after_status, expected_after_status);
    assert!(!h.store().sidecar_toml_path(id).exists(), "no sidecar created while worktree stays default");

    // Step 3: switching `execution_environment` to `"local"` on a sidecar-less file syncs sidecar `run_in`.
    h.env.editor = replacing_editor(&[(
        "execution_environment = \"worktree\"",
        "execution_environment = \"local\"",
    )]);
    h.env.now_ms = 1_796_333_444_555;
    assert_eq!(h.run(&["edit", id]).exit_code, 0);
    assert_eq!(h.store().load(id).unwrap().sidecar.run_in, Some(RunMode::Local));
}

#[test]
fn reported_upstream_bugs_stay_fixed_and_failed_edits_leave_disk_untouched() {
    let mut h = Harness::with_windows_scheduler();

    // #36256: creating as PAUSED saves PAUSED, never ACTIVE.
    let add_out = h.run(&[
        "add",
        "--id",
        "probe-bugs",
        "--name",
        "Probe",
        "--rrule",
        "FREQ=DAILY;BYHOUR=8;BYMINUTE=30",
        "--cwd",
        ".",
        "--model",
        "org/custom-local-70b",
        "--paused",
        "--prompt",
        "initial prompt v1",
    ]);
    assert_eq!(add_out.exit_code, 0, "stderr: {}", add_out.stderr);
    let loaded = h.store().load("probe-bugs").unwrap();
    assert_eq!(loaded.file.as_ref().unwrap().status.as_str(), "PAUSED");

    // #39899 & #24007: editing prompt + execution_environment writes the new prompt immediately,
    // keeps custom model id, and syncs sidecar `run_in`.
    h.env.editor = replacing_editor(&[
        ("initial prompt v1", "updated prompt v2"),
        (
            "execution_environment = \"worktree\"",
            "execution_environment = \"local\"",
        ),
    ]);
    h.env.now_ms += 1_000;
    assert_eq!(h.run(&["edit", "probe-bugs"]).exit_code, 0);

    let after_edit = h.store().load("probe-bugs").unwrap();
    let file = after_edit.file.as_ref().unwrap();
    assert_eq!(file.status.as_str(), "PAUSED", "PAUSED must stay PAUSED (#36256)");
    assert_eq!(file.prompt, "updated prompt v2", "edited prompt must be persisted (#39899)");
    assert_eq!(
        file.model.as_deref(),
        Some("org/custom-local-70b"),
        "custom model id must survive (#24007)"
    );
    assert_eq!(after_edit.sidecar.run_in, Some(RunMode::Local));

    // #23798: resume/pause (updates without model) keep custom model intact.
    h.env.now_ms += 1_000;
    assert_eq!(h.run(&["resume", "probe-bugs"]).exit_code, 0);
    h.env.now_ms += 1_000;
    assert_eq!(h.run(&["pause", "probe-bugs"]).exit_code, 0);
    let after_toggle = h.store().load("probe-bugs").unwrap();
    assert_eq!(
        after_toggle.file.as_ref().unwrap().model.as_deref(),
        Some("org/custom-local-70b")
    );

    let snapshot_bytes = std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap();

    // Non-zero editor exit leaves disk untouched.
    h.env.editor = fixture_command("fail", &[]);
    let rejected = h.run(&["edit", "probe-bugs"]);
    assert_eq!(rejected.exit_code, 1);
    assert!(rejected.stderr.contains("exited with"), "{}", rejected.stderr);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );

    // Invalid RRULE written in editor leaves disk untouched.
    h.env.editor = replacing_editor(&[(
        "FREQ=DAILY;BYHOUR=8;BYMINUTE=30",
        "FREQ=WEEKLY;BYDAY=MON",
    )]);
    let rejected = h.run(&["edit", "probe-bugs"]);
    assert_eq!(rejected.exit_code, 1);
    assert!(rejected.stderr.contains("validation failed"), "{}", rejected.stderr);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );

    // Mutating `id` in editor is refused and leaves disk untouched.
    h.env.editor = replacing_editor(&[("id = \"probe-bugs\"", "id = \"different-id\"")]);
    let rejected = h.run(&["edit", "probe-bugs"]);
    assert_eq!(rejected.exit_code, 1);
    assert!(rejected.stderr.contains("`id` cannot be changed"), "{}", rejected.stderr);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );

    // Invalid `execution_environment` value in editor is refused and leaves disk untouched.
    h.env.editor = replacing_editor(&[(
        "execution_environment = \"local\"",
        "execution_environment = \"remote-cloud\"",
    )]);
    let rejected = h.run(&["edit", "probe-bugs"]);
    assert_eq!(rejected.exit_code, 1);
    assert!(rejected.stderr.contains("execution_environment must be"), "{}", rejected.stderr);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );
}

/// Tracker #6728: a folder the user named and that holds no automations folder is an error.
#[test]
fn import_from_a_missing_folder_fails() {
    let h = Harness::with_windows_scheduler();
    let missing = h.env.home.join("no-such-folder");
    let named = h.run(&["import", "--from", missing.to_str().unwrap()]);
    assert_eq!(named.exit_code, 1, "{}{}", named.stdout, named.stderr);
    assert!(named.stderr.contains(&missing.join("automations").display().to_string()), "{}", named.stderr);

    // The default source may be absent: a machine that never ran the other program.
    let default = h.run(&["import"]);
    assert_eq!(default.exit_code, 0, "{}", default.stderr);
}

#[test]
fn import_copies_as_paused_leaves_original_untouched_and_is_idempotent() {
    let mut h = Harness::with_windows_scheduler();
    let up_auto = h.env.upstream_codex_home.join("automations");

    // Upstream automation 1: ACTIVE with memory.md and comments/unknown keys (defaults to worktree).
    let up_one = up_auto.join("nightly-dependency-audit");
    std::fs::create_dir_all(&up_one).unwrap();
    let up_one_toml = up_one.join("automation.toml");
    let up_one_mem = up_one.join("memory.md");
    std::fs::write(&up_one_toml, UPSTREAM_FIXTURE).unwrap();
    std::fs::write(&up_one_mem, "Last run clean on 2026-11-29.\n").unwrap();

    // Upstream automation 2: ACTIVE with `execution_environment = "local"`.
    let up_two = up_auto.join("local-check");
    std::fs::create_dir_all(&up_two).unwrap();
    let local_fixture = UPSTREAM_FIXTURE
        .replace("id = \"nightly-dependency-audit\"", "id = \"local-check\"")
        .replace("execution_environment = \"worktree\"", "execution_environment = \"local\"");
    std::fs::write(up_two.join("automation.toml"), &local_fixture).unwrap();

    // First import: both copied as PAUSED; originals untouched byte-for-byte.
    let out1 = h.run(&["import", "--json"]);
    assert_eq!(out1.exit_code, 0, "stderr: {}", out1.stderr);
    let parsed1: Value = serde_json::from_str(&out1.stdout).unwrap();
    assert_eq!(parsed1["imported"], json!(["local-check", "nightly-dependency-audit"]));
    assert_eq!(parsed1["status"], "PAUSED");

    // Originals in ~/.codex/automations are completely untouched!
    assert_eq!(std::fs::read_to_string(&up_one_toml).unwrap(), UPSTREAM_FIXTURE);
    assert_eq!(std::fs::read_to_string(&up_one_mem).unwrap(), "Last run clean on 2026-11-29.\n");
    assert_eq!(std::fs::read_to_string(up_two.join("automation.toml")).unwrap(), local_fixture);

    // Imported copies in ~/.ragon/automations are PAUSED and keep memory + unknown keys.
    let imp_one = h.store().load("nightly-dependency-audit").unwrap();
    assert_eq!(imp_one.file.as_ref().unwrap().status.as_str(), "PAUSED");
    assert_eq!(imp_one.sidecar.effective_run_in(), RunMode::Worktree);
    assert!(
        std::fs::read_to_string(h.store().automation_toml_path("nightly-dependency-audit"))
            .unwrap()
            .contains("unknown_upstream_flag = true")
    );
    assert_eq!(
        std::fs::read_to_string(h.store().memory_md_path("nightly-dependency-audit")).unwrap(),
        "Last run clean on 2026-11-29.\n"
    );

    let imp_two = h.store().load("local-check").unwrap();
    assert_eq!(imp_two.file.as_ref().unwrap().status.as_str(), "PAUSED");
    assert_eq!(imp_two.sidecar.effective_run_in(), RunMode::Local);

    let ragon_bytes_after_first =
        std::fs::read_to_string(h.store().automation_toml_path("nightly-dependency-audit")).unwrap();

    // Second import does nothing and leaves Ragon's copy untouched (§6.3).
    h.env.now_ms += 60_000;
    let out2 = h.run(&["import"]);
    assert_eq!(out2.exit_code, 0);
    assert!(out2.stdout.contains("No new automations to import"));
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("nightly-dependency-audit")).unwrap(),
        ragon_bytes_after_first
    );

    // Importing CODEX_HOME into itself is refused.
    let self_import = h.run(&["import", "--from", h.env.codex_home.to_str().unwrap()]);
    assert_eq!(self_import.exit_code, 1);

    // Symlinked file inside upstream automations is skipped while valid siblings still import, and
    // a symlinked `automations/` folder itself is refused.
    #[cfg(unix)]
    {
        let sym_dir = up_auto.join("sneaky-link");
        std::fs::create_dir_all(&sym_dir).unwrap();
        let outside = h._tmp.path().join("outside-secret.toml");
        std::fs::write(
            &outside,
            UPSTREAM_FIXTURE.replace("id = \"nightly-dependency-audit\"", "id = \"sneaky-link\""),
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside, sym_dir.join("automation.toml")).unwrap();

        let good_three = up_auto.join("clean-sibling");
        std::fs::create_dir_all(&good_three).unwrap();
        std::fs::write(
            good_three.join("automation.toml"),
            UPSTREAM_FIXTURE.replace("id = \"nightly-dependency-audit\"", "id = \"clean-sibling\""),
        )
        .unwrap();

        let sym_out = h.run(&["import", "--json"]);
        assert_eq!(sym_out.exit_code, 0, "stderr: {}", sym_out.stderr);
        let sym_json: Value = serde_json::from_str(&sym_out.stdout).unwrap();
        assert_eq!(sym_json["imported"], json!(["clean-sibling"]));
        assert!(h.store().load("sneaky-link").is_err(), "symlinked automation.toml must not be imported");

        let root_sym_home = h._tmp.path().join("root-sym-codex");
        std::fs::create_dir_all(&root_sym_home).unwrap();
        std::os::unix::fs::symlink(&up_auto, root_sym_home.join("automations")).unwrap();
        let root_sym_out = h.run(&["import", "--from", root_sym_home.to_str().unwrap()]);
        assert_eq!(root_sym_out.exit_code, 1);
    }
}

/// Starts a minimal single-threaded HTTP server backed by `ragon_automations_sched::Api` to test
/// loopback login-code authentication, Origin/Host headers, `run` delegation and foreign forwarding.
fn spawn_stub_api_server(
    store: AutomationStore,
    machine: &str,
    expected_cookie: &str,
) -> (u16, Arc<Mutex<Vec<(String, String)>>>) {
    let control = Arc::new(Control::default());
    let api = Api::open(
        store.codex_home(),
        machine.to_string(),
        control,
        Arc::new(|| {}),
        Arc::new(|| false),
    );
    spawn_http_fixture(expected_cookie, move |method, path, body| {
        api.handle(method, path, &HashMap::new(), body, 1_796_000_050_000)
            .unwrap_or(ApiResponse { status: 404, body: Value::Null })
    })
}

fn spawn_http_fixture(
    expected_cookie: &str,
    handle: impl Fn(&str, &str, &[u8]) -> ApiResponse + Send + 'static,
) -> (u16, Arc<Mutex<Vec<(String, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let calls: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_clone = calls.clone();
    let cookie_expected = expected_cookie.to_string();

    thread::spawn(move || {
        for stream_res in listener.incoming() {
            let Ok(mut stream) = stream_res else { break };
            let mut raw = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut expected_total: Option<usize> = None;
            loop {
                let Ok(n) = stream.read(&mut chunk) else { break };
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&chunk[..n]);
                if expected_total.is_none()
                    && let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&raw[..sep]);
                    let content_len = head
                        .split("\r\n")
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                        })
                        .unwrap_or(0);
                    expected_total = Some(sep + 4 + content_len);
                }
                if let Some(total) = expected_total
                    && raw.len() >= total
                {
                    break;
                }
            }
            let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
            let head = String::from_utf8_lossy(&raw[..sep]).into_owned();
            let body = &raw[sep + 4..];
            let mut lines = head.split("\r\n");
            let req_line = lines.next().unwrap_or("");
            let parts: Vec<&str> = req_line.split_whitespace().collect();
            if parts.len() < 2 {
                continue;
            }
            let (method, target) = (parts[0], parts[1]);
            let mut headers = HashMap::new();
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                }
            }

            if method == "GET" && let Some(query) = target.strip_prefix("/login?code=") {
                // Like ragon web, redirect either way and issue a cookie only for a bridge.
                let cookie = if query.split('&').skip(1).any(|param| param == "bridge=1") {
                    format!("Set-Cookie: {cookie_expected}; HttpOnly; Path=/\r\n")
                } else {
                    String::new()
                };
                let resp = format!(
                    "HTTP/1.1 303 See Other\r\nLocation: /\r\n{cookie}Connection: close\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
                continue;
            }

            // Enforce cookie + Origin on mutating requests, matching `ragon web`.
            let cookie_ok = headers
                .get("cookie")
                .is_some_and(|c| c == &cookie_expected);
            let is_mutating = !matches!(method, "GET" | "HEAD");
            let origin_ok = !is_mutating
                || headers
                    .get("origin")
                    .is_some_and(|o| o == &format!("http://127.0.0.1:{port}"));
            if !cookie_ok || !origin_ok {
                let body_err = b"{\"error\":\"unauthorized\"}";
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body_err.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body_err);
                continue;
            }

            calls_clone
                .lock()
                .unwrap()
                .push((method.to_string(), target.to_string()));
            let (path, _query) = target.split_once('?').unwrap_or((target, ""));
            let reply = handle(method, path, body);
            let payload = serde_json::to_vec(&reply.body).unwrap();
            let resp = format!(
                "HTTP/1.1 {} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.status,
                payload.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(&payload);
        }
    });
    (port, calls)
}

#[test]
fn manual_run_requires_a_single_scheduler_admission() {
    let mut h = Harness::with_windows_scheduler();
    let marker = h._tmp.path().join("runner-invoked.txt");
    assert_eq!(
        h.run(&[
            "add",
            "--id",
            "local-job",
            "--name",
            "Local job",
            "--rrule",
            "FREQ=DAILY;BYHOUR=10;BYMINUTE=0",
            "--cwd",
            ".",
            "--prompt",
            "check status",
        ])
        .exit_code,
        0
    );

    drop(h.scheduler_lock.take());
    h.env.runner_argv = Some(fixture_command("mark", &[marker.to_str().unwrap()]));
    // Nothing listens on port 1 and no test beside this one can be given it, so nobody admitted this request.
    let loopback = std::net::Ipv4Addr::LOCALHOST;
    h.env.local_web_port = 1;
    assert_eq!(h.run(&["run", "local-job"]).exit_code, 1);

    // Every fixture consumes the submitted POST, then refuses, disconnects, or
    // returns an incomplete acceptance. No retry or offline run may follow.
    let receipt_json = r#"{"accepted":true,"run_id":"run-truncated"}"#;
    let chunked_receipt = format!(
        "HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{receipt_json}\r\n0\r\n",
        receipt_json.len()
    );
    for (response, reason) in [
        (b"HTTP/1.1 401 Unauthorized\r\n\r\n".to_vec(), "401"),
        (b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec(), "403"),
        (b"HTTP/1.1 409 Conflict\r\n\r\n".to_vec(), "409"),
        (b"HTTP/1.1 503 Unavailable\r\n\r\n".to_vec(), "503"),
        (Vec::new(), "malformed"),
        (b"HTTP/1.1 202 Accepted\r\nContent-Length: 100\r\n\r\n{}".to_vec(), "length"),
        (b"HTTP/1.1 202 Accepted\r\n\r\n{}".to_vec(), "receipt"),
        (chunked_receipt.as_bytes().to_vec(), "truncated"),
        ([chunked_receipt.as_bytes(), b"X-Checksum: partial\r\n"].concat(), "truncated"),
        ([chunked_receipt.as_bytes(), b"X(Check): value\r\n\r\n"].concat(), "malformed chunk trailer"),
        ([chunked_receipt.as_bytes(), b"X-Checksum: a\x7fb\r\n\r\n"].concat(), "malformed chunk trailer"),
        ([chunked_receipt.as_bytes(), b"X-Checksum: a\x0bb\r\n\r\n"].concat(), "malformed chunk trailer"),
    ] {
        let listener = TcpListener::bind((loopback, 0)).unwrap();
        h.env.local_web_port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(&stream);
            let mut line = String::new();
            std::io::BufRead::read_line(&mut reader, &mut line).unwrap();
            assert!(line.starts_with("POST /api/automations/local-job/run "));
            loop {
                line.clear();
                assert!(std::io::BufRead::read_line(&mut reader, &mut line).unwrap() > 0);
                if line == "\r\n" { break; }
            }
            let mut body = [0; 2];
            reader.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"{}");
            stream.write_all(&response).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            listener.set_nonblocking(true).unwrap();
            listener
        });
        let result = h.run(&["run", "local-job", "--json"]);
        let listener = server.join().unwrap();
        assert_eq!(result.exit_code, 1);
        assert!(result.stderr.contains(reason), "{}", result.stderr);
        assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    }
    assert!(h.store().list_runs(Some("local-job"), None).unwrap().is_empty());
    assert!(!marker.exists());

    // A chunked 202 with complete trailer section and terminating empty line succeeds once.
    let ok_receipt = r#"{"accepted":true,"run_id":"run-chunked-ok"}"#;
    let chunked_complete = [
        format!(
            "HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{ok_receipt}\r\n0\r\n",
            ok_receipt.len()
        ).as_bytes(),
        b"X-Checksum: \tcomplete\t\x80\xff\r\n\r\n",
    ].concat();
    let listener = TcpListener::bind((loopback, 0)).unwrap();
    h.env.local_web_port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(&stream);
        let mut line = String::new();
        loop {
            line.clear();
            assert!(std::io::BufRead::read_line(&mut reader, &mut line).unwrap() > 0);
            if line == "\r\n" { break; }
        }
        let mut body = [0; 2];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(&body, b"{}");
        stream.write_all(&chunked_complete).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
    });
    let chunked_ok = h.run(&["run", "local-job", "--json"]);
    server.join().unwrap();
    assert_eq!(chunked_ok.exit_code, 0, "stderr: {}", chunked_ok.stderr);
    assert_eq!(serde_json::from_str::<Value>(&chunked_ok.stdout).unwrap()["run_id"], "run-chunked-ok");
    assert!(!marker.exists());

    std::fs::create_dir_all(h.env.codex_home.join("web")).unwrap();
    let (port, calls) = spawn_stub_api_server(h.store(), "node-alpha", "ragon_session=localtok");
    h.env.local_web_port = port;
    // The configured runner must stay unused even when a scheduler accepts.

    let web_run = h.run(&["run", "local-job", "--json"]);
    assert_eq!(web_run.exit_code, 0, "stderr: {}", web_run.stderr);
    assert!(serde_json::from_str::<Value>(&web_run.stdout).unwrap()["run_id"].is_string());
    assert!(!marker.exists());
    assert!(
        calls
            .lock()
            .unwrap()
            .contains(&("POST".to_string(), "/api/automations/local-job/run".to_string()))
    );
}

#[test]
fn foreign_owned_automations_forward_to_primary_api_and_refuse_public_ips() {
    exercise_foreign_owner(false);
    exercise_foreign_owner(true);
}

// A paired directory with one fixture member. The member requires its own
// credential on an independent listener and runs its real scheduler handler.
struct FixturePeers(Environment);

impl FixturePeers {
    fn request(&self, method: &str, path: &str, body: &[u8]) -> ApiResponse {
        let mut client = ApiClient::primary(&self.0).unwrap().unwrap();
        let body = if body.is_empty() { None } else { Some(serde_json::from_slice(body).unwrap()) };
        let response = client.request(method, path, body.as_ref()).unwrap();
        ApiResponse { status: response.status, body: response.body }
    }
}

impl ragon_automations_sched::api::PairedOwners for FixturePeers {
    fn views(&self, _unavailable: Option<&mut Vec<String>>) -> Result<Vec<Value>, ApiResponse> {
        let reply = self.request("GET", "/api/automations", &[]);
        if reply.status != 200 { return Err(reply); }
        Ok(reply.body["automations"].as_array().unwrap().clone())
    }

    fn dispatch(&self, owner: &str, method: &str, path: &str, body: &[u8]) -> ApiResponse {
        if owner != "node-member" {
            return ApiResponse { status: 403, body: json!({"error":"owner is not paired"}) };
        }
        self.request(method, path, body)
    }
}

#[test]
fn legacy_primary_never_receives_an_unscoped_foreign_create() {
    let local = Harness::new();
    let mut client = Harness::new();
    let (port, calls) = spawn_stub_api_server(local.store(), "primary", "ragon_device=client-fixture");
    client.env.primary_api_url = Some(format!("http://{}:{port}", std::net::Ipv4Addr::LOCALHOST));
    client.env.api_cookie = Some("ragon_device=client-fixture".into());
    let refused = client.run(&[
        "add", "--id", "foreign", "--name", "Foreign", "--rrule", "FREQ=DAILY",
        "--cwd", ".", "--node", "other", "--prompt", "inspect",
    ]);
    assert_eq!(refused.exit_code, 1, "{}", refused.stdout);
    assert_eq!(*calls.lock().unwrap(), vec![
        ("GET".into(), "/api/automations/index".into()),
        ("GET".into(), "/api/automations".into()),
        ("POST".into(), "/api/automations/owners/other/entries".into()),
    ]);
    assert!(client.store().load("foreign").is_err());
    assert!(local.store().load("foreign").is_err());
}

#[test]
fn malformed_primary_index_node_blocks_mutations() {
    let mut client = Harness::new();
    client.env.api_cookie = Some("ragon_device=client-fixture".into());
    for node in [json!(123), json!({"name": "primary"})] {
        let index = json!({
            "machine": "primary",
            "automations": [{
                "id": "indexed-job", "owner": "primary", "foreign": false,
                "sidecar": {"node": node},
            }],
        });
        let (port, calls) = spawn_http_fixture(
            "ragon_device=client-fixture",
            move |method, path, _| {
                assert_eq!((method, path), ("GET", "/api/automations/index"));
                ApiResponse { status: 200, body: index.clone() }
            },
        );
        client.env.primary_api_url = Some(format!("http://{}:{port}", std::net::Ipv4Addr::LOCALHOST));
        for verb in ["pause", "rm", "run"] {
            calls.lock().unwrap().clear();
            let result = client.run(&[verb, "indexed-job"]);
            assert_eq!(result.exit_code, 1, "{verb}: {}", result.stdout);
            assert!(result.stderr.contains("ownership is ambiguous"), "{verb}: {}", result.stderr);
            assert_eq!(*calls.lock().unwrap(), vec![("GET".into(), "/api/automations/index".into())]);
        }
    }
}

/// Tracker #6727: a primary that cannot be reached, or does not answer the list, is said so.
#[test]
fn list_and_show_say_when_the_primary_cannot_be_reached() {
    // Bound and dropped, so nothing listens there.
    let closed = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let (failing, _) = spawn_http_fixture("ragon_device=client-fixture", |_, _, _| ApiResponse { status: 500, body: json!({"error": "store is broken"}) });
    let local = std::net::Ipv4Addr::LOCALHOST;
    for (url, cause) in [
        (format!("http://{local}:{closed}"), "the primary cannot be reached: "),
        (format!("http://{local}:{failing}"), "the primary did not list its automations: store is broken"),
        // A name that does not resolve: what a switched-off primary's name does.
        ("http://primary.invalid:3100".to_string(), "could not resolve primary.invalid:3100"),
    ] {
        let mut client = Harness::new();
        client.env.api_cookie = Some("ragon_device=client-fixture".into());
        client.env.primary_api_url = Some(url);

        let list = client.run(&["list"]);
        assert_eq!((list.exit_code, list.stdout.as_str()), (0, "No automations.\n"));
        assert!(list.stderr.starts_with(&format!("ragon automations list: {cause}")), "{:?}", list.stderr);

        let show = client.run(&["show", "primary-job"]);
        assert_eq!(show.exit_code, 1);
        assert!(show.stderr.starts_with(&format!("ragon automations show: {cause}")), "{:?}", show.stderr);
        assert!(!show.stderr.contains("not found"), "{:?}", show.stderr);
    }
}

/// Tracker #6060: the primary lists what it can reach, and `list` names the computers it could not.
#[test]
fn list_names_the_owners_missing_from_a_partial_index() {
    for (unavailable, line) in [
        (json!(["node-b", "node-c"]), "ragon automations list: the list is incomplete; not reachable: node-b, node-c\n"),
        (json!([]), ""),
        (Value::Null, ""),
    ] {
        let mut body = json!({
            "machine": "node-primary",
            "automations": [{"id": "primary-job", "owner": "node-primary", "valid": true, "file": {"name": "Primary job", "status": "ACTIVE"}}],
        });
        if !unavailable.is_null() {
            body["unavailable_owners"] = unavailable.clone();
        }
        let (port, _) = spawn_http_fixture("ragon_device=client-fixture", move |_, _, _| ApiResponse { status: 200, body: body.clone() });
        let mut client = Harness::new();
        client.env.api_cookie = Some("ragon_device=client-fixture".into());
        client.env.primary_api_url = Some(format!("http://{}:{port}", std::net::Ipv4Addr::LOCALHOST));

        let text = client.run(&["list"]);
        assert_eq!((text.exit_code, text.stderr.as_str()), (0, line), "{unavailable}");
        assert!(text.stdout.contains("primary-job"), "{}", text.stdout);

        let machine = client.run(&["list", "--json"]);
        assert_eq!((machine.exit_code, machine.stderr.as_str()), (0, line), "{unavailable}");
        let listed: Value = serde_json::from_str(&machine.stdout).unwrap();
        assert_eq!(listed["automations"][0]["id"], "primary-job");
        let expected = if line.is_empty() { None } else { Some(&unavailable) };
        assert_eq!(listed.get("unavailable_owners"), expected);
    }
}

fn exercise_foreign_owner(third_machine: bool) {
    let owner = if third_machine { "node-member" } else { "node-primary" };
    let home = TempDir::new().unwrap();
    let owner_repo = home.path().join("srv-repo");
    std::fs::create_dir_all(&owner_repo).unwrap();
    let owner_store = AutomationStore::new(home.path().join("owner"));
    let primary_store = AutomationStore::new(home.path().join("primary"));
    let (port, calls) = if third_machine {
        let (owner_port, _) = spawn_stub_api_server(owner_store.clone(), owner, "ragon_device=owner-fixture");
        let mut pairing = Harness::new();
        pairing.env.primary_api_url = Some(format!("http://{}:{owner_port}", std::net::Ipv4Addr::LOCALHOST));
        pairing.env.api_cookie = Some("ragon_device=owner-fixture".into());
        let mut wrong_pairing = pairing.env.clone();
        wrong_pairing.api_cookie = Some("ragon_device=pairedsecret".into());
        assert_eq!(FixturePeers(wrong_pairing).request("GET", "/api/automations", &[]).status, 401);
        let peers = FixturePeers(pairing.env.clone());
        let primary = Api::open(primary_store.codex_home(), "node-primary", Arc::default(), Arc::new(|| {}), Arc::new(|| false));
        spawn_http_fixture("ragon_device=pairedsecret", move |method, path, body| {
            primary.handle_primary(&peers, method, path, &HashMap::new(), body, 1_796_000_050_000)
                .unwrap_or(ApiResponse { status: 404, body: Value::Null })
        })
    } else {
        spawn_stub_api_server(owner_store.clone(), owner, "ragon_device=pairedsecret")
    };

    // Client laptop environment
    let mut client = Harness::new();
    client.env.machine = "laptop-client".to_string();
    client.env.api_cookie = Some("ragon_device=pairedsecret".to_string());

    // Public internet IP or malformed host in primary_api_url is refused before connecting (§4.10).
    client.env.primary_api_url = Some("http://127.0.0.1\r\nInjected: 1:3100".to_string());
    assert_eq!(client.run(&["pause", "srv-task"]).exit_code, 1);

    client.env.primary_api_url = Some("http://93.184.216.34:3100".to_string());
    let public_refused = client.run(&[
        "add",
        "--name",
        "Remote task",
        "--rrule",
        "FREQ=DAILY;BYHOUR=7;BYMINUTE=0",
        "--cwd",
        owner_repo.to_str().unwrap(),
        "--node",
        owner,
        "--prompt",
        "check server",
    ]);
    assert_eq!(public_refused.exit_code, 1);
    assert!(public_refused.stderr.contains("loopback, LAN or overlay"));

    // Session cookies (both configured and disk-loaded) are refused when a LAN primary URL is configured.
    client.env.primary_api_url = Some("http://10.0.0.1:3100".to_string());
    client.env.api_cookie = Some("ragon_session=lan-session".to_string());
    let lan_session_refused = client.run(&["run", "srv-task"]);
    assert_eq!(lan_session_refused.exit_code, 1);
    assert!(lan_session_refused.stderr.contains("loopback"), "{}", lan_session_refused.stderr);

    client.env.api_cookie = None;
    let client_web_dir = client.env.codex_home.join("web");
    std::fs::create_dir_all(&client_web_dir).unwrap();
    std::fs::write(client_web_dir.join("device-cookie"), "ragon_session=disk-lan-session\n").unwrap();
    let disk_session_refused = client.run(&["run", "srv-task"]);
    assert_eq!(disk_session_refused.exit_code, 1);
    assert!(disk_session_refused.stderr.contains("loopback"), "{}", disk_session_refused.stderr);
    std::fs::write(client_web_dir.join("device-cookie"), "pairedsecret\n").unwrap();

    // Loopback/LAN primary forwards add, list, show, pause, resume, edit, run, rm; reserved route
    // names (`runs`, `reports`) are refused before making an HTTP request.
    client.env.primary_api_url = Some(format!("http://127.0.0.1:{port}"));
    for reserved in ["runs", "reports"] {
        for verb in ["edit", "pause", "resume", "run", "rm"] {
            assert_eq!(client.run(&[verb, reserved]).exit_code, 1, "{verb} {reserved}");
        }
    }
    assert!(calls.lock().unwrap().is_empty());
    let add_remote = client.run(&[
        "add",
        "--id",
        "srv-task",
        "--name",
        "Server task",
        "--rrule",
        "FREQ=DAILY;BYHOUR=7;BYMINUTE=0",
        "--cwd",
        owner_repo.to_str().unwrap(),
        "--node",
        owner,
        "--prompt",
        "check server",
    ]);
    assert_eq!(add_remote.exit_code, 0, "stderr: {}", add_remote.stderr);
    assert!(owner_store.load("srv-task").is_ok());
    if third_machine {
        assert!(primary_store.load("srv-task").is_err());
        let mut primary = ApiClient::primary(&client.env).unwrap().unwrap();
        let wrong_route = "/api/automations/owners/other/entries/srv-task/run";
        assert_eq!(primary.request("POST", wrong_route, Some(&json!({}))).unwrap().status, 409);
        let unpaired_create = primary.request("POST", "/api/automations/owners/other/entries",
            Some(&json!({"sidecar":{"node":"other"}}))).unwrap();
        assert_eq!(unpaired_create.status, 403);
        let mut unpaired = client.env.clone();
        unpaired.api_cookie = Some("ragon_device=unpaired-fixture".into());
        let denied = run_with_env(&["run".into(), "srv-task".into()], &unpaired);
        assert_eq!(denied.exit_code, 1);
        assert!(denied.stderr.contains("401"));

        let file = owner_store.load("srv-task").unwrap().file.unwrap();
        primary_store.create(&file, Some(&Sidecar { node: Some("node-primary".into()), ..Sidecar::default() })).unwrap();
        let ambiguous = client.run(&["run", "srv-task"]);
        assert_eq!(ambiguous.exit_code, 1);
        assert!(ambiguous.stderr.contains("ambiguous"));
        // Unscoped primary-local ID mutations also enforce collision checks at dispatch.
        for (method, path, body) in [
            ("PATCH", "/api/automations/srv-task", Some(json!({"status": "PAUSED"}))),
            ("POST", "/api/automations/srv-task/run", Some(json!({}))),
            ("DELETE", "/api/automations/srv-task", None),
        ] {
            let reply = primary.request(method, path, body.as_ref()).unwrap();
            assert_eq!(reply.status, 409, "{method} {path}: {:?}", reply.body);
            assert!(reply.body["error"].as_str().unwrap().contains("ambiguous"), "{:?}", reply.body);
        }
        assert_eq!(primary_store.load("srv-task").unwrap().file.unwrap().status.as_str(), "ACTIVE");
        primary_store.remove_to_trash("srv-task", client.env.now_ms).unwrap();

        // Unscoped primary-local mutations cannot target a foreign-owned automation either.
        for (method, path, body) in [
            ("PATCH", "/api/automations/srv-task", Some(json!({"status": "PAUSED"}))),
            ("POST", "/api/automations/srv-task/run", Some(json!({}))),
            ("DELETE", "/api/automations/srv-task", None),
        ] {
            let reply = primary.request(method, path, body.as_ref()).unwrap();
            assert_eq!(reply.status, 409, "{method} {path}: {:?}", reply.body);
            assert_eq!(reply.body["error"], "owned by node-member");
        }

        // Primary-owned automation with valid ID `owners` preserves `/api/automations/owners/run`
        // alongside `/api/automations/owners/<encoded-owner>/...`, and unscoped PATCH rejects
        // foreign sidecar node claims before mutating state.
        let add_owners = client.run(&[
            "add",
            "--id",
            "owners",
            "--name",
            "Primary owners task",
            "--rrule",
            "FREQ=DAILY;BYHOUR=8;BYMINUTE=0",
            "--cwd",
            owner_repo.to_str().unwrap(),
            "--node",
            "node-primary",
            "--prompt",
            "check primary owners",
        ]);
        assert_eq!(add_owners.exit_code, 0, "stderr: {}", add_owners.stderr);
        assert!(primary_store.load("owners").is_ok());
        assert!(owner_store.load("owners").is_err());

        let hijack = primary
            .request(
                "PATCH",
                "/api/automations/owners",
                Some(&json!({"name": "Hijacked", "sidecar": {"node": "node-member"}})),
            )
            .unwrap();
        assert_eq!(hijack.status, 409, "{:?}", hijack.body);
        let owners_loaded = primary_store.load("owners").unwrap();
        assert_eq!(owners_loaded.file.unwrap().name, "Primary owners task");
        assert_eq!(owners_loaded.sidecar.node.as_deref(), Some("node-primary"));

        let run_owners = client.run(&["run", "owners"]);
        assert_eq!(run_owners.exit_code, 0, "stderr: {}", run_owners.stderr);
        assert!(
            calls
                .lock()
                .unwrap()
                .contains(&("POST".to_string(), "/api/automations/owners/run".to_string()))
        );
        assert_eq!(client.run(&["pause", "owners"]).exit_code, 0);
        assert_eq!(client.run(&["rm", "owners"]).exit_code, 0);
        assert!(primary_store.load("owners").is_err());
    }
    assert!(client.store().load("srv-task").is_err(), "created on primary, not local");

    let list_merged = client.run(&["list"]);
    assert_eq!(list_merged.exit_code, 0);
    assert!(list_merged.stdout.contains("srv-task"));
    assert!(list_merged.stdout.contains(&format!("(owned by {owner})")));

    let show_remote = client.run(&["show", "srv-task"]);
    assert_eq!(show_remote.exit_code, 0);
    assert!(show_remote.stdout.contains(&format!("(owned by {owner})")));

    assert_eq!(client.run(&["pause", "srv-task"]).exit_code, 0);
    assert_eq!(
        owner_store.load("srv-task").unwrap().file.unwrap().status.as_str(),
        "PAUSED"
    );

    assert_eq!(client.run(&["resume", "srv-task"]).exit_code, 0);
    assert_eq!(
        owner_store.load("srv-task").unwrap().file.unwrap().status.as_str(),
        "ACTIVE"
    );

    client.env.editor = replacing_editor(&[("check server", "check server deeply")]);
    let edit_remote_out = client.run(&["edit", "srv-task"]);
    assert_eq!(edit_remote_out.exit_code, 0, "stderr: {}", edit_remote_out.stderr);
    assert_eq!(
        owner_store.load("srv-task").unwrap().file.unwrap().prompt,
        "check server deeply"
    );

    assert_eq!(client.run(&["run", "srv-task"]).exit_code, 0);
    let duplicate = client.run(&["run", "srv-task"]);
    assert_eq!(duplicate.exit_code, 1);
    assert!(duplicate.stderr.contains("already waiting"), "{}", duplicate.stderr);
    if third_machine {
        let path = "/api/automations/owners/node-member/entries/srv-task/run";
        assert_eq!(calls.lock().unwrap().iter().filter(|(m,p)| m == "POST" && p == path).count(), 2);
        assert!(primary_store.load("srv-task").is_err());
    }
    assert_eq!(client.run(&["rm", "srv-task"]).exit_code, 0);
    assert!(owner_store.load("srv-task").is_err());
    assert!(calls.lock().unwrap().len() >= 6);
}

// Bug #2462.
#[test]
fn doctor_reads_a_requirements_switch_that_is_not_plain_true_as_off() {
    let h = Harness::new();
    for (value, enabled) in [("true", true), ("false", false), ("\"true\"", false), ("1", false), ("[true]", false)] {
        std::fs::write(h.env.codex_home.join("requirements.toml"), format!("[features]\nin_app_local_automation = {value}\n")).unwrap();
        let out = h.run(&["doctor", "--json"]);
        let json: Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(json["automations_enabled"], enabled, "value {value}: {}", out.stdout);
    }
}

#[test]
fn doctor_reports_tick_age_stale_never_invalid_requirements_and_memory() {
    let mut h = Harness::with_windows_scheduler();

    // 1. Fresh store with no automations: last tick is "never", exit 0.
    let fresh = h.run(&["doctor", "--json"]);
    assert_eq!(fresh.exit_code, 0, "stderr: {}", fresh.stderr);
    let fresh_json: Value = serde_json::from_str(&fresh.stdout).unwrap();
    assert_eq!(fresh_json["ok"], true);
    assert!(fresh_json["last_tick_age_ms"].is_null());
    assert!(fresh_json["last_tick_status"].as_str().unwrap().contains("never"));

    // 2. Active local automation with no scheduler tick -> exit 1 naming unstarted scheduler (§4.2).
    assert_eq!(
        h.run(&[
            "add",
            "--id",
            "active-one",
            "--name",
            "Active one",
            "--rrule",
            "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
            "--cwd",
            ".",
            "--prompt",
            "check",
        ])
        .exit_code,
        0
    );
    drop(h.scheduler_lock.take());
    let never_ticked = h.run(&["doctor"]);
    assert_eq!(never_ticked.exit_code, 1);
    assert!(never_ticked.stdout.contains("never ticked"));

    // 3. Recent scheduler tick (5s ago) -> healthy, exit 0, reports "5s ago".
    h.store()
        .save_scheduler_state(&SchedulerState {
            last_tick_ms: Some(h.env.now_ms - 5_000),
            next_due_ms: Default::default(),
        })
        .unwrap();
    let healthy = h.run(&["doctor", "--json"]);
    assert_eq!(healthy.exit_code, 0);
    let healthy_json: Value = serde_json::from_str(&healthy.stdout).unwrap();
    assert_eq!(healthy_json["last_tick_age_ms"], 5_000);
    assert_eq!(healthy_json["last_tick_status"], "ok (5s ago)");

    // 4. Stale scheduler tick (10 minutes ago) -> exit 1 naming stale age.
    h.store()
        .save_scheduler_state(&SchedulerState {
            last_tick_ms: Some(h.env.now_ms - 600_000),
            next_due_ms: Default::default(),
        })
        .unwrap();
    let stale = h.run(&["doctor"]);
    assert_eq!(stale.exit_code, 1);
    assert!(stale.stdout.contains("stale (10m 0s ago)"));

    // 5. Oversized memory.md (> 64 KiB), night sidecar, requirements disabling automations, airgapped on.
    h.store()
        .save_scheduler_state(&SchedulerState {
            last_tick_ms: Some(h.env.now_ms - 2_000),
            next_due_ms: Default::default(),
        })
        .unwrap();
    let big_mem = vec![b'x'; (MEMORY_WARN_BYTES as usize) + 128];
    std::fs::write(h.store().memory_md_path("active-one"), big_mem).unwrap();
    h.store()
        .save_sidecar(
            "active-one",
            &Sidecar {
                node: Some("node-alpha".to_string()),
                kind: Some(SidecarKind::Night),
                role: Some(NightRole::Window),
                window_end: Some("07:00".to_string()),
                ..Sidecar::default()
            },
        )
        .unwrap();
    std::fs::write(
        h.env.codex_home.join("requirements.toml"),
        "allowed_approval_policies = [\"on-request\"]\n\n[features]\nin_app_local_automation = false\n",
    )
    .unwrap();
    h.env.airgapped = true;

    let full_doc = h.run(&["doctor", "--json"]);
    assert_eq!(full_doc.exit_code, 1);
    let doc_json: Value = serde_json::from_str(&full_doc.stdout).unwrap();
    assert_eq!(doc_json["automations_enabled"], false);
    assert_eq!(doc_json["approval_never_allowed"], false);
    assert_eq!(doc_json["airgapped"], true);
    assert_eq!(doc_json["night"], 1);
    assert_eq!(doc_json["memory_warnings"].as_array().unwrap().len(), 1);

    let full_txt = h.run(&["doctor"]);
    assert_eq!(full_txt.exit_code, 1);
    assert!(full_txt.stdout.contains("disabled by requirements.toml"));
    assert!(full_txt.stdout.contains("forbids approval_policy = \"never\""));
    assert!(full_txt.stdout.contains("memory.md is"));
}

fn fixture_cli(h: &Harness) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-automations"));
    command
        .env_clear()
        .env("HOME", &h.env.home)
        .env("CODEX_HOME", &h.env.codex_home)
        .env("RAGON_AUTOMATIONS_NODE", &h.env.machine)
        .env("RAGON_AUTOMATIONS_TZ", "UTC")
        .current_dir(&h.env.cwd);
    // Windows opens no socket for a process without it.
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
}

fn fixture_json(command: &mut std::process::Command) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn fixture_ca() -> rcgen::CertifiedIssuer<'static, rcgen::KeyPair> {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    rcgen::CertifiedIssuer::self_signed(params, rcgen::KeyPair::generate().unwrap()).unwrap()
}

fn primary_tls_fixture(
    ca: &rcgen::CertifiedIssuer<'_, rcgen::KeyPair>,
    san: String,
) -> (String, std::sync::mpsc::Receiver<Option<String>>) {
    use std::net::Ipv4Addr;

    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![san])
        .unwrap()
        .signed_by(&key, ca)
        .unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        key.serialize_der().try_into().unwrap(),
    )
    .unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    (url, serve_tls_once(listener, config))
}

/// Serves the first connection that sends a request; a handshake-only probe before it is let go.
fn serve_tls_once(
    listener: TcpListener,
    config: rustls::ServerConfig,
) -> std::sync::mpsc::Receiver<Option<String>> {
    use std::io::{BufRead, BufReader};
    use std::time::Duration;

    let (observed, request) = std::sync::mpsc::channel();
    let config = Arc::new(config);
    thread::spawn(move || loop {
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let connection = rustls::ServerConnection::new(config.clone()).unwrap();
        let mut tls = rustls::StreamOwned::new(connection, tcp);
        let mut headers = String::new();
        let mut reader = BufReader::new(&mut tls);
        loop {
            let start = headers.len();
            match reader.read_line(&mut headers) {
                Ok(n) if n > 0 && &headers[start..] == "\r\n" => break,
                Ok(n) if n > 0 && headers.len() < 4096 => {}
                // A finished handshake with nothing after it is the upgrade probe.
                Ok(0) if headers.is_empty() && !reader.get_ref().conn.is_handshaking() => break,
                Err(_) if headers.is_empty() && !reader.get_ref().conn.is_handshaking() => break,
                _ => {
                    observed.send(None).unwrap();
                    return;
                }
            }
        }
        if headers.is_empty() {
            continue;
        }
        let payload = r#"{"automations":[{"id":"tls-only-job","owner":"fixture-primary"}]}"#;
        write!(
            tls,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
        .unwrap();
        tls.conn.send_close_notify();
        tls.flush().unwrap();
        observed.send(Some(headers)).unwrap();
        return;
    });
    request
}

#[test]
fn cli_uses_only_the_pinned_ca_and_valid_primary_name() {
    use std::net::Ipv4Addr;
    use std::time::Duration;

    let h = Harness::new();
    let web = h.env.codex_home.join("web");
    std::fs::create_dir(&web).unwrap();
    let pin = web.join("primary-ca.pem");
    let ca = fixture_ca();
    let other_ca = fixture_ca();
    let mut cli = fixture_cli(&h);
    cli.args(["list", "--json"])
        .env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=synthetic-fixture");

    let no_pin_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    no_pin_listener.set_nonblocking(true).unwrap();
    cli.env(
        "RAGON_AUTOMATIONS_API_URL",
        format!("https://{}", no_pin_listener.local_addr().unwrap()),
    );
    assert_eq!(fixture_json(&mut cli)["automations"], json!([]));
    assert_eq!(
        no_pin_listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    std::fs::write(&pin, ca.pem()).unwrap();
    let (url, request) = primary_tls_fixture(&ca, Ipv4Addr::LOCALHOST.to_string());
    cli.env("RAGON_AUTOMATIONS_API_URL", &url);
    let list = fixture_json(&mut cli);
    assert_eq!(list["automations"][0]["id"], "tls-only-job");
    assert_eq!(list["automations"][0]["foreign"], true);
    let headers = request
        .recv_timeout(Duration::from_secs(6))
        .unwrap()
        .unwrap();
    assert!(headers.starts_with("GET /api/automations HTTP/1.1\r\n"));
    assert!(headers.contains(&format!("\r\nOrigin: {url}\r\n")));
    assert!(headers.contains("\r\nCookie: ragon_device=synthetic-fixture\r\n"));

    for (issuer, san) in [
        (&other_ca, Ipv4Addr::LOCALHOST.to_string()),
        (&ca, "other.invalid".to_string()),
    ] {
        let (url, request) = primary_tls_fixture(issuer, san);
        cli.env("RAGON_AUTOMATIONS_API_URL", url);
        assert_eq!(fixture_json(&mut cli)["automations"], json!([]));
        assert_eq!(request.recv_timeout(Duration::from_secs(6)).unwrap(), None);
    }
}

/// This machine's own private LAN address: a primary there is not a loopback one.
fn lan_ip() -> std::net::Ipv4Addr {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("10.255.255.255:9").unwrap();
    match socket.local_addr().unwrap().ip() {
        std::net::IpAddr::V4(ip) if ip.is_private() => ip,
        ip => panic!("this test needs a private LAN address, found {ip}"),
    }
}

/// The address of a primary that has just answered: its thread may still be closing the socket.
fn bind_again(addr: std::net::SocketAddr) -> TcpListener {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match TcpListener::bind(addr) {
            Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && std::time::Instant::now() < end => {
                thread::sleep(std::time::Duration::from_millis(10));
            }
            bound => return bound.unwrap(),
        }
    }
}

/// A plain HTTP primary on `listener` that records each request head it is sent.
fn plain_primary(listener: TcpListener) -> Arc<Mutex<Vec<String>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for mut tcp in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = tcp.read(&mut buf).unwrap_or(0);
            if !buf[..n].starts_with(b"GET ") {
                continue;
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).into_owned());
            let payload = r#"{"automations":[{"id":"plain-job","owner":"fixture-primary"}]}"#;
            let _ = write!(
                tcp,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
        }
    });
    seen
}

fn lan_tls_config(ca: &rcgen::CertifiedIssuer<'_, rcgen::KeyPair>) -> rustls::ServerConfig {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![lan_ip().to_string()])
        .unwrap()
        .signed_by(&key, ca)
        .unwrap();
    rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key.serialize_der().try_into().unwrap())
        .unwrap()
}

#[test]
fn an_existing_lan_http_primary_keeps_working_with_its_paired_cookie() {
    let h = Harness::new();
    let web = h.env.codex_home.join("web");
    std::fs::create_dir(&web).unwrap();
    let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = plain_primary(listener);
    // A join pin of another node must not cut off a primary that speaks plain HTTP.
    let node = h.env.codex_home.join("nodes/other-node");
    std::fs::create_dir_all(&node).unwrap();
    std::fs::write(node.join("ca.pem"), fixture_ca().pem()).unwrap();

    let mut cli = fixture_cli(&h);
    cli.args(["list", "--json"]).env("RAGON_AUTOMATIONS_API_URL", &url);
    std::fs::write(web.join("device-cookie"), "paired-on-disk\n").unwrap();
    assert_eq!(fixture_json(&mut cli)["automations"][0]["id"], "plain-job");
    cli.env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=paired-in-env");
    assert_eq!(fixture_json(&mut cli)["automations"][0]["id"], "plain-job");

    let seen = seen.lock().unwrap();
    assert!(seen[0].contains("\r\nCookie: ragon_device=paired-on-disk\r\n"));
    assert!(seen[1].contains("\r\nCookie: ragon_device=paired-in-env\r\n"));
}

#[test]
fn a_lan_http_primary_moves_to_pinned_https_and_never_back() {
    use std::time::Duration;

    for pin in ["nodes/primary-node/ca.pem", "nodes/primary-node/web-ca.pem", "web/primary-ca.pem"] {
        let h = Harness::new();
        let ca = fixture_ca();
        let pin = h.env.codex_home.join(pin);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, ca.pem()).unwrap();
        let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let request = serve_tls_once(listener, lan_tls_config(&ca));
        let mut cli = fixture_cli(&h);
        cli.args(["list", "--json"])
            .env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=synthetic-fixture")
            .env("RAGON_AUTOMATIONS_API_URL", format!("http://{addr}"));
        assert_eq!(fixture_json(&mut cli)["automations"][0]["id"], "tls-only-job");
        let headers = request.recv_timeout(Duration::from_secs(6)).unwrap().unwrap();
        assert!(headers.contains(&format!("\r\nOrigin: https://{addr}\r\n")));

        // The same address answering in plaintext now gets nothing: no cookie leaves.
        let seen = plain_primary(bind_again(addr));
        assert_eq!(fixture_json(&mut cli)["automations"], json!([]));
        assert!(seen.lock().unwrap().is_empty());
    }
}

#[test]
fn a_primary_reached_over_https_gets_no_plain_http_after_its_ca_is_lost() {
    for pin in ["web/primary-ca.pem", "nodes/primary-node/ca.pem", "nodes/primary-node/web-ca.pem"] {
        let h = Harness::new();
        let ca = fixture_ca();
        let pin = h.env.codex_home.join(pin);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, ca.pem()).unwrap();
        let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let _request = serve_tls_once(listener, lan_tls_config(&ca));
        let mut cli = fixture_cli(&h);
        cli.args(["list", "--json"])
            .env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=synthetic-fixture")
            .env("RAGON_AUTOMATIONS_API_URL", format!("http://{addr}"));
        assert_eq!(fixture_json(&mut cli)["automations"][0]["id"], "tls-only-job");

        std::fs::remove_file(&pin).unwrap();
        let seen = plain_primary(bind_again(addr));
        assert_eq!(fixture_json(&mut cli)["automations"], json!([]), "{}", pin.display());
        assert!(seen.lock().unwrap().is_empty(), "{}", pin.display());

        // A damaged record must not read as "never used HTTPS": emptied, then not readable at all.
        let records = h.env.codex_home.join("web/https-primaries");
        let files: Vec<_> = std::fs::read_dir(&records).unwrap().map(|file| file.unwrap().path()).collect();
        assert_eq!(files.len(), 1);
        std::fs::write(&files[0], "").unwrap();
        assert_eq!(fixture_json(&mut cli)["automations"], json!([]), "{}", pin.display());
        std::fs::remove_dir_all(&records).unwrap();
        std::fs::write(&records, "").unwrap();
        assert_eq!(fixture_json(&mut cli)["automations"], json!([]), "{}", pin.display());
        assert!(seen.lock().unwrap().is_empty(), "{}", pin.display());
    }
}

#[test]
fn a_primary_whose_https_cannot_be_recorded_is_not_asked() {
    let h = Harness::new();
    let ca = fixture_ca();
    let web = h.env.codex_home.join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("primary-ca.pem"), ca.pem()).unwrap();
    std::fs::write(web.join("https-primaries"), "").unwrap();
    let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let request = serve_tls_once(listener, lan_tls_config(&ca));
    let mut cli = fixture_cli(&h);
    cli.args(["list", "--json"])
        .env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=synthetic-fixture")
        .env("RAGON_AUTOMATIONS_API_URL", format!("http://{addr}"));
    assert_eq!(fixture_json(&mut cli)["automations"], json!([]));
    assert!(request.try_recv().is_err(), "no request, so no cookie, was sent");
}

#[test]
fn primaries_first_reached_over_https_at_the_same_time_are_all_remembered() {
    let h = Harness::new();
    let ca = fixture_ca();
    let pin = h.env.codex_home.join("web/primary-ca.pem");
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::write(&pin, ca.pem()).unwrap();
    let cli = |addr| {
        let mut cli = fixture_cli(&h);
        cli.args(["list", "--json"])
            .env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=synthetic-fixture")
            .env("RAGON_AUTOMATIONS_API_URL", format!("http://{addr}"));
        cli
    };
    let (addrs, _requests): (Vec<_>, Vec<_>) = (0..12)
        .map(|_| {
            let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
            (listener.local_addr().unwrap(), serve_tls_once(listener, lan_tls_config(&ca)))
        })
        .unzip();
    thread::scope(|scope| {
        for addr in &addrs {
            scope.spawn(|| assert_eq!(fixture_json(&mut cli(*addr))["automations"][0]["id"], "tls-only-job"));
        }
    });

    std::fs::remove_file(&pin).unwrap();
    for addr in addrs {
        let seen = plain_primary(bind_again(addr));
        assert_eq!(fixture_json(&mut cli(addr))["automations"], json!([]), "{addr}");
        assert!(seen.lock().unwrap().is_empty(), "{addr}");
    }
}

#[test]
fn an_https_primary_is_trusted_through_the_join_pin_alone() {
    let h = Harness::new();
    let ca = fixture_ca();
    let node = h.env.codex_home.join("nodes/primary-node");
    std::fs::create_dir_all(&node).unwrap();
    std::fs::write(node.join("ca.pem"), ca.pem()).unwrap();
    let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
    let url = format!("https://{}", listener.local_addr().unwrap());
    let _request = serve_tls_once(listener, lan_tls_config(&ca));
    let mut cli = fixture_cli(&h);
    cli.args(["list", "--json"])
        .env("RAGON_AUTOMATIONS_COOKIE", "ragon_device=synthetic-fixture")
        .env("RAGON_AUTOMATIONS_API_URL", url);
    assert_eq!(fixture_json(&mut cli)["automations"][0]["id"], "tls-only-job");
}

#[test]
fn automations_use_the_bound_primary_and_explain_missing_web_pairing() {
    let mut h = Harness::new();
    let ca = fixture_ca();
    let pin = h.env.codex_home.join("nodes/primary-node");
    std::fs::create_dir_all(&pin).unwrap();
    std::fs::write(pin.join("ca.pem"), ca.pem()).unwrap();
    bind_to(&h.env.codex_home, "primary-node", &ca);

    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let node = ragon_node_locator::Node {
        node: "primary-node".into(),
        address: listener.local_addr().unwrap().ip().to_string(),
        web_port: Some(listener.local_addr().unwrap().port()),
        ..Default::default()
    };
    let node_file = h.env.codex_home.join(ragon_node_locator::NODE_FILE);
    std::fs::write(&node_file, node.render()).unwrap();

    let list = h.run(&["list", "--json"]);
    assert_eq!(list.exit_code, 0, "{}", list.stderr);
    assert_eq!(serde_json::from_str::<Value>(&list.stdout).unwrap()["automations"], json!([]));
    assert!(list.stderr.contains("RAGON_AUTOMATIONS_COOKIE"), "{}", list.stderr);
    let add = h.run(&[
        "add", "--node", "primary-node", "--id", "check", "--name", "Check",
        "--rrule", "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "--cwd", ".", "--prompt", "check",
    ]);
    assert_eq!(add.exit_code, 1, "{}", add.stdout);
    assert!(add.stderr.contains("RAGON_AUTOMATIONS_COOKIE"), "{}", add.stderr);

    h.env.api_cookie = Some("ragon_device=synthetic-fixture".into());
    let wrong = ragon_node_locator::Node { node: "other-node".into(), ..node.clone() };
    std::fs::write(&node_file, wrong.render()).unwrap();
    let refused = h.run(&["list", "--json"]);
    assert!(refused.stderr.contains("ragon login --primary"), "{}", refused.stderr);
    std::fs::write(&node_file, node.render()).unwrap();

    let config = tls_config_of(
        &ca,
        "ragon-primary",
        vec![node.address, "primary-node.node.ragon.internal".into()],
    );
    let request = serve_tls_once(listener, config);
    let list = h.run(&["list", "--json"]);
    assert_eq!(list.exit_code, 0, "{}", list.stderr);
    assert_eq!(serde_json::from_str::<Value>(&list.stdout).unwrap()["automations"][0]["id"], "tls-only-job");
    let headers = request.recv_timeout(std::time::Duration::from_secs(2)).unwrap().unwrap();
    assert!(headers.starts_with("GET /api/automations "));
    assert!(headers.contains("Cookie: ragon_device=synthetic-fixture"));
}

/// The TLS of the machine `node` of a cluster that is or was its primary, at this machine's address.
fn cluster_tls_config(ca: &rcgen::CertifiedIssuer<'_, rcgen::KeyPair>, node: &str) -> rustls::ServerConfig {
    tls_config_of(ca, "ragon-primary", vec![lan_ip().to_string(), format!("{node}.node.ragon.internal")])
}

/// The TLS of a machine with a certificate of that organization.
fn tls_config_of(ca: &rcgen::CertifiedIssuer<'_, rcgen::KeyPair>, organization: &str, names: Vec<String>) -> rustls::ServerConfig {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(names).unwrap();
    params.distinguished_name.push(rcgen::DnType::OrganizationName, organization);
    let cert = params.signed_by(&key, ca).unwrap();
    rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key.serialize_der().try_into().unwrap())
        .unwrap()
}

/// The record of the one primary this home is bound to, and its authority.
fn bind_to(home: &Path, primary: &str, ca: &rcgen::CertifiedIssuer<'_, rcgen::KeyPair>) {
    use sha2::Digest;
    let authority: String = sha2::Sha256::digest(ca.der()).iter().map(|byte| format!("{byte:02x}")).collect();
    let record = json!({"primary_id": primary, "primary_name": primary, "authority_sha256": authority, "kind": null});
    std::fs::write(home.join("primary.json"), record.to_string()).unwrap();
}

/// A home bound to one primary asks no other one it once joined, neither over HTTPS nor over the plain HTTP that the
/// address is configured with; without a record the join alone counts.
#[test]
fn a_joined_node_that_is_not_the_bound_primary_gets_no_cookie() {
    for case in ["no record", "bound", "another primary", "another authority", "damaged"] {
        for scheme in ["https", "http"] {
            let h = Harness::new();
            let ca = fixture_ca();
            let pin = h.env.codex_home.join("nodes/first-node");
            std::fs::create_dir_all(&pin).unwrap();
            std::fs::write(pin.join("ca.pem"), ca.pem()).unwrap();
            // An older file names nobody, whatever it says.
            std::fs::write(h.env.codex_home.join("auth.json"), r#"{"version":2,"active":"third-node","entries":{}}"#).unwrap();
            match case {
                "bound" => bind_to(&h.env.codex_home, "first-node", &ca),
                "another primary" => bind_to(&h.env.codex_home, "second-node", &fixture_ca()),
                "another authority" => bind_to(&h.env.codex_home, "first-node", &fixture_ca()),
                "damaged" => std::fs::write(h.env.codex_home.join("primary.json"), "{").unwrap(),
                _ => {}
            }
            let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
            let mut env = h.env.clone();
            env.primary_api_url = Some(format!("{scheme}://{}", listener.local_addr().unwrap()));
            env.api_cookie = Some("ragon_device=synthetic-fixture".into());
            let _request = serve_tls_once(listener, cluster_tls_config(&ca, "first-node"));
            let reply = ApiClient::primary(&env).and_then(|client| client.unwrap().request("GET", "/api/automations", None));
            assert_eq!(reply.is_ok(), matches!(case, "no record" | "bound"), "{case}, {scheme}: {reply:?}");
        }
    }
}

/// A primary that answers plain HTTP only is not the bound one, which has an authority: it gets nothing.
#[test]
fn a_bound_home_sends_nothing_over_plain_http_on_the_network() {
    for damaged in [false, true] {
        let h = Harness::new();
        bind_to(&h.env.codex_home, "first-node", &fixture_ca());
        if damaged {
            std::fs::write(h.env.codex_home.join("primary.json"), "{").unwrap();
        }
        let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
        let mut env = h.env.clone();
        env.primary_api_url = Some(format!("http://{}", listener.local_addr().unwrap()));
        env.api_cookie = Some("ragon_device=synthetic-fixture".into());
        let seen = plain_primary(listener);
        let reply = ApiClient::primary(&env).and_then(|client| client.unwrap().request("GET", "/api/automations", None));
        assert!(reply.is_err(), "{reply:?}");
        assert!(seen.lock().unwrap().iter().all(|request| !request.contains("synthetic-fixture")));
    }
}

/// Over loopback the cookie of the bound primary is not sent in plain HTTP either: `ragon web` of this home
/// is asked with a sign-in of its own, and a server that does not take one learns nothing. Without a record
/// the cookie goes as before.
#[test]
fn a_bound_home_signs_in_to_its_own_web_instead_of_sending_the_cookie() {
    for case in ["no record", "bound", "damaged"] {
        for from in ["disk", "environment"] {
            let h = Harness::new();
            let web = h.env.codex_home.join("web");
            std::fs::create_dir_all(&web).unwrap();
            match case {
                "bound" => bind_to(&h.env.codex_home, "first-node", &fixture_ca()),
                "damaged" => std::fs::write(h.env.codex_home.join("primary.json"), "{").unwrap(),
                _ => {}
            }
            let mut env = h.env.clone();
            if from == "disk" {
                std::fs::write(web.join("device-cookie"), "synthetic-fixture\n").unwrap();
            } else {
                env.api_cookie = Some("ragon_device=synthetic-fixture".into());
            }
            let ask = |env: &Environment, port: u16| {
                let primary = Environment { primary_api_url: Some(format!("http://127.0.0.1:{port}")), ..env.clone() };
                let local = Environment { local_web_port: port, ..env.clone() };
                [ApiClient::primary(&primary).unwrap().unwrap(), ApiClient::local_web(&local).unwrap()]
                    .map(|mut client| client.request("GET", "/api/automations", None))
            };

            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let seen = plain_primary(listener);
            let replies = ask(&env, port);
            let told = seen.lock().unwrap().iter().filter(|request| request.contains("synthetic-fixture")).count();
            assert_eq!(told, if case == "no record" { 2 } else { 0 }, "{case}, {from}: {replies:?}");
            assert_eq!(replies.iter().filter(|reply| reply.is_ok()).count(), told, "{case}, {from}: {replies:?}");
            if case == "no record" {
                continue;
            }

            let (port, calls) = spawn_http_fixture("ragon_session=own-fixture", |_, _, _| ApiResponse { status: 200, body: json!({"automations": []}) });
            for reply in ask(&env, port) {
                assert_eq!(reply.unwrap().status, 200, "{case}, {from}");
            }
            assert_eq!(calls.lock().unwrap().len(), 2);
        }
    }
}

/// Tracker #2507: a certificate that no cluster signed passes under the authority a person wrote down for
/// it, whatever organization it is of. With a record the file counts only for the authority the record names.
#[test]
fn an_authority_written_down_counts_beside_a_record_only_when_it_is_that_one() {
    for case in ["no record", "bound to it", "bound to its machine", "bound to another", "damaged"] {
        for scheme in ["https", "http"] {
            let h = Harness::new();
            let home = &h.env.codex_home;
            let ca = fixture_ca();
            std::fs::create_dir_all(home.join("web")).unwrap();
            std::fs::write(home.join("web/primary-ca.pem"), ca.pem()).unwrap();
            match case {
                "bound to it" => bind_to(home, "primary-node", &ca),
                "bound to its machine" => {
                    use sha2::Digest;
                    bind_to(home, "primary-node", &fixture_ca());
                    let file = home.join("primary.json");
                    let mut record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                    let machine: String = sha2::Sha256::digest(ca.der()).iter().map(|byte| format!("{byte:02x}")).collect();
                    record["machine_sha256"] = json!(machine);
                    std::fs::write(file, record.to_string()).unwrap();
                }
                "bound to another" => bind_to(home, "primary-node", &fixture_ca()),
                "damaged" => std::fs::write(home.join("primary.json"), "{").unwrap(),
                _ => {}
            }
            let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
            let mut env = h.env.clone();
            env.primary_api_url = Some(format!("{scheme}://{}", listener.local_addr().unwrap()));
            env.api_cookie = Some("ragon_device=synthetic-fixture".into());
            // What the primary itself shows names it; the other is of a machine of the person's own.
            let shown = if case.starts_with("bound to it") {
                cluster_tls_config(&ca, "primary-node")
            } else {
                tls_config_of(&ca, "Example", vec![lan_ip().to_string()])
            };
            let _request = serve_tls_once(listener, shown);
            let reply = ApiClient::primary(&env).and_then(|client| client.unwrap().request("GET", "/api/automations", None));
            assert_eq!(reply.is_ok(), matches!(case, "no record" | "bound to it" | "bound to its machine"), "{case}, {scheme}: {reply:?}");
        }
    }
}

/// Tracker #2507: a former primary still has a certificate with the cluster's names. It gets no cookie,
/// neither over HTTPS nor over the plain HTTP that the address is configured with.
#[test]
fn a_former_primary_of_the_cluster_gets_no_cookie() {
    let mut passed = Vec::new();
    // Who is asked for: the one node joined, the one signed in to of two of its cluster, and that one
    // again under the authority written down for the primary.
    for case in ["joined", "signed in", "written down"] {
        for scheme in ["https", "http"] {
            let h = Harness::new();
            let ca = fixture_ca();
            let nodes = h.env.codex_home.join("nodes");
            for node in ["primary-node", "former-node"].iter().take(if case == "joined" { 1 } else { 2 }) {
                std::fs::create_dir_all(nodes.join(node)).unwrap();
                std::fs::write(nodes.join(node).join("ca.pem"), ca.pem()).unwrap();
            }
            if case != "joined" {
                bind_to(&h.env.codex_home, "primary-node", &ca);
            }
            if case == "written down" {
                std::fs::create_dir_all(h.env.codex_home.join("web")).unwrap();
                std::fs::write(h.env.codex_home.join("web/primary-ca.pem"), ca.pem()).unwrap();
            }
            for node in ["primary-node", "former-node"] {
                let _ = std::fs::remove_dir_all(h.env.codex_home.join("web/https-primaries"));
                let listener = TcpListener::bind((lan_ip(), 0)).unwrap();
                let addr = listener.local_addr().unwrap();
                let _request = serve_tls_once(listener, cluster_tls_config(&ca, node));
                let mut env = h.env.clone();
                env.primary_api_url = Some(format!("{scheme}://{addr}"));
                env.api_cookie = Some("ragon_device=synthetic-fixture".into());
                let asked = ApiClient::primary(&env).and_then(|client| client.unwrap().request("GET", "/api/automations", None));
                match asked {
                    Ok(reply) if node == "primary-node" => assert_eq!(reply.body["automations"][0]["id"], "tls-only-job"),
                    Ok(_) => passed.push(format!("{case}, {scheme}")),
                    // Refused for who it is, and so not asked in plain HTTP either.
                    Err(error) => assert!(node == "former-node" && error.contains("its certificate does not name node primary-node"), "{case}, {scheme}, {node}: {error}"),
                }
            }
        }
    }
    assert!(passed.is_empty(), "a former primary passed for:\n{}", passed.join("\n"));
}

#[test]
fn cli_run_uses_the_port_in_local_server_json() {
    let h = Harness::with_windows_scheduler();
    let id = "local-job";
    // Seed the store without asking the installed node's service. This test exercises
    // the real CLI's run request against the local web server fixture.
    let created = h.run(&[
        "add",
        "--id",
        id,
        "--name",
        "Local job",
        "--rrule",
        "FREQ=DAILY",
        "--cwd",
        ".",
        "--prompt",
        "fixture only",
    ]);
    assert_eq!(created.exit_code, 0, "{}", created.stderr);
    let (port, calls) = spawn_http_fixture("ragon_session=local-fixture", |_, _, _| ApiResponse {
        status: 202,
        body: json!({"accepted": true, "run_id": "run-from-server-json"}),
    });
    let web = h.env.codex_home.join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("server.json"), json!({"port": port}).to_string()).unwrap();

    let result = fixture_json(
        fixture_cli(&h)
            .args(["run", id, "--json"])
            .env("RAGON_AUTOMATIONS_COOKIE", "ragon_session=local-fixture"),
    );
    assert_eq!(result["run_id"], "run-from-server-json");
    assert_eq!(
        *calls.lock().unwrap(),
        [("POST".into(), format!("/api/automations/{id}/run"))]
    );
}

#[test]
fn a_node_of_a_primary_takes_no_new_automation() {
    let h = Harness::with_windows_scheduler();
    let config = h.env.home.join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    let add = |name: &str| h.run(&["add", "--name", name, "--rrule", "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "--cwd", ".", "--prompt", "Check."]);

    // The user's own computer keeps its automations.
    let kept = add("Own computer");
    assert_eq!(kept.exit_code, 0, "stderr: {}", kept.stderr);

    std::fs::write(config.join("node-advertise.json"), "{\"primary\":\"primary-id\"}").unwrap();
    let refused = add("On a node");
    assert_eq!(refused.exit_code, 1);
    assert!(refused.stderr.contains("run on the primary, primary-id,"), "stderr: {}", refused.stderr);
    let listed = h.run(&["list"]).stdout;
    assert!(listed.contains("Own computer") && !listed.contains("On a node"), "{listed}");
}

#[test]
fn doctor_names_a_requirements_file_it_cannot_read() {
    let h = Harness::new();
    std::fs::write(h.env.codex_home.join("requirements.toml"), "[features\n").unwrap();
    let out = h.run(&["doctor", "--json"]);
    let json: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(json["automations_enabled"], false, "{json}");
    assert!(json["issues"].as_array().unwrap().iter().any(|issue| issue.as_str().unwrap().contains("could not be read")), "{json}");
    // What such a file may forbid counts as forbidden, in the report and on the screen.
    assert_eq!(json["approval_never_allowed"], false, "{json}");
    let text = h.run(&["doctor"]).stdout;
    assert!(text.contains("Approvals: requirements.toml forbids approval_policy"), "{text}");
}

/// Bug #3727: what the doctor shows comes from one read of each file. Neither content here allows
/// anything, so whenever the file is replaced, no report may show a permission or go without a reason.
#[cfg(unix)]
#[test]
fn doctor_shows_no_permission_while_its_requirements_file_is_replaced() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let h = Harness::new();
    let file = h.env.codex_home.join("requirements.toml");
    let contents = ["[features]\nin_app_local_automation = false\n", "[features\n"];
    // The policies on their own: they must be denied with either content too.
    let contents = contents.map(|text| format!("allowed_approval_policies = [\"on-request\"]\n{text}"));
    std::fs::write(&file, &contents[0]).unwrap();
    let stop = AtomicBool::new(false);
    let wrong = std::thread::scope(|scope| {
        scope.spawn(|| {
            let next = file.with_extension("next");
            for text in contents.iter().cycle() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::fs::write(&next, text).unwrap();
                std::fs::rename(&next, &file).unwrap();
            }
        });
        let wrong = (0..5_000).find_map(|_| {
            let out = h.run(&["doctor", "--json"]);
            let json: Value = serde_json::from_str(&out.stdout).ok()?;
            let named = json["issues"][0].as_str().is_some_and(|issue| issue.contains("requirements.toml"));
            (json["automations_enabled"] != false || json["approval_never_allowed"] != false || !named).then_some(json)
        });
        stop.store(true, Ordering::Relaxed);
        wrong
    });
    assert!(wrong.is_none(), "{wrong:?}");
}

/// Bug #3727: every requirements file that cannot be read is named, not only the first.
#[test]
fn doctor_names_each_requirements_file_it_cannot_read() {
    let h = Harness::new();
    let files = [h.env.system_requirements_path.clone().unwrap(), h.env.codex_home.join("requirements.toml")];
    for file in &files {
        std::fs::write(file, "[features\n").unwrap();
    }
    let out = h.run(&["doctor", "--json"]);
    let json: Value = serde_json::from_str(&out.stdout).unwrap();
    for file in &files {
        let named = format!("{} could not be read", file.display());
        assert!(json["issues"].as_array().unwrap().iter().any(|issue| issue.as_str().unwrap().contains(&named)), "{named}: {json}");
    }
}

#[test]
fn import_ignores_only_exact_trashed_automation_id() {
    let mut h = Harness::with_windows_scheduler();
    let upstream = h.env.upstream_codex_home.join("automations");
    let offer = |id: &str| {
        let dir = upstream.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let toml = UPSTREAM_FIXTURE.replace("id = \"nightly-dependency-audit\"", &format!("id = \"{id}\""));
        std::fs::write(dir.join("automation.toml"), toml).unwrap();
    };
    let trash = h.store().trash_dir();
    let trashed = |name: &str, marker: bool| {
        std::fs::create_dir_all(trash.join(name)).unwrap();
        if marker {
            std::fs::write(trash.join(name).join(".trashed_at"), "1785000000000").unwrap();
        }
    };

    // Deleted by the command itself, then others under the names a collision or an older
    // version leaves. None of them is one of the automations offered below.
    offer("daily-check-2");
    assert_eq!(h.run(&["import", "--json"]).exit_code, 0);
    assert_eq!(h.run(&["rm", "daily-check-2"]).exit_code, 0);
    std::fs::remove_dir_all(upstream.join("daily-check-2")).unwrap();
    trashed("weekly-7-1785000000000-0a1b2c", true);
    trashed("monthly-7-1785000000000", false);
    // Deleted itself, in each of those forms: these stay away.
    trashed("plain-1785000000000", true);
    trashed("nonced-1785000000000-012345", true);
    trashed("unmarked-1785000000000", false);
    trashed("unmarked-nonced-1785000000000-abcdef", false);

    for id in ["daily-check", "weekly", "monthly", "plain", "nonced", "unmarked", "unmarked-nonced"] {
        offer(id);
    }
    let out = h.run(&["import", "--json"]);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    let parsed: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(parsed["imported"], json!(["daily-check", "monthly", "weekly"]));
    assert_eq!(parsed["status"], "PAUSED");
}

/// Ends the program when the test ends, passed or not.
struct Stopped(std::process::Child);

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn run_admits_manual_run_against_standalone_serve_without_ragon_web() {
    use std::time::{Duration, Instant};

    fn wait_for(what: &str, ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !ready() {
            assert!(Instant::now() < deadline, "{what}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    let mut h = Harness::with_windows_scheduler();
    let project = h._tmp.path().join("gone");
    std::fs::create_dir(&project).unwrap();
    let added = h.run(&[
        "add", "--id", "local-job", "--name", "Local job", "--rrule", "FREQ=YEARLY", "--cwd",
        project.to_str().unwrap(), "--prompt", "fixture only",
    ]);
    assert_eq!(added.exit_code, 0, "{}", added.stderr);
    drop(h.scheduler_lock.take());
    // The scheduler records the run as skipped at once: no model server and no runner are needed.
    std::fs::remove_dir(&project).unwrap();
    let requests = h.env.codex_home.join("ragon-automations/.requests");
    let waiting = || std::fs::read_dir(&requests).map_or(0, Iterator::count);

    // Nothing listens on port 1. Without a scheduler the run is refused and nothing stays behind.
    let run = || fixture_cli(&h).env("RAGON_WEB_PORT", "1").args(["run", "local-job", "--json"]).output().unwrap();
    assert_eq!(run().status.code(), Some(1));
    assert_eq!(waiting(), 0);

    let said = h._tmp.path().join("serve.log");
    let _serve = Stopped(
        fixture_cli(&h)
            .arg("serve")
            .stdout(std::process::Stdio::null())
            .stderr(std::fs::File::create(&said).unwrap())
            .spawn()
            .unwrap(),
    );
    wait_for("the scheduler did not tick", || h.store().scheduler_state_path().exists());

    let asked = run();
    assert!(asked.status.success(), "{}", String::from_utf8_lossy(&asked.stderr));
    let receipt: Value = serde_json::from_slice(&asked.stdout).unwrap();
    assert_eq!(receipt["accepted"], true);
    let run_id = receipt["run_id"].as_str().unwrap();

    wait_for("the scheduler did not take the run", || h.store().load_run("local-job", run_id).is_ok());
    wait_for("the request stays behind", || waiting() == 0);
    assert_eq!(h.store().list_runs(Some("local-job"), None).unwrap().len(), 1);
    // The line comes after the tick that removed the request.
    wait_for("the scheduler did not say that it took the run", || {
        std::fs::read_to_string(&said).unwrap().contains(run_id)
    });
}

#[test]
fn the_command_line_manages_an_automation_from_before_the_first_identity() {
    let mut h = Harness::with_windows_scheduler();
    h.env.machine = "local".into();
    let added = h.run(&[
        "add", "--id", "local-job", "--name", "Local job", "--rrule", "FREQ=YEARLY", "--cwd", ".", "--prompt", "fixture only",
    ]);
    assert_eq!(added.exit_code, 0, "{}", added.stderr);

    drop(h.scheduler_lock.take());
    // Its settings cannot be read at the first start with the identity, and can at the next one.
    std::fs::create_dir_all(h.env.home.join(".config/dreamference")).unwrap();
    std::fs::write(h.env.home.join(".config/dreamference/node-id"), "box-a\n").unwrap();
    let sidecar = h.store().sidecar_toml_path("local-job");
    let settings = std::fs::read_to_string(&sidecar).unwrap();
    let start = |text: &str| {
        std::fs::write(&sidecar, text).unwrap();
        drop(ragon_automations_sched::serve::prepare_on(
            "linux",
            h.env.codex_home.clone(),
            h.env.home.clone(),
            std::sync::Arc::new(|| false),
        ));
    };
    start("node = ");
    // The child of another case holds the first start's lock from its fork to its exec, and a start
    // that does not get the lock takes nothing over: the next one does.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    start(&settings);
    while std::fs::read_to_string(&sidecar).unwrap() == settings && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
        start(&settings);
    }

    h.env.machine = ragon_automations_sched::host::machine_name(&h.env.home);
    let paused = h.run(&["pause", "local-job"]);
    assert_eq!(paused.exit_code, 0, "{}", paused.stderr);
}

/// A harness with one automation, `local-job`, ready for the test to start its own scheduler.
fn with_local_job() -> Harness {
    let mut h = Harness::with_windows_scheduler();
    let added = h.run(&[
        "add", "--id", "local-job", "--name", "Local job", "--rrule", "FREQ=YEARLY", "--cwd", ".", "--prompt", "fixture only",
    ]);
    assert_eq!(added.exit_code, 0, "{}", added.stderr);
    drop(h.scheduler_lock.take());
    h
}

/// A scheduler of the harness's store in this process, after its first tick. It goes on only while the
/// runtime is driven.
fn live_scheduler(h: &Harness, machine: ragon_automations_sched::host::HostMachine) -> tokio::runtime::Runtime {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let settings = ragon_automations_sched::Settings::new(h.env.machine.clone(), "UTC");
        ragon_automations_sched::serve::spawn(h.env.codex_home.clone(), settings, machine);
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !h.store().scheduler_state_path().exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the scheduler did not tick");
    });
    runtime
}

fn plain_machine(h: &Harness) -> ragon_automations_sched::host::HostMachine {
    ragon_automations_sched::host::HostMachine::new(&h.env.home, &h.env.codex_home)
}

/// `run local-job` is refused and leaves no request behind.
fn refused_run(h: &Harness) -> String {
    let refused = h.run(&["run", "local-job"]);
    assert_eq!(refused.exit_code, 1, "{}", refused.stdout);
    let requests = h.env.codex_home.join("ragon-automations/.requests");
    assert_eq!(std::fs::read_dir(requests).map_or(0, Iterator::count), 0, "a request stays behind");
    refused.stderr
}

#[test]
fn run_takes_only_a_running_loop_for_a_scheduler() {
    let h = with_local_job();
    let lock = h.env.codex_home.join("ragon-automations/.scheduler.lock");
    // Another `run` that looks at this moment, or a web server that is only being prepared.
    let held = ragon_automations_sched::host::acquire_instance_lock(&lock).expect("no scheduler runs");
    refused_run(&h);
    drop(held);
    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    refused_run(&h);
}

#[test]
fn run_leaves_no_request_while_automations_are_turned_off() {
    let off = "[features]\nin_app_local_automation = false\n";
    for in_system_file in [false, true] {
        let h = with_local_job();
        let system = h.env.system_requirements_path.clone().unwrap();
        let path = if in_system_file { system.clone() } else { h.env.codex_home.join("requirements.toml") };
        std::fs::write(&path, off).unwrap();
        let _scheduler = live_scheduler(&h, plain_machine(&h).with_requirements_paths(vec![system]));
        let said = refused_run(&h);
        assert!(said.contains("turned off") && said.contains("requirements.toml"), "{said}");
    }
}

/// A web server whose queue of connections is full is there, although no connection to it succeeds.
#[cfg(target_os = "linux")]
#[test]
fn run_leaves_no_request_when_the_web_server_does_not_answer() {
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    let mut h = with_local_job();
    let _scheduler = live_scheduler(&h, plain_machine(&h));
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    // SAFETY: `listen` on a listening descriptor that this test owns only changes its queue's length.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let mut waiting = Vec::new();
    while let Ok(stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        waiting.push(stream);
        assert!(waiting.len() < 16, "the queue does not fill");
    }
    h.env.local_web_port = addr.port();
    refused_run(&h);
}

/// From the command line to the runner, with a web server that ran here once and is gone.
#[cfg(unix)]
#[test]
fn a_run_left_for_the_scheduler_starts_the_runner_once() {
    use std::time::Duration;

    let h = with_local_job();
    std::fs::create_dir_all(h.env.codex_home.join("web")).unwrap();
    let model = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!("http://{}", model.local_addr().unwrap());
    thread::spawn(move || {
        for mut socket in model.incoming().flatten() {
            let mut first = String::new();
            let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(&socket), &mut first);
            let body = if first.starts_with("GET /health ") { "ok" } else { "ragon:sessions{model_name=\"fixture\"} 4.000000\n" };
            let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let started = h._tmp.path().join("started");
    // The scheduler appends the run id to the runner's arguments: `$1` here.
    let script = format!("echo \"$1\" >> '{}'", started.display());
    let machine = plain_machine(&h)
        .with_model_host(Some(ragon_automations_sched::host::ModelHost { url, saved: false }))
        .with_runner(vec!["/bin/sh".into(), "-c".into(), script.into(), "runner".into()])
        .with_search_path("");
    let scheduler = live_scheduler(&h, machine);

    let asked = h.run(&["run", "local-job", "--json"]);
    assert_eq!(asked.exit_code, 0, "{}", asked.stderr);
    let receipt: Value = serde_json::from_str(&asked.stdout).unwrap();
    let run_id = receipt["run_id"].as_str().unwrap();
    // Two rounds of the loop after the start: a second start would be seen.
    let rounds = Duration::from_millis(ragon_automations_sched::engine::MAX_SLEEP_MS.unsigned_abs()) * 2;
    scheduler.block_on(async {
        tokio::time::timeout(Duration::from_secs(40), async {
            while !started.exists() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the runner did not start");
        tokio::time::sleep(rounds).await;
    });
    assert_eq!(std::fs::read_to_string(&started).unwrap().lines().collect::<Vec<_>>(), [run_id]);
}

// Bug #2661: on Windows only the elevated sandbox admits a scheduler; while none runs, nothing is saved.
#[test]
fn on_windows_add_and_resume_say_that_nothing_runs_until_a_scheduler_runs() {
    let mut h = Harness::new();
    h.env.editor = replacing_editor(&[("status = \"PAUSED\"", "status = \"ACTIVE\"")]);
    let store = h.store();
    let run = |system: &str, args: &[&str]| {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        ragon_automations_cli::run_with_env_on(system, &owned, &h.env)
    };
    let add = |id: &'static str| ["add", "--id", id, "--name", "n", "--rrule", "RRULE:FREQ=HOURLY;INTERVAL=1", "--cwd", ".", "--prompt", "Check."];
    let paused = |id: &str| store.load(id).unwrap().file.unwrap().status == ragon_automations::AutomationStatus::Paused;
    // Linux and macOS save as before.
    assert_eq!(run("linux", &add("nightly")).exit_code, 0);
    assert_eq!(run("linux", &["pause", "nightly"]).exit_code, 0);
    for args in [&add("new")[..], &["resume", "nightly"], &["edit", "nightly"]] {
        let answer = run("windows", args);
        assert_eq!(answer.exit_code, 1, "{}: {}", args[0], answer.stdout);
        assert!(answer.stderr.contains("Nothing on this PC runs scheduled automations now"), "{}: {}", args[0], answer.stderr);
    }
    assert!(store.load("new").is_err() && paused("nightly"), "nothing was saved");
    let lock = store.sidecars_root().join(".scheduler.lock");
    let scheduler = ragon_automations_sched::host::acquire_instance_lock(&lock).expect("no other scheduler");
    for args in [&add("new")[..], &["resume", "nightly"], &["pause", "nightly"], &["edit", "nightly"]] {
        let answer = run("windows", args);
        assert_eq!(answer.exit_code, 0, "{}: {}", args[0], answer.stderr);
    }
    assert!(!paused("nightly"));
    drop(scheduler);
}

// Bug #2661: an import saves automations too.
#[test]
fn on_windows_nothing_is_imported_while_no_scheduler_runs() {
    let h = Harness::new();
    let from = h.env.cwd.join("upstream/automations/nightly-dependency-audit");
    std::fs::create_dir_all(&from).unwrap();
    std::fs::write(from.join("automation.toml"), UPSTREAM_FIXTURE).unwrap();
    let args: Vec<String> = ["import", "--from", "upstream"].iter().map(|s| (*s).to_string()).collect();
    let answer = ragon_automations_cli::run_with_env_on("windows", &args, &h.env);
    assert_eq!(answer.exit_code, 1, "{}", answer.stdout);
    assert!(answer.stderr.contains("Nothing on this PC runs scheduled automations now"), "{}", answer.stderr);
    assert!(h.store().load("nightly-dependency-audit").is_err());
    let _scheduler = ragon_automations_sched::host::acquire_instance_lock(&h.store().sidecars_root().join(".scheduler.lock")).expect("no other scheduler");
    let answer = ragon_automations_cli::run_with_env_on("windows", &args, &h.env);
    assert_eq!(answer.exit_code, 0, "{}", answer.stderr);
    assert!(h.store().load("nightly-dependency-audit").is_ok());
}
