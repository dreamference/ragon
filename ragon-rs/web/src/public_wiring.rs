//! Starting the public page's listeners from the node's setting (PUBLIC_WEB PW-52, PW-56, PW3 wiring).
//!
//! `~/.config/dreamference/web-public.toml` is written by `ragon-admin web public enable`; it is the
//! node's setting, never read from a checkout. `ragon web serve` reads it once at start:
//!
//! - no file, `enabled = false`, an unreadable or odd file: no public listener (fail closed; an
//!   unreadable file is said on stderr);
//! - `/airgapped on` (or a level that cannot be read): no public listener, and a running one is closed
//!   within `AIRGAP_CHECK` of the level turning on (PW-55);
//! - with restart permission and a tunnel credential, loopback HTTP answers live HTTP-01 challenges;
//! - TLS binds when the first recorded name has a usable pair for the selected authority. The
//!   listener selects certificates by SNI and refreshes the served names and renewed pairs.
//!
//! The TLS side serves `deny_router` (401 everywhere) until the sign-in page (row PW6) exists: nothing
//! of the LAN server is reachable from the internet through this wiring. HSTS is sent for a production
//! certificate only: a staging certificate is untrusted and a browser must never pin the name to it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Deserialize;

use crate::public::{self, PublicConfig, PublicListener};
use crate::public_cert::{self, PlainListener};
use crate::public_names::LiveNames;
use crate::public_restart::RestartPermit;

/// The node's setting, under the home directory.
pub const SETTINGS: &str = ".config/dreamference/web-public.toml";
/// The certificate folders (`remote_public_web_store.ROOT`).
pub const STORE: &str = ".config/dreamference/web-public";
/// The node's loopback ports the box's tunnel reaches (`remote_public_route.NODE_PUBLIC_PORT`, `NODE_HTTP_PORT`).
pub const TLS_PORT: u16 = 3443;
pub const HTTP_PORT: u16 = 3480;
const MAX_SETTINGS: u64 = 4096;
const RELOAD_EVERY: Duration = Duration::from_secs(60);
const AIRGAP_CHECK: Duration = Duration::from_secs(5);
/// How long a shutdown waits for an unwritten "off" record before it reports failure.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(30);
/// The record that the first-enable notice was confirmed by typing (`remote_public_web_first_notice`).
pub const ACCEPTED: &str = ".config/dreamference/web-public-accepted";
/// The tunnel's user unit, which closing the page disables and stops.
pub const TUNNEL_UNIT: &str = "ragon-public-tunnel.service";
/// The digest of the first-enable notice shown now; a record of another text is stale.
pub const NOTICE_DIGEST: &str = "43a2918ecd4d8a85f463f0d45d691911101fe71a830e24e2550c3ec51dcf034c";
/// How long closing the route may take before it is reported as not closed.
pub const ROUTE_CLOSE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Deserialize)]
struct Raw {
    enabled: bool,
    name: String,
    #[serde(default)]
    staging: bool,
}

/// What `enable` recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub name: String,
    pub staging: bool,
}

/// `Ok(None)` when the page is off (no file, or `enabled = false`); `Err` with a sentence when the file
/// is there and cannot be trusted.
pub fn read_settings(path: &Path) -> Result<Option<Settings>, String> {
    let (bytes, meta) = match public_cert::read_input(path, false, MAX_SETTINGS) {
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
    Ok(Some(Settings { name: raw.name, staging: raw.staging }))
}

/// Rewrites the setting as `enabled = false` (name and authority kept), by one rename, mode 0600: after
/// the air gap closed the page, a restart must not reopen it (PW-55); only `enable` turns it on again.
pub fn persist_disabled(path: &Path, settings: &Settings) -> Result<(), String> {
    use std::io::Write;
    let text = format!("enabled = false\nname = \"{}\"\nstaging = {}\n", settings.name, settings.staging);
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
        .and_then(|()| std::fs::File::open(folder)?.sync_all());
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("{}: {error}", path.display()));
    }
    Ok(())
}

/// Records the page as off, durably: `persist_disabled`, and when that cannot be written (a full disk
/// fails the temporary file) the setting is removed instead. An absent file is off, and only `enable`
/// writes it again, so a restart cannot reopen the page from the old `enabled = true`. Err only when
/// neither worked.
pub fn record_off(path: &Path, settings: &Settings) -> Result<(), String> {
    if let Err(write_error) = persist_disabled(path, settings) {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{write_error}; and the setting could not be removed: {error}")),
        }
        let parent = path.parent().ok_or("no settings folder")?;
        std::fs::File::open(parent).and_then(|dir| dir.sync_all()).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The folder of one name under one authority (`PublicWebStore.folder`).
pub fn name_folder(home: &Path, name: &str, staging: bool) -> PathBuf {
    home.join(STORE).join(if staging { "staging" } else { "production" }).join(name)
}

/// True only when the node holds the record of the typed confirmation: a regular, small, owner-only
/// file of ours, read without following a link (a link swapped in after a check is never read), holding
/// `accepted ` and the digest of the notice shown now (`NOTICE_DIGEST`): a well-formed record of another
/// text is stale and asks again. Anything else is "no".
pub fn notice_accepted(home: &Path) -> bool {
    let Ok((bytes, meta)) = public_cert::read_input(&home.join(ACCEPTED), true, 256) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        if meta.uid() != unsafe { libc::geteuid() } {
            return false;
        }
    }
    let _ = meta;
    let Ok(text) = std::str::from_utf8(&bytes) else { return false };
    text.trim_end_matches('\n')
        .strip_prefix("accepted ")
        .is_some_and(|digest| digest == NOTICE_DIGEST)
}

/// One `systemctl --user` call, bounded: `Ok(true)` when it exited 0; the child is killed at the deadline.
#[cfg(target_os = "linux")]
fn systemctl_user(args: &[&str], limit: Duration) -> Result<bool, String> {
    let mut child = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("systemctl: {error}"))?;
    let deadline = std::time::Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("systemctl --user {} did not finish in {limit:?}", args.join(" ")));
            }
            Err(error) => return Err(format!("systemctl: {error}")),
        }
    }
}

/// Closes the route through `run` (one service-manager call per slice of arguments): the unit's boot
/// activation is disabled first, so a restart cannot bring the route back, then it is stopped. Every
/// failure is returned, none is swallowed.
pub fn close_unit_with(run: &dyn Fn(&[&str]) -> Result<bool, String>) -> Result<(), String> {
    let mut failed = Vec::new();
    for args in [["disable", TUNNEL_UNIT], ["stop", TUNNEL_UNIT]] {
        match run(&args) {
            Ok(true) => {}
            Ok(false) => failed.push(format!("`systemctl --user {} {}` failed", args[0], args[1])),
            Err(error) => failed.push(error),
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
}

/// What closing the route means on this machine: the tunnel unit is disabled and stopped. Only the Linux
/// user unit exists today (rows PW15 and PW16 add the other systems); elsewhere there is nothing to stop.
pub fn stop_tunnel_unit() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        close_unit_with(&|args| systemctl_user(args, Duration::from_secs(15)))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").ok_or("no user home for the public tunnel")?;
        let admin = std::path::Path::new(&home).join(".local/bin/ragon-admin");
        let status = std::process::Command::new(admin)
            .args(["web", "public", "close-tunnel"])
            .status().map_err(|error| error.to_string())?;
        if status.success() { Ok(()) } else { Err("the public launch agent could not be unloaded".into()) }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Ok(())
    }
}

/// The page's route closer: stops the tunnel and says why when it could not (a stand-in in the tests).
pub type CloseRoute = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

/// Runs the route closer off the async threads, bounded by `limit`; a failure or a timeout is said on stderr.
async fn close_route_bounded(close_route: &CloseRoute, limit: Duration) {
    let route = close_route.clone();
    match tokio::time::timeout(limit, tokio::task::spawn_blocking(move || route())).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => eprintln!("The public route could not be closed: {error}; stop {TUNNEL_UNIT} by hand"),
        Ok(Err(error)) => eprintln!("The public route's closer failed: {error}; stop {TUNNEL_UNIT} by hand"),
        Err(_) => eprintln!("The public route was not closed within {limit:?}; stop {TUNNEL_UNIT} by hand"),
    }
}

/// The authenticated HTTP responder and its certificate-dependent TLS listener.
#[derive(Debug)]
pub struct Running {
    stop: tokio::sync::watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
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

    /// Resolves when a stop was asked for or the air-gap level closed the page.
    pub async fn closed(&self) {
        let mut rx = self.stop.subscribe();
        let _ = rx.wait_for(|stopped| *stopped).await;
    }
}

/// Starts the public listeners when the node's setting asks for them. `airgap_on` is the level check
/// (true when it is on or cannot be read). Ok(None) is "off, nothing started"; Err is the sentence for
/// stderr, and nothing is left running.
pub async fn start(home: &Path, airgap_on: Arc<dyn Fn() -> bool + Send + Sync>) -> Result<Option<Running>, String> {
    start_closing(
        home,
        SocketAddr::from(([127, 0, 0, 1], TLS_PORT)),
        SocketAddr::from(([127, 0, 0, 1], HTTP_PORT)),
        airgap_on,
        AIRGAP_CHECK,
        RELOAD_EVERY,
        Arc::new(stop_tunnel_unit),
    )
    .await
}

/// `start` on given loopback addresses and air-gap polling interval (tests); the route is not touched.
pub async fn start_on(
    home: &Path,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
    reload_every: Duration,
) -> Result<Option<Running>, String> {
    start_closing(home, tls_addr, http_addr, airgap_on, airgap_check, reload_every, Arc::new(|| Ok(()))).await
}

/// `start_on` with the route closer that runs when the air gap closes the page (PW9: the tunnel is
/// stopped and its boot activation disabled, so the page is closed and stays closed).
pub async fn start_closing(
    home: &Path,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
    reload_every: Duration,
    close_route: CloseRoute,
) -> Result<Option<Running>, String> {
    let path = home.join(SETTINGS);
    if read_settings(&path)?.is_none() {
        return Ok(None);
    }
    if !notice_accepted(home) {
        return Err("the first-enable notice was not confirmed by typing (`ragon-admin web public enable`); the public page is not served".to_owned());
    }
    let permit = RestartPermit::open(&path);
    let Some(settings) = read_settings(&path)? else { return Ok(None) };
    if airgap_on() {
        // Attempt both records even if one inode cannot be updated.
        let spent = permit.and_then(|grant| grant.spend());
        close_route_bounded(&close_route, ROUTE_CLOSE_TIMEOUT).await;
        return Err(match (spent, record_off(&path, &settings)) {
            (_, Ok(())) => "/airgapped is on: the public page is recorded as off".to_owned(),
            (Ok(()), Err(error)) => format!("/airgapped is on: the public restart permission is spent ({error})"),
            (Err(grant), Err(setting)) => format!("/airgapped is on: cannot record shutdown ({grant}; {setting})"),
        });
    }
    let permit = permit?;
    let names = LiveNames::open(home.join(STORE), &settings.name, settings.staging);
    let tls = public_cert::reloadable_tls_config(names.clone()).map_err(|error| error.to_string())?;
    let secret_path = home.join(".config/dreamference/remote/public/route-secret");
    let (secret, _) = public_cert::read_input(&secret_path, true, 65).map_err(|e| format!("cannot read tunnel credential: {e}"))?;
    let secret = secret.strip_suffix(b"\n").unwrap_or(&secret);
    if !public::valid_secret(secret) { return Err("invalid tunnel credential".into()); }
    permit.spend()?;
    if !tls_addr.ip().is_loopback() { return Err("public TLS requires a loopback address".into()); }
    let bound_tls = Arc::new(std::sync::OnceLock::new());
    let bound = bound_tls.clone();
    let tag = secret.to_vec();
    let bind_tls = move || -> std::io::Result<PublicListener> {
        let socket = public::bind_loopback(tls_addr)?;
        let addr = socket.local_addr()?;
        let listener = PublicListener::new(socket, tls.clone(), tag.clone())?;
        let _ = bound.set(addr);
        Ok(listener)
    };
    let initial = if names.can_serve_tls() { Some(bind_tls().map_err(|e| e.to_string())?) } else { None };
    let http_listener = public::bind_loopback(http_addr).map_err(|error| format!("cannot listen on {http_addr}: {error}"))?;
    let http_addr = http_listener.local_addr().map_err(|e| e.to_string())?;
    let http_listener = PlainListener::new(http_listener, secret.to_vec()).map_err(|error| error.to_string())?;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let stop_signal = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stopped| *stopped).await;
    };
    let mut tasks = Vec::new();
    let http_router = names.router(false);
    let tls_router = names.router(true);
    {
        let names = names.clone();
        let mut stopped = stopped.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stopped.wait_for(|s| *s) => return,
                    _ = tokio::time::sleep(reload_every) => names.refresh(),
                }
            }
        }));
    }
    let mut tls_stop = stopped.clone();
    let tls_task = tokio::spawn(async move {
        let listener = match initial {
            Some(listener) => listener,
            None => loop {
                tokio::select! {
                    _ = tls_stop.wait_for(|s| *s) => return Ok(()),
                    _ = tokio::time::sleep(reload_every) => {
                        if names.can_serve_tls() { break bind_tls()?; }
                    }
                }
            }
        };
        public::serve_public(listener, tls_router, stop_signal(tls_stop)).await
    });
    for (serve, what) in [
        (tls_task, "the public TLS listener"),
        (
            tokio::spawn(public_cert::serve_plain(http_listener, http_router, stop_signal(stopped.clone()))),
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
        let close_route = close_route.clone();
        let (stop, mut stopped, unrecorded) = (stop.clone(), stopped.clone(), unrecorded.clone());
        let (path, recorded) = (home.join(SETTINGS), Settings { name: settings.name.clone(), staging: settings.staging });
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
                close_route_bounded(&close_route, ROUTE_CLOSE_TIMEOUT).await;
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
    Ok(Some(Running { stop, tasks, permit, tripped, tls_addr: bound_tls, http_addr, name: settings.name, staging: settings.staging, unrecorded }))
}

const ROLE_REFUSAL: &str = "only a primary node can serve the public page";

/// Runs the public listeners alone for a signed-in primary (the macOS launch agent). The argument
/// selects an already enabled name: only the persisted setting and the existing public-page gates can
/// authorize a bind, and a node that is not the primary closes the configured page like the air gap.
pub async fn start_agent(home: &Path, name: &str, port: u16) -> Result<Option<Running>, String> {
    start_agent_with(
        home,
        name,
        port,
        ragon_node_locator::node_role,
        || crate::server::user_airgap_level().level == ragon_airgapped::Level::On,
        Arc::new(stop_tunnel_unit),
    )
    .await
}

async fn start_agent_with(
    home: &Path,
    name: &str,
    port: u16,
    role: fn(&Path) -> ragon_node_locator::NodeRole,
    airgap_on: fn() -> bool,
    close_route: CloseRoute,
) -> Result<Option<Running>, String> {
    if port != TLS_PORT {
        return Err("unconfigured public port".into());
    }
    match read_settings(&home.join(SETTINGS))? {
        Some(settings) if settings.name != name => {
            return Err("the configured public name is not the one this agent was started for".into());
        }
        None => return Ok(None),
        Some(_) => {}
    }
    let primary_home = home.to_path_buf();
    let closed: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        let refused = role(&primary_home) != ragon_node_locator::NodeRole::Primary;
        if refused {
            eprintln!("{ROLE_REFUSAL}: the public page is closed");
        }
        refused || airgap_on()
    });
    start_closing(
        home,
        SocketAddr::from(([127, 0, 0, 1], port)),
        SocketAddr::from(([127, 0, 0, 1], HTTP_PORT)),
        closed,
        AIRGAP_CHECK,
        RELOAD_EVERY,
        close_route,
    )
    .await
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
        assert_eq!(read_settings(&on), Ok(Some(Settings { name: "chat.example.org".into(), staging: false })));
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
    fn the_folder_follows_the_store_layout() {
        assert_eq!(name_folder(Path::new("/h"), "a.example.org", true), Path::new("/h/.config/dreamference/web-public/staging/a.example.org"));
        assert_eq!(name_folder(Path::new("/h"), "a.example.org", false), Path::new("/h/.config/dreamference/web-public/production/a.example.org"));
    }
}
