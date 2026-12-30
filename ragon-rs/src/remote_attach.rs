//! The client side of an attach on Windows and macOS: trust and the dial
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §8 "Windows and macOS clients", row RS8, test T14).
//!
//! Two jobs, both closed by default:
//!
//! * **Ragon's own dial** trusts the node's pinned CA and nothing else: the pin file
//!   `<ragon home>/nodes/<id>/ca.pem` goes to Codex as `CODEX_CA_CERTIFICATE` (A6). [`prepare`]
//!   refuses, with a sentence, when there is no pin, when the pin is not exactly one certificate,
//!   when a presented CA differs from it, when the address is plain `ws://` to another machine,
//!   when a bearer would go over plain `ws://` to another machine, or when the operating system is
//!   unknown. It never pins (no trust on first use here) and never falls back to the system roots.
//! * **An unmodified Codex** trusts the user's own store. [`ensure_user_store_trust`] puts the pinned
//!   CA in the current user's store (Windows `Root` with `-user`, the macOS login keychain; never the
//!   machine's) and then lists the store for the CA's SHA-256: a command that exits 0 but left no
//!   certificate in the listing is an error. A listing shows the certificate is *present*, not that
//!   the system *trusts* it for TLS, and the real tools' output formats are unproven until the
//!   Windows and macOS box rows run (the spec's section 14.4, RS8). `pin::import_into_trust_store` stays the best-effort one for
//!   browsers; attach never depends on it.
//!
//! Every operating-system branch takes the system's name as a parameter and builds commands as data,
//! so the Windows and macOS rules run in the Linux suite against stand-ins; the runs on the real
//! systems are the later box rows of the spec's section 14.4 (RS8).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest, Sha256};

use crate::auth::CA_ENV;

/// An operating system a client runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Windows,
    MacOs,
    Linux,
}

impl Host {
    /// `windows`, `macos` or `darwin`, `linux`. Anything else is refused, never guessed.
    pub fn parse(os: &str) -> Result<Host, Refusal> {
        match os {
            "windows" => Ok(Host::Windows),
            "macos" | "darwin" => Ok(Host::MacOs),
            "linux" => Ok(Host::Linux),
            other => Err(Refusal::UnknownOs(other.chars().take(32).collect())),
        }
    }

    pub fn current() -> Result<Host, Refusal> {
        Host::parse(std::env::consts::OS)
    }
}

/// Why an attach or a trust step stopped. Every variant is a sentence a person can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    UnknownOs(String),
    /// The address is not one the client may dial (reason).
    BadAddress(&'static str),
    /// A bearer must not cross a network in the clear.
    BearerOverPlain,
    NoBearer,
    NotPinned(String),
    PinUnreadable(String),
    PinNotOneCertificate,
    /// The CA a node presents is not the pinned one.
    Changed(String),
    /// The pin's path is one a Windows client must not hand to Codex (a share, a relative path).
    PinPath(&'static str),
    StoreCommandFailed(String),
    NotInUserStore,
    /// The dial failed before or at the handshake (no bearer was sent).
    Unreachable(String),
    /// The server answered, but not as a WebSocket upgrade.
    NotAnUpgrade(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::UnknownOs(os) => write!(f, "Attaching is not supported on {os:?}."),
            Refusal::BadAddress(why) => write!(f, "That address cannot be used to attach: {why}."),
            Refusal::BearerOverPlain => write!(f, "Refusing to send your sign-in over plain ws:// to another machine; use wss://."),
            Refusal::NoBearer => write!(f, "You are not signed in: run ragon login first."),
            Refusal::NotPinned(node) => write!(f, "No certificate is pinned for {node} yet: run ragon login against it first. Attach never trusts a node on first sight."),
            Refusal::PinUnreadable(why) => write!(f, "The pinned certificate cannot be read: {why}."),
            Refusal::PinNotOneCertificate => write!(f, "The pinned certificate file is not exactly one certificate; run ragon login."),
            Refusal::Changed(node) => write!(f, "The certificate of {node} has changed. If the node was set up again, run ragon login."),
            Refusal::PinPath(why) => write!(f, "The pinned certificate's path cannot be used: {why}."),
            Refusal::StoreCommandFailed(why) => write!(f, "Adding the certificate to your trust store failed: {why}."),
            Refusal::NotInUserStore => write!(f, "The certificate is not in your trust store after the import; an unmodified Codex would not trust the node."),
            Refusal::Unreachable(why) => write!(f, "Could not connect and verify the node: {why}."),
            Refusal::NotAnUpgrade(why) => write!(f, "The node did not accept the session connection: {why}."),
        }
    }
}

impl std::error::Error for Refusal {}

/// A checked `--remote` address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub loopback: bool,
}

impl Target {
    /// The URL the HTTP stack dials (`https` or `http`).
    pub fn http_url(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        format!("{}://{host}:{}/", if self.secure { "https" } else { "http" }, self.port)
    }
}

/// Codex's checks of `--remote`, kept here for the client's own dial (R1): `ws://` or `wss://`, a
/// host, an explicit port, the path `/`, no user information, query or fragment. Plain `ws://` is
/// for this machine only.
pub fn parse_target(address: &str) -> Result<Target, Refusal> {
    let text = address;
    if text.is_empty() || text.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\') {
        return Err(Refusal::BadAddress("it has spaces, control characters or a backslash"));
    }
    let url = reqwest::Url::parse(text).map_err(|_| Refusal::BadAddress("it is not a URL"))?;
    let secure = match url.scheme() {
        "wss" => true,
        "ws" => false,
        _ => return Err(Refusal::BadAddress("it must start with wss:// (or ws:// on this machine)")),
    };
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(Refusal::BadAddress("it must not carry user information, a query or a fragment"));
    }
    // URL canonicalization erases default ports and can simplify path segments.
    let authority = text.split_once("://").and_then(|(_, rest)| rest.strip_suffix('/'))
        .filter(|s| !s.contains(['/', '@', '?', '#']))
        .ok_or(Refusal::BadAddress("it needs an authority and the path /"))?;
    let (_, digits) = authority.rsplit_once(':').ok_or(Refusal::BadAddress("it needs an explicit port"))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Refusal::BadAddress("it needs an explicit port"));
    }
    let port = url.port_or_known_default().ok_or(Refusal::BadAddress("it has no effective port"))?;
    let raw = url.host_str().unwrap_or_default();
    let host = raw.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err(Refusal::BadAddress("it has no host"));
    }
    let loopback = host == "localhost"
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if !secure && !loopback {
        return Err(Refusal::BearerOverPlain);
    }
    Ok(Target { secure, host, port, loopback })
}

/// The SHA-256 of the pinned certificate's DER, lowercase hex.
pub fn fingerprint(pem: &str) -> Result<String, Refusal> {
    let one = crate::remote_join::one_certificate(pem.as_bytes()).map_err(|_| Refusal::PinNotOneCertificate)?;
    let body: String = one.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| Refusal::PinNotOneCertificate)?;
    Ok(hex(&Sha256::digest(&der)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What `CODEX_CA_CERTIFICATE` may name on `host`. Relative paths and, on Windows, network shares
/// (`\\server\share`, which anybody on the network could write) are refused; the extended-length
/// form of a drive path (`\\?\C:\…`) is local and allowed.
pub fn pin_path_ok(host: Host, text: &str) -> Result<(), Refusal> {
    if text.is_empty() || text.contains('\0') || text.contains('\n') || text.contains('\r') {
        return Err(Refusal::PinPath("it is empty or has control characters"));
    }
    match host {
        Host::Windows => {
            let drive = text.strip_prefix(r"\\?\").unwrap_or(text).as_bytes();
            if drive.len() < 3 || !drive[0].is_ascii_alphabetic() || drive[1] != b':' || !matches!(drive[2], b'\\' | b'/') {
                return Err(Refusal::PinPath("it is not an absolute drive path"));
            }
        }
        Host::MacOs | Host::Linux => {
            if !text.starts_with('/') {
                return Err(Refusal::PinPath("it is not absolute"));
            }
        }
    }
    Ok(())
}

/// A node's pinned CA, read and checked: exactly one certificate, at a path Codex may be handed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    /// The node it is the pin of.
    pub node_id: String,
    pub ca_path: PathBuf,
    pub fingerprint: String,
    pub pem: String,
}

impl Pin {
    /// The variable Codex's dial trusts (A6), and only that: no other trust is added.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        vec![(CA_ENV, self.ca_path.to_string_lossy().into_owned())]
    }
}

/// Reads the pin of `node_id`. Never creates one: a missing pin is [`Refusal::NotPinned`], so this
/// path has no trust on first use.
pub fn load_pin(host: Host, ragon_home: &Path, node_id: &str) -> Result<Pin, Refusal> {
    read_pin(host, crate::auth::pin::path(ragon_home, node_id), node_id)
}

/// [`load_pin`] for the machine itself, at its model port or its VPN name.
pub fn load_machine_pin(host: Host, ragon_home: &Path, node_id: &str) -> Result<Pin, Refusal> {
    read_pin(host, crate::auth::pin::of_machine(ragon_home, node_id), node_id)
}

/// [`load_pin`] for a connection to `url`: the authority proven for that address, where one is kept.
pub fn load_pin_at(host: Host, ragon_home: &Path, node_id: &str, url: &str) -> Result<Pin, Refusal> {
    read_pin(host, crate::auth::pin::path_at(ragon_home, node_id, url), node_id)
}

fn read_pin(host: Host, ca_path: PathBuf, node_id: &str) -> Result<Pin, Refusal> {
    // The path rule is the running system's: a Windows path is meaningless on a Linux test host,
    // where the rule itself is exercised through `pin_path_ok` alone.
    if Host::current().ok() == Some(host) {
        pin_path_ok(host, &ca_path.to_string_lossy())?;
    }
    let text = crate::auth::pin::read_file(&ca_path)
        .map_err(Refusal::PinUnreadable)?
        .ok_or_else(|| Refusal::NotPinned(node_id.to_string()))?;
    let pem = crate::remote_join::one_certificate(&text).map_err(|_| Refusal::PinNotOneCertificate)?;
    let fingerprint = fingerprint(&pem)?;
    Ok(Pin { node_id: node_id.to_string(), ca_path, fingerprint, pem })
}

/// Prepare an authenticated session against the exact TLS origin the primary proved.
pub(crate) async fn signed_plan(home: &Path, id: &str, address: &str) -> Result<(Plan, String), Refusal> {
    let target = parse_target(address)?;
    if !target.secure { return Err(Refusal::BearerOverPlain) }
    let peer = crate::auth::prove::prove(home, &target.http_url()).await
        .map_err(|error| Refusal::Unreachable(error.to_string()))?;
    if peer.info().primary_id != id { return Err(Refusal::Changed(id.to_owned())); }
    let bearer = peer.bearer(home).ok_or(Refusal::NoBearer)?;
    let path = peer.ca_file(home).map_err(|error| Refusal::PinUnreadable(error.to_string()))?;
    let pin = read_pin(Host::current()?, path, id)?;
    if pin.fingerprint != fingerprint(std::str::from_utf8(peer.pem()).map_err(|_| Refusal::PinNotOneCertificate)?)? {
        return Err(Refusal::Changed(id.to_owned()));
    }
    Ok((Plan { target, pin }, bearer))
}

/// What Ragon's own attach needs, after every check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub target: Target,
    pub pin: Pin,
}

/// A client that trusts the plan's node by its pinned CA and nothing else: no proxy, no system roots, no
/// redirect, https only for a secure target, every call bounded.
pub fn pinned_client(plan: &Plan) -> Result<reqwest::Client, Refusal> {
    let trust = crate::auth::pin::trust(plan.pin.pem.as_bytes(), &plan.pin.node_id, &plan.target.http_url());
    crate::proxy::trusting(crate::destination::apply(reqwest::Client::builder()), &trust)
        .no_proxy()
        .https_only(plan.target.secure)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| Refusal::Unreachable(error.to_string()))
}

/// Checks everything before anything leaves the machine. `presented` is a CA a node showed (for
/// example fetched with the address); when given it must equal the pin. `bearer` is checked for its
/// presence and the rule that it never goes over plain `ws://` to another machine.
pub fn prepare(os: &str, ragon_home: &Path, node_id: &str, address: &str, bearer: Option<&str>, presented: Option<&str>) -> Result<Plan, Refusal> {
    let host = Host::parse(os)?;
    let target = parse_target(address)?;
    if bearer.is_none_or(|b| b.trim().is_empty()) {
        return Err(Refusal::NoBearer);
    }
    if !target.secure && !target.loopback {
        return Err(Refusal::BearerOverPlain);
    }
    let pin = load_pin_at(host, ragon_home, node_id, &target.http_url())?;
    if let Some(seen) = presented
        && fingerprint(seen)? != pin.fingerprint
    {
        return Err(Refusal::Changed(node_id.to_string()));
    }
    Ok(Plan { target, pin })
}

// -- the user's own trust store -------------------------------------------------------------------

/// Windows' own program for its certificate stores.
fn certutil() -> String {
    ragon_safegit::programs::system("certutil.exe").display().to_string()
}

/// The command that adds `pem` to the current user's store, never the machine's. Linux has no
/// user store the attach relies on (its installer fills the system store, A11), so it is refused
/// here rather than done halfway.
pub fn import_command(host: Host, home: &Path, pem: &Path) -> Result<Vec<String>, Refusal> {
    let pem = pem.to_string_lossy().into_owned();
    match host {
        Host::Windows => Ok(vec![certutil(), "-user".into(), "-f".into(), "-addstore".into(), "Root".into(), pem]),
        Host::MacOs => Ok(vec![
            "security".into(),
            "add-trusted-cert".into(),
            "-r".into(),
            "trustRoot".into(),
            "-k".into(),
            home.join("Library").join("Keychains").join("login.keychain-db").to_string_lossy().into_owned(),
            pem,
        ]),
        Host::Linux => Err(Refusal::UnknownOs("linux (its trust store is the system's: ragon node remote trust-ca)".into())),
    }
}

/// The command that lists the user's store, to read the import back.
pub fn listing_command(host: Host, home: &Path) -> Result<Vec<String>, Refusal> {
    match host {
        Host::Windows => Ok(vec![certutil(), "-user".into(), "-store".into(), "Root".into()]),
        Host::MacOs => Ok(vec![
            "security".into(),
            "find-certificate".into(),
            "-a".into(),
            "-Z".into(),
            home.join("Library").join("Keychains").join("login.keychain-db").to_string_lossy().into_owned(),
        ]),
        Host::Linux => Err(Refusal::UnknownOs("linux".into())),
    }
}

/// Whether a macOS keychain listing holds the certificate whose SHA-256 is `fingerprint`: a line
/// `SHA-256 hash: …`, spaces and colons ignored. A listing that names the hash anywhere else, or only
/// a SHA-1, does not count.
pub fn listing_holds(output: &str, fingerprint: &str) -> bool {
    let wanted = fingerprint.to_ascii_lowercase();
    output.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        let Some((label, value)) = lower.split_once(':') else { return false };
        label.trim() == "sha-256 hash" && value.chars().filter(char::is_ascii_hexdigit).collect::<String>() == wanted
    })
}

/// Whether the user's Root store on Windows holds the pinned certificate. certutil's `listing` names
/// each certificate by its SHA-1 only (`Cert Hash(sha1): …`, the words before it in the system's
/// language), so that only finds the certificate: it is then exported, and its SHA-256 decides.
fn windows_store_holds(listing: &str, pin: &Pin, run: &mut dyn FnMut(&[String]) -> CommandResult) -> Result<bool, Refusal> {
    let print = crate::remote_join::ca_entry::thumbprint(&pin.pem).ok_or(Refusal::PinNotOneCertificate)?;
    let named = listing.lines().filter(|line| line.to_ascii_lowercase().contains("(sha1)")).any(|line| {
        let value = line.rsplit_once(':').map_or("", |(_, value)| value);
        value.split_whitespace().collect::<String>().eq_ignore_ascii_case(&print)
    });
    if !named {
        return Ok(false);
    }
    // The export goes beside the staged copy, in that copy's private folder.
    let (folder, _) = crate::remote_join::stage(&pin.pem).map_err(Refusal::StoreCommandFailed)?;
    let file = folder.join("stored.cer");
    let export = [certutil(), "-user".into(), "-store".into(), "Root".into(), print, file.to_string_lossy().into_owned()];
    let exported = run(&export);
    let stored = std::fs::read(&file);
    let _ = std::fs::remove_dir_all(folder);
    match exported {
        Ok((true, _)) => Ok(stored.is_ok_and(|der| hex(&Sha256::digest(&der)) == pin.fingerprint)),
        Ok((false, _)) => Err(Refusal::StoreCommandFailed("the stored certificate could not be read".into())),
        Err(error) => Err(Refusal::StoreCommandFailed(error.kind().to_string())),
    }
}

/// What running one command gave: whether it exited 0, and its standard output.
pub type CommandResult = std::io::Result<(bool, String)>;

/// Puts the pinned CA in the current user's store and reads it back. `run` is the seam: the real
/// one starts the program; tests pass a stand-in. Fails when the import fails, when the listing
/// fails, or when the listing does not hold the certificate afterwards. A store that already holds
/// it is not written again.
pub fn ensure_user_store_trust(os: &str, home: &Path, pin: &Pin, run: &mut dyn FnMut(&[String]) -> CommandResult) -> Result<bool, Refusal> {
    let host = Host::parse(os)?;
    let listing = listing_command(host, home)?;
    let list = |run: &mut dyn FnMut(&[String]) -> CommandResult| -> Result<bool, Refusal> {
        match run(&listing) {
            Ok((true, out)) if host == Host::Windows => windows_store_holds(&out, pin, run),
            Ok((true, out)) => Ok(listing_holds(&out, &pin.fingerprint)),
            Ok((false, _)) => Err(Refusal::StoreCommandFailed("the store could not be listed".into())),
            Err(error) => Err(Refusal::StoreCommandFailed(error.kind().to_string())),
        }
    };
    if list(run)? {
        return Ok(false);
    }
    let (folder, staged) = crate::remote_join::stage(&pin.pem).map_err(Refusal::StoreCommandFailed)?;
    let result = import_command(host, home, &staged).map(|command| run(&command));
    let _ = std::fs::remove_dir_all(folder);
    match result? {
        Ok((true, _)) => (),
        Ok((false, _)) => return Err(Refusal::StoreCommandFailed("the system refused the certificate".into())),
        Err(error) => return Err(Refusal::StoreCommandFailed(error.kind().to_string())),
    }
    if list(run)? { Ok(true) } else { Err(Refusal::NotInUserStore) }
}

/// The real runner of [`ensure_user_store_trust`]: no input, output captured.
pub fn run_command(argv: &[String]) -> CommandResult {
    let Some((program, args)) = argv.split_first() else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty command"));
    };
    use std::process::Stdio;
    const MAX_LISTING: u64 = 4 << 20;
    let mut child = ragon_safegit::programs::given(program)?.args(args).stdin(Stdio::null())
        .stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut output = Vec::new();
    let read = child.stdout.take().expect("piped stdout").take(MAX_LISTING + 1).read_to_end(&mut output);
    if read.is_err() || output.len() as u64 > MAX_LISTING {
        let _ = child.kill();
        let _ = child.wait();
        read?;
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "store listing too large"));
    }
    Ok((child.wait()?.success(), String::from_utf8_lossy(&output).into_owned()))
}

// -- the dial -------------------------------------------------------------------------------------

/// The `Sec-WebSocket-Accept` a server must answer for `key` (RFC 6455 §4.2.2).
pub fn accept_for(key: &str) -> String {
    use websocket_accept_sha1::sha1;
    base64::engine::general_purpose::STANDARD.encode(sha1(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes()))
}

/// SHA-1 for the WebSocket accept value only (the handshake's own use, no security role).
mod websocket_accept_sha1 {
    #[allow(clippy::needless_range_loop, clippy::many_single_char_names)]
    pub fn sha1(data: &[u8]) -> [u8; 20] {
        let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
        let mut msg = data.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
        for chunk in msg.chunks(64) {
            let mut w = [0u32; 80];
            for (i, word) in chunk.chunks(4).enumerate() {
                w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            }
            for i in 16..80 {
                w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
            }
            let [mut a, mut b, mut c, mut d, mut e] = h;
            for (i, wi) in w.iter().enumerate() {
                let (f, k) = match i {
                    0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                    20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                    40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                    _ => (b ^ c ^ d, 0xCA62_C1D6u32),
                };
                let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
                e = d;
                d = c;
                c = b.rotate_left(30);
                b = a;
                a = t;
            }
            for (slot, add) in h.iter_mut().zip([a, b, c, d, e]) {
                *slot = slot.wrapping_add(add);
            }
        }
        let mut out = [0u8; 20];
        for (i, word) in h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// Opens the session connection the way Codex's `--remote` does (an upgrade request on `/` with
/// the bearer) but trusting the pinned CA only, and answers whether the node accepted it. The
/// bearer goes out after the handshake only, so a squatter, a wrong name or a plain listener sees
/// no byte of it. Plain `ws://` is for this machine only (checked by [`parse_target`]).
pub async fn probe(plan: &Plan, bearer: &str) -> Result<(), Refusal> {
    use reqwest::header::{AUTHORIZATION, CONNECTION, UPGRADE};
    let client = pinned_client(plan)?;
    let key = base64::engine::general_purpose::STANDARD.encode(rand::random::<[u8; 16]>());
    let response = client
        .get(plan.target.http_url())
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key)
        .header(AUTHORIZATION, format!("Bearer {}", bearer.trim()))
        .send()
        .await
        .map_err(|error| Refusal::Unreachable(error.without_url().to_string()))?;
    let status = response.status().as_u16();
    if status != 101 {
        return Err(Refusal::NotAnUpgrade(format!("it answered {status}")));
    }
    let headers = response.headers();
    let mut upgrades = headers.get_all(UPGRADE).iter();
    let websocket = upgrades.next().and_then(|v| v.to_str().ok()).is_some_and(|s| s.eq_ignore_ascii_case("websocket"));
    let connection = headers.get_all(CONNECTION).iter().filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(',')).any(|s| s.trim().eq_ignore_ascii_case("upgrade"));
    if !websocket || upgrades.next().is_some() || !connection {
        return Err(Refusal::NotAnUpgrade("its upgrade headers do not select WebSocket".into()));
    }
    let mut accepts = headers.get_all("sec-websocket-accept").iter();
    let accepted = accepts.next().and_then(|v| v.to_str().ok());
    if accepted != Some(accept_for(&key).as_str()) || accepts.next().is_some() {
        return Err(Refusal::NotAnUpgrade("its handshake answer is wrong".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_value_matches_rfc_6455() {
        assert_eq!(accept_for("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn unknown_os_is_refused() {
        assert!(matches!(Host::parse("freebsd"), Err(Refusal::UnknownOs(_))));
        assert_eq!(Host::parse("darwin").unwrap(), Host::MacOs);
    }
}
