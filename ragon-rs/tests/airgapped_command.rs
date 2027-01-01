//! `ragon airgapped` and `/airgapped` run through their real code, down to the file on disk.
//!
//! This test executable is its own `ragon`: called with `--airgapped-cli` it runs the launcher's
//! `ragon airgapped …` (`airgapped::run_cli`), and with `--airgapped-slash` the step the terminal
//! session takes for `/airgapped …` (`airgapped::command`, patch 0019). Each case starts it in a
//! disposable home with a runtime folder of its own, so no case touches the machine's level, and
//! reads what the command printed, its exit code and the files it wrote.
//!
//! Tracker #3163 (status text), #3171 (`--cwd`), #3175 (`--sealed-by`), #3180 (`on` and `off`),
//! #3185 (the status in a session), #3192 (`default on` and `default off`) and #4629 (the exit code
//! of a `default on` that is refused or not saved).

#[cfg(test)]
#[allow(unused_extern_crates)]
extern crate ragon_test_home_macros;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

#[path = "support/own_main.rs"]
mod own_main;

/// The thread the slash cases type into: a UUID's characters, as Codex gives them.
const THREAD: &str = "0b1c2d3e-0000-4000-8000-000000000001";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--airgapped-cli") => {
            std::process::exit(ragon_launcher::airgapped::run_cli(&args[1..]))
        }
        // `--airgapped-slash <thread> <text>`: the lines the session shows for `/airgapped <text>`.
        Some("--airgapped-slash") => {
            for line in ragon_launcher::airgapped::command(Some(&args[1]), &args[2]) {
                println!("{line}");
            }
            std::process::exit(0);
        }
        // `--airgapped-session <thread>`: a session that turns itself `on` and then asks, as its own
        // child processes, what a command of its would be told: with its pid and with another one.
        Some("--airgapped-session") => {
            for line in ragon_launcher::airgapped::command(Some(&args[1]), "on") {
                eprintln!("{line}");
            }
            for pid in [std::process::id(), std::process::id() + 1] {
                println!("{pid}");
                std::io::stdout().flush().unwrap();
                let asked = Command::new(std::env::current_exe().unwrap())
                    .args(["--airgapped-cli", "--json", "--sealed-by", &pid.to_string()])
                    .status()
                    .unwrap();
                assert!(asked.success(), "{asked:?}");
            }
            std::process::exit(0);
        }
        _ => {}
    }
    let tests: &[(&str, fn())] = &[
        #[cfg(target_os = "linux")]
        (
            "/airgapped can check the seal with HOME under /tmp",
            slash_on_and_off_with_temporary_home,
        ),
        (
            "/airgapped on and off write the session's level and the hold",
            slash_on_and_off,
        ),
        (
            "/airgapped shows the level in force and how to change it",
            slash_status,
        ),
        (
            "/airgapped default on and default off write the saved default",
            slash_default,
        ),
        (
            "the status names the level and its source at each level and exits 0",
            status_at_each_level,
        ),
        (
            "a word the command does not know is a usage error with exit 2",
            usage_error,
        ),
        (
            "--cwd judges the folder's own policy, not the user default",
            json_cwd,
        ),
        (
            "--sealed-by holds on for the process that wrote the seal and for no other",
            json_sealed_by,
        ),
        (
            "a default that is refused or not saved exits 1 and says why, and one saved exits 0",
            default_refused_or_not_saved,
        ),
    ];
    own_main::run(tests);
}

/// A disposable home, runtime folder and working folder.
struct Sandbox {
    root: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        // Not under /tmp: a sandboxed command can write there, so no seal could be kept beside it.
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let base = home
            .map(PathBuf::from)
            .into_iter()
            .chain(std::iter::once(target))
            .find(|path| {
                path.is_absolute()
                    && (!cfg!(unix) || !ragon_airgapped::within(path, &[PathBuf::from("/tmp")]))
            })
            .expect("the seal fixture needs HOME or a Cargo test temp directory outside /tmp");
        let root = tempfile::Builder::new()
            .prefix("ragon-airgapped-command-")
            .tempdir_in(base)
            .unwrap();
        for dir in ["home", "run", "tmp", "work"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        Sandbox { root }
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn work(&self) -> PathBuf {
        self.root.path().join("work")
    }

    fn config(&self) -> PathBuf {
        self.home().join(".config/dreamference/config.toml")
    }

    fn session_file(&self) -> PathBuf {
        self.home().join(".ragon/airgapped").join(THREAD)
    }

    fn seal_file(&self) -> PathBuf {
        // Windows keeps seals under `%LOCALAPPDATA%\Ragon`, the others in the runtime directory.
        let runtime = self.root.path().join("run");
        let runtime = if cfg!(windows) {
            runtime.join("Ragon")
        } else {
            runtime
        };
        runtime.join("ragon-airgapped").join(THREAD)
    }

    /// On Windows `on` is refused unless the elevated sandbox is selected and set up, and its set-up
    /// needs an administrator. First the refusal is checked in this home, which has none; then the
    /// home gets what the set-up leaves for Codex to check: the choice and the two records.
    /// No command runs in these cases, so nothing here stands for the sandbox's own enforcement.
    #[cfg(windows)]
    fn set_up_windows_sandbox(&self) {
        for text in ["on", "default on"] {
            let said = self.slash(text);
            assert!(
                said.starts_with("Airgapped not changed: no Windows sandbox is set up"),
                "{text}: {said}"
            );
            assert!(!self.session_file().exists() && !self.seal_file().exists());
            assert!(!self.config().exists(), "{text} wrote the default");
        }
        let home = self.home().join(".ragon");
        let version = codex_windows_sandbox::SETUP_VERSION;
        let user = |name: &str| format!(r#"{{"username":"{name}","password":""}}"#);
        let (offline, online) = ("stand-in-offline", "stand-in-online");
        for (file, text) in [
            (
                "config.toml",
                "[windows]\nsandbox = \"elevated\"\n".to_string(),
            ),
            (
                ".sandbox/setup_marker.json",
                format!(
                    r#"{{"version":{version},"offline_username":"{offline}","online_username":"{online}"}}"#
                ),
            ),
            (
                ".sandbox-secrets/sandbox_users.json",
                format!(
                    r#"{{"version":{version},"offline":{},"online":{}}}"#,
                    user(offline),
                    user(online)
                ),
            ),
        ] {
            let path = home.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        assert!(
            ragon_launcher::airgapped::windows_sandbox_set_up(&home),
            "Codex does not take the stand-in for a set-up sandbox"
        );
    }

    #[cfg(not(windows))]
    fn set_up_windows_sandbox(&self) {}

    fn write_config(&self, text: &str) {
        std::fs::create_dir_all(self.config().parent().unwrap()).unwrap();
        std::fs::write(self.config(), text).unwrap();
    }

    fn command(&self, args: &[&str], cwd: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        for key in ["PATH", "LANG", "LC_ALL", "LD_LIBRARY_PATH", "SystemRoot"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        let home = self.home();
        command
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("CODEX_HOME", home.join(".ragon"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_RUNTIME_DIR", self.root.path().join("run"))
            .env("LOCALAPPDATA", self.root.path().join("run"))
            .env("TMPDIR", self.root.path().join("tmp"))
            // Inside a session's sandbox `/airgapped on` does not ask this machine's user namespaces.
            .env("CODEX_SANDBOX", "seatbelt")
            .current_dir(cwd)
            .args(args);
        command
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.cli_in(args, &self.work())
    }

    fn cli_in(&self, args: &[&str], cwd: &Path) -> Output {
        let mut all = vec!["--airgapped-cli"];
        all.extend(args);
        self.command(&all, cwd)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn slash(&self, text: &str) -> String {
        let out = self
            .command(&["--airgapped-slash", THREAD, text], &self.work())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// `ragon airgapped --json …`, parsed: (level, tier).
    fn json(&self, args: &[&str]) -> (String, String) {
        let mut all = vec!["--json"];
        all.extend(args);
        let out = self.cli(&all);
        let text = String::from_utf8(out.stdout.clone()).unwrap();
        assert!(out.status.success(), "{out:?}");
        level_and_tier(&text)
    }
}

fn level_and_tier(json: &str) -> (String, String) {
    let field = |name: &str| {
        let after = json
            .split(&format!("\"{name}\":\""))
            .nth(1)
            .unwrap_or_else(|| panic!("no {name} in {json}"));
        after.split('"').next().unwrap().to_string()
    };
    (field("level"), field("tier"))
}

fn text(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// macOS fixes a session's network when ragon starts, so its `/airgapped on` changes no session and
/// writes no seal (`LEVEL_FIXED_AT_LAUNCH`).
fn level_changes_in_place(what: &str) -> bool {
    if cfg!(target_os = "macos") {
        eprintln!("skipped on macOS: {what}");
        return false;
    }
    true
}

fn status_at_each_level() {
    let b = Sandbox::new();
    // Nothing set: the default.
    let out = b.cli(&[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.starts_with("Airgapped: off (default)\n"), "{said}");
    assert!(
        said.contains("off") && said.contains("← in force"),
        "{said}"
    );
    assert!(!said.contains("NOT ENFORCED"), "{said}");

    // The user's file says on: the level, the file it came from, and what is not enforced.
    b.write_config("ragon_airgapped = \"on\"\n");
    let out = b.cli(&[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    let first = said.lines().next().unwrap();
    assert!(
        first.starts_with("Airgapped: on (ragon_airgapped in ") && first.ends_with("config.toml)"),
        "{said}"
    );
    assert!(said.contains("NOT ENFORCED for: Full Access"), "{said}");
    let in_force: Vec<&str> = said
        .lines()
        .filter(|line| line.ends_with("← in force"))
        .collect();
    assert_eq!(in_force.len(), 1, "{said}");
    assert!(in_force[0].trim_start().starts_with("on "), "{said}");

    // The environment is read before the file.
    let mut command = b.command(&["--airgapped-cli"], &b.work());
    let out = command
        .env("DREAMFERENCE_RAGON_AIRGAPPED", "off")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(
        said.starts_with("Airgapped: off (DREAMFERENCE_RAGON_AIRGAPPED)\n"),
        "{said}"
    );
}

fn usage_error() {
    let b = Sandbox::new();
    let out = b.cli(&["bogus"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        text(&out).starts_with("Usage: ragon airgapped"),
        "{}",
        text(&out)
    );
    let out = b.cli(&["--json", "--cwd"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

fn json_cwd() {
    let b = Sandbox::new();
    b.write_config("ragon_airgapped = \"off\"\n");
    let folder = b.root.path().join("work/strict");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("dreamference.toml"),
        "ragon_airgapped = \"on\"\n",
    )
    .unwrap();
    let elsewhere = b.root.path().join("work/plain");
    std::fs::create_dir_all(&elsewhere).unwrap();

    let named = |dir: &Path| b.json(&["--cwd", dir.to_str().unwrap()]);
    assert_eq!(
        named(&folder),
        ("on".into(), "config".into()),
        "the folder's own policy"
    );
    assert_eq!(
        named(&elsewhere),
        ("off".into(), "config".into()),
        "the user's default"
    );
    // Run from the strict folder without --cwd the same answer comes from the process's own folder,
    // so the option is what moves the question.
    let out = b.cli_in(&["--json"], &folder);
    assert!(text(&out).contains("\"level\":\"on\""), "{}", text(&out));
}

fn json_sealed_by() {
    if !level_changes_in_place("no session writes a seal, so there is none to ask about") {
        return;
    }
    let b = Sandbox::new();
    b.set_up_windows_sandbox();
    b.write_config("ragon_airgapped = \"off\"\n");
    let out = b
        .command(&["--airgapped-session", THREAD], &b.work())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let said = text(&out);
    let lines: Vec<&str> = said.lines().collect();
    let [own, by_own, other, by_other] = lines[..] else {
        panic!("two pids and two answers: {out:?}")
    };
    assert_eq!(
        std::fs::read_to_string(b.seal_file()).unwrap().trim(),
        own,
        "the seal names its writer: {other}"
    );

    // Asked by the sealing process's child about that process: the level stays on, held by the seal.
    assert_eq!(
        level_and_tier(by_own),
        ("on".into(), "sealed".into()),
        "{out:?}"
    );
    // Any other pid, and no pid, leave the user's default.
    assert_eq!(
        level_and_tier(by_other),
        ("off".into(), "config".into()),
        "{out:?}"
    );
    assert_eq!(b.json(&[]), ("off".into(), "config".into()));
}

#[cfg(target_os = "linux")]
fn slash_on_and_off_with_temporary_home() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .env("HOME", home.path())
        .args([
            "--exact",
            "/airgapped on and off write the session's level and the hold",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(" ... ok"),
        "{out:?}"
    );
}

fn slash_on_and_off() {
    if !level_changes_in_place("`/airgapped on` and `off` change no running session") {
        return;
    }
    let b = Sandbox::new();
    b.set_up_windows_sandbox();
    let said = b.slash("on");
    assert!(
        said.starts_with(
            "Airgapped: on for this session, from the next command the agent starts.\n"
        ),
        "{said}"
    );
    assert!(
        said.contains("Sandboxed commands now run with no network."),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "on\n");
    assert!(b.seal_file().is_file(), "on is held by a seal");
    assert_eq!(
        b.json(&["--thread", THREAD]),
        ("on".into(), "sealed".into())
    );

    let said = b.slash("off");
    assert!(
        said.starts_with(
            "Airgapped: off for this session, from the next command the agent starts."
        ),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "off\n");
    assert!(!b.seal_file().exists(), "off lifts the hold");
    assert_eq!(
        b.json(&["--thread", THREAD]),
        ("off".into(), "session".into())
    );
}

fn slash_status() {
    let b = Sandbox::new();
    if cfg!(target_os = "macos") {
        // The session's level is the one it was started with: the saved default.
        b.write_config("ragon_airgapped = \"on\"\n");
        let said = b.slash("");
        assert!(
            said.starts_with("Airgapped: on (ragon_airgapped in "),
            "{said}"
        );
        assert!(
            said.contains(
                "Change: ragon airgapped default <level>, then restart ragon (on macOS the level is set when ragon starts)."
            ),
            "{said}"
        );
        return;
    }
    b.set_up_windows_sandbox();
    b.slash("on");
    let said = b.slash("");
    let lines: Vec<&str> = said.lines().collect();
    assert!(
        lines[0].starts_with("Airgapped: on (this session"),
        "{said}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.trim_start().starts_with("on ") && l.ends_with("← in force")),
        "{said}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("NOT ENFORCED for: Full Access")),
        "{said}"
    );
    assert!(
        said.contains(
            "Change: /airgapped on (this session) or /airgapped default on (new sessions)."
        ),
        "{said}"
    );

    b.slash("off");
    let said = b.slash("");
    assert!(
        said.starts_with("Airgapped: off (this session)\n"),
        "{said}"
    );
    assert!(!said.contains("NOT ENFORCED"), "{said}");
    assert!(
        said.lines()
            .any(|l| l.trim_start().starts_with("off ") && l.ends_with("← in force")),
        "{said}"
    );
}

fn slash_default() {
    let b = Sandbox::new();
    b.set_up_windows_sandbox();
    b.write_config("model = \"keep-me\"\n\n[tables]\nkey = 1\n");
    let said = b.slash("default on");
    assert!(
        said.starts_with("Airgapped: on for new sessions (ragon_airgapped in "),
        "{said}"
    );
    let saved = std::fs::read_to_string(b.config()).unwrap();
    assert!(saved.contains("ragon_airgapped = \"on\""), "{saved}");
    assert!(
        saved.contains("model = \"keep-me\"") && saved.contains("[tables]"),
        "the other keys stay: {saved}"
    );
    assert!(
        saved.find("ragon_airgapped").unwrap() < saved.find("[tables]").unwrap(),
        "above the tables: {saved}"
    );
    // A new session starts at the saved default.
    assert_eq!(b.json(&[]), ("on".into(), "config".into()));
    // Typed in a session, it sets that session too, except on macOS, which says it cannot.
    if cfg!(target_os = "macos") {
        assert!(
            said.contains("until ragon restarts") && !b.session_file().exists(),
            "{said}"
        );
    } else {
        assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "on\n");
    }

    b.slash("default off");
    let saved = std::fs::read_to_string(b.config()).unwrap();
    assert!(
        saved.contains("ragon_airgapped = \"off\"") && !saved.contains("\"on\""),
        "{saved}"
    );
    if !cfg!(target_os = "macos") {
        assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "off\n");
    }
    assert_eq!(b.json(&[]), ("off".into(), "config".into()));
}

/// `ragon airgapped default on` that is refused, or whose file cannot be read, parsed or written,
/// ends with exit 1 and says why, and leaves the file as it was; a script must not take it for an
/// air gap that is on (tracker #4629).
fn default_refused_or_not_saved() {
    let b = Sandbox::new();
    let refused = |out: &Output, first: &str| {
        let said = text(out);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(said.starts_with(first), "{said}");
    };
    if cfg!(windows) {
        // This home has no Windows sandbox set up, so `on` is refused there, on purpose.
        let out = b.cli(&["default", "on"]);
        refused(&out, "Airgapped not changed: no Windows sandbox is set up");
        assert!(!b.config().exists(), "the refusal wrote the default");
        assert_eq!(b.json(&[]), ("off".into(), "default".into()));
    }
    b.set_up_windows_sandbox();

    // A file that is not text is not taken for an empty one and written over.
    let unreadable: &[u8] = b"model = \"keep-me\"\n\xff\xfe\n";
    std::fs::create_dir_all(b.config().parent().unwrap()).unwrap();
    std::fs::write(b.config(), unreadable).unwrap();
    refused(&b.cli(&["default", "on"]), "Could not read ");
    assert_eq!(std::fs::read(b.config()).unwrap(), unreadable);

    // A file that is not TOML is left as it is.
    b.write_config("model = [\n");
    refused(&b.cli(&["default", "on"]), "Could not update ");
    assert_eq!(std::fs::read_to_string(b.config()).unwrap(), "model = [\n");

    // A folder the file cannot be written in (POSIX permissions; root writes there all the same).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        b.write_config("model = \"keep-me\"\n");
        let folder = b.config().parent().unwrap().to_path_buf();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        let probe = folder.join("probe");
        if std::fs::write(&probe, "").is_ok() {
            let _ = std::fs::remove_file(&probe);
            eprintln!("skipped as root: a read-only folder is still written");
        } else {
            refused(&b.cli(&["default", "on"]), "Could not write ");
            assert_eq!(
                std::fs::read_to_string(b.config()).unwrap(),
                "model = \"keep-me\"\n"
            );
        }
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Where it can be saved, it is, and the exit is 0.
    b.write_config("model = \"keep-me\"\n");
    let out = b.cli(&["default", "on"]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.starts_with("Airgapped: on for new sessions"), "{said}");
    assert_eq!(b.json(&[]), ("on".into(), "config".into()));
}
