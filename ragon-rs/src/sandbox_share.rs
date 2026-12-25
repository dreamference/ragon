//! The elevated Windows sandbox on a PC with several users (WINDOWS_ARM §23.4 W11).
//!
//! The elevated sandbox runs commands as two machine-wide accounts, `CodexSandboxOffline` and
//! `CodexSandboxOnline`. Each user's setup (`ragon sandbox setup --elevated`, which `install.ps1`'s
//! elevated step runs) gives both accounts fresh random passwords and keeps them, protected with
//! machine-scope DPAPI, in that user's `CODEX_HOME\.sandbox-secrets\sandbox_users.json`. So the
//! second user's setup changed the passwords the first user's file still held: every other user's
//! elevated sandbox then failed to log on, and asked for an administrator again, whose setup broke
//! the next one. Seen on the test PC: one test user's setup broke the other's and the owner's.
//!
//! What the launcher does, without a Codex patch: it runs an elevated setup as a child, and when it
//! succeeds, writes the new passwords file into the `.sandbox-secrets` of every user on this PC who
//! already has one (their `~\.ragon`), in place, so that file keeps its own ACL. Nobody who
//! had not set up learns the passwords: only files that exist are rewritten, and only when they
//! name the same two accounts. A folder or file that is a link or junction is skipped, so a user
//! cannot point the administrator's write somewhere else. A `CODEX_HOME` outside `~\.ragon`
//! is not found; such a user runs setup again.
//!
//! The accounts' network filters are the machine's too, and each user's `.sandbox\setup_marker.json`
//! says which ones that user's Codex believes in place. So the new settings go into the marker first:
//! an air-gapped command then sees that they are not its own and has them closed again (tracker
//! #2833). A user whose marker cannot be brought up to date does not get the passwords either, and
//! so cannot log on past a filter nobody told them about.

use std::path::Path;
use std::path::PathBuf;

/// Set for the child the launcher runs the setup as, so the child does not wrap itself again.
pub const CHILD_ENV: &str = "DREAMFERENCE_RAGON_SANDBOX_SETUP_CHILD";

/// The passwords file, relative to a `CODEX_HOME`.
const SECRETS_FILE: [&str; 2] = [".sandbox-secrets", "sandbox_users.json"];

/// What a setup last did, relative to a `CODEX_HOME`, and its fields for the accounts' network filters.
const MARKER_FILE: [&str; 2] = [".sandbox", "setup_marker.json"];
const NETWORK_FIELDS: [&str; 2] = ["proxy_ports", "allow_local_binding"];

/// Whether `user_args`, with the subcommand at `index`, are an elevated sandbox setup.
pub fn is_elevated_setup(user_args: &[String], index: usize) -> bool {
    user_args.get(index).map(String::as_str) == Some("sandbox")
        && user_args.get(index + 1).map(String::as_str) == Some("setup")
        && user_args.iter().skip(index + 2).any(|arg| arg == "--elevated")
}

/// The `CODEX_HOME` the setup writes: its `--codex-home`, else the environment's, else the default.
pub fn codex_home_of(user_args: &[String], from_env: Option<PathBuf>, default: Option<PathBuf>) -> Option<PathBuf> {
    let mut args = user_args.iter();
    while let Some(arg) = args.next() {
        if arg == "--codex-home" {
            return args.next().map(PathBuf::from);
        }
        if let Some(value) = arg.strip_prefix("--codex-home=") {
            return Some(PathBuf::from(value));
        }
    }
    from_env.or(default)
}

/// The two account names a passwords file holds, if it is one.
fn accounts(text: &[u8]) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_slice(text).ok()?;
    let name = |key: &str| value.get(key)?.get("username")?.as_str().map(str::to_string);
    Some((name("offline")?, name("online")?))
}

/// Whether `path` or any of its parents below `stop` is a link or junction.
fn through_a_link(path: &Path, stop: &Path) -> bool {
    path.ancestors()
        .take_while(|here| *here != stop)
        .any(|here| std::fs::symlink_metadata(here).map(|meta| meta.file_type().is_symlink()).unwrap_or(true))
}

/// The other users' passwords files under `profiles` (each `<profile>\.ragon\…`) that name the
/// same accounts as `source`, skipping `source_home` and anything reached through a link.
pub fn targets(profiles: &Path, source_home: &Path, source: &[u8]) -> Vec<PathBuf> {
    let Some(wanted) = accounts(source) else { return Vec::new() };
    let source_file = SECRETS_FILE.iter().fold(source_home.to_path_buf(), |path, part| path.join(part));
    let Ok(entries) = std::fs::read_dir(profiles) else { return Vec::new() };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .map(|profile| SECRETS_FILE.iter().fold(profile.join(".ragon"), |path, part| path.join(part)))
        .filter(|file| file.is_file() && !same_file(file, &source_file))
        .filter(|file| !through_a_link(file, profiles))
        .filter(|file| std::fs::read(file).ok().and_then(|text| accounts(&text)).as_ref() == Some(&wanted))
        .collect();
    found.sort();
    found
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn write_in_place(file: &Path, text: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    // Truncating, so the file keeps its ACL.
    std::fs::OpenOptions::new().write(true).truncate(true).open(file)?.write_all(text)
}

/// Brings the marker in `home` up to the network settings of `source`, the marker of the setup that
/// just ran. A home without a readable marker needs none: its next command runs the setup anyway.
fn share_network(source: Option<&serde_json::Value>, home: &Path, profiles: &Path) -> std::io::Result<()> {
    let file = MARKER_FILE.iter().fold(home.to_path_buf(), |path, part| path.join(part));
    let text = match std::fs::read(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let Ok(serde_json::Value::Object(mut marker)) = serde_json::from_slice(&text) else { return Ok(()) };
    if through_a_link(&file, profiles) {
        return Err(std::io::Error::other("its setup marker is reached through a link"));
    }
    let before = marker.clone();
    for field in NETWORK_FIELDS {
        let value = source.and_then(|source| source.get(field)).ok_or_else(|| std::io::Error::other("this setup's network settings could not be read"))?;
        marker.insert(field.to_string(), value.clone());
    }
    if marker == before {
        return Ok(());
    }
    write_in_place(&file, &serde_json::to_vec_pretty(&marker)?)
}

/// Gives what the setup in `codex_home` just made to every other user under `profiles` set up before.
/// Returns how many got it and a line for each that could not.
pub fn share(profiles: &Path, codex_home: &Path) -> (usize, Vec<String>) {
    let source_file = SECRETS_FILE.iter().fold(codex_home.to_path_buf(), |path, part| path.join(part));
    let Ok(source) = std::fs::read(&source_file) else { return (0, Vec::new()) };
    let marker_file = MARKER_FILE.iter().fold(codex_home.to_path_buf(), |path, part| path.join(part));
    let marker = std::fs::read(marker_file).ok().and_then(|text| serde_json::from_slice(&text).ok());
    let mut written = 0;
    let mut failed = Vec::new();
    for file in targets(profiles, codex_home, &source) {
        // `<home>/.sandbox-secrets/sandbox_users.json`.
        let Some(home) = file.ancestors().nth(SECRETS_FILE.len()) else { continue };
        match share_network(marker.as_ref(), home, profiles).and_then(|()| write_in_place(&file, &source)) {
            Ok(()) => written += 1,
            Err(err) => failed.push(format!("{}: {err}", file.display())),
        }
    }
    (written, failed)
}

/// Runs the elevated setup as a child, then shares its passwords with the users already set up.
/// Returns the setup's exit code.
pub fn run(user_args: &[String]) -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("❌ could not find the running ragon");
        return 1;
    };
    let status = std::process::Command::new(&exe).args(user_args).env(CHILD_ENV, "1").status();
    let code = match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!("❌ could not run the sandbox setup: {err}");
            return 1;
        }
    };
    if code != 0 {
        return code;
    }
    let home = ragon_node_locator::home_dir();
    let Some(codex_home) = codex_home_of(user_args, std::env::var_os("CODEX_HOME").map(PathBuf::from), home.as_ref().map(|home| home.join(".ragon"))) else {
        return code;
    };
    let Some(profiles) = home.as_deref().and_then(Path::parent) else {
        return code;
    };
    let (written, failed) = share(profiles, &codex_home);
    if written > 0 {
        println!("The sandbox accounts' new passwords were given to {written} other user(s) of this PC set up before, so their sandbox keeps working.");
    }
    for line in failed {
        eprintln!("⚠️  Could not give the sandbox accounts' new passwords to {line}; that user runs ragon sandbox setup again.");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    const FILE: &str = r#"{"version":5,"offline":{"username":"CodexSandboxOffline","password":"bmV3"},"online":{"username":"CodexSandboxOnline","password":"bmV3"}}"#;
    const OLD: &str = r#"{"version":5,"offline":{"username":"CodexSandboxOffline","password":"b2xk"},"online":{"username":"CodexSandboxOnline","password":"b2xk"}}"#;

    #[test]
    fn only_an_elevated_setup_is_wrapped() {
        assert!(is_elevated_setup(&args("sandbox setup --elevated --user pc\\a"), 0));
        assert!(is_elevated_setup(&args("-c x=1 sandbox setup --user pc\\a --elevated"), 2));
        assert!(!is_elevated_setup(&args("sandbox setup"), 0));
        assert!(!is_elevated_setup(&args("sandbox -- cmd /c echo --elevated"), 0));
        assert!(!is_elevated_setup(&args("exec --elevated"), 0));
    }

    #[test]
    fn the_codex_home_is_the_flag_then_the_environment_then_the_default() {
        let env = Some(PathBuf::from("env"));
        let default = Some(PathBuf::from("default"));
        assert_eq!(codex_home_of(&args("sandbox setup --elevated --codex-home C:\\h"), env.clone(), default.clone()), Some(PathBuf::from("C:\\h")));
        assert_eq!(codex_home_of(&args("sandbox setup --codex-home=C:\\h2"), env.clone(), default.clone()), Some(PathBuf::from("C:\\h2")));
        assert_eq!(codex_home_of(&args("sandbox setup"), env.clone(), default.clone()), env);
        assert_eq!(codex_home_of(&args("sandbox setup"), None, default.clone()), default);
    }

    fn secrets(profile: &Path, text: &str) -> PathBuf {
        let dir = profile.join(".ragon").join(".sandbox-secrets");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sandbox_users.json");
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn the_new_passwords_go_to_users_already_set_up_and_nowhere_else() {
        let root = std::env::temp_dir().join(format!("ragon-sandbox-share-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let admin = root.join("admin");
        let source = secrets(&admin, FILE);
        let earlier = secrets(&root.join("earlier"), OLD);
        let other_accounts = secrets(&root.join("other"), r#"{"offline":{"username":"X"},"online":{"username":"Y"}}"#);
        let not_json = secrets(&root.join("broken"), "not json");
        std::fs::create_dir_all(root.join("never").join(".ragon")).unwrap();
        let files = targets(&root, &admin.join(".ragon"), FILE.as_bytes());
        assert_eq!(files, vec![earlier.clone()]);
        // The other user set up before has no marker: their next command runs the setup anyway.
        assert_eq!(share(&root, &admin.join(".ragon")), (1, vec![]));
        assert!(!root.join("earlier").join(".ragon").join(".sandbox").exists());
        assert_eq!(std::fs::read_to_string(&earlier).unwrap(), FILE);
        assert!(std::fs::read_to_string(&other_accounts).unwrap().contains("\"X\""));
        assert_eq!(std::fs::read_to_string(&not_json).unwrap(), "not json");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), FILE);
        assert!(!root.join("never").join(".ragon").join(".sandbox-secrets").exists());
        assert!(targets(&root, &admin.join(".ragon"), b"not json").is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn marker(profile: &Path, network: &str) -> PathBuf {
        let dir = profile.join(".ragon").join(".sandbox");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("setup_marker.json");
        std::fs::write(&file, format!(r#"{{"version":1005,"offline_username":"CodexSandboxOffline",{network}}}"#)).unwrap();
        file
    }

    const CLOSED: &str = r#""proxy_ports":[],"allow_local_binding":false"#;

    /// The two accounts' network filters are the machine's, so a user whose marker still names the
    /// old ones would log on with the new password and never close them again (tracker #2833).
    #[test]
    fn a_user_who_gets_the_new_passwords_also_learns_the_new_network_settings() {
        let root = std::env::temp_dir().join(format!("ragon-sandbox-share-network-{}", std::process::id()));
        for network in [r#""proxy_ports":[3128],"allow_local_binding":false"#, r#""proxy_ports":[],"allow_local_binding":true"#] {
            let _ = std::fs::remove_dir_all(&root);
            let (bob, alice) = (root.join("bob"), root.join("alice"));
            secrets(&bob, FILE);
            marker(&bob, network);
            let passwords = secrets(&alice, OLD);
            let known = marker(&alice, CLOSED);
            assert_eq!(share(&root, &bob.join(".ragon")), (1, vec![]));
            assert_eq!(std::fs::read_to_string(&passwords).unwrap(), FILE);
            let known: serde_json::Value = serde_json::from_slice(&std::fs::read(&known).unwrap()).unwrap();
            let wanted: serde_json::Value = serde_json::from_str(&format!(r#"{{"version":1005,"offline_username":"CodexSandboxOffline",{network}}}"#)).unwrap();
            assert_eq!(known, wanted);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_user_whose_marker_cannot_follow_does_not_get_the_passwords() {
        let root = std::env::temp_dir().join(format!("ragon-sandbox-share-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (bob, alice) = (root.join("bob"), root.join("alice"));
        // This setup's own marker is missing, so nobody knows which filters are in place.
        secrets(&bob, FILE);
        let passwords = secrets(&alice, OLD);
        let known = marker(&alice, CLOSED);
        let before = std::fs::read_to_string(&known).unwrap();
        let (written, failed) = share(&root, &bob.join(".ragon"));
        assert_eq!((written, failed.len()), (0, 1), "{failed:?}");
        assert_eq!(std::fs::read_to_string(&passwords).unwrap(), OLD);
        assert_eq!(std::fs::read_to_string(&known).unwrap(), before);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_marker_behind_a_link_is_not_written_and_that_user_gets_no_passwords() {
        let root = std::env::temp_dir().join(format!("ragon-sandbox-share-marker-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (bob, alice, elsewhere) = (root.join("p").join("bob"), root.join("p").join("alice"), root.join("elsewhere"));
        secrets(&bob, FILE);
        marker(&bob, r#""proxy_ports":[3128],"allow_local_binding":false"#);
        let passwords = secrets(&alice, OLD);
        let outside = marker(&elsewhere, CLOSED);
        let before = std::fs::read_to_string(&outside).unwrap();
        std::os::unix::fs::symlink(elsewhere.join(".ragon").join(".sandbox"), alice.join(".ragon").join(".sandbox")).unwrap();
        assert_eq!(share(&root.join("p"), &bob.join(".ragon")).0, 0);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&passwords).unwrap(), OLD);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_reached_through_a_link_is_skipped() {
        let root = std::env::temp_dir().join(format!("ragon-sandbox-share-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profiles = root.join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        let elsewhere = root.join("elsewhere");
        secrets(&elsewhere, OLD);
        std::fs::create_dir_all(profiles.join("linked")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join(".ragon"), profiles.join("linked").join(".ragon")).unwrap();
        assert!(targets(&profiles, &root.join("admin").join(".ragon"), FILE.as_bytes()).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
