//! Which terminals may share the local daemon (`[features] remote_sessions`; tracker #885).
//!
//! A command runs with the environment of the server that starts it. On the shared daemon that is
//! the terminal the daemon was started from, so a second terminal with another `PATH`, virtual
//! environment or `AWS_PROFILE` would run its commands with the wrong one. A terminal therefore
//! joins only a daemon started with exactly its own environment, window and session names included,
//! and otherwise keeps its chat to itself.
//!
//! The launcher takes a digest of its environment as it was given and hands it to the daemon it
//! starts. The daemon writes it beside its pid file before it listens, and takes it out of its own
//! environment. No name or value of a variable is written.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

/// Carries the starting terminal's digest to the daemon.
const PASSED_ENV: &str = "RAGON_DAEMON_ENVIRONMENT";

/// Not compared: what each command's own shell sets anew, and the digest itself.
const IGNORED: [&str; 4] = [PASSED_ENV, "PWD", "SHLVL", "_"];

struct Given {
    own: String,
    passed: Option<String>,
}

static GIVEN: OnceLock<Given> = OnceLock::new();

fn given() -> &'static Given {
    GIVEN.get_or_init(|| Given {
        own: digest(std::env::vars_os()),
        passed: std::env::var(PASSED_ENV).ok(),
    })
}

/// Reads the environment before the launcher changes it.
pub(crate) fn note() {
    given();
}

/// Without the helper folder Codex puts first in `PATH`, whose name is new in every process.
fn without_helpers(path: &OsStr) -> OsString {
    let helper = |entry: &PathBuf| {
        entry.file_name().is_some_and(|name| name.to_string_lossy().starts_with("codex-arg0"))
            && entry.parent().is_some_and(|parent| parent.ends_with("tmp/arg0"))
    };
    std::env::join_paths(std::env::split_paths(path).filter(|entry| !helper(entry))).unwrap_or_else(|_| path.to_os_string())
}

fn digest(vars: impl IntoIterator<Item = (OsString, OsString)>) -> String {
    let mut vars: Vec<_> = vars.into_iter().filter(|(name, _)| !IGNORED.iter().any(|ignored| name == ignored)).collect();
    vars.sort();
    let mut hash = Sha256::new();
    // Changes with these rules, so no terminal joins a daemon that followed others.
    hash.update(b"every variable");
    for (name, value) in vars {
        let value = if name == "PATH" { without_helpers(&value) } else { value };
        for part in [name, value] {
            let bytes = part.as_encoded_bytes();
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The variable is the caller's to set, and what it holds is written to a file.
fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Hands this terminal's digest to a daemon this process starts. The daemon's own update loop
/// passes on the digest it was given.
pub(crate) fn pass_on() {
    let given = given();
    if std::env::args_os().any(|arg| arg == "pid-update-loop") && given.passed.is_some() {
        return;
    }
    // SAFETY: on the launcher's start-up path, before the Codex session spawns threads of its own,
    // as `auth::start` does for its variables.
    unsafe { std::env::set_var(PASSED_ENV, &given.own) };
}

fn record_path(home: &Path) -> PathBuf {
    home.join("app-server-daemon").join("environment")
}

/// `passed` comes from a variable anybody can set: only a digest is written.
fn write_record(home: &Path, passed: Option<&str>) -> std::io::Result<()> {
    let path = record_path(home);
    match passed.filter(|passed| is_digest(passed)) {
        Some(passed) => crate::node_pairing::write_private(&path, &format!("{} {passed}\n", std::process::id())),
        None => std::fs::remove_file(&path),
    }
}

/// In the daemon, before it listens: which environment it was started with. One started by an older
/// release was told none, and no terminal joins it.
pub(crate) fn record(home: &Path) {
    if let Err(err) = write_record(home, given().passed.as_deref())
        && err.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("ragon: could not note the daemon's environment, so no terminal will share it: {err}");
    }
    // SAFETY: as in `pass_on`. The commands the daemon runs do not see it.
    unsafe { std::env::remove_var(PASSED_ENV) };
}

/// The digest the running daemon was started with, if it told one.
fn recorded(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(record_path(home)).ok()?;
    let (pid, digest) = text.trim().split_once(' ')?;
    pid.parse().is_ok_and(crate::worktree::process_alive).then(|| digest.to_string())
}

fn started_with(home: &Path, own: &str) -> bool {
    recorded(home).is_some_and(|digest| digest == own)
}

/// Before the terminal chooses: no daemon answers, so one is started from here, or the one that
/// does has this terminal's environment.
pub(crate) fn may_join(home: &Path) -> bool {
    #[cfg(unix)]
    let answers = std::os::unix::net::UnixStream::connect(home.join("app-server-control").join("app-server-control.sock")).is_ok();
    #[cfg(not(unix))]
    let answers = recorded(home).is_some();
    !answers || started_with(home, &given().own)
}

/// Asked by the TUI once it is connected (patch 0053): the daemon serves this session's node, and
/// another terminal has not started it from another environment in the meantime.
pub fn is_this_sessions(host: Option<&serde_json::Value>, own_host: &str) -> bool {
    host.and_then(serde_json::Value::as_str) == Some(own_host)
        && codex_utils_home_dir::find_codex_home().is_ok_and(|home| started_with(home.as_path(), &given().own))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(vars: &[(&str, &str)]) -> String {
        digest(vars.iter().map(|(name, value)| (name.into(), value.into())))
    }

    #[test]
    fn a_digest_differs_with_any_variable_a_command_would_see() {
        let base = [("AWS_PROFILE", "one"), ("HOME", "/h")];
        assert_eq!(of(&base), of(&[("HOME", "/h"), ("AWS_PROFILE", "one")]));
        for other in [
            &[("AWS_PROFILE", "two"), ("HOME", "/h")][..],
            &[("HOME", "/h")],
            &[("AWS_PROFILE", ""), ("HOME", "/h")],
            &[("AWS_PROFILE", "one"), ("HOME", "/h"), ("VIRTUAL_ENV", "/v")],
            &[("AWS_PROFILE", "one"), ("HOME", "/h"), ("TMUX_PANE", "%2")],
            &[("AWS_PROFILE", "oneHOME"), ("", "/h")],
        ] {
            assert_ne!(of(&base), of(other), "{other:?}");
        }
    }

    #[test]
    fn a_digest_is_the_same_in_another_folder_and_not_in_another_window() {
        let base = of(&[("PATH", "/usr/bin")]);
        assert_eq!(base, of(&[("PATH", "/usr/bin"), ("PWD", "/p"), ("SHLVL", "2"), ("_", "/r"), (PASSED_ENV, "x")]));
        for name in ["OLDPWD", "COLUMNS", "LINES", "WINDOWID", "TERM_SESSION_ID", "ITERM_SESSION_ID", "WT_SESSION"] {
            assert_ne!(base, of(&[("PATH", "/usr/bin"), (name, "7")]), "{name}");
        }
    }

    #[test]
    fn only_a_digest_is_written_to_the_record() {
        let home = tempfile::tempdir().unwrap();
        let digest = of(&[("PATH", "/usr/bin")]);
        write_record(home.path(), Some(&digest)).unwrap();
        assert!(started_with(home.path(), &digest));
        for other in ["", "a secret", "g".repeat(64).as_str(), "a".repeat(65).as_str()] {
            let _ = write_record(home.path(), Some(other));
            assert!(!record_path(home.path()).exists(), "{other:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_digest_leaves_out_only_codexs_own_helper_folder() {
        assert_eq!(of(&[("PATH", "/h/tmp/arg0/codex-arg0Ab12:/usr/bin")]), of(&[("PATH", "/usr/bin")]));
        assert_ne!(of(&[("PATH", "/venv/bin:/usr/bin")]), of(&[("PATH", "/usr/bin")]));
        assert_ne!(of(&[("PATH", "/venv/codex-arg0:/usr/bin")]), of(&[("PATH", "/usr/bin")]));
    }

    #[test]
    fn only_a_live_daemon_with_the_same_digest_is_this_terminals() {
        let home = tempfile::tempdir().unwrap();
        let write = |text: String| crate::node_pairing::write_private(&record_path(home.path()), &text).unwrap();
        assert!(!started_with(home.path(), "aa"));
        write(format!("{} aa\n", std::process::id()));
        assert!(started_with(home.path(), "aa"));
        assert!(!started_with(home.path(), "bb"));
        for text in [format!("{} aa\n", u32::MAX), "aa\n".into(), String::new()] {
            write(text.clone());
            assert!(!started_with(home.path(), "aa"), "{text:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_daemon_that_told_no_environment_is_not_joined() {
        // A socket's path is limited to about a hundred bytes, which a long TMPDIR uses up.
        let home = tempfile::tempdir_in("/tmp").unwrap();
        assert!(may_join(home.path()));
        let control = home.path().join("app-server-control");
        std::fs::create_dir(&control).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(control.join("app-server-control.sock")).unwrap();
        assert!(!may_join(home.path()));
        crate::node_pairing::write_private(&record_path(home.path()), &format!("{} {}\n", std::process::id(), given().own)).unwrap();
        assert!(may_join(home.path()));
        crate::node_pairing::write_private(&record_path(home.path()), &format!("{} other\n", std::process::id())).unwrap();
        assert!(!may_join(home.path()));
        drop(listener);
        assert!(may_join(home.path()), "a socket nobody listens on is a daemon that is gone");
    }
}
