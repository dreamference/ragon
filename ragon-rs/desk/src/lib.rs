//! Subcommand dispatch for desk work.

use std::path::Path;
use std::process::Command;

/// Runs a desk subcommand with the arguments following `ragon desk`.
pub fn run(args: &[String], codex_home: Option<&Path>) -> i32 {
    let [action, file] = args else {
        return usage();
    };
    if action != "check" {
        return usage();
    }
    let Some(root) = codex_home.map(|path| path.join("desk")) else {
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
        eprintln!(
            "The desk tools are not installed. Run `ragon desk setup` or `ragon desk setup --from <bundle>`."
        );
        return 2;
    }
    let mut command = Command::new(python);
    command
        .args(["-I", "-S", "-B"])
        .arg(tool)
        .args(["check", file]);
    // The released commands are installed beside one another, even when PATH only names
    // the directory containing the user-facing symlinks.
    if let Ok(exe) = std::env::current_exe() {
        let name = if cfg!(windows) {
            "ragon-docs.exe"
        } else {
            "ragon-docs"
        };
        let docs = exe.with_file_name(name);
        if docs.is_file() {
            command.arg(docs);
        }
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("Could not start the desk checker: {error}");
            2
        }
    }
}

fn usage() -> i32 {
    eprintln!("Usage: ragon desk check <file>");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_unknown_subcommands_exit_with_usage_error() {
        assert_eq!(run(&[], None), 2);
        assert_eq!(run(&["unknown".into()], None), 2);
        assert_eq!(run(&["check".into(), "file.pdf".into()], None), 2);
    }
}
