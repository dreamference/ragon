//! Who may use `ragon web` (specs/DREAMFERENCE_RAGON_ASK.md §4.3): a credential on every request,
//! loopback included, because at `/airgapped off` a command the agent runs can reach loopback too.
//!
//! - **This machine:** `ragon web open` writes a one-time login code into the state folder and opens
//!   the browser on `/login?code=…`; the server trades it for a session cookie and deletes it. The
//!   owner token (`token`, 0600) works as `Authorization: Bearer …` on `/healthz` alone, for
//!   `ragon web status`.
//! - **What a sandboxed command can read is no credential.** Codex's sandbox limits writes, not
//!   reads, so a command the agent runs can read everything here. The token therefore opens
//!   nothing but the health check, pending codes are kept under their SHA-256 (a listing shows no
//!   code), and devices are kept as hashes. Signing in needs a code, and writing one needs the
//!   user's own shell: the sandbox cannot write this folder.
//! - **The desktop app** writes a code of its own (`app-logins/`) and redeems it from its main
//!   process with a header no link can carry, from this machine only. Its session opens the
//!   automations list and the monitor's state, and the automations' runs only while
//!   `[features] scheduled_view` is on (server.rs, `app_call`, `app_run_call`), and lasts as long
//!   as the app and its sign-in do (app_session.rs).
//! - **Another device:** `ragon web pair` writes an 8-digit code valid for ten minutes, for one
//!   device. The device enters it on `/pair` and gets a long-lived device cookie; only its hash is
//!   kept, in `devices.json`. `ragon web revoke <device>` ends it.
//! - **Every request** carries one of those. The `Host` header must be an address this server
//!   serves (DNS rebinding), and a WebSocket upgrade or a POST must also carry an `Origin` that is
//!   one of the server's own.
//!
//! Everything here is plain files and functions, so it is tested without a server.

use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use rand::Rng;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

/// How long a pairing code is good for.
pub const PAIRING_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How long a one-time login code from `ragon web open` is good for.
pub const LOGIN_LIFETIME: Duration = Duration::from_secs(2 * 60);
/// Wrong pairing codes tolerated before every pending code is withdrawn.
pub const PAIRING_ATTEMPTS: u32 = 10;
/// The cookie a browser on this machine holds after `ragon web open`.
pub const SESSION_COOKIE: &str = "ragon_session";
/// The cookie a paired device holds.
pub const DEVICE_COOKIE: &str = "ragon_device";

/// The header the desktop app's main process redeems its own code with. A link cannot carry a
/// header, so a code issued for the app is worth nothing in a browser's address bar.
pub const APP_HEADER: &str = "x-ragon-app";
/// The cookie of the desktop app's session: another name than [`SESSION_COOKIE`], because it is
/// another credential, which opens the app's own calls and nothing else (server.rs, `app_call`).
pub const APP_COOKIE: &str = "ragon_app_session";
/// The folder of the codes the desktop app issues for itself (desktop/electron/src/automations.ts).
pub const APP_LOGINS: &str = "app-logins";

/// The state folder: `<home>/web`, private to the user.
pub fn state_dir(codex_home: &Path) -> PathBuf {
    codex_home.join("web")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Random bytes as lowercase hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rng().fill(buffer.as_mut_slice());
    buffer.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Compares two secrets in time that does not depend on where they differ.
pub fn same_secret(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// How long a step-up token lives (ADMIN_UI §10: two minutes).
pub const STEP_UP_LIFETIME: u64 = 2 * 60;
/// The most step-up tokens held at once; an admin has no use for more.
const STEP_UP_HELD: usize = 512;

/// What a step-up token was minted for.
struct Binding {
    user_id: String,
    action: String,
    inputs_hash: String,
    node: String,
    expires: u64,
}

/// Step-up tokens of the primary (row A15): minted after the accounts service accepted the password
/// typed again, single use, two minutes, bound to the user, the action, the hash of the inputs and
/// the node. Only a hash of a token is kept; a token that is tried is spent whether or not it fits.
pub struct StepUps {
    clock: std::sync::Arc<crate::admin::Clock>,
    tokens: std::sync::Mutex<std::collections::HashMap<String, Binding>>,
    passwordless: std::sync::Mutex<BTreeSet<String>>,
}

impl StepUps {
    pub fn new(clock: std::sync::Arc<crate::admin::Clock>) -> StepUps {
        StepUps { clock, tokens: Default::default(), passwordless: Default::default() }
    }
}

impl crate::admin::StepUp for StepUps {
    fn has_password(&self, user_id: &str) -> bool {
        !self.passwordless.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(user_id)
    }

    fn note_password(&self, user_id: &str, has_password: bool) {
        let mut set = self.passwordless.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if has_password {
            set.remove(user_id);
        } else {
            set.insert(user_id.to_string());
        }
    }

    fn mint(&self, user_id: &str, action: &str, inputs_hash: &str, node: &str) -> Option<String> {
        let now = self.clock.now();
        let mut tokens = self.tokens.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tokens.retain(|_, held| held.expires > now);
        if tokens.len() >= STEP_UP_HELD {
            return None;
        }
        let token = random_hex(32);
        let binding = Binding { user_id: user_id.to_string(), action: action.to_string(), inputs_hash: inputs_hash.to_string(), node: node.to_string(), expires: now + STEP_UP_LIFETIME };
        tokens.insert(sha256_hex(&token), binding);
        Some(token)
    }

    fn consume(&self, user_id: &str, action: &str, inputs_hash: &str, node: &str, token: &str) -> Result<(), crate::admin::StepUpFail> {
        let now = self.clock.now();
        let mut tokens = self.tokens.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        tokens.retain(|_, held| held.expires > now);
        // Removed first: a token that is tried is spent, so a wrong binding cannot be probed.
        let Some(held) = tokens.remove(&sha256_hex(token)) else { return Err(crate::admin::StepUpFail::Invalid) };
        let fits = same_secret(&held.user_id, user_id) && same_secret(&held.action, action) && same_secret(&held.inputs_hash, inputs_hash) && same_secret(&held.node, node);
        if fits { Ok(()) } else { Err(crate::admin::StepUpFail::Invalid) }
    }
}

/// Creates a folder private to the user (0700), parents included.
pub fn private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes a file readable only by the user, replacing it whole.
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    replace_private(stage_private(path, text)?, path)
}

fn replace_private(staging: PathBuf, path: &Path) -> std::io::Result<()> {
    let result = std::fs::rename(&staging, path);
    if result.is_err() {
        let _ = std::fs::remove_file(staging);
    }
    result
}

/// `text` in a private file beside `path`, under a name unique to this call: two threads of one
/// server may write the same file at once.
fn stage_private(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    if let Some(parent) = path.parent() {
        private_dir(parent)?;
    }
    let staging = path.with_extension(format!("tmp-{}-{}", std::process::id(), random_hex(4)));
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    use std::io::Write;
    let mut file = options.open(&staging)?;
    let result = file.write_all(text.as_bytes()).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = std::fs::remove_file(&staging);
        return Err(error);
    }
    Ok(staging)
}

/// The owner token, created on first use. Callers creating it at once all get the first one
/// published: it is linked into place, which fails when another caller's is already there.
pub fn owner_token(state: &Path) -> std::io::Result<String> {
    let path = state.join("token");
    if let Ok(text) = std::fs::read_to_string(&path)
        && !text.trim().is_empty()
    {
        return Ok(text.trim().to_string());
    }
    let token = random_hex(32);
    let staging = stage_private(&path, &token)?;
    let linked = std::fs::hard_link(&staging, &path);
    match linked {
        Ok(()) => {
            let _ = std::fs::remove_file(&staging);
            Ok(token)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            match std::fs::read_to_string(&path) {
                Ok(text) if !text.trim().is_empty() => {
                    let _ = std::fs::remove_file(&staging);
                    Ok(text.trim().to_string())
                }
                // An empty file (an earlier write cut short) is replaced.
                _ => replace_private(staging, &path).map(|()| token),
            }
        }
        Err(err) => {
            let _ = std::fs::remove_file(&staging);
            Err(err)
        }
    }
}

/// A code waiting in `logins/` or `pairing/`, kept under its hash, with when it stops being good.
fn issue_code(dir: &Path, code: &str, lifetime: Duration) -> std::io::Result<()> {
    write_private(&dir.join(sha256_hex(code)), &json!({ "expires": now_secs() + lifetime.as_secs() }).to_string())
}

/// What happened when a one-time code was checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeOutcome {
    Valid,
    Expired,
    Unknown,
}

/// Takes a code: [`CodeOutcome::Valid`] when it existed and had not expired, [`CodeOutcome::Expired`]
/// when it existed past its deadline, and [`CodeOutcome::Unknown`] otherwise. Deleted on first check.
fn take_code_outcome(dir: &Path, code: &str) -> CodeOutcome {
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return CodeOutcome::Unknown;
    }
    sweep_taken(dir, PAIRING_LIFETIME);
    let path = dir.join(sha256_hex(code));
    // Several requests may each delete the same file (a Windows delete only marks it, and APFS lets
    // concurrent unlinks of one name all succeed), so a rename to a name of this request's own takes
    // the code: of renames at once, one finds it.
    let path = {
        let claimed = path.with_extension(format!("taken-{}", random_hex(8)));
        if std::fs::rename(&path, &claimed).is_err() {
            return CodeOutcome::Unknown;
        }
        claimed
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        let _ = std::fs::remove_file(&path);
        return CodeOutcome::Unknown;
    };
    // Removing the file is what takes the code: of requests that read it at once, one removes it.
    if std::fs::remove_file(&path).is_err() {
        return CodeOutcome::Unknown;
    }
    match serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value.get("expires").and_then(Value::as_u64))
    {
        Some(expires) if now_secs() <= expires => CodeOutcome::Valid,
        Some(_) => CodeOutcome::Expired,
        None => CodeOutcome::Unknown,
    }
}

/// Best effort: removes `.taken-*` files a failed read or remove left behind, once they are older
/// than `max_age` (a claimed file keeps the modification time of when its code was issued, so an
/// older one is past every code lifetime).
fn sweep_taken(dir: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let stale_name = entry.path().extension().and_then(|e| e.to_str()).is_some_and(|e| e.starts_with("taken-"));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if stale_name && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn take_code(dir: &Path, code: &str) -> bool {
    take_code_outcome(dir, code) == CodeOutcome::Valid
}

/// `ragon web open`: a fresh one-time login code.
pub fn issue_login_code(state: &Path) -> std::io::Result<String> {
    let code = random_hex(16);
    issue_code(&state.join("logins"), &code, LOGIN_LIFETIME)?;
    Ok(code)
}

pub fn take_login_code(state: &Path, code: &str) -> bool {
    take_code(&state.join("logins"), code)
}

/// Takes a code the desktop app issued for itself. The app keeps its codes in a folder of their
/// own: a `ragon web` older than the app's session would trade any code in `logins` for a session
/// of the whole UI, and this way it never finds the app's.
pub fn take_app_code(state: &Path, code: &str) -> bool {
    take_code(&state.join(APP_LOGINS), code)
}

/// `ragon web pair`: a fresh 8-digit pairing code.
pub fn issue_pairing_code(state: &Path) -> std::io::Result<String> {
    let code = format!("{:08}", rand::rng().random_range(0..100_000_000u32));
    issue_code(&state.join("pairing"), &code, PAIRING_LIFETIME)?;
    Ok(code)
}

pub fn take_pairing_code_outcome(state: &Path, code: &str) -> CodeOutcome {
    if code.len() == 8 && code.chars().all(|c| c.is_ascii_digit()) {
        take_code_outcome(&state.join("pairing"), code)
    } else {
        CodeOutcome::Unknown
    }
}

pub fn take_pairing_code(state: &Path, code: &str) -> bool {
    take_pairing_code_outcome(state, code) == CodeOutcome::Valid
}

/// Withdraws every pending pairing code: what too many wrong guesses lead to.
pub fn withdraw_pairing_codes(state: &Path) {
    let _ = std::fs::remove_dir_all(state.join("pairing"));
}

/// What a paired device is: a browser (its token is a cookie that opens the UI), a sync agent
/// (`ragon sync enable` on another machine, specs/DREAMFERENCE_RAGON_SYNC.md §5.1), whose token
/// is a bearer secret that opens `/api/sync/` and nothing else, or a primary node's automations
/// hop (`ragon web owner-pairing issue` on this member), whose `ragon_device` cookie opens
/// `/api/automations` and nothing else: no UI page, no bridge's powers, never a person's way in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Browser,
    Sync,
    Node,
    /// A phone bridge's device (`signal-*`), issued by this node itself: a legacy `browser` record
    /// that merely carries a bridge-shaped name is no bridge.
    Bridge,
}

impl DeviceKind {
    pub fn name(self) -> &'static str {
        match self {
            DeviceKind::Browser => "browser",
            DeviceKind::Sync => "sync",
            DeviceKind::Node => "node",
            DeviceKind::Bridge => "bridge",
        }
    }
}

/// What a paired device may do with other devices' threads (SYNC §5.1, the owner's answer O4):
/// `control` is every new pairing's, phones included; `watch` reads and follows only. A device may
/// always publish its own threads, whatever its scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Control,
    Watch,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Control => "control",
            Scope::Watch => "watch",
        }
    }

    pub fn parse(text: &str) -> Option<Scope> {
        match text {
            "control" => Some(Scope::Control),
            "watch" => Some(Scope::Watch),
            _ => None,
        }
    }
}

/// One paired device, as `devices.json` keeps it: never the token itself. A file written before
/// sync existed has neither `kind` nor `scope`: its devices are browsers with `control`.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub token_sha256: String,
    pub created: u64,
    pub last_used: u64,
    pub kind: DeviceKind,
    pub scope: Scope,
}

impl Device {
    /// Whether this record is a phone bridge's: issued as one, and named as one.
    pub fn is_bridge(&self) -> bool {
        self.kind == DeviceKind::Bridge && crate::ask::is_bridge_device(&self.name)
    }
}

fn devices_path(state: &Path) -> PathBuf {
    state.join("devices.json")
}

pub fn load_devices(state: &Path) -> Vec<Device> {
    let Ok(text) = std::fs::read_to_string(devices_path(state)) else { return Vec::new() };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&text) else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            Some(Device {
                id: item.get("id")?.as_str()?.to_string(),
                name: item.get("name")?.as_str()?.to_string(),
                token_sha256: item.get("token_sha256")?.as_str()?.to_string(),
                created: item.get("created")?.as_u64()?,
                last_used: item.get("last_used")?.as_u64()?,
                kind: match item.get("kind").and_then(Value::as_str) {
                    Some("sync") => DeviceKind::Sync,
                    Some("node") => DeviceKind::Node,
                    Some("bridge") => DeviceKind::Bridge,
                    _ => DeviceKind::Browser,
                },
                scope: item.get("scope").and_then(Value::as_str).and_then(Scope::parse).unwrap_or(Scope::Control),
            })
        })
        .collect()
}

fn save_devices(state: &Path, devices: &[Device]) -> std::io::Result<()> {
    let items: Vec<Value> = devices
        .iter()
        .map(|d| {
            json!({"id": d.id, "name": d.name, "token_sha256": d.token_sha256, "created": d.created, "last_used": d.last_used,
                "kind": d.kind.name(), "scope": d.scope.name()})
        })
        .collect();
    write_private(&devices_path(state), &serde_json::to_string_pretty(&items).unwrap_or_default())
}

/// Changes `devices.json` under its lock (`devices.lock`), read and written whole while it is held:
/// the server's requests and `ragon web revoke` in another process change the one file, and a change
/// made between another's read and its write would otherwise be lost (a pairing dropped, a revoked
/// device back). `change` says whether it changed anything to write.
fn change_devices<T>(state: &Path, change: impl FnOnce(&mut Vec<Device>) -> (T, bool)) -> std::io::Result<T> {
    private_dir(state)?;
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(state.join("devices.lock"))?;
    lock.lock()?;
    let mut devices = load_devices(state);
    let (result, changed) = change(&mut devices);
    if changed {
        save_devices(state, &devices)?;
    }
    Ok(result)
}

/// A name a person typed, made safe to keep and show: printable, at most 64 characters.
pub fn clean_device_name(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() { "unnamed device".to_string() } else { cleaned }
}

/// Pairs a device: returns its id and the token its cookie carries. Only this node's own bridge
/// issuance names a device `signal-*`; the record is then a bridge's, any other is a browser's.
pub fn add_device(state: &Path, name: &str) -> std::io::Result<(String, String)> {
    let kind = if crate::ask::is_bridge_device(&clean_device_name(name)) { DeviceKind::Bridge } else { DeviceKind::Browser };
    add_device_of(state, name, kind)
}

/// Pairs a device of either kind, with `control` (O4): returns its id and its token, 256 bits.
pub fn add_device_of(state: &Path, name: &str, kind: DeviceKind) -> std::io::Result<(String, String)> {
    let token = random_hex(32);
    let id = random_hex(4);
    change_devices(state, |devices| {
        devices.push(Device {
            id: id.clone(),
            name: clean_device_name(name),
            token_sha256: sha256_hex(&token),
            created: now_secs(),
            last_used: now_secs(),
            kind,
            scope: Scope::Control,
        });
        ((), true)
    })?;
    Ok((id, token))
}

/// `ragon web devices --scope <device> watch|control`: by id or exact name. Returns the devices changed.
pub fn set_scope(state: &Path, which: &str, scope: Scope) -> std::io::Result<Vec<Device>> {
    change_devices(state, |devices| {
        let mut changed = Vec::new();
        for device in devices.iter_mut().filter(|d| d.id == which || d.name == which) {
            device.scope = scope;
            changed.push(device.clone());
        }
        let any = !changed.is_empty();
        (changed, any)
    })
}

/// The browser a cookie's token belongs to. A sync agent's secret is no cookie: it opens only
/// `/api/sync/` ([`sync_device_for_token`]).
pub fn device_for_token(state: &Path, token: &str) -> Option<Device> {
    device_of_kind(state, token, &[DeviceKind::Browser, DeviceKind::Bridge])
}

/// The sync agent a bearer secret belongs to.
pub fn sync_device_for_token(state: &Path, token: &str) -> Option<Device> {
    device_of_kind(state, token, &[DeviceKind::Sync])
}

/// The device of `kind` a token belongs to, its last use brought up to date (at most once a minute).
fn device_of_kind(state: &Path, token: &str, kinds: &[DeviceKind]) -> Option<Device> {
    let hash = sha256_hex(token);
    let mut device = load_devices(state).into_iter().find(|d| kinds.contains(&d.kind) && same_secret(&d.token_sha256, &hash))?;
    let now = now_secs();
    if now.saturating_sub(device.last_used) >= 60 {
        device.last_used = now;
        // Read again under the lock: a device revoked meanwhile is not written back.
        let _ = change_devices(state, |devices| match devices.iter_mut().find(|d| d.id == device.id && d.token_sha256 == device.token_sha256) {
            Some(kept) => {
                kept.last_used = now;
                ((), true)
            }
            None => ((), false),
        });
    }
    Some(device)
}

/// `ragon web revoke <device>`: by id or by exact name. Returns the devices removed.
pub fn revoke_device(state: &Path, which: &str) -> std::io::Result<Vec<Device>> {
    revoke_devices_where(state, |d| d.id == which || d.name == which)
}

/// Revokes the one device with id `id`; a device merely named so stays.
pub fn revoke_device_by_id(state: &Path, id: &str) -> std::io::Result<Vec<Device>> {
    revoke_devices_where(state, |d| d.id == id)
}

fn revoke_devices_where(
    state: &Path,
    matches: impl Fn(&Device) -> bool,
) -> std::io::Result<Vec<Device>> {
    change_devices(state, |devices| {
        let (gone, kept): (Vec<Device>, Vec<Device>) =
            std::mem::take(devices).into_iter().partition(matches);
        *devices = kept;
        let any = !gone.is_empty();
        (gone, any)
    })
}

/// The `host:port` values a request may name in `Host`, and the origins it may come from.
#[derive(Clone, Debug)]
pub struct Addresses {
    pub hosts: BTreeSet<String>,
    /// The names of the primary's door, port 443: no port, and HTTPS only.
    door: std::sync::OnceLock<Door>,
}

#[derive(Clone, Debug)]
struct Door {
    names: BTreeSet<String>,
    /// The home folder, and what reads the cluster's name of now below it (door.rs).
    cluster: (PathBuf, fn(&Path) -> String),
}

impl Addresses {
    /// Loopback names always; on the LAN, also every given address and name.
    pub fn new(port: u16, lan_names: &[String]) -> Addresses {
        let mut hosts: BTreeSet<String> =
            ["127.0.0.1", "localhost", "[::1]"].iter().map(|name| format!("{name}:{port}")).collect();
        for name in lan_names {
            let name = if name.contains(':') && !name.starts_with('[') { format!("[{name}]") } else { name.clone() };
            hosts.insert(format!("{}:{port}", name.to_ascii_lowercase()));
        }
        Addresses { hosts, door: std::sync::OnceLock::new() }
    }

    /// Also the names an HTTPS front on the user's overlay forwards here, as browsers send them
    /// (no port appended: the front listens on its own).
    pub fn with_public(mut self, names: &[String]) -> Addresses {
        self.hosts.extend(names.iter().map(|name| name.trim().to_ascii_lowercase()).filter(|name| !name.is_empty()));
        self
    }

    /// Also the names clients use at the primary's door (door.rs), and loopback there.
    /// The cluster's own name is not among `names`: an admin may change it while this runs.
    pub fn open_door(&self, cluster: (PathBuf, fn(&Path) -> String), names: &[String]) {
        let own = ["127.0.0.1", "localhost", "[::1]"].iter().map(|name| (*name).to_string());
        let given = names.iter().map(|name| {
            let name = name.trim().to_ascii_lowercase();
            if name.contains(':') && !name.starts_with('[') { format!("[{name}]") } else { name }
        });
        let names = own.chain(given).filter(|name| !name.is_empty()).collect();
        let _ = self.door.set(Door { names, cluster });
    }

    fn door_ok(&self, host: &str) -> bool {
        let name = host.strip_suffix(":443").unwrap_or(host);
        self.door.get().is_some_and(|door| door.names.contains(name) || (door.cluster.1)(&door.cluster.0) == name)
    }

    /// Whether a `Host` header names this server.
    pub fn host_ok(&self, host: Option<&str>) -> bool {
        host.map(|host| host.trim().to_ascii_lowercase()).is_some_and(|host| self.hosts.contains(&host) || self.door_ok(&host))
    }

    /// Whether an `Origin` header is one of this server's own.
    pub fn origin_ok(&self, origin: Option<&str>) -> bool {
        let Some(origin) = origin else { return false };
        let origin = origin.trim().to_ascii_lowercase();
        if origin.strip_prefix("https://").is_some_and(|host| self.door_ok(host)) {
            return true;
        }
        origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")).is_some_and(|host| self.hosts.contains(host))
    }
}

/// The value of one cookie in a `Cookie` header.
pub fn cookie<'a>(header: Option<&'a str>, name: &str) -> Option<&'a str> {
    cookies(header, name).next()
}

/// Every value a `Cookie` header carries for `name`. Cookies ignore the port, so another service
/// on this host can set one of ours ahead of the real one: a check tries each value, not the first.
pub fn cookies<'a>(header: Option<&'a str>, name: &str) -> impl Iterator<Item = &'a str> {
    header.unwrap_or("").split(';').map(str::trim).filter_map(move |pair| {
        let (key, value) = pair.split_once('=')?;
        (key.trim() == name).then_some(value.trim())
    })
}

/// The primary node's automations hop whose token one of the request's `ragon_device` cookies
/// carries ([`DeviceKind::Node`]): only `/api/automations` asks for it.
pub fn node_device_for_cookie(state: &Path, header: Option<&str>) -> Option<Device> {
    cookies(header, DEVICE_COOKIE).find_map(|token| device_of_kind(state, token, &[DeviceKind::Node]))
}

/// The paired device whose token one of the request's device cookies carries.
pub fn device_for_cookie(state: &Path, header: Option<&str>) -> Option<Device> {
    device_cookie(state, header).map(|(_, device)| device)
}

/// The first of the request's device cookies that is a paired device's token, with that device.
pub fn device_cookie<'a>(state: &Path, header: Option<&'a str>) -> Option<(&'a str, Device)> {
    cookies(header, DEVICE_COOKIE).find_map(|token| Some((token, device_for_token(state, token)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-web-auth-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[cfg(unix)]
    #[test]
    fn failed_private_write_removes_its_staging_file() {
        const CHILD_DIR: &str = "RAGON_TEST_PRIVATE_WRITE_DIR";
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            let path = PathBuf::from(dir).join("state.json");
            // SAFETY: this child runs only this test. Oversized files return EFBIG.
            unsafe {
                let mut limit = std::mem::zeroed::<libc::rlimit>();
                assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
                limit.rlim_cur = 1024;
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            }
            for _ in 0..2 {
                let error = write_private(&path, &"x".repeat(4096)).unwrap_err();
                assert_eq!(error.raw_os_error(), Some(libc::EFBIG));
            }
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write_private(&path, "original").unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "auth::tests::failed_private_write_removes_its_staging_file",
                   "--include-ignored"])
            .env(CHILD_DIR, dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "original");

        let blocked = dir.path().join("blocked.json");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_private(&blocked, "replacement").is_err());
        assert!(blocked.is_dir());
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["blocked.json", "state.json"]);
    }

    #[test]
    fn a_stale_claimed_file_is_swept_at_the_next_take() {
        let dir = scratch("sweeptaken");
        std::fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("deadbeef.taken-0123abcd");
        std::fs::write(&stale, "{}").unwrap();
        let other = dir.join("keep.txt");
        std::fs::write(&other, "x").unwrap();
        sweep_taken(&dir, Duration::from_secs(3600));
        assert!(stale.exists(), "a recent claimed file is kept");
        std::thread::sleep(Duration::from_millis(1100));
        sweep_taken(&dir, Duration::from_secs(1));
        assert!(!stale.exists(), "an old claimed file is removed");
        assert!(other.exists(), "other files are left alone");
        let fresh = dir.join("cafe.taken-1");
        std::fs::write(&fresh, "{}").unwrap();
        take_code(&dir, "nothing");
        assert!(fresh.exists(), "a take keeps a recent claimed file");
    }

    #[test]
    fn a_code_taken_by_many_requests_at_once_is_taken_once() {
        let dir = scratch("takeonce");
        std::fs::create_dir_all(&dir).unwrap();
        issue_code(&dir, "abc123", Duration::from_secs(60)).unwrap();
        let wins = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..16 {
                scope.spawn(|| {
                    if take_code(&dir, "abc123") {
                        wins.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                });
            }
        });
        assert_eq!(wins.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!take_code(&dir, "abc123"), "a used code stays used");
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert!(leftovers.is_empty(), "no claimed file is left behind: {leftovers:?}");
        issue_code(&dir, "old456", Duration::from_secs(0)).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(!take_code(&dir, "old456"), "an expired code is refused");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `ClusterName.set` writes the file; the page that runs takes the new name and drops the old.
    #[cfg(unix)]
    #[test]
    fn a_changed_cluster_name_counts_at_once() {
        let home = tempfile::tempdir().unwrap();
        let settings = home.path().join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let addresses = Addresses::new(3100, &[]);
        addresses.open_door((home.path().to_path_buf(), crate::door::cluster_host), &["boxa.local".to_string()]);
        for (written, other) in [("ragon", "office"), ("office", "ragon")] {
            std::fs::write(&settings, serde_json::json!({ "cluster_name": written }).to_string()).unwrap();
            for (name, taken) in [(written, true), ("boxa", true), (other, false)] {
                assert_eq!(addresses.host_ok(Some(&format!("{name}.local"))), taken, "{name} while {written}");
                assert_eq!(addresses.origin_ok(Some(&format!("https://{name}.local"))), taken, "{name} while {written}");
            }
        }
    }

    #[test]
    fn the_doors_names_are_this_servers_over_https_and_only_once_it_is_open() {
        let addresses = Addresses::new(3100, &[]);
        assert!(!addresses.host_ok(Some("ragon.local")));
        addresses.open_door((PathBuf::new(), |_| "ragon.local".to_string()), &["192.168.1.2".to_string(), "fd00::5".to_string()]);
        for host in ["Ragon.local", "ragon.local:443", "192.168.1.2", "[fd00::5]", "localhost"] {
            assert!(addresses.host_ok(Some(host)), "{host}");
            assert!(addresses.origin_ok(Some(&format!("https://{host}"))), "{host}");
            assert!(!addresses.origin_ok(Some(&format!("http://{host}"))), "{host}: another port's plain page");
        }
        for host in ["evil.example", "ragon.local:3100", "192.168.1.3", ""] {
            assert!(!addresses.host_ok(Some(host)), "{host}");
        }
        assert!(addresses.host_ok(Some("127.0.0.1:3100")) && addresses.origin_ok(Some("http://127.0.0.1:3100")));
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_owner_token_is_private_and_stable() {
        let state = scratch("token");
        let first = owner_token(&state).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(owner_token(&state).unwrap(), first);
        #[cfg(unix)]
        {
            assert_eq!(mode(&state.join("token")), 0o600);
            assert_eq!(mode(&state), 0o700);
        }
    }

    /// Processes starting at once (the server, `ragon web open`, a bridge) all get the one token.
    #[test]
    fn callers_creating_the_owner_token_at_once_get_the_same_one() {
        for round in 0..20 {
            let state = scratch(&format!("token-race-{round}"));
            let start = std::sync::Arc::new(std::sync::Barrier::new(8));
            let callers: Vec<_> = (0..8)
                .map(|_| {
                    let (state, start) = (state.clone(), start.clone());
                    std::thread::spawn(move || {
                        start.wait();
                        owner_token(&state).unwrap()
                    })
                })
                .collect();
            let tokens: BTreeSet<String> = callers
                .into_iter()
                .map(|caller| caller.join().unwrap())
                .collect();
            assert_eq!(tokens.len(), 1, "round {round}: {tokens:?}");
            assert_eq!(
                std::fs::read_to_string(state.join("token")).unwrap().trim(),
                tokens.first().unwrap()
            );
            let _ = std::fs::remove_dir_all(&state);
        }
    }

    #[test]
    fn a_login_code_works_once() {
        let state = scratch("login");
        let code = issue_login_code(&state).unwrap();
        assert!(take_login_code(&state, &code));
        assert!(!take_login_code(&state, &code));
        assert!(!take_login_code(&state, "../token"));
        assert!(!take_login_code(&state, ""));
    }

    #[test]
    fn an_expired_code_is_refused_and_deleted() {
        let state = scratch("expired");
        let dir = state.join("pairing");
        let file = dir.join(sha256_hex("12345678"));
        write_private(&file, &json!({"expires": now_secs() - 1}).to_string()).unwrap();
        assert!(!take_pairing_code(&state, "12345678"));
        assert!(!file.exists());
    }

    #[test]
    fn a_listing_of_the_pending_codes_shows_no_code() {
        // A sandboxed command can read this folder; it must not find a code it could use.
        let state = scratch("listing");
        let login = issue_login_code(&state).unwrap();
        let pairing = issue_pairing_code(&state).unwrap();
        for dir in ["logins", "pairing"] {
            for entry in std::fs::read_dir(state.join(dir)).unwrap() {
                let name = entry.unwrap().file_name().to_string_lossy().into_owned();
                assert!(name != login && name != pairing && !name.contains(&pairing), "{name}");
            }
        }
        assert!(take_login_code(&state, &login) && take_pairing_code(&state, &pairing));
    }

    #[test]
    fn pairing_codes_are_eight_digits_and_one_use() {
        let state = scratch("pair");
        let code = issue_pairing_code(&state).unwrap();
        assert_eq!(code.len(), 8);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
        assert!(!take_pairing_code(&state, "abcdefgh"));
        assert!(take_pairing_code(&state, &code));
        assert!(!take_pairing_code(&state, &code));
        let other = issue_pairing_code(&state).unwrap();
        withdraw_pairing_codes(&state);
        assert!(!take_pairing_code(&state, &other));
    }

    #[test]
    fn a_code_of_the_wrong_shape_is_refused_even_when_one_like_it_is_pending() {
        let state = scratch("shape");
        let (logins, pairing) = (state.join("logins"), state.join("pairing"));
        for code in ["", "ab/cd"] {
            issue_code(&logins, code, LOGIN_LIFETIME).unwrap();
            assert!(!take_login_code(&state, code), "{code:?}");
        }
        for code in ["1234567", "123456789", "1234567a"] {
            issue_code(&pairing, code, PAIRING_LIFETIME).unwrap();
            assert!(!take_pairing_code(&state, code), "{code:?}");
        }
    }

    #[test]
    fn a_pairing_code_is_no_login_code() {
        let state = scratch("kinds-of-code");
        let code = issue_pairing_code(&state).unwrap();
        assert!(!take_login_code(&state, &code));
        assert!(take_pairing_code(&state, &code), "the refused login left the pairing code pending");
    }

    #[test]
    fn a_code_lasts_its_own_lifetime_and_no_longer() {
        let state = scratch("lifetimes");
        issue_login_code(&state).unwrap();
        issue_pairing_code(&state).unwrap();
        for (dir, lifetime) in [("logins", LOGIN_LIFETIME), ("pairing", PAIRING_LIFETIME)] {
            let entry = std::fs::read_dir(state.join(dir)).unwrap().next().unwrap().unwrap();
            let text = std::fs::read_to_string(entry.path()).unwrap();
            let expires = serde_json::from_str::<Value>(&text).unwrap()["expires"].as_u64().unwrap();
            let left = expires.saturating_sub(now_secs());
            assert!(left <= lifetime.as_secs() && left + 30 >= lifetime.as_secs(), "{dir}: {left}s left");
        }
    }

    #[test]
    fn an_empty_owner_token_file_is_replaced() {
        let state = scratch("empty-token");
        write_private(&state.join("token"), "\n").unwrap();
        let token = owner_token(&state).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(std::fs::read_to_string(state.join("token")).unwrap().trim(), token);
    }

    #[test]
    fn a_code_sent_by_many_requests_at_once_works_for_one() {
        // Whoever read a code over the owner's shoulder must not pair beside them unnoticed.
        let state = scratch("race");
        for _ in 0..50 {
            let code = issue_pairing_code(&state).unwrap();
            let barrier = std::sync::Barrier::new(8);
            let taken = std::thread::scope(|scope| {
                let tries: Vec<_> = (0..8)
                    .map(|_| {
                        scope.spawn(|| {
                            barrier.wait();
                            take_pairing_code(&state, &code)
                        })
                    })
                    .collect();
                tries.into_iter().map(|attempt| attempt.join().unwrap()).filter(|taken| *taken).count()
            });
            assert_eq!(taken, 1);
        }
    }

    #[test]
    fn revoking_by_id_leaves_a_device_named_like_that_id() {
        let state = scratch("revoke-by-id");
        let (phone, _) = add_device(&state, "phone").unwrap();
        let (_, agent_token) = add_device_of(&state, &phone, DeviceKind::Sync).unwrap();
        assert_eq!(revoke_device_by_id(&state, &phone).unwrap().len(), 1);
        assert!(
            sync_device_for_token(&state, &agent_token).is_some(),
            "the agent named after the phone's id is still paired"
        );
    }

    #[test]
    fn devices_keep_only_a_hash_and_can_be_revoked() {
        let state = scratch("devices");
        let (id, token) = add_device(&state, "Owner's phone\u{7}").unwrap();
        let text = std::fs::read_to_string(state.join("devices.json")).unwrap();
        assert!(!text.contains(&token), "the token itself is never stored");
        let device = device_for_token(&state, &token).unwrap();
        assert_eq!((device.id.as_str(), device.name.as_str()), (id.as_str(), "Owner's phone"));
        assert!(device_for_token(&state, "wrong").is_none());
        assert_eq!((device.kind, device.scope), (DeviceKind::Browser, Scope::Control));
        assert_eq!(revoke_device(&state, &id).unwrap().len(), 1);
        assert!(device_for_token(&state, &token).is_none());
        #[cfg(unix)]
        assert_eq!(mode(&state.join("devices.json")), 0o600);
    }

    #[test]
    fn a_device_name_is_cut_to_sixty_four_characters() {
        assert_eq!(clean_device_name(&"x".repeat(100)).chars().count(), 64);
        assert_eq!(clean_device_name("\u{7}\n"), "unnamed device");
    }

    #[test]
    fn a_device_used_after_a_minute_has_its_last_use_written_to_it_alone() {
        let state = scratch("last-used");
        let (_, first) = add_device(&state, "first").unwrap();
        let (_, second) = add_device(&state, "second").unwrap();
        // Two devices under one id (ids are short): the use is written to the one whose token it was.
        change_devices(&state, |devices| {
            let id = devices[0].id.clone();
            for device in devices.iter_mut() {
                device.id = id.clone();
                device.last_used = 0;
            }
            ((), true)
        })
        .unwrap();
        assert!(device_for_token(&state, &second).is_some());
        let devices = load_devices(&state);
        assert_eq!(devices[0].last_used, 0, "the other device's last use is untouched");
        assert!(devices[1].last_used + 30 >= now_secs(), "the use was written");
        assert!(device_for_token(&state, &first).is_some());
        assert!(load_devices(&state)[0].last_used + 30 >= now_secs());
    }

    #[test]
    fn devices_paired_and_revoked_at_once_are_none_of_them_lost() {
        let state = scratch("devices-at-once");
        let (kept_id, _) = add_device(&state, "kept").unwrap();
        let doomed: Vec<String> = (0..8).map(|n| add_device(&state, &format!("doomed-{n}")).unwrap().0).collect();
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let state = state.clone();
                let doomed = doomed[n].clone();
                std::thread::spawn(move || {
                    for i in 0..10 {
                        add_device(&state, &format!("new-{n}-{i}")).unwrap();
                    }
                    assert_eq!(revoke_device(&state, &doomed).unwrap().len(), 1);
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let devices = load_devices(&state);
        assert_eq!(devices.len(), 1 + 80, "every pairing kept");
        assert!(devices.iter().any(|d| d.id == kept_id));
        assert!(devices.iter().all(|d| !doomed.contains(&d.id)), "every revoked device stays revoked");
    }

    #[test]
    fn only_a_bridge_issued_as_one_is_a_bridge_not_a_browser_with_that_name() {
        let state = scratch("bridgekind");
        let (_, issued) = add_device(&state, "signal-bridge").unwrap();
        assert!(device_for_token(&state, &issued).unwrap().is_bridge());
        let (_, browser) = add_device_of(&state, "signal-work", DeviceKind::Browser).unwrap();
        let named = device_for_token(&state, &browser).unwrap();
        assert!(!named.is_bridge(), "a browser record named like a bridge confers nothing");
        let (_, phone) = add_device(&state, "phone").unwrap();
        assert!(!device_for_token(&state, &phone).unwrap().is_bridge());
    }

    #[test]
    fn a_sync_secret_is_no_cookie_and_a_cookie_no_sync_secret() {
        let state = scratch("kinds");
        let (_, browser) = add_device(&state, "phone").unwrap();
        let (agent_id, agent) = add_device_of(&state, "laptop", DeviceKind::Sync).unwrap();
        assert!(device_for_token(&state, &browser).is_some());
        assert!(device_for_token(&state, &agent).is_none(), "an agent's secret opens no page");
        assert!(sync_device_for_token(&state, &browser).is_none(), "a cookie is no agent");
        let device = sync_device_for_token(&state, &agent).unwrap();
        assert_eq!((device.id.as_str(), device.kind, device.scope), (agent_id.as_str(), DeviceKind::Sync, Scope::Control));
    }

    #[test]
    fn every_pairing_gets_control_and_a_scope_can_be_narrowed() {
        let state = scratch("scopes");
        let (id, token) = add_device(&state, "phone").unwrap();
        assert_eq!(set_scope(&state, "phone", Scope::Watch).unwrap().len(), 1);
        assert_eq!(device_for_token(&state, &token).unwrap().scope, Scope::Watch);
        assert_eq!(set_scope(&state, &id, Scope::Control).unwrap().len(), 1);
        assert_eq!(device_for_token(&state, &token).unwrap().scope, Scope::Control);
        assert!(set_scope(&state, "nobody", Scope::Watch).unwrap().is_empty());
    }

    #[test]
    fn a_devices_file_from_before_sync_reads_as_browsers_with_control() {
        let state = scratch("old-file");
        write_private(
            &state.join("devices.json"),
            r#"[{"id":"ab12","name":"phone","token_sha256":"x","created":1,"last_used":2}]"#,
        )
        .unwrap();
        let devices = load_devices(&state);
        assert_eq!((devices[0].kind, devices[0].scope), (DeviceKind::Browser, Scope::Control));
    }

    #[test]
    fn hosts_and_origins_must_be_the_servers_own() {
        let local = Addresses::new(3100, &[]);
        assert!(local.host_ok(Some("127.0.0.1:3100")));
        assert!(local.host_ok(Some("LOCALHOST:3100")));
        assert!(!local.host_ok(Some("evil.example:3100")), "DNS rebinding");
        assert!(!local.host_ok(Some("127.0.0.1:3000")));
        assert!(!local.host_ok(None));
        assert!(local.origin_ok(Some("http://localhost:3100")));
        assert!(!local.origin_ok(Some("http://evil.example")));
        assert!(!local.origin_ok(Some("null")));
        assert!(!local.origin_ok(None));
        let lan = Addresses::new(3100, &["192.168.50.105".to_string(), "gx10-1a2b.local".to_string()]);
        assert!(lan.host_ok(Some("192.168.50.105:3100")));
        assert!(lan.origin_ok(Some("http://gx10-1a2b.local:3100")));
        assert!(!local.host_ok(Some("192.168.50.105:3100")), "loopback-only refuses the LAN address");
    }

    #[test]
    fn an_ipv6_address_is_named_in_brackets() {
        let lan = Addresses::new(3100, &["2001:DB8::5".to_string()]);
        assert!(lan.host_ok(Some("[2001:db8::5]:3100")));
        assert!(lan.origin_ok(Some("http://[2001:db8::5]:3100")));
    }

    #[test]
    fn a_blank_public_name_lets_no_empty_host_in() {
        let addresses = Addresses::new(3100, &[]).with_public(&[String::new(), "  ".to_string()]);
        assert!(!addresses.host_ok(Some("")));
        assert!(!addresses.host_ok(Some("  ")));
        assert!(!addresses.origin_ok(Some("http://")));
    }

    #[test]
    fn an_origin_counts_only_over_http_or_https() {
        let local = Addresses::new(3100, &[]);
        assert!(local.origin_ok(Some("https://localhost:3100")));
        for origin in ["ws://localhost:3100", "ftp://127.0.0.1:3100", "chrome-extension://localhost:3100"] {
            assert!(!local.origin_ok(Some(origin)), "{origin}");
        }
    }

    #[test]
    fn cookies_are_read_by_name() {
        let header = Some("a=1; ragon_session=abc; ragon_device=def");
        assert_eq!(cookie(header, SESSION_COOKIE), Some("abc"));
        assert_eq!(cookie(header, DEVICE_COOKIE), Some("def"));
        assert_eq!(cookie(header, "missing"), None);
        assert_eq!(cookie(None, SESSION_COOKIE), None);
        let longer = Some("ragon_sessionx=abc; ragon_device_old=def");
        assert_eq!(cookie(longer, SESSION_COOKIE), None, "a longer name is another cookie");
        assert_eq!(cookie(longer, DEVICE_COOKIE), None);
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("abc", "abcd"));
    }
}
