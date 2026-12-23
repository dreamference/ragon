//! The desk environment first on the `PATH` of a terminal or `exec` session that starts in a desk
//! folder (`specs/DREAMFERENCE_RAGON_DESK_WORK.md` §4.2, §6.1). The rule is Codex's own
//! `shell_environment_policy.set.PATH`, as a `-c` override: every command the model's shell runs, on
//! Linux (bubblewrap), macOS (Seatbelt) and Windows (the restricted token), gets the environment
//! the policy builds, and the override replaces the `PATH` the launcher inherited with the desk
//! directories followed by it. In a code project nothing is added. App-server threads get the same
//! override per thread, from the policy layer of `ragon web` and the desktop app, never on the
//! `app-server` process, which also serves code threads.

use std::ffi::OsString;
use std::path::Path;

use ragon_desk::shell_path::{self, Platform};

/// Whether the user's own arguments already say what `PATH` the commands get: their `-c` wins.
fn user_set_path(user_args: &[String]) -> bool {
    user_args.iter().any(|arg| arg.contains("shell_environment_policy.set.PATH") || arg.contains("shell_environment_policy="))
}

/// The `-c` pair for a session in `folder`, or none: not for a code project, not for `app-server`
/// (its threads each have a folder of their own), not when the user set the `PATH` themselves.
pub fn overrides(user_args: &[String], codex_home: &Path, folder: &Path, app_server: bool, inherited: Option<&str>, platform: Platform) -> Vec<String> {
    if app_server || user_set_path(user_args) {
        return Vec::new();
    }
    match shell_path::override_for_folder(codex_home, folder, None, inherited, platform) {
        Some(path) => vec!["-c".to_string(), shell_path::config_setting(&path)],
        None => Vec::new(),
    }
}

/// Adds the override after the program name, so the user's own `-c` that follows still wins.
pub fn with_desk_path(args: Vec<OsString>, user_args: &[String], codex_home: &Path, folder: &Path, app_server: bool) -> Vec<OsString> {
    let inherited = std::env::var("PATH").ok();
    let extra = overrides(user_args, codex_home, folder, app_server, inherited.as_deref(), Platform::host());
    if extra.is_empty() {
        return args;
    }
    let mut args = args.into_iter();
    let mut out: Vec<OsString> = args.next().into_iter().collect();
    out.extend(extra.into_iter().map(OsString::from));
    out.extend(args);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_desk_folder_gets_the_override_and_a_code_project_gets_nothing() {
        let home = tempfile::tempdir().unwrap();
        let desk = tempfile::tempdir().unwrap();
        let code = tempfile::tempdir().unwrap();
        fs::write(code.path().join("pyproject.toml"), b"").unwrap();
        let got = overrides(&strings(&["exec", "hi"]), home.path(), desk.path(), false, Some("/usr/bin"), Platform::Unix);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], "-c");
        let root = home.path().join("desk").to_string_lossy().into_owned();
        // The value is a quoted TOML string, so a Windows home's backslashes are escaped in it.
        let quoted = root.replace('\\', "\\\\");
        assert_eq!(got[1], format!("shell_environment_policy.set.PATH=\"{quoted}/bin:{quoted}/extra/bin:/usr/bin\""));
        assert!(overrides(&strings(&["exec", "hi"]), home.path(), code.path(), false, Some("/usr/bin"), Platform::Unix).is_empty());
    }

    #[test]
    fn app_server_and_a_user_set_path_are_left_alone() {
        let home = tempfile::tempdir().unwrap();
        let desk = tempfile::tempdir().unwrap();
        assert!(overrides(&strings(&["app-server"]), home.path(), desk.path(), true, None, Platform::Unix).is_empty());
        for arg in ["shell_environment_policy.set.PATH=\"/mine\"", "shell_environment_policy={inherit=\"all\"}"] {
            assert!(overrides(&strings(&["exec", "-c", arg]), home.path(), desk.path(), false, None, Platform::Unix).is_empty(), "{arg}");
        }
        // Another variable of the policy does not stop it.
        assert_eq!(overrides(&strings(&["-c", "shell_environment_policy.set.FOO=\"1\""]), home.path(), desk.path(), false, None, Platform::Unix).len(), 2);
    }

    #[test]
    fn the_override_follows_the_program_name_and_the_rest_keeps_its_order() {
        let home = tempfile::tempdir().unwrap();
        let desk = tempfile::tempdir().unwrap();
        let args: Vec<OsString> = ["ragon", "exec", "hi"].map(Into::into).to_vec();
        let out = with_desk_path(args.clone(), &strings(&["exec", "hi"]), home.path(), desk.path(), false);
        assert_eq!(out[0], "ragon");
        assert_eq!(out[1], "-c");
        assert_eq!(&out[3..], &args[1..]);
        let code = tempfile::tempdir().unwrap();
        fs::write(code.path().join("Makefile"), b"").unwrap();
        assert_eq!(with_desk_path(args.clone(), &strings(&["exec", "hi"]), home.path(), code.path(), false), args);
    }

    #[test]
    fn the_windows_value_parses_back_as_a_toml_string() {
        // The value is built on text, so a Windows layout can be checked on any host.
        let value = shell_path::desk_path(r"C:\Users\u\.ragon\desk", Some(r"C:\Windows"), Platform::Windows);
        let setting = shell_path::config_setting(&value);
        let (key, text) = setting.split_once('=').unwrap();
        assert_eq!(key, shell_path::POLICY_KEY);
        let table: toml::Table = toml::from_str(&format!("v = {text}")).unwrap();
        assert_eq!(table["v"].as_str().unwrap(), r"C:\Users\u\.ragon\desk\bin;C:\Users\u\.ragon\desk\Scripts;C:\Users\u\.ragon\desk\extra\Scripts;C:\Windows");
    }
}
