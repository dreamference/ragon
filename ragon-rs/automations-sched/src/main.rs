//! The console scheduler and its Windows service entry point.

use std::io;
use std::path::PathBuf;

use ragon_automations_sched::serve;

#[cfg(any(windows, test))]
fn service_paths(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> io::Result<Option<(PathBuf, PathBuf)>> {
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--service")) {
        return Ok(None);
    }
    let mut path = || {
        args.next()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "service needs home and store paths",
                )
            })
    };
    Ok(Some((path()?, path()?)))
}

/// The exit code of a service start that `automations_wave2` refuses, `None` while it is on.
#[cfg(any(windows, test))]
fn service_refusal(store: &std::path::Path) -> Option<i32> {
    if ragon_automations_sched::service::wave2_enabled(store) {
        return None;
    }
    eprintln!("ragon automations service: {}", ragon_automations_sched::service::WAVE2_OFF);
    Some(2)
}

#[cfg(any(windows, test))]
async fn service_stop(flag: std::sync::Arc<std::sync::atomic::AtomicBool>) -> io::Result<()> {
    while !flag.load(std::sync::atomic::Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Ok(())
}

#[cfg(windows)]
fn run_service(home: PathBuf, store: PathBuf) -> io::Result<i32> {
    use ragon_automations_sched::service::WINDOWS_SERVICE_NAME;
    ragon_supervisor::windows_service::run_as_service(
        WINDOWS_SERVICE_NAME,
        Box::new(move |stop| {
            let result = tokio::runtime::Runtime::new().and_then(|rt| {
                rt.block_on(serve::run_until_stopped(
                    store,
                    &home,
                    None,
                    service_stop(stop),
                ))
            });
            if let Err(error) = result {
                eprintln!("ragon automations service: {error}");
                return 1;
            }
            0
        }),
    )
}

fn run() -> io::Result<i32> {
    ragon_automations_sched::ask_the_nodes_service();
    #[cfg(windows)]
    if let Some((home, store)) = service_paths(std::env::args_os().skip(1))? {
        if let Some(code) = service_refusal(&store) {
            return Ok(code);
        }
        return run_service(home, store);
    }
    let Some(home) = ragon_automations_sched::host::home_dir() else {
        eprintln!("ragon automations serve: neither HOME nor USERPROFILE is set");
        return Ok(2);
    };
    let codex_home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".ragon"));
    tokio::runtime::Runtime::new()?.block_on(serve::run_until_shutdown(codex_home, &home, None))?;
    Ok(0)
}

fn main() {
    std::process::exit(run().unwrap_or_else(|err| {
        eprintln!("ragon automations serve: {err}");
        1
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    #[test]
    fn service_requires_both_configured_paths() {
        let args = |items: &[&str]| {
            items
                .iter()
                .map(std::ffi::OsString::from)
                .collect::<Vec<_>>()
                .into_iter()
        };
        assert!(service_paths(args(&[])).unwrap().is_none());
        for items in [
            &["--service"][..],
            &["--service", "home"],
            &["--service", "", "store"],
        ] {
            assert!(service_paths(args(items)).is_err());
        }
        assert_eq!(
            service_paths(args(&["--service", "home", "store"])).unwrap(),
            Some(("home".into(), "store".into()))
        );
    }

    #[test]
    fn the_service_entry_starts_only_with_automations_wave2_on() {
        let store = tempfile::TempDir::new().unwrap();
        assert_eq!(service_refusal(store.path()), Some(2));
        std::fs::write(store.path().join("config.toml"), "[features]\nautomations_wave2 = true\n").unwrap();
        assert_eq!(service_refusal(store.path()), None);
    }

    #[tokio::test]
    async fn service_stop_waits_for_the_control_handler() {
        let flag = Arc::new(AtomicBool::new(false));
        let stop = service_stop(flag.clone());
        tokio::pin!(stop);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut stop)
                .await
                .is_err()
        );
        flag.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(2), stop)
            .await
            .unwrap()
            .unwrap();
    }
}
