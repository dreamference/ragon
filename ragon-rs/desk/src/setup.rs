//! `ragon desk setup --office` (DESK_WORK §4.3, row P1.2): the front end of the desk tool's
//! `_office_setup`. It decides the two things the tool must not take from the user's words: whether
//! `/airgapped` is on (read from the launcher's own resolver, which counts an unreadable setting as
//! on) and whether the user consented (an explicit `--yes`, or a `y` typed at a terminal prompt
//! that names the size and the source). Everything else fails closed: an unknown flag, a missing
//! desk environment, no terminal and no `--yes`, or an unreadable answer installs nothing.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// What `ragon desk setup` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OfficeRequest {
    pub yes: bool,
    pub installer: Option<PathBuf>,
}

/// Parses the arguments after `setup`: `--office` is required; `--yes` and one installer file are
/// optional. Anything else (including `--airgapped`, which only the launcher may decide) is refused.
pub(crate) fn parse(args: &[String]) -> Result<OfficeRequest, String> {
    let (mut office, mut yes, mut installer) = (false, false, None);
    for arg in args {
        match arg.as_str() {
            "--office" => office = true,
            "--yes" => yes = true,
            flag if flag.starts_with('-') => return Err(format!("Unknown option {flag}.")),
            file if installer.is_none() => installer = Some(PathBuf::from(file)),
            _ => return Err("Only one installer file can be given.".to_string()),
        }
    }
    if !office {
        return Err("Only `ragon desk setup --office` is available so far.".to_string());
    }
    Ok(OfficeRequest { yes, installer })
}

/// What the front end needs from its surroundings; tests give stand-ins.
pub(crate) struct Surroundings<'a> {
    /// Whether `/airgapped` is on for this command (unreadable counts as on).
    pub airgapped: bool,
    /// Whether standard input is a terminal the user can answer at.
    pub terminal: bool,
    /// Where the answer is read from.
    pub input: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    /// Runs the desk tool with these arguments, captures nothing; returns its exit status.
    pub run_tool: &'a mut dyn FnMut(&[String]) -> i32,
    /// The consent sentence the tool words (size and source), or `None` when it cannot be read.
    pub consent_text: &'a mut dyn FnMut() -> Option<String>,
}

pub(crate) fn run_with(args: &[String], world: Surroundings<'_>) -> i32 {
    let Surroundings { airgapped, terminal, input, out, err, run_tool, consent_text } = world;
    let request = match parse(args) {
        Ok(request) => request,
        Err(message) => {
            let _ = writeln!(err, "{message}\nUsage: ragon desk setup --office [--yes] [<installer file>]");
            return 2;
        }
    };
    let mut call = vec!["_office_setup".to_string()];
    if airgapped {
        call.push("--airgapped".to_string());
    }
    // A download is refused at /airgapped on by the tool itself, before any consent is needed.
    let asks = !request.yes && (request.installer.is_some() || !airgapped);
    if request.yes {
        call.push("--yes".to_string());
    } else if asks {
        let Some(text) = consent_text() else {
            let _ = writeln!(err, "Could not read what would be installed, so nothing was installed.");
            return 2;
        };
        if !terminal {
            let _ = writeln!(err, "{text}\nThis needs your answer at a terminal (or `--yes`, once you agreed in the Work view). Nothing was installed.");
            return 2;
        }
        let _ = write!(out, "{text} [y/N] ");
        let _ = out.flush();
        let mut answer = String::new();
        let agreed = input.read_line(&mut answer).is_ok_and(|n| n > 0)
            && matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
        if !agreed {
            let _ = writeln!(err, "LibreOffice was not installed.");
            return 2;
        }
        call.push("--yes".to_string());
    }
    if let Some(file) = request.installer {
        match std::path::absolute(&file) {
            Ok(path) if path.is_file() => call.push(path.to_string_lossy().into_owned()),
            _ => {
                let _ = writeln!(err, "The installer file {} was not found.", file.display());
                return 2;
            }
        }
    }
    run_tool(&call)
}

/// The real thing: the desk environment under `codex_home`, the real terminal and `/airgapped`.
pub(crate) fn run(args: &[String], codex_home: Option<&Path>) -> i32 {
    let Some(root) = codex_home.filter(|path| !path.as_os_str().is_empty()).map(|path| path.join("desk")) else {
        eprintln!("Could not find the desk tools directory.");
        return 2;
    };
    let python = root.join(if cfg!(windows) { "python/python.exe" } else { "python/bin/python3" });
    let tool = root.join("bin/desk_tool.py");
    if !python.is_file() || !tool.is_file() {
        eprintln!("The desk tools are not installed. Run `ragon desk setup` or `ragon desk setup --from <bundle>`.");
        return 2;
    }
    let command = |extra: &[String]| {
        let mut command = Command::new(&python);
        command.args(["-I", "-S", "-B"]).arg(&tool).args(extra);
        command
    };
    let mut run_tool = |argv: &[String]| match command(argv).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("Could not start the desk tool: {error}");
            2
        }
    };
    let mut consent_text = || {
        let output = command(&["_office_consent".to_string()]).output().ok()?;
        let text = String::from_utf8(output.stdout).ok()?;
        (output.status.success() && !text.trim().is_empty()).then(|| text.trim().to_string())
    };
    let stdin = std::io::stdin();
    let terminal = stdin.is_terminal();
    let mut input = stdin.lock();
    run_with(
        args,
        Surroundings {
            airgapped: ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On,
            terminal,
            input: &mut input,
            out: &mut std::io::stdout(),
            err: &mut std::io::stderr(),
            run_tool: &mut run_tool,
            consent_text: &mut consent_text,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| word.to_string()).collect()
    }

    /// Runs `run_with` against stand-ins; returns (status, tool calls, stderr, stdout).
    fn drive(args: &[&str], airgapped: bool, terminal: bool, answer: &str, consent: Option<&str>) -> (i32, Vec<Vec<String>>, String, String) {
        let mut calls: Vec<Vec<String>> = Vec::new();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut input = std::io::Cursor::new(answer.as_bytes().to_vec());
        let mut run_tool = |argv: &[String]| {
            calls.push(argv.to_vec());
            0
        };
        let mut consent_text = || consent.map(str::to_string);
        let status = run_with(
            &words(args),
            Surroundings {
                airgapped,
                terminal,
                input: &mut input,
                out: &mut out,
                err: &mut err,
                run_tool: &mut run_tool,
                consent_text: &mut consent_text,
            },
        );
        (status, calls, String::from_utf8(err).unwrap(), String::from_utf8(out).unwrap())
    }

    const ASK: Option<&str> = Some("Ragon needs LibreOffice (about 300 MB) from the official site. Install it now?");

    #[test]
    fn only_office_with_known_flags_is_accepted() {
        assert!(parse(&words(&["--office"])).is_ok());
        assert_eq!(parse(&words(&["--office", "--yes", "a.dmg"])).unwrap().installer, Some(PathBuf::from("a.dmg")));
        for bad in [vec![], vec!["--yes"], vec!["--office", "--airgapped"], vec!["--office", "a", "b"], vec!["--from", "x"]] {
            assert!(parse(&words(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_typed_yes_installs_and_the_prompt_names_the_source() {
        let (status, calls, _, out) = drive(&["--office"], false, true, "y\n", ASK);
        assert_eq!(status, 0);
        assert_eq!(calls, vec![words(&["_office_setup", "--yes"])]);
        assert!(out.contains("300 MB") && out.contains("[y/N]"), "{out}");
    }

    #[test]
    fn anything_but_yes_installs_nothing() {
        for answer in ["", "\n", "n\n", "no\n", "yes please\n", "yy\n"] {
            let (status, calls, _, _) = drive(&["--office"], false, true, answer, ASK);
            assert_eq!(status, 2, "{answer:?}");
            assert!(calls.is_empty(), "{answer:?}");
        }
    }

    #[test]
    fn no_terminal_and_no_yes_installs_nothing_and_says_why() {
        let (status, calls, err, _) = drive(&["--office"], false, false, "y\n", ASK);
        assert_eq!(status, 2);
        assert!(calls.is_empty());
        assert!(err.contains("--yes") && err.contains("Nothing was installed"), "{err}");
    }

    #[test]
    fn an_unreadable_consent_text_installs_nothing() {
        let (status, calls, _, _) = drive(&["--office"], false, true, "y\n", None);
        assert_eq!(status, 2);
        assert!(calls.is_empty());
    }

    #[test]
    fn yes_passes_consent_and_the_launcher_decides_the_airgap() {
        let (_, calls, _, _) = drive(&["--office", "--yes"], true, false, "", None);
        assert_eq!(calls, vec![words(&["_office_setup", "--airgapped", "--yes"])]);
        let (_, calls, _, _) = drive(&["--office", "--yes"], false, false, "", None);
        assert_eq!(calls, vec![words(&["_office_setup", "--yes"])]);
    }

    #[test]
    fn airgapped_without_an_installer_goes_to_the_tool_unasked() {
        let (status, calls, _, out) = drive(&["--office"], true, true, "y\n", ASK);
        assert_eq!(status, 0);
        assert_eq!(calls, vec![words(&["_office_setup", "--airgapped"])]);
        assert!(!out.contains("[y/N]"));
    }

    #[test]
    fn a_local_installer_is_asked_about_even_at_airgapped_on_and_must_exist() {
        let dir = std::env::temp_dir().join(format!("ragon-desk-setup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("LibreOffice.dmg");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_string_lossy().into_owned();
        let (status, calls, _, _) = drive(&["--office", path.as_str()], true, true, "y\n", ASK);
        assert_eq!(status, 0);
        assert_eq!(calls, vec![vec!["_office_setup".to_string(), "--airgapped".into(), "--yes".into(), path.clone()]]);
        let (status, calls, _, _) = drive(&["--office", path.as_str()], true, true, "n\n", ASK);
        assert_eq!((status, calls.len()), (2, 0));
        let missing = dir.join("none.dmg").to_string_lossy().into_owned();
        let (status, calls, err, _) = drive(&["--office", "--yes", missing.as_str()], false, true, "", ASK);
        assert_eq!((status, calls.len()), (2, 0));
        assert!(err.contains("was not found"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_flag_runs_nothing() {
        let (status, calls, err, _) = drive(&["--office", "--airgapped=off"], false, true, "y\n", ASK);
        assert_eq!((status, calls.len()), (2, 0));
        assert!(err.contains("Unknown option"), "{err}");
    }
}
