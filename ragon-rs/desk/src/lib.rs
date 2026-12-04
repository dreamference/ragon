//! Subcommand dispatch for desk work.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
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
    // Resolve `ragon-docs` as `docs_index.rs` does: `RAGON_DOCS_BIN` or the install bin dir,
    // never PATH, so a desktop app binary in `resources/ragon` still finds `~/.local/share/...`.
    if let Some(docs) = docs_binary() {
        command.arg(docs);
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("Could not start the desk checker: {error}");
            2
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty()))
        .map(PathBuf::from)
}

fn docs_binary() -> Option<PathBuf> {
    docs_binary_from(std::env::var_os("RAGON_DOCS_BIN"), home_dir().as_deref())
}

fn docs_binary_from(env_bin: Option<OsString>, home: Option<&Path>) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ragon-docs.exe"
    } else {
        "ragon-docs"
    };
    let path = match env_bin {
        Some(path) => PathBuf::from(path),
        None if cfg!(windows) => {
            let installed = home.map(|dir| dir.join(".local/share/dreamference/ragon/bin").join(name));
            match installed.filter(|candidate| candidate.is_file()) {
                Some(candidate) => candidate,
                None => std::env::current_exe().ok()?.with_file_name(name),
            }
        }
        None => home?.join(".local/share/dreamference/ragon/bin").join(name),
    };
    let path = std::path::absolute(path).ok()?;
    path.is_file().then_some(path)
}

fn usage() -> i32 {
    eprintln!("Usage: ragon desk check <file>");
    2
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn missing_and_unknown_subcommands_exit_with_usage_error() {
        assert_eq!(run(&[], None), 2);
        assert_eq!(run(&["unknown".into()], None), 2);
        assert_eq!(run(&["check".into(), "file.pdf".into()], None), 2);
    }

    #[test]
    fn docs_binary_uses_override_or_install_dir_without_path_fallback() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let scratch = std::env::temp_dir().join(format!("ragon-desk-test-{}-{unique}", std::process::id()));
        let bin_dir = scratch.join(".local/share/dreamference/ragon/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let name = if cfg!(windows) { "ragon-docs.exe" } else { "ragon-docs" };
        let installed = bin_dir.join(name);
        fs::write(&installed, b"").unwrap();
        let custom = scratch.join("custom-ragon-docs");
        fs::write(&custom, b"").unwrap();

        assert_eq!(docs_binary_from(None, Some(&scratch)), Some(installed));
        assert_eq!(
            docs_binary_from(Some(custom.clone().into_os_string()), Some(&scratch)),
            Some(custom)
        );
        assert_eq!(
            docs_binary_from(Some("Cargo.toml".into()), Some(&scratch)),
            Some(std::env::current_dir().unwrap().join("Cargo.toml"))
        );
        assert_eq!(docs_binary_from(Some(OsString::new()), Some(&scratch)), None);
        assert_eq!(
            docs_binary_from(Some(scratch.join("missing").into_os_string()), Some(&scratch)),
            None
        );

        let _ = fs::remove_dir_all(&scratch);
    }
}
