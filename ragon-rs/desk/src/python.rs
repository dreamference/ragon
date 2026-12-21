//! `ragon desk python [args…]`: the desk environment's Python, reached by name from anywhere,
//! including inside a code project where the user's own `python3` stays first on the `PATH`
//! (`specs/DREAMFERENCE_RAGON_DESK_WORK.md` §4.2). It runs the environment's own `bin/python3`
//! launcher, which applies the memory cap of §4.4 (the node's 4 GiB, or the `--memory-cap` that
//! `ragon desk setup` stored); nothing here reimplements the cap. A missing environment is fetched
//! on first use, as for `ragon desk check`, unless `/airgapped` is on.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::env::Env;
use crate::setup;

/// The launcher inside the environment: `bin/python3`, or `bin\python3.exe` on Windows.
pub fn launcher(desk_root: &Path) -> PathBuf {
    desk_root.join("bin").join(if cfg!(windows) { "python3.exe" } else { "python3" })
}

/// Runs the desk Python with `args` and returns its exit status (a signal as 128 + its number).
pub fn run_python(env: &Env, args: &[String]) -> i32 {
    if let Err(message) = setup::ensure_installed(env) {
        eprintln!("{message}");
        return 2;
    }
    let program = launcher(&env.desk_root());
    if !program.is_file() {
        eprintln!("The desk tools are not installed. Run `ragon desk setup` or `ragon desk setup --from <bundle>`.");
        return 2;
    }
    match Command::new(&program).args(args).status() {
        Ok(status) => exit_code(status),
        Err(error) => {
            eprintln!("Could not start the desk Python: {error}");
            2
        }
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    status.code().unwrap_or(1)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::env::testing;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn install_fake(home: &Path, script: &str) {
        let bin = home.join("desk/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(home.join("desk/python/bin")).unwrap();
        fs::write(home.join("desk/python/bin/python3"), b"").unwrap();
        fs::write(bin.join("desk_tool.py"), b"").unwrap();
        let launcher = bin.join("python3");
        fs::write(&launcher, script).unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn it_runs_the_environments_launcher_with_the_arguments_and_returns_its_status() {
        let home = tempfile::tempdir().unwrap();
        install_fake(home.path(), "#!/bin/sh\nprintf '%s|' \"$@\" > \"$(dirname \"$0\")/../seen\"\nexit 7\n");
        let env = testing::env_without_network(home.path(), false);
        assert_eq!(run_python(&env, &["-c".to_string(), "print(1)".to_string()]), 7);
        assert_eq!(fs::read_to_string(home.path().join("desk/seen")).unwrap(), "-c|print(1)|");
    }

    #[test]
    fn a_missing_environment_is_refused_at_the_air_gap_without_touching_the_network() {
        let home = tempfile::tempdir().unwrap();
        let env = testing::env_without_network(home.path(), true);
        assert_eq!(run_python(&env, &[]), 2);
    }

    #[test]
    fn a_signal_is_reported_as_the_shell_does() {
        let home = tempfile::tempdir().unwrap();
        install_fake(home.path(), "#!/bin/sh\nkill -TERM $$\n");
        let env = testing::env_without_network(home.path(), false);
        assert_eq!(run_python(&env, &[]), 128 + 15);
    }
}

#[cfg(test)]
mod launcher_tests {
    use super::*;

    #[test]
    fn the_launcher_is_the_environments_own_bin_python3() {
        let root = Path::new("desk-root");
        let expected = if cfg!(windows) { "python3.exe" } else { "python3" };
        assert_eq!(launcher(root), root.join("bin").join(expected));
    }
}
