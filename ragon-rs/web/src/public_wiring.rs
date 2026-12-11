//! Starting the public page's listeners from the node's setting (PUBLIC_WEB PW-52, PW-56, PW3 wiring).
//!
//! `~/.config/dreamference/web-public.toml` is written by `ragon-admin web public enable`; it is the
//! node's setting, never read from a checkout. `ragon web serve` reads it once at start:
//!
//! - no file, `enabled = false`, an unreadable or odd file: no public listener (fail closed; an
//!   unreadable file is said on stderr);
//! - `/airgapped on` (or a level that cannot be read): no public listener, and a running one is closed
//!   within `AIRGAP_CHECK` of the level turning on (PW-55);
//! - no usable certificate pair in the name's folder (the staging folder under `staging = true`,
//!   PW-26): no public listener, because a TLS listener with nothing to present is not a page;
//! - otherwise the TLS listener on loopback `TLS_PORT` (certificate through `CertStore`, swapped by the
//!   watch task without dropping a session) and the port-80 responder on loopback `HTTP_PORT`
//!   (`PlainListener`, the challenge folder answered, everything else redirected to the name).
//!
//! PW9 (the switch): the page opens only with the typed confirmation's record (`ACCEPTED`), closes when
//! the setting turns off, becomes unreadable or the level turns on (checked every `AIRGAP_CHECK`), and at
//! `/airgapped on` the setting is also written `enabled = false` and the route's tunnel unit is stopped
//! (`close_route`), so going back to `off` does not open the page again (PW-55). Every failure keeps it closed.
//!
//! The TLS side serves `deny_router` (401 everywhere) until the sign-in page (row PW6) exists: nothing
//! of the LAN server is reachable from the internet through this wiring. HSTS is sent for a production
//! certificate only: a staging certificate is untrusted and a browser must never pin the name to it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::public::{self, PublicConfig, PublicListener};
use crate::public_cert::{self, CertStore, PlainListener};

/// The node's setting, under the home directory.
pub const SETTINGS: &str = ".config/dreamference/web-public.toml";
/// The certificate folders (`remote_public_web_store.ROOT`).
pub const STORE: &str = ".config/dreamference/web-public";
const CHALLENGES: &str = "acme-challenge";
/// The node's loopback ports the box's tunnel reaches (`remote_public_route.NODE_PUBLIC_PORT`, `NODE_HTTP_PORT`).
pub const TLS_PORT: u16 = 3443;
pub const HTTP_PORT: u16 = 3480;
/// The record that the first-enable notice was confirmed by typing (`remote_public_web_first_notice`).
pub const ACCEPTED: &str = ".config/dreamference/web-public-accepted";
/// The route's tunnel unit, stopped when the page closes.
pub const TUNNEL_UNIT: &str = "ragon-public-tunnel.service";
/// The SHA-256 of the notice's risk paragraph (`PublicWebFirstNotice.digest()`); a test in
/// `tests/test_remote_public_web_switch.py` keeps the two equal. A record of any other digest is stale.
pub const NOTICE_DIGEST: &str = "43a2918ecd4d8a85f463f0d45d691911101fe71a830e24e2550c3ec51dcf034c";
/// How long closing the route may take before it is said to have failed.
pub const ROUTE_CLOSE_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_SETTINGS: u64 = 4096;
const RELOAD_EVERY: Duration = Duration::from_secs(60);
const AIRGAP_CHECK: Duration = Duration::from_secs(5);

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
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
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
    let text = std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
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

/// True only when the node holds the record of the typed confirmation: a plain small file of ours that
/// nobody else can write, holding `accepted ` and the digest of the notice shown now (`NOTICE_DIGEST`):
/// a well-formed record of another text is stale and asks again. Anything else is "no".
pub fn notice_accepted(home: &Path) -> bool {
    let path = home.join(ACCEPTED);
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return false };
    if !meta.file_type().is_file() || meta.len() > 256 {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions.
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
            return false;
        }
    }
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    text.trim_end_matches('\n')
        .strip_prefix("accepted ")
        .is_some_and(|digest| digest == NOTICE_DIGEST)
}

/// Records the page as off in the node's setting (`enabled = false`, name and authority kept), by one
/// rename; a file that cannot be rewritten is removed, because "off" must not depend on it.
pub fn turn_setting_off(path: &Path) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path)?;
    let raw: Result<Raw, _> = toml::from_str(&text);
    let rewritten = match raw {
        Ok(raw) if raw.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') => {
            Some(format!("enabled = false\nname = \"{}\"\nstaging = {}\n", raw.name, raw.staging))
        }
        _ => None,
    };
    let written = rewritten.and_then(|text| {
        let dir = path.parent()?;
        let staging = dir.join(format!(".web-public-{}.tmp", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let ok = options.open(&staging).and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes())).is_ok()
            && std::fs::rename(&staging, path).is_ok();
        if !ok {
            let _ = std::fs::remove_file(&staging);
        }
        ok.then_some(())
    });
    match written {
        Some(()) => Ok(()),
        None => std::fs::remove_file(path),
    }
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

/// Closes the page for good until an admin enables it again: the setting off, the route stopped.
async fn close_page(home: &Path, close_route: &CloseRoute, limit: Duration) {
    let path = home.join(SETTINGS);
    if let Err(error) = turn_setting_off(&path) {
        if error.kind() != std::io::ErrorKind::NotFound {
            eprintln!("The public page's setting could not be turned off: {error}");
        }
    }
    close_route_bounded(close_route, limit).await;
}

/// The folder of one name under one authority (`PublicWebStore.folder`).
pub fn name_folder(home: &Path, name: &str, staging: bool) -> PathBuf {
    home.join(STORE).join(if staging { "staging" } else { "production" }).join(name)
}

/// The two listeners, running.
#[derive(Debug)]
pub struct Running {
    stop: tokio::sync::watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// The bound TLS and port-80 addresses.
    /// `None` while there is no certificate yet: only the challenge responder runs.
    pub tls_addr: Option<SocketAddr>,
    pub http_addr: SocketAddr,
    pub name: String,
    pub staging: bool,
}

impl Running {
    /// Closes both listeners and waits for them.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        for task in self.tasks {
            let _ = task.await;
        }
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
    start_with(
        home,
        SocketAddr::from(([127, 0, 0, 1], TLS_PORT)),
        SocketAddr::from(([127, 0, 0, 1], HTTP_PORT)),
        airgap_on,
        AIRGAP_CHECK,
        Arc::new(stop_tunnel_unit),
    )
    .await
}

/// `start` on given loopback addresses and air-gap polling interval (tests); it closes no route.
pub async fn start_on(
    home: &Path,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
) -> Result<Option<Running>, String> {
    start_with(home, tls_addr, http_addr, airgap_on, airgap_check, Arc::new(|| Ok(()))).await
}

/// `start_on` with the function that stops the route when the page closes.
pub async fn start_with(
    home: &Path,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
    close_route: CloseRoute,
) -> Result<Option<Running>, String> {
    start_bounded(home, tls_addr, http_addr, airgap_on, airgap_check, close_route, ROUTE_CLOSE_TIMEOUT).await
}

/// `start_with` with the bound on closing the route (tests make it short).
pub async fn start_bounded(
    home: &Path,
    tls_addr: SocketAddr,
    http_addr: SocketAddr,
    airgap_on: Arc<dyn Fn() -> bool + Send + Sync>,
    airgap_check: Duration,
    close_route: CloseRoute,
    close_limit: Duration,
) -> Result<Option<Running>, String> {
    let closed = Arc::new(move || airgap_on().then_some(AIRGAP_REFUSAL));
    start_for(home, tls_addr, http_addr, closed, airgap_check, close_route, close_limit, None, public::bind_loopback).await
}

const AIRGAP_REFUSAL: &str = "/airgapped is on: the public page is closed and stays off until it is enabled again";
const ROLE_REFUSAL: &str = "only a primary node can serve the public page";
type BindListener = fn(SocketAddr) -> std::io::Result<tokio::net::TcpListener>;

/// Runs the public listener alone for a signed-in primary. The argument selects an already enabled
/// name. Only the persisted setting and the existing public-page gates can authorize a bind.
pub async fn start_agent(home: &Path, name: &str, port: u16) -> Result<Option<Running>, String> {
    start_agent_with(
        home, name, port, ragon_node_locator::node_role,
        || crate::server::user_airgap_level().level == ragon_airgapped::Level::On,
        Arc::new(stop_tunnel_unit), public::bind_loopback,
    ).await
}

async fn start_agent_with(
    home: &Path, name: &str, port: u16, role: fn(&Path) -> ragon_node_locator::NodeRole,
    airgap_on: fn() -> bool, close_route: CloseRoute, bind: BindListener,
) -> Result<Option<Running>, String> {
    if port != TLS_PORT { return Err("unconfigured public port".into()); }
    let primary_home = home.to_path_buf();
    let closed = Arc::new(move || {
        if role(&primary_home) != ragon_node_locator::NodeRole::Primary {
            Some(ROLE_REFUSAL)
        } else {
            airgap_on().then_some(AIRGAP_REFUSAL)
        }
    });
    start_for(
        home, SocketAddr::from(([127, 0, 0, 1], port)), SocketAddr::from(([127, 0, 0, 1], HTTP_PORT)),
        closed, AIRGAP_CHECK, close_route, ROUTE_CLOSE_TIMEOUT, Some(name), bind,
    ).await
}

async fn start_for(
    home: &Path, tls_addr: SocketAddr, http_addr: SocketAddr,
    closed: Arc<dyn Fn() -> Option<&'static str> + Send + Sync>, airgap_check: Duration,
    close_route: CloseRoute, close_limit: Duration, expected_name: Option<&str>, bind: BindListener,
) -> Result<Option<Running>, String> {
    let settings = match read_settings(&home.join(SETTINGS)) {
        Ok(Some(settings)) => settings,
        Ok(None) => return Ok(None),
        Err(error) => {
            // A setting that cannot be trusted keeps the route shut as well as the listener.
            close_route_bounded(&close_route, close_limit).await;
            return Err(error);
        }
    };
    if expected_name.is_some_and(|name| name != settings.name) {
        return Err("the configured public name differs from the launch agent's name".into());
    }
    if let Some(reason) = closed() {
        // PW-55: the level closes the page for good; `off` does not reopen it.
        close_page(home, &close_route, close_limit).await;
        return Err(reason.to_owned());
    }
    if !notice_accepted(home) {
        close_route_bounded(&close_route, close_limit).await;
        return Err("the first-enable notice was not confirmed by typing (`ragon-admin web public enable`); the public page is not served".to_string());
    }
    let route_secret = public::load_route_secret(&home.join(STORE))?;
    let folder = name_folder(home, &settings.name, settings.staging);
    // No usable certificate yet is the state in which the first one is asked for: the authority's
    // HTTP-01 check arrives through the route on port 80, so only the challenge responder runs then,
    // never a TLS listener with nothing to present.
    let serving = match CertStore::open(folder.join(public_cert::SERVING)) {
        Ok(store) => {
            let tls = public_cert::reloadable_tls_config(store.clone()).map_err(|error| error.to_string())?;
            Some((store, tls))
        }
        Err(error) => {
            eprintln!("No usable certificate for {} yet ({error}): only the challenge responder runs", settings.name);
            None
        }
    };
    let http_listener = bind(http_addr).map_err(|error| format!("cannot listen on {http_addr}: {error}"))?;
    let http_addr = http_listener.local_addr().map_err(|e| e.to_string())?;
    let http_listener = PlainListener::new(http_listener).map_err(|error| error.to_string())?;
    let (store, tls) = match serving {
        Some((store, tls)) => (Some(store), Some(tls)),
        None => (None, None),
    };
    let tls_bound = match tls {
        Some(tls) => {
            let config = PublicConfig::new(&settings.name, !settings.staging).ok_or("not a usable public name")?;
            let listener = bind(tls_addr).map_err(|error| format!("cannot listen on {tls_addr}: {error}"))?;
            let bound = listener.local_addr().map_err(|e| e.to_string())?;
            let listener = match route_secret {
                Some(secret) => PublicListener::with_route_secret(listener, tls, secret),
                None => PublicListener::new(listener, tls),
            }.map_err(|error| error.to_string())?;
            Some((listener, bound, config))
        }
        None => None,
    };
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let stop_signal = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
        let _ = rx.wait_for(|stopped| *stopped).await;
    };
    let mut tasks = Vec::new();
    let watch = store.map(|store| store.watch(RELOAD_EVERY));
    {
        let stopped = stopped.clone();
        tasks.push(tokio::spawn(async move {
            stop_signal(stopped).await;
            if let Some(watch) = watch {
                watch.abort();
            }
        }));
    }
    let challenges = home.join(STORE).join(CHALLENGES);
    let http_router = public_cert::challenge_router(&settings.name, challenges);
    let mut serves = Vec::new();
    let mut tls_bound_addr = None;
    if let Some((listener, bound, config)) = tls_bound {
        let tls_router = public::public_router(config, public::deny_router());
        tls_bound_addr = Some(bound);
        serves.push((tokio::spawn(public::serve_public(listener, tls_router, stop_signal(stopped.clone()))), "the public TLS listener"));
    }
    serves.push((tokio::spawn(public_cert::serve_plain(http_listener, http_router, stop_signal(stopped.clone()))), "the port-80 responder"));
    for (serve, what) in serves {
        let stop = stop.clone();
        tasks.push(tokio::spawn(async move {
            if let Ok(Err(error)) = serve.await {
                eprintln!("{what} stopped: {error}");
            }
            // One side gone closes the other: a half-open page is not served.
            let _ = stop.send(true);
        }));
    }
    // PW-55: `/airgapped on` closes the page at once, and for good; `disable` or a setting that cannot be
    // trusted closes it too. The listeners are told to close FIRST, and only then is the route stopped
    // (bounded; a stalled service manager cannot keep the listener serving).
    {
        let (stop, mut stopped) = (stop.clone(), stopped.clone());
        let (home, name, staging) = (home.to_path_buf(), settings.name.clone(), settings.staging);
        tasks.push(tokio::spawn(async move {
            loop {
                let stop_asked = tokio::select! {
                    () = async { let _ = stopped.wait_for(|s| *s).await; } => true,
                    () = tokio::time::sleep(airgap_check) => false,
                };
                if stop_asked {
                    return;
                }
                if let Some(reason) = closed() {
                    eprintln!("{reason}");
                    let _ = stop.send(true);
                    close_page(&home, &close_route, close_limit).await;
                    return;
                }
                let still_on = matches!(read_settings(&home.join(SETTINGS)), Ok(Some(ref now)) if now.name == name && now.staging == staging)
                    && notice_accepted(&home);
                if !still_on {
                    eprintln!("The public page's setting turned it off (or cannot be trusted): the page is closed");
                    let _ = stop.send(true);
                    close_route_bounded(&close_route, close_limit).await;
                    return;
                }
            }
        }));
    }
    Ok(Some(Running { stop, tasks, tls_addr: tls_bound_addr, http_addr, name: settings.name, staging: settings.staging }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use ragon_node_locator::NodeRole;

    fn file(dir: &Path, text: &str, mode: u32) -> PathBuf {
        let path = dir.join("web-public.toml");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn dir() -> PathBuf {
        let path = std::env::temp_dir().join(format!("ragon-pw3w-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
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

    async fn assert_agent_refusal(
        name: &str, role: fn(&Path) -> NodeRole, expected_error: &str, closes_page: bool,
    ) {
        let home = dir();
        let config = home.join(SETTINGS).parent().unwrap().to_owned();
        std::fs::create_dir_all(&config).unwrap();
        let enabled = "enabled = true\nname = \"chat.example.org\"\nstaging = true\n";
        let path = file(&config, enabled, 0o600);
        let notice = home.join(ACCEPTED);
        std::fs::write(&notice, format!("accepted {NOTICE_DIGEST}\n")).unwrap();
        std::fs::set_permissions(notice, std::fs::Permissions::from_mode(0o600)).unwrap();
        let stops = Arc::new(AtomicUsize::new(0));
        let count = stops.clone();
        let close = Arc::new(move || { count.fetch_add(1, Ordering::SeqCst); Ok(()) });
        let result = start_agent_with(
            &home, name, TLS_PORT, role, || false, close, |_| panic!("attempted to bind"),
        ).await;
        assert_eq!(result.unwrap_err(), expected_error);
        assert_eq!(stops.load(Ordering::SeqCst), usize::from(closes_page));
        if closes_page {
            assert!(path.is_file());
            assert_eq!(read_settings(&path).unwrap(), None);
        } else {
            assert_eq!(std::fs::read_to_string(path).unwrap(), enabled);
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn launch_agent_with_a_stale_name_leaves_the_configured_page_alone() {
        assert_agent_refusal(
            "old.example.org", |_| NodeRole::Primary,
            "the configured public name differs from the launch agent's name", false,
        ).await;
    }

    #[tokio::test]
    async fn launch_agent_on_a_non_primary_closes_the_configured_page() {
        assert_agent_refusal(
            "chat.example.org", |_| NodeRole::Secondary { primary_id: "other".into() },
            "only a primary node can serve the public page", true,
        ).await;
        assert_agent_refusal(
            "chat.example.org", |_| NodeRole::Single, "only a primary node can serve the public page", true,
        ).await;
    }
}
