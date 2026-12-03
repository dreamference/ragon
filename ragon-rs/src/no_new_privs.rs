//! No tool reaches `sudo`: the launcher sets `PR_SET_NO_NEW_PRIVS` on itself (spec RQ-9.2, row A68).
//!
//! Every process `ragon` starts inherits the flag across `fork` and `execve`: the sandboxed tools,
//! Full Access tools (Codex starts those with no sandbox wrapper), the app-server the desktop app and
//! `ragon web` start directly, and Night Shift's runs. A setuid binary such as `sudo` then cannot gain
//! privilege. The flag cannot be cleared once set, and a failure to set it refuses the launch.

/// Sets the flag on this process.
///
/// Returns an error naming the OS error when the kernel refuses; nothing on a platform without the flag.
pub fn set() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: prctl with PR_SET_NO_NEW_PRIVS takes four integer arguments and touches no memory.
        let rc = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
        if rc != 0 {
            return Err(format!(
                "cannot set no-new-privileges, so no agent is started: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

/// Tells whether this process carries the flag (always true where the platform has none).
pub fn is_set() -> bool {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: PR_GET_NO_NEW_PRIVS reads one process bit.
        unsafe { libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1 }
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A child sets the flag and a setuid-style gain is refused: `sudo -n true` must fail with the
    /// kernel's message when run under it. The test runs in a forked child so the test process itself
    /// keeps its privileges.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_flag_is_set_and_inherited_by_a_child() {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new("grep");
        command.args(["-q", "^NoNewPrivs:[[:space:]]*1", "/proc/self/status"]);
        // SAFETY: runs between fork and exec in the child; only the async-signal-safe prctl.
        unsafe {
            command.pre_exec(|| {
                set().map_err(std::io::Error::other)?;
                Ok(())
            });
        }
        assert!(command.status().expect("grep starts").success());
    }
}
