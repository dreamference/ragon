//! The office suite's real [`OfficeSource`]: `ragon desk setup --office` hands the install to the desk
//! tool's `_office_setup` (DESK_WORK §4.3, P1.4), after the consent this side collects. The tool
//! owns what is installed, from where and how it is checked; this side decides the one thing the
//! tool must not take from the user's words: whether the user agreed. It asks at a terminal (the
//! prompt names the size and the source the tool words) or accepts an explicit `--yes`; no terminal
//! and no `--yes`, an unreadable consent text or any other answer than `y` installs nothing.
//! `/airgapped` never reaches this code: `setup_office` refuses before it asks a source.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::env::Env;
use crate::office::{self, OfficeSource};

/// Resolve the installed bundle after setup, including on the very first invocation.
pub(crate) fn setup(env: &Env, yes: bool, platform: &str, asker: &dyn Asker) -> i32 {
    let Some(tool) = PythonTool::of(&env.desk_root()) else {
        return office::setup_office(env, &office::NotYetAvailable, &env.office_host_paths);
    };
    let source = DeskToolOffice { tool: &tool, asker, yes };
    let available: &dyn OfficeSource = match platform {
        "macos" | "windows" => &source,
        _ => &office::NotYetAvailable,
    };
    office::setup_with_discovery(env, available, || tool.installed())
}

/// What the source needs from its surroundings; tests give stand-ins.
pub trait DeskTool {
    /// Runs the desk tool with these arguments; returns its exit status.
    fn run(&self, argv: &[String]) -> i32;
    /// The consent sentence the tool words (size and source), or `None` when it cannot be read.
    fn consent_text(&self) -> Option<String>;
}

/// The question put to the user: whether there is a terminal to answer at, and the answer line.
pub trait Asker {
    /// Shows `text` and reads one answer line; `None` when there is no terminal or no answer.
    fn ask(&self, text: &str) -> Option<String>;
}

/// The office suite acquired through the desk tool.
pub struct DeskToolOffice<'a> {
    pub tool: &'a dyn DeskTool,
    pub asker: &'a dyn Asker,
    /// `--yes`: the user already agreed (in the Work view).
    pub yes: bool,
}

impl OfficeSource for DeskToolOffice<'_> {
    fn acquire(&self, _env: &Env, _desk_root: &Path) -> Result<(), String> {
        if !self.yes {
            let text = self
                .tool
                .consent_text()
                .ok_or("could not read what would be installed, so nothing was installed")?;
            let Some(answer) = self.asker.ask(&text) else {
                return Err(format!("{text}\nThis needs your answer at a terminal (or `--yes`, once you agreed in the Work view). Nothing was installed."));
            };
            if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                return Err("LibreOffice was not installed.".to_string());
            }
        }
        match self.tool.run(&["_office_setup".to_string(), "--yes".to_string()]) {
            0 => Ok(()),
            code => Err(format!("the desk tool could not install the office suite (exit {code})")),
        }
    }
}

/// The desk tool as a Python process of the desk environment.
pub struct PythonTool {
    pub python: std::path::PathBuf,
    pub script: std::path::PathBuf,
}

impl PythonTool {
    /// The tool of the environment under `desk_root`; `None` when it is not installed.
    pub fn of(desk_root: &Path) -> Option<PythonTool> {
        let python = desk_root.join(if cfg!(windows) { "python/python.exe" } else { "python/bin/python3" });
        let script = desk_root.join("bin/desk_tool.py");
        (python.is_file() && script.is_file()).then_some(PythonTool { python, script })
    }

    fn command(&self, extra: &[String]) -> Command {
        let mut command = Command::new(&self.python);
        command.args(["-I", "-S", "-B"]).arg(&self.script).args(extra);
        command
    }

    fn query(&self, name: &str) -> Option<String> {
        const LIMIT: u64 = 16 * 1024;
        let mut child = self.command(&[name.to_string()])
            .stdin(Stdio::null()).stdout(Stdio::piped()).spawn().ok()?;
        let mut text = String::new();
        let count = child.stdout.take()?.take(LIMIT + 1).read_to_string(&mut text);
        if !matches!(count, Ok(n) if n as u64 <= LIMIT) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        (child.wait().ok()?.success() && !text.trim().is_empty()).then(|| text.trim().to_string())
    }

    fn installed(&self) -> Result<Option<std::path::PathBuf>, String> {
        let path: Option<std::path::PathBuf> = self.query("_office_find")
            .and_then(|reply| serde_json::from_str(&reply).ok())
            .ok_or("could not check for an installed office suite")?;
        if path.as_ref().is_some_and(|p| !p.is_absolute() || !p.is_file()) {
            return Err("invalid office suite path from the desk tool".to_string());
        }
        Ok(path)
    }
}

impl DeskTool for PythonTool {
    fn run(&self, argv: &[String]) -> i32 {
        match self.command(argv).status() {
            Ok(status) => status.code().unwrap_or(1),
            Err(error) => {
                eprintln!("Could not start the desk tool: {error}");
                2
            }
        }
    }

    fn consent_text(&self) -> Option<String> {
        self.query("_office_consent")
    }
}

/// The real terminal: asks on standard output and reads standard input, only when it is a terminal.
pub struct Terminal;

impl Asker for Terminal {
    fn ask(&self, text: &str) -> Option<String> {
        let stdin = std::io::stdin();
        if !stdin.is_terminal() {
            return None;
        }
        let mut out = std::io::stdout();
        write!(out, "{text} [y/N] ").ok()?;
        out.flush().ok()?;
        read_answer(stdin.lock())
    }
}

fn read_answer(input: impl BufRead) -> Option<String> {
    const LIMIT: u64 = 128;
    let mut answer = String::new();
    let count = input.take(LIMIT + 1).read_line(&mut answer).ok()?;
    (count > 0 && count as u64 <= LIMIT).then_some(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::testing::env;
    use std::cell::RefCell;

    struct Fake {
        calls: RefCell<Vec<Vec<String>>>,
        consent: Option<&'static str>,
        status: i32,
    }
    impl DeskTool for Fake {
        fn run(&self, argv: &[String]) -> i32 {
            self.calls.borrow_mut().push(argv.to_vec());
            self.status
        }
        fn consent_text(&self) -> Option<String> {
            self.consent.map(str::to_string)
        }
    }

    struct Says(Option<&'static str>, RefCell<Vec<String>>);
    impl Asker for Says {
        fn ask(&self, text: &str) -> Option<String> {
            self.1.borrow_mut().push(text.to_string());
            self.0.map(str::to_string)
        }
    }

    const ASK: Option<&str> = Some("Ragon needs LibreOffice (about 300 MB) from the official site. Install it now?");

    fn acquire(tool: &Fake, asker: &Says, yes: bool) -> Result<(), String> {
        let home = tempfile::tempdir().unwrap();
        DeskToolOffice { tool, asker, yes }.acquire(&env(home.path(), false, "http://127.0.0.1:9"), home.path())
    }

    fn fake(consent: Option<&'static str>, status: i32) -> Fake {
        Fake { calls: RefCell::new(Vec::new()), consent, status }
    }

    #[test]
    fn a_typed_yes_runs_the_tools_install_with_consent_and_the_prompt_names_the_source() {
        let (tool, asker) = (fake(ASK, 0), Says(Some("y\n"), RefCell::new(Vec::new())));
        assert_eq!(acquire(&tool, &asker, false), Ok(()));
        assert_eq!(*tool.calls.borrow(), vec![vec!["_office_setup".to_string(), "--yes".to_string()]]);
        assert!(asker.1.borrow()[0].contains("300 MB"));
    }

    #[test]
    fn anything_but_yes_installs_nothing() {
        for answer in ["", "\n", "n\n", "no\n", "yes please\n", "yy\n"] {
            let (tool, asker) = (fake(ASK, 0), Says(Some(answer), RefCell::new(Vec::new())));
            assert!(acquire(&tool, &asker, false).is_err(), "{answer:?}");
            assert!(tool.calls.borrow().is_empty(), "{answer:?}");
        }
    }

    #[test]
    fn no_terminal_and_no_yes_installs_nothing_and_says_why() {
        let (tool, asker) = (fake(ASK, 0), Says(None, RefCell::new(Vec::new())));
        let error = acquire(&tool, &asker, false).unwrap_err();
        assert!(error.contains("--yes") && error.contains("Nothing was installed"), "{error}");
        assert!(tool.calls.borrow().is_empty());
    }

    #[test]
    fn an_unreadable_consent_text_installs_nothing_and_asks_nothing() {
        let (tool, asker) = (fake(None, 0), Says(Some("y\n"), RefCell::new(Vec::new())));
        assert!(acquire(&tool, &asker, false).is_err());
        assert!(tool.calls.borrow().is_empty() && asker.1.borrow().is_empty());
    }

    #[test]
    fn yes_skips_the_question_and_the_consent_text() {
        let (tool, asker) = (fake(None, 0), Says(None, RefCell::new(Vec::new())));
        assert_eq!(acquire(&tool, &asker, true), Ok(()));
        assert_eq!(tool.calls.borrow().len(), 1);
        assert!(asker.1.borrow().is_empty());
    }

    #[test]
    fn a_failed_tool_is_an_error_not_a_success() {
        let (tool, asker) = (fake(ASK, 1), Says(Some("y\n"), RefCell::new(Vec::new())));
        assert!(acquire(&tool, &asker, false).unwrap_err().contains("exit 1"));
    }

    #[test]
    fn oversized_answer_is_never_consent() {
        let padded = format!("yes{}\n", " ".repeat(128));
        assert!(read_answer(padded.as_bytes()).is_none());
        assert_eq!(read_answer(&b"yes\n"[..]).as_deref(), Some("yes\n"));
    }

    #[cfg(unix)]
    #[test]
    fn oversized_or_invalid_discovery_never_prompts_or_installs() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let env = env(home.path(), false, "");
        let root = env.desk_root();
        let bin = root.join("python/bin/python3");
        let script = root.join("bin/desk_tool.py");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, b"").unwrap();
        let marker = root.join("called");
        for reply in ["printf 'null%17000s' ''", "echo invalid", "echo '\"relative\"'", "exit 1"] {
            fs::write(&bin, format!("#!/bin/sh\nif test \"$5\" = _office_find; then {reply}; else touch '{}'; fi\n", marker.display())).unwrap();
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
            let asker = Says(Some("yes"), RefCell::new(Vec::new()));
            assert_eq!(setup(&env, true, "windows", &asker), 1);
            assert!(!marker.exists() && asker.1.borrow().is_empty());
        }
    }

    #[test]
    fn the_python_tool_is_absent_until_the_environment_is_installed() {
        let home = tempfile::tempdir().unwrap();
        assert!(PythonTool::of(home.path()).is_none());
    }
}
