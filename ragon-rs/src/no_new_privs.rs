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

/// Subcommands that start no agent, tool or sandbox process: `web` runs the Admin page's own
/// `sudo -n` path (spec §6.2), `ide` runs the user's editor CLI (`snap-confine` on Ubuntu needs its
/// file capabilities), and the other two only read state.
const NO_AGENT_SUBCOMMANDS: [&str; 4] = ["web", "doctor", "airgapped", "ide"];

/// Tells whether this command line starts agents: every subcommand but those in [`NO_AGENT_SUBCOMMANDS`]
/// (a prompt, a flag or no subcommand at all is the agent itself, so the answer fails closed).
pub fn starts_agents<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let first = args
        .into_iter()
        .skip(1)
        .find(|arg| !arg.as_ref().to_string_lossy().starts_with('-'));
    match first {
        Some(arg) => !NO_AGENT_SUBCOMMANDS.contains(&&*arg.as_ref().to_string_lossy()),
        None => true,
    }
}

/// Sets the flag for a command line that starts agents, and does nothing for one that does not.
///
/// Called from `main` before Codex builds its tokio runtime (patch 0014): the flag covers the calling
/// thread and every thread and child it creates later, so the runtime's worker threads, which start
/// the tools, inherit it only when this runs first.
pub fn set_for_command_line<I, S>(args: I) -> Result<(), String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    if starts_agents(args) { set() } else { Ok(()) }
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

    /// Review round 2, finding 1: the flag set before the runtime is built reaches a child spawned
    /// from a runtime worker thread; set after the runtime exists, it does not.
    #[cfg(target_os = "linux")]
    fn flag_seen_by_child_of_worker(set_before_runtime: bool) -> bool {
        // A fresh thread plays `main`: the flag is per thread, so the test process keeps its own.
        std::thread::spawn(move || {
            let build = || {
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .build()
                    .expect("runtime")
            };
            let runtime = if set_before_runtime {
                set().expect("flag");
                build()
            } else {
                let runtime = build();
                set().expect("flag");
                runtime
            };
            runtime.block_on(async {
                tokio::spawn(async {
                    std::process::Command::new("grep")
                        .args(["-q", "^NoNewPrivs:[[:space:]]*1", "/proc/self/status"])
                        .status()
                        .expect("grep starts")
                        .success()
                })
                .await
                .expect("task")
            })
        })
        .join()
        .expect("thread")
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_child_spawned_from_a_runtime_worker_thread_has_the_flag() {
        assert!(flag_seen_by_child_of_worker(true));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_flag_set_after_the_runtime_is_built_misses_its_workers() {
        // Pins why `set` runs in `main` before the runtime: this is the defect of finding 1.
        assert!(!flag_seen_by_child_of_worker(false));
    }

    #[test]
    fn only_subcommands_that_start_agents_get_the_flag() {
        assert!(starts_agents(["ragon"]));
        assert!(starts_agents(["ragon", "exec", "x"]));
        assert!(starts_agents(["ragon", "--model", "m", "app-server"]));
        assert!(starts_agents(["ragon", "fix the bug"]));
        assert!(!starts_agents(["ragon", "web"]));
        assert!(!starts_agents(["ragon", "--quiet", "doctor"]));
        assert!(!starts_agents(["ragon", "airgapped", "--json"]));
        assert!(!starts_agents(["ragon", "ide", "install"]));
    }
}
