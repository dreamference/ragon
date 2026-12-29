//! Starting the public page's listeners from the node's setting (PUBLIC_WEB PW-52, PW-56, PW3 wiring).
//!
//! `~/.config/dreamference/web-public.toml` is written by `ragon-admin web public enable`; it is the
//! node's setting, never read from a checkout. `ragon web serve` reads it once at start:
//!
//! - no file, `enabled = false`, an unreadable or odd file: no public listener (fail closed; an
//!   unreadable file is said on stderr);
//! - `[limits]` sets the numbers of PUBLIC_WEB §8 for both listeners and the sign-in; a key that is
//!   unknown or out of range makes the file an odd one;
//! - `/airgapped on` (or a level that cannot be read): no public listener, and a running one is closed
//!   within `AIRGAP_CHECK` of the level turning on (PW-55);
//! - with restart permission and a tunnel credential, loopback HTTP answers live HTTP-01 challenges;
//! - TLS binds when the first recorded name has a usable pair for the selected authority. The
//!   listener selects certificates by SNI and refreshes the served names and renewed pairs;
//! - the tunnel credential is read again with every refresh, so setting the route up again needs no
//!   restart; an unreadable or unusable one is said on stderr and the present one stays.
//!
//! The TLS side serves the `Front` it is given: at startup the internet sign-in (`public_front`), so
//! a visitor reaches the sign-in page, its script and style and `POST /auth/login`, and nothing of the
//! LAN server but through a signed-in session; `Front::deny` (401 everywhere) when the sign-in cannot
//! be built. HSTS is sent for a production certificate only: a staging certificate is untrusted and a
//! browser must never pin the name to it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;

use crate::public::{self, PublicConfig, PublicListener, RouteSecret};
use crate::public_cert::{self, PlainListener};
use crate::public_limits::Config;
use crate::public_names::LiveNames;
use crate::public_restart::RestartPermit;

/// What the TLS side serves behind the public checks (`public::public_router_names`).
#[derive(Clone)]
pub struct Front {
    router: axum::Router,
    signin: Option<Arc<crate::public_signin::Service>>,
    server: Option<Arc<crate::server::Server>>,
}

/// `router`, closed while `server`'s machine is paired with a primary or waits for one.
fn only_while_primary(router: axum::Router, server: Option<&Arc<crate::server::Server>>) -> axum::Router {
    let Some(server) = server else { return router };
    router.layer(axum::middleware::from_fn_with_state(server.clone(), crate::primary_only::before_public))
}

impl Front {
    /// 401 on every path (PW-34): the page serves nothing.
    pub fn deny() -> Self {
        Self { router: public::deny_router(), signin: None, server: None }
    }

    /// The internet sign-in (`public_signin::router`) in front of `app`, which only a signed-in
    /// session reaches. Its expired sessions are swept as long as the server runs ([`keep_sessions`]).
    pub fn signin(service: Arc<crate::public_signin::Service>, app: axum::Router) -> Self {
        Self { router: crate::public_signin::router(service.clone(), app), signin: Some(service), server: None }
    }

    /// The same front, closed while `server`'s machine is paired with a primary or waits for one:
    /// the sign-in itself answers in front of the server's own check (primary_only.rs), and port 80
    /// (the way to HTTPS and the certificate's challenge) does not reach that server at all.
    pub fn while_primary(self, server: Arc<crate::server::Server>) -> Self {
        Self { router: only_while_primary(self.router, Some(&server)), server: Some(server), ..self }
    }

    /// What it serves.
    pub fn router(&self) -> axum::Router {
        self.router.clone()
    }
}

impl std::fmt::Debug for Front {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.signin.is_some() { "Front::signin" } else { "Front::deny" })
    }
}

/// The node's setting, under the home directory.
pub const SETTINGS: &str = ".config/dreamference/web-public.toml";
/// The certificate folders (`remote_public_web_store.ROOT`).
pub const STORE: &str = ".config/dreamference/web-public";
/// The node's loopback ports the box's tunnel reaches (`remote_public_route.NODE_PUBLIC_PORT`, `NODE_HTTP_PORT`).
pub const TLS_PORT: u16 = 3443;
pub const HTTP_PORT: u16 = 3480;
const MAX_SETTINGS: u64 = 4096;
pub(crate) const RELOAD_EVERY: Duration = Duration::from_secs(60);
const AIRGAP_CHECK: Duration = Duration::from_secs(5);
/// How long a shutdown waits for an unwritten "off" record before it reports failure.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    enabled: bool,
    name: String,
    #[serde(default)]
    staging: bool,
    #[serde(default)]
    limits: toml::Table,
}

/// What `enable` recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub name: String,
    pub staging: bool,
    /// The numbers of §8: the shipped ones, and those the admin set under `[limits]`.
    pub limits: Config,
}

fn limits(set: toml::Table) -> Result<Config, String> {
    set.try_into::<Config>().map_err(|error| error.to_string()).and_then(Config::validated).map_err(|error| format!("[limits] {error}"))
}

/// The `[limits]` table that sets `limits` again; empty for the shipped numbers.
fn limits_text(limits: &Config) -> Result<String, String> {
    let table = |config: &Config| toml::Table::try_from(config).map_err(|error| error.to_string());
    let (mut set, shipped) = (table(limits)?, table(&Config::default())?);
    set.retain(|key, value| shipped.get(key) != Some(value));
    Ok(if set.is_empty() { String::new() } else { format!("\n[limits]\n{set}") })
}

/// `Ok(None)` when the page is off (no file, or `enabled = false`); `Err` with a sentence when the file
/// is there and cannot be trusted.
pub fn read_settings(path: &Path) -> Result<Option<Settings>, String> {
    // On Windows whoever may write it stands in the access list, which `private` judges.
    let (bytes, meta) = match public_cert::read_input(path, cfg!(windows), MAX_SETTINGS) {
        Ok(input) => input,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    if !meta.file_type().is_file() || meta.len() > MAX_SETTINGS {
        return Err(format!("{}: not a plain, small file", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(format!("{}: not ours, or writable by others", path.display()));
        }
    }
    let text = String::from_utf8(bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    let raw: Raw = toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    if !raw.enabled {
        return Ok(None);
    }
    let config = PublicConfig::new(&raw.name, false).ok_or_else(|| format!("{}: not a usable public name", path.display()))?;
    if config.name() != raw.name {
        return Err(format!("{}: the name must be lowercase and trimmed", path.display()));
    }
    let limits = limits(raw.limits).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some(Settings { name: raw.name, staging: raw.staging, limits }))
}

/// Rewrites the setting as `enabled = false` (name, authority and limits kept): after the air gap closed the
/// page, a restart must not reopen it (PW-55); only `enable` turns it on again.
pub fn persist_disabled(path: &Path, settings: &Settings) -> Result<(), String> {
    let limits = limits_text(&settings.limits)?;
    let text = format!("enabled = false\nname = \"{}\"\nstaging = {}\n{limits}", settings.name, settings.staging);
    rewrite(path, &text)
}

/// In place on Windows, where a new file would take its access list from the folder and
/// `read_settings` could refuse it. The handle written through is the one that was checked, and
/// nothing changes before the check. Text cut short by a crash is no setting, so it opens nothing.
#[cfg(windows)]
fn rewrite(path: &Path, text: &str) -> Result<(), String> {
    use crate::windows_access::{Readers, open};
    use std::io::Write;
    let mut file = match open(path, Readers::OwnAndMachine) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()), // absent is off
        opened => opened.map_err(|error| format!("{}: {error}", path.display()))?,
    };
    let written = file.set_len(0).and_then(|()| file.write_all(text.as_bytes())).and_then(|()| file.sync_all());
    written.map_err(|error| format!("{}: {error}", path.display()))
}

/// By one rename, mode 0600.
#[cfg(not(windows))]
fn rewrite(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let folder = path.parent().ok_or("no folder")?;
    let temporary = folder.join(format!(".web-public-{}-{}", std::process::id(), rand::random::<u64>()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary).map_err(|error| error.to_string())?;
    let written = file.write_all(text.as_bytes()).and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&temporary, path))
        .and_then(|()| sync_folder(folder));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

/// Makes a rename or removal in `folder` durable.
#[cfg(not(windows))]
fn sync_folder(folder: &Path) -> std::io::Result<()> {
    std::fs::File::open(folder)?.sync_all()
}

/// Records the page as off, durably: `persist_disabled`, and when that cannot be written (a full disk
/// fails the temporary file) the setting is removed instead. An absent file is off, and only `enable`
/// writes it again, so a restart cannot reopen the page from the old `enabled = true`. Err only when
/// neither worked.
#[cfg(not(windows))]
pub fn record_off(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Err(write_error) = persist_disabled(path, settings) {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{write_error}; and the setting could not be removed: {error}")),
        }
        let parent = path.parent().ok_or("no settings folder")?;
        sync_folder(parent).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Records the page as off: `persist_disabled` alone. A setting that is no longer the private file
/// this page started from is left as it is, neither written nor removed: `read_settings` refuses it
/// and the start permission is spent, so a restart does not reopen the page.
#[cfg(windows)]
pub fn record_off(path: &Path, settings: &Settings) -> Result<(), String> {
    persist_disabled(path, settings)
}

/// The names the internet page serves, for the server to answer to behind the sign-in: the
/// setting's name and the names recorded in the store's `names.json` (`{"project", "own"}`,
/// `remote_public_web_store.py`). Empty when the page is off; a name that is not a lowercase host
/// name is left out. Read once at start: a name recorded later is served by the page's sign-in but
/// the shared router answers to it only after a restart (refused until then, fail closed).
pub fn page_names(home: &Path) -> Vec<String> {
    #[derive(Deserialize)]
    struct Record {
        project: Option<String>,
        own: Option<String>,
    }
    let Ok(Some(settings)) = read_settings(&home.join(SETTINGS)) else { return Vec::new() };
    let mut names = vec![settings.name];
    if let Ok((bytes, _)) = public_cert::read_input(&home.join(STORE).join("names.json"), true, MAX_SETTINGS) {
        if let Ok(record) = serde_json::from_slice::<Record>(&bytes) {
            for name in [record.project, record.own].into_iter().flatten() {
                if PublicConfig::new(&name, false).is_some_and(|config| config.name() == name) && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

/// The folder of one name under one authority (`PublicWebStore.folder`).
pub fn name_folder(home: &Path, name: &str, staging: bool) -> PathBuf {
    home.join(STORE).join(if staging { "staging" } else { "production" }).join(name)
}

/// The credential the box's route sends with every connection (`remote_public_route.write_route_secret`).
fn read_credential(home: &Path) -> Result<Vec<u8>, String> {
    let path = home.join(".config/dreamference/remote/public/route-secret");
    let (secret, _) = public_cert::read_input(&path, true, 65).map_err(|e| format!("cannot read tunnel credential: {e}"))?;
    Ok(secret.strip_suffix(b"\n").unwrap_or(&secret).to_vec())
}

/// The authenticated HTTP responder and its certificate-dependent TLS listener.
#[derive(Debug)]
pub struct Running {
    stop: tokio::sync::watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// Not one of `tasks`: it outlives the listeners, and a stop does not wait for the primary.
    upkeep: Option<Upkeep>,
    permit: RestartPermit,
    tripped: Arc<AtomicBool>,
    /// The bound TLS and port-80 addresses.
    tls_addr: Arc<std::sync::OnceLock<SocketAddr>>,
    pub http_addr: SocketAddr,
    pub name: String,
    pub staging: bool,
    /// Set while the air gap closed the page but the "off" record could not be written (cleared when a
    /// retry succeeds): the page is closed either way, and the service says it.
    unrecorded: Arc<std::sync::Mutex<Option<String>>>,
}

/// [`keep_sessions`], ended with the [`Running`] that holds it.
#[derive(Debug)]
struct Upkeep(tokio::task::JoinHandle<()>);

impl Drop for Upkeep {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Ends the sessions past a lifetime (PW-30) and revokes their tokens; once the page is closed, whatever
/// closed it, no session can be used again in this process and all of them end. It goes on after that:
/// the primary may be away just then, and a sign-in that was under way may still make a session.
async fn keep_sessions(signin: Arc<crate::public_signin::Service>, closed: tokio::sync::watch::Receiver<bool>, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let over = *closed.borrow();
        if over {
            signin.end_all().await;
        } else {
            signin.sweep().await;
        }
    }
}

impl Running {
    /// TLS becomes available only once a recorded name has a usable certificate.
    pub fn tls_addr(&self) -> Option<SocketAddr> { self.tls_addr.get().copied() }

    /// The reason the page is closed but still recorded as on, or None when the record is durable.
    pub fn unrecorded_off(&self) -> Option<String> {
        self.unrecorded.lock().ok().and_then(|slot| slot.clone())
    }

    /// Closes both listeners and waits for them, giving an unwritten "off" record `SHUTDOWN_WAIT` to
    /// become durable. Err (the reason) when it is still not: the caller must not exit as if clean.
    pub async fn stop(self) -> Result<(), String> {
        self.stop_within(SHUTDOWN_WAIT).await
    }

    /// `stop` with a given wait for the "off" record (tests).
    pub async fn stop_within(self, wait: Duration) -> Result<(), String> {
        let _ = self.stop.send(true);
        let deadline = tokio::time::Instant::now() + wait;
        let mut joined = true;
        for mut task in self.tasks {
            match tokio::time::timeout_at(deadline, &mut task).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => joined = false,
                Err(_) => {
                    joined = false;
                    task.abort();
                    let _ = task.await;
                }
            }
        }
        // What is still owed to the primary stays in the journal for the next server.
        if let Some(mut upkeep) = self.upkeep {
            upkeep.0.abort();
            let _ = (&mut upkeep.0).await;
        }
        if let Some(reason) = self.unrecorded.lock().map_err(|e| e.to_string())?.clone() {
            return Err(reason);
        }
        if !joined {
            return Err("public shutdown did not finish cleanly; explicit enable required".into());
        }
        if !self.tripped.load(Ordering::Acquire) {
            self.permit.restore()?;
        }
        Ok(())
    }

    /// Resolves to whether it was the air-gap level that closed the page, once it is closed (false:
    /// a stop was asked for). Not tied to `self`: the caller may wait in a task of its own.
    pub fn airgap_closed(&self) -> impl std::future::Future<Output = bool> + Send + 'static {
        let (mut rx, tripped) = (self.stop.subscribe(), self.tripped.clone());
        async move {
            let _ = rx.wait_for(|stopped| *stopped).await;
            tripped.load(Ordering::Acquire)
        }
    }

    /// True once the page is closed, by a stop or by the air-gap level; outlives `self`.
    pub fn closed_flag(&self) -> tokio::sync::watch::Receiver<bool> { self.stop.subscribe() }

    /// Resolves when a stop was asked for or the air-gap level closed the page.
    pub async fn closed(&self) {
        let mut rx = self.stop.subscribe();
        let _ = rx.wait_for(|stopped| *stopped).await;
    }
}

/// Why the page did not start. A taken port ends the whole server; anything else only the page.
#[derive(Debug)]
pub enum StartError {
    PortTaken(String),
    Other(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (StartError::PortTaken(why) | StartError::Other(why)) = self;
        f.write_str(why)
    }
}

impl std::error::Error for StartError {}

impl From<String> for StartError {
    fn from(why: String) -> StartError {
        StartError::Other(why)
    }
}

fn not_bound(addr: SocketAddr, error: std::io::Error) -> StartError {
    match error.kind() {
        std::io::ErrorKind::AddrInUse => StartError::PortTaken(ragon_supervisor::firewall::port_taken(addr.port())),
        _ => StartError::Other(format!("cannot listen on {addr}: {error}")),
    }
}

/// Starts the public listeners when the node's setting asks for them. `airgap_on` is the level check
/// (true when it is on or cannot be read). Ok(None) is "off, nothing started"; Err is the sentence for
/// stderr, and nothing is left running.
pub async fn start(home: &Path, airgap_on: Arc<dyn Fn() -> bool + Send + Sync>, front: Front) -> Result<Option<Running>, StartError> {
    start_on(
        home,
        front,
        SocketAddr::from(([127, 0, 0, 1], TLS_PORT)),
        SocketAddr::from(([127, 0, 0, 1], HTTP_PORT)),
        airgap_on,
        AIRGAP_CHECK,
        RELOAD_EVERY,
    )
    .await
}

/// `start` on given loopback addresses and air-gap polling interval (tests).
pub async fn start_on(
    home: &Path,
    front: Front,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
    reload_every: Duration,
) -> Result<Option<Running>, StartError> {
    tokio::spawn(crate::public_log::keep_expiring(home.join(crate::public_log::FOLDER), reload_every));
    let signin = front.signin.clone();
    let started = serve_on(home, front, tls_addr, http_addr, airgap_on, airgap_check, reload_every).await;
    // A page that is off (`disable` restarts the server) still owes the primary the revocation of
    // the sessions it ended (PW-30, PW-31).
    if !matches!(started, Ok(Some(_)))
        && let Some(signin) = signin
    {
        tokio::spawn(async move { signin.drain_revocations().await });
    }
    started
}

async fn serve_on(
    home: &Path,
    front: Front,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
    reload_every: Duration,
) -> Result<Option<Running>, StartError> {
    let path = home.join(SETTINGS);
    if read_settings(&path)?.is_none() {
        return Ok(None);
    }
    let permit = RestartPermit::open(&path);
    let Some(settings) = read_settings(&path)? else { return Ok(None) };
    if airgap_on() {
        // Attempt both records even if one inode cannot be updated.
        let spent = permit.and_then(|grant| grant.spend());
        let why = match (spent, record_off(&path, &settings)) {
            (_, Ok(())) => "/airgapped is on: the public page is recorded as off".to_owned(),
            (Ok(()), Err(error)) => format!("/airgapped is on: the public restart permission is spent ({error})"),
            (Err(grant), Err(setting)) => format!("/airgapped is on: cannot record shutdown ({grant}; {setting})"),
        };
        return Err(why.into());
    }
    let permit = permit?;
    let Front { router: front, signin, server } = front;
    let closing = signin.clone();
    let names = LiveNames::open(home.join(STORE), &settings.name, settings.staging, front);
    let tls = public_cert::reloadable_tls_config(names.clone()).map_err(|error| error.to_string())?;
    let secret = RouteSecret::new(read_credential(home)?).map_err(|e| e.to_string())?;
    if !tls_addr.ip().is_loopback() { return Err("public TLS requires a loopback address".to_owned().into()); }
    let bound_tls = Arc::new(std::sync::OnceLock::new());
    let bound = bound_tls.clone();
    let tag = secret.clone();
    let bind_tls = move || -> std::io::Result<PublicListener> {
        let socket = public::bind_loopback(tls_addr)?;
        let addr = socket.local_addr()?;
        let listener = PublicListener::with_credential(socket, tls.clone(), tag.clone(), Arc::new(public::is_route_source))?;
        let _ = bound.set(addr);
        Ok(listener)
    };
    let initial = if names.can_serve_tls() { Some(bind_tls().map_err(|error| not_bound(tls_addr, error))?) } else { None };
    let http_listener = public::bind_loopback(http_addr).map_err(|error| not_bound(http_addr, error))?;
    let http_addr = http_listener.local_addr().map_err(|e| e.to_string())?;
    let http_listener = PlainListener::with_credential(http_listener, secret.clone(), Arc::new(public::is_route_source)).map_err(|error| error.to_string())?;
    // Only now: a start that finds a port taken leaves the permission as it was.
    permit.spend()?;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let stop_signal = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stopped| *stopped).await;
    };
    let mut tasks = Vec::new();
    let http_router = only_while_primary(names.router(false), server.as_ref());
    let monitor = server.as_ref().and_then(|s| s.config.monitor.clone());
    let counts = server.as_ref().map(|s| s.public_signin_counts.clone()).unwrap_or_default();
    let tls_router = crate::public_log::logged(names.router(true), home.join(crate::public_log::FOLDER), monitor, counts);
    {
        let (names, home) = (names.clone(), home.to_path_buf());
        let mut stopped = stopped.clone();
        tasks.push(tokio::spawn(async move {
            let mut said = None;
            loop {
                let stopping = tokio::select! {
                    _ = stopped.wait_for(|s| *s) => true,
                    _ = tokio::time::sleep(reload_every) => false,
                };
                if stopping {
                    return;
                }
                names.refresh();
                let kept = read_credential(&home).and_then(|new| secret.replace(new).map_err(|e| e.to_string())).err();
                if kept != said {
                    if let Some(error) = &kept {
                        eprintln!("the public page keeps its present tunnel credential: {error}");
                    }
                    said = kept;
                }
            }
        }));
    }
    let mut tls_stop = stopped.clone();
    let limits = settings.limits.clone();
    let tls_task = tokio::spawn(async move {
        let listener = match initial {
            Some(listener) => listener,
            None => {
                let mut said = None;
                loop {
                    tokio::select! {
                        _ = tls_stop.wait_for(|s| *s) => return Ok(()),
                        _ = tokio::time::sleep(reload_every) => {}
                    }
                    if !names.can_serve_tls() {
                        continue;
                    }
                    // HTTP answers already and goes on: a port lost since the start is said once and tried again.
                    match bind_tls() {
                        Ok(listener) => break listener,
                        Err(error) => {
                            let why = not_bound(tls_addr, error).to_string();
                            if said.as_ref() != Some(&why) {
                                eprintln!("the public page has no TLS yet and tries again: {why}");
                                said = Some(why);
                            }
                        }
                    }
                }
            }
        };
        public::serve_public(listener, tls_router, limits, stop_signal(tls_stop)).await
    });
    for (serve, what) in [
        (tls_task, "the public TLS listener"),
        (
            tokio::spawn(public_cert::serve_plain(http_listener, http_router, settings.limits.clone(), stop_signal(stopped.clone()))),
            "the port-80 responder",
        ),
    ] {
        let stop = stop.clone();
        tasks.push(tokio::spawn(async move {
            if let Ok(Err(error)) = serve.await {
                eprintln!("{what} stopped: {error}");
            }
            // One side gone closes the other: a half-open page is not served.
            let _ = stop.send(true);
        }));
    }
    // PW-55: `/airgapped on` closes the page at once; the "off" record follows, and a record that cannot
    // be written is retried until it is, while the service reports it (`Running::unrecorded_off`).
    let tripped = Arc::new(AtomicBool::new(false));
    let unrecorded = Arc::new(std::sync::Mutex::new(None));
    {
        let tripped = tripped.clone();
        let (stop, mut stopped, unrecorded) = (stop.clone(), stopped.clone(), unrecorded.clone());
        let (path, recorded) = (home.join(SETTINGS), settings.clone());
        tasks.push(tokio::spawn(async move {
            loop {
                let shutting_down = tokio::select! {
                    _ = stopped.wait_for(|s| *s) => true,
                    () = tokio::time::sleep(airgap_check) => false,
                };
                if !airgap_on() {
                    if shutting_down {
                        return;
                    }
                    continue;
                }
                tripped.store(true, Ordering::Release);
                eprintln!("/airgapped is on: the public page is closed");
                let _ = stop.send(true);
                // PW-55: every internet session ends, and its token is revoked (`keep_sessions` retries).
                if let Some(signin) = closing.clone() {
                    tokio::spawn(async move { signin.end_all().await });
                }
                if let Err(error) = record_off(&path, &recorded) {
                    eprintln!("the public page is closed but could not be recorded as off ({error}); retrying, the restart permission is spent");
                    if let Ok(mut slot) = unrecorded.lock() {
                        *slot = Some(error);
                    }
                    // Not detached: this task is awaited by `Running::stop`, which gives the retry a
                    // bounded time and then reports the failure (fail closed).
                    loop {
                        tokio::time::sleep(airgap_check).await;
                        if record_off(&path, &recorded).is_ok() {
                            if let Ok(mut slot) = unrecorded.lock() {
                                *slot = None;
                            }
                            eprintln!("the public page is now recorded as off");
                            break;
                        }
                    }
                }
                return;
            }
        }));
    }
    let upkeep = signin.map(|signin| Upkeep(tokio::spawn(keep_sessions(signin, stopped, reload_every))));
    Ok(Some(Running { stop, tasks, upkeep, permit, tripped, tls_addr: bound_tls, http_addr, name: settings.name, staging: settings.staging, unrecorded }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn file(dir: &Path, text: &str, mode: u32) -> PathBuf {
        let path = dir.join("web-public.toml");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!("ragon-pw3w-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn the_setting_is_read_strictly_and_fails_closed() {
        let d = dir();
        assert_eq!(read_settings(&d.join("none.toml")), Ok(None), "no file is off");
        let on = file(&d, "enabled = true\nname = \"chat.example.org\"\n", 0o600);
        assert_eq!(read_settings(&on), Ok(Some(Settings { name: "chat.example.org".into(), staging: false, limits: Config::default() })));
        let staging = file(&d, "enabled = true\nname = \"chat.example.org\"\nstaging = true\n", 0o600);
        assert!(read_settings(&staging).unwrap().unwrap().staging);
        let off = file(&d, "enabled = false\nname = \"chat.example.org\"\n", 0o600);
        assert_eq!(read_settings(&off), Ok(None));
        for bad in ["enabled = true\n", "enabled = true\nname = \"Chat.Example.org\"\n", "enabled = true\nname = \"10.0.0.1\"\n",
            "enabled = \"yes\"\nname = \"a.example.org\"\n", "not toml", "enabled = true\nname = \"a b\"\n"] {
            assert!(read_settings(&file(&d, bad, 0o600)).is_err(), "{bad:?}");
        }
        assert!(read_settings(&file(&d, "enabled = true\nname = \"a.example.org\"\n", 0o666)).is_err(), "writable by others");
        let link = d.join("link.toml");
        std::os::unix::fs::symlink(&on, &link).unwrap();
        assert!(read_settings(&link).is_err(), "a symlink");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_page_names_are_the_setting_and_the_recorded_names() {
        let home = dir();
        assert!(page_names(&home).is_empty(), "no setting: no name");
        std::fs::create_dir_all(home.join(".config/dreamference/web-public")).unwrap();
        let settings = home.join(SETTINGS);
        std::fs::write(&settings, "enabled = true\nname = \"chat.example.org\"\n").unwrap();
        std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(page_names(&home), ["chat.example.org"]);
        let record = home.join(STORE).join("names.json");
        let write = |text: &str| {
            std::fs::write(&record, text).unwrap();
            std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o600)).unwrap();
        };
        write(r#"{"project": "chat.example.org", "own": "ragon.example.net"}"#);
        assert_eq!(page_names(&home), ["chat.example.org", "ragon.example.net"]);
        write(r#"{"project": "chat.example.org", "own": "Bad Name"}"#);
        assert_eq!(page_names(&home), ["chat.example.org"], "an odd name is left out");
        std::fs::write(&settings, "enabled = false\nname = \"chat.example.org\"\n").unwrap();
        assert!(page_names(&home).is_empty(), "off: no name");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_folder_follows_the_store_layout() {
        assert_eq!(name_folder(Path::new("/h"), "a.example.org", true), Path::new("/h/.config/dreamference/web-public/staging/a.example.org"));
        assert_eq!(name_folder(Path::new("/h"), "a.example.org", false), Path::new("/h/.config/dreamference/web-public/production/a.example.org"));
    }
}
