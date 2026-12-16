//! `ragon signal …`: Ragon over Signal (specs/DREAMFERENCE_RAGON_SIGNAL.md §6). The commands
//! are the `ragon-signal` crate's (`signal/src/cli.rs`); this module only says where the bridge
//! binary is. The daemon itself is not `ragon`: the system account `ragon-signal` runs the small
//! `ragon-signal` binary that setup copies to /usr/local/lib/ragon, so `ragon signal setup` needs
//! the copy installed beside `ragon` (by `ragon update` or `ragon-admin codex build`).
//!
//! On Windows the bridge is the node supervisor's `bridge-signal` sidecar, and `ragon-signal.exe`
//! beside `ragon.exe` runs the user's commands itself (setup, start, stop, status): `ragon signal …`
//! passes them through with the terminal and its exit status.

use std::path::Path;
use std::path::PathBuf;

/// The bridge binary's name, installed beside `ragon` by `ragon update` and `ragon-admin codex build`.
pub const BRIDGE_COMMAND: &str = crate::update::SIGNAL_COMMAND;

/// `ragon-signal` beside the running `ragon`, links resolved (`~/.local/bin/ragon` is a link into the
/// install folder); None when there is none.
pub fn bridge_beside(exe: &Path) -> Option<PathBuf> {
    let exe = exe.canonicalize().ok()?;
    let candidate = exe.parent()?.join(bridge_file());
    candidate.is_file().then_some(candidate)
}

/// The bridge binary's file name on this platform (`ragon-signal.exe` on Windows).
pub fn bridge_file() -> String {
    format!("{BRIDGE_COMMAND}{}", std::env::consts::EXE_SUFFIX)
}

/// `ragon signal …` from a shell on Windows: the bridge's own binary runs the command. Returns the
/// exit code.
#[cfg(windows)]
pub async fn run_cli(args: &[String]) -> i32 {
    let Some(bridge) = std::env::current_exe().ok().and_then(|exe| bridge_beside(&exe)) else {
        eprintln!("`ragon signal` needs {} beside ragon.exe; the node installer puts it there with the Signal sidecar.", bridge_file());
        return 1;
    };
    let args = args.to_vec();
    tokio::task::spawn_blocking(move || pass_through(&bridge, &args)).await.unwrap_or(1)
}

/// Runs `bridge` with `args` on this terminal and returns its exit code (1 when it cannot start or
/// has none).
#[cfg(windows)]
fn pass_through(bridge: &Path, args: &[String]) -> i32 {
    match std::process::Command::new(bridge).args(args).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!("could not run {}: {err}", bridge.display());
            1
        }
    }
}

/// `ragon signal …` from a shell. Returns the exit code.
#[cfg(target_os = "linux")]
pub async fn run_cli(args: &[String]) -> i32 {
    let bridge = std::env::current_exe().ok().and_then(|exe| bridge_beside(&exe));
    let args = args.to_vec();
    // The commands are synchronous, and the bridge's own build their own runtime; a blocking
    // thread keeps both away from the launcher's.
    let invocation = ragon_signal::cli::Invocation::new(bridge, false);
    tokio::task::spawn_blocking(move || ragon_signal::cli::run(&args, &invocation)).await.unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_is_found_beside_the_executable_by_its_platform_file_name() {
        let root = std::env::temp_dir().join(format!("ragon-signal-file-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join(format!("ragon{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(bridge_beside(&exe), None, "not installed yet");
        std::fs::write(root.join(BRIDGE_COMMAND), b"").unwrap();
        assert_eq!(bridge_beside(&exe).is_some(), cfg!(not(windows)), "Windows looks for the .exe only");
        std::fs::write(root.join(bridge_file()), b"").unwrap();
        assert_eq!(bridge_beside(&exe), Some(root.canonicalize().unwrap().join(bridge_file())));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn a_command_passes_through_with_its_exit_code() {
        // Backslashes only: cmd.exe parses its own command line and takes a '/' in its program
        // path for a switch ("Error occurred while processing: .exe /C exit.", exit 1).
        let cmd = std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
        assert_eq!(pass_through(&cmd, &["/C".to_string(), "exit 7".to_string()]), 7);
        assert_eq!(pass_through(std::path::Path::new("C:/no/such/ragon-signal.exe"), &[]), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_bridge_is_found_beside_the_resolved_executable() {
        let root = std::env::temp_dir().join(format!("ragon-signal-beside-{}", std::process::id()));
        let install = root.join("install/bin");
        let links = root.join("links");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&links).unwrap();
        std::fs::write(install.join("ragon"), b"").unwrap();
        std::os::unix::fs::symlink(install.join("ragon"), links.join("ragon")).unwrap();
        assert_eq!(bridge_beside(&links.join("ragon")), None, "not installed yet");
        std::fs::write(install.join(BRIDGE_COMMAND), b"").unwrap();
        assert_eq!(bridge_beside(&links.join("ragon")), Some(install.canonicalize().unwrap().join(BRIDGE_COMMAND)));
        let _ = std::fs::remove_dir_all(&root);
    }
}
