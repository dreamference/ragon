//! The control plane's stage of `remote setup` (spec §2): its files, its owner and the node's
//! management token. This is the Linux primary's `_stage_control_plane`, `_control_plane_token` and
//! `_bootstrap_token` (dreamference/remote/remote_access.py) for a node without Python.
//!
//! The order (API.md "Setup order"):
//! 1. [`crate::confine::prove`] for the program, before any start: a store with no owner answers
//!    `/api/setup` to whoever reaches it, the supervised start included, and only the start that
//!    follows tells whether the store has its owner; without the proof nothing starts;
//! 2. the relay secret and the store key, made once and kept (a new store key makes the store
//!    unreadable); the configuration rendered from them;
//! 3. the reverse tunnel stopped, so that nothing off this host reaches the control plane while it
//!    may still answer `/api/setup` (the caller's tunnel stage starts it again);
//! 4. the supervised start, then `GET /api/instance`:
//!    - set up, with the node's token kept: the token renewed (the old one kept if renewal fails);
//!    - set up, with the token lost: refused, nothing changed (`remote remove --purge` starts over);
//!    - not set up (a new store or a lost one): the bootstrap below;
//! 5. the bootstrap: the supervised start stopped, the first
//!    start ([`control_plane::first_start_command`], the only one with the setup switch), the
//!    owner (`first_setup`, a random password nobody uses, kept as the way back), the one-day
//!    token kept at once and then renewed for a year, the first start stopped, the supervised
//!    start again.
//!
//! The token and the owner's password go to private files in the state folder, `admin-token` and
//! `owner-password`, as on Linux (`RemoteSettings.write_private`, 0600) and as the launcher reads
//! them (src/remote_primary.rs); on Windows the state folder is the installer's, closed to the
//! engine's account. Neither ever reaches a console line, a log or a command line. Every private
//! file is written only when its value changes, whole, through a temporary file beside it that
//! then replaces it, so a stop half way never leaves a key missing (the store key above all).
//!
//! The processes are the caller's ([`Processes`]): the launcher starts the supervised server and
//! stops the tunnel through the supervisor, and runs the first start as its own child, so the tests
//! here run on any system and the integration test (tests/native_server.rs) runs the real server.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::ca;
use crate::confine::Confined;
use crate::control_plane::{self, render_config, Command, ServerConfig};
use crate::management::{self, Refused, Transport};
use crate::paths::RemoteDirs;

/// The private files of the stage, in the state folder (the Linux names).
pub const RELAY_SECRET: &str = "relay-secret";
pub const STORE_KEY: &str = "store-key";
pub const ADMIN_TOKEN: &str = "admin-token";
pub const OWNER_PASSWORD: &str = "owner-password";

const SECRET_BYTES: usize = 32;
const STORE_KEY_BYTES: usize = 32;
const PASSWORD_BYTES: usize = 24;

/// How long a start may take to answer on loopback (the Linux `wait_ready`).
pub const READY_WITHIN: Duration = Duration::from_secs(90);

/// The processes the stage starts and stops.
pub trait Processes {
    /// Stops the reverse tunnel (`netbird-tunnel`); Ok when it is not running.
    fn stop_tunnel(&mut self) -> Result<(), String>;
    /// Starts the control plane as the supervisor runs it ([`control_plane::server_command`]); Ok
    /// when it already runs.
    fn start_supervised(&mut self) -> Result<(), String>;
    /// Starts the first start's command as the caller's own child.
    fn start_first(&mut self, command: &Command) -> Result<(), String>;
    /// Stops whichever start runs; Ok when none does.
    fn stop_server(&mut self) -> Result<(), String>;
}

/// What the stage needs to know.
#[derive(Clone, Debug)]
pub struct Stage<'a> {
    pub dirs: &'a RemoteDirs,
    /// The folder holding the server's program.
    pub install_dir: &'a Path,
    pub windows: bool,
    /// The box's public DNS name, and the relay's name (its own or the box's).
    pub dns_name: &'a str,
    pub relay_name: &'a str,
    /// The node's id: the owner's name and the node's peer name come from it.
    pub node_id: &'a str,
    /// Today as `YYYYMMDD`, the date in the token's name.
    pub today: &'a str,
    /// The control plane's health and metrics ports (the spec's unless a test moves them).
    pub health_port: u16,
    pub metrics_port: u16,
    pub ready_within: Duration,
}

impl<'a> Stage<'a> {
    pub fn new(dirs: &'a RemoteDirs, install_dir: &'a Path, windows: bool, dns_name: &'a str, relay_name: &'a str, node_id: &'a str, today: &'a str) -> Self {
        Stage {
            dirs,
            install_dir,
            windows,
            dns_name,
            relay_name,
            node_id,
            today,
            health_port: control_plane::HEALTH_PORT,
            metrics_port: control_plane::METRICS_PORT,
            ready_within: READY_WITHIN,
        }
    }
}

fn refused(why: impl Into<String>) -> Refused {
    Refused(why.into())
}

/// A private file's text, trimmed; None when it is absent or empty (`RemoteSettings.read_private`).
pub fn read_private(dirs: &RemoteDirs, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dirs.state.join(name)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// A secret that cannot be remade (the relay secret, the store key) as [`read_private`] reads it,
/// except that a file which is there but cannot be read (not UTF-8, no access, a sharing
/// violation) is an error, never "absent": reading it as absent would make a new one over it, and
/// a new store key leaves the store unreadable.
fn read_kept(dirs: &RemoteDirs, name: &str) -> Result<Option<String>, Refused> {
    match std::fs::read_to_string(dirs.state.join(name)) {
        Ok(text) => Ok(Some(text.trim().to_string()).filter(|text| !text.is_empty())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(refused(format!("Cannot read {name} in {}: {e}; it is not replaced, because a new one would lose what the old one protects", dirs.state.display()))),
    }
}

/// Writes a private file whole: a new temporary file beside it (0600 on Unix from its creation),
/// synced, then renamed over it, so a reader never sees half a file and a failed write keeps the
/// old one (`RemoteSettings.write_private`).
pub(crate) fn write_private(root: &Path, path: &Path, text: &str) -> Result<(), Refused> {
    use std::io::Write;
    let folder = path.parent().ok_or_else(|| refused(format!("{} has no folder", path.display())))?;
    ca::private_folder(root, folder).map_err(|e| refused(e.to_string()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temporary = folder.join(format!(".{name}.{}", hex(&random(8)?)));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let failed = |verb: &str, e: std::io::Error| refused(format!("Could not {verb} {}: {e}", path.display()));
    let written = options
        .open(&temporary)
        .map_err(|e| failed("create a file beside", e))
        .and_then(|mut file| file.write_all(format!("{text}\n").as_bytes()).and_then(|()| file.sync_all()).map_err(|e| failed("write", e)))
        .and_then(|()| std::fs::rename(&temporary, path).map_err(|e| failed("replace", e)));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

fn write_state(dirs: &RemoteDirs, name: &str, text: &str) -> Result<(), Refused> {
    write_private(&dirs.state, &dirs.state.join(name), text)
}

fn random(bytes: usize) -> Result<Vec<u8>, Refused> {
    use aws_lc_rs::rand::{SecureRandom, SystemRandom};
    let mut out = vec![0u8; bytes];
    SystemRandom::new().fill(&mut out).map_err(|_| refused("No randomness for the control plane's secrets"))?;
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Standard base64 with padding (the store key's form, Python's `base64.b64encode`).
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The relay secret and the store key, each read or made once, and the configuration written from
/// them (private: it holds both). Returns the relay secret, which the box's relay shares.
pub fn write_files(stage: &Stage<'_>) -> Result<String, Refused> {
    let dirs = stage.dirs;
    let secret = match read_kept(dirs, RELAY_SECRET)? {
        Some(secret) => secret,
        None => {
            let secret = hex(&random(SECRET_BYTES)?);
            write_state(dirs, RELAY_SECRET, &secret)?;
            secret
        }
    };
    let store_key = match read_kept(dirs, STORE_KEY)? {
        Some(key) => key,
        None => {
            let key = base64(&random(STORE_KEY_BYTES)?);
            write_state(dirs, STORE_KEY, &key)?;
            key
        }
    };
    let mut config = ServerConfig::new(stage.dns_name, stage.relay_name, &secret, &store_key);
    config.health_port = stage.health_port;
    config.metrics_port = stage.metrics_port;
    let text = render_config(&config, dirs).map_err(|e| refused(e.0))?;
    ca::private_folder(&dirs.server, &dirs.server_data()).map_err(|e| refused(e.to_string()))?;
    let config = dirs.server_config();
    if std::fs::read_to_string(&config).ok().as_deref().map(str::trim_end) != Some(text.trim_end()) {
        write_private(&dirs.server, &config, text.trim_end())?;
    }
    Ok(secret)
}

/// Asks `/api/instance` until it answers or `within` has passed: Some(true) while the owner is
/// still to be made, Some(false) once it exists, None when nothing answered.
pub fn wait_ready(transport: &mut impl Transport, within: Duration) -> Option<bool> {
    let deadline = Instant::now() + within;
    loop {
        if let Some(answer) = management::setup_required(transport) {
            return Some(answer);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn not_answering(which: &str) -> Refused {
    refused(format!("The control plane did not answer on loopback after its {which}; its log in the control plane's folder says why"))
}

/// The whole stage: the files, the start and a valid token, which it also keeps in `admin-token`.
/// `prove` is [`crate::confine::prove`] in the launcher; it is asked first, and nothing starts without it.
pub fn control_plane(
    stage: &Stage<'_>,
    transport: &mut impl Transport,
    processes: &mut impl Processes,
    prove: impl FnOnce(&Path) -> Result<Confined, String>,
) -> Result<String, Refused> {
    let program = stage.install_dir.join(control_plane::program_name(stage.windows));
    let proof = prove(&program).map_err(refused)?;
    write_files(stage)?;
    processes.stop_tunnel().map_err(|why| refused(format!("The tunnel would not stop, so the control plane does not start: {why}")))?;
    processes.start_supervised().map_err(|why| refused(format!("The control plane did not start: {why}")))?;
    match wait_ready(transport, stage.ready_within) {
        None => Err(not_answering("start")),
        Some(false) => renew(stage, transport),
        Some(true) => {
            processes.stop_server().map_err(|why| refused(format!("The control plane would not stop for its first start: {why}")))?;
            let made = bootstrap(stage, transport, processes, &proof);
            // Whatever happened, the first start (the one with the setup switch) does not stay.
            let stopped = processes.stop_server();
            let token = match (made, stopped) {
                (Ok(token), Ok(())) => token,
                (Ok(_), Err(why)) => return Err(refused(format!("The control plane's first start would not stop: {why}"))),
                (Err(error), Ok(())) => return Err(error),
                // Both failed: the first start, which may hand out a setup token, still runs; say so.
                (Err(error), Err(why)) => {
                    return Err(refused(format!("{}; and the control plane's first start would not stop: {why}", error.0)));
                }
            };
            processes.start_supervised().map_err(|why| refused(format!("The control plane did not start again: {why}")))?;
            match wait_ready(transport, stage.ready_within) {
                Some(false) => Ok(token),
                Some(true) => Err(refused("The control plane forgot its owner after its first start")),
                None => Err(not_answering("start after the first setup")),
            }
        }
    }
}

/// Set up before: the kept token renewed, or kept as it is when renewal fails.
fn renew(stage: &Stage<'_>, transport: &mut impl Transport) -> Result<String, Refused> {
    let Some(token) = read_private(stage.dirs, ADMIN_TOKEN) else {
        return Err(refused(
            "No management token: the control plane was set up before, and its token is lost. `ragon node remote remove --purge` starts over",
        ));
    };
    let renewed = management::owner_id(transport, &token).and_then(|user| management::new_token(transport, &token, &user, stage.today).map(|made| (user, made)));
    match renewed {
        Ok((user, (new, keep))) => {
            // The old token goes only once the new one is on disk: deleting it first would lose
            // the way in should the write fail or the process stop between the two.
            write_state(stage.dirs, ADMIN_TOKEN, &new)?;
            if let Some(keep) = keep {
                management::prune_tokens(transport, &new, &user, &keep);
            }
            Ok(new)
        }
        Err(_) => Ok(token),
    }
}

/// The owner and the token, on the first start alone.
fn bootstrap(stage: &Stage<'_>, transport: &mut impl Transport, processes: &mut impl Processes, proof: &Confined) -> Result<String, Refused> {
    let command = control_plane::first_start_command(stage.install_dir, stage.dirs, stage.windows, proof).map_err(refused)?;
    processes.start_first(&command).map_err(|why| refused(format!("The control plane's first start failed: {why}")))?;
    match wait_ready(transport, stage.ready_within) {
        Some(true) => {}
        Some(false) => return Err(refused("The control plane already has an owner on its first start; the token for it is lost")),
        None => return Err(not_answering("first start")),
    }
    // NetBird's identity provider wants every character class (the Linux `token_urlsafe(24) + "aA1!"`).
    let password = format!("{}aA1!", hex(&random(PASSWORD_BYTES)?));
    write_state(stage.dirs, OWNER_PASSWORD, &password)?;
    let first = management::first_setup(transport, proof, &control_plane::node_peer_name(stage.node_id), &password)?;
    // The one-day token is kept at once: should the renewal fail, a rerun renews it.
    write_state(stage.dirs, ADMIN_TOKEN, &first.token)?;
    let (token, keep) = management::new_token(transport, &first.token, &first.user_id, stage.today)?;
    write_state(stage.dirs, ADMIN_TOKEN, &token)?;
    // The day token and the older ones are deleted only once the year token is on disk.
    if let Some(keep) = keep {
        management::prune_tokens(transport, &token, &first.user_id, &keep);
    }
    Ok(token)
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
