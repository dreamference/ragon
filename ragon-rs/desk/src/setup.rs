//! Interactive office setup (DESK_WORK §4.3). The launcher resolves air-gap policy.
//! The desk tool validates the source and obtains consent in the same process that installs it.

use std::io::IsTerminal;
use std::path::Path;
use std::process::Command;

fn tool_args(
    args: &[String],
    airgapped: bool,
    terminal: bool,
) -> Result<Vec<String>, &'static str> {
    let mut office = false;
    let mut installer = None;
    for arg in args {
        match arg.as_str() {
            "--office" if !office => office = true,
            flag if flag.starts_with('-') => return Err("Unknown or repeated setup option."),
            file if installer.is_none() && !file.is_empty() => installer = Some(file),
            _ => return Err("Only one installer file can be given."),
        }
    }
    if !office {
        return Err("Usage: ragon desk setup --office [<installer file>]");
    }
    if airgapped && installer.is_none() {
        return Err("/airgapped is on. Supply a local installer file.");
    }
    if !terminal {
        return Err("Office setup needs your confirmation at a terminal.");
    }
    let mut argv = vec![String::from("_office_setup")];
    if airgapped {
        argv.push(String::from("--airgapped"));
    }
    if let Some(file) = installer {
        argv.push(file.to_owned());
    }
    Ok(argv)
}

pub(crate) fn run(args: &[String], codex_home: Option<&Path>) -> i32 {
    let argv = match tool_args(
        args,
        ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On,
        std::io::stdin().is_terminal() && std::io::stderr().is_terminal(),
    ) {
        Ok(argv) => argv,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    let Some(root) = codex_home
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| path.join("desk"))
    else {
        eprintln!("Could not find the desk tools directory.");
        return 2;
    };
    let python = root.join(if cfg!(windows) {
        "python/python.exe"
    } else {
        "python/bin/python3"
    });
    let tool = root.join("bin/desk_tool.py");
    if !python.is_file() || !tool.is_file() {
        eprintln!("The desk tools are not installed.");
        return 2;
    }
    match Command::new(python)
        .args(["-I", "-S", "-B"])
        .arg(tool)
        .args(argv)
        .status()
    {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("Could not start the desk tool: {error}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(flags: &[&str], airgapped: bool, terminal: bool) -> Result<Vec<String>, &'static str> {
        tool_args(
            &flags.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(),
            airgapped,
            terminal,
        )
    }

    #[test]
    fn caller_flags_cannot_supply_consent_or_policy() {
        for terminal in [true, false] {
            for flag in ["--yes", "--airgapped", "--airgapped=off"] {
                assert!(args(&["--office", flag], false, terminal).is_err());
            }
        }
    }

    #[test]
    fn unattended_setup_cannot_dispatch() {
        for airgapped in [true, false] {
            assert!(args(&["--office", "suite.msi"], airgapped, false).is_err());
        }
        assert!(args(&["--office"], false, false).is_err());
    }

    #[test]
    fn airgap_requires_local_source_and_reaches_the_tool() {
        assert!(args(&["--office"], true, true).is_err());
        assert_eq!(
            args(&["--office", "suite.msi"], true, true).unwrap(),
            ["_office_setup", "--airgapped", "suite.msi"]
        );
        assert_eq!(args(&["--office"], false, true).unwrap(), ["_office_setup"]);
        assert_eq!(
            args(&["suite.msi", "--office"], false, true).unwrap(),
            ["_office_setup", "suite.msi"]
        );
    }

    #[test]
    fn only_one_source_and_one_office_action_are_accepted() {
        for bad in [
            &[][..],
            &["suite.msi"],
            &["--office", ""],
            &["--office", "--office"],
            &["--office", "a", "b"],
        ] {
            assert!(args(bad, false, true).is_err(), "{bad:?}");
        }
    }
}
