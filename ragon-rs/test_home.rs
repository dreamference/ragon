//! Per-case process isolation for the launcher test binaries.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

/// How long one case may take. The slowest ones need a minute or two on GitHub's machines; a case
/// that never ends is a red line with what it said, not a job that runs into its own limit.
const CASE_LIMIT: Duration = Duration::from_secs(600);

/// Whether `home` lies in `root`, by either of their names: a Mac's temporary folder is reached
/// through a link, and a fixture may name the folder behind it. Without this, such a fixture starts
/// itself again inside itself (tracker #1808).
pub(super) fn inside(home: &Path, root: &Path) -> bool {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    home.starts_with(root) || real(home).starts_with(real(root))
}

/// Spawn only this case. A fixture that re-execs the same test inherits its private home
/// and can make further overrides. The libtest parent never mutates its own environment.
pub(super) fn in_child(name: &str) -> bool {
    if let Some(case) = env::var_os("RAGON_TEST_CASE_FILE").map(PathBuf::from)
        && let Some(root) = case.parent().filter(|root| root.is_absolute())
        && env::var_os("HOME")
            .map(PathBuf::from)
            .is_some_and(|home| inside(&home, root))
        && fs::read_to_string(&case).as_deref().ok() == Some(name)
    {
        fs::write(root.join("entered"), []).unwrap();
        return true;
    }

    start(name, &env::temp_dir(), CASE_LIMIT, false);
    false
}

/// Whether the case that runs has its home in `base`. If not it runs once more with one there, and fails as
/// that run does: a caller that gets `false` has nothing left to test.
#[allow(dead_code)]
pub(super) fn in_quiet_child(base: &Path) -> bool {
    let case = env::var_os("RAGON_TEST_CASE_FILE")
        .map(PathBuf::from)
        .expect("a case of this file");
    // Where no folder is quieter than the temporary one, which every run has of its own, this run has to do.
    if case.parent().and_then(Path::parent) == Some(base) || base == env::temp_dir() {
        return true;
    }
    // Ends before the case that waits for it does.
    start(
        &fs::read_to_string(&case).unwrap(),
        base,
        CASE_LIMIT - Duration::from_secs(60),
        true,
    );
    false
}

/// Runs the case `name` in a process and a new home of its own in `base`, for at most `limit`, and in that
/// home with `at_home`. Fails as the case does.
#[allow(dead_code)]
pub(super) fn start(name: &str, base: &Path, limit: Duration, at_home: bool) {
    let home = tempfile::Builder::new()
        .prefix("rt-")
        .tempdir_in(base)
        .expect("create test home");
    let root = home.path();
    let case = root.join("test-case");
    fs::write(&case, name).unwrap();
    let mut child = Command::new(env::current_exe().unwrap());
    child.env_clear();
    for key in [
        "PATH",
        "SystemRoot",
        "COMSPEC",
        "PATHEXT",
        "LD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
        "LANG",
        "LC_ALL",
        "RAGON_TEST_PYTHON",
        "RAGON_SOURCE_CHECKOUT",
        // Where pairing_live's accounts host finds its Python when RAGON_TEST_PYTHON names none.
        "VIRTUAL_ENV",
        // A box proof's input (an ignored test run by hand): the FAT32 folder of
        // auth_commands' a_secret_file_is_refused_on_a_volume_without_permissions.
        "RAGON_TEST_NO_ACL_DIR",
        // The built ragon of direct_executor's two ignored proofs.
        "RAGON_DIRECT_EXECUTOR_PROOF",
        // The node that node.rs's live browse must find (scripts/qa/box_proofs.py advertises it).
        "RAGON_TEST_NODE_ID",
        // The accounts service that auth_users_live runs its commands against.
        "RAGON_E2E_ACCOUNTS_PYTHON",
        "RAGON_E2E_ACCOUNTS_SRC",
        // The installed release, key and served candidate of update.rs's windows_candidate (windows.yml).
        "RAGON_UPDATE_TEST_FOLDER",
        "RAGON_UPDATE_TEST_KEY",
        "RAGON_UPDATE_TEST_API",
        // Where an instrumented case writes its coverage; without it the counts are lost.
        "LLVM_PROFILE_FILE",
    ] {
        if let Some(value) = env::var_os(key) {
            child.env(key, value);
        }
    }
    for (key, dir) in [
        ("HOME", ""),
        ("USERPROFILE", ""),
        ("CODEX_HOME", ".ragon"),
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_CACHE_HOME", ".cache"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_RUNTIME_DIR", "run"),
        ("APPDATA", "roaming"),
        ("LOCALAPPDATA", "local"),
        ("ProgramData", "program-data"),
        ("TMPDIR", "tmp"),
        ("TEMP", "tmp"),
        ("TMP", "tmp"),
        // Without it Windows PowerShell reads every module on the machine before its first cmdlet, as
        // the module cache is in LOCALAPPDATA (20 to 60 s on GitHub's); its own modules load anyway.
        ("PSModulePath", "modules"),
    ] {
        let path = root.join(dir);
        fs::create_dir_all(&path).unwrap();
        child.env(key, path);
    }
    child
        .args(["--exact", name, "--include-ignored", "--nocapture"])
        .env("RAGON_TEST_CASE_FILE", case)
        .env(
            "RAGON_TEST_CONFIG_FILE",
            root.join(".config/dreamference/config.toml"),
        );
    if at_home {
        child.current_dir(root);
    }
    let (status, said) = run(&mut child, limit, root);
    let ended = status.map_or_else(
        || format!("stopped, it did not end in {} s", limit.as_secs()),
        |status| status.to_string(),
    );
    assert!(
        status.is_some_and(|status| status.success()) && root.join("entered").exists(),
        "{name}: {ended}\n{said}"
    );
}

/// Runs `child` for at most `limit` and returns its status, `None` when it was stopped at the
/// limit, with all it wrote. The output goes to files in `folder` and not through pipes: a program
/// that the case left behind holds a pipe open on Windows, and reading it to its end would wait
/// for that program, not for the case (tracker #1606).
pub(super) fn run(
    child: &mut Command,
    limit: Duration,
    folder: &Path,
) -> (Option<ExitStatus>, String) {
    let files = ["case-stdout", "case-stderr"].map(|name| folder.join(name));
    let [out, err] = files
        .each_ref()
        .map(|file| fs::File::create(file).expect("create a case's output file"));
    let mut child = child
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()
        .expect("start isolated test");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for the isolated test") {
            break Some(status);
        }
        if started.elapsed() >= limit {
            // With the programs it started, which Windows does not end with it.
            #[cfg(windows)]
            let _ = Command::new("taskkill")
                .args(["/T", "/F", "/PID", &child.id().to_string()])
                .output();
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let said =
        files.map(|file| String::from_utf8_lossy(&fs::read(file).unwrap_or_default()).into_owned());
    (status, said.join("\n"))
}
