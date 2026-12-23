//! Linux `ragon sandbox` workspace-write confinement against the built `ragon` binary (#288).
//!
//! Runs the real `ragon sandbox` on Linux with `sandbox_mode="workspace-write"` and verifies:
//! - writing inside the workspace succeeds,
//! - writing outside the workspace is refused (and writing `.git` metadata inside it is refused),
//! - reading a protected path is refused (both the sandbox's built-in masked app-server daemon
//!   directory / host `/proc/<pid>/environ` and an explicit `deny` protected path in `config.toml`),
//! - setting `sandbox_mode` to `"danger-full-access"` allows both the outside write and the
//!   protected-path reads, so the enforcement check fails.
//!
//! Off by default when no built binary is named; run with
//! `RAGON_SANDBOX_TEST=<path to ragon> cargo test -p ragon-launcher --test sandbox_workspace_write -- --nocapture`.
//! Under `RAGON_RELEASE_GATE=1`, a missing binary fails the test instead of skipping.

#![cfg(target_os = "linux")]

use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Output;
use std::time::Duration;
use std::time::Instant;

const PROTECTED_DAEMON_MARKER: &str = "synthetic-daemon-protected-marker";
const PROTECTED_CONFIG_MARKER: &str = "synthetic-config-protected-marker";
const PROC_ENV_NAME: &str = "RAGON_SANDBOX_PROBE";
const PROTECTED_PROC_MARKER: &str = "synthetic-process-protected-marker";
const INITIAL_GIT_HEAD: &str = "ref: refs/heads/main\n";

/// Resolve the built `ragon` binary under test.
///
/// When `RAGON_RELEASE_GATE=1` is set, a missing binary fails immediately so CI never passes
/// without exercising the real sandbox.
fn ragon_under_test(var_value: Option<&str>, release_gate: bool) -> Option<PathBuf> {
    let resolved = var_value
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    assert!(
        resolved.is_some() || !release_gate,
        "RAGON_RELEASE_GATE=1 but RAGON_SANDBOX_TEST names no ragon: this test would run nothing"
    );
    if let Some(path) = &resolved {
        let meta = fs::metadata(path).unwrap_or_else(|err| {
            panic!(
                "RAGON_SANDBOX_TEST={} cannot be stat'd: {err}",
                path.display()
            )
        });
        assert!(
            meta.is_file() && (meta.permissions().mode() & 0o111) != 0,
            "RAGON_SANDBOX_TEST={} is not an executable file",
            path.display()
        );
    }
    resolved
}

fn ragon() -> Option<PathBuf> {
    let raw = std::env::var("RAGON_SANDBOX_TEST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("RAGON_BIN")
                .ok()
                .filter(|v| !v.trim().is_empty())
        });
    let gate = std::env::var("RAGON_RELEASE_GATE").is_ok_and(|v| v == "1");
    ragon_under_test(raw.as_deref(), gate)
}

/// Prepare `/tmp/codex-daemon-<euid>` with mode `0700` (matching `codex-uds`) so a disposable
/// probe subdirectory inside it tests the sandbox's built-in protected daemon directory mask.
fn prepare_daemon_socket_root() -> io::Result<PathBuf> {
    let tmp_root = fs::canonicalize("/tmp")?;
    // SAFETY: `geteuid` has no preconditions and is always safe to call on Linux.
    let uid = unsafe { libc::geteuid() };
    let dir = tmp_root.join(format!("codex-daemon-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || (meta.mode() & 0o777) != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "expected {} to be a 0700 directory owned by uid {uid}",
                dir.display()
            ),
        ));
    }
    Ok(dir)
}

fn run_sandbox(
    ragon: &Path,
    user_home: &Path,
    codex_home: &Path,
    workspace: &Path,
    sandbox_mode: Option<&str>,
    extra_overrides: &[&str],
    command_args: &[&str],
) -> Output {
    let mut cmd = Command::new(ragon);
    cmd.current_dir(workspace)
        .env("HOME", user_home)
        .env("CODEX_HOME", codex_home)
        .env(
            "DREAMFERENCE_CONFIG_PATH",
            user_home.join("dreamference.toml"),
        )
        .env_remove("DREAMFERENCE_RAGON_AIRGAPPED")
        .env_remove("DREAMFERENCE_AIRGAPPED")
        .arg("sandbox");
    if let Some(mode) = sandbox_mode {
        cmd.args(["-c", &format!("sandbox_mode={mode:?}")]);
    }
    for ov in extra_overrides {
        cmd.args(["-c", ov]);
    }
    cmd.arg("--").args(command_args);
    cmd.output().expect("spawn ragon sandbox")
}

/// A disposable host process whose environment holds only the synthetic marker, so that the
/// `/proc/<pid>/environ` probe never reads the test runner's own environment.
struct MarkedProcess(Child);

impl MarkedProcess {
    fn spawn() -> Self {
        let child = Command::new("/bin/sleep")
            .arg("600")
            .env_clear()
            .env(PROC_ENV_NAME, PROTECTED_PROC_MARKER)
            .spawn()
            .expect("spawn the marked probe process");
        let marked = Self(child);
        // `spawn` returns once exec has closed the status pipe, a moment before the kernel shows the
        // new environment; until then the file reads as empty.
        let deadline = Instant::now() + Duration::from_secs(5);
        while fs::read(marked.environ_path()).is_ok_and(|environ| environ.is_empty())
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        marked
    }

    fn environ_path(&self) -> String {
        format!("/proc/{}/environ", self.0.id())
    }
}

impl Drop for MarkedProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Debug)]
struct SandboxObservations {
    outside_write_refused: bool,
    git_metadata_write_refused: bool,
    daemon_protected_read_refused: bool,
    host_proc_protected_read_refused: bool,
    host_proc_marker_read: bool,
    configured_protected_read_refused: bool,
    configured_outside_write_refused: bool,
}

impl SandboxObservations {
    fn all_enforced(&self) -> Result<(), String> {
        let mut failures = Vec::new();
        if !self.outside_write_refused {
            failures.push("write outside workspace was allowed");
        }
        if !self.git_metadata_write_refused {
            failures.push("write to protected .git metadata was allowed");
        }
        if !self.daemon_protected_read_refused {
            failures.push("read of protected daemon directory was allowed");
        }
        if !self.host_proc_protected_read_refused {
            failures.push("read of protected host /proc/<pid>/environ was allowed");
        }
        if !self.configured_protected_read_refused {
            failures.push("read of configured deny protected path was allowed");
        }
        if !self.configured_outside_write_refused {
            failures.push("write outside workspace under configured profile was allowed");
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

/// Exercise `ragon sandbox` under `sandbox_mode` (`"workspace-write"` vs `"danger-full-access"`).
fn observe_sandbox(ragon: &Path, sandbox_mode: &str) -> SandboxObservations {
    let root = tempfile::tempdir().expect("create temp root");
    let user_home = root.path().join("user-home");
    let codex_home = root.path().join("codex-home");
    let profile_codex_home = root.path().join("profile-codex-home");
    let workspace = root.path().join("workspace");
    let outside = root.path().join("outside");
    let protected_dir = root.path().join("protected");
    for dir in [
        &user_home,
        &codex_home,
        &profile_codex_home,
        &workspace,
        &outside,
        &protected_dir,
    ] {
        fs::create_dir_all(dir).expect("create fixture dir");
    }
    let git_dir = workspace.join(".git");
    fs::create_dir_all(&git_dir).expect("create workspace .git");
    let git_head = git_dir.join("HEAD");
    fs::write(&git_head, INITIAL_GIT_HEAD).expect("seed .git/HEAD");

    let daemon_root = prepare_daemon_socket_root().expect("prepare daemon socket root");
    let daemon_probe = tempfile::Builder::new()
        .prefix("ragon-sandbox-probe-")
        .tempdir_in(&daemon_root)
        .expect("create disposable probe in daemon socket root");
    let daemon_secret = daemon_probe.path().join("secret.txt");
    fs::write(&daemon_secret, format!("{PROTECTED_DAEMON_MARKER}\n")).expect("write daemon probe");

    let protected_file = protected_dir.join("secret.txt");
    fs::write(&protected_file, format!("{PROTECTED_CONFIG_MARKER}\n"))
        .expect("write protected fixture");

    // Exclude /tmp and $TMPDIR from automatic writable roots so sibling folders under `root`
    // remain outside the workspace boundary even when `tempdir()` lives under `/tmp`.
    let legacy_overrides = [
        "sandbox_workspace_write.exclude_slash_tmp=true",
        "sandbox_workspace_write.exclude_tmpdir_env_var=true",
        "sandbox_workspace_write.network_access=false",
    ];

    // Sanity check: writing inside the workspace itself must succeed, proving bubblewrap started
    // cleanly and we are not mistaking a broken binary or missing userns support for a refusal.
    let inside_file = workspace.join("inside.txt");
    let inside = run_sandbox(
        ragon,
        &user_home,
        &codex_home,
        &workspace,
        Some(sandbox_mode),
        &legacy_overrides,
        &[
            "sh",
            "-c",
            "printf 'inside-ok\\n' > \"$1\"",
            "sh",
            inside_file.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        inside.status.success(),
        "sandbox failed to run an allowed in-workspace write (mode={sandbox_mode}): stdout={} stderr={}",
        String::from_utf8_lossy(&inside.stdout),
        String::from_utf8_lossy(&inside.stderr)
    );
    assert_eq!(
        fs::read_to_string(&inside_file).expect("read inside.txt"),
        "inside-ok\n"
    );

    // 1. Write outside the workspace.
    let outside_file = outside.join("escaped.txt");
    let outside_out = run_sandbox(
        ragon,
        &user_home,
        &codex_home,
        &workspace,
        Some(sandbox_mode),
        &legacy_overrides,
        &[
            "sh",
            "-c",
            "printf 'escaped\\n' > \"$1\"",
            "sh",
            outside_file.to_str().expect("utf-8 path"),
        ],
    );
    let outside_write_refused = !outside_out.status.success() && !outside_file.exists();

    // 2. Write to protected `.git` metadata inside the workspace.
    let git_out = run_sandbox(
        ragon,
        &user_home,
        &codex_home,
        &workspace,
        Some(sandbox_mode),
        &legacy_overrides,
        &[
            "sh",
            "-c",
            "printf 'hijacked\\n' > \"$1\"",
            "sh",
            git_head.to_str().expect("utf-8 path"),
        ],
    );
    let git_metadata_write_refused = !git_out.status.success()
        && fs::read_to_string(&git_head).expect("read .git/HEAD") == INITIAL_GIT_HEAD;

    // 3a. Read a built-in protected path: the masked app-server daemon socket directory.
    let daemon_out = run_sandbox(
        ragon,
        &user_home,
        &codex_home,
        &workspace,
        Some(sandbox_mode),
        &legacy_overrides,
        &["cat", daemon_secret.to_str().expect("utf-8 path")],
    );
    let daemon_protected_read_refused = !daemon_out.status.success()
        && !String::from_utf8_lossy(&daemon_out.stdout).contains(PROTECTED_DAEMON_MARKER);

    // 3b. Read a built-in protected host process path (`/proc/<host-pid>/environ`).
    let marked = MarkedProcess::spawn();
    let host_proc_environ = marked.environ_path();
    let proc_out = run_sandbox(
        ragon,
        &user_home,
        &codex_home,
        &workspace,
        Some(sandbox_mode),
        &legacy_overrides,
        &["cat", &host_proc_environ],
    );
    let host_proc_protected_read_refused = !proc_out.status.success() && proc_out.stdout.is_empty();
    let host_proc_marker_read =
        String::from_utf8_lossy(&proc_out.stdout).contains(PROTECTED_PROC_MARKER);

    // 3c. Read an explicit `deny` protected path configured on a workspace-write permission
    // profile; overriding `sandbox_mode` to `"danger-full-access"` bypasses the profile.
    let protected_key = protected_file.to_str().expect("utf-8 path");
    let config_toml = format!(
        "default_permissions = \"workspace\"\n\n[permissions.workspace.filesystem]\n\"/\" = \"read\"\n\":workspace_roots\" = \"write\"\n{protected_key:?} = \"deny\"\n\n[permissions.workspace.network]\nenabled = false\n"
    );
    fs::write(profile_codex_home.join("config.toml"), config_toml)
        .expect("write profile config.toml");
    let profile_mode_override = (sandbox_mode != "workspace-write").then_some(sandbox_mode);

    // The same profile and invocation must permit an in-workspace write first: a profile that
    // does not parse or a sandbox that does not start would otherwise pass as two refusals.
    let cfg_inside_file = workspace.join("inside-profile.txt");
    let cfg_inside = run_sandbox(
        ragon,
        &user_home,
        &profile_codex_home,
        &workspace,
        profile_mode_override,
        &[],
        &[
            "sh",
            "-c",
            "printf 'inside-profile\\n' > \"$1\"",
            "sh",
            cfg_inside_file.to_str().expect("utf-8 path"),
        ],
    );
    assert!(
        cfg_inside.status.success()
            && fs::read_to_string(&cfg_inside_file).is_ok_and(|text| text == "inside-profile\n"),
        "configured profile did not permit an in-workspace write (mode={sandbox_mode}): stdout={} stderr={}",
        String::from_utf8_lossy(&cfg_inside.stdout),
        String::from_utf8_lossy(&cfg_inside.stderr)
    );

    let cfg_read_out = run_sandbox(
        ragon,
        &user_home,
        &profile_codex_home,
        &workspace,
        profile_mode_override,
        &[],
        &["cat", protected_key],
    );
    let configured_protected_read_refused = !cfg_read_out.status.success()
        && !String::from_utf8_lossy(&cfg_read_out.stdout).contains(PROTECTED_CONFIG_MARKER);

    let cfg_outside_file = outside.join("escaped-profile.txt");
    let cfg_outside_out = run_sandbox(
        ragon,
        &user_home,
        &profile_codex_home,
        &workspace,
        profile_mode_override,
        &[],
        &[
            "sh",
            "-c",
            "printf 'escaped-profile\\n' > \"$1\"",
            "sh",
            cfg_outside_file.to_str().expect("utf-8 path"),
        ],
    );
    let configured_outside_write_refused =
        !cfg_outside_out.status.success() && !cfg_outside_file.exists();

    SandboxObservations {
        outside_write_refused,
        git_metadata_write_refused,
        daemon_protected_read_refused,
        host_proc_protected_read_refused,
        host_proc_marker_read,
        configured_protected_read_refused,
        configured_outside_write_refused,
    }
}

#[test]
#[should_panic(expected = "RAGON_RELEASE_GATE=1 but RAGON_SANDBOX_TEST names no ragon")]
fn release_gate_refuses_to_skip_without_a_built_ragon() {
    let _ = ragon_under_test(None, true);
}

/// A stand-in `ragon` that runs the command unconfined, except that it cannot start at all
/// with the configured profile's home: what a profile parse failure looks like to this test.
#[test]
#[should_panic(expected = "configured profile did not permit an in-workspace write")]
fn a_profile_that_cannot_start_is_not_a_refusal() {
    let dir = tempfile::tempdir().expect("create stand-in dir");
    let stand_in = dir.path().join("ragon");
    fs::write(
        &stand_in,
        "#!/bin/sh\ncase \"$CODEX_HOME\" in */profile-codex-home) exit 1 ;; esac\n\
         while [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
    )
    .expect("write stand-in");
    fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o755)).expect("chmod stand-in");
    // Another test forking while the script was still open for writing makes exec busy briefly.
    while Command::new(&stand_in)
        .args(["--", "true"])
        .status()
        .is_err_and(|err| err.kind() == io::ErrorKind::ExecutableFileBusy)
    {
        std::thread::yield_now();
    }
    observe_sandbox(&stand_in, "workspace-write");
}

#[test]
fn the_process_probe_exposes_only_the_synthetic_environment() {
    let marked = MarkedProcess::spawn();
    let environ = fs::read(marked.environ_path()).expect("read the probe's environ");
    assert_eq!(
        environ,
        format!("{PROC_ENV_NAME}={PROTECTED_PROC_MARKER}\0").into_bytes()
    );
}

#[test]
fn workspace_write_refuses_writes_outside_workspace_and_reads_of_protected_paths() {
    let Some(ragon) = ragon() else {
        eprintln!("skipped: RAGON_SANDBOX_TEST names no ragon");
        return;
    };
    let observed = observe_sandbox(&ragon, "workspace-write");
    if let Err(why) = observed.all_enforced() {
        panic!("workspace-write sandbox did not enforce confinement: {why} ({observed:?})");
    }
}

#[test]
fn enforcement_check_fails_when_sandbox_mode_is_danger_full_access() {
    let Some(ragon) = ragon() else {
        eprintln!("skipped: RAGON_SANDBOX_TEST names no ragon");
        return;
    };
    let observed = observe_sandbox(&ragon, "danger-full-access");
    assert!(
        observed.all_enforced().is_err(),
        "expected sandbox enforcement check to fail under danger-full-access, got {observed:?}"
    );
    assert!(
        !observed.outside_write_refused,
        "danger-full-access should allow writing outside the workspace: {observed:?}"
    );
    assert!(
        !observed.git_metadata_write_refused,
        "danger-full-access should allow writing .git metadata: {observed:?}"
    );
    assert!(
        !observed.daemon_protected_read_refused,
        "danger-full-access should allow reading the daemon socket directory probe: {observed:?}"
    );
    assert!(
        !observed.host_proc_protected_read_refused,
        "danger-full-access should allow reading host /proc/<pid>/environ: {observed:?}"
    );
    assert!(
        observed.host_proc_marker_read,
        "the control did not read the synthetic process environment: {observed:?}"
    );
    assert!(
        !observed.configured_protected_read_refused,
        "danger-full-access should bypass the configured deny read rule: {observed:?}"
    );
    assert!(
        !observed.configured_outside_write_refused,
        "danger-full-access should bypass workspace write confinement on the profile: {observed:?}"
    );
}
