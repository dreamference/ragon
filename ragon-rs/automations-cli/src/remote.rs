//! Minimal HTTP(S)/1.1 client for `/api/automations` (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §3.3,
//! §4.1, §4.10).
//!
//! Connects only to loopback, private LAN or NetBird CGNAT (`100.64.0.0/10`) addresses, never to
//! public internet hosts (§4.10). On loopback it can mint a one-time login code in
//! `<codex_home>/web/logins/` (matching `ragon_web_server::auth::issue_login_code`) and trade it
//! for a `ragon_session` cookie; on a paired client it uses `RAGON_AUTOMATIONS_COOKIE` or
//! `<codex_home>/web/device-cookie`.
//!
//! HTTPS trusts only pinned CAs: `<codex_home>/web/primary-ca.pem`, else the CAs pinned when this
//! computer joined a node (`<codex_home>/nodes/<id>/{ca,web-ca}.pem`; in place of `ca.pem` the file
//! beside it for the authority that the port shows, when there is one). A cluster's certificate has to
//! name that node too (`primary_trust`), and gets nothing over plain HTTP otherwise. A configured
//! `http://` LAN primary is moved to HTTPS on the same port when `primary-ca.pem` is there, or
//! when its certificate verifies against a join pin; a file in `web/https-primaries` then remembers it, so it
//! is never spoken to in plaintext again. A LAN primary this computer holds no matching CA for
//! keeps the plain HTTP it was set up with, and a warning says so.
//!
//! A computer that is signed in to a primary (`<codex_home>/primary.json`) asks that one alone, by the authority
//! of that record, and nothing over plain HTTP on the network; a damaged record trusts nobody. A person's own
//! `primary-ca.pem` counts beside it only when it is the authority that the record names. The device cookie goes
//! to that primary over TLS alone: over plain HTTP on loopback a one-time login code signs in instead.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ragon_remote_node::primary_trust::{self, Given};
use rand::Rng;
use rustls::pki_types::{CertificateDer, ServerName, pem::PemObject};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::Environment;

/// Windows asks a closed port again for about two seconds before it says that the port is refused.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(if cfg!(windows) { 5 } else { 2 });
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_CA_FILE_BYTES: u64 = 128 * 1024;
const LOGIN_CODE_LIFETIME_SECS: u64 = 120;

#[derive(Clone, Debug)]
pub struct HttpReply {
    pub status: u16,
    pub body: Value,
}

#[derive(Clone, Debug)]
struct Endpoint {
    https: bool,
    host: String,
    port: u16,
    authority: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Credential {
    Device(String),
    Session(String),
}

impl Credential {
    fn header_value(&self) -> &str {
        match self {
            Self::Device(cookie) | Self::Session(cookie) => cookie,
        }
    }

    fn requires_loopback(&self) -> bool {
        matches!(self, Self::Session(_))
    }
}

type Tls = (Arc<rustls::ClientConfig>, ServerName<'static>);

/// One file for each primary that is configured with plain HTTP and was reached over HTTPS.
const HTTPS_PRIMARIES: &str = "web/https-primaries";

pub struct ApiClient {
    tls: Option<Tls>,
    authority: String,
    addr: SocketAddr,
    credential: Option<Credential>,
    codex_home: std::path::PathBuf,
    is_loopback_target: bool,
    /// Configured with plain HTTP: the first verified HTTPS connection is written down.
    remembers_https: bool,
    /// The last request ended with a refused connection: nothing listens there and nobody took it.
    pub(crate) refused: bool,
}

impl ApiClient {
    /// Client targeting the configured or remembered primary's `/api/automations` (§3.3).
    pub fn primary(env: &Environment) -> Result<Option<Self>, String> {
        let bound = bound_primary(&env.codex_home);
        let (endpoint, mut credential) = if let Some(raw) = &env.primary_api_url {
            (parse_http_url(raw)?, load_credential(env)?)
        } else {
            let id = match &bound {
                Bound::Nobody => return Ok(None),
                Bound::Unreadable => return Err(PRIMARY_SETUP.into()),
                Bound::To { id, .. } => id,
            };
            let node_file = env.codex_home.join(ragon_node_locator::NODE_FILE);
            let node = ragon_node_locator::remembered_at(&node_file)
                .filter(|node| node.node == *id)
                .ok_or(PRIMARY_SETUP)?;
            // A legacy device-cookie file does not record which primary issued it.
            let supplied = env.api_cookie.as_deref().ok_or(WEB_PAIRING_SETUP)?;
            let credential = parse_credential(supplied.trim(), false)?;
            if !matches!(&credential, Credential::Device(_)) {
                return Err(WEB_PAIRING_SETUP.into());
            }
            let host = ragon_node_locator::url_host(&node.address);
            let port = node.web_port.unwrap_or(3100);
            let endpoint = parse_http_url(&format!("https://{host}:{port}"))?;
            (endpoint, Some(credential))
        };
        let is_loopback_target = is_loopback_host(&endpoint.host);
        let addr = resolve_allowed_addr(&endpoint.host, endpoint.port)?;
        verify_target_addr(is_loopback_target, credential.as_ref(), addr)?;
        let tls = primary_tls(&env.codex_home, &endpoint, addr, &bound)?;
        if tls.is_none() {
            credential = over_plain_http(&env.codex_home, credential);
        }
        Ok(Some(Self {
            tls,
            authority: endpoint.authority,
            addr,
            credential,
            codex_home: env.codex_home.clone(),
            is_loopback_target,
            remembers_https: !endpoint.https,
            refused: false,
        }))
    }

    /// Client targeting this machine's own `ragon web` on loopback (`127.0.0.1:<port>`).
    pub fn local_web(env: &Environment) -> Result<Self, String> {
        let port = env.local_web_port;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let credential = over_plain_http(&env.codex_home, load_credential(env)?);
        verify_target_addr(true, credential.as_ref(), addr)?;
        Ok(Self {
            tls: None,
            addr,
            authority: format!("{}:{port}", Ipv4Addr::LOCALHOST),
            credential,
            codex_home: env.codex_home.clone(),
            is_loopback_target: true,
            remembers_https: false,
            refused: false,
        })
    }

    pub(crate) fn request_index(&mut self) -> Result<HttpReply, String> {
        let reply = self.request("GET", "/api/automations/index", None)?;
        if reply.status == 404 {
            // Older primaries expose their index at the collection URL.
            return self.request("GET", "/api/automations", None);
        }
        Ok(reply)
    }

    /// Address a mutation through the authenticated primary index. The unscoped
    /// collection on a legacy scheduler belongs exclusively to its own machine.
    pub fn request_owner(
        &mut self,
        method: &str,
        suffix: &str,
        expected_owner: Option<&str>,
        body: Option<&Value>,
    ) -> Result<HttpReply, String> {
        let index = self.request_index()?;
        if index.status != 200 {
            return Err(format!("primary ownership lookup failed (HTTP {})", index.status));
        }
        if self.credential.is_none() {
            return Err("owner forwarding requires an authenticated primary".into());
        }
        let machine = index.body["machine"].as_str().filter(|s| !s.is_empty())
            .ok_or("primary index did not identify its machine")?;
        let owner = if suffix.is_empty() {
            if index.body.get("unavailable_owners").is_some_and(|owners| owners.as_array().is_none_or(|owners| !owners.is_empty())) {
                return Err("primary ownership index is incomplete".into());
            }
            expected_owner.ok_or("create requires an owner")?
        } else {
            let parts: Vec<&str> = suffix
                .strip_prefix('/')
                .ok_or("invalid automation mutation path")?
                .split('/')
                .collect();
            let id = match (method, parts.as_slice()) {
                ("PATCH" | "DELETE", [id]) | ("POST", [id, "run"])
                    if !matches!(*id, "runs" | "reports")
                        && ragon_automations::validate_automation_id(id).is_ok() =>
                {
                    *id
                }
                _ => return Err("invalid automation mutation path".into()),
            };
            let (owner, view) = ragon_automations_sched::api::indexed_automation(&index.body, id)
                .map_err(|err| err.body["error"].as_str().unwrap_or("ownership lookup failed").to_owned())?;
            if owner == machine && view.get("foreign").and_then(Value::as_bool) == Some(true) {
                return Err("primary index reported inconsistent automation ownership".into());
            }
            if expected_owner.is_some_and(|expected| expected != owner) {
                return Err("automation ownership has changed".into());
            }
            owner
        };
        if body
            .and_then(|b| b.get("sidecar"))
            .and_then(|s| s.get("node"))
            .is_some_and(|node| node.as_str() != Some(owner))
        {
            return Err("automation owner does not match request body".into());
        }
        let path = if owner == machine {
            format!("/api/automations{suffix}")
        } else {
            let collection = ragon_automations_sched::api::owner_collection(owner)?;
            format!("{collection}{suffix}")
        };
        self.request(method, &path, body)
    }

    pub fn request(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<HttpReply, String> {
        self.refused = false;
        let addr = self.addr;
        verify_target_addr(self.is_loopback_target, self.credential.as_ref(), addr)?;
        if self.credential.is_none() && self.is_loopback_target && self.tls.is_none() {
            let web_state = self.codex_home.join("web");
            if web_state.is_dir() {
                self.credential = Some(loopback_sign_in(&web_state, addr, &self.authority, &mut self.refused)?);
            }
        }
        verify_target_addr(self.is_loopback_target, self.credential.as_ref(), addr)?;

        let payload = match body {
            Some(val) => serde_json::to_vec(val).map_err(|err| err.to_string())?,
            None => Vec::new(),
        };

        let mut stream = connect(&addr, &mut self.refused)
            .map_err(|err| format!("could not connect to {}: {err}", self.authority))?;
        let peer = stream.peer_addr().map_err(|err| err.to_string())?;
        let wire = self.prepare_wire_for_peer(method, path, &payload, peer)?;
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let delivery_error = |err: String| {
            if matches!(method, "GET" | "HEAD") { err } else {
                format!("{err}; delivery unconfirmed, check the owner before retrying")
            }
        };
        let raw = if let Some((config, name)) = &self.tls {
            let mut connection = rustls::ClientConnection::new(config.clone(), name.clone())
                .map_err(|err| format!("could not initialize primary TLS: {err}"))?;
            while connection.is_handshaking() {
                connection.complete_io(&mut stream)
                    .map_err(|err| format!("primary TLS handshake failed: {err}"))?;
            }
            if self.remembers_https {
                remember_https(&self.codex_home, &self.authority)?;
            }
            exchange(&mut rustls::StreamOwned::new(connection, stream), &wire)
        } else {
            exchange(&mut stream, &wire)
        }.map_err(&delivery_error)?;
        let (status, _headers, body_bytes) = split_http_response(&raw).map_err(&delivery_error)?;
        let parsed = match serde_json::from_slice(&body_bytes) {
            Ok(value) => value,
            Err(_) if (200..300).contains(&status) => {
                return Err(delivery_error("missing or invalid JSON response".into()));
            }
            Err(_) => Value::Null,
        };
        Ok(HttpReply { status, body: parsed })
    }

    fn prepare_wire_for_peer(
        &self,
        method: &str,
        path: &str,
        payload: &[u8],
        peer: SocketAddr,
    ) -> Result<Vec<u8>, String> {
        verify_connected_peer(self.is_loopback_target, self.credential.as_ref(), peer)?;
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nOrigin: {scheme}://{authority}\r\nAccept: application/json\r\nConnection: close\r\n",
            authority = self.authority,
            scheme = if self.tls.is_some() { "https" } else { "http" },
        );
        if let Some(credential) = &self.credential {
            req.push_str(&format!("Cookie: {}\r\n", credential.header_value()));
        }
        if !payload.is_empty() || matches!(method, "POST" | "PATCH" | "PUT") {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        req.push_str("\r\n");

        let mut wire = Vec::with_capacity(req.len() + payload.len());
        wire.extend_from_slice(req.as_bytes());
        wire.extend_from_slice(payload);
        Ok(wire)
    }
}

/// Whether `ip` is loopback, private LAN, link-local or NetBird CGNAT (`100.64.0.0/10`).
pub fn is_allowed_node_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_allowed_node_ip(IpAddr::V4(mapped));
            }
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
    }
}

fn is_loopback_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_loopback(),
            None => v6.is_loopback(),
        },
    }
}

fn verify_target_addr(
    is_loopback_target: bool,
    credential: Option<&Credential>,
    addr: SocketAddr,
) -> Result<(), String> {
    if !is_allowed_node_ip(addr.ip()) {
        return Err(format!(
            "refusing to connect to {}: automations talk only to loopback, LAN or overlay nodes",
            addr.ip()
        ));
    }
    if credential.is_some_and(Credential::requires_loopback) && !is_loopback_ip(addr.ip()) {
        return Err("session cookies require a verified loopback peer".into());
    }
    if is_loopback_target && !is_loopback_ip(addr.ip()) {
        return Err("local sign-in requires a verified loopback address".into());
    }
    Ok(())
}

fn verify_connected_peer(
    is_loopback_target: bool,
    credential: Option<&Credential>,
    peer: SocketAddr,
) -> Result<(), String> {
    if !is_allowed_node_ip(peer.ip()) {
        return Err(format!(
            "refusing to transmit to {}: automations talk only to loopback, LAN or overlay nodes",
            peer.ip()
        ));
    }
    if credential.is_some_and(Credential::requires_loopback) && !is_loopback_ip(peer.ip()) {
        return Err("session cookies require a verified loopback peer".into());
    }
    if is_loopback_target && !is_loopback_ip(peer.ip()) {
        return Err("local sign-in requires a verified loopback address".into());
    }
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The TLS setup for the configured primary; None keeps plain HTTP.
fn primary_tls(codex_home: &Path, endpoint: &Endpoint, addr: SocketAddr, bound: &Bound) -> Result<Option<Tls>, String> {
    if !endpoint.https && is_loopback_ip(addr.ip()) {
        return Ok(None);
    }
    let name = ServerName::try_from(endpoint.host.clone()).map_err(|_| "invalid HTTPS primary host")?;
    if let Some(pem) = read_ca(&codex_home.join("web/primary-ca.pem"))? {
        // With a record a person's own file counts for the primary it names, and as that primary alone.
        let given = match bound {
            Bound::Nobody => Some(None),
            Bound::To { id, own, named } if own.contains(&authorities(&pem)) || is_named(&authorities(&pem), named) => Some(Some(id.clone())),
            Bound::To { .. } | Bound::Unreadable => None,
        };
        if let Some(node) = given {
            return Ok(Some((tls_config(&[Given { pem, node }])?, name)));
        }
    }
    let joined = joined_node_cas(codex_home, &endpoint.host, endpoint.port, bound);
    if endpoint.https {
        if joined.is_empty() {
            if !matches!(bound, Bound::Nobody) {
                return Err(NOT_BOUND.into());
            }
            return Err("HTTPS primary requires web/primary-ca.pem or the CA of a joined node".into());
        }
        return Ok(Some((tls_config(&joined)?, name)));
    }
    let upgraded = https_remembered(codex_home, &endpoint.authority);
    if !joined.is_empty() {
        let config = tls_config(&joined)?;
        if answers_tls(&config, &name, addr)? {
            remember_https(codex_home, &endpoint.authority)?;
            return Ok(Some((config, name)));
        }
    }
    if upgraded {
        return Err("this primary was reached over HTTPS before, or the record of that in web/https-primaries cannot be read, and it does not verify now; refusing plain HTTP".into());
    }
    if !matches!(bound, Bound::Nobody) {
        return Err(NOT_BOUND.into());
    }
    eprintln!(
        "warning: the connection to the primary is not encrypted; put its CA in web/primary-ca.pem to use HTTPS"
    );
    Ok(None)
}

/// The file of one primary. An address has characters that a Windows file name cannot have.
fn https_file(codex_home: &Path, authority: &str) -> std::path::PathBuf {
    let digest = Sha256::digest(authority.as_bytes());
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    codex_home.join(HTTPS_PRIMARIES).join(name)
}

/// Whether `authority` was reached over verified HTTPS before. What cannot be read or is damaged counts as
/// a yes: a wrong yes refuses plain HTTP, a wrong no sends the cookie over it.
fn https_remembered(codex_home: &Path, authority: &str) -> bool {
    let absent = |err: &std::io::Error| err.kind() == std::io::ErrorKind::NotFound;
    // Windows says "not found" of the file as well when the folder is not a folder.
    let folder = match std::fs::symlink_metadata(codex_home.join(HTTPS_PRIMARIES)) {
        Ok(found) => found.is_dir(),
        Err(err) => absent(&err),
    };
    !folder || !std::fs::symlink_metadata(https_file(codex_home, authority)).is_err_and(|err| absent(&err))
}

/// Write down that `authority` was reached over verified HTTPS, so that it is never sent plain HTTP again.
/// Commands that run at the same time write files of their own and need no lock.
fn remember_https(codex_home: &Path, authority: &str) -> Result<(), String> {
    let file = https_file(codex_home, authority);
    if file.is_file() {
        return Ok(());
    }
    write_private_file(&file, format!("{authority}\n").as_bytes())
        .map_err(|err| format!("could not remember that the primary uses HTTPS: {err}"))
}

/// Whether `addr` completes a TLS handshake that verifies; nothing but the handshake is sent.
///
/// # Errors
/// It showed the certificate of another machine of the cluster, and so gets nothing over plain HTTP either.
fn answers_tls(config: &Arc<rustls::ClientConfig>, name: &ServerName<'static>, addr: SocketAddr) -> Result<bool, String> {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return Ok(false);
    };
    if verify_connected_peer(false, None, stream.peer_addr().unwrap_or(addr)).is_err()
        || stream.set_read_timeout(Some(IO_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return Ok(false);
    }
    let Ok(mut connection) = rustls::ClientConnection::new(config.clone(), name.clone()) else {
        return Ok(false);
    };
    while connection.is_handshaking() {
        if let Err(error) = connection.complete_io(&mut stream) {
            return match primary_trust::refusal(&error) {
                Some(why) => Err(format!("the primary was not asked: {why}")),
                None => Ok(false),
            };
        }
    }
    // The client's last handshake message may still be waiting to go out.
    while connection.wants_write() {
        if connection.write_tls(&mut stream).is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

const PRIMARY_SETUP: &str = "the saved address does not identify the bound primary. Run `ragon login --primary` again to refresh the primary record";
pub(crate) const WEB_PAIRING_SETUP: &str = "Web automations pairing is required. Ask the primary administrator for an authorized automations device credential and set RAGON_AUTOMATIONS_COOKIE for this command";

/// What an address gets that did not prove to be the one primary this home is signed in to.
const NOT_BOUND: &str = "this address did not prove to be the primary this computer is signed in to; nothing was sent. Run `ragon login --primary` for that primary, or put its CA in web/primary-ca.pem";

/// The CA pins written when this computer joined a node, of each the one that `port` of `host` shows
/// (`authority_file`), and the node it is trusted for. A damaged one is left out. A home bound to a primary
/// trusts that one alone, whatever else it once joined; of a cluster the others were joined under ids of their own.
fn joined_node_cas(codex_home: &Path, host: &str, port: u16, bound: &Bound) -> Vec<Given> {
    let Ok(nodes) = std::fs::read_dir(codex_home.join("nodes")) else {
        return Vec::new();
    };
    nodes
        .flatten()
        .flat_map(|node| {
            let pin = ragon_node_locator::authority_file(&node.path().join("ca.pem"), host, port);
            let id = node.file_name().to_string_lossy().into_owned();
            [(pin, id.clone()), (node.path().join("web-ca.pem"), id)]
        })
        .filter_map(|(path, node)| Some((read_ca(&path).ok().flatten()?, node)))
        .filter_map(|(pem, node)| match bound {
            Bound::To { id, own, .. } => (own.contains(&authorities(&pem)) || (*id == node && !own.is_empty())).then(|| Given { node: Some(id.clone()), pem }),
            Bound::Unreadable => None,
            Bound::Nobody => Some(Given { node: Some(node), pem }),
        })
        .filter(|given| tls_config(std::slice::from_ref(given)).is_ok())
        .collect()
}

/// Whom this home is signed in to.
enum Bound {
    Nobody,
    /// A record is there and names no primary: nobody is trusted.
    Unreadable,
    /// The one primary, the authorities kept for it (none when the record's own is not among them), and the
    /// SHA-256 of those that the record names.
    To { id: String, own: Vec<Vec<CertificateDer<'static>>>, named: Vec<String> },
}

/// What is sent over plain HTTP: the device cookie belongs to the primary of the record, and no port of
/// loopback shows that it is that one. Without a record it goes as it was set up.
fn over_plain_http(codex_home: &Path, credential: Option<Credential>) -> Option<Credential> {
    credential.filter(|kept| matches!(kept, Credential::Session(_)) || matches!(bound_primary(codex_home), Bound::Nobody))
}

fn sha256_hex(der: &CertificateDer<'_>) -> String {
    Sha256::digest(der).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether every authority of a file is one that the record names.
fn is_named(authorities: &[CertificateDer<'_>], named: &[String]) -> bool {
    !authorities.is_empty() && authorities.iter().all(|der| named.iter().any(|hash| sha256_hex(der).eq_ignore_ascii_case(hash)))
}

fn bound_primary(codex_home: &Path) -> Bound {
    let absent = |err: std::io::Error| err.kind() == std::io::ErrorKind::NotFound;
    let primary = match ragon_primary_store::primary(codex_home) {
        Ok(Some(primary)) if !primary.primary_id.contains(['/', '\\']) => primary,
        _ if codex_home.join("primary.json").symlink_metadata().is_err_and(absent) => return Bound::Nobody,
        _ => return Bound::Unreadable,
    };
    let folder = codex_home.join("nodes").join(&primary.primary_id);
    let own = ["ca.pem", "door-ca.pem", "machine-ca.pem"].iter().filter_map(|name| read_ca(&folder.join(name)).ok().flatten());
    let mut own: Vec<_> = own.map(|pem| authorities(&pem)).filter(|own| !own.is_empty()).collect();
    if !own.iter().any(|kept| sha256_hex(&kept[0]).eq_ignore_ascii_case(&primary.authority_sha256)) {
        own.clear();
    }
    let named = std::iter::once(primary.authority_sha256).chain(primary.machine_sha256).collect();
    Bound::To { id: primary.primary_id, own, named }
}

/// The certificates in `pem`, to compare two files whatever their spacing.
fn authorities(pem: &[u8]) -> Vec<CertificateDer<'static>> {
    CertificateDer::pem_slice_iter(pem).filter_map(Result::ok).collect()
}

/// A CA file's bytes; None when there is no such file.
fn read_ca(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("could not read the pinned primary CA".into()),
    };
    let mut pem = Vec::new();
    file.take(MAX_CA_FILE_BYTES + 1).read_to_end(&mut pem)
        .map_err(|_| "could not read the pinned primary CA")?;
    if pem.len() as u64 > MAX_CA_FILE_BYTES {
        return Err("pinned primary CA exceeds the size limit".into());
    }
    Ok(Some(pem))
}

fn tls_config(authorities: &[Given]) -> Result<Arc<rustls::ClientConfig>, String> {
    primary_trust::given(authorities).map(Arc::new).map_err(|why| format!("invalid pinned primary CA: {why}"))
}

fn parse_http_url(raw: &str) -> Result<Endpoint, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let (https, rest, default_port) = if let Some(rest) = trimmed.strip_prefix("https://") {
        (true, rest, 443)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        (false, rest, 3100)
    } else {
        return Err("primary API URL must start with http:// or https://".into());
    };
    if rest.contains('@') || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return Err("primary API URL must specify only a scheme and authority".to_string());
    }
    let (host, port) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let (v6, tail) = after_bracket
            .split_once(']')
            .ok_or_else(|| "unclosed IPv6 bracket in primary API URL".to_string())?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| "invalid port in primary API URL".to_string())?,
            None if tail.is_empty() => default_port,
            None => return Err("invalid host/port in primary API URL".to_string()),
        };
        (v6.to_string(), port)
    } else if let Some((h, p)) = rest.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| "invalid port in primary API URL".to_string())?;
        (h.to_string(), port)
    } else {
        (rest.to_string(), default_port)
    };
    if host.trim().is_empty() || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid host in primary API URL".to_string());
    }
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok(Endpoint { https, host, port, authority })
}

fn resolve_allowed_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("could not resolve {host}:{port}: {err}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("could not resolve {host}:{port}"));
    }
    for addr in &addrs {
        if !is_allowed_node_ip(addr.ip()) {
            return Err(format!(
                "refusing to connect to {} ({}): automations talk only to loopback, LAN or overlay nodes",
                host,
                addr.ip()
            ));
        }
    }
    Ok(addrs[0])
}

fn load_credential(env: &Environment) -> Result<Option<Credential>, String> {
    if let Some(raw) = &env.api_cookie {
        return parse_credential(raw.trim(), false).map(Some);
    }
    read_disk_credential(&env.codex_home)
}

fn read_disk_credential(codex_home: &Path) -> Result<Option<Credential>, String> {
    let path = codex_home.join("web/device-cookie");
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("could not read automations device cookie: {err}")),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    parse_credential(trimmed, true).map(Some)
}

fn parse_credential(trimmed: &str, allow_bare_device_token: bool) -> Result<Credential, String> {
    if trimmed.is_empty()
        || trimmed.contains(';')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("invalid automations API cookie".into());
    }
    if let Some((name, value)) = trimmed.split_once('=') {
        if value.is_empty() {
            return Err("invalid automations API cookie".into());
        }
        match name {
            "ragon_device" => Ok(Credential::Device(format!("ragon_device={value}"))),
            "ragon_session" => Ok(Credential::Session(format!("ragon_session={value}"))),
            _ => Err("unsupported automations API cookie; expected ragon_device or ragon_session".into()),
        }
    } else if allow_bare_device_token {
        Ok(Credential::Device(format!("ragon_device={trimmed}")))
    } else {
        Err("invalid automations API cookie; expected ragon_device=... or ragon_session=...".into())
    }
}

/// Connects, and notes in `refused` whether the port was closed; any other failure tells nothing.
fn connect(addr: &SocketAddr, refused: &mut bool) -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(addr, CONNECT_TIMEOUT)
        .inspect_err(|err| *refused = err.kind() == std::io::ErrorKind::ConnectionRefused)
}

fn loopback_sign_in(web_state: &Path, addr: SocketAddr, authority: &str, refused: &mut bool) -> Result<Credential, String> {
    verify_target_addr(true, None, addr)?;
    let mut stream = connect(&addr, refused)
        .map_err(|err| format!("ragon web is not answering on {authority}: {err}"))?;
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    verify_connected_peer(true, None, stream.peer_addr().map_err(|err| err.to_string())?)?;
    let code = issue_login_code(web_state)?;
    let req = format!("GET /login?code={code}&bridge=1 HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).map_err(|err| err.to_string())?;
    let raw = read_bounded(&mut stream)?;
    let (status, headers, _body) = split_http_response(&raw)?;
    if status != 303 {
        return Err(format!("local sign-in refused (HTTP {status})"));
    }
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("set-cookie")
            && let Some(pair) = value.split(';').next()
            && pair.trim().starts_with("ragon_session=")
        {
            return parse_credential(pair.trim(), false);
        }
    }
    Err("ragon web did not return a session cookie".to_string())
}

fn issue_login_code(web_state: &Path) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    let code: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let hash: String = Sha256::digest(code.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let logins_dir = web_state.join("logins");
    create_private_dir(&logins_dir).map_err(|err| format!("could not create logins directory: {err}"))?;
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let body = json!({ "expires": now_secs + LOGIN_CODE_LIFETIME_SECS }).to_string();
    write_private_file(&logins_dir.join(hash), body.as_bytes())
        .map_err(|err| format!("could not write login code: {err}"))?;
    Ok(code)
}

pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let mut nonce = [0u8; 8];
    rand::rng().fill(&mut nonce);
    let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let staging = path.with_file_name(format!(".{file_name}.{suffix}.tmp"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging)?;
        if let Err(err) = f.write_all(contents).and_then(|()| f.sync_all()) {
            let _ = std::fs::remove_file(&staging);
            return Err(err);
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(err) = std::fs::write(&staging, contents) {
            let _ = std::fs::remove_file(&staging);
            return Err(err);
        }
    }
    if let Err(err) = std::fs::rename(&staging, path) {
        let _ = std::fs::remove_file(&staging);
        return Err(err);
    }
    Ok(())
}

fn exchange(stream: &mut (impl Read + Write), wire: &[u8]) -> Result<Vec<u8>, String> {
    stream.write_all(wire).and_then(|()| stream.flush()).map_err(|err| err.to_string())?;
    read_bounded(stream)
}

fn read_bounded(stream: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > MAX_RESPONSE_BYTES {
                    return Err("HTTP response exceeded 8 MiB limit".to_string());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("error reading HTTP response: {err}")),
        }
    }
    Ok(buf)
}

fn split_http_response(raw: &[u8]) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response from ragon web".to_string())?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "empty HTTP status line".to_string())?;
    let mut fields = status_line.split_whitespace();
    if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err("invalid HTTP status line".into());
    }
    let status = fields.next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "invalid HTTP status line".to_string())?;
    let mut headers = Vec::new();
    let mut chunked = false;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let name_trim = name.trim().to_string();
            let val_trim = val.trim().to_string();
            if name_trim.eq_ignore_ascii_case("transfer-encoding")
                && val_trim.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
            headers.push((name_trim, val_trim));
        }
    }
    let rest = &raw[sep + 4..];
    if !chunked {
        for (_, value) in headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            if !value.bytes().all(|b| b.is_ascii_digit()) || value.parse::<usize>().ok() != Some(rest.len()) {
                return Err("incomplete or invalid HTTP response length".into());
            }
        }
    }
    let body = if chunked { decode_chunked(rest)? } else { rest.to_vec() };
    Ok((status, headers, body))
}

fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked response".to_string());
        };
        let size_str = std::str::from_utf8(&rest[..line_end])
            .map_err(|_| "invalid HTTP chunk size".to_string())?;
        let hex_part = size_str.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid HTTP chunk size".to_string());
        }
        let size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| "invalid HTTP chunk size".to_string())?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            loop {
                let Some(trailer_end) = rest.windows(2).position(|w| w == b"\r\n") else {
                    return Err("truncated chunked response".into());
                };
                let trailer_line = &rest[..trailer_end];
                rest = &rest[trailer_end + 2..];
                if trailer_line.is_empty() {
                    if !rest.is_empty() {
                        return Err("trailing bytes after chunked response".into());
                    }
                    return Ok(out);
                }
                let Some(colon) = trailer_line.iter().position(|&b| b == b':') else {
                    return Err("malformed chunk trailer".into());
                };
                let name = &trailer_line[..colon];
                let value = &trailer_line[colon + 1..];
                // RFC 9110 §§5.1 and 5.5, including the surrounding OWS in RFC 9112.
                if name.is_empty()
                    || !name.iter().all(|&b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^`_|~".contains(&b))
                    || !value.iter().all(|&b| matches!(b, b'\t' | b' '..=b'~' | 0x80..=0xff))
                {
                    return Err("malformed chunk trailer".into());
                }
            }
        }
        if size > MAX_RESPONSE_BYTES || rest.get(size..).is_none_or(|tail| !tail.starts_with(b"\r\n")) {
            return Err("truncated chunk payload".to_string());
        }
        if out.len() + size > MAX_RESPONSE_BYTES {
            return Err("chunked HTTP response exceeded 8 MiB limit".to_string());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signed_length_or_chunk_size_is_refused() {
        assert!(split_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").is_ok());
        assert!(split_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: +2\r\n\r\nok").is_err());
        assert!(split_http_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n").is_ok());
        assert!(split_http_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n+2\r\nok\r\n0\r\n\r\n").is_err());
    }

    #[test]
    fn content_length_must_be_plain_digits_matching_the_body() {
        let resp = |len: &str, body: &str| format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n{body}");
        // Digits only, equal to the body: accepted (surrounding space is trimmed by the header parser).
        assert!(split_http_response(resp(" 2 ", "ok").as_bytes()).is_ok());
        assert!(split_http_response(resp("0", "").as_bytes()).is_ok());
        // Empty, signed, hex, decimal, inner-space and mismatched lengths are refused.
        for bad in ["", "-2", "0x2", "2.0", "2 2", "3", "1"] {
            assert!(split_http_response(resp(bad, "ok").as_bytes()).is_err(), "length {bad:?}");
        }
        // Every Content-Length header is checked, so a bad duplicate cannot hide behind a good one.
        let dup = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Length: +2\r\n\r\nok";
        assert!(split_http_response(dup).is_err());
        // A chunked response ignores Content-Length.
        let chunked = b"HTTP/1.1 200 OK\r\nContent-Length: +9\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n";
        assert_eq!(split_http_response(chunked).unwrap().2, b"ok");
    }

    fn test_env(home: &Path) -> Environment {
        Environment {
            home: home.to_path_buf(),
            codex_home: home.join(".ragon"),
            upstream_codex_home: home.join(".codex"),
            cwd: home.to_path_buf(),
            machine: "client-box".into(),
            timezone: "UTC".into(),
            now_ms: 1_796_000_000_000,
            editor: vec!["true".into()],
            primary_api_url: Some("http://10.0.0.1:3100".into()),
            local_web_port: 3100,
            api_cookie: None,
            runner_argv: None,
            system_requirements_path: None,
            airgapped: false,
        }
    }

    #[test]
    fn local_credentials_require_a_loopback_socket_before_issuance_and_transmission() {
        let state = tempfile::tempdir().unwrap();
        let addr = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 1), 3100));
        assert!(is_allowed_node_ip(addr.ip()));
        assert!(loopback_sign_in(state.path(), addr, "localhost", &mut false).unwrap_err().contains("loopback"));
        assert!(!state.path().join("logins").exists());

        for is_loopback_target in [true, false] {
            let mut client = ApiClient {
                tls: None,
                authority: "10.0.0.1:3100".into(),
                addr,
                credential: Some(Credential::Session("ragon_session=fixture".into())),
                codex_home: state.path().into(),
                is_loopback_target,
                remembers_https: false,
                refused: false,
            };
            assert!(client.request("GET", "/api/automations", None).unwrap_err().contains("loopback"));
            assert!(
                client
                    .prepare_wire_for_peer("GET", "/api/automations", b"", addr)
                    .unwrap_err()
                    .contains("loopback")
            );
        }

        // Configured session cookie is refused for a LAN primary URL (`is_loopback_target == false`).
        let mut env = test_env(state.path());
        env.api_cookie = Some("ragon_session=configured-fixture".into());
        assert!(ApiClient::primary(&env).err().unwrap().contains("loopback"));

        // Disk-loaded session cookie in `<codex_home>/web/device-cookie` is also refused for LAN targets.
        env.api_cookie = None;
        let web_dir = env.codex_home.join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("device-cookie"), "ragon_session=disk-fixture\n").unwrap();
        assert!(ApiClient::primary(&env).err().unwrap().contains("loopback"));

        // A paired client set up with plain HTTP and no CA keeps working (#850 upgrade path).
        for disk_value in ["ragon_device=paired-disk", "paired-disk"] {
            std::fs::write(web_dir.join("device-cookie"), format!("{disk_value}\n")).unwrap();
            assert!(ApiClient::primary(&env).unwrap().unwrap().tls.is_none());
        }
        env.api_cookie = Some("ragon_device=paired-env".into());
        assert!(ApiClient::primary(&env).unwrap().unwrap().tls.is_none());
    }

    #[test]
    fn rejected_authorities_and_cookies_do_not_echo_the_input() {
        for url in [
            "http://device:private-fixture@localhost",
            "ftp://private-fixture",
            "http://localhost:private-fixture",
            "http://[private-fixture",
        ] {
            assert!(!parse_http_url(url).unwrap_err().contains("private-fixture"));
        }

        let state = tempfile::tempdir().unwrap();
        let mut env = test_env(state.path());
        env.primary_api_url = Some("http://127.0.0.1:3100".into());
        for bad_cookie in [
            "ragon_device=ok; ragon_session=private-fixture",
            "other=private-fixture",
            "ragon_session=",
            "private-fixture",
        ] {
            env.api_cookie = Some(bad_cookie.into());
            let err = ApiClient::primary(&env).err().unwrap();
            assert!(!err.contains("private-fixture"), "{err}");
        }
        env.api_cookie = None;
        let web_dir = env.codex_home.join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(
            web_dir.join("device-cookie"),
            "ragon_device=ok; ragon_session=private-fixture\n",
        )
        .unwrap();
        let disk_err = ApiClient::primary(&env).err().unwrap();
        assert!(!disk_err.contains("private-fixture"), "{disk_err}");
    }

    #[test]
    fn chunked_trailers_validate_field_names_and_value_octets() {
        let valid = b"1\r\na\r\n0\r\nAz09!#$%&'*+-.^`_|~: \tvisible\t\x80\xff \r\nEmpty:\r\n\r\n";
        assert_eq!(decode_chunked(valid).unwrap(), b"a");

        for &octet in b"()<>@,;\\\"/[]?={} \t\x00\x7f\x80" {
            let trailer = [b"0\r\nX".as_slice(), &[octet], b"Trace: value\r\n\r\n"].concat();
            assert_eq!(decode_chunked(&trailer).unwrap_err(), "malformed chunk trailer");
        }
        for octet in (0x00..=0x1f).filter(|&b| b != b'\t').chain([0x7f]) {
            let trailer = [b"0\r\nX-Trace: a".as_slice(), &[octet], b"b\r\n\r\n"].concat();
            assert_eq!(decode_chunked(&trailer).unwrap_err(), "malformed chunk trailer");
        }
    }

    #[test]
    fn chunked_responses_require_complete_trailer_termination() {
        let receipt = br#"{"accepted":true,"run_id":"run-1"}"#;
        let chunk = format!("{:x}\r\n{}\r\n", receipt.len(), std::str::from_utf8(receipt).unwrap());
        let head = "HTTP/1.1 202 Accepted\r\nTransfer-Encoding: chunked\r\n\r\n";

        let complete_empty = format!("{head}{chunk}0\r\n\r\n");
        let (status, _, body) = split_http_response(complete_empty.as_bytes()).unwrap();
        assert_eq!(status, 202);
        assert_eq!(body, receipt);

        let complete_trailers = format!("{head}{chunk}0\r\nX-Trace: 1\r\nX-Digest: sha256=ok\r\n\r\n");
        let (status, _, body) = split_http_response(complete_trailers.as_bytes()).unwrap();
        assert_eq!(status, 202);
        assert_eq!(body, receipt);

        for truncated in [
            format!("{head}{chunk}0\r\n"),
            format!("{head}{chunk}0\r\nX-Digest: sha256=ok\r\n"),
            format!("{head}{chunk}0\r\nX-Digest: sha256=ok"),
        ] {
            let err = split_http_response(truncated.as_bytes()).unwrap_err();
            assert!(err.contains("truncated"), "{err}");
        }

        let malformed_trailer = format!("{head}{chunk}0\r\nnot-a-header-line\r\n\r\n");
        assert!(split_http_response(malformed_trailer.as_bytes()).unwrap_err().contains("trailer"));

        let trailing_bytes = format!("{head}{chunk}0\r\n\r\nextra");
        assert!(split_http_response(trailing_bytes.as_bytes()).is_err());
    }
}
