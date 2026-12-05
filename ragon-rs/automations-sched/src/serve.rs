//! The loop (§4.2): sleep until the earliest due time or until an edit wakes it, then tick.
//! `ragon web` runs it on a node and `ragon-automations-serve` (a user unit) on a client.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ragon_automations::AutomationStore;
use tokio::sync::Notify;

use crate::engine::{Control, MAX_SLEEP_MS, Scheduler, Settings};
use crate::host::HostMachine;

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

/// What the API needs to reach the running loop.
#[derive(Clone)]
pub struct Handle {
    pub control: Arc<Control>,
    wake: Arc<Notify>,
    stop: Arc<Notify>,
}

impl Handle {
    /// Wakes the loop: an edit, a resume or a run now.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Ends the loop after the tick in progress.
    pub fn stop(&self) {
        self.stop.notify_one();
    }
}

/// Starts the loop on the current tokio runtime.
pub fn spawn(codex_home: PathBuf, settings: Settings, machine: HostMachine) -> Handle {
    let handle = Handle { control: Arc::new(Control::default()), wake: Arc::new(Notify::new()), stop: Arc::new(Notify::new()) };
    let store = AutomationStore::new(codex_home);
    let lock_path = store.sidecars_root().join(".scheduler.lock");
    let inner = Arc::new(Mutex::new((Scheduler::new(store, settings), machine)));
    let task = handle.clone();
    tokio::spawn(async move {
        // Held for the life of the loop; a second loop on the same store waits for it.
        let mut instance_lock: Option<std::fs::File> = None;
        loop {
            if instance_lock.is_none() {
                instance_lock = crate::host::acquire_instance_lock(&lock_path);
                if instance_lock.is_none() {
                    tokio::select! {
                        () = tokio::time::sleep(std::time::Duration::from_millis(MAX_SLEEP_MS.unsigned_abs())) => {}
                        () = task.stop.notified() => break,
                    }
                    continue;
                }
            }
            let now = now_ms();
            let (state, control) = (inner.clone(), task.control.clone());
            let wake_at = tokio::task::spawn_blocking(move || {
                // A panic in an earlier tick poisons the lock; the loop goes on with what it holds.
                let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let (scheduler, machine) = &mut *guard;
                match scheduler.tick(machine, &control, now) {
                    Ok(report) => report.next_wake_ms,
                    Err(err) => {
                        eprintln!("ragon automations: tick failed: {err}");
                        now + MAX_SLEEP_MS
                    }
                }
            })
            .await
            .unwrap_or(now + MAX_SLEEP_MS);
            let sleep_ms = u64::try_from((wake_at - now_ms()).clamp(1, MAX_SLEEP_MS)).unwrap_or(1);
            tokio::select! {
                () = tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)) => {}
                () = task.wake.notified() => {}
                () = task.stop.notified() => break,
            }
        }
    });
    handle
}

/// What `ragon web` and `ragon-automations-serve` share: the loop and the API handlers over the
/// same store. `airgapped` says whether `/airgapped` is `on` (no notifications then, §4.10).
pub fn start(codex_home: PathBuf, home: &Path, model_host: Option<String>, airgapped: Arc<dyn Fn() -> bool + Send + Sync>) -> (Handle, Arc<crate::api::Api>) {
    let machine = HostMachine::new(home, &codex_home).with_model_host(model_host);
    start_with_machine(codex_home, home, machine, airgapped)
}

/// Starts the scheduler loop and API handlers resolving `ragon-automation-run-one` beside `ragon`.
pub fn start_with_runner(
    codex_home: PathBuf,
    home: &Path,
    ragon: &Path,
    model_host: Option<String>,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> (Handle, Arc<crate::api::Api>) {
    let runner_name = if cfg!(windows) {
        "ragon-automation-run-one.exe"
    } else {
        "ragon-automation-run-one"
    };
    let resolved_ragon = ragon.canonicalize().unwrap_or_else(|_| ragon.to_path_buf());
    let runner = resolved_ragon
        .with_file_name(runner_name)
        .to_string_lossy()
        .into_owned();
    let machine = HostMachine::new(home, &codex_home)
        .with_model_host(model_host)
        .with_runner(vec![runner]);
    start_with_machine(codex_home, home, machine, airgapped)
}

fn start_with_machine(
    codex_home: PathBuf,
    home: &Path,
    machine: HostMachine,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> (Handle, Arc<crate::api::Api>) {
    let machine_name = crate::host::machine_name(home);
    let settings = Settings::new(machine_name.clone(), crate::host::local_timezone());
    let store = AutomationStore::new(codex_home.clone());
    let handle = spawn(codex_home, settings, machine);
    let waker = handle.clone();
    let api = crate::api::Api::new(store, machine_name, handle.control.clone(), Arc::new(move || waker.wake()), airgapped);
    (handle, Arc::new(api))
}

/// Runs the client scheduler until the service manager stops the process or the user presses Ctrl-C.
pub async fn run_until_shutdown(codex_home: PathBuf, home: &Path, model_host: Option<String>) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let settings = Settings::new(crate::host::machine_name(home), crate::host::local_timezone());
    let machine = HostMachine::new(home, &codex_home).with_model_host(model_host);
    let handle = spawn(codex_home, settings, machine);
    #[cfg(unix)]
    let result = tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    };
    #[cfg(not(unix))]
    let result = tokio::signal::ctrl_c().await;
    handle.stop();
    result
}

/// The handler `ragon web` installs (`ragon_web_server::automations::install`).
pub fn web_handler(api: Arc<crate::api::Api>) -> Arc<WebHandler> {
    Arc::new(move |method, path, query, body| api.handle(method, path, query, body, now_ms()).map(|response| (response.status, response.body)))
}

/// The shape of `ragon_web_server::automations::Handler`.
pub type WebHandler = dyn Fn(&str, &str, &std::collections::HashMap<String, String>, &[u8]) -> Option<(u16, serde_json::Value)> + Send + Sync;
