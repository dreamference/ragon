//! `ragon airgapped` and `/airgapped` run through their real code, down to the file on disk.
//!
//! This test executable is its own `ragon`: called with `--airgapped-cli` it runs the launcher's
//! `ragon airgapped …` (`airgapped::run_cli`), and with `--airgapped-slash` the step the terminal
//! session takes for `/airgapped …` (`airgapped::command`, patch 0019). Each case starts it in a
//! disposable home with a runtime folder of its own, so no case touches the machine's level, and
//! reads what the command printed, its exit code and the files it wrote.
//!
//! Tracker #3163 (status text), #3171 (`--cwd`), #3175 (`--sealed-by`), #3180 (`on` and `off`),
//! #3185 (the status in a session) and #3192 (`default on` and `default off`).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

#[path = "support/own_main.rs"]
mod own_main;

/// The thread the slash cases type into: a UUID's characters, as Codex gives them.
const THREAD: &str = "0b1c2d3e-0000-4000-8000-000000000001";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--airgapped-cli") => std::process::exit(ragon_launcher::airgapped::run_cli(&args[1..])),
        // `--airgapped-slash <thread> <text>`: the lines the session shows for `/airgapped <text>`.
        Some("--airgapped-slash") => {
            for line in ragon_launcher::airgapped::command(Some(&args[1]), &args[2]) {
                println!("{line}");
            }
            std::process::exit(0);
        }
        // The same, then stays alive until its input closes: a session that holds its seal.
        Some("--airgapped-slash-hold") => {
            for line in ragon_launcher::airgapped::command(Some(&args[1]), &args[2]) {
                println!("{line}");
            }
            println!("held");
            std::io::stdout().flush().unwrap();
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            std::process::exit(0);
        }
        _ => {}
    }
    let tests: &[(&str, fn())] = &[
        ("/airgapped on and off write the session's level and the hold", slash_on_and_off),
        ("/airgapped shows the level in force and how to change it", slash_status),
        ("/airgapped default on and default off write the saved default", slash_default),
        ("the status names the level and its source at each level and exits 0", status_at_each_level),
        ("a word the command does not know is a usage error with exit 2", usage_error),
        ("--cwd judges the folder's own policy, not the user default", json_cwd),
        ("--sealed-by holds on for the process that wrote the seal and for no other", json_sealed_by),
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
        let base = PathBuf::from(std::env::var_os("HOME").expect("HOME names a folder outside /tmp"));
        let root = tempfile::Builder::new().prefix("ragon-airgapped-command-").tempdir_in(base).unwrap();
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
        self.root.path().join("run/ragon-airgapped").join(THREAD)
    }

    fn write_config(&self, text: &str) {
        std::fs::create_dir_all(self.config().parent().unwrap()).unwrap();
        std::fs::write(self.config(), text).unwrap();
    }

    fn command(&self, args: &[&str], cwd: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.env_clear();
        for key in ["PATH", "LANG", "LC_ALL", "LD_LIBRARY_PATH"] {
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
        self.command(&all, cwd).stdin(Stdio::null()).output().unwrap()
    }

    fn slash(&self, text: &str) -> String {
        let out = self.command(&["--airgapped-slash", THREAD, text], &self.work()).stdin(Stdio::null()).output().unwrap();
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
        let field = |name: &str| {
            let after = text.split(&format!("\"{name}\":\"")).nth(1).unwrap_or_else(|| panic!("no {name} in {text}"));
            after.split('"').next().unwrap().to_string()
        };
        (field("level"), field("tier"))
    }
}

fn text(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn linux_only() -> bool {
    // Elsewhere a session's level is fixed when ragon starts, or the seal is not a file.
    if cfg!(target_os = "linux") {
        return true;
    }
    eprintln!("skipped: the session's level is changed in place only on Linux");
    false
}

fn status_at_each_level() {
    let b = Sandbox::new();
    // Nothing set: the default.
    let out = b.cli(&[]);
    let said = text(&out);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.starts_with("Airgapped: off (default)\n"), "{said}");
    assert!(said.contains("off") && said.contains("← in force"), "{said}");
    assert!(!said.contains("NOT ENFORCED"), "{said}");

    // The user's file says on: the level, the file it came from, and what is not enforced.
    b.write_config("ragon_airgapped = \"on\"\n");
    let said = text(&b.cli(&[]));
    let first = said.lines().next().unwrap();
    assert!(first.starts_with("Airgapped: on (ragon_airgapped in ") && first.ends_with("config.toml)"), "{said}");
    assert!(said.contains("NOT ENFORCED for: Full Access"), "{said}");
    let in_force: Vec<&str> = said.lines().filter(|line| line.ends_with("← in force")).collect();
    assert_eq!(in_force.len(), 1, "{said}");
    assert!(in_force[0].trim_start().starts_with("on "), "{said}");

    // The environment is read before the file.
    let mut command = b.command(&["--airgapped-cli"], &b.work());
    let out = command.env("DREAMFERENCE_RAGON_AIRGAPPED", "off").stdin(Stdio::null()).output().unwrap();
    let said = text(&out);
    assert!(said.starts_with("Airgapped: off (DREAMFERENCE_RAGON_AIRGAPPED)\n"), "{said}");
}

fn usage_error() {
    let b = Sandbox::new();
    let out = b.cli(&["bogus"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(text(&out).starts_with("Usage: ragon airgapped"), "{}", text(&out));
    let out = b.cli(&["--json", "--cwd"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

fn json_cwd() {
    let b = Sandbox::new();
    b.write_config("ragon_airgapped = \"off\"\n");
    let folder = b.root.path().join("work/strict");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("dreamference.toml"), "ragon_airgapped = \"on\"\n").unwrap();
    let elsewhere = b.root.path().join("work/plain");
    std::fs::create_dir_all(&elsewhere).unwrap();

    let named = |dir: &Path| b.json(&["--cwd", dir.to_str().unwrap()]);
    assert_eq!(named(&folder), ("on".into(), "config".into()), "the folder's own policy");
    assert_eq!(named(&elsewhere), ("off".into(), "config".into()), "the user's default");
    // Run from the strict folder without --cwd the same answer comes from the process's own folder,
    // so the option is what moves the question.
    let out = b.cli_in(&["--json"], &folder);
    assert!(text(&out).contains("\"level\":\"on\""), "{}", text(&out));
}

/// A session that holds its seal: the process that ran `/airgapped on`, still alive.
fn hold(b: &Sandbox) -> Child {
    let mut child = b
        .command(&["--airgapped-slash-hold", THREAD, "on"], &b.work())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    while lines.read_line(&mut line).unwrap() > 0 {
        if line.trim() == "held" {
            return child;
        }
        line.clear();
    }
    panic!("the session ended before it held its seal");
}

fn json_sealed_by() {
    if !linux_only() {
        return;
    }
    let b = Sandbox::new();
    b.write_config("ragon_airgapped = \"off\"\n");
    let mut parent = hold(&b);
    let pid = parent.id().to_string();
    assert_eq!(std::fs::read_to_string(b.seal_file()).unwrap().trim(), pid, "the seal names its writer");

    // Asked as the sealing process's child would: the level stays on, held by the seal.
    assert_eq!(b.json(&["--sealed-by", &pid]), ("on".into(), "sealed".into()));
    // Any other pid, and no pid, leave the user's default.
    let other = (parent.id() + 1).to_string();
    assert_eq!(b.json(&["--sealed-by", &other]), ("off".into(), "config".into()));
    assert_eq!(b.json(&[]), ("off".into(), "config".into()));
    drop(parent.stdin.take());
    parent.wait().unwrap();
}

fn slash_on_and_off() {
    if !linux_only() {
        return;
    }
    let b = Sandbox::new();
    let said = b.slash("on");
    assert!(said.starts_with("Airgapped: on for this session, from the next command the agent starts.\n"), "{said}");
    assert!(said.contains("Sandboxed commands now run with no network."), "{said}");
    assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "on\n");
    assert!(b.seal_file().is_file(), "on is held by a seal");
    assert_eq!(b.json(&["--thread", THREAD]), ("on".into(), "sealed".into()));

    let said = b.slash("off");
    assert!(said.starts_with("Airgapped: off for this session, from the next command the agent starts."), "{said}");
    assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "off\n");
    assert!(!b.seal_file().exists(), "off lifts the hold");
    assert_eq!(b.json(&["--thread", THREAD]), ("off".into(), "session".into()));
}

fn slash_status() {
    if !linux_only() {
        return;
    }
    let b = Sandbox::new();
    b.slash("on");
    let said = b.slash("");
    let lines: Vec<&str> = said.lines().collect();
    assert!(lines[0].starts_with("Airgapped: on (this session"), "{said}");
    assert!(lines.iter().any(|l| l.trim_start().starts_with("on ") && l.ends_with("← in force")), "{said}");
    assert!(lines.iter().any(|l| l.starts_with("NOT ENFORCED for: Full Access")), "{said}");
    assert!(said.contains("Change: /airgapped on (this session) or /airgapped default on (new sessions)."), "{said}");

    b.slash("off");
    let said = b.slash("");
    assert!(said.starts_with("Airgapped: off (this session)\n"), "{said}");
    assert!(!said.contains("NOT ENFORCED"), "{said}");
    assert!(said.lines().any(|l| l.trim_start().starts_with("off ") && l.ends_with("← in force")), "{said}");
}

fn slash_default() {
    if !linux_only() {
        return;
    }
    let b = Sandbox::new();
    b.write_config("model = \"keep-me\"\n\n[tables]\nkey = 1\n");
    let said = b.slash("default on");
    assert!(said.starts_with("Airgapped: on for new sessions (ragon_airgapped in "), "{said}");
    let saved = std::fs::read_to_string(b.config()).unwrap();
    assert!(saved.contains("ragon_airgapped = \"on\""), "{saved}");
    assert!(saved.contains("model = \"keep-me\"") && saved.contains("[tables]"), "the other keys stay: {saved}");
    assert!(saved.find("ragon_airgapped").unwrap() < saved.find("[tables]").unwrap(), "above the tables: {saved}");
    // A new session starts at the saved default.
    assert_eq!(b.json(&[]), ("on".into(), "config".into()));
    // Typed in a session, it sets that session too.
    assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "on\n");

    b.slash("default off");
    let saved = std::fs::read_to_string(b.config()).unwrap();
    assert!(saved.contains("ragon_airgapped = \"off\"") && !saved.contains("\"on\""), "{saved}");
    assert_eq!(std::fs::read_to_string(b.session_file()).unwrap(), "off\n");
    assert_eq!(b.json(&[]), ("off".into(), "config".into()));
}
