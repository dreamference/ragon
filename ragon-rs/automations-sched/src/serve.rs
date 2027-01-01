//! The loop (§4.2): sleep until the earliest due time or until an edit wakes it, then tick.
//! `ragon web` runs it on a node and `ragon-automations serve` or
//! `ragon-automations-serve` (a user unit) on a client.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ragon_automations::AutomationStore;
use tokio::sync::Notify;

use crate::api::DispatchAvailability;
use crate::engine::{Control, MAX_SLEEP_MS, Scheduler, Settings};
use crate::host::{HostMachine, ModelHost, runner_beside_launcher};

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX))
}

/// What the API needs to reach the running loop.
#[derive(Clone, Default)]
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
    let handle = Handle::default();
    spawn_with_handle(codex_home, settings, machine, handle.clone(), None);
    handle
}

/// Whether `api` takes a "run now": only while a loop holds the lock of the store, this one or that of
/// another process, and no more once the loop that holds this has ended, however it ends.
struct Dispatch(Option<Arc<crate::api::Api>>);

impl Dispatch {
    fn set(&self, availability: DispatchAvailability) {
        if let Some(api) = &self.0 {
            api.set_dispatch(availability);
        }
    }

    /// Takes the lock of the store whose `sidecars_root` this is. Without a holder nothing takes a request up.
    fn take_lock(&self, sidecars_root: &Path) -> Option<std::fs::File> {
        let lock = crate::host::acquire_instance_lock(&sidecars_root.join(".scheduler.lock"));
        self.set(if lock.is_some() { DispatchAvailability::Local } else { DispatchAvailability::Standby });
        lock
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.set(DispatchAvailability::Stopped);
    }
}

fn spawn_with_handle(codex_home: PathBuf, settings: Settings, machine: HostMachine, handle: Handle, api: Option<Arc<crate::api::Api>>) -> tokio::task::JoinHandle<()> {
    let store = AutomationStore::new(codex_home);
    let sidecars_root = store.sidecars_root();
    let inner = Arc::new(Mutex::new((Scheduler::new(store.clone(), settings), machine)));
    let task = handle;
    // Before the task, which moves it: dropped with the task, also one that never ran or that panicked.
    let dispatch = Dispatch(api);
    // Held for the life of the loop; a second loop on the same store waits for it. The first try is made here, so
    // that the API knows from the start whether a request is taken up.
    let mut instance_lock = dispatch.take_lock(&sidecars_root);
    tokio::spawn(async move {
        let mut shown: Option<std::fs::File> = None;
        loop {
            if instance_lock.is_none() {
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_millis(MAX_SLEEP_MS.unsigned_abs())) => {}
                    () = task.stop.notified() => break,
                }
                instance_lock = dispatch.take_lock(&sidecars_root);
                continue;
            }
            shown = shown.or_else(|| crate::host::show_loop(&store));
            let now = now_ms();
            let (state, control) = (inner.clone(), task.control.clone());
            let wake_at = tokio::task::spawn_blocking(move || {
                // A panic in an earlier tick poisons the lock; the loop goes on with what it holds.
                let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let (scheduler, machine) = &mut *guard;
                match scheduler.tick(machine, &control, now) {
                    Ok(report) => {
                        for run in &report.taken {
                            eprintln!("ragon automations: took the requested run `{}` of automation `{}`", run.run_id, run.automation_id);
                        }
                        report.next_wake_ms
                    }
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
    })
}

/// What `ragon web` and `ragon-automations-serve` share: the loop and the API handlers over the
/// same store. `airgapped` says whether `/airgapped` is `on` (no notifications then, §4.10).
pub fn start(codex_home: PathBuf, home: &Path, model_host: Option<ModelHost>, airgapped: Arc<dyn Fn() -> bool + Send + Sync>) -> (Handle, Arc<crate::api::Api>) {
    let machine = HostMachine::new(home, &codex_home).with_model_host(model_host);
    let (scheduler, api) = prepare(codex_home, home.to_path_buf(), airgapped);
    (scheduler.start(machine), api)
}

/// Starts the scheduler and management API together when the sibling runner is ready.
pub fn start_with_runner(
    codex_home: PathBuf,
    home: &Path,
    ragon: &Path,
    model_host: Option<ModelHost>,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> (Handle, Arc<crate::api::Api>) {
    let (scheduler, api) = prepare(codex_home, home.to_path_buf(), airgapped);
    (scheduler.start_with_runner_path(runner_beside_launcher(ragon), model_host), api)
}

/// Management is connected to the store. Scheduled and manual dispatch wait for startup.
pub struct PreparedScheduler {
    codex_home: PathBuf,
    home: PathBuf,
    settings: Settings,
    handle: Handle,
    api: Arc<crate::api::Api>,
}

impl PreparedScheduler {
    /// Starts ticking with the sibling runner path already checked by the caller.
    pub fn start_with_runner_path(self, runner: PathBuf, model_host: Option<ModelHost>) -> Handle {
        self.start_with_runner_and_socket(runner, model_host, None, None)
    }

    /// Starts ticking with the sibling runner path and an explicit shared `app-server` socket.
    pub fn start_with_runner_and_socket(
        self,
        runner: PathBuf,
        model_host: Option<ModelHost>,
        app_server_socket: Option<PathBuf>,
        connect_app_server: Option<crate::host::ConnectAppServer>,
    ) -> Handle {
        let machine = HostMachine::new(&self.home, &self.codex_home)
            .with_model_host(model_host)
            .with_app_server_socket(app_server_socket)
            .with_app_server_connector(connect_app_server)
            .with_runner(vec![runner.into_os_string()]);
        self.start(machine)
    }

    fn start(self, machine: HostMachine) -> Handle {
        spawn_with_handle(self.codex_home, self.settings, machine, self.handle.clone(), Some(self.api));
        self.handle
    }
}

/// Connects management to the store and the future scheduler without starting any ticks.
pub fn prepare(
    codex_home: PathBuf,
    home: PathBuf,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> (PreparedScheduler, Arc<crate::api::Api>) {
    prepare_on(std::env::consts::OS, codex_home, home, airgapped)
}

/// [`prepare`] on `system`, as [`std::env::consts::OS`] spells it: Windows admits a scheduler only
/// with the elevated sandbox, so until it is started there the API says that nothing runs.
pub fn prepare_on(
    system: &str,
    codex_home: PathBuf,
    home: PathBuf,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> (PreparedScheduler, Arc<crate::api::Api>) {
    let handle = Handle::default();
    let waker = handle.clone();
    let machine = crate::host::machine_name(&home);
    // The API answers before the first tick, and also while no loop can start here.
    let store = AutomationStore::new(codex_home.clone());
    if store.sidecars_root().is_dir()
        && let Some(_lock) = crate::host::acquire_instance_lock(&store.sidecars_root().join(".scheduler.lock"))
        && let Err(err) = crate::host::take_over_local(&store, &machine, crate::host::node_identity(&home).as_deref())
    {
        eprintln!("ragon automations: the automations made before this machine had a node identity could not be taken over: {err}");
    }
    let settings = Settings::load(&codex_home, machine.clone(), crate::host::local_timezone());
    let api = crate::api::Api::new(
        store,
        machine,
        handle.control.clone(),
        Arc::new(move || waker.wake()),
        airgapped,
    );
    let api = Arc::new(api.on_system(system));
    api.set_dispatch(DispatchAvailability::Stopped);
    (PreparedScheduler { codex_home, home, settings, handle, api: api.clone() }, api)
}

/// Runs the client scheduler until `stop` resolves. A service host that is not a signal (the
/// Windows service control manager's stop request) passes its own future.
pub async fn run_until_stopped<F>(codex_home: PathBuf, home: &Path, model_host: Option<ModelHost>, stop: F) -> std::io::Result<()>
where
    F: std::future::Future<Output = std::io::Result<()>>,
{
    let machine = HostMachine::new(home, &codex_home).with_model_host(model_host);
    run_machine_until_stopped(codex_home, home, machine, stop).await
}

async fn run_machine_until_stopped(
    codex_home: PathBuf,
    home: &Path,
    machine: HostMachine,
    stop: impl std::future::Future<Output = std::io::Result<()>>,
) -> std::io::Result<()> {
    let settings = Settings::load(&codex_home, crate::host::machine_name(home), crate::host::local_timezone());
    machine.require_executable_runner()?;
    let handle = Handle::default();
    let task = spawn_with_handle(codex_home, settings, machine, handle.clone(), None);
    let result = stop.await;
    handle.stop();
    task.await.map_err(std::io::Error::other)?;
    result
}

/// Runs the client scheduler until the service manager stops the process or the user presses Ctrl-C.
/// SIGTERM on Unix; on Windows also the console close and system shutdown events.
pub async fn run_until_shutdown(codex_home: PathBuf, home: &Path, model_host: Option<ModelHost>) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    #[cfg(windows)]
    let (mut close, mut shutdown) = (tokio::signal::windows::ctrl_close()?, tokio::signal::windows::ctrl_shutdown()?);
    let stop = async {
        #[cfg(unix)]
        {
            tokio::select! {
                result = tokio::signal::ctrl_c() => result,
                _ = terminate.recv() => Ok(()),
            }
        }
        #[cfg(windows)]
        {
            tokio::select! {
                result = tokio::signal::ctrl_c() => result,
                _ = close.recv() => Ok(()),
                _ = shutdown.recv() => Ok(()),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            tokio::signal::ctrl_c().await
        }
    };
    run_until_stopped(codex_home, home, model_host, stop).await
}

/// The handler `ragon web` installs for its automations routes.
pub fn web_handler(api: Arc<crate::api::Api>) -> Arc<WebHandler> {
    Arc::new(move |method, path, query, body| api.handle(method, path, query, body, now_ms()).map(|response| (response.status, response.body)))
}

/// The shape of `ragon_web_server::automations::Handler`.
pub type WebHandler = dyn Fn(&str, &str, &std::collections::HashMap<String, String>, &[u8]) -> Option<(u16, serde_json::Value)> + Send + Sync;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_service_stop_releases_the_instance_lock_before_returning() {
        let _alone = crate::starts_programs();
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(stop_releases_the_lock());
    }

    async fn stop_releases_the_lock() {
        let home = tempfile::TempDir::new().unwrap();
        let codex = home.path().join(".ragon");
        let runner = tempfile::NamedTempFile::new_in(home.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            runner.as_file().set_permissions(std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let machine = HostMachine::new(home.path(), &codex).with_runner(vec![runner.path().into()]);
        let lock = AutomationStore::new(codex.clone()).sidecars_root().join(".scheduler.lock");
        let stop = async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !lock.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.expect("loop started");
            assert!(crate::host::acquire_instance_lock(&lock).is_none());
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(5), run_machine_until_stopped(codex, home.path(), machine, stop))
            .await.expect("loop stopped").unwrap();
        assert!(crate::host::acquire_instance_lock(&lock).is_some());
    }
}
