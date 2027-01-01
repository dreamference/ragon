//! `ragon-docs session`: the process that keeps the collections indexed while a session lives
//! (spec §6, §9). The launcher starts it outside the agent's sandbox and continues.
//!
//! One keeper per user holds `docs/session.lock`. Other sessions wait to take over. The keeper adds the default
//! collections when their folders exist (§14.1), starts a change scan of every collection, then
//! every few seconds drains the request queue and, every `docs_scan_interval_min`, scans again.
//! Between scans the change watch ([`crate::watch`], inotify within a budget of watches) asks for
//! a collection whose files changed, once they have been quiet for a few seconds.
//! At most one `ragon-docs index` runs at a time; none starts while Night Shift or a benchmark
//! holds the runner lock. It exits when its parent does; an index run in flight finishes alone.
//! It runs only in the user's own agent home, `~/.ragon`, unless `DREAMFERENCE_RAGON_DOCS`
//! is set on explicitly: a scratch `CODEX_HOME` beside the real `HOME` indexes nothing by itself.

use std::fs::{File, OpenOptions, TryLockError};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::collections::DocsToml;
use crate::config::{self, Settings};
use crate::requests::{self, Request};

const TICK: Duration = Duration::from_secs(3);

/// The arguments of the next `ragon-docs index`, taking what it covers out of `pending`.
pub fn next_run(pending: &mut Vec<Request>) -> Option<Vec<String>> {
    if pending.is_empty() {
        return None;
    }
    pending.sort();
    pending.dedup();
    if let Some(index) = pending
        .iter()
        .position(|r| matches!(r, Request::Rebuild(_)))
    {
        let Request::Rebuild(name) = pending.remove(index) else {
            unreachable!()
        };
        pending.retain(|r| *r != Request::One(name.clone()));
        return Some(vec![
            "index".into(),
            "--collection".into(),
            name,
            "--rebuild".into(),
        ]);
    }
    if pending.contains(&Request::All) {
        pending.retain(|r| matches!(r, Request::Rebuild(_)));
        return Some(vec!["index".into()]);
    }
    let Request::One(name) = pending.remove(0) else {
        unreachable!()
    };
    Some(vec!["index".into(), "--collection".into(), name])
}

pub fn run(parent: Option<i32>) -> Result<()> {
    let settings = Settings::load();
    if !settings.enabled {
        return Ok(());
    }
    // Not the user's own agent home (a test's, a check's, an audit's scratch `CODEX_HOME`): no
    // default collections and no indexing nobody asked for (§9, config::indexes_unasked).
    if !config::indexes_unasked() {
        return Ok(());
    }
    let dir = config::docs_dir();
    crate::store::create_private_dir(&dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("session.lock"))?;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) => {
                if parent.is_some_and(|pid| !process_alive(pid)) {
                    return Ok(());
                }
                std::thread::sleep(TICK);
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    DocsToml::update(|docs| Ok(docs.ensure_defaults(&config::user_home())))?;
    let exe = std::env::current_exe()?;
    let interval = settings.scan_interval();
    let mut pending = vec![Request::All];
    let mut last_scan = Instant::now();
    let mut child: Option<Child> = None;
    let mut watcher = crate::watch::Watcher::new(crate::watch::budget());
    let mut watched_stamp = None;
    loop {
        if let Some(pid) = parent {
            if !process_alive(pid) {
                return Ok(());
            }
        }
        pending.extend(requests::drain(&dir));
        if let Some(watcher) = watcher.as_mut() {
            // Collections added or removed since: watched afresh.
            let stamp = std::fs::metadata(config::docs_toml())
                .and_then(|m| m.modified())
                .ok();
            if watched_stamp != Some(stamp) {
                if let Ok(docs) = DocsToml::load() {
                    let collections: Vec<_> = docs.enabled().cloned().collect();
                    watcher.watch(&collections, &config::user_home());
                }
                watched_stamp = Some(stamp);
            }
            pending.extend(
                watcher
                    .poll(&config::user_home())
                    .into_iter()
                    .map(Request::One),
            );
        }
        if last_scan.elapsed() >= interval {
            pending.push(Request::All);
            last_scan = Instant::now();
        }
        let busy = match child.as_mut() {
            Some(c) => c.try_wait()?.is_none(),
            None => false,
        };
        if !busy
            && !pending.is_empty()
            && crate::index::quiet_hours_refusal().is_none()
            && !crate::index::night_shift_active(&config::night_dir())
        {
            if let Some(mut args) = next_run(&mut pending) {
                args.push("--wait-for-lock".into());
                let log = File::create(dir.join("index.log"))?;
                child = Some(spawn_detached(&exe, &args, log)?);
            }
        }
        std::thread::sleep(TICK);
    }
}

#[cfg(unix)]
fn process_alive(pid: i32) -> bool {
    pid > 0 && unsafe { libc::kill(pid, 0) == 0 }
}

#[cfg(windows)]
fn process_alive(pid: i32) -> bool {
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> isize;
        fn GetExitCodeProcess(process: isize, exit_code: *mut u32) -> i32;
        fn CloseHandle(object: isize) -> i32;
    }

    if pid <= 0 {
        return false;
    }
    // SAFETY: queries only exit code of `pid` and closes the handle immediately.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32) };
    if handle == 0 {
        return false;
    }
    let mut code = 0u32;
    let alive = unsafe { GetExitCodeProcess(handle, &mut code) != 0 } && code == STILL_ACTIVE;
    unsafe {
        CloseHandle(handle);
    }
    alive
}

#[cfg(all(not(unix), not(windows)))]
fn process_alive(_pid: i32) -> bool {
    false
}

/// Set on a background run whose `index.log` must hold status records and no names
/// (Observability spec §1, O4).
pub const STATUS_ONLY_LOG: &str = "RAGON_DOCS_STATUS_ONLY_LOG";

/// Points a background run's output at `log`. With `[features] telemetry` on, the run is told to
/// write status records only, and its error stream, which quotes names and paths, is dropped.
fn log_to(command: &mut Command, log: File) -> Result<()> {
    if config::telemetry_on() {
        command.env(STATUS_ONLY_LOG, "1");
        command.stdout(log).stderr(Stdio::null());
    } else {
        command.env_remove(STATUS_ONLY_LOG);
        command.stdout(log.try_clone()?).stderr(log);
    }
    Ok(())
}

/// Starts `ragon-docs <args>` in a session of its own, so it outlives this one.
#[cfg(unix)]
pub fn spawn_detached(exe: &std::path::Path, args: &[String], log: File) -> Result<Child> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null());
    log_to(&mut command, log)?;
    let child = unsafe {
        command
            .pre_exec(|| {
                libc::setsid();
                Ok(())
            })
            .spawn()?
    };
    Ok(child)
}

#[cfg(windows)]
pub fn spawn_detached(exe: &std::path::Path, args: &[String], log: File) -> Result<Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null());
    log_to(&mut command, log)?;
    let child = command
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .spawn()?;
    Ok(child)
}

#[cfg(all(not(unix), not(windows)))]
pub fn spawn_detached(exe: &std::path::Path, args: &[String], log: File) -> Result<Child> {
    let mut command = Command::new(exe);
    command.args(args).stdin(Stdio::null());
    log_to(&mut command, log)?;
    let child = command.spawn()?;
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_coalesce_into_runs() {
        let mut pending = vec![
            Request::One("a".into()),
            Request::All,
            Request::One("b".into()),
        ];
        assert_eq!(next_run(&mut pending), Some(vec!["index".to_string()]));
        assert!(pending.is_empty());
        let mut pending = vec![
            Request::One("a".into()),
            Request::Rebuild("a".into()),
            Request::One("b".into()),
        ];
        assert_eq!(
            next_run(&mut pending),
            Some(vec![
                "index".into(),
                "--collection".into(),
                "a".into(),
                "--rebuild".into()
            ])
        );
        assert_eq!(
            next_run(&mut pending),
            Some(vec!["index".into(), "--collection".into(), "b".into()])
        );
        assert_eq!(next_run(&mut pending), None);
    }
}
