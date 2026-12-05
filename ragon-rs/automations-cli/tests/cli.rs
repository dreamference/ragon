use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use chrono::{TimeZone, Utc};
use ragon_automations::{
    AutomationStore, MEMORY_WARN_BYTES, NightRole, RunMode, RunState, SchedulerState, Sidecar,
    SidecarKind,
};
use ragon_automations_cli::{Environment, Output, run_with_env};
use ragon_automations_sched::Api;
use ragon_automations_sched::engine::Control;
use serde_json::{Value, json};
use tempfile::TempDir;

const UPSTREAM_FIXTURE: &str = include_str!("../../vectors/automations/automation.toml");

struct Harness {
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
            editor: vec!["true".to_string()],
            primary_api_url: None,
            local_web_port: 1, // closed port unless a test starts a listener
            api_cookie: None,
            runner_argv: None,
            system_requirements_path: Some(home.join("etc-requirements.toml")),
            airgapped: false,
        };
        Self { _tmp: tmp, env, repo_b }
    }

    fn store(&self) -> AutomationStore {
        AutomationStore::new(&self.env.codex_home)
    }

    fn run(&self, args: &[&str]) -> Output {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        run_with_env(&owned, &self.env)
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let path = self._tmp.path().join(name);
        std::fs::write(&path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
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
    let mut h = Harness::new();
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
    std::fs::write(&toml_path, UPSTREAM_FIXTURE).unwrap();

    // Step 1 (§6.3): edit `name` through `$EDITOR` (`ragon automations edit`).
    let editor_script = h.write_script(
        "edit-name.sh",
        "#!/bin/sh\nsed 's/name = \"Nightly dependency audit\"/name = \"Morning dependency audit\"/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    h.env.editor = vec![editor_script.to_string_lossy().into_owned()];
    h.env.now_ms = 1_796_111_222_333;

    let edit_out = h.run(&["edit", id]);
    assert_eq!(edit_out.exit_code, 0, "stderr: {}", edit_out.stderr);

    let after_name = std::fs::read_to_string(&toml_path).unwrap();
    let expected_after_name = UPSTREAM_FIXTURE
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
    let edit_local = h.write_script(
        "edit-local.sh",
        "#!/bin/sh\nsed 's/execution_environment = \"worktree\"/execution_environment = \"local\"/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    h.env.editor = vec![edit_local.to_string_lossy().into_owned()];
    h.env.now_ms = 1_796_333_444_555;
    assert_eq!(h.run(&["edit", id]).exit_code, 0);
    assert_eq!(h.store().load(id).unwrap().sidecar.run_in, Some(RunMode::Local));
}

#[test]
fn reported_upstream_bugs_stay_fixed_and_failed_edits_leave_disk_untouched() {
    let mut h = Harness::new();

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
    let edit_prompt = h.write_script(
        "edit-prompt.sh",
        "#!/bin/sh\nsed -e 's/initial prompt v1/updated prompt v2/' -e 's/execution_environment = \"worktree\"/execution_environment = \"local\"/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    h.env.editor = vec![edit_prompt.to_string_lossy().into_owned()];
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
    let fail_editor = h.write_script("fail-edit.sh", "#!/bin/sh\necho 'corrupt' > \"$1\"\nexit 1\n");
    h.env.editor = vec![fail_editor.to_string_lossy().into_owned()];
    assert_eq!(h.run(&["edit", "probe-bugs"]).exit_code, 1);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );

    // Invalid RRULE written in editor leaves disk untouched.
    let bad_rrule_editor = h.write_script(
        "bad-rrule.sh",
        "#!/bin/sh\nsed 's/FREQ=DAILY;BYHOUR=8;BYMINUTE=30/FREQ=WEEKLY;BYDAY=MON/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    h.env.editor = vec![bad_rrule_editor.to_string_lossy().into_owned()];
    assert_eq!(h.run(&["edit", "probe-bugs"]).exit_code, 1);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );

    // Mutating `id` in editor is refused and leaves disk untouched.
    let rename_id_editor = h.write_script(
        "rename-id.sh",
        "#!/bin/sh\nsed 's/id = \"probe-bugs\"/id = \"different-id\"/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    h.env.editor = vec![rename_id_editor.to_string_lossy().into_owned()];
    assert_eq!(h.run(&["edit", "probe-bugs"]).exit_code, 1);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );

    // Invalid `execution_environment` value in editor is refused and leaves disk untouched.
    let bad_env_editor = h.write_script(
        "bad-exec-env.sh",
        "#!/bin/sh\nsed 's/execution_environment = \"local\"/execution_environment = \"remote-cloud\"/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    h.env.editor = vec![bad_env_editor.to_string_lossy().into_owned()];
    assert_eq!(h.run(&["edit", "probe-bugs"]).exit_code, 1);
    assert_eq!(
        std::fs::read_to_string(h.store().automation_toml_path("probe-bugs")).unwrap(),
        snapshot_bytes
    );
}

#[test]
fn import_copies_as_paused_leaves_original_untouched_and_is_idempotent() {
    let mut h = Harness::new();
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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let calls: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_clone = calls.clone();
    let control = Arc::new(Control::default());
    let api = Api::new(
        store,
        machine.to_string(),
        control,
        Arc::new(|| {}),
        Arc::new(|| false),
    );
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

            if method == "GET" && target.starts_with("/login?code=") {
                let resp = format!(
                    "HTTP/1.1 303 See Other\r\nLocation: /\r\nSet-Cookie: {cookie_expected}; HttpOnly; Path=/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
                continue;
            }

            // Enforce cookie + Origin on mutating requests, matching `ragon web`.
            let cookie_ok = headers
                .get("cookie")
                .is_some_and(|c| c.contains(&cookie_expected));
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
            let empty_q = HashMap::new();
            let reply = api
                .handle(method, path, &empty_q, body, 1_796_000_050_000)
                .unwrap_or(ragon_automations_sched::ApiResponse {
                    status: 404,
                    body: json!({ "error": "not found" }),
                });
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
fn run_uses_local_web_when_up_and_local_runner_when_offline() {
    let mut h = Harness::new();
    let marker = h._tmp.path().join("runner-invoked.txt");
    let runner_script = h.write_script(
        "fake-runner.sh",
        &format!(
            "#!/bin/sh\necho \"$1|$RAGON_AUTOMATION_ID|$CODEX_HOME\" > \"{m}.tmp\" && mv \"{m}.tmp\" \"{m}\"\n",
            m = marker.display()
        ),
    );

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

    // 1. Offline without runner installed -> clean error, no stuck Starting record!
    let no_runner = h.run(&["run", "local-job"]);
    assert_eq!(no_runner.exit_code, 1);
    assert!(h.store().list_runs(Some("local-job"), None).unwrap().is_empty());

    // 2. Offline with `ragon-automation-run-one` configured -> creates Starting record & spawns runner.
    h.env.runner_argv = Some(vec![runner_script.to_string_lossy().into_owned()]);
    let run_out = h.run(&["run", "local-job", "--json"]);
    assert_eq!(run_out.exit_code, 0, "stderr: {}", run_out.stderr);
    let run_json: Value = serde_json::from_str(&run_out.stdout).unwrap();
    let run_id = run_json["run_id"].as_str().unwrap();
    let saved = h.store().load_run("local-job", run_id).unwrap();
    assert_eq!(saved.state, RunState::Starting);

    // Duplicate `run` while `Starting` is refused.
    assert_eq!(h.run(&["run", "local-job"]).exit_code, 1);

    // Wait briefly for detached script to write marker.
    for _ in 0..40 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let marker_text = std::fs::read_to_string(&marker).unwrap();
    assert!(marker_text.contains(&format!("{run_id}|local-job|")));

    // Mark finished, then test delegating to live local `ragon web` with one-time login code.
    let mut done = saved;
    done.state = RunState::Done;
    done.ended_at_ms = Some(h.env.now_ms + 1_000);
    h.store().save_run(&done).unwrap();

    std::fs::create_dir_all(h.env.codex_home.join("web")).unwrap();
    let (port, calls) = spawn_stub_api_server(h.store(), "node-alpha", "ragon_session=localtok");
    h.env.local_web_port = port;
    h.env.runner_argv = None; // runner not needed when `ragon web` handles it

    let web_run = h.run(&["run", "local-job", "--json"]);
    assert_eq!(web_run.exit_code, 0, "stderr: {}", web_run.stderr);
    assert!(
        calls
            .lock()
            .unwrap()
            .contains(&("POST".to_string(), "/api/automations/local-job/run".to_string()))
    );
}

#[test]
fn foreign_owned_automations_forward_to_primary_api_and_refuse_public_ips() {
    // Primary node store
    let primary_tmp = TempDir::new().unwrap();
    let primary_repo = primary_tmp.path().join("srv-repo");
    std::fs::create_dir_all(&primary_repo).unwrap();
    let primary_store = AutomationStore::new(primary_tmp.path().join("ragon"));
    let (port, calls) =
        spawn_stub_api_server(primary_store.clone(), "node-primary", "ragon_device=pairedsecret");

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
        primary_repo.to_str().unwrap(),
        "--node",
        "node-primary",
        "--prompt",
        "check server",
    ]);
    assert_eq!(public_refused.exit_code, 1);
    assert!(public_refused.stderr.contains("loopback, LAN or overlay"));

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
        primary_repo.to_str().unwrap(),
        "--node",
        "node-primary",
        "--prompt",
        "check server",
    ]);
    assert_eq!(add_remote.exit_code, 0, "stderr: {}", add_remote.stderr);
    assert!(primary_store.load("srv-task").is_ok());
    assert!(client.store().load("srv-task").is_err(), "created on primary, not local");

    let list_merged = client.run(&["list"]);
    assert_eq!(list_merged.exit_code, 0);
    assert!(list_merged.stdout.contains("srv-task"));
    assert!(list_merged.stdout.contains("(owned by node-primary)"));

    let show_remote = client.run(&["show", "srv-task"]);
    assert_eq!(show_remote.exit_code, 0);
    assert!(show_remote.stdout.contains("(owned by node-primary)"));

    assert_eq!(client.run(&["pause", "srv-task"]).exit_code, 0);
    assert_eq!(
        primary_store.load("srv-task").unwrap().file.unwrap().status.as_str(),
        "PAUSED"
    );

    assert_eq!(client.run(&["resume", "srv-task"]).exit_code, 0);
    assert_eq!(
        primary_store.load("srv-task").unwrap().file.unwrap().status.as_str(),
        "ACTIVE"
    );

    let edit_remote_script = client.write_script(
        "edit-remote.sh",
        "#!/bin/sh\nsed 's/check server/check server deeply/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    );
    client.env.editor = vec![edit_remote_script.to_string_lossy().into_owned()];
    let edit_remote_out = client.run(&["edit", "srv-task"]);
    assert_eq!(edit_remote_out.exit_code, 0, "stderr: {}", edit_remote_out.stderr);
    assert_eq!(
        primary_store.load("srv-task").unwrap().file.unwrap().prompt,
        "check server deeply"
    );

    assert_eq!(client.run(&["run", "srv-task"]).exit_code, 0);
    assert_eq!(client.run(&["rm", "srv-task"]).exit_code, 0);
    assert!(primary_store.load("srv-task").is_err());
    assert!(calls.lock().unwrap().len() >= 6);
}

#[test]
fn doctor_reports_tick_age_stale_never_invalid_requirements_and_memory() {
    let mut h = Harness::new();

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
