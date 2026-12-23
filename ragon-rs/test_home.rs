//! Per-case process isolation for the launcher test binaries.
use std::{env, fs, path::PathBuf, process::Command};

/// Spawn only this case. A fixture that re-execs the same test inherits its private home
/// and can make further overrides. The libtest parent never mutates its own environment.
pub(super) fn in_child(name: &str) -> bool {
    if let Some(case) = env::var_os("RAGON_TEST_CASE_FILE").map(PathBuf::from)
        && let Some(root) = case.parent().filter(|root| root.is_absolute())
        && env::var_os("HOME")
            .map(PathBuf::from)
            .is_some_and(|home| home.starts_with(root))
        && fs::read_to_string(&case).as_deref().ok() == Some(name)
    {
        fs::write(root.join("entered"), []).unwrap();
        return true;
    }

    let home = tempfile::Builder::new()
        .prefix("rt-")
        .tempdir()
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
        // A box proof's input (an ignored test run by hand): the FAT32 folder of
        // auth_commands' a_secret_file_is_refused_on_a_volume_without_permissions.
        "RAGON_TEST_NO_ACL_DIR",
        // The built ragon of direct_executor's two ignored proofs.
        "RAGON_DIRECT_EXECUTOR_PROOF",
        // The node that node.rs's live browse must find (scripts/qa/box_proofs.py advertises it).
        "RAGON_TEST_NODE_ID",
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
    ] {
        let path = root.join(dir);
        fs::create_dir_all(&path).unwrap();
        child.env(key, path);
    }
    let output = child
        .args(["--exact", name, "--include-ignored", "--nocapture"])
        .env("RAGON_TEST_CASE_FILE", case)
        .env(
            "RAGON_TEST_CONFIG_FILE",
            root.join(".config/dreamference/config.toml"),
        )
        .output()
        .expect("start isolated test");
    assert!(
        output.status.success() && root.join("entered").exists(),
        "{name}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
