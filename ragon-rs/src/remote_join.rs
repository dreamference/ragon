//! `ragon node remote join --code <pairing code>`: enrolling this machine in its node's overlay, on the
//! node's LAN (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §4.1).
//!
//! The node prints a code with `ragon node remote code` and waits. This command finds the node by a
//! browse (off the LAN nothing answers, and it stops there), proves it knows the code without
//! sending it, checks the node's proof over the bundle it gets back, and then, saying each step
//! before it runs:
//!
//! 1. installs the node's CA in the system trust store (NetBird's client trusts nothing else; the CA
//!    is name-constrained to the box and the overlay's domain, so it vouches for nothing more, and
//!    `constrained_ca` refuses one that is not before anything is installed);
//! 2. installs NetBird's client from its release archive, pinned by SHA-256, when it is missing,
//!    and starts its service;
//! 3. runs `netbird up` with the management URL and the one-time setup key from the bundle;
//! 4. remembers the node's overlay name in `node.json`, never an address.
//!
//! Protected pairing verifies the certificate from the code before this exchange over TLS.
//! The node's Python listener uses the same format over HTTPS:
//!
//! ```text
//! POST /ragon/enrol  {"nonce": n, "proof": HMAC(code, "ragon-enrol-client|" + n), "client": host}
//! ← {"bundle": text, "mac": HMAC(code, "ragon-enrol-server|" + n + "|" + text)}
//! ```
//!
//! HMAC-SHA256 keyed with the code's eight ASCII digits, lowercase hex.

#[path = "remote_ca_entry.rs"]
pub(crate) mod ca_entry;
#[path = "remote_enrol.rs"]
mod enrol_server;
#[path = "remote_primary.rs"]
mod primary;

use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use base64::Engine;
use sha2::Digest;
use sha2::Sha256;

use crate::node::Advert;
use crate::node::Browser;
use crate::node::MdnsBrowser;
use crate::node::Node;

#[path = "remote_node_peer.rs"]
pub mod primary_peer;

/// Where the node listens while a code is valid.
pub const ENROL_PORT: u16 = 3190;
pub const ENROL_PATH: &str = "/ragon/enrol";
const CLIENT_LABEL: &str = "ragon-enrol-client|";
const SERVER_LABEL: &str = "ragon-enrol-server|";

/// NetBird's client release and the SHA-256 of each archive (netbird_0.80.0_checksums.txt).
pub const NETBIRD_VERSION: &str = "0.80.0";
const CLIENT_ARCHIVES: [(&str, &str, &str); 6] = [
    ("linux", "amd64", "47ffaba4fc3929f31795bd6c5232d6c29744d3169e2c93e6d9c84624f0ef6405"),
    ("linux", "arm64", "8cbd99fa068a7b0f3968b2d31dc341acc17dd1e97c3053e61ed5905dbdae7341"),
    ("darwin", "amd64", "ce35e797c6e9259da7d9489e06a13ef70fcf62f47c0d53ed900cc399d96c7a6b"),
    ("darwin", "arm64", "a6aba5c5f3b028b11c19cad3c17f547bcd190089e9ace094ed6e30853e520613"),
    ("windows", "amd64", "5f3c66102e9950cd8a41f54621a515fbaf45bdd2a1cd52fe7a90158dc99251fa"),
    ("windows", "arm64", "3c7af395289b3027168727d32e0d585f65477ba77cd5a6051bef9b50569f202c"),
];

/// wintun, the tunnel driver NetBird's Windows client loads from its own folder (or System32).
/// NetBird's Windows archive holds only `netbird.exe`; its MSI adds wintun 0.14.1, so a join
/// fetches the same release from wintun.net, checks it and puts the DLL beside the client.
pub const WINTUN_URL: &str = "https://www.wintun.net/builds/wintun-0.14.1.zip";
pub const WINTUN_SHA256: &str = "07c256185d6ee3652e09fa55c0b673e2624b565e02c4b9091c79ca7d2f24ef51";

const USAGE: &str = "Usage: ragon node remote join --code <pairing code> [--node <name>]\n\
       ragon node remote watch --listen <loopback-address:port>\n\
       ragon node remote join --bundle-file <file>\n\
       ragon node remote reset-pin [--node <id>]   (forget a node's pins and remove its CA entry from the system store)\n\
       ragon node remote setup <box's DNS name> [--ssh <destination>] [--ca-scope <domain>] [--narrow-ca] [--yes]   (Windows: an administrator terminal)\n\
       ragon node remote code | peers | status | revoke <peer>\n\
       ragon node remote remove [--purge] [--yes]   (--purge: the control plane, the CA and every enrolment too)\n\
       ragon node remote tunnel\n\
    Windows node on this LAN: ragon node remote code\n\
    Linux node managed with ragon-admin:\n\
    On the node, on the same LAN: ragon-admin remote code\n\
       ragon node remote trust-ca [--remove]   (Linux: the primary's CA in the system store; Windows and macOS: in your own store)
       ragon node remote attach-check <wss://host:port/>   (can this client attach: pinned CA, then the session dial)
       ragon node remote place [--address <wss://host:port/>]   (where your next remote session goes)";

/// What the node sends: everything a client needs to join, and nothing that is an address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bundle {
    pub node: String,
    pub name: String,
    pub ca: String,
    pub gate_ca: String,
    pub web_ca: String,
    pub management_url: String,
    pub relay: String,
    pub overlay_domain: String,
    pub overlay_name: String,
    pub setup_key: String,
}

// -- the proofs -------------------------------------------------------------------------------------

/// HMAC-SHA256 (RFC 2104), on the `sha2` the launcher already links.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The client's proof that it knows the code.
pub fn client_proof(code: &str, nonce: &str) -> String {
    hex(&hmac_sha256(code.as_bytes(), format!("{CLIENT_LABEL}{nonce}").as_bytes()))
}

/// The node's proof over the bundle's exact text.
pub fn server_mac(code: &str, nonce: &str, bundle: &str) -> String {
    hex(&hmac_sha256(code.as_bytes(), format!("{SERVER_LABEL}{nonce}|{bundle}").as_bytes()))
}

/// Compares two strings in time that does not depend on where they differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The code as typed (`1234 5678` or `12345678`), or `None` when it is not eight digits.
pub fn parse_code(text: &str) -> Option<String> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    (digits.len() == 8 && digits.chars().all(|c| c.is_ascii_digit())).then_some(digits)
}

// -- the CA's constraints ---------------------------------------------------------------------------

/// `basicConstraints` (2.5.29.19) and `nameConstraints` (2.5.29.30), the extension OIDs' contents.
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x1e];
/// `SEQUENCE { cA TRUE, pathLenConstraint 0 }`, the only basic constraints a node's CA has.
const CA_PATHLEN_ZERO: &[u8] = &[0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x00];

/// One DER element of `bytes`: its tag, its contents and what follows it. Strict DER only: no
/// indefinite or overlong length, no multi-byte tag, nothing past the end.
fn der(bytes: &[u8]) -> Result<(u8, &[u8], &[u8]), String> {
    let malformed = || "the CA in the bundle is not a well-formed certificate".to_string();
    let tag = *bytes.first().ok_or_else(malformed)?;
    let first = *bytes.get(1).ok_or_else(malformed)?;
    if tag & 0x1f == 0x1f {
        return Err(malformed());
    }
    let (length, start) = if first < 0x80 {
        (usize::from(first), 2usize)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return Err(malformed());
        }
        let digits = bytes.get(2..2 + count).ok_or_else(malformed)?;
        if digits.first() == Some(&0) {
            return Err(malformed());
        }
        let length = digits.iter().fold(0usize, |acc, digit| (acc << 8) | usize::from(*digit));
        if length < 0x80 {
            return Err(malformed());
        }
        (length, 2 + count)
    };
    let end = start.checked_add(length).ok_or_else(malformed)?;
    let contents = bytes.get(start..end).ok_or_else(malformed)?;
    Ok((tag, contents, bytes.get(end..).unwrap_or_default()))
}

/// Every element of `bytes`, in order.
fn der_all(mut bytes: &[u8]) -> Result<Vec<(u8, &[u8])>, String> {
    let mut elements = Vec::new();
    while !bytes.is_empty() {
        let (tag, contents, rest) = der(bytes)?;
        elements.push((tag, contents));
        bytes = rest;
    }
    Ok(elements)
}

/// The one element of `bytes`, which must have `tag`.
fn der_only(bytes: &[u8], tag: u8) -> Result<&[u8], String> {
    match der_all(bytes)?.as_slice() {
        [(found, contents)] if *found == tag => Ok(contents),
        _ => Err("the CA in the bundle is not a well-formed certificate".to_string()),
    }
}

/// Whether a `nameConstraints` DNS entry (lowercased, without its leading dot) is a domain a
/// node's CA may be held to: not empty (that permits every name) and not a bare top-level domain.
fn constraint_entry_is_a_domain(entry: &str) -> bool {
    entry.contains('.')
        && !entry.starts_with('.')
        && !entry.ends_with('.')
        && entry.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.'))
}

/// Checks the bundle's CA before it goes in the system trust store, where it could vouch for any
/// site: it must be one CA that signs no other CA (`basicConstraints` critical, `CA:TRUE,
/// pathlen:0`), with critical `nameConstraints` that permit only DNS domains, none excluded, one of
/// them the management host, and every one exactly the management host or the relay host (spec §4.1,
/// row R17 M1: no overlay domain, no parent domain). The certificate's DER is read here, with no
/// `openssl`, so the check runs everywhere `join` does; the node makes its CA this way in
/// `dreamference/remote/remote_certificate_authority.py`.
pub fn constrained_ca(pem: &str, management_host: &str, relay_host: Option<&str>) -> Result<(), String> {
    let entries = ca_permitted_names(pem)?;
    let clean = |host: &str| host.to_ascii_lowercase().trim_end_matches('.').to_string();
    let management = clean(management_host);
    let relay = relay_host.map(clean);
    let wide = || {
        let relay = relay.as_deref().filter(|relay| *relay != management).map(|relay| format!(" and the relay host {relay}")).unwrap_or_default();
        format!(
            "the CA in the bundle permits {}, more than the management host {management}{relay}; this node still holds an older, wider CA. On the node run `ragon-admin remote setup <the box's name> --narrow-ca` (it remakes the CA and reissues the certificates), or, as the fallback, `ragon-admin remote remove --purge` and then `ragon-admin remote setup`; then join again. Nothing was installed",
            entries.join(", ")
        )
    };
    for entry in &entries {
        let name = entry.as_str();
        if name != management && relay.as_deref() != Some(name) {
            return Err(wide());
        }
    }
    if !entries.iter().any(|entry| *entry == management) {
        return Err(format!("the CA in the bundle is not constrained to {management} (it permits {})", entries.join(", ")));
    }
    Ok(())
}

/// The host of a bundle's `rels://<host>:<port>` relay address, lower-case, without a trailing dot.
/// None when the bundle names no relay or the address is not that shape.
pub(crate) fn relay_host(address: &str) -> Option<String> {
    let authority = address.strip_prefix("rels://")?;
    let host = authority.rsplit_once(':').map_or(authority, |(host, _)| host);
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty() && host.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))).then_some(host)
}

fn ca_permitted_names(pem: &str) -> Result<Vec<String>, String> {
    let malformed = || "the CA in the bundle is not a well-formed certificate".to_string();
    let body: String = pem.lines().filter(|line| !line.starts_with("-----")).map(str::trim).collect();
    let bytes = base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| malformed())?;
    let certificate = der_all(der_only(&bytes, 0x30)?)?;
    let tbs = certificate.first().filter(|(tag, _)| *tag == 0x30).ok_or_else(malformed)?.1;
    let mut extension_lists = der_all(tbs)?.into_iter().filter(|(tag, _)| *tag == 0xa3);
    let (Some((_, list)), None) = (extension_lists.next(), extension_lists.next()) else {
        return Err("the CA in the bundle has no extensions, so no name constraints".to_string());
    };
    let mut basic = None;
    let mut names = None;
    let mut seen = Vec::new();
    for (tag, extension) in der_all(der_only(list, 0x30)?)? {
        let fields = der_all(extension)?;
        let (oid, critical, value) = match (tag, fields.as_slice()) {
            (0x30, [(0x06, oid), (0x04, value)]) => (*oid, false, *value),
            (0x30, [(0x06, oid), (0x01, flag), (0x04, value)]) => (*oid, *flag == [0xff], *value),
            _ => return Err(malformed()),
        };
        if seen.contains(&oid) {
            return Err("the CA in the bundle repeats an extension".to_string());
        }
        seen.push(oid);
        if oid == BASIC_CONSTRAINTS {
            basic = Some((critical, value));
        } else if oid == NAME_CONSTRAINTS {
            names = Some((critical, value));
        }
    }
    if basic != Some((true, CA_PATHLEN_ZERO)) {
        return Err("the CA in the bundle may sign other CAs (it needs critical CA:TRUE, pathlen:0)".to_string());
    }
    let Some((true, constraints)) = names else {
        return Err("the CA in the bundle is not name-constrained (it needs critical nameConstraints)".to_string());
    };
    let permitted = der_only(der_only(constraints, 0x30)?, 0xa0)
        .map_err(|_| "the CA's name constraints must permit DNS domains only and exclude none".to_string())?;
    let mut entries = Vec::new();
    for (tag, subtree) in der_all(permitted)? {
        let entry = match (tag, der_all(subtree)?.as_slice()) {
            (0x30, [(0x82, name)]) => String::from_utf8_lossy(name).to_ascii_lowercase(),
            _ => return Err("the CA's name constraints must permit DNS domains only and exclude none".to_string()),
        };
        if !constraint_entry_is_a_domain(entry.trim_start_matches('.')) {
            return Err(format!("the CA's name constraint {entry:?} is not a domain"));
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Checks the node's answer and reads the bundle.
///
/// Refused: a wrong proof (someone who does not know the code answered), a bundle for another
/// node than the one browsed, an overlay name that is not that node's own, a management URL that
/// is not HTTPS, anything that is not a certificate where the CA goes, a setup key with odd
/// characters, a CA that is not name-constrained to the management host (`constrained_ca`).
pub fn verify(code: &str, nonce: &str, answer: &serde_json::Value, node_id: &str) -> Result<Bundle, String> {
    let text = answer.get("bundle").and_then(|value| value.as_str()).ok_or("the node sent no bundle")?;
    let mac = answer.get("mac").and_then(|value| value.as_str()).ok_or("the node sent no proof")?;
    if !same(&mac.to_ascii_lowercase(), &server_mac(code, nonce, text)) {
        return Err("the answer does not prove the code: something other than your node answered".to_string());
    }
    parse_bundle(text, node_id, false)
}

/// The relay host a bundle names: None for no relay, an error for one that is not `rels://host:port`.
fn relay_of(address: &str) -> Result<Option<String>, String> {
    if address.is_empty() {
        return Ok(None);
    }
    relay_host(address).map(Some).ok_or_else(|| "the bundle's relay address is not rels://<host>:<port>".to_string())
}

/// Which rule a management or relay host name breaks (spec §4.1 step 2, R17 F1), as a phrase for
/// "<host> <rule>": an IP literal, a single label, a `ragon-`/`mightling-` start, or a name under,
/// above or equal to an overlay domain. `host` is compared lower-case, without a trailing dot, in
/// A-label form (the URL parser turns an IDN into punycode). The node applies the same rules in
/// `RemoteSettings.unsafe_host_reason` before it issues anything.
pub(crate) fn unsafe_host_reason(host: &str, overlay_domains: &[&str]) -> Option<String> {
    let name = host.to_ascii_lowercase();
    let name = name.trim_end_matches('.');
    if name.starts_with('[') || name.contains(':') || name.parse::<std::net::IpAddr>().is_ok() {
        return Some("is an IP address, not a DNS name".to_string());
    }
    if !name.contains('.') {
        return Some("is a single label, not a fully qualified DNS name".to_string());
    }
    if name.starts_with(ragon_node_locator::OVERLAY_PREFIX) || ragon_node_locator::LEGACY_OVERLAY_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
        return Some("starts with ragon- or mightling-, a name only a node's overlay name may have".to_string());
    }
    for domain in std::iter::once("netbird.selfhosted").chain(overlay_domains.iter().copied()) {
        let domain = domain.to_ascii_lowercase();
        let domain = domain.trim_end_matches('.');
        if domain.is_empty() {
            continue;
        }
        if name == domain {
            return Some(format!("is the overlay domain {domain}"));
        }
        if name.ends_with(&format!(".{domain}")) {
            return Some(format!("lies under the overlay domain {domain}"));
        }
        if domain.ends_with(&format!(".{name}")) {
            return Some(format!("lies above the overlay domain {domain}"));
        }
    }
    None
}

/// The host of `https://host[:port]` or `rels://host[:port]`, as the URL parser reads it
/// (lower-case, an IDN in A-label form, IPv6 in brackets). Fails closed: an address that does not
/// parse, a port that is not a number, or no host at all is an error, never a pass.
fn url_host_of(address: &str) -> Result<String, String> {
    let rest = address.strip_prefix("https://").or_else(|| address.strip_prefix("rels://")).ok_or("it is not an https:// or rels:// address")?;
    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let url = reqwest::Url::parse(&format!("https://{rest}/")).map_err(|error| format!("its host or port does not parse ({error})"))?;
    if let Some((_, port)) = rest.rsplit_once(':').filter(|(_, port)| !port.ends_with(']')) {
        if port.is_empty() || !port.bytes().all(|c| c.is_ascii_digit()) {
            return Err(format!("its port {port:?} is not a number"));
        }
    }
    url.host_str().map(str::to_string).ok_or_else(|| "it names no host".to_string())
}

/// Both hosts of a bundle against `unsafe_host_reason`; the message names the host and the rule.
/// Nothing has been installed when this refuses: every caller runs it before any change. A host
/// or port that cannot be read refuses too (fail closed), so no CA is ever weighed against a
/// host this check did not see.
fn check_hosts(bundle: &Bundle) -> Result<(), String> {
    let domains = [bundle.overlay_domain.as_str()];
    for (role, address) in [("management", bundle.management_url.as_str()), ("relay", bundle.relay.as_str())] {
        if address.is_empty() && role == "relay" {
            continue;
        }
        let host = url_host_of(address).map_err(|why| format!("the {role} address {address:?} is refused: {why}; nothing was installed"))?;
        if let Some(rule) = unsafe_host_reason(&host, &domains) {
            return Err(format!("the {role} host {host} {rule}; nothing was installed. Ask the node's owner to run `ragon-admin remote setup` with a public name of its own"));
        }
    }
    Ok(())
}

pub(crate) fn management_host(url: &str) -> Option<String> {
    let authority = url.strip_prefix("https://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if !authority.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b':')) { return None; }
    let parsed = reqwest::Url::parse(url).ok()?;
    let host = parsed.host_str()?.trim_end_matches('.');
    if host.parse::<std::net::IpAddr>().is_ok() { return None; }
    let labels_ok = host.split('.').all(|label| !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-'));
    (labels_ok && host.len() <= 253 && constraint_entry_is_a_domain(host)).then(|| host.to_ascii_lowercase())
}

fn parse_bundle(text: &str, node_id: &str, from_file: bool) -> Result<Bundle, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| format!("the bundle is not JSON: {error}"))?;
    let field = |key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
    let bundle = Bundle {
        node: field("node"),
        name: field("name"),
        ca: field("ca"),
        gate_ca: field("gate_ca"),
        web_ca: field("web_ca"),
        management_url: field("management_url"),
        relay: field("relay"),
        overlay_domain: field("overlay_domain"),
        overlay_name: field("overlay_name").to_ascii_lowercase(),
        setup_key: field("setup_key"),
    };
    if !node_id.is_empty() && bundle.node != node_id {
        return Err(format!("the bundle is for node {}, not the one browsed ({node_id})", bundle.node));
    }
    let own = Node { node: bundle.node.clone(), remote: bundle.overlay_name.clone(), ..Node::default() };
    if !own.overlay_name_is_its_own() || !bundle.overlay_name.ends_with(&format!(".{}", bundle.overlay_domain)) {
        return Err(format!("{} is not the node's own overlay name", bundle.overlay_name));
    }
    if !is_node_id(&bundle.node) {
        return Err("the bundle has an invalid node id".into());
    }
    check_hosts(&bundle)?;
    let host = management_host(&bundle.management_url).ok_or("the management address is not an HTTPS URL with a DNS name")?;
    if !from_file || !bundle.ca.is_empty() {
        one_certificate(bundle.ca.as_bytes()).map_err(|_| "the CA in the bundle is not one certificate")?;
        constrained_ca(&bundle.ca, &host, relay_of(&bundle.relay)?.as_deref())?;
    }
    if !bundle.gate_ca.is_empty() {
        one_certificate(bundle.gate_ca.as_bytes())?;
    }
    if !bundle.web_ca.is_empty() {
        if bundle.gate_ca.is_empty() {
            return Err("The bundle carrying the web certificate lacks the node's gate certificate.".into());
        }
        one_certificate(bundle.web_ca.as_bytes())?;
        let mut permitted = ca_permitted_names(&bundle.web_ca)?;
        let mut wanted: Vec<_> = std::iter::once(ragon_node_locator::OVERLAY_PREFIX)
            .chain(ragon_node_locator::LEGACY_OVERLAY_PREFIXES)
            .map(|prefix| format!("{prefix}{}.{}", bundle.node, bundle.overlay_domain)).collect();
        wanted.sort();
        permitted.sort();
        if wanted != permitted {
            return Err("the web CA must permit exactly this node's overlay names".into());
        }
    }
    if bundle.setup_key.is_empty() || !bundle.setup_key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err("the setup key in the bundle is malformed".to_string());
    }
    Ok(bundle)
}

// -- what runs on this machine ----------------------------------------------------------------------

/// The operating system as NetBird's archives name it.
pub fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

/// The architecture as NetBird's archives name it.
pub fn arch_name() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

/// The client archive's URL and SHA-256 for a system, if it is pinned.
pub fn client_archive(os: &str, arch: &str) -> Option<(String, &'static str)> {
    CLIENT_ARCHIVES.iter().find(|(o, a, _)| *o == os && *a == arch).map(|(o, a, sha)| {
        (
            format!("https://github.com/netbirdio/netbird/releases/download/v{NETBIRD_VERSION}/netbird_{NETBIRD_VERSION}_{o}_{a}.tar.gz"),
            *sha,
        )
    })
}

/// Where the zip keeps the DLL for an architecture, as NetBird's archives name it.
pub fn wintun_member(arch: &str) -> Option<String> {
    matches!(arch, "amd64" | "arm64").then(|| format!("wintun/bin/{arch}/wintun.dll"))
}

/// The SHA-256 of each architecture's DLL in the pinned zip. wintun 0.14.1 is the release NetBird's
/// own installer ships, so a DLL beside any client that is not one of these is replaced.
const WINTUN_DLLS: [(&str, &str); 2] = [
    ("amd64", "e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce"),
    ("arm64", "f7ba89005544be9d85231a9e0d5f23b2d15b3311667e2dad0debd344918a3f80"),
];

/// Whether `dll` is the pinned wintun for `arch`: the right architecture, whole and unchanged.
pub fn wintun_fits(dll: &[u8], arch: &str) -> bool {
    WINTUN_DLLS.iter().any(|(a, sha)| *a == arch && hex(&Sha256::digest(dll)) == *sha)
}

/// One file out of a zip, by its full path. `None` when it is not there or does not inflate.
/// Read through the central directory (stored or deflated members, flate2 as for the tar.gz), so
/// the launcher needs no zip library; what comes out is only used after its SHA-256 matches a pin.
pub fn file_from_zip(data: &[u8], wanted: &str) -> Option<Vec<u8>> {
    const LIMIT: usize = 64 << 20;
    let u16_at = |at: usize| data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32_at = |at: usize| data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    // The end-of-central-directory record: the last signature within its 22 bytes + comment.
    let end = (0..=data.len().checked_sub(22)?).rev().take(22 + 0xffff).find(|at| u32_at(*at) == Some(0x0605_4b50))?;
    let (count, mut at) = (u16_at(end + 10)?, u32_at(end + 16)?);
    for _ in 0..count {
        if u32_at(at)? != 0x0201_4b50 {
            return None;
        }
        let (method, packed, size) = (u16_at(at + 10)?, u32_at(at + 20)?, u32_at(at + 24)?);
        let (name_len, extra_len, comment_len, local) = (u16_at(at + 28)?, u16_at(at + 30)?, u16_at(at + 32)?, u32_at(at + 42)?);
        let name = data.get(at + 46..at + 46 + name_len)?;
        at += 46 + name_len + extra_len + comment_len;
        if name != wanted.as_bytes() {
            continue;
        }
        if u32_at(local)? != 0x0403_4b50 || size > LIMIT {
            return None;
        }
        let start = local + 30 + u16_at(local + 26)? + u16_at(local + 28)?;
        let body = data.get(start..start.checked_add(packed)?)?;
        let out = match method {
            0 => body.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(size);
                flate2::read::DeflateDecoder::new(body).take(LIMIT as u64 + 1).read_to_end(&mut out).ok()?;
                out
            }
            _ => return None,
        };
        return (out.len() == size).then_some(out);
    }
    None
}

/// One file out of a gzipped tar, by base name. `None` when it is not there.
pub fn file_from_tar_gz(data: &[u8], wanted: &str) -> Option<Vec<u8>> {
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(data).read_to_end(&mut tar).ok()?;
    let mut offset = 0;
    while offset + 512 <= tar.len() {
        let header = &tar[offset..offset + 512];
        if header.iter().all(|byte| *byte == 0) {
            return None;
        }
        let text = |range: std::ops::Range<usize>| {
            String::from_utf8_lossy(&header[range]).trim_end_matches('\0').trim().to_string()
        };
        let name = text(0..100);
        let prefix = text(345..500);
        let size_field = text(124..136);
        let size_field = size_field.trim_matches(char::from(0));
        // `from_str_radix` takes a leading `+`: a tar size is octal digits only.
        if !size_field.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            return None;
        }
        let size = usize::from_str_radix(size_field, 8).ok()?;
        let kind = header[156];
        let full = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let start = offset + 512;
        if (kind == b'0' || kind == 0) && Path::new(&full).file_name().is_some_and(|base| base == wanted) {
            return tar.get(start..start + size).map(<[u8]>::to_vec);
        }
        offset = start + size.div_ceil(512) * 512;
    }
    None
}

/// The commands that put the node's CA in this system's trust store, the only store NetBird's
/// client reads. `id` names the file, so two nodes' CAs never overwrite each other.
pub fn trust_commands(os: &str, ca: &Path, id: &str, linux_tool: Option<&str>) -> Result<Vec<Vec<String>>, String> {
    let ca = ca.display().to_string();
    let short: String = id.chars().take(8).collect();
    let run = |argv: &[&str]| argv.iter().map(|arg| arg.to_string()).collect::<Vec<String>>();
    match os {
        "linux" => match linux_tool.and_then(|tool| SystemStore::for_tool(Path::new("/"), tool)) {
            Some(store) => {
                // The target is a path on a Linux, so it joins with `/` whatever system runs this.
                let target = format!("{}/ragon-node-{short}.crt", store.dir.display().to_string().trim_end_matches(['/', '\\']).replace('\\', "/"));
                let update: Vec<&str> = store.update.iter().map(String::as_str).collect();
                Ok(vec![run(&["sudo", "install", "-m", "0644", &ca, &target]), run(&[&["sudo"][..], &update[..]].concat())])
            }
            None => Err("this Linux has neither update-ca-certificates nor update-ca-trust".to_string()),
        },
        "darwin" => Ok(vec![run(&[
            "sudo", "security", "add-trusted-cert", "-d", "-r", "trustRoot", "-k", "/Library/Keychains/System.keychain", &ca,
        ])]),
        "windows" => Ok(vec![run(&[&ragon_safegit::programs::system("certutil.exe").display().to_string(), "-addstore", "-f", "Root", &ca])]),
        other => Err(format!("remote access is not supported on {other}")),
    }
}

// -- the primary's CA in the system store (A11) --------------------------------------------------

/// A Linux system trust store under `root` (`/`, or a test's folder): the folder of anchors its
/// tool reads, and the command that rebuilds the bundle from that folder. An unmodified Codex's
/// `--remote` dial trusts only the native roots, which on Linux are this bundle
/// (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §3.4, owner Q9).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemStore {
    pub dir: PathBuf,
    pub update: Vec<String>,
}

impl SystemStore {
    /// The store `tool` rebuilds: Debian and Ubuntu (`update-ca-certificates`) or Fedora
    /// (`update-ca-trust`); None for any other tool.
    pub fn for_tool(root: &Path, tool: &str) -> Option<SystemStore> {
        let (dir, update): (&str, &[&str]) = match tool {
            "update-ca-certificates" => ("usr/local/share/ca-certificates", &["update-ca-certificates"]),
            "update-ca-trust" => ("etc/pki/ca-trust/source/anchors", &["update-ca-trust", "extract"]),
            _ => return None,
        };
        Some(SystemStore { dir: root.join(dir), update: update.iter().map(|arg| arg.to_string()).collect() })
    }

    /// Where a primary's CA goes, `ragon-<primary id>.crt`; None unless the id is a node id (a
    /// UUID), so a name can never leave the folder or collide with `ragon-node-…` (the overlay CA).
    pub fn file_for(&self, primary_id: &str) -> Option<PathBuf> {
        is_node_id(primary_id).then(|| self.dir.join(format!("ragon-{primary_id}.crt")))
    }

    /// The primaries' CAs this store holds: only names `file_for` makes, so the overlay CAs of
    /// `ragon node remote join` and anything else in the folder are never touched.
    pub fn primary_files(&self) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
                name.strip_prefix("ragon-").and_then(|rest| rest.strip_suffix(".crt")).is_some_and(is_node_id)
            })
            .collect();
        files.sort();
        files
    }

    /// The commands that leave exactly `primary`'s CA (its id and the certificate `one_certificate`
    /// returned) in the store, or no primary's CA when `primary` is None: install it when missing
    /// or different (a CA that changed is replaced), remove every other primary's, then rebuild the
    /// bundle. Empty when the store already holds exactly that. The install copies `staged`, which
    /// the caller writes with exactly that certificate (`stage`), so the pin is read once.
    /// `sudo` prefixes each command (empty when root).
    pub fn plan(&self, primary: Option<(&str, &str)>, staged: &Path, sudo: &[String]) -> Result<Vec<Vec<String>>, String> {
        let run = |argv: &[&str]| sudo.iter().cloned().chain(argv.iter().map(|arg| arg.to_string())).collect::<Vec<String>>();
        let mut steps = Vec::new();
        let mut keep = None;
        if let Some((id, certificate)) = primary {
            let target = self.file_for(id).ok_or_else(|| format!("`{id}` is not a node id"))?;
            if one_certificate(certificate.as_bytes())? != certificate {
                return Err("the certificate to install is not the checked one".to_string());
            }
            if std::fs::read(&target).ok().as_deref() != Some(certificate.as_bytes()) {
                steps.push(run(&["install", "-m", "0644", &staged.display().to_string(), &target.display().to_string()]));
            }
            keep = Some(target);
        }
        for stale in self.primary_files() {
            if Some(&stale) != keep.as_ref() {
                steps.push(run(&["rm", "-f", &stale.display().to_string()]));
            }
        }
        if !steps.is_empty() {
            let update: Vec<&str> = self.update.iter().map(String::as_str).collect();
            steps.push(run(&update));
        }
        Ok(steps)
    }
}

/// The one certificate a pinned CA file may hold before it becomes a root of the system store:
/// exactly one PEM block, labelled CERTIFICATE, nothing before or after it, whose body is one
/// well-formed X.509 certificate (a DER SEQUENCE of the signed part, the algorithm and the
/// signature). Several certificates, a private key or trailing bytes are refused. Returns the
/// block as it goes in the store, ending in one newline.
pub fn one_certificate(text: &[u8]) -> Result<String, String> {
    let refused = || "the pinned CA is not exactly one PEM certificate".to_string();
    let block = std::str::from_utf8(text).map_err(|_| refused())?.trim();
    let lines: Vec<&str> = block.lines().map(str::trim).collect();
    if block.matches("-----BEGIN ").count() != 1
        || block.matches("-----END ").count() != 1
        || lines.len() < 3
        || lines.first() != Some(&"-----BEGIN CERTIFICATE-----")
        || lines.last() != Some(&"-----END CERTIFICATE-----")
    {
        return Err(refused());
    }
    let body: String = lines[1..lines.len() - 1].concat();
    let der = base64::engine::general_purpose::STANDARD.decode(body).map_err(|_| refused())?;
    match der_only(&der, 0x30).and_then(der_all).map_err(|_| refused())?.as_slice() {
        [(0x30, _), (0x30, _), (0x03, _)] => Ok(lines.join("\n") + "\n"),
        _ => Err(refused()),
    }
}

/// Writes the checked `certificate` to a new private folder in the temporary directory, readable
/// (0644) for `install`; the folder is new (never one that already exists), so nobody else's file
/// is copied. The caller removes the folder.
pub(crate) fn stage(certificate: &str) -> Result<(PathBuf, PathBuf), String> {
    static STAGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let serial = STAGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let folder = std::env::temp_dir().join(format!("ragon-trust-ca-{}-{serial}", std::process::id()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let file = folder.join("ca.crt");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    let written = options.open(&file).and_then(|mut handle| {
        std::io::Write::write_all(&mut handle, certificate.as_bytes())?;
        // 0644 whatever the umask: `install -m 0644` reads it, the store's other readers read the copy.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            handle.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        }
        Ok(())
    });
    if let Err(error) = written {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(format!("{}: {error}", file.display()));
    }
    Ok((folder, file))
}

/// This Linux's system store; None off Linux or without update-ca-certificates/update-ca-trust.
pub fn system_store() -> Option<SystemStore> {
    (os_name() == "linux").then(linux_tool).flatten().and_then(|tool| SystemStore::for_tool(Path::new("/"), tool))
}

/// The one line printed after a primary's CA is newly pinned (first contact, or again after the
/// node was set up again) when `store` does not hold exactly that CA: an unmodified Codex trusts
/// the primary only once `ragon node remote trust-ca` has run, and an older primary's CA still in
/// the store is stale until then. None when the store already holds it, or the pin is unusable.
pub fn trust_ca_hint(store: &SystemStore, primary_id: &str, pem: &Path) -> Option<String> {
    let certificate = one_certificate(&crate::auth::pin::read_file(pem).ok()??).ok()?;
    let steps = store.plan(Some((primary_id, &certificate)), Path::new("-"), &[]).ok()?;
    if steps.is_empty() {
        return None;
    }
    Some(if store.primary_files().is_empty() {
        "ℹ️  So an unmodified Codex trusts this primary, run: ragon node remote trust-ca (asks for sudo)".to_string()
    } else {
        "ℹ️  The system store holds an older primary's CA; to replace it, run: ragon node remote trust-ca (asks for sudo)".to_string()
    })
}

/// What `ragon uninstall` shows and does about the primaries' CAs in `store`: the plan line, and
/// the literal commands that take them out by hand (the `ragon` binary is gone after the run, so
/// the hint never names it). None when the store holds no primary's CA.
pub fn untrust_lines(store: &SystemStore) -> Option<(String, String)> {
    let steps = store.plan(None, Path::new("-"), &["sudo".to_string()]).ok()?;
    if steps.is_empty() {
        return None;
    }
    let commands = steps.iter().map(|step| step.join(" ")).collect::<Vec<String>>().join(" && ");
    Some((format!("the primary's CA in the system store, {} (sudo asks for your password)", store.dir.display()), commands))
}

/// A node id as `node_identity.py` makes it: a UUID, lowercase hex in its 8-4-4-4-12 groups.
fn is_node_id(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12])
        && groups.iter().all(|group| group.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)))
}

/// The primary this client signed in to (`primary.json`) and the CA it confirmed
/// (`<ragon home>/authorities/<sha256>.pem`); None before either exists.
pub fn pinned_primary(ragon_home: &Path) -> Option<(String, PathBuf)> {
    let bound = crate::auth::store::primary(ragon_home).ok()??;
    let pem = ragon_home.join("authorities").join(format!("{}.pem", bound.authority_sha256));
    let bytes = crate::auth::pin::read_file(&pem).ok()??;
    (crate::auth::pin::fingerprint(std::str::from_utf8(&bytes).ok()?) == bound.authority_sha256).then_some((bound.primary_id, pem))
}

/// `ragon uninstall`'s step on Linux: every primary's CA out of the system store (A11). Nothing to
/// do on a Linux with no store tool, or when no primary's CA is there.
pub fn untrust_primary_cas() -> Result<(), String> {
    if os_name() != "linux" || linux_tool().is_none() {
        return Ok(());
    }
    trust_ca(true).map(|(_, lines)| lines.iter().for_each(|line| println!("{line}")))
}

/// `ragon node remote trust-ca`'s exit code when no primary's CA is pinned yet: nothing was done,
/// and the installer shows it as a step still to take, not as done.
pub const NOTHING_PINNED: i32 = 3;

/// `ragon node remote trust-ca [--remove]`: puts the primary's pinned CA in the system store,
/// replacing an older one, or with `--remove` takes every primary's CA out (the installer's and
/// the uninstaller's step, A11). macOS and Windows keep it in the user's store instead. Returns the
/// exit code (0, or `NOTHING_PINNED`) and the lines to print.
fn trust_ca(remove: bool) -> Result<(i32, Vec<String>), String> {
    if os_name() != "linux" {
        return trust_user_store(remove);
    }
    let store = system_store().ok_or("this Linux has neither update-ca-certificates nor update-ca-trust")?;
    // The pin is looked up under the active account's primary id; a pin taken through a secondary
    // node (its own id) is not the primary's and is not installed (review L2).
    let primary = if remove {
        None
    } else {
        match crate::auth::local::ragon_home().as_deref().and_then(pinned_primary) {
            Some(primary) => Some(primary),
            None => {
                let line = "No CA is pinned for the primary you signed in to yet: `ragon login` pins it, then run this again.";
                return Ok((NOTHING_PINNED, vec![line.to_string()]));
            }
        }
    };
    let certificate = match &primary {
        Some((_, pem)) => Some(one_certificate(&std::fs::read(pem).map_err(|error| format!("{}: {error}", pem.display()))?)?),
        None => None,
    };
    let checked = primary.as_ref().zip(certificate.as_deref()).map(|((id, _), certificate)| (id.as_str(), certificate));
    let staged = match checked {
        Some((_, certificate)) => Some(stage(certificate)?),
        None => None,
    };
    let result = (|| -> Result<bool, String> {
        let steps = store.plan(checked, staged.as_ref().map_or(Path::new("-"), |(_, file)| file.as_path()), &sudo_prefix())?;
        if !steps.is_empty() {
            run_steps("Updating the system trust store", &steps)?;
        }
        Ok(steps.is_empty())
    })();
    if let Some((folder, _)) = &staged {
        let _ = std::fs::remove_dir_all(folder);
    }
    let unchanged = result?;
    let done = match &primary {
        Some((id, _)) if unchanged => format!("The CA of the primary {id} is already in the system store."),
        Some((id, _)) => format!("✅ The CA of the primary {id} is in the system store."),
        None if unchanged => "No primary's CA is in the system store.".to_string(),
        None => "✅ The primaries' CAs are out of the system store.".to_string(),
    };
    Ok((0, vec![done]))
}

/// Windows and macOS: the primary's pinned CA in the current user's own store, read back after the
/// import (RS8). `--remove` leaves the store alone: taking a root out of a user store is the
/// user's own step in the system's tool, and nothing here guesses at it.
fn trust_user_store(remove: bool) -> Result<(i32, Vec<String>), String> {
    let home = crate::auth::local::ragon_home().ok_or("no home folder")?;
    let user_home = ragon_node_locator::home_dir().ok_or("no home folder")?;
    let primary = pinned_primary(&home).map(|(id, _)| id);
    trust_user_store_for(std::env::consts::OS, remove, &home, &user_home, primary.as_deref(), &mut crate::remote_attach::run_command)
}

/// [`trust_user_store`] with the system, the homes, the signed-in primary and the certificate tool
/// given, so the Windows and macOS rules run in the Linux suite.
fn trust_user_store_for(
    os: &str,
    remove: bool,
    ragon_home: &Path,
    user_home: &Path,
    primary: Option<&str>,
    run: &mut dyn FnMut(&[String]) -> crate::remote_attach::CommandResult,
) -> Result<(i32, Vec<String>), String> {
    use crate::remote_attach::{Host, ensure_user_store_trust, load_pin};
    if remove {
        let store = match Host::parse(os).map_err(|why| why.to_string())? {
            Host::MacOs => "Keychain Access in the login keychain",
            Host::Windows => "certmgr.msc in Current User > Trusted Root Certification Authorities",
            Host::Linux => return Err("Use the system trust store on Linux.".into()),
        };
        return Ok((1, vec![format!("Manual removal required. In {store}, verify the primary CA fingerprint and remove that certificate.")]));
    }
    let Some(id) = primary else {
        return Ok((NOTHING_PINNED, vec!["No CA is pinned for the primary you signed in to yet: `ragon login` pins it, then run this again.".to_string()]));
    };
    let host = Host::parse(os).map_err(|refusal| refusal.to_string())?;
    let pin = load_pin(host, ragon_home, id).map_err(|refusal| refusal.to_string())?;
    let added = ensure_user_store_trust(os, user_home, &pin, run).map_err(|refusal| refusal.to_string())?;
    Ok((0, vec![if added { format!("The CA of the primary {id} was added to your trust store.") } else { format!("The CA of the primary {id} is already in your trust store.") }]))
}

/// `ragon node remote attach-check <address>`: every check of an attach, then one dial that sends
/// the sign-in only after the node proved itself under the pinned CA.
async fn attach_check(address: &str) -> Result<String, crate::remote_attach::Refusal> {
    use crate::remote_attach::{Refusal, signed_plan, probe};
    let home = crate::auth::local::ragon_home().ok_or(Refusal::NoBearer)?;
    let (id, _) = pinned_primary(&home).ok_or(Refusal::NotPinned("the primary".to_string()))?;
    let (plan, bearer) = signed_plan(&home, &id, address).await?;
    probe(&plan, &bearer).await?;
    Ok(format!("✅ {} accepted a session connection for the primary {id}.", plan.target.host))
}

/// `sudo` unless this process is root.
fn sudo_prefix() -> Vec<String> {
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        return Vec::new();
    }
    vec!["sudo".to_string()]
}

/// The commands that put NetBird's checked client in place; its service is [`service_steps`]'s.
/// On Windows the checked `wintun.dll`, staged beside the binary, goes in first and the client
/// last: the client is what a later join finds ([`choose_client`]), so a step that fails leaves
/// nothing a retry would take for an installation, and the retry runs every step again (the
/// folder may already be there).
pub fn install_commands(os: &str, staged: &Path) -> Result<Vec<Vec<String>>, String> {
    let wintun = staged.with_file_name("wintun.dll");
    let staged = staged.display().to_string();
    let run = |argv: &[&str]| argv.iter().map(|arg| arg.to_string()).collect::<Vec<String>>();
    if os == "windows" {
        let target = windows_client_path()?;
        let cmd = ragon_safegit::programs::system("cmd.exe").display().to_string();
        // By the last separator, not `Path::parent`, so the plan is the same on every platform.
        let folder = target.rfind(['\\', '/']).map(|end| target[..end].to_string()).unwrap_or_default();
        return Ok(vec![
            run(&[&cmd, "/C", "if", "not", "exist", &folder, "mkdir", &folder]),
            wintun_command(&wintun, &target),
            run(&[&cmd, "/C", "copy", "/Y", &staged, &target]),
        ]);
    }
    Ok(vec![run(&["sudo", "install", "-m", "0755", &staged, "/usr/local/bin/netbird"])])
}

/// What the system's service manager says of NetBird's service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceState {
    Running,
    Stopped,
    Missing,
}

/// The NetBird client a join uses, and why it may be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Client {
    /// The client ragon installs, at its fixed path ([`installs_here`]): ragon repairs its wintun
    /// and installs and starts its service.
    Ours(String),
    /// The program NetBird's registered service runs, installed by someone else: used as it is.
    Registered(String),
    /// A client found on PATH where the service manager cannot be asked (macOS): used unprivileged
    /// only, its service must already run.
    OnPath(String),
}

impl Client {
    pub fn path(&self) -> &str {
        match self {
            Client::Ours(path) | Client::Registered(path) | Client::OnPath(path) => path,
        }
    }
}

/// What the service manager's record of NetBird's service says about its program (the Windows
/// service's ImagePath, the systemd unit's ExecStart). Three outcomes, never collapsed: a record
/// that cannot be read or resolved is not "no service".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Registered {
    /// No NetBird service is registered.
    #[default]
    Absent,
    /// The registered service runs this program, and the file is there.
    Program(String),
    /// A service is registered (or its record could not be read), but which program it runs is
    /// not known: an unreadable record, an unsupported value type, a variable that does not
    /// expand, a relative path, a program that is not there. A join changes nothing then.
    Unresolved(String),
}

/// What a join finds on this system, gathered by [`ClientFacts::here`] and decided by
/// [`choose_client`]. Each path is set only when the file is there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientFacts {
    /// The fixed path a join installs to.
    pub fixed: Option<String>,
    /// NetBird's registered service, as its record says.
    pub registered: Registered,
    /// Whether this system's service manager was asked (Windows, Linux).
    pub resolves_services: bool,
    pub on_path: Option<String>,
    pub elevated: bool,
}

/// The client a join uses, or `None` when it must install its own. The daemon is what matters (its
/// wintun, its service), so a registered service's program wins over anything on PATH; a PATH
/// client is never chosen where the service manager can be asked, and never run with privileges.
pub fn choose_client(os: &str, facts: &ClientFacts) -> Result<Option<Client>, String> {
    let same = |a: &str, b: &str| if os == "windows" { a.eq_ignore_ascii_case(b) } else { a == b };
    match &facts.registered {
        Registered::Program(registered) => {
            return Ok(Some(match &facts.fixed {
                Some(fixed) if same(registered, fixed) => Client::Ours(fixed.clone()),
                _ => Client::Registered(registered.clone()),
            }));
        }
        // Ragon's own client may be placed too, but whether the registered daemon is it cannot be
        // told: repairing or starting anything could touch another install's service.
        Registered::Unresolved(why) => {
            return Err(format!(
                "NetBird's service ({}) is registered, but which program it runs is not clear: {why}. Ragon repairs and starts nothing it cannot identify: repair or remove that service, then join again.",
                service_name(os)
            ))
        }
        Registered::Absent => {}
    }
    if let Some(fixed) = &facts.fixed {
        return Ok(Some(Client::Ours(fixed.clone())));
    }
    match &facts.on_path {
        Some(path) if !facts.resolves_services && facts.elevated => Err(format!(
            "{path} was found on PATH, and ragon does not run a client it did not install with privileges: join again without sudo"
        )),
        Some(path) if !facts.resolves_services => Ok(Some(Client::OnPath(path.clone()))),
        _ => Ok(None),
    }
}

/// Whether the registration read again (`now`, just before a service step) still identifies the
/// client the join chose earlier. The download and the wintun repair take time, and a service
/// registered, replaced or left unclear meanwhile must not be installed, started or repaired on
/// the strength of the old reading: any other answer stops the join with what changed.
pub fn reconfirm_client(os: &str, chosen: &Client, now: &ClientFacts) -> Result<(), String> {
    match choose_client(os, now)? {
        Some(current) if current == *chosen => Ok(()),
        Some(current) => Err(format!(
            "NetBird's service registration changed during the join (the join chose {}, the service manager now points to {}): Ragon starts nothing it did not identify; join again",
            chosen.path(),
            current.path()
        )),
        None => Err(format!("NetBird's client {} is no longer registered or present: join again", chosen.path())),
    }
}

/// Whether the registration and the service manager's state, read one after the other, describe
/// the same service, so a service step acts on a service whose program was identified. Where the
/// service manager is asked (Windows, Linux): no record goes with no service (an install), a record
/// with a program goes with a running or stopped service; no record with a service (one registered
/// meanwhile, or one whose record was not seen) and a record without a service (one being removed)
/// are refused, and so is a record that changed between the first read and `after`, the one read
/// after the state. Elsewhere (macOS) there is no record to compare.
pub fn service_pair(before: &ClientFacts, state: ServiceState, after: &Registered) -> Result<(), String> {
    if !before.resolves_services {
        return Ok(());
    }
    if *after != before.registered {
        return Err("NetBird's service registration changed while its state was read: Ragon starts nothing it did not identify; join again".to_string());
    }
    match (&before.registered, state) {
        (Registered::Absent, ServiceState::Missing) | (Registered::Program(_), ServiceState::Running | ServiceState::Stopped) => Ok(()),
        (Registered::Absent, _) => Err(
            "the service manager has a NetBird service, but no registration names its program: Ragon starts nothing it did not identify; join again".to_string(),
        ),
        (Registered::Program(program), _) => Err(format!(
            "the service manager has no NetBird service, yet one is registered for {program}: it may be being removed; join again in a moment"
        )),
        (Registered::Unresolved(why), _) => Err(format!("NetBird's service registration is not clear: {why}")),
    }
}

/// The architecture whose wintun a join must put beside `client`, only for the client ragon
/// installs; another install's DLL is its own, and a service may have it loaded.
pub fn wintun_repair(os: &str, client: &Client) -> Result<Option<&'static str>, String> {
    match client {
        Client::Ours(path) if os == "windows" => wintun_needed(Path::new(path)),
        _ => Ok(None),
    }
}

/// The steps that leave NetBird's service installed and running. Every join runs them, so a join
/// that stopped after placing the client finishes the service on its retry. They run with
/// privileges, so only for [`Client::Ours`]; any other client's service must already run.
/// `new_roots`: this join put a CA in the system store. A running service read the store once, when it
/// started, and refuses the node until it starts again.
pub fn service_steps(os: &str, client: &Client, state: ServiceState, new_roots: bool) -> Result<Vec<Vec<String>>, String> {
    if state == ServiceState::Running && !(new_roots && matches!(client, Client::Ours(_))) {
        return Ok(Vec::new());
    }
    let Client::Ours(netbird) = client else {
        return Err(format!(
            "NetBird's service is not running. {} is not the client ragon installs, so ragon does not start it with privileges: start NetBird's service, then join again.",
            client.path()
        ));
    };
    let prefix = if os == "windows" { Vec::new() } else { sudo_prefix() };
    let step = |verb: &str| prefix.iter().cloned().chain([netbird.to_string(), "service".to_string(), verb.to_string()]).collect::<Vec<String>>();
    Ok(match state {
        ServiceState::Running => vec![step("stop"), step("start")],
        ServiceState::Stopped => vec![step("start")],
        _ => vec![step("install"), step("start")],
    })
}

/// Whether `netbird` is the path a join installs the client to (`install_commands`).
pub fn installs_here(os: &str, netbird: &str) -> bool {
    // A machine folder that cannot be read makes nothing ragon's.
    if os == "windows" { windows_client_path().is_ok_and(|ours| netbird.eq_ignore_ascii_case(&ours)) } else { netbird == "/usr/local/bin/netbird" }
}

/// NetBird's service name: `Netbird` on Windows, `netbird` elsewhere (client/cmd/service.go of
/// the pinned 0.80.0).
pub fn service_name(os: &str) -> &'static str {
    if os == "windows" { "Netbird" } else { "netbird" }
}

/// The program of a command line as Windows stores it (an ImagePath, a systemd ExecStart): the
/// first argument, quoted or not. Go's service installer quotes a path with spaces.
pub fn program_of(command_line: &str) -> Option<String> {
    let line = command_line.trim_start().trim_start_matches(['-', '@', '+', '!', ':']);
    let program = match line.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => line.split_whitespace().next()?,
    };
    (!program.is_empty()).then(|| program.to_string())
}

/// The program of a service's ImagePath as the registry holds it (`kind` is the value's type): a
/// REG_SZ is taken literally; a REG_EXPAND_SZ has its `%NAME%` variables expanded from `var`, which
/// must give the system's own values as the service manager sees them ([`system_variable`]), never
/// the joining process's environment. Anything else, a variable that does not expand or a path that
/// is not absolute, leaves the program unresolved.
pub fn registered_from_image_path(kind: &str, value: &str, var: impl Fn(&str) -> Option<String>) -> Registered {
    let line = match kind {
        "REG_SZ" => value.to_string(),
        "REG_EXPAND_SZ" => match expand_variables(value, var) {
            Ok(line) => line,
            Err(name) => return Registered::Unresolved(format!("its ImagePath {value:?} names %{name}%, which is not set")),
        },
        other => return Registered::Unresolved(format!("its ImagePath is of type {other}, not a string")),
    };
    match program_of(&line) {
        Some(program) if is_absolute_windows_path(&program) => Registered::Program(program),
        _ => Registered::Unresolved(format!("its ImagePath {value:?} names no absolute program")),
    }
}

/// `%NAME%` replaced by `var(NAME)`; `%%` is a literal percent sign. The name that is not set is the
/// error.
fn expand_variables(value: &str, var: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            return Err(after.to_string());
        };
        let name = &after[..end];
        if name.is_empty() {
            out.push('%');
        } else {
            out.push_str(&var(name).ok_or_else(|| name.to_string())?);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// A variable of a service's ImagePath as the service manager expands it, from the system's own
/// records and never from the joining process's environment (which a user can set to anything):
/// `SystemRoot` and `windir` are the installed system folder (`system_root`, HKLM\SOFTWARE\
/// Microsoft\Windows NT\CurrentVersion), `SystemDrive` its drive; any other name must be a system
/// variable (`environment`: HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Environment,
/// with `true` for a REG_EXPAND_SZ), whose own variables may only be those three. Anything else,
/// such as a user's variable or the temp folder, is not known, so the program stays unresolved.
pub fn system_variable(name: &str, system_root: Option<&str>, environment: &dyn Fn(&str) -> Option<(bool, String)>) -> Option<String> {
    let fixed = |name: &str| -> Option<String> {
        let root = system_root.filter(|root| is_absolute_windows_path(root))?;
        match name.to_ascii_lowercase().as_str() {
            "systemroot" | "windir" => Some(root.trim_end_matches('\\').to_string()),
            "systemdrive" => Some(root[..2].to_string()),
            _ => None,
        }
    };
    if let Some(value) = fixed(name) {
        return Some(value);
    }
    match environment(name)? {
        (false, value) => Some(value),
        (true, value) => expand_variables(&value, fixed).ok(),
    }
}

fn is_absolute_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')) || path.starts_with("\\\\")
}

/// The program of a systemd unit's first `ExecStart=`.
pub fn exec_start_from_unit(unit: &str) -> Option<String> {
    unit.lines().find_map(|line| line.trim().strip_prefix("ExecStart=").and_then(program_of))
}

/// The state the service manager reports as its number (SERVICE_STATUS_PROCESS.dwCurrentState),
/// never its localised label. A service starting, stopping or paused is an error: a join neither
/// starts it again nor treats it as running.
pub fn state_from_scm(code: u32) -> Result<ServiceState, String> {
    match code {
        1 => Ok(ServiceState::Stopped),
        4 => Ok(ServiceState::Running),
        2 | 3 | 5 | 6 => Err(format!("NetBird's service is starting or stopping (state {code}): join again in a moment")),
        7 => Err("NetBird's service is paused: continue or stop it, then join again".to_string()),
        other => Err(format!("NetBird's service reports an unknown state ({other})")),
    }
}

/// The state from `systemctl is-active`: its exit status and the word it prints (not localised),
/// which must agree. Exit 0 with `active` is running; exit 3 with `inactive` or `failed` is a
/// loaded unit that is stopped. Exit 4 is a unit the manager does not know: the join only asks
/// when a unit file names NetBird's program, so that is a file systemd has not loaded (no
/// `daemon-reload`), never a service it may start. Any other pair, a unit in transition, or a
/// systemctl killed by a signal (`None`) is an error, never Missing (which plans an install) and
/// never Stopped (which plans a start).
pub fn state_from_is_active(exit: Option<i32>, answer: &str) -> Result<ServiceState, String> {
    match (exit, answer.trim()) {
        (Some(0), "active") => Ok(ServiceState::Running),
        (Some(3), "inactive" | "failed") => Ok(ServiceState::Stopped),
        (_, word @ ("activating" | "deactivating" | "reloading" | "refreshing")) => Err(format!("NetBird's service is {word}: join again in a moment")),
        (Some(4), _) => Err(
            "systemd does not know netbird.service although its unit file is there: run `systemctl daemon-reload`, then join again".to_string(),
        ),
        (exit, word) => Err(format!(
            "systemctl is-active said {word:?} of NetBird's service with exit status {}: its state is not clear",
            exit.map_or_else(|| "none (killed)".to_string(), |code| code.to_string())
        )),
    }
}

/// The systemd unit files NetBird's installer may have written, most specific first.
const LINUX_UNIT_DIRS: [&str; 3] = ["/etc/systemd/system", "/lib/systemd/system", "/usr/lib/systemd/system"];

/// NetBird's registered service from the units in `unit_dirs` (Linux): the first unit file found
/// decides; one that cannot be read, or has no ExecStart, leaves it unresolved.
pub fn registered_in_units(unit_dirs: &[&Path]) -> Registered {
    for dir in unit_dirs {
        let file = dir.join("netbird.service");
        match std::fs::read_to_string(&file) {
            Ok(unit) => {
                return match exec_start_from_unit(&unit) {
                    Some(program) if program.starts_with('/') => Registered::Program(program),
                    _ => Registered::Unresolved(format!("{} names no absolute ExecStart program", file.display())),
                };
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Registered::Unresolved(format!("{}: {error}", file.display())),
        }
    }
    Registered::Absent
}

/// NetBird's registered service from the registry (Windows): the key's absence is no service; any
/// other failure to read it, or its ImagePath, is unresolved.
#[cfg(windows)]
fn registered_in_registry() -> Registered {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, RegType};
    let path = format!("SYSTEM\\CurrentControlSet\\Services\\{}", service_name("windows"));
    let key = match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(&path) {
        Ok(key) => key,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Registered::Absent,
        Err(error) => return Registered::Unresolved(format!("HKLM\\{path}: {error}")),
    };
    let value = match key.get_raw_value("ImagePath") {
        Ok(value) => value,
        Err(error) => return Registered::Unresolved(format!("HKLM\\{path}\\ImagePath: {error}")),
    };
    let kind = match value.vtype {
        RegType::REG_SZ => "REG_SZ",
        RegType::REG_EXPAND_SZ => "REG_EXPAND_SZ",
        _ => "neither REG_SZ nor REG_EXPAND_SZ",
    };
    let wide: Vec<u16> = value.bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
    let text = String::from_utf16_lossy(&wide);
    registered_from_image_path(kind, text.trim_end_matches('\0'), system_environment)
}

/// [`system_variable`] read from this system's registry.
#[cfg(windows)]
fn system_environment(name: &str) -> Option<String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, RegType};
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    let system_root: Option<String> =
        machine.open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion").ok().and_then(|key| key.get_value("SystemRoot").ok());
    let variables = machine.open_subkey("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment").ok();
    let environment = |name: &str| -> Option<(bool, String)> {
        let value = variables.as_ref()?.get_raw_value(name).ok()?;
        let expand = match value.vtype {
            RegType::REG_SZ => false,
            RegType::REG_EXPAND_SZ => true,
            _ => return None,
        };
        let wide: Vec<u16> = value.bytes.chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        Some((expand, String::from_utf16_lossy(&wide).trim_end_matches('\0').to_string()))
    };
    system_variable(name, system_root.as_deref(), &environment)
}

#[cfg(not(windows))]
fn registered_in_registry() -> Registered {
    Registered::Unresolved("the Windows registry is not on this system".to_string())
}

/// NetBird's service state from the service manager's own numbers (Windows). Only "the service
/// does not exist" (1060) is Missing; any other failure is an error.
#[cfg(windows)]
fn scm_state(name: &str) -> Result<ServiceState, String> {
    use windows_sys::Win32::Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, GetLastError};
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS,
        SERVICE_STATUS_PROCESS,
    };
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: plain Win32 calls with owned, NUL-terminated buffers; every handle opened is closed.
    unsafe {
        let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if manager == 0 {
            return Err(format!("the service manager cannot be opened (error {})", GetLastError()));
        }
        let service = OpenServiceW(manager, wide.as_ptr(), SERVICE_QUERY_STATUS);
        if service == 0 {
            let error = GetLastError();
            CloseServiceHandle(manager);
            return if error == ERROR_SERVICE_DOES_NOT_EXIST {
                Ok(ServiceState::Missing)
            } else {
                Err(format!("NetBird's service cannot be opened (error {error})"))
            };
        }
        let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed = 0u32;
        let ok = QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut SERVICE_STATUS_PROCESS as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        let error = GetLastError();
        CloseServiceHandle(service);
        CloseServiceHandle(manager);
        if ok == 0 {
            return Err(format!("NetBird's service state cannot be read (error {error})"));
        }
        state_from_scm(status.dwCurrentState)
    }
}

#[cfg(not(windows))]
fn scm_state(_name: &str) -> Result<ServiceState, String> {
    Err("the Windows service manager is not on this system".to_string())
}

impl ClientFacts {
    /// This system's facts: the service manager's record (the registry, the unit files), never a
    /// NetBird client.
    pub fn here(os: &str) -> Result<ClientFacts, String> {
        let name = if os == "windows" { "netbird.exe" } else { "netbird" };
        let on_path = ragon_safegit::programs::find_in(name, std::env::var_os("PATH").as_deref());
        let fixed = if os == "windows" { windows_client_path()? } else { "/usr/local/bin/netbird".to_string() };
        let registered = match os {
            "windows" => registered_in_registry(),
            "linux" => registered_in_units(&LINUX_UNIT_DIRS.map(Path::new)),
            _ => Registered::Absent,
        };
        Ok(ClientFacts::gather(os, registered, fixed, on_path.map(|path| path.display().to_string()), elevated()))
    }

    /// The facts from what was read: a registered program that is not there is unresolved, never
    /// "no service"; the fixed and PATH clients count only when their files are there.
    pub fn gather(os: &str, registered: Registered, fixed: String, on_path: Option<String>, elevated: bool) -> ClientFacts {
        let registered = match registered {
            Registered::Program(program) if !Path::new(&program).is_file() => Registered::Unresolved(format!("{program}, the program it runs, is not there")),
            other => other,
        };
        ClientFacts {
            fixed: Path::new(&fixed).is_file().then_some(fixed),
            registered,
            resolves_services: os == "windows" || os == "linux",
            on_path,
            elevated,
        }
    }
}

fn elevated() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// NetBird's service state, from the service manager where there is one; elsewhere (macOS) from the
/// client's own `service status`, which [`choose_client`] allows only unprivileged. A state that
/// cannot be read is an error, never Missing: Missing plans an install.
fn service_state(os: &str, client: &Client, facts: &ClientFacts) -> Result<ServiceState, String> {
    match os {
        "windows" => scm_state(service_name(os)),
        "linux" => match &facts.registered {
            Registered::Absent => Ok(ServiceState::Missing),
            Registered::Unresolved(why) => Err(why.clone()),
            Registered::Program(_) => {
                let systemctl = ["/usr/bin/systemctl", "/bin/systemctl"].into_iter().find(|path| Path::new(path).is_file()).unwrap_or("/usr/bin/systemctl");
                systemd_state(Path::new(systemctl), service_name(os))
            }
        },
        _ => client_service_state(client.path()),
    }
}

/// `systemctl is-active <unit>`, its exit status with its answer: a systemctl that cannot run is an
/// error.
fn systemd_state(systemctl: &Path, unit: &str) -> Result<ServiceState, String> {
    let out = Command::new(systemctl).args(["is-active", unit]).output().map_err(|error| format!("{}: {error}", systemctl.display()))?;
    state_from_is_active(out.status.code(), &String::from_utf8_lossy(&out.stdout))
}

/// `netbird service status` of the client itself (macOS, unprivileged). Only the service
/// library's "not installed" is Missing; a client that cannot run, or any other failure, is an
/// error.
fn client_service_state(netbird: &str) -> Result<ServiceState, String> {
    let out = Command::new(netbird).args(["service", "status"]).output().map_err(|error| format!("{netbird}: {error}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(if text.contains("Running") { ServiceState::Running } else { ServiceState::Stopped })
    } else if text.to_lowercase().contains("not installed") {
        Ok(ServiceState::Missing)
    } else {
        Err(format!("`{netbird} service status` failed ({}): {}", out.status, text.trim()))
    }
}

/// The architecture a Windows executable was built for, from its PE header, as NetBird's archives
/// name it. `None` for anything else.
pub fn pe_arch(head: &[u8]) -> Option<&'static str> {
    if head.get(..2)? != b"MZ" {
        return None;
    }
    let at = u32::from_le_bytes(head.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if head.get(at..at.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    match u16::from_le_bytes(head.get(at + 4..at + 6)?.try_into().ok()?) {
        0x8664 => Some("amd64"),
        0xaa64 => Some("arm64"),
        _ => None,
    }
}

/// [`pe_arch`] of an installed client, from the start of its file.
fn client_arch(client: &Path) -> Option<&'static str> {
    let mut head = Vec::new();
    std::fs::File::open(client).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    pe_arch(&head)
}

/// The command that puts a checked `wintun.dll` beside a Windows client.
pub fn wintun_command(staged: &Path, client: &str) -> Vec<String> {
    let folder = client.rfind(['\\', '/']).map_or(0, |end| end + 1);
    let target = format!("{}wintun.dll", &client[..folder]);
    let cmd = ragon_safegit::programs::system("cmd.exe").display().to_string();
    [&cmd, "/C", "copy", "/Y"].iter().map(|arg| arg.to_string()).chain([staged.display().to_string(), target]).collect()
}

/// The architecture whose wintun a Windows client needs beside it, or `None` when the DLL there
/// is already the pinned one for the client's architecture (the loader looks beside the client
/// first). A client a 0.9.x join installed has none (NetBird's archive leaves it out); a join that
/// stopped part way may have left a truncated one; another architecture's does not load.
fn wintun_needed(client: &Path) -> Result<Option<&'static str>, String> {
    let arch = client_arch(client).ok_or(format!("{} is not a Windows client for amd64 or arm64", client.display()))?;
    let beside = std::fs::read(client.with_file_name("wintun.dll")).unwrap_or_default();
    Ok((!wintun_fits(&beside, arch)).then_some(arch))
}

/// Downloads a pinned file and checks its SHA-256 before anything uses it.
async fn download_checked(client: &reqwest::Client, url: &str, sha: &str, what: &str) -> Result<Vec<u8>, String> {
    let data = client
        .get(url)
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|error| format!("could not download {what}: {error}"))?
        .bytes()
        .await
        .map_err(|error| error.to_string())?;
    let digest = hex(&Sha256::digest(&data));
    if digest != sha {
        return Err(format!("{url} has SHA-256 {digest}, not the pinned {sha}; nothing was installed"));
    }
    Ok(data.to_vec())
}

/// Fetches wintun, checks it and stages the DLL for `arch` (the client's, which on Windows on Arm
/// may differ from this program's) in `folder`.
async fn stage_wintun(client: &reqwest::Client, folder: &Path, arch: &str) -> Result<PathBuf, String> {
    let member = wintun_member(arch).ok_or(format!("wintun is not pinned for {arch}"))?;
    println!("⬇️  wintun 0.14.1 from {WINTUN_URL}");
    let data = download_checked(client, WINTUN_URL, WINTUN_SHA256, "wintun").await?;
    let dll = file_from_zip(&data, &member).filter(|dll| wintun_fits(dll, arch)).ok_or(format!("{WINTUN_URL} holds no pinned {member}"))?;
    let staged = folder.join("wintun.dll");
    std::fs::write(&staged, dll).map_err(|error| error.to_string())?;
    Ok(staged)
}

/// Where a join installs ragon's client on Windows, and so what counts as ragon's own: under the
/// machine's Program Files folder as the registry records it (`ProgramFilesDir`, the 64-bit view,
/// as destination.rs finds NetBird), never the joining process's `ProgramFiles` variable, which a
/// user can point anywhere. A folder that cannot be read is an error: nothing is taken for ragon's.
fn windows_client_path() -> Result<String, String> {
    #[cfg(windows)]
    {
        Ok(client_path_under(&machine_program_files()?))
    }
    #[cfg(not(windows))]
    {
        // Plans made on another system (the tests) use Windows' default folder.
        Ok(client_path_under("C:\\Program Files"))
    }
}

/// Ragon's client under a Program Files folder.
pub fn client_path_under(program_files: &str) -> String {
    format!("{}\\Ragon\\NetBird\\netbird.exe", program_files.trim_end_matches('\\'))
}

/// The machine's Program Files folder: HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion
/// `ProgramFilesDir` in the 64-bit view.
#[cfg(windows)]
fn machine_program_files() -> Result<String, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let path = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY).map_err(|error| format!("HKLM\\{path}: {error}"))?;
    let folder: String = key.get_value("ProgramFilesDir").map_err(|error| format!("HKLM\\{path}\\ProgramFilesDir: {error}"))?;
    if is_absolute_windows_path(&folder) {
        Ok(folder)
    } else {
        Err(format!("HKLM\\{path}\\ProgramFilesDir is {folder:?}, not an absolute folder"))
    }
}

/// The `netbird up` that joins the overlay. No sudo: the daemon's socket is open to local users.
/// The one-time key is read from a file only this user can read, never given on the command line,
/// where any process listing would show it.
pub fn up_command(netbird: &str, bundle: &Bundle, key_file: &Path) -> Vec<String> {
    vec![
        netbird.to_string(),
        "up".to_string(),
        "--management-url".to_string(),
        bundle.management_url.clone(),
        "--setup-key-file".to_string(),
        key_file.display().to_string(),
    ]
}

/// Writes the one-time key where only this user can read it (0600 on Unix).
pub fn write_key_file(folder: &Path, key: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    let path = folder.join("remote-setup-key");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path).map_err(|error| error.to_string())?;
    std::io::Write::write_all(&mut file, format!("{key}\n").as_bytes()).map_err(|error| error.to_string())?;
    Ok(path)
}

fn linux_tool() -> Option<&'static str> {
    ["update-ca-certificates", "update-ca-trust"].into_iter().find(|tool| {
        ["/usr/sbin", "/usr/bin", "/sbin", "/bin"].iter().any(|dir| Path::new(dir).join(tool).is_file())
    })
}

/// Runs each command with the terminal (sudo asks there), printing it first.
fn run_steps(purpose: &str, steps: &[Vec<String>]) -> Result<(), String> {
    println!("{purpose}:");
    for step in steps {
        println!("   {}", step.join(" "));
    }
    for step in steps {
        let status = ragon_safegit::programs::given(&step[0]).and_then(|mut command| command.args(&step[1..]).status()).map_err(|error| format!("{}: {error}", step[0]))?;
        if !status.success() {
            return Err(format!("`{}` failed ({status})", step.join(" ")));
        }
    }
    Ok(())
}

/// Puts the node's remote-access CA in the system store as that id's one entry: the entry this
/// client installed before (`staged` is the copy of it) is replaced, never joined by a second.
/// `stage` writes the bundle's CA to `ca` first (the client's own join; setup's CA is already there).
fn install_ca_entry(os: &str, ca: &Path, bundle: &Bundle, stage: bool) -> Result<(), String> {
    install_ca_entry_with(os, ca, bundle, stage, &mut |purpose, steps| run_steps(purpose, steps))
}

/// `install_ca_entry` with the step runner injected. The staged copy is the record of which CA this
/// client installed, so the bundle's CA goes to a temporary file next to it, the steps run against
/// that file, and it replaces the staged copy only when they succeed: after a failed step the old
/// copy still says what the store holds, and a retry installs again.
fn install_ca_entry_with(os: &str, ca: &Path, bundle: &Bundle, stage: bool, run: &mut dyn FnMut(&str, &[Vec<String>]) -> Result<(), String>) -> Result<(), String> {
    let old = std::fs::read_to_string(ca).ok().filter(|_| stage);
    let mut pending = None;
    if stage {
        let mut name = ca.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".new");
        let temp = ca.with_file_name(name);
        std::fs::write(&temp, format!("{}\n", bundle.ca.trim_end())).map_err(|error| error.to_string())?;
        pending = Some(temp);
    }
    let source = pending.as_deref().unwrap_or(ca);
    let result = std::fs::read_to_string(source).map_err(|error| error.to_string()).and_then(|new| {
        let steps = ca_entry::install_steps(os, source, &bundle.node, linux_tool(), old.as_deref(), new.trim_end())?;
        run("🔐 The node's CA goes into this system's trust store as its one entry (name-constrained to the box and the overlay)", &steps)
            .map_err(|error| format!("{error}; the pin was not stored. As an administrator run:\n{}", ca_entry::printable(&steps)))
    });
    match (result, pending) {
        (Ok(()), Some(temp)) => std::fs::rename(&temp, ca).map_err(|error| error.to_string()),
        (Err(error), Some(temp)) => {
            let _ = std::fs::remove_file(&temp);
            Err(error)
        }
        (result, None) => result,
    }
}

/// `ragon node remote reset-pin [--node <id>]`: the shown root step takes the id's remote-access CA
/// out of the system store, and only when it reports success are the id's pins forgotten (F3).
/// `run` runs the steps; a failure prints the administrator commands and keeps the pin.
fn reset_pin_with(home: &Path, id: &str, os: &str, tool: Option<&str>, run: &mut dyn FnMut(&[Vec<String>]) -> Result<(), String>) -> Result<Vec<String>, String> {
    if !is_node_id(id) {
        return Err(format!("`{id}` is not a node id"));
    }
    let _lock = crate::node::node_file_lock(home).map_err(|error| error.to_string())?;
    let staged = ca_entry::staged_file(&home.join("remote"), id);
    let old = std::fs::read_to_string(&staged).ok();
    // On Linux the entry is one named file; with none (or no trust tool at all, so nothing could
    // have installed it) there is no root step to ask for, and the steps are not even built.
    let steps = if os == "linux" && !tool.and_then(|tool| SystemStore::for_tool(Path::new("/"), tool)).is_some_and(|store| store.dir.join(format!("{}.crt", ca_entry::entry_name(id))).exists()) {
        Vec::new()
    } else {
        ca_entry::remove_steps(os, id, tool, old.as_deref())?
    };
    if !steps.is_empty() {
        run(&steps).map_err(|error| format!("{error}; the pin of {id} was kept. As an administrator run:\n{}\nthen run this again.", ca_entry::printable(&steps)))?;
    }
    let removed = crate::auth::pin::reset(home, id);
    let _ = std::fs::remove_file(&staged);
    Ok(vec![if removed {
        format!("✅ Forgot the pins of {id} and removed its CA entry {} from the system store.", ca_entry::entry_name(id))
    } else {
        format!("No pin of {id} was held; its CA entry {} is not in the system store.", ca_entry::entry_name(id))
    }])
}

// -- the command --------------------------------------------------------------------------------------

/// What `ragon node remote …` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Watch(std::net::SocketAddr),
    Join { code: String, node: Option<String> },
    /// `join --code` with only the eight digits an older node shows.
    ShortCode,
    BundleFile(PathBuf),
    TrustCa { remove: bool },
    /// `reset-pin [--node <id>]`: forget a node id's pins and its CA entry in the system store.
    ResetPin { node: Option<String> },
    /// `attach-check <address>`: the RS8 checks and one session dial under the pin.
    AttachCheck { address: String },
    /// `place [--address <wss://host:port/>]`: where the account's next session goes (S22).
    Place(crate::remote_place::Place),
    Usage,
    Primary(primary::Command),
}

impl Request {
    pub fn from_args(args: &[String]) -> Request {
        let mut code = None;
        let mut short = false;
        let mut node = None;
        let mut rest = args.iter();
        match rest.next().map(String::as_str) {
            Some("watch") => {
                return match rest.as_slice() {
                    [flag, address] if flag == "--listen" => address.parse::<std::net::SocketAddr>().ok()
                        .filter(|addr| addr.ip().is_loopback()).map(Request::Watch).unwrap_or(Request::Usage),
                    _ => Request::Usage,
                };
            }
            Some("join") => {
                if let [flag, file] = rest.as_slice() {
                    if flag == "--bundle-file" && !file.is_empty() { return Request::BundleFile(PathBuf::from(file)); }
                }
            }
            Some("attach-check") => {
                return match rest.as_slice() {
                    [address] if !address.starts_with('-') => Request::AttachCheck { address: address.clone() },
                    _ => Request::Usage,
                };
            }
            Some("place") => {
                return crate::remote_place::Place::from_args(rest.as_slice()).map(Request::Place).unwrap_or(Request::Usage);
            }
            Some("reset-pin") => {
                return match rest.as_slice() {
                    [] => Request::ResetPin { node: None },
                    [flag, id] if flag == "--node" && !id.is_empty() && !id.starts_with('-') => Request::ResetPin { node: Some(id.clone()) },
                    _ => Request::Usage,
                };
            }
            Some("trust-ca") => {
                return match rest.as_slice() {
                    [] => Request::TrustCa { remove: false },
                    [flag] if flag == "--remove" => Request::TrustCa { remove: true },
                    _ => Request::Usage,
                };
            }
            _ => return primary::Command::parse(args).map(Request::Primary).unwrap_or(Request::Usage),
        }
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "--code" => {
                    let value = rest.next().map(String::as_str).unwrap_or_default();
                    code = enrol_server::parse_pairing_code(value);
                    short = enrol_server::is_short_pairing_code(value);
                }
                "--node" => node = rest.next().cloned(),
                other => match other.strip_prefix("--code=") {
                    Some(value) => {
                        code = enrol_server::parse_pairing_code(value);
                        short = enrol_server::is_short_pairing_code(value);
                    }
                    None => return Request::Usage,
                },
            }
        }
        match code {
            Some(code) => Request::Join { code, node },
            None if short => Request::ShortCode,
            None => Request::Usage,
        }
    }
}

/// Picks the node to enrol with among those that answered a browse.
pub fn choose(adverts: &[Advert], named: Option<&str>, remembered: Option<&Node>) -> Result<Advert, String> {
    if adverts.is_empty() {
        return Err("No Ragon node answered on this network. Enrolment is done on the node's LAN: \
                    connect to it and run this again."
            .to_string());
    }
    if let Some(name) = named {
        return crate::node::the_one(adverts, name)?
            .cloned()
            .ok_or_else(|| format!("No node named {name} answered on this network."));
    }
    if let Some(remembered) = remembered.filter(|node| !node.node.is_empty())
        && let Some(advert) = adverts.iter().find(|advert| advert.node.node == remembered.node && !advert.behind)
    {
        return Ok(advert.clone());
    }
    // Remote access enters at the primary (FRONTDOOR R16): a node is taken only when named.
    let adverts = crate::node::primaries(adverts);
    if adverts.is_empty() {
        return Err("Only nodes of a cluster answered, not their primary. Start the primary and run this again, \
                    or name a node: ragon node remote join --code <pairing code> --node <name>"
            .to_string());
    }
    if let [only] = adverts.as_slice() {
        return Ok(only.clone());
    }
    let main: Vec<&Advert> = adverts.iter().filter(|advert| advert.main).collect();
    match main.as_slice() {
        [only] => Ok((*only).clone()),
        _ => Err("Several nodes answered; name one: ragon node remote join --code <pairing code> --node <name>".to_string()),
    }
}

/// M1 (c): a client whose system store still holds an older, wide remote-access CA for its node is told
/// the exact administrator step. Best effort: nothing here stops a command.
fn print_wide_ca_notice() {
    let Some(home) = ragon_node_locator::codex_home() else { return };
    let Some(record) = std::fs::read_to_string(home.join(ragon_node_locator::NODE_FILE)).ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()) else { return };
    let (Some(id), Some(remote)) = (record["node"].as_str(), record["remote"].as_str()) else { return };
    let Ok(held) = std::fs::read_to_string(ca_entry::staged_file(&home.join("remote"), id)) else { return };
    let domain = remote.split_once('.').map_or("", |(_, domain)| domain);
    if let Some(notice) = ca_entry::wide_ca_notice(os_name(), id, linux_tool(), &held, domain) {
        eprintln!("⚠️  {notice}");
    }
}

/// Runs `ragon node remote …` and returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let request = Request::from_args(args);
    if !matches!(request, Request::Join { .. } | Request::BundleFile(_) | Request::ShortCode | Request::Usage | Request::Watch(_) | Request::ResetPin { .. }) {
        print_wide_ca_notice();
    }
    match &request {
        Request::Watch(listen) => {
            use ragon_remote_node::watch;
            let listen = *listen;
            let result = tokio::task::spawn_blocking(move || {
                let os = os_name();
                watch::serve(listen, move || {
                    use ragon_remote_node::peer::Observed;
                    match ClientFacts::here(os).and_then(|facts| choose_client(os, &facts)) {
                        Ok(Some(client)) => watch::ask_client(Path::new(client.path())),
                        Ok(None) => Observed::NoClient("NetBird is not installed.".into()),
                        Err(reason) => Observed::NoClient(reason),
                    }
                })
            }).await;
            return match result {
                Ok(Ok(())) => 0,
                Ok(Err(reason)) => { eprintln!("{reason}"); 1 }
                Err(_) => { eprintln!("Remote access watcher stopped unexpectedly."); 1 }
            };
        }
        Request::Join { .. } | Request::BundleFile(_) => (),
        Request::AttachCheck { address } => {
            return match attach_check(address).await {
                Ok(line) => {
                    println!("{line}");
                    0
                }
                Err(refusal) => {
                    eprintln!("❌ {refusal}");
                    1
                }
            };
        }
        Request::Place(place) => {
            return match crate::remote_place::run(place).await {
                Ok(lines) => {
                    lines.iter().for_each(|line| println!("{line}"));
                    0
                }
                Err(reason) => {
                    eprintln!("❌ {reason}");
                    1
                }
            };
        }
        Request::TrustCa { remove } => {
            return match trust_ca(*remove) {
                Ok((code, lines)) => {
                    lines.iter().for_each(|line| println!("{line}"));
                    code
                }
                Err(message) => {
                    eprintln!("❌ {message}");
                    1
                }
            };
        }
        Request::ResetPin { node } => {
            let Some(home) = ragon_node_locator::codex_home() else {
                eprintln!("❌ could not resolve CODEX_HOME");
                return 1;
            };
            let id = node.clone().or_else(|| std::fs::read_to_string(home.join(ragon_node_locator::NODE_FILE)).ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .and_then(|record| record["node"].as_str().map(str::to_string)));
            let Some(id) = id else {
                eprintln!("❌ name the node: ragon node remote reset-pin --node <id>");
                return 1;
            };
            return match reset_pin_with(&home, &id, os_name(), linux_tool(), &mut |steps| run_steps("🔐 The node's CA entry is removed from this system's trust store", steps)) {
                Ok(lines) => {
                    lines.iter().for_each(|line| println!("{line}"));
                    0
                }
                Err(message) => {
                    eprintln!("❌ {message}");
                    1
                }
            };
        }
        Request::Primary(command) => return primary::run(command.clone()).await,
        Request::ShortCode => {
            eprintln!("{}", enrol_server::SHORT_CODE);
            return 2;
        }
        Request::Usage => {
            println!("{USAGE}");
            return 2;
        }
    };
    if ragon_node_locator::is_node() {
        eprintln!("This machine is a node. Its own overlay peer is managed during remote setup.");
        return 1;
    }
    let result = match request {
        Request::Join { code, node } => join(&code, node.as_deref()).await,
        Request::BundleFile(path) => join_file(&path),
        _ => unreachable!(),
    };
    match result {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(message) => {
            eprintln!("❌ {message}");
            1
        }
    }
}

fn lan_enrolment_address(address: &std::net::IpAddr) -> bool {
    match address {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        std::net::IpAddr::V6(ip) => ip.is_unique_local() || ip.is_loopback() || ip.is_unicast_link_local(),
    }
}

async fn join(code: &str, named: Option<&str>) -> Result<Vec<String>, String> {
    let adverts = MdnsBrowser.browse(None);
    let advert = choose(&adverts, named, ragon_node_locator::remembered().as_ref())?;
    let mut addresses = advert.addresses.iter().filter_map(|s| s.parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_canonical()).filter(lan_enrolment_address);
    let address = addresses.clone().find(std::net::IpAddr::is_ipv4).or_else(|| addresses.next())
        .ok_or("the node advertised no LAN address for enrolment")?;
    let (code, nonce, response) =
        enrol_server::exchange(code, (address, ENROL_PORT).into(), &advert.node.name, &hostname()).await?;
    let status = response.status();
    let answer: serde_json::Value = response.json().await.unwrap_or_default();
    if status.as_u16() == 401 {
        let left = answer.get("attempts_left").and_then(|value| value.as_u64()).unwrap_or(0);
        return Err(format!("Wrong code ({left} attempts left before it is withdrawn)."));
    }
    if !status.is_success() {
        return Err(format!(
            "The node refused ({status}): {}",
            answer.get("error").and_then(|value| value.as_str()).unwrap_or("no reason given")
        ));
    }
    let bundle = verify(&code, &nonce, &answer, &advert.node.node)?;
    println!("✅ Node {} sent its bundle; its overlay name is {}.", advert.node.name, bundle.overlay_name);

    let home = ragon_node_locator::codex_home().ok_or("could not resolve CODEX_HOME")?;
    let client = crate::proxy::direct_client(Duration::from_secs(20)).map_err(|error| error.to_string())?;
    enrol_alone(&home, advert.node, &bundle, join_network(&home, &bundle, &client)).await
}

fn join_file(path: &Path) -> Result<Vec<String>, String> {
    let home = ragon_node_locator::codex_home().ok_or("could not resolve CODEX_HOME")?;
    let text = std::fs::read_to_string(path).map_err(|e| format!("could not read the bundle: {e}"))?;
    let bundle = parse_bundle(&text, "", true)?;
    pin_only_rejoin_with(&home, &bundle, &mut |bundle| {
        // Only a code join enrols; a bundle file replaces an entry this client installed, and only
        // when the bundle's CA is another one (nothing to ask of root otherwise).
        let staged = ca_entry::staged_file(&home.join("remote"), &bundle.node);
        match std::fs::read_to_string(&staged) {
            Ok(held) if !bundle.ca.is_empty() && held.trim() != bundle.ca.trim() => install_ca_entry(os_name(), &staged, bundle, true),
            _ => Ok(()),
        }
    })?;
    Ok(vec!["Updated this node's pins and management host.".into()])
}

fn pin_only_rejoin(home: &Path, bundle: &Bundle) -> Result<(), String> {
    pin_only_rejoin_with(home, bundle, &mut |_| Ok(()))
}

/// `install` replaces the id's CA entry through the shown root step; the pins are stored only after it succeeds.
fn pin_only_rejoin_with(home: &Path, bundle: &Bundle, install: &mut dyn FnMut(&Bundle) -> Result<(), String>) -> Result<(), String> {
    let unknown = || format!("This computer does not hold node {}. Join once on the node's home network with --code.", bundle.node);
    let _lock = crate::node::node_file_lock(home).map_err(|e| e.to_string())?;
    let path = home.join(ragon_node_locator::NODE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(unknown()),
        Err(e) => return Err(e.to_string()),
    };
    let mut record: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("could not read node.json: {e}"))?;
    if record["node"].as_str() != Some(bundle.node.as_str()) {
        return Err(unknown());
    }
    if bundle.gate_ca.is_empty() {
        return Err("The bundle lacks the node's gate certificate. Ask the node's owner for a new bundle.".into());
    }
    check_hosts(bundle)?;
    let host = management_host(&bundle.management_url).ok_or("invalid management URL")?;
    if let Some(known) = record["remote_management"].as_str().filter(|s| !s.is_empty()) {
        if !known.eq_ignore_ascii_case(&host) {
            return Err("The bundle names a different management network for this node. Ask the node's owner.".into());
        }
    }
    crate::auth::pin::check_bundle_pins(home, &bundle.node, &bundle.gate_ca, &bundle.web_ca).map_err(|e| e.to_string())?;
    install(bundle)?;
    crate::auth::pin::bundle_pins(home, &bundle.node, &bundle.gate_ca, &bundle.web_ca).map_err(|e| e.to_string())?;
    record["remote_management"] = host.into();
    let mut data = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
    data.push(b'\n');
    crate::auth::pin::write_private(&path, &data).map_err(|e| e.to_string())?;
    Ok(())
}

/// A client's join from its first look at NetBird to the record of it.
async fn enrol_alone(home: &Path, node: Node, bundle: &Bundle, network: impl std::future::Future<Output = Result<(), String>>) -> Result<Vec<String>, String> {
    // Not released before `node.json` is written: a leave in between would be recorded as joined.
    let _lock = netbird_lock()?;
    enrol(home, node, bundle, network).await
}

async fn enrol(home: &Path, mut node: Node, bundle: &Bundle, network: impl std::future::Future<Output = Result<(), String>>) -> Result<Vec<String>, String> {
    crate::auth::pin::check_bundle_pins(home, &bundle.node, &bundle.gate_ca, &bundle.web_ca).map_err(|e| e.to_string())?;
    network.await?;
    crate::auth::pin::bundle_pins(home, &bundle.node, &bundle.gate_ca, &bundle.web_ca).map_err(|e| e.to_string())?;
    node.remote_management = management_host(&bundle.management_url).ok_or("invalid management URL")?;
    node.remote = bundle.overlay_name.clone();
    node.last_seen = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    crate::node::write_node_file(&home.join(ragon_node_locator::NODE_FILE), &node).map_err(|e| e.to_string())?;
    Ok(vec![
        format!("✅ Enrolled. Off this LAN, ragon reaches {} as {} while NetBird is connected.", node.name, bundle.overlay_name),
        "   `netbird status` shows the overlay; on the node, `ragon node remote peers` lists this machine.".to_string(),
    ])
}

async fn join_network(home: &Path, bundle: &Bundle, client: &reqwest::Client) -> Result<(), String> {
    join_network_as(home, bundle, client, None).await
}

/// Spend a key minted locally by the primary, using the same CA, pinned client and service
/// installation as client enrolment. The setup caller supplies its private state directory
/// and records the overlay name only after management confirms its assignment.
async fn join_primary_peer(state: &Path, bundle: &Bundle, client: &reqwest::Client) -> Result<(), String> {
    let (label, _) = bundle.overlay_name.split_once('.').ok_or("Missing node overlay name.")?;
    check_hosts(bundle)?;
    let host = management_host(&bundle.management_url).ok_or("Invalid management URL.")?;
    one_certificate(bundle.ca.as_bytes())?;
    constrained_ca(&bundle.ca, &host, relay_of(&bundle.relay)?.as_deref())?;
    if bundle.setup_key.is_empty() || !bundle.setup_key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return Err("Invalid local setup key.".into());
    }
    let _lock = crate::node::node_file_lock(state).map_err(|error| error.to_string())?;
    join_network_as(state, bundle, client, Some(label)).await
}

async fn join_network_as(home: &Path, bundle: &Bundle, client: &reqwest::Client, peer_name: Option<&str>) -> Result<(), String> {
    // A client's join holds it already (`enrol_alone`), and a second take would wait for itself.
    let _lock = peer_name.map(|_| netbird_lock()).transpose()?;
    let folder = if peer_name.is_some() { home.to_path_buf() } else { home.join("remote") };
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let os = os_name();
    // Before the trust store or a service is touched.
    let facts = ClientFacts::here(os)?;
    if let Some(found) = choose_client(os, &facts)? {
        // A service that does not run answers nothing and is connected to nothing; `join_overlay`
        // asks again once it runs.
        let running = service_state(os, &found, &facts)? == ServiceState::Running;
        let state = settled_management(found.path(), if running { SETTLE } else { Duration::ZERO });
        if running || state != Management::Unknown {
            refuse_another_network(&state, bundle, peer_name.is_some())?;
        }
    }
    if !bundle.ca.is_empty() {
        let ca_path = if peer_name.is_some() {
            let path = home.join("ca/ca.crt");
            let local = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
            if local.trim() != bundle.ca.trim() { return Err("The remote CA changed during setup.".into()); }
            path
        } else {
            ca_entry::staged_file(&folder, &bundle.node)
        };
        install_ca_entry(os, &ca_path, bundle, peer_name.is_none())?;
    }
    let client_now = choose_client(os, &ClientFacts::here(os)?)?;
    let client_now = match client_now {
        Some(found) => found,
        None => {
            let (url, sha) = client_archive(os, arch_name()).ok_or(format!("NetBird's client is not pinned for {os}/{}", arch_name()))?;
            println!("⬇️  NetBird {NETBIRD_VERSION} from {url}");
            let data = download_checked(client, &url, sha, "NetBird's client").await?;
            let name = if os == "windows" { "netbird.exe" } else { "netbird" };
            let binary = file_from_tar_gz(&data, name).ok_or(format!("{url} holds no {name}"))?;
            let wintun = if os == "windows" {
                let arch = pe_arch(&binary).ok_or(format!("{url} holds no Windows client for amd64 or arm64"))?;
                Some(stage_wintun(client, &folder, arch).await?)
            } else {
                None
            };
            let staged = folder.join(name);
            std::fs::write(&staged, binary).map_err(|error| error.to_string())?;
            let installed = run_steps("📦 NetBird's client is installed", &install_commands(os, &staged)?);
            let _ = std::fs::remove_file(&staged);
            if let Some(wintun) = wintun {
                let _ = std::fs::remove_file(wintun);
            }
            installed?;
            choose_client(os, &ClientFacts::here(os)?)?.ok_or("NetBird's client is not where it was installed")?
        }
    };
    if let Some(arch) = wintun_repair(os, &client_now)? {
        let staged = stage_wintun(client, &folder, arch).await?;
        let placed = run_steps("🧩 wintun, NetBird's tunnel driver, goes beside its client", &[wintun_command(&staged, client_now.path())]);
        let _ = std::fs::remove_file(&staged);
        placed?;
    }
    // Read the registration again: the service step acts only on the client chosen above.
    let facts = ClientFacts::here(os)?;
    reconfirm_client(os, &client_now, &facts)?;
    let state = service_state(os, &client_now, &facts)?;
    // And once more after the state: the record and the state must describe one service.
    service_pair(&facts, state, &ClientFacts::here(os)?.registered)?;
    let service = service_steps(os, &client_now, state, peer_name.is_none() && !bundle.ca.is_empty())?;
    if !service.is_empty() {
        run_steps("⚙️  NetBird's service is installed and started", &service)?;
        wait_for_service(client_now.path());
    }
    join_overlay(client_now.path(), home, bundle, peer_name, Duration::from_secs(30))
}

/// Until a service that was just started answers its client, ten seconds at most.
fn wait_for_service(netbird: &str) {
    use std::process::Stdio;
    for _ in 0..20 {
        if Command::new(netbird).arg("status").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// How long NetBird gets to say what it is connected to, and to end a connection.
const SETTLE: Duration = Duration::from_secs(10);

/// What NetBird's client on this computer says of its management server.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Management {
    Connected(String),
    /// Up for this server, which does not answer now.
    Connecting(String),
    Disconnected,
    /// It gave no status that can be read: it may be connected to anything.
    Unknown,
}

/// [`Management`] from `netbird status --json`.
fn management_in(status: &str) -> Management {
    let Ok(status) = serde_json::from_str::<serde_json::Value>(status) else { return Management::Unknown };
    let management = &status["management"];
    let url = || management["url"].as_str().filter(|url| !url.is_empty()).unwrap_or("unknown").to_string();
    match (management["connected"].as_bool(), status["daemonStatus"].as_str()) {
        (Some(true), _) => Management::Connected(url()),
        (Some(false), Some("Connecting" | "Connected")) => Management::Connecting(url()),
        (Some(false), _) => Management::Disconnected,
        (None, _) => Management::Unknown,
    }
}

fn management_now(netbird: &str) -> Management {
    let mut command = Command::new(netbird);
    command.args(["status", "--json"]);
    ragon_node_locator::output_within(command, Duration::from_secs(5)).map_or(Management::Unknown, |status| management_in(&status))
}

/// [`management_now`], asked again for `within` while the client is still on its way to an answer.
fn settled_management(netbird: &str, within: Duration) -> Management {
    until(netbird, within, |state| matches!(state, Management::Connected(_) | Management::Disconnected))
}

/// Asks until the answer is `wanted`, for `within` at most; the last answer.
fn until(netbird: &str, within: Duration, wanted: impl Fn(&Management) -> bool) -> Management {
    let deadline = std::time::Instant::now() + within;
    loop {
        let state = management_now(netbird);
        if wanted(&state) || std::time::Instant::now() >= deadline {
            return state;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Held through a join, from the first look at NetBird to its last: there is one NetBird per computer,
/// whichever user, home folder or command (a client's join, the primary's setup) changes it.
fn netbird_lock() -> Result<std::fs::File, String> {
    let failed = |error: std::io::Error| format!("could not wait for other changes of NetBird on this computer: {error}");
    // A folder that every user can open and nobody can replace.
    #[cfg(unix)]
    let file = std::fs::File::open("/tmp").map_err(failed)?;
    // Made by the first user; any other one opens it for reading, which is enough to lock it.
    #[cfg(not(unix))]
    let file = {
        let folder = std::env::var_os("ProgramData").map_or_else(|| PathBuf::from("C:\\ProgramData"), PathBuf::from);
        let path = folder.join("ragon-netbird.lock");
        std::fs::File::open(&path)
            .or_else(|_| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path))
            .map_err(failed)?
    };
    if file.try_lock().is_err() {
        println!("⏳ Another command is changing NetBird on this computer; waiting for it to finish…");
        file.lock().map_err(failed)?;
    }
    Ok(file)
}

/// The same host and port: another port of the host is another server.
fn is_nodes_management(url: &str, bundle: &Bundle) -> bool {
    let server = |url: &str| Some((management_host(url)?, reqwest::Url::parse(url).ok()?.port_or_known_default()?));
    server(url).is_some_and(|found| Some(found) == server(&bundle.management_url))
}

/// A NetBird connected to another network is its owner's, on a client and on the primary alike:
/// joining here would end that connection. One that does not say what it is connected to may be just
/// that.
fn refuse_another_network(state: &Management, bundle: &Bundle, primary: bool) -> Result<(), String> {
    match state {
        Management::Connected(url) | Management::Connecting(url) if primary && !is_nodes_management(url, bundle) => Err(format!(
            "NetBird on this computer is connected to another network ({url}), and joining this node's own network would end that connection. This node did not join it. To leave that other network, run `netbird down`; then run `ragon node remote setup` again"
        )),
        Management::Unknown if primary => Err(
            "NetBird on this computer does not say what it is connected to, and joining this node's own network could end a connection to another one. This node did not join it. When `netbird status` answers, run `ragon node remote setup` again".into(),
        ),
        Management::Connected(url) | Management::Connecting(url) if !is_nodes_management(url, bundle) => Err(format!(
            "NetBird on this computer is connected to another network ({url}), and joining this node would end that connection. This computer is not enrolled. To leave that network, run `netbird down`; then join again with a new code"
        )),
        Management::Unknown => Err(
            "NetBird on this computer does not say what it is connected to, and joining this node could end a connection to another network. This computer is not enrolled. When `netbird status` answers, join again with a new code".into(),
        ),
        _ => Ok(()),
    }
}

/// Ends the old connection, a client's or the primary's, and sees that it ended: `netbird up` on one
/// that is still connected says "Already connected", ignores the key and exits 0.
fn disconnect(netbird: &str, before: &Management, primary: bool, within: Duration) -> Result<(), String> {
    let done = Command::new(netbird).arg("down").output().map_err(|error| error.to_string())?;
    // `netbird down` fails on a client that is not up: there the status alone counts.
    let ended = (done.status.success() || *before == Management::Disconnected)
        && until(netbird, within, |state| *state == Management::Disconnected) == Management::Disconnected;
    if ended {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&done.stderr);
    let said = if said.trim().is_empty() { String::new() } else { format!(" ({})", said.trim()) };
    let (outcome, again) = if primary {
        ("this node did not join its own network", "run `ragon node remote setup` again")
    } else {
        ("this computer is not enrolled", "join again with a new code")
    };
    Err(format!(
        "`netbird down` did not end NetBird's old connection{said}, so the one-time key was not used and {outcome}. When `netbird status` says it is disconnected, {again}"
    ))
}

/// `netbird up` with the one-time key, once the client and its service are in place. A client's join
/// counts only when NetBird is then seen connected to the node's management, `within` this time.
fn join_overlay(netbird: &str, home: &Path, bundle: &Bundle, peer_name: Option<&str>, within: Duration) -> Result<(), String> {
    // The primary joins only after setup proves that a join is needed, a client to be enrolled again.
    // A stale active profile otherwise makes NetBird report "already connected" and ignore the key.
    // Only a connection to this node's own management is ended for that.
    let before = settled_management(netbird, within.min(SETTLE));
    refuse_another_network(&before, bundle, peer_name.is_some())?;
    disconnect(netbird, &before, peer_name.is_some(), within.min(SETTLE))?;
    let key_file = if peer_name.is_some() {
        write_primary_key(home, &bundle.setup_key)?
    } else {
        write_key_file(home, &bundle.setup_key)?
    };
    let mut up = up_command(netbird, bundle, &key_file);
    if let Some(name) = peer_name {
        up.extend(["--hostname".to_owned(), name.to_owned()]);
    }
    let joined = run_steps("🌐 This machine joins the overlay with the one-time key", &[up])
        .map_err(|error| error.replace(&bundle.setup_key, "<setup key>"));
    let _ = std::fs::remove_file(&key_file);
    joined?;
    if peer_name.is_some() {
        // Setup asks its own management for the peer.
        return Ok(());
    }
    let ours = |state: &Management| matches!(state, Management::Connected(url) if is_nodes_management(url, bundle));
    let now = until(netbird, within, ours);
    if ours(&now) {
        return Ok(());
    }
    let now = match now {
        Management::Connected(url) => url,
        Management::Connecting(url) => format!("no network yet, trying {url}"),
        Management::Disconnected => "no network".into(),
        Management::Unknown => "a network it does not name".into(),
    };
    Err(format!(
        "NetBird did not connect to {} (it is connected to {now}): this computer is not enrolled. `netbird status` says more; then join again with a new code",
        bundle.management_url
    ))
}

/// Setup holds the state lock through the join. The stable private filename also
/// replaces any key left by a previous interrupted setup.
fn write_primary_key(state: &Path, key: &str) -> Result<PathBuf, String> {
    let path = state.join("node-setup-key");
    crate::auth::pin::write_private(&path, format!("{key}\n").as_bytes()).map_err(|error| error.to_string())?;
    Ok(path)
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|name| name.trim().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(63).collect())
        .filter(|name: &String| !name.is_empty())
        .unwrap_or_else(|| "client".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tar_size_with_a_sign_is_refused() {
        let build = |size: &str| {
            let mut header = [0u8; 512];
            header[..7].copy_from_slice(b"netbird");
            header[124..124 + size.len()].copy_from_slice(size.as_bytes());
            header[156] = b'0';
            let mut tar = header.to_vec();
            tar.extend_from_slice(b"abc");
            tar.resize(1024 + 1024, 0);
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut gz, &tar).unwrap();
            gz.finish().unwrap()
        };
        assert_eq!(file_from_tar_gz(&build("00000000003\0"), "netbird"), Some(b"abc".to_vec()));
        assert_eq!(file_from_tar_gz(&build("+0000000003\0"), "netbird"), None);
    }

    #[test]
    fn watch_only_accepts_a_loopback_listener() {
        use std::net::{Ipv4Addr, SocketAddr};
        for (ip, accepted) in [(Ipv4Addr::LOCALHOST, true), (Ipv4Addr::UNSPECIFIED, false)] {
            let listen = SocketAddr::from((ip, 33445));
            let args = ["watch".to_owned(), "--listen".to_owned(), listen.to_string()];
            match Request::from_args(&args) {
                Request::Watch(address) if accepted => assert_eq!(address, listen),
                Request::Usage if !accepted => (),
                _ => panic!("unexpected watch command for {listen}"),
            }
        }
    }


    const NODE_ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
    // Made the way the node makes its CA (remote_certificate_authority.py), constrained to
    // relay.example.org (the narrowed CA of row R17 M1), and the ways one could be made to vouch for more.
    const GOOD_CA: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIB4DCCAYWgAwIBAgIUVSLz5UC+QYAYiNLe+fmfnm5BH9IwCgYIKoZIzj0EAwIw\n\
        KDEOMAwGA1UECgwFUmFnb24xFjAUBgNVBAMMDVJhZ29uIG5vZGUgQ0EwHhcNMjYx\n\
        MjE5MDYwNjE2WhcNMzYxMjE2MDYwNjE2WjAoMQ4wDAYDVQQKDAVSYWdvbjEWMBQG\n\
        A1UEAwwNUmFnb24gbm9kZSBDQTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABMdU\n\
        W13bAoAnRlNuFAUy7EBHNNXdNff9/s26bvSZe5B0mcpSic3DEu7mc3fmMo65JhQC\n\
        YBka+cz7B+AedrIr4jGjgYwwgYkwHQYDVR0OBBYEFBm9oeThKeh8CFT5JVY3N2aS\n\
        T3ezMB8GA1UdIwQYMBaAFBm9oeThKeh8CFT5JVY3N2aST3ezMBIGA1UdEwEB/wQI\n\
        MAYBAf8CAQAwDgYDVR0PAQH/BAQDAgEGMCMGA1UdHgEB/wQZMBegFTATghFyZWxh\n\
        eS5leGFtcGxlLm9yZzAKBggqhkjOPQQDAgNJADBGAiEAggSjOviGdDL2e++atyk9\n\
        XJoOc0CbTX4ZFn+uYgulywQCIQDaNBKV7s/QE4tCZbl9gT5Xkdk7u+itT7PKIC+e\n\
        SiI57Q==\n\
        -----END CERTIFICATE-----";
    const CA_WITHOUT_NAME_CONSTRAINTS: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBYDCCAQWgAwIBAgIUDh15IzVbQc/judCtvhaYx6F4z2cwCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o0UwQzASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAd\n\
        BgNVHQ4EFgQU6uWw4iO/nJiCKFgah+NXjyyLlFUwCgYIKoZIzj0EAwIDSQAwRgIh\n\
        ALHkhb9QKKwKpWS7Ddyrlk0748s9WjeMTLvktoQyqXG1AiEA6rjFV9zJm5YBVwxx\n\
        wGCnmGpAulv8pkMU7XFAEQPjPEk=\n\
        -----END CERTIFICATE-----";
    const CA_WITH_NON_CRITICAL_NAME_CONSTRAINTS: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBfDCCASGgAwIBAgIUSH2tSOZ2eWFctSOPB5C7eL8d1y4wCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o2EwXzASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAa\n\
        BgNVHR4EEzARoA8wDYILZXhhbXBsZS5vcmcwHQYDVR0OBBYEFOrlsOIjv5yYgihY\n\
        GofjV48si5RVMAoGCCqGSM49BAMCA0kAMEYCIQDJMOu3UuI1IGb01/bsBugsseDW\n\
        GQt/SnztOSGKSHlFygIhAL7EFtaP7Jou6srgW++N+2f8QCTs4IGHM8zzkn0b7ule\n\
        -----END CERTIFICATE-----";
    const CA_WITHOUT_PATHLEN: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBezCCASGgAwIBAgIUIJ8hQi5Flu73su479tMcf/8gkeUwCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o2EwXzAPBgNVHRMBAf8EBTADAQH/MA4GA1UdDwEB/wQEAwIBBjAdBgNV\n\
        HR4BAf8EEzARoA8wDYILZXhhbXBsZS5vcmcwHQYDVR0OBBYEFOrlsOIjv5yYgihY\n\
        GofjV48si5RVMAoGCCqGSM49BAMCA0gAMEUCIQC/RoSomzNZeRy+PagS9l6mEP9L\n\
        Q0PXXIRUVQz1w86+eQIgdIgrvLaVM3nnNm66X0hIAezNSUlWARLGFqtkmhs7Uks=\n\
        -----END CERTIFICATE-----";
    const CA_PERMITTING_AN_IP_RANGE: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBijCCATCgAwIBAgIUJ9hmYCqxZO0HXquxDzrUjSvGdp0wCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o3AwbjASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAp\n\
        BgNVHR4BAf8EHzAdoBswDYILZXhhbXBsZS5vcmcwCocICgAAAP8AAAAwHQYDVR0O\n\
        BBYEFOrlsOIjv5yYgihYGofjV48si5RVMAoGCCqGSM49BAMCA0gAMEUCIQC4cnWy\n\
        nVbdkp8mcnYqHbYP4wGPxRIVSOTcx/dMuveybQIgNEqvJ79vHLBYVHCfBSDVnLUe\n\
        Vg+C85toyBpRifLfIOA=\n\
        -----END CERTIFICATE-----";
    const CA_PERMITTING_A_WHOLE_TLD: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBdjCCARygAwIBAgIULG9cYxzpuqNS3fLf75LOEvhfA6kwCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o1wwWjASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAV\n\
        BgNVHR4BAf8ECzAJoAcwBYIDb3JnMB0GA1UdDgQWBBTq5bDiI7+cmIIoWBqH41eP\n\
        LIuUVTAKBggqhkjOPQQDAgNIADBFAiEApq95qSgvcp8ioP60ErirZRxYA+bAaupy\n\
        8JtvZnYRr14CIAmssNYJgCeb/+dkJbPBoq6w1aKLnMc20jQwwXUm7web\n\
        -----END CERTIFICATE-----";
    const CA_WITH_AN_EXCLUDED_SUBTREE: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBkzCCATmgAwIBAgIUdOwEtYZBd0oFTI6O4cZaehKstPcwCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o3kwdzASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAy\n\
        BgNVHR4BAf8EKDAmoA8wDYILZXhhbXBsZS5vcmehEzARgg9iYWQuZXhhbXBsZS5v\n\
        cmcwHQYDVR0OBBYEFOrlsOIjv5yYgihYGofjV48si5RVMAoGCCqGSM49BAMCA0gA\n\
        MEUCIQClEEZTM9jaNCiIXuxbvX3zvbHaft5cGU2qK/LcMtQ/9QIgZ3QGpL1IEG7C\n\
        fLprtMe48ThiHe5MJjRHo8I1fg17Y7k=\n\
        -----END CERTIFICATE-----";
    const CA_WITH_A_COMMENT: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIB8jCCAZigAwIBAgIUdMiENDr62Sez9A4jkDK0PBFeJGswCgYIKoZIzj0EAwIw\n\
        KDEOMAwGA1UECgwFUmFnb24xFjAUBgNVBAMMDVJhZ29uIG5vZGUgQ0EwHhcNMjYx\n\
        MjE5MDYwNjE2WhcNMzYxMjE2MDYwNjE2WjAoMQ4wDAYDVQQKDAVSYWdvbjEWMBQG\n\
        A1UEAwwNUmFnb24gbm9kZSBDQTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABFYI\n\
        M+kwYEFm5IhiI7WNwgxXMtHc7uWzoGlwVk0cpmzUlG8FZJfjjf7Ee6xelhYXtbOG\n\
        5olgi5DqvEC4k3Nq/5KjgZ8wgZwwHQYDVR0OBBYEFAOO4AAuS0jrSys/P/g6fcLq\n\
        9I0EMB8GA1UdIwQYMBaAFAOO4AAuS0jrSys/P/g6fcLq9I0EMBIGA1UdEwEB/wQI\n\
        MAYBAf8CAQAwDgYDVR0PAQH/BAQDAgEGMCMGA1UdHgEB/wQZMBegFTATghFyZWxh\n\
        eS5leGFtcGxlLm9yZzARBglghkgBhvhCAQ0EBBYCaGkwCgYIKoZIzj0EAwIDSAAw\n\
        RQIgVbZRfEjsjLlyMZ97+zQ2QD4Em4KcpSs8P+cQvvaKkpMCIQCWWxwr4HBXWczw\n\
        mPW+kgtL3I6ThjxfCznB4zcFc/KzVQ==\n\
        -----END CERTIFICATE-----";
    const CA: &str = GOOD_CA;

    #[test]
    fn hmac_matches_rfc_4231_case_2() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn the_proofs_match_the_nodes_vectors() {
        // The same vectors are in tests/test_remote_access.py (the node's half).
        let nonce = "00112233445566778899aabbccddeeff";
        assert_eq!(client_proof("12345678", nonce), "52086ef8042cc59601849221b756654aa8e3208ca15f0f0cb08f4a1fa4ec3214");
        assert_eq!(server_mac("12345678", nonce, "{\"a\": 1}"), "19ac202324790d5a743a212243cd74ac40c224a11f88b433249569222babb3cb");
    }

    fn bundle_text() -> String {
        serde_json::json!({
            "version": 1, "node": NODE_ID, "name": "gx10-1a2b", "ca": CA,
            "management_url": "https://relay.example.org:443", "relay": "rels://relay.example.org:33080",
            "overlay_domain": "netbird.selfhosted",
            "overlay_name": format!("ragon-{NODE_ID}.netbird.selfhosted"),
            "netbird_version": "0.80.0", "setup_key": "A1B2C3D4-E5F6",
        })
        .to_string()
    }

    fn answer(code: &str, nonce: &str, text: &str) -> serde_json::Value {
        serde_json::json!({"bundle": text, "mac": server_mac(code, nonce, text)})
    }

    fn node_web_ca() -> String {
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        let names = std::iter::once(ragon_node_locator::OVERLAY_PREFIX).chain(ragon_node_locator::LEGACY_OVERLAY_PREFIXES)
            .map(|prefix| rcgen::GeneralSubtree::DnsName(format!("{prefix}{NODE_ID}.netbird.selfhosted"))).collect();
        params.name_constraints = Some(rcgen::NameConstraints { permitted_subtrees: names, excluded_subtrees: vec![] });
        params.self_signed(&rcgen::KeyPair::generate().unwrap()).unwrap().pem()
    }

    #[test]
    fn bundle_file_repairs_only_missing_pins_and_management() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(ragon_node_locator::NODE_FILE);
        let before = serde_json::json!({"node": NODE_ID, "address": "cached", "future_field": [1, 2]});
        std::fs::write(&file, before.to_string()).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
        value["gate_ca"] = GOOD_CA.into();
        let web = node_web_ca();
        value["web_ca"] = web.clone().into();
        let bundle = parse_bundle(&value.to_string(), "", true).unwrap();
        pin_only_rejoin(home.path(), &bundle).unwrap();
        let gate = crate::auth::pin::path(home.path(), NODE_ID);
        assert_eq!(std::fs::read_to_string(&gate).unwrap().trim(), GOOD_CA.trim());
        assert_eq!(std::fs::read_to_string(gate.with_file_name("web-ca.pem")).unwrap().trim(), web.trim());
        let mut expected = before;
        expected["remote_management"] = "relay.example.org".into();
        let stored = std::fs::read_to_string(&file).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&stored).unwrap(), expected);
        pin_only_rejoin(home.path(), &bundle).unwrap();
        value["gate_ca"] = web.into();
        let changed = parse_bundle(&value.to_string(), "", true).unwrap();
        assert!(pin_only_rejoin(home.path(), &changed).unwrap_err().contains("differs"));
        assert_eq!(std::fs::read_to_string(gate).unwrap().trim(), GOOD_CA.trim());
        assert_eq!(std::fs::read_to_string(file).unwrap(), stored);
        value["web_ca"] = GOOD_CA.into();
        assert!(parse_bundle(&value.to_string(), "", true).is_err());
    }

    #[cfg(unix)]
    #[test]
    async fn bundle_file_cli_never_runs_trust_or_vpn_commands() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "RAGON_TEST_FILE_JOIN";
        if let Some(path) = std::env::var_os(CHILD) {
            assert_eq!(run_cli(&["join".into(), "--bundle-file".into(), path.to_string_lossy().into_owned()]).await, 0);
            return;
        }

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let record = serde_json::json!({"node": NODE_ID, "address": "cached"});
        std::fs::write(home.join(ragon_node_locator::NODE_FILE), record.to_string()).unwrap();
        let mut bundle: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
        bundle["gate_ca"] = GOOD_CA.into();
        let file = home.join("bundle.json");
        std::fs::write(&file, bundle.to_string()).unwrap();
        for program in ["sudo", "certutil", "security", "netbird", "update-ca-certificates", "install"] {
            let path = home.join(program);
            std::fs::write(&path, "#!/bin/sh\n: > \"$HOME/unexpected-command\"\nexit 1\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "remote_join::tests::bundle_file_cli_never_runs_trust_or_vpn_commands"])
            .env(CHILD, &file).env("HOME", home).env("CODEX_HOME", home).env("PATH", home).status().unwrap();
        assert!(status.success());
        assert!(crate::auth::pin::path(home, NODE_ID).is_file());
        assert!(!crate::auth::pin::user_certificate_copy(home, NODE_ID).exists());
        assert!(!home.join("unexpected-command").exists());
    }

    #[test]
    async fn only_a_code_join_can_enrol_a_new_node() {
        let home = tempfile::tempdir().unwrap();
        let mut bundle = parse_bundle(&bundle_text(), NODE_ID, false).unwrap();
        bundle.gate_ca = GOOD_CA.into();
        bundle.web_ca = node_web_ca();
        let node_file = home.path().join(ragon_node_locator::NODE_FILE);
        let gate = crate::auth::pin::path(home.path(), NODE_ID);
        assert!(pin_only_rejoin(home.path(), &bundle).unwrap_err().contains("does not hold"));
        assert!(!node_file.exists() && !gate.exists());
        let before = r#"{"node":"another","address":"cached"}"#;
        std::fs::write(&node_file, before).unwrap();
        assert!(pin_only_rejoin(home.path(), &bundle).is_err());
        assert_eq!(std::fs::read_to_string(&node_file).unwrap(), before);
        assert!(!gate.exists() && !home.path().join("remote").exists());
        let advert = Node { node: NODE_ID.into(), address: "cached".into(), ..Node::default() };
        enrol(home.path(), advert.clone(), &bundle, async { Ok(()) }).await.unwrap();
        let saved = ragon_node_locator::remembered_at(&node_file).unwrap();
        assert_eq!(saved.remote_management, "relay.example.org");
        assert_eq!(saved.remote, bundle.overlay_name);
        assert_eq!(std::fs::read_to_string(&gate).unwrap().trim(), GOOD_CA.trim());
        let web = gate.with_file_name("web-ca.pem");
        assert_eq!(std::fs::read_to_string(&web).unwrap(), bundle.web_ca);
        let record = std::fs::read(&node_file).unwrap();
        bundle.gate_ca = "different".into();
        let refused = enrol(home.path(), advert, &bundle, async { panic!("system setup ran on pin conflict") }).await.unwrap_err();
        assert!(refused.contains("differs") && refused.contains(NODE_ID), "{refused}");
        assert_eq!(std::fs::read_to_string(&gate).unwrap().trim(), GOOD_CA.trim());
        assert_eq!(std::fs::read_to_string(&web).unwrap(), bundle.web_ca);
        assert_eq!(std::fs::read(node_file).unwrap(), record);
    }

    #[test]
    fn a_proven_bundle_for_the_browsed_node_is_accepted() {
        let nonce = "ab".repeat(16);
        let bundle = verify("12345678", &nonce, &answer("12345678", &nonce, &bundle_text()), NODE_ID).expect("accepted");
        assert_eq!(bundle.setup_key, "A1B2C3D4-E5F6");
        assert_eq!(bundle.management_url, "https://relay.example.org:443");
        assert_eq!(bundle.overlay_name, format!("ragon-{NODE_ID}.netbird.selfhosted"));
    }

    #[test]
    fn an_answer_without_the_code_or_for_another_node_is_refused() {
        let nonce = "ab".repeat(16);
        let text = bundle_text();
        let forged = answer("87654321", &nonce, &text);
        assert!(verify("12345678", &nonce, &forged, NODE_ID).unwrap_err().contains("does not prove the code"));
        let replayed = answer("12345678", &"cd".repeat(16), &text);
        assert!(verify("12345678", &nonce, &replayed, NODE_ID).is_err(), "another nonce's answer");
        let tampered = serde_json::json!({"bundle": text.replace("relay.example.org", "evil.example"), "mac": server_mac("12345678", &nonce, &text)});
        assert!(verify("12345678", &nonce, &tampered, NODE_ID).is_err());
        let other = verify("12345678", &nonce, &answer("12345678", &nonce, &text), "00000000-0000-0000-0000-000000000000");
        assert!(other.unwrap_err().contains("not the one browsed"));
    }

    #[test]
    fn a_proven_bundle_with_bad_contents_is_still_refused() {
        let nonce = "ab".repeat(16);
        for (key, value) in [
            ("overlay_name", "laptop.netbird.selfhosted".to_string()),
            ("management_url", "http://relay.example.org".to_string()),
            ("management_url", "https://relay.example.org/$(reboot)".to_string()),
            ("ca", "not a certificate".to_string()),
            ("setup_key", "key; rm -rf /".to_string()),
        ] {
            let mut value_json: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
            value_json[key] = serde_json::Value::String(value.clone());
            let text = value_json.to_string();
            assert!(verify("12345678", &nonce, &answer("12345678", &nonce, &text), NODE_ID).is_err(), "{key}={value}");
        }
    }

    #[test]
    fn a_ca_that_could_vouch_for_other_sites_is_refused() {
        let nonce = "ab".repeat(16);
        let two = format!("{GOOD_CA}\n{GOOD_CA}");
        for (label, ca) in [
            ("no name constraints", CA_WITHOUT_NAME_CONSTRAINTS),
            ("non-critical name constraints", CA_WITH_NON_CRITICAL_NAME_CONSTRAINTS),
            ("no pathlen", CA_WITHOUT_PATHLEN),
            ("an IP range", CA_PERMITTING_AN_IP_RANGE),
            ("a whole top-level domain", CA_PERMITTING_A_WHOLE_TLD),
            ("an excluded subtree", CA_WITH_AN_EXCLUDED_SUBTREE),
            ("two certificates", two.as_str()),
        ] {
            let mut value: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
            value["ca"] = serde_json::Value::String(ca.to_string());
            let text = value.to_string();
            assert!(verify("12345678", &nonce, &answer("12345678", &nonce, &text), NODE_ID).is_err(), "{label}");
        }
    }

    #[test]
    fn the_ca_must_cover_exactly_the_management_and_relay_hosts() {
        for host in ["relay.example.org", "relay.example.org.", "Relay.Example.Org"] {
            assert_eq!(constrained_ca(GOOD_CA, host, None), Ok(()), "{host}");
            assert_eq!(constrained_ca(GOOD_CA, host, Some("relay.example.org")), Ok(()), "{host}");
        }
        // A comment is only text in the DER: it cannot pass for a constraint.
        assert_eq!(constrained_ca(CA_WITH_A_COMMENT, "relay.example.org", None), Ok(()));
        for host in ["relay.example.net", "evilexample.org", "org", "example.org", "sub.relay.example.org", ""] {
            assert!(constrained_ca(GOOD_CA, host, None).is_err(), "{host}");
        }
        let two = certificate(0x30, &[constrained(&[dns("remote.example.org"), dns("relay.example.org")])]);
        assert_eq!(constrained_ca(&two, "remote.example.org", Some("relay.example.org")), Ok(()));
        assert!(constrained_ca(&two, "remote.example.org", None).is_err(), "the relay's name is not the bundle's");
        assert!(constrained_ca(&two, "remote.example.org", Some("other.example.org")).is_err());
        assert!(constrained_ca(&two, "relay.example.org", Some("remote.example.org")).is_ok(), "either order");
    }

    #[test]
    fn the_old_wide_ca_is_refused_with_the_step_that_fixes_it() {
        for (label, entries) in [
            ("the scope", vec!["example.org"]),
            ("the overlay domain", vec!["remote.example.org", "netbird.selfhosted"]),
            ("a parent domain", vec!["remote.example.org", "example.org"]),
            ("the old scope and overlay pair", vec!["example.org", "netbird.selfhosted"]),
        ] {
            let subtrees: Vec<Vec<u8>> = entries.iter().map(|name| dns(name)).collect();
            let error = constrained_ca(&certificate(0x30, &[constrained(&subtrees)]), "remote.example.org", Some("remote.example.org")).unwrap_err();
            assert!(error.contains("--narrow-ca") && error.contains("Nothing was installed"), "{label}: {error}");
            let (first, fallback) = (error.find("--narrow-ca").unwrap(), error.find("remove --purge").expect("the fallback"));
            assert!(first < fallback, "{label}: the narrowing step comes before the purge: {error}");
        }
    }

    #[test]
    fn the_relay_host_is_read_from_its_rels_address() {
        assert_eq!(relay_host("rels://Relay.Example.org.:33080").as_deref(), Some("relay.example.org"));
        assert_eq!(relay_host("rels://relay.example.org").as_deref(), Some("relay.example.org"));
        for bad in ["", "https://relay.example.org:33080", "rels://", "rels://a b:1", "rels://x/y:1"] {
            assert_eq!(relay_host(bad), None, "{bad:?}");
        }
        assert!(relay_of("").unwrap().is_none());
        assert!(relay_of("relay.example.org:33080").is_err());
    }

    #[test]
    fn an_empty_or_top_level_constraint_is_not_a_domain() {
        for entry in ["", "org", ".", "example.org.", ".example.org", "exa mple.org", "EXAMPLE.org"] {
            assert!(!constraint_entry_is_a_domain(entry), "{entry:?}");
        }
        assert!(constraint_entry_is_a_domain("example.org"));
        assert!(constraint_entry_is_a_domain("netbird.selfhosted"));
    }

    #[test]
    fn only_strict_der_is_read() {
        assert!(der(&[0x30, 0x80, 0x00, 0x00]).is_err(), "indefinite length");
        assert!(der(&[0x30, 0x81, 0x01, 0x00]).is_err(), "overlong length");
        assert!(der(&[0x30, 0x82, 0x00, 0x80]).is_err(), "length with a leading zero");
        assert!(der(&[0x30, 0x05, 0x00]).is_err(), "past the end");
        assert!(der(&[0x1f, 0x01, 0x00]).is_err(), "multi-byte tag");
        let body: String = GOOD_CA.lines().filter(|line| !line.starts_with("-----")).collect();
        let mut bytes = base64::engine::general_purpose::STANDARD.decode(body).unwrap();
        bytes.push(0);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let trailing = format!("-----BEGIN CERTIFICATE-----\n{encoded}\n-----END CERTIFICATE-----");
        assert!(constrained_ca(&trailing, "relay.example.org", None).is_err(), "a byte past the certificate");
    }

    #[test]
    fn a_length_is_read_from_at_most_four_bytes_with_no_leading_zero() {
        let mut leading_zero = vec![0x04, 0x82, 0x00, 0x80];
        leading_zero.extend([0u8; 0x80]);
        assert!(der(&leading_zero).is_err(), "a leading zero even when the contents are there");
        let mut wrapping = vec![0x04, 0x89, 0x01, 0, 0, 0, 0, 0, 0, 0, 0x80];
        wrapping.extend([0u8; 0x80]);
        assert!(der(&wrapping).is_err(), "nine length bytes that wrap round to 0x80");
        assert_eq!(der_only(&[0x04, 0x00], 0x30), Err("the CA in the bundle is not a well-formed certificate".to_string()));
    }

    /// One DER element with `tag` around `contents`.
    fn tlv(tag: u8, contents: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        match contents.len() {
            n if n < 0x80 => out.push(n as u8),
            n if n < 0x100 => out.extend([0x81, n as u8]),
            n => out.extend([0x82, (n >> 8) as u8, n as u8]),
        }
        out.extend(contents);
        out
    }

    fn extension(oid: &[u8], flag: Option<u8>, value: &[u8]) -> Vec<u8> {
        let mut fields = tlv(0x06, oid);
        if let Some(flag) = flag {
            fields.extend(tlv(0x01, &[flag]));
        }
        fields.extend(tlv(0x04, value));
        tlv(0x30, &fields)
    }

    /// Name constraints whose permitted subtrees are `subtrees`, under `tag` (0xa0 permitted).
    fn name_constraints(tag: u8, subtrees: &[Vec<u8>]) -> Vec<u8> {
        tlv(0x30, &tlv(tag, &subtrees.concat()))
    }

    fn dns(name: &str) -> Vec<u8> {
        tlv(0x30, &tlv(0x82, name.as_bytes()))
    }

    /// A certificate with only what `constrained_ca` reads: the extensions, no key or signature.
    fn certificate(tbs_tag: u8, lists: &[Vec<Vec<u8>>]) -> String {
        let tbs: Vec<u8> = lists.iter().map(|list| tlv(0xa3, &tlv(0x30, &list.concat()))).collect::<Vec<_>>().concat();
        let der = tlv(0x30, &tlv(tbs_tag, &[tlv(0x02, &[1]), tbs].concat()));
        let body = base64::engine::general_purpose::STANDARD.encode(der);
        format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
    }

    fn constrained(subtrees: &[Vec<u8>]) -> Vec<Vec<u8>> {
        vec![
            extension(BASIC_CONSTRAINTS, Some(0xff), CA_PATHLEN_ZERO),
            extension(NAME_CONSTRAINTS, Some(0xff), &name_constraints(0xa0, subtrees)),
        ]
    }

    #[test]
    fn a_dns_constraint_is_the_host_itself_in_any_case_never_a_leading_dot() {
        for name in ["relay.example.org", "Relay.Example.ORG"] {
            assert_eq!(constrained_ca(&certificate(0x30, &[constrained(&[dns(name)])]), "relay.example.org", None), Ok(()), "{name}");
        }
        // A leading dot permits only the names under the host, not the host (RFC 5280), and is not "exactly".
        let dotted = certificate(0x30, &[constrained(&[dns(".relay.example.org")])]);
        assert!(constrained_ca(&dotted, "relay.example.org", None).is_err());
    }

    #[test]
    fn a_ca_read_by_hand_still_needs_each_check() {
        let host = "relay.example.org";
        let names = |subtrees: &[Vec<u8>]| extension(NAME_CONSTRAINTS, Some(0xff), &name_constraints(0xa0, subtrees));
        let basic = extension(BASIC_CONSTRAINTS, Some(0xff), CA_PATHLEN_ZERO);
        let good = constrained(&[dns("relay.example.org")]);
        let mut subtree_with_a_minimum = tlv(0x82, b"relay.example.org");
        subtree_with_a_minimum.extend(tlv(0x80, &[0]));
        for (label, ca) in [
            ("the to-be-signed part is not a SEQUENCE", certificate(0x31, std::slice::from_ref(&good))),
            ("two extension lists", certificate(0x30, &[good.clone(), good.clone()])),
            (
                "name constraints marked FALSE in the flag",
                certificate(0x30, &[vec![basic.clone(), extension(NAME_CONSTRAINTS, Some(0x00), &name_constraints(0xa0, &[dns("relay.example.org")]))]]),
            ),
            ("name constraints twice", certificate(0x30, &[vec![basic.clone(), names(&[dns("relay.example.org")]), names(&[dns("relay.example.org")])]])),
            ("only an excluded subtree", certificate(0x30, &[vec![basic.clone(), extension(NAME_CONSTRAINTS, Some(0xff), &name_constraints(0xa1, &[dns("relay.example.org")]))]])),
            ("an email domain", certificate(0x30, &[constrained(&[tlv(0x30, &tlv(0x81, b"relay.example.org"))])])),
            ("a subtree that is a SET", certificate(0x30, &[constrained(&[tlv(0x31, &tlv(0x82, b"relay.example.org"))])])),
            ("a subtree with a minimum", certificate(0x30, &[constrained(&[tlv(0x30, &subtree_with_a_minimum)])])),
        ] {
            assert!(constrained_ca(&ca, host, None).is_err(), "{label}");
        }
        assert_eq!(constrained_ca(&certificate(0x30, &[good]), host, None), Ok(()), "the same CA without the fault");
    }

    #[test]
    fn a_key_of_exactly_one_block_is_used_as_it_is() {
        assert_eq!(hex(&hmac_sha256(&[b'k'; 64], b"m")), "3b7a8d453e76edb519238a515105a57508d0f169f480ebeee120a9e7803289fa");
        assert_eq!(hex(&hmac_sha256(&[b'k'; 65], b"m")), "c2d7d4c2256ddb097409ec0c67e1d58fa1a007fc6932cac0d892a525d08af7cc");
    }

    #[test]
    fn a_code_is_eight_digits_exactly() {
        for bad in ["123456789", "1234567a", "1234567"] {
            assert_eq!(parse_code(bad), None, "{bad}");
        }
    }

    /// `verify` on the good bundle with `key` set to `value`.
    fn verify_with(key: &str, value: &str, node_id: &str) -> Result<Bundle, String> {
        let nonce = "ab".repeat(16);
        let mut json: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
        json[key] = serde_json::Value::String(value.to_string());
        let text = json.to_string();
        verify("12345678", &nonce, &answer("12345678", &nonce, &text), node_id)
    }

    #[test]
    fn an_unsafe_management_or_relay_host_is_refused_with_its_rule() {
        let own = format!("ragon-{NODE_ID}.netbird.selfhosted");
        let management = [
            (own.as_str(), "starts with ragon-"),
            ("mightling-abc.example.org", "starts with ragon- or mightling-"),
            ("netbird.selfhosted", "is the overlay domain"),
            ("vpn.netbird.selfhosted", "lies under the overlay domain"),
            ("VPN.NetBird.Selfhosted.", "lies under the overlay domain"),
            ("selfhosted", "single label"),
            ("localhost", "single label"),
            ("203.0.113.7", "IP address"),
            ("b\u{fc}cher.NetBird.Selfhosted", "lies under the overlay domain"),
            ("[2001:db8::1]", "IP address"),
            ("ragon-x.example.org", "starts with ragon-"),
        ];
        for (host, rule) in management {
            let url = format!("https://{host}:443");
            let refused = verify_with("management_url", &url, NODE_ID).unwrap_err();
            assert!(refused.contains("the management host") && refused.contains(rule) && refused.contains("nothing was installed"), "{host}: {refused}");
        }
        let relay = [
            ("rels://relay.netbird.selfhosted:33080", "lies under the overlay domain"),
            ("rels://selfhosted:33080", "single label"),
            ("rels://mightling-1.example.org:33080", "starts with"),
            ("rels://198.51.100.9:33080", "IP address"),
            ("rels://[::1]:33080", "IP address"),
            ("rels://relay:33080", "single label"),
        ];
        for (address, rule) in relay {
            let refused = verify_with("relay", address, NODE_ID).unwrap_err();
            assert!(refused.contains("the relay host") && refused.contains(rule), "{address}: {refused}");
        }
        // The bundle's own overlay domain counts, besides the default one.
        let mut json: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
        json["overlay_domain"] = "mesh.example.org".into();
        json["overlay_name"] = format!("ragon-{NODE_ID}.mesh.example.org").into();
        json["management_url"] = "https://hub.mesh.example.org".into();
        assert!(parse_bundle(&json.to_string(), "", true).unwrap_err().contains("lies under the overlay domain mesh.example.org"));
        json["management_url"] = "https://example.org".into();
        assert!(parse_bundle(&json.to_string(), "", true).unwrap_err().contains("lies above the overlay domain mesh.example.org"));
        // A good FQDN, in capitals and with a trailing dot, is accepted.
        assert!(verify_with("management_url", "https://Relay.Example.Org.:443", NODE_ID).is_ok());
        assert!(verify_with("relay", "rels://RELAY.example.org.:33080", NODE_ID).is_ok());
    }

    #[test]
    fn a_relay_or_management_address_that_does_not_parse_is_refused_not_skipped() {
        // A CA permitting the whole overlay domain, and a relay whose port does not parse: the
        // relay host must not slip past the host rule into the CA check.
        let wide = certificate(0x30, &[constrained(&[dns("relay.example.org"), dns("netbird.selfhosted")])]);
        let mut json: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
        json["ca"] = wide.clone().into();
        for relay in ["rels://netbird.selfhosted:notaport", "rels://netbird.selfhosted:", "rels://netbird.selfhosted:33080x", "rels://netbird.selfhosted:99999999999", "rels://:33080", "rels://[::1", "https://netbird.selfhosted:33080", "netbird.selfhosted:33080"] {
            json["relay"] = relay.into();
            let refused = parse_bundle(&json.to_string(), "", false).unwrap_err();
            assert!(refused.contains("the relay") && refused.contains("nothing was installed"), "{relay}: {refused}");
        }
        for management in ["https://relay.example.org:port", "https://relay.example.org:", "https://:443"] {
            json["relay"] = "rels://relay.example.org:33080".into();
            json["management_url"] = management.into();
            let refused = parse_bundle(&json.to_string(), "", false).unwrap_err();
            assert!(refused.contains("the management address"), "{management}: {refused}");
        }
        // With a relay that does parse, the overlay-domain CA is refused by the CA check (spec §4.1).
        let refused = constrained_ca(&wide, "relay.example.org", Some("relay.example.org")).unwrap_err();
        assert!(refused.contains("permits") && refused.contains("netbird.selfhosted"), "{refused}");
        json["management_url"] = "https://relay.example.org:443".into();
        // And an overlay-domain relay host with a good port is refused by the host rule.
        json["relay"] = "rels://relay.netbird.selfhosted:33080".into();
        assert!(parse_bundle(&json.to_string(), "", false).unwrap_err().contains("the relay host"));
    }

    #[test]
    fn a_refused_host_installs_nothing_on_either_rejoin() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(ragon_node_locator::NODE_FILE);
        std::fs::write(&file, serde_json::json!({"node": NODE_ID}).to_string()).unwrap();
        let before = std::fs::read_to_string(&file).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
        value["gate_ca"] = GOOD_CA.into();
        let good = parse_bundle(&value.to_string(), "", true).unwrap();
        for url in ["https://203.0.113.7", "https://hub.netbird.selfhosted", "https://localhost"] {
            value["management_url"] = url.into();
            assert!(parse_bundle(&value.to_string(), "", true).is_err(), "{url}");
            let mut bad = good.clone();
            bad.management_url = url.to_string();
            let refused = pin_only_rejoin(home.path(), &bad).unwrap_err();
            assert!(refused.contains("nothing was installed"), "{url}: {refused}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        assert!(!crate::auth::pin::path(home.path(), NODE_ID).exists(), "no pin was written");
    }

    #[test]
    fn an_empty_or_short_proof_is_no_proof() {
        let nonce = "ab".repeat(16);
        let text = bundle_text();
        let mac = server_mac("12345678", &nonce, &text);
        for wrong in ["", &mac[..32], &mac[..63]] {
            let answer = serde_json::json!({"bundle": text, "mac": wrong});
            assert!(verify("12345678", &nonce, &answer, NODE_ID).unwrap_err().contains("does not prove the code"), "{wrong:?}");
        }
        let upper = serde_json::json!({"bundle": text, "mac": mac.to_ascii_uppercase()});
        assert!(verify("12345678", &nonce, &upper, NODE_ID).is_ok(), "a proof in capitals");
    }

    #[test]
    fn verify_accepts_what_only_differs_in_form() {
        assert!(verify_with("node", NODE_ID, "").is_ok(), "no node browsed: any node's bundle");
        let upper = format!("RAGON-{}.NETBIRD.SELFHOSTED", NODE_ID.to_ascii_uppercase());
        assert_eq!(verify_with("overlay_name", &upper, NODE_ID).unwrap().overlay_name, format!("ragon-{NODE_ID}.netbird.selfhosted"));
    }

    #[test]
    fn verify_refuses_each_field_on_its_own() {
        let own = format!("ragon-{NODE_ID}");
        let cases = [
            ("overlay_domain", "evil.example".to_string(), "not the node's own overlay name"),
            ("overlay_domain", "d.selfhosted".to_string(), "not the node's own overlay name"),
            ("overlay_name", format!("{own}.evil.example"), "not the node's own overlay name"),
            ("management_url", "https://".to_string(), "is refused"),
            ("management_url", "https://evil.example/.relay.example.org".to_string(), "is not an HTTPS URL"),
            ("ca", format!("-----END CERTIFICATE-----\n{GOOD_CA}"), "is not one certificate"),
            ("ca", format!("{GOOD_CA}\n-----"), "is not one certificate"),
            ("ca", GOOD_CA.replacen('\n', "\n-----BEGIN PRIVATE KEY-----\n", 1), "is not one certificate"),
            ("setup_key", String::new(), "setup key in the bundle is malformed"),
            ("setup_key", "A1B2_C3D4".to_string(), "setup key in the bundle is malformed"),
        ];
        for (key, value, error) in cases {
            let refused = verify_with(key, &value, NODE_ID).unwrap_err();
            assert!(refused.contains(error), "{key}={value:?}: {refused}");
        }
    }

    #[test]
    fn the_command_line_requires_the_full_pairing_code() {
        let args = |line: &str| line.split(' ').map(str::to_string).collect::<Vec<_>>();
        let pin = "A".repeat(43);
        assert_eq!(
            Request::from_args(&args(&format!(
                "join --code=1234-5678.{pin} --node fixture"
            ))),
            Request::Join {
                code: format!("12345678.{pin}"),
                node: Some("fixture".into())
            }
        );
        for bad in [
            "join",
            "join --code not-digits.bad",
            "join --code 12345678.!!!",
            "leave --code 12345678",
        ] {
            assert_eq!(Request::from_args(&args(bad)), Request::Usage, "{bad}");
        }
    }

    #[test]
    fn the_eight_digits_of_an_older_node_do_not_start_a_join() {
        for line in [["--code", "12345678"].as_slice(), &["--code=1234-5678"]] {
            let args: Vec<String> = ["join"].iter().chain(line).map(|word| word.to_string()).collect();
            let request = Request::from_args(&args);
            assert!(!matches!(request, Request::Join { .. }), "a join needs the full pairing code");
            assert_ne!(request, Request::Usage, "the refusal says what to do");
        }
    }

    #[test]
    fn a_code_cut_short_after_the_dot_asks_for_the_full_code() {
        for line in [
            ["--code", "12345678."].as_slice(),
            &["--code", "1234-5678."],
            &["--code", "12345678.bad"],
            &["--code=1234-5678.abcd-efgh"],
            &["--code=12345678.ABCDEFGHIJKLMNOPQRSTUVWX123456"],
        ] {
            let args: Vec<String> = ["join"]
                .iter()
                .chain(line)
                .map(|word| word.to_string())
                .collect();
            assert_eq!(Request::from_args(&args), Request::ShortCode, "{line:?}");
        }
    }

    #[test]
    fn the_ca_goes_into_each_systems_own_store() {
        let ca = Path::new("/home/u/.ragon/remote/node-ca-7c1e0c7a.crt");
        let debian = trust_commands("linux", ca, NODE_ID, Some("update-ca-certificates")).unwrap();
        assert_eq!(debian[0].last().unwrap(), "/usr/local/share/ca-certificates/ragon-node-7c1e0c7a.crt");
        assert_eq!(debian[1], vec!["sudo", "update-ca-certificates"]);
        let fedora = trust_commands("linux", ca, NODE_ID, Some("update-ca-trust")).unwrap();
        assert!(fedora[0].last().unwrap().starts_with("/etc/pki/ca-trust/source/anchors/"));
        let mac = trust_commands("darwin", ca, NODE_ID, None).unwrap();
        assert_eq!(mac[0][..6], ["sudo", "security", "add-trusted-cert", "-d", "-r", "trustRoot"]);
        assert!(mac[0].contains(&"/Library/Keychains/System.keychain".to_string()));
        let windows = trust_commands("windows", ca, NODE_ID, None).unwrap();
        assert_eq!(windows[0][..4], [ragon_safegit::programs::system("certutil.exe").display().to_string().as_str(), "-addstore", "-f", "Root"]);
        assert!(trust_commands("linux", ca, NODE_ID, None).is_err());
    }

    #[test]
    fn every_supported_client_archive_is_pinned() {
        for os in ["linux", "darwin", "windows"] {
            for arch in ["amd64", "arm64"] {
                let (url, sha) = client_archive(os, arch).expect("pinned");
                assert!(url.ends_with(&format!("netbird_0.80.0_{os}_{arch}.tar.gz")), "{url}");
                assert_eq!(sha.len(), 64);
            }
        }
        assert_eq!(client_archive("freebsd", "amd64"), None);
    }

    #[test]
    fn the_binary_comes_out_of_the_archive_by_name() {
        let mut tar = Vec::new();
        for (name, data) in [("LICENSE", b"text".to_vec()), ("netbird", b"\x7fELF client".to_vec())] {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            let size = format!("{:011o}\0", data.len());
            header[124..136].copy_from_slice(size.as_bytes());
            header[156] = b'0';
            tar.extend_from_slice(&header);
            tar.extend_from_slice(&data);
            tar.resize(tar.len().div_ceil(512) * 512, 0);
        }
        tar.extend_from_slice(&[0u8; 1024]);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        let data = gz.finish().unwrap();
        assert_eq!(file_from_tar_gz(&data, "netbird"), Some(b"\x7fELF client".to_vec()));
        assert_eq!(file_from_tar_gz(&data, "netbird.exe"), None);
    }

    #[test]
    fn unix_installs_root_owned_and_windows_into_program_files() {
        let linux = install_commands("linux", Path::new("/tmp/x/netbird")).unwrap();
        assert_eq!(linux, vec![vec!["sudo", "install", "-m", "0755", "/tmp/x/netbird", "/usr/local/bin/netbird"]]);
        let windows = install_commands("windows", Path::new("C:\\t\\netbird.exe")).unwrap();
        assert_eq!(windows.len(), 3);
        // The folder may be there from a join that stopped part way.
        assert_eq!(windows[0][..5], [ragon_safegit::programs::system("cmd.exe").display().to_string().as_str(), "/C", "if", "not", "exist"]);
        assert!(windows[0][5].ends_with("\\Ragon\\NetBird") && windows[0][6] == "mkdir" && windows[0][7] == windows[0][5], "{:?}", windows[0]);
        // wintun first, the client last: the client is what a later join takes for an installation.
        assert_eq!(windows[1][..4], [ragon_safegit::programs::system("cmd.exe").display().to_string().as_str(), "/C", "copy", "/Y"]);
        assert!(windows[1][4].ends_with("wintun.dll"), "{:?}", windows[1]);
        assert!(windows[1][5].ends_with("\\Ragon\\NetBird\\wintun.dll"), "{:?}", windows[1]);
        assert_eq!(windows[2][..5], [ragon_safegit::programs::system("cmd.exe").display().to_string().as_str(), "/C", "copy", "/Y", "C:\\t\\netbird.exe"]);
        assert!(windows[2][5].ends_with("\\Ragon\\NetBird\\netbird.exe"), "{:?}", windows[2]);
    }

    #[test]
    fn the_service_is_installed_and_started_only_as_far_as_it_is_missing() {
        let client = "C:\\Program Files\\Ragon\\NetBird\\netbird.exe";
        let ours = Client::Ours(client.to_string());
        let step = |verb: &str| vec![client.to_string(), "service".to_string(), verb.to_string()];
        assert_eq!(service_steps("windows", &ours, ServiceState::Missing, false).unwrap(), vec![step("install"), step("start")]);
        assert_eq!(service_steps("windows", &ours, ServiceState::Stopped, false).unwrap(), vec![step("start")]);
        assert!(service_steps("windows", &ours, ServiceState::Running, false).unwrap().is_empty());
        assert_eq!(service_steps("windows", &ours, ServiceState::Running, true).unwrap(), vec![step("stop"), step("start")], "it reads the trust store at its start only");
        assert_eq!(service_steps("windows", &ours, ServiceState::Stopped, true).unwrap(), vec![step("start")]);
        let linux = service_steps("linux", &Client::Ours("/usr/local/bin/netbird".into()), ServiceState::Missing, false).unwrap();
        assert_eq!(linux.len(), 2);
        assert_eq!(linux[0][linux[0].len() - 3..], ["/usr/local/bin/netbird", "service", "install"]);
        assert_eq!(linux[1][linux[1].len() - 3..], ["/usr/local/bin/netbird", "service", "start"]);
        for other in [Client::Registered("D:\\tools\\netbird.exe".into()), Client::OnPath("/opt/nb/netbird".into())] {
            assert!(service_steps("windows", &other, ServiceState::Stopped, false).unwrap_err().contains("does not start it with privileges"));
            assert!(service_steps("linux", &other, ServiceState::Missing, false).is_err());
            for new_roots in [false, true] {
                assert!(service_steps("linux", &other, ServiceState::Running, new_roots).unwrap().is_empty());
            }
        }
    }

    /// A PE header for `machine` (0x8664 amd64, 0xaa64 arm64), as `pe_arch` reads it.
    fn pe(machine: u16) -> Vec<u8> {
        let mut pe = vec![0u8; 0x200];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        pe
    }

    /// The selection path on real files: a CLI on PATH, a daemon somewhere else, the fixed folder.
    /// The registered daemon decides; only ragon's own folder is ever repaired; PATH never wins
    /// where the service manager answers.
    #[test]
    fn the_registered_daemon_decides_which_client_and_which_wintun() {
        let dir = std::env::temp_dir().join(format!("ragon-choose-{}", std::process::id()));
        let (cli_dir, daemon_dir, fixed_dir) = (dir.join("cli"), dir.join("daemon"), dir.join("Ragon").join("NetBird"));
        for folder in [&cli_dir, &daemon_dir, &fixed_dir] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let file = |folder: &Path, machine: u16| {
            let path = folder.join("netbird.exe");
            std::fs::write(&path, pe(machine)).unwrap();
            std::fs::write(folder.join("wintun.dll"), b"MZ").unwrap();
            path.display().to_string()
        };
        let (cli, daemon, fixed) = (file(&cli_dir, 0x8664), file(&daemon_dir, 0xaa64), file(&fixed_dir, 0xaa64));
        let facts = |registered: Option<&str>, fixed: Option<&str>| ClientFacts {
            fixed: fixed.map(str::to_string),
            registered: registered.map(|program| Registered::Program(program.to_string())).unwrap_or_default(),
            resolves_services: true,
            on_path: Some(cli.clone()),
            elevated: false,
        };
        // Another install's service: it is the client, and its folder is not ragon's to repair.
        let other = choose_client("windows", &facts(Some(&daemon), Some(&fixed))).unwrap().unwrap();
        assert_eq!(other, Client::Registered(daemon.clone()));
        assert_eq!(wintun_repair("windows", &other), Ok(None));
        assert!(service_steps("windows", &other, ServiceState::Stopped, false).is_err());
        // Ragon's service (the same path in another case): the repair goes to the daemon's folder.
        let ours = choose_client("windows", &facts(Some(&fixed.to_uppercase()), Some(&fixed))).unwrap().unwrap();
        assert_eq!(ours, Client::Ours(fixed.clone()));
        assert_eq!(wintun_repair("windows", &ours), Ok(Some("arm64")), "the daemon's architecture, not the PATH CLI's");
        assert_eq!(wintun_command(Path::new("staged.dll"), ours.path())[5], fixed_dir.join("wintun.dll").display().to_string());
        // Another architecture's DLL there is replaced too; the pinned one for the daemon's is kept.
        std::fs::write(fixed_dir.join("wintun.dll"), pe(0x8664)).unwrap();
        assert_eq!(wintun_repair("windows", &ours), Ok(Some("arm64")));
        // No service yet: ragon's own client, else a fresh install; never the PATH one.
        assert_eq!(choose_client("windows", &facts(None, Some(&fixed))).unwrap(), Some(Client::Ours(fixed.clone())));
        assert_eq!(choose_client("windows", &facts(None, None)).unwrap(), None);
        assert_eq!(choose_client("linux", &facts(None, None)).unwrap(), None);
        // Where the service manager cannot be asked, a PATH client is used, but never elevated.
        let unresolved = ClientFacts { resolves_services: false, ..facts(None, None) };
        assert_eq!(choose_client("darwin", &unresolved).unwrap(), Some(Client::OnPath(cli.clone())));
        assert!(choose_client("darwin", &ClientFacts { elevated: true, ..unresolved }).unwrap_err().contains("without sudo"));
        // The PATH CLI's folder was never a target.
        assert_eq!(std::fs::read(cli_dir.join("wintun.dll")).unwrap(), b"MZ");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// rv5 W1, through fact collection: a service is registered, but its program cannot be
    /// resolved (it is not there, or its ImagePath does not expand), while ragon's own client sits
    /// at the fixed path with a broken wintun and another client is on PATH. The join refuses: it
    /// neither takes the fixed client for the daemon nor repairs its DLL.
    #[test]
    fn an_unresolved_service_record_is_never_taken_for_no_service() {
        let dir = std::env::temp_dir().join(format!("ragon-unresolved-{}", std::process::id()));
        let (cli_dir, fixed_dir) = (dir.join("cli"), dir.join("Ragon").join("NetBird"));
        for folder in [&cli_dir, &fixed_dir] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("netbird.exe"), pe(0x8664)).unwrap();
            std::fs::write(folder.join("wintun.dll"), b"MZ").unwrap();
        }
        let fixed = fixed_dir.join("netbird.exe").display().to_string();
        let cli = cli_dir.join("netbird.exe").display().to_string();
        let gone = dir.join("other").join("netbird.exe").display().to_string();
        let records = [
            Registered::Program(gone.clone()),
            registered_from_image_path("REG_EXPAND_SZ", "\"%RAGON_TEST_UNSET_ROOT%\\NetBird\\netbird.exe\" service run", |_| None),
            registered_from_image_path("REG_MULTI_SZ", "C:\\x\\netbird.exe", |_| None),
        ];
        for record in records {
            for os in ["windows", "linux"] {
                let facts = ClientFacts::gather(os, record.clone(), fixed.clone(), Some(cli.clone()), false);
                assert!(matches!(facts.registered, Registered::Unresolved(_)), "{os}: {facts:?}");
                assert_eq!(facts.fixed.as_deref(), Some(fixed.as_str()), "ragon's client is there");
                let refused = choose_client(os, &facts).unwrap_err();
                assert!(refused.contains("not clear") && refused.contains("repairs and starts nothing"), "{refused}");
                // Linux: the state is not asked of systemd for a record it cannot resolve.
                if os == "linux" {
                    assert!(service_state(os, &Client::Ours(fixed.clone()), &facts).is_err());
                }
            }
        }
        // The same through Linux's real record: unit files on disk, one unreadable, one naming a
        // program that is not there, one with no ExecStart.
        let units = dir.join("units");
        std::fs::create_dir_all(units.join("netbird.service")).unwrap();
        assert!(matches!(registered_in_units(&[units.as_path()]), Registered::Unresolved(why) if why.contains("netbird.service")));
        std::fs::remove_dir(units.join("netbird.service")).unwrap();
        // A unit names a Linux path, whatever the test host: one that is on no host.
        std::fs::write(units.join("netbird.service"), "[Service]\nExecStart=/nonexistent/ragon-test/netbird service run\n").unwrap();
        let facts = ClientFacts::gather("linux", registered_in_units(&[units.as_path()]), fixed.clone(), None, false);
        assert!(matches!(&facts.registered, Registered::Unresolved(why) if why.contains("is not there")), "{facts:?}");
        assert!(choose_client("linux", &facts).is_err());
        std::fs::write(units.join("netbird.service"), "[Service]\nType=simple\n").unwrap();
        assert!(matches!(registered_in_units(&[units.as_path()]), Registered::Unresolved(_)));
        // Nothing was repaired.
        for folder in [&cli_dir, &fixed_dir] {
            assert_eq!(std::fs::read(folder.join("wintun.dll")).unwrap(), b"MZ");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The service step's guard on the live path: the registration read again after the download
    /// and the wintun repair must name the client chosen before them. Another program registered
    /// meanwhile, a record left unclear, a placed client turned into someone else's service or a
    /// client gone each stop the join before any service step.
    #[test]
    fn a_registration_that_changed_during_the_join_stops_it_before_a_service_step() {
        let fixed = "C:\\Program Files\\Ragon\\NetBird\\netbird.exe";
        let other = "D:\\Other\\netbird.exe";
        let facts = |registered: Registered, placed: bool| ClientFacts {
            fixed: placed.then(|| fixed.to_string()),
            registered,
            resolves_services: true,
            on_path: None,
            elevated: true,
        };
        let ours = Client::Ours(fixed.to_string());
        assert_eq!(reconfirm_client("windows", &ours, &facts(Registered::Absent, true)), Ok(()), "placed, no service yet: install it");
        assert_eq!(reconfirm_client("windows", &ours, &facts(Registered::Program(fixed.to_ascii_lowercase()), true)), Ok(()), "case on Windows");
        let replaced = reconfirm_client("windows", &ours, &facts(Registered::Program(other.to_string()), true)).unwrap_err();
        assert!(replaced.contains(other) && replaced.contains("changed during the join"), "{replaced}");
        assert!(reconfirm_client("windows", &ours, &facts(Registered::Unresolved("ImagePath unreadable".into()), true)).unwrap_err().contains("not clear"));
        assert!(reconfirm_client("windows", &ours, &facts(Registered::Absent, false)).unwrap_err().contains("no longer"));
        let theirs = Client::Registered(other.to_string());
        assert_eq!(reconfirm_client("windows", &theirs, &facts(Registered::Program(other.to_string()), true)), Ok(()));
        assert!(reconfirm_client("windows", &theirs, &facts(Registered::Absent, true)).is_err(), "their service gone, ours placed: not the chosen client");
        assert!(reconfirm_client("linux", &Client::Ours("/usr/bin/netbird".into()), &facts(Registered::Program("/opt/x/netbird".into()), false)).is_err());
    }

    /// The registration and the service manager's state must describe one identified service
    /// before any service step: a placed client with no record but a stopped (or running) service
    /// is refused, as is a record that appeared, changed or went between the reads, and a record
    /// whose service is gone. macOS, with no record to compare, is left to the client's own status.
    #[test]
    fn a_service_step_needs_the_record_and_the_state_to_agree() {
        let fixed = "C:\\Program Files\\Ragon\\NetBird\\netbird.exe";
        let facts = |registered: Registered, resolves_services: bool| ClientFacts {
            fixed: Some(fixed.to_string()),
            registered,
            resolves_services,
            on_path: None,
            elevated: true,
        };
        let ours = Registered::Program(fixed.to_string());
        let absent = facts(Registered::Absent, true);
        assert_eq!(service_pair(&absent, ServiceState::Missing, &Registered::Absent), Ok(()), "nothing registered, no service: install");
        let stopped = service_pair(&absent, ServiceState::Stopped, &Registered::Absent).unwrap_err();
        assert!(stopped.contains("no registration names its program"), "{stopped}");
        assert!(service_pair(&absent, ServiceState::Running, &Registered::Absent).is_err());
        let appeared = service_pair(&absent, ServiceState::Stopped, &ours).unwrap_err();
        assert!(appeared.contains("changed while its state was read"), "{appeared}");
        assert!(service_pair(&absent, ServiceState::Missing, &ours).is_err(), "registered right after: not the pair that was read");
        let registered = facts(ours.clone(), true);
        assert_eq!(service_pair(&registered, ServiceState::Stopped, &ours), Ok(()));
        assert_eq!(service_pair(&registered, ServiceState::Running, &ours), Ok(()));
        assert!(service_pair(&registered, ServiceState::Missing, &ours).unwrap_err().contains("being removed"));
        assert!(service_pair(&registered, ServiceState::Stopped, &Registered::Program("D:\\Other\\netbird.exe".into())).is_err());
        assert!(service_pair(&registered, ServiceState::Stopped, &Registered::Absent).is_err(), "gone between the reads");
        assert_eq!(service_pair(&facts(Registered::Absent, false), ServiceState::Stopped, &Registered::Absent), Ok(()), "macOS");
    }

    /// Ragon's own client is under the machine's Program Files folder as the registry records it,
    /// whatever the joining process's ProgramFiles says.
    #[test]
    fn ragons_client_is_under_the_machines_program_files_not_the_joins_variable() {
        assert_eq!(client_path_under("D:\\Apps"), "D:\\Apps\\Ragon\\NetBird\\netbird.exe");
        assert_eq!(client_path_under("D:\\Apps\\"), "D:\\Apps\\Ragon\\NetBird\\netbird.exe");
        // Each test runs in a child process of its own, so the variable is this test's alone.
        unsafe { std::env::set_var("ProgramFiles", "Z:\\Elsewhere") };
        let ours = windows_client_path().unwrap();
        assert!(!ours.starts_with("Z:"), "{ours}");
        assert!(!installs_here("windows", "Z:\\Elsewhere\\Ragon\\NetBird\\netbird.exe"));
        assert!(installs_here("windows", &ours));
        #[cfg(windows)]
        assert_eq!(ours, client_path_under(&machine_program_files().unwrap()));
    }

    /// The ImagePath's variables come from the system's own records, never from the joining
    /// process: `system_root` here differs from this process's SystemRoot, and the result follows
    /// the system. A name that is not the system folder, its drive or a system variable (the temp
    /// folder, a user's profile, ProgramFiles, which the service manager's environment does not
    /// promise) leaves the program unresolved, so no file found through it is taken for the daemon.
    #[test]
    fn an_image_path_expands_from_the_systems_own_values_not_the_joins_environment() {
        let environment = |name: &str| match name {
            "NB_ROOT" => Some((false, "D:\\nb".to_string())),
            "NB_NESTED" => Some((true, "%SystemDrive%\\nb2".to_string())),
            "NB_USERS" => Some((true, "%USERPROFILE%\\nb".to_string())),
            _ => None,
        };
        let var = |name: &str| system_variable(name, Some("E:\\Win"), &environment);
        let program = |p: &str| Registered::Program(p.to_string());
        let image = |line: &str| registered_from_image_path("REG_EXPAND_SZ", line, var);
        assert_eq!(image("%SystemRoot%\\..\\nb\\netbird.exe service run"), program("E:\\Win\\..\\nb\\netbird.exe"));
        assert_eq!(image("%windir%\\nb\\netbird.exe"), program("E:\\Win\\nb\\netbird.exe"));
        assert_eq!(image("%SYSTEMDRIVE%\\nb\\netbird.exe"), program("E:\\nb\\netbird.exe"));
        assert_eq!(image("%NB_ROOT%\\netbird.exe"), program("D:\\nb\\netbird.exe"));
        assert_eq!(image("%NB_NESTED%\\netbird.exe"), program("E:\\nb2\\netbird.exe"));
        for unknown in ["%TEMP%\\netbird.exe", "%USERPROFILE%\\netbird.exe", "%ProgramFiles%\\Netbird\\netbird.exe", "%NB_USERS%\\netbird.exe"] {
            assert!(matches!(image(unknown), Registered::Unresolved(_)), "{unknown}");
        }
        // Without the system folder on record nothing expands from it.
        assert_eq!(system_variable("SystemRoot", None, &environment), None);
        assert_eq!(system_variable("SystemRoot", Some("Windows"), &environment), None, "not an absolute folder");
    }

    /// The service manager's own record and numbers, read without running any NetBird client: the
    /// ImagePath by its registry type (a REG_EXPAND_SZ expanded as the service manager expands it),
    /// the state by its SCM number, systemd's words, and the unit files on disk.
    #[test]
    fn the_registered_program_and_its_state_come_from_the_service_manager() {
        let env = |name: &str| match name.to_ascii_lowercase().as_str() {
            "programfiles" => Some("C:\\Program Files".to_string()),
            "systemdrive" => Some("C:".to_string()),
            _ => None,
        };
        let line = "\"C:\\Program Files\\Netbird\\netbird.exe\" service run --config \"C:\\ProgramData\\Netbird\\config.json\" --log-level info";
        let program = |p: &str| Registered::Program(p.to_string());
        assert_eq!(registered_from_image_path("REG_SZ", line, env), program("C:\\Program Files\\Netbird\\netbird.exe"));
        assert_eq!(registered_from_image_path("REG_EXPAND_SZ", line, env), program("C:\\Program Files\\Netbird\\netbird.exe"), "nothing to expand");
        assert_eq!(
            registered_from_image_path("REG_EXPAND_SZ", "\"%ProgramFiles%\\Ragon\\NetBird\\netbird.exe\" service run", env),
            program("C:\\Program Files\\Ragon\\NetBird\\netbird.exe")
        );
        assert_eq!(registered_from_image_path("REG_EXPAND_SZ", "%SystemDrive%\\nb\\netbird.exe service run", env), program("C:\\nb\\netbird.exe"));
        // A REG_SZ is literal: its %...% is not expanded, and is not an absolute program.
        assert!(matches!(registered_from_image_path("REG_SZ", "%SystemDrive%\\nb\\netbird.exe", env), Registered::Unresolved(_)));
        assert!(matches!(registered_from_image_path("REG_EXPAND_SZ", "%NoSuchRoot%\\netbird.exe", env), Registered::Unresolved(why) if why.contains("NoSuchRoot")));
        assert!(matches!(registered_from_image_path("REG_EXPAND_SZ", "C:\\50%\\netbird.exe", env), Registered::Unresolved(_)), "an unclosed %");
        assert!(matches!(registered_from_image_path("REG_DWORD", "", env), Registered::Unresolved(why) if why.contains("REG_DWORD")));
        assert!(matches!(registered_from_image_path("REG_SZ", "netbird.exe service run", env), Registered::Unresolved(_)), "a relative program");
        assert_eq!(registered_from_image_path("REG_SZ", "\\\\server\\share\\netbird.exe", env), program("\\\\server\\share\\netbird.exe"));
        assert_eq!(registered_from_image_path("REG_EXPAND_SZ", "C:\\100%%\\netbird.exe", env), program("C:\\100%\\netbird.exe"));
        // The SCM's numbers, never its labels.
        assert_eq!(state_from_scm(4), Ok(ServiceState::Running));
        assert_eq!(state_from_scm(1), Ok(ServiceState::Stopped));
        for pending in [2, 3, 5, 6, 7, 99] {
            assert!(state_from_scm(pending).is_err(), "{pending}");
        }
        assert_eq!(state_from_is_active(Some(0), "active\n"), Ok(ServiceState::Running));
        assert_eq!(state_from_is_active(Some(3), "inactive\n"), Ok(ServiceState::Stopped));
        assert_eq!(state_from_is_active(Some(3), "failed\n"), Ok(ServiceState::Stopped));
        assert!(state_from_is_active(Some(3), "activating\n").is_err());
        // The words and the exit status must agree: a unit systemd does not know (exit 4, `inactive`)
        // is neither stopped nor missing, and a word with the wrong status is not believed.
        assert!(state_from_is_active(Some(4), "inactive\n").unwrap_err().contains("daemon-reload"));
        assert!(state_from_is_active(Some(0), "inactive\n").is_err());
        assert!(state_from_is_active(Some(3), "active\n").is_err());
        assert!(state_from_is_active(None, "inactive\n").is_err());
        assert!(state_from_is_active(Some(1), "").is_err());
        assert_eq!(service_name("windows"), "Netbird");
        assert_eq!(service_name("linux"), "netbird");
        // A unit as NetBird's installer writes it, read from a unit folder on disk.
        let dir = std::env::temp_dir().join(format!("ragon-units-{}", std::process::id()));
        let (etc, lib) = (dir.join("etc"), dir.join("lib"));
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("netbird.service"), "[Unit]\nDescription=Netbird\n[Service]\nExecStart=/usr/bin/netbird \"service\" \"run\" \"--config\" \"/etc/netbird/config.json\"\nRestart=always\n").unwrap();
        assert_eq!(registered_in_units(&[etc.as_path(), lib.as_path()]), program("/usr/bin/netbird"));
        std::fs::write(etc.join("netbird.service"), "[Service]\nExecStart=-/usr/local/bin/netbird service run\n").unwrap();
        assert_eq!(registered_in_units(&[etc.as_path(), lib.as_path()]), program("/usr/local/bin/netbird"), "the more specific folder first");
        assert_eq!(registered_in_units(&[dir.join("none").as_path()]), Registered::Absent);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Linux's path: `systemctl is-active` run as a program. A systemctl that cannot run, or an
    /// answer that is not a settled state, is an error, never Missing (which would plan an install).
    #[cfg(unix)]
    #[test]
    fn a_systemd_state_that_cannot_be_read_is_an_error_not_missing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ragon-systemctl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let systemctl = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let state = |path: &Path| {
            for _ in 0..100 {
                match Command::new(path).output() {
                    Err(error) if error.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(20)),
                    _ => break,
                }
            }
            systemd_state(path, "netbird")
        };
        assert_eq!(state(&systemctl("active", "[ \"$1 $2\" = 'is-active netbird' ] && echo active")), Ok(ServiceState::Running));
        assert_eq!(state(&systemctl("inactive", "echo inactive; exit 3")), Ok(ServiceState::Stopped));
        assert!(state(&systemctl("starting", "echo activating; exit 3")).is_err());
        // What systemctl answers for a unit it has not loaded: `inactive`, exit 4.
        assert!(state(&systemctl("unknown", "echo inactive; exit 4")).unwrap_err().contains("daemon-reload"));
        assert!(state(&systemctl("crashed", "echo inactive; exit 1")).is_err());
        assert!(state(&dir.join("no-such-systemctl")).unwrap_err().contains("no-such-systemctl"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real systemctl, where there is one, for a unit it does not know: never Stopped (which
    /// would plan a start) and never Missing; with systemd running it answers exit 4, `inactive`.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_real_systemctl_for_a_unit_it_does_not_know_is_an_error() {
        let Some(systemctl) = ["/usr/bin/systemctl", "/bin/systemctl"].into_iter().map(Path::new).find(|p| p.is_file()) else {
            return;
        };
        let unit = format!("ragon-no-such-unit-{}", std::process::id());
        let out = Command::new(systemctl).args(["is-active", &unit]).output().unwrap();
        let why = systemd_state(systemctl, &unit).unwrap_err();
        if out.status.code() == Some(4) {
            assert!(why.contains("daemon-reload"), "{why}");
        }
    }

    /// macOS's path: the client's own `service status`, run as a program for a running, a stopped
    /// and a missing service (only ever unprivileged, see `choose_client`).
    #[cfg(unix)]
    #[test]
    fn without_a_service_manager_the_state_comes_from_the_clients_own_status_command() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ragon-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.display().to_string()
        };
        // A forked child of another test may still hold a script open for writing (ETXTBSY).
        let state = |path: &str| {
            for _ in 0..100 {
                match Command::new(path).arg("--version").output() {
                    Err(error) if error.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(20)),
                    _ => break,
                }
            }
            service_state("darwin", &Client::OnPath(path.to_string()), &ClientFacts::default())
        };
        assert_eq!(state(&client("running", "echo 'NetBird service status: Running'")), Ok(ServiceState::Running));
        assert_eq!(state(&client("stopped", "echo 'NetBird service status: Stopped'")), Ok(ServiceState::Stopped));
        assert_eq!(state(&client("missing", "echo 'the service is not installed' >&2; exit 1")), Ok(ServiceState::Missing));
        // Any other failure, or a client that cannot run, is an error: Missing would plan an install.
        assert!(state(&client("broken", "echo 'permission denied' >&2; exit 1")).is_err());
        assert!(service_state("darwin", &Client::OnPath(dir.join("absent").display().to_string()), &ClientFacts::default()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_client_architecture_comes_from_its_pe_header() {
        let header = |machine: u16| {
            let mut pe = vec![0u8; 0x100];
            pe[..2].copy_from_slice(b"MZ");
            pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
            pe[0x40..0x44].copy_from_slice(b"PE\0\0");
            pe[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
            pe
        };
        assert_eq!(pe_arch(&header(0x8664)), Some("amd64"));
        assert_eq!(pe_arch(&header(0xaa64)), Some("arm64"));
        assert_eq!(pe_arch(&header(0x014c)), None, "x86");
        assert_eq!(pe_arch(b"\x7fELF"), None);
        let mut far = header(0x8664);
        far[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(pe_arch(&far), None, "an offset past the end");
        assert_eq!(pe_arch(&[]), None);
    }

    #[test]
    fn wintun_is_pinned_for_the_pinned_windows_clients() {
        assert!(WINTUN_URL.starts_with("https://www.wintun.net/builds/wintun-0.14.1.zip"));
        assert_eq!(WINTUN_SHA256.len(), 64);
        for (os, arch, _) in CLIENT_ARCHIVES {
            if os == "windows" {
                assert_eq!(wintun_member(arch), Some(format!("wintun/bin/{arch}/wintun.dll")));
            }
        }
        assert_eq!(wintun_member("386"), None);
    }

    #[test]
    fn the_dll_comes_out_of_the_zip_by_its_path() {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, body) in [("wintun/bin/amd64/wintun.dll", &b"MZ amd64"[..]), ("wintun/bin/arm64/wintun.dll", &b"MZ arm64"[..])] {
            writer.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut writer, body).unwrap();
        }
        let data = writer.finish().unwrap().into_inner();
        assert_eq!(file_from_zip(&data, "wintun/bin/arm64/wintun.dll"), Some(b"MZ arm64".to_vec()));
        assert_eq!(file_from_zip(&data, "wintun/bin/x86/wintun.dll"), None);
        assert_eq!(file_from_zip(b"not a zip", "wintun/bin/amd64/wintun.dll"), None);
        // A stored member, as some tools write a DLL, and a truncated archive.
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("wintun/bin/amd64/wintun.dll", stored).unwrap();
        std::io::Write::write_all(&mut writer, b"MZ amd64 stored").unwrap();
        let stored = writer.finish().unwrap().into_inner();
        assert_eq!(file_from_zip(&stored, "wintun/bin/amd64/wintun.dll"), Some(b"MZ amd64 stored".to_vec()));
        assert_eq!(file_from_zip(&stored[..stored.len() - 30], "wintun/bin/amd64/wintun.dll"), None);
    }

    #[test]
    fn only_the_pinned_dll_of_the_clients_architecture_fits() {
        assert_eq!(WINTUN_DLLS.len(), 2);
        for (arch, sha) in WINTUN_DLLS {
            assert_eq!(sha.len(), 64, "{arch}");
            assert_eq!(wintun_member(arch), Some(format!("wintun/bin/{arch}/wintun.dll")));
        }
        assert!(!wintun_fits(b"", "amd64"));
        assert!(!wintun_fits(b"MZ", "arm64"));
        assert!(!wintun_fits(b"MZ", "386"));
        let dir = std::env::temp_dir().join(format!("ragon-wintun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let client = dir.join("netbird.exe");
        std::fs::write(&client, b"MZ").unwrap();
        assert!(wintun_needed(&client).is_err(), "not a PE client");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wintun_goes_beside_the_client_it_serves() {
        let command = wintun_command(Path::new("/tmp/r/wintun.dll"), "/opt/NetBird/netbird.exe");
        assert_eq!(command, [ragon_safegit::programs::system("cmd.exe").display().to_string().as_str(), "/C", "copy", "/Y", "/tmp/r/wintun.dll", "/opt/NetBird/wintun.dll"]);
        let command = wintun_command(Path::new("C:\\r\\wintun.dll"), "C:\\Program Files\\Ragon\\NetBird\\netbird.exe");
        assert_eq!(command[5], "C:\\Program Files\\Ragon\\NetBird\\wintun.dll");
    }

    #[test]
    fn up_uses_the_box_and_the_one_time_key_without_sudo() {
        let bundle = Bundle { management_url: "https://relay.example.org:443".into(), setup_key: "K".into(), ..Default::default() };
        let key_file = Path::new("/home/u/.ragon/remote-setup-key");
        assert_eq!(
            up_command("/usr/local/bin/netbird", &bundle, key_file),
            ["/usr/local/bin/netbird", "up", "--management-url", "https://relay.example.org:443", "--setup-key-file", "/home/u/.ragon/remote-setup-key"]
        );
    }

    #[test]
    fn the_key_file_is_private_and_holds_only_the_key() {
        let folder = std::env::temp_dir().join(format!("ragon-remote-key-{}", std::process::id()));
        let path = write_key_file(&folder, "K-1").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "K-1\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn advert(id: &str, name: &str, main: bool) -> Advert {
        Advert {
            dns_host: String::new(),
            node: Node { node: id.into(), name: name.into(), address: "192.168.50.5".into(), model_port: 8000, ..Node::default() },
            addresses: vec!["192.168.50.5".into()],
            proto: 1,
            state: "ready".into(),
            main,
            ..Advert::default()
        }
    }

    #[test]
    fn enrolment_needs_the_lan_and_a_clear_choice_of_node() {
        assert!(choose(&[], None, None).unwrap_err().contains("node's LAN"));
        let one = advert(NODE_ID, "gx10", true);
        assert_eq!(choose(std::slice::from_ref(&one), None, None).unwrap().node.name, "gx10");
        let two = [one.clone(), advert("aaaa1111", "spark", true)];
        assert!(choose(&two, None, None).is_err());
        assert_eq!(choose(&two, Some("spark"), None).unwrap().node.name, "spark");
        let remembered = Node { node: NODE_ID.into(), ..Node::default() };
        assert_eq!(choose(&two, None, Some(&remembered)).unwrap().node.name, "gx10");
        let speech = [one.clone(), advert("bbbb2222", "speech", false)];
        assert_eq!(choose(&speech, None, None).unwrap().node.name, "gx10", "one coding node among several");
        // A node of the primary's cluster is taken only when it is named.
        let cluster = [
            Advert { cluster: "office".into(), ..one.clone() },
            Advert { behind: true, ..advert("cccc3333", "spark", true) },
        ];
        assert_eq!(choose(&cluster, None, None).unwrap().node.name, "gx10");
        let joined = Node { node: "cccc3333".into(), ..Node::default() };
        assert_eq!(choose(&cluster, None, Some(&joined)).unwrap().node.name, "gx10");
        assert!(choose(&cluster[1..], None, None).unwrap_err().contains("not their primary"));
        assert_eq!(choose(&cluster, Some("office"), None).unwrap().node.name, "gx10");
        assert_eq!(choose(&cluster, Some("spark"), None).unwrap().node.name, "spark");
    }

    #[test]
    fn a_join_request_without_a_usable_code_or_with_a_stray_option_is_usage() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<String>>();
        assert_eq!(Request::from_args(&args(&[])), Request::Usage);
        assert_eq!(Request::from_args(&args(&["leave", "--code", "12345678"])), Request::Usage);
        assert_eq!(Request::from_args(&args(&["join"])), Request::Usage);
        assert_eq!(Request::from_args(&args(&["join", "--code"])), Request::Usage, "a flag with no value");
        assert_eq!(Request::from_args(&args(&["join", "--code", "1234"])), Request::Usage, "four digits");
        assert_eq!(Request::from_args(&args(&["join", "--code", "12345678", "--bogus"])), Request::Usage);
        let pin = "A".repeat(43);
        assert_eq!(
            Request::from_args(&args(&[
                "join",
                &format!("--code=1234-5678.{pin}"),
                "--node"
            ])),
            Request::Join {
                code: format!("12345678.{pin}"),
                node: None
            },
            "a --node with no value leaves the node unnamed"
        );
    }

    #[test]
    fn a_code_is_exactly_eight_ascii_digits_once_spaces_and_dashes_are_dropped() {
        assert_eq!(parse_code(" 1234 - 5678 ").as_deref(), Some("12345678"));
        assert_eq!(parse_code("1234567"), None, "seven digits");
        assert_eq!(parse_code("123456789"), None, "nine digits");
        assert_eq!(parse_code("1234abcd"), None, "letters");
        assert_eq!(parse_code(""), None);
        assert_eq!(parse_code("\u{0661}\u{0662}\u{0663}\u{0664}\u{0665}\u{0666}\u{0667}\u{0668}"), None, "non-ASCII digits");
    }

    #[test]
    fn der_refuses_every_malformed_length_and_tag() {
        // Truncated: the length promises more than is there.
        assert!(der(&[0x30, 0x05, 0x01]).is_err());
        // Nothing, or a tag with no length byte.
        assert!(der(&[]).is_err());
        assert!(der(&[0x30]).is_err());
        // Indefinite length (0x80) and a five-byte length are refused.
        assert!(der(&[0x30, 0x80, 0x00, 0x00]).is_err());
        assert!(der(&[0x30, 0x85, 0, 0, 0, 0, 1, 0]).is_err());
        // A long form for a length under 0x80, and a leading zero in the length, are not DER.
        assert!(der(&[0x04, 0x81, 0x05, 1, 2, 3, 4, 5]).is_err());
        assert!(der(&[0x04, 0x82, 0x00, 0x81]).is_err());
        // A multi-byte tag.
        assert!(der(&[0x1f, 0x01, 0x00]).is_err());
        // A well-formed element comes back with its rest.
        assert_eq!(der(&[0x04, 0x02, 0xaa, 0xbb, 0xcc]).unwrap(), (0x04, &[0xaa, 0xbb][..], &[0xcc][..]));
    }

    #[test]
    fn der_all_and_der_only_check_the_count_and_the_tag() {
        assert!(der_all(&[]).unwrap().is_empty());
        let two = [0x04, 0x01, 0xaa, 0x04, 0x01, 0xbb];
        assert_eq!(der_all(&two).unwrap().len(), 2);
        assert!(der_only(&two, 0x04).is_err(), "two elements where one is wanted");
        assert!(der_only(&[0x04, 0x01, 0xaa], 0x30).is_err(), "the wrong tag");
        assert!(der_only(&[], 0x04).is_err(), "no element");
        assert_eq!(der_only(&[0x04, 0x01, 0xaa], 0x04).unwrap(), &[0xaa][..]);
        assert!(der_all(&[0x04, 0x01, 0xaa, 0x04]).is_err(), "a truncated second element");
    }

    #[test]
    fn a_client_archive_is_found_only_for_a_pinned_system() {
        assert_eq!(client_archive("plan9", "mips"), None);
        assert_eq!(client_archive("linux", "sparc"), None);
        assert!(!os_name().is_empty() && os_name() != "macos");
        assert!(!arch_name().is_empty() && arch_name() != "x86_64" && arch_name() != "aarch64");
    }

    #[test]
    fn a_tar_that_is_not_there_or_not_a_tar_gives_none() {
        use std::io::Write;
        assert_eq!(file_from_tar_gz(b"not gzip at all", "netbird"), None);
        assert_eq!(file_from_tar_gz(&[], "netbird"), None);
        let gz = |bytes: &[u8]| {
            let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        assert_eq!(file_from_tar_gz(&gz(&[]), "netbird"), None, "an empty archive");
        assert_eq!(file_from_tar_gz(&gz(&[0u8; 1024]), "netbird"), None, "only the end-of-archive blocks");
        // A header whose size field is not octal stops the walk.
        let mut header = [0u8; 512];
        header[..7].copy_from_slice(b"netbird");
        header[124..135].copy_from_slice(b"zzzzzzzzzzz");
        assert_eq!(file_from_tar_gz(&gz(&header), "netbird"), None);
    }

    #[test]
    fn trust_commands_name_the_tool_and_refuse_what_cannot_be_trusted() {
        let ca = Path::new("/tmp/ca.pem");
        let trust = trust_commands("linux", ca, "0123456789abcdef", Some("update-ca-trust")).unwrap();
        assert_eq!(trust[0].last().unwrap(), "/etc/pki/ca-trust/source/anchors/ragon-node-01234567.crt");
        assert_eq!(trust[1], ["sudo", "update-ca-trust", "extract"]);
        assert!(trust_commands("linux", ca, "id", None).unwrap_err().contains("neither"));
        assert!(trust_commands("linux", ca, "id", Some("something-else")).is_err());
        assert_eq!(trust_commands("freebsd", ca, "id", None).unwrap_err(), "remote access is not supported on freebsd");
        assert_eq!(trust_commands("windows", ca, "id", None).unwrap()[0][..3], [ragon_safegit::programs::system("certutil.exe").display().to_string().as_str(), "-addstore", "-f"]);
    }

    #[test]
    fn the_key_file_is_refused_where_the_folder_cannot_be_made() {
        let dir = std::env::temp_dir().join(format!("ragon-join-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("file");
        std::fs::write(&blocker, "x").unwrap();
        assert!(write_key_file(&blocker.join("inner"), "key").is_err(), "a file stands where the folder should be");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failing_or_missing_step_stops_the_run_and_names_it() {
        let missing = run_steps("test", &[vec!["/nonexistent/ragon-step".to_string()]]).unwrap_err();
        assert!(missing.starts_with("/nonexistent/ragon-step:"), "{missing}");
        #[cfg(unix)]
        {
            let failed = run_steps("test", &[vec!["true".into()], vec!["false".into()], vec!["/nonexistent/never".into()]]).unwrap_err();
            assert!(failed.starts_with("`false` failed"), "{failed}");
        }
    }

    /// NetBird's client, which keeps the management server it is connected to in the file `to`: `up`
    /// on a connected one says "Already connected", exits 0 and changes nothing; `down` on one that
    /// is not up fails. A file in `root` makes a fault: `mute` (no status), `stuck` (`down` fails),
    /// `deaf` (`down` exits 0 and changes nothing), `trying` (up, its management out of reach).
    #[cfg(unix)]
    fn fake_netbird(root: &Path, connected_to: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(root.join("to"), connected_to).unwrap();
        let script = format!(
            r#"#!/bin/sh
cd '{}' || exit 1
echo "$*" >> calls
case "$1" in
status) if [ -e mute ]; then echo "failed to connect to the daemon" >&2; exit 1; fi
    if [ -e trying ] && [ -s to ]; then c=false; s=Connecting; elif [ -s to ]; then c=true; s=Connected; else c=false; s=Idle; fi
    printf '{{"daemonStatus": "%s", "management": {{"url": "%s", "connected": %s, "error": ""}}}}\n' "$s" "$(cat to)" "$c";;
down) if [ -e stuck ] || [ ! -s to ]; then echo "service is not up" >&2; exit 1; fi; [ -e deaf ] || : > to;;
up) if [ -s to ]; then echo "Already connected"; elif [ ! -e dead ]; then printf %s "$3" > to; fi;;
esac
"#,
            root.display()
        );
        let path = root.join("netbird");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    /// A client's join from `netbird up` on, on a computer whose NetBird is connected to
    /// `connected_to`: the outcome and the `node.json` it left.
    #[cfg(unix)]
    fn join_with(root: &Path, connected_to: &str) -> (Result<Vec<String>, String>, Option<String>) {
        let netbird = fake_netbird(root, connected_to);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let bundle = Bundle { ca: String::new(), ..parse_bundle(&bundle_text(), NODE_ID, false).unwrap() };
        let node = Node { node: NODE_ID.into(), name: "gpu-node".into(), ..Node::default() };
        let network = async { join_overlay(&netbird, &home, &bundle, None, Duration::ZERO) };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let outcome = runtime.block_on(enrol(&home, node, &bundle, network));
        assert!(!home.join("remote-setup-key").exists(), "the one-time key is not left behind");
        (outcome, std::fs::read_to_string(home.join(ragon_node_locator::NODE_FILE)).ok())
    }

    /// Tracker #6144: `netbird up` exits 0 on a client that is connected already.
    #[cfg(unix)]
    #[test]
    fn a_client_connected_to_another_network_is_not_enrolled() {
        let root = tempfile::tempdir().unwrap();
        let other = "https://vpn.example.net:443";
        let (outcome, record) = join_with(root.path(), other);
        let why = outcome.expect_err("this computer never joined the node's network");
        assert!(why.contains(other), "{why}");
        assert_eq!(record, None, "node.json names no overlay");
        assert_eq!(std::fs::read_to_string(root.path().join("to")).unwrap(), other, "the other connection is left alone");
        let calls = std::fs::read_to_string(root.path().join("calls")).unwrap();
        assert!(!calls.contains("down") && !calls.contains("up "), "{calls}");
    }

    #[cfg(unix)]
    #[test]
    fn a_client_joins_whether_or_not_it_was_connected_to_this_node_before() {
        for before in ["", "https://relay.example.org:443"] {
            let root = tempfile::tempdir().unwrap();
            let (outcome, record) = join_with(root.path(), before);
            assert!(outcome.unwrap()[0].contains("Enrolled"), "{before:?}");
            assert!(record.unwrap().contains(&format!("ragon-{NODE_ID}.netbird.selfhosted")), "{before:?}");
            let calls = std::fs::read_to_string(root.path().join("calls")).unwrap();
            assert!(calls.find("down").unwrap() < calls.find("up --management-url").unwrap(), "{calls}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_client_that_netbird_up_leaves_unconnected_is_not_enrolled() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("dead"), "").unwrap();
        let (outcome, record) = join_with(root.path(), "");
        let why = outcome.unwrap_err();
        assert!(why.contains("did not connect to https://relay.example.org:443") && why.contains("no network"), "{why}");
        assert_eq!(record, None);
    }

    const THIS_NODE: &str = "https://relay.example.org:443";

    fn calls(root: &Path) -> String {
        std::fs::read_to_string(root.join("calls")).unwrap_or_default()
    }

    /// The old connection to this same node stays up: `netbird up` would say "Already connected",
    /// and the status after it would name the right management.
    #[cfg(unix)]
    #[test]
    fn a_rejoin_whose_old_connection_does_not_end_is_not_enrolled() {
        for fault in ["stuck", "deaf"] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join(fault), "").unwrap();
            let (outcome, record) = join_with(root.path(), THIS_NODE);
            let why = outcome.expect_err("the new key was never used");
            assert!(why.contains("netbird down"), "{fault}: {why}");
            assert_eq!(record, None, "{fault}: node.json is not written");
            assert!(calls(root.path()).contains("down") && !calls(root.path()).contains("up "), "{fault}: the key is not spent");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_client_whose_status_cannot_be_read_is_not_disconnected() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("mute"), "").unwrap();
        let other = "https://vpn.example.net:443";
        let (outcome, record) = join_with(root.path(), other);
        let why = outcome.expect_err("nobody knows what this client is connected to");
        assert!(why.contains("netbird status"), "{why}");
        assert_eq!(record, None);
        assert!(!calls(root.path()).contains("down") && !calls(root.path()).contains("up "), "{}", calls(root.path()));
    }

    /// Up for another network whose management does not answer now: still its owner's connection.
    #[cfg(unix)]
    #[test]
    fn a_client_that_is_connecting_to_another_network_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("trying"), "").unwrap();
        let other = "https://vpn.example.net:443";
        let (outcome, record) = join_with(root.path(), other);
        assert!(outcome.expect_err("another network's client").contains(other));
        assert_eq!(record, None);
        assert!(!calls(root.path()).contains("down"), "{}", calls(root.path()));
    }

    /// Tracker #6144: the same host on another port is another NetBird server, somebody else's.
    #[cfg(unix)]
    #[test]
    fn a_client_connected_to_another_port_of_the_nodes_host_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let other = "https://relay.example.org:8443";
        let (outcome, record) = join_with(root.path(), other);
        assert!(outcome.expect_err("another server's client").contains(other));
        assert_eq!(record, None);
        assert!(!calls(root.path()).contains("down"), "{}", calls(root.path()));
    }

    /// The primary's own join from the look at NetBird on, on a computer whose NetBird is connected to
    /// `connected_to`.
    #[cfg(unix)]
    fn primary_join_with(root: &Path, connected_to: &str) -> Result<(), String> {
        let netbird = fake_netbird(root, connected_to);
        let bundle = Bundle { ca: String::new(), ..parse_bundle(&bundle_text(), NODE_ID, false).unwrap() };
        join_overlay(&netbird, root, &bundle, Some("ragon-primary"), Duration::ZERO)
    }

    /// Tracker #6683: the owner may reach the primary over that other network.
    #[cfg(unix)]
    #[test]
    fn the_primarys_join_does_not_end_a_connection_to_another_network() {
        let other = "https://vpn.example.net:443";
        for (fault, named) in [(None, other), (Some("trying"), other), (Some("mute"), "netbird status")] {
            let root = tempfile::tempdir().unwrap();
            if let Some(fault) = fault {
                std::fs::write(root.path().join(fault), "").unwrap();
            }
            let why = primary_join_with(root.path(), other).expect_err("the other connection is not the node's to end");
            assert!(why.contains(named) && why.contains("ragon node remote setup"), "{fault:?}: {why}");
            assert_eq!(std::fs::read_to_string(root.path().join("to")).unwrap(), other, "{fault:?}");
            let calls = calls(root.path());
            assert!(!calls.contains("down") && !calls.contains("up "), "{fault:?}: {calls}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_primarys_join_replaces_its_own_or_no_connection() {
        for before in ["", THIS_NODE] {
            let root = tempfile::tempdir().unwrap();
            primary_join_with(root.path(), before).unwrap();
            let calls = calls(root.path());
            let up = calls.find("up --management-url").expect("joined");
            assert!(calls.find("down").unwrap() < up && calls.contains("--hostname ragon-primary"), "{before:?}: {calls}");
        }
    }

    /// Tracker #6144: `netbird up` on the connection that stayed would ignore the key and exit 0.
    #[cfg(unix)]
    #[test]
    fn the_primarys_join_stops_when_its_old_connection_does_not_end() {
        for (fault, reason) in [("stuck", "service is not up"), ("deaf", "netbird status")] {
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join(fault), "").unwrap();
            let why = primary_join_with(root.path(), THIS_NODE).expect_err("the key was never used");
            for part in ["netbird down", reason, "ragon node remote setup"] {
                assert!(why.contains(part), "{fault}: no {part}: {why}");
            }
            let calls = calls(root.path());
            assert!(calls.contains("down") && !calls.contains("up "), "{fault}: the key is not spent: {calls}");
            assert!(!root.path().join("node-setup-key").exists(), "{fault}: the key is not written");
        }
    }

    /// A leave or another join could change NetBird between the check and the record of it.
    #[cfg(unix)]
    #[test]
    fn a_join_keeps_netbird_until_its_record_is_written() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        // The record cannot be written while this is held.
        let record = crate::node::node_file_lock(&home).unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let written = home.clone();
        let joining = std::thread::spawn(move || {
            let bundle = Bundle { ca: String::new(), ..parse_bundle(&bundle_text(), NODE_ID, false).unwrap() };
            let node = Node { node: NODE_ID.into(), name: "gpu-node".into(), ..Node::default() };
            let network = async move {
                sender.send(()).unwrap();
                Ok(())
            };
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(enrol_alone(&written, node, &bundle, network))
        });
        receiver.recv_timeout(Duration::from_secs(30)).expect("the network is joined");
        let held = std::fs::File::open("/tmp").unwrap().try_lock().is_err();
        drop(record);
        joining.join().unwrap().unwrap();
        assert!(held, "another command could change NetBird before the record was written");
        assert!(home.join(ragon_node_locator::NODE_FILE).exists());
    }

    /// NetBird is one per computer: a second join (another process, home or user) waits for the first.
    #[cfg(unix)]
    #[test]
    fn a_join_waits_for_another_join_on_this_computer() {
        let root = tempfile::tempdir().unwrap();
        // A home that cannot be made ends the join right after the wait, before this computer's NetBird,
        // which may be connected, is asked or changed.
        std::fs::write(root.path().join("a-file"), "").unwrap();
        let state = root.path().join("a-file/home");
        let other_join = std::fs::File::open("/tmp").unwrap();
        other_join.lock().unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let joining = std::thread::spawn(move || {
            let bundle = parse_bundle(&bundle_text(), NODE_ID, false).unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let _ = sender.send(runtime.block_on(join_network_as(&state, &bundle, &reqwest::Client::new(), Some("node"))));
        });
        assert!(receiver.recv_timeout(Duration::from_secs(1)).is_err(), "it went on beside the other join");
        other_join.unlock().unwrap();
        let outcome = receiver.recv_timeout(Duration::from_secs(30)).expect("it goes on once the other join is over");
        let why = outcome.unwrap_err();
        assert!(why.contains("os error"), "{why}");
        joining.join().unwrap();
    }

    // -- the primary's CA in the system store (A11): a temporary root and a fake update command,
    // never the real store and never sudo.

    const PRIMARY: &str = "0f6c2a9e-1b3d-4c5e-8f70-9a1b2c3d4e5f";
    const NEXT_PRIMARY: &str = "5e4d3c2b-1a09-4f8e-9d7c-6b5a49382716";

    /// Two real certificates for the pinned CA, A and B, and arbitrary text for files of others.
    fn pem(which: &str) -> String {
        match which {
            "A" => format!("{GOOD_CA}\n"),
            "B" => format!("{CA_WITHOUT_NAME_CONSTRAINTS}\n"),
            other => format!("-----BEGIN CERTIFICATE-----\nTUlJ{other}\n-----END CERTIFICATE-----\n"),
        }
    }

    /// A store of `tool` under a fresh temporary root whose update command appends to `update.log`.
    fn fake_store(tool: &str, label: &str) -> (PathBuf, SystemStore) {
        let root = std::env::temp_dir().join(format!("ragon-trust-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut store = SystemStore::for_tool(&root, tool).unwrap();
        std::fs::create_dir_all(&store.dir).unwrap();
        let log = root.join("update.log");
        store.update = vec!["sh".into(), "-c".into(), format!("echo \"$0\" >> '{}'", log.display()), tool.into()];
        (root, store)
    }

    #[cfg(unix)]
    fn updates(root: &Path) -> usize {
        std::fs::read_to_string(root.join("update.log")).map_or(0, |log| log.lines().count())
    }

    /// What `trust_ca` does, without sudo: the pin checked, staged, planned and run.
    #[cfg(unix)]
    fn apply(store: &SystemStore, primary: Option<(&str, &Path)>) -> usize {
        let certificate = primary.map(|(_, pem)| one_certificate(&std::fs::read(pem).unwrap()).unwrap());
        let checked = primary.zip(certificate.as_deref()).map(|((id, _), certificate)| (id, certificate));
        let staged = certificate.as_deref().map(|certificate| stage(certificate).unwrap());
        let steps = store.plan(checked, staged.as_ref().map_or(Path::new("-"), |(_, file)| file.as_path()), &[]).unwrap();
        if !steps.is_empty() {
            run_steps("test", &steps).unwrap();
        }
        if let Some((folder, _)) = staged {
            std::fs::remove_dir_all(folder).unwrap();
        }
        steps.len()
    }

    #[test]
    fn attach_check_takes_exactly_one_address() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<String>>();
        assert_eq!(Request::from_args(&args(&["attach-check", "wss://h:8000/"])), Request::AttachCheck { address: "wss://h:8000/".into() });
        for bad in [&["attach-check"][..], &["attach-check", "--x"], &["attach-check", "a", "b"]] {
            assert_eq!(Request::from_args(&args(bad)), Request::Usage, "{bad:?}");
        }
        // An empty address reaches the parser of the address, which refuses it.
        assert_eq!(Request::from_args(&args(&["attach-check", ""])), Request::AttachCheck { address: String::new() });
        let show = crate::remote_place::Place { node: None, address: None };
        assert_eq!(Request::from_args(&args(&["place"])), Request::Place(show));
        let named = crate::remote_place::Place { node: Some("a".into()), address: None };
        assert_eq!(Request::from_args(&args(&["place", "a"])), Request::Place(named));
        assert_eq!(Request::from_args(&args(&["place", "a", "b"])), Request::Usage);
    }

    fn pinned_ca(home: &Path, id: &str) -> crate::remote_attach::Pin {
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        let path = crate::auth::pin::path(home, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, cert.pem()).unwrap();
        crate::remote_attach::load_pin(crate::remote_attach::Host::Linux, home, id).unwrap()
    }

    #[test]
    fn trust_ca_on_windows_and_macos_fills_the_users_store_or_says_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let pin = pinned_ca(dir.path(), "p1");
        let user = Path::new("/Users/x");
        // Nothing pinned for a primary: the installer's "step still to take" code, nothing run.
        let mut never = |_: &[String]| -> crate::remote_attach::CommandResult { panic!("nothing may run") };
        assert_eq!(trust_user_store_for("macos", false, dir.path(), user, None, &mut never).unwrap().0, NOTHING_PINNED);
        for (os, utility) in [("macos", "Keychain Access"), ("windows", "certmgr.msc")] {
            let (code, lines) = trust_user_store_for(os, true, dir.path(), user, Some("p1"), &mut never).unwrap();
            assert_ne!(code, 0);
            assert!(lines.join(" ").contains(utility));
        }
        // No pin file for that id, or an unknown system: errors, nothing run.
        assert!(trust_user_store_for("macos", false, dir.path(), user, Some("nope"), &mut never).unwrap_err().contains("No certificate is pinned"));
        assert!(trust_user_store_for("plan9", false, dir.path(), user, Some("p1"), &mut never).is_err());
        // The tool refuses.
        let mut refuses = |_: &[String]| -> crate::remote_attach::CommandResult { Ok((false, String::new())) };
        assert!(trust_user_store_for("windows", false, dir.path(), user, Some("p1"), &mut refuses).is_err());
        // The tool exits 0 but the store never shows the certificate.
        let mut silent = |_: &[String]| -> crate::remote_attach::CommandResult { Ok((true, String::new())) };
        assert!(trust_user_store_for("windows", false, dir.path(), user, Some("p1"), &mut silent).unwrap_err().contains("not in your trust store"));
        // It works: the listing shows the hash once the import ran.
        let imported = std::cell::Cell::new(false);
        let mut works = |argv: &[String]| -> crate::remote_attach::CommandResult {
            if argv.iter().any(|a| a == "find-certificate") {
                return Ok((true, if imported.get() { format!("SHA-256 hash: {}\n", pin.fingerprint.to_uppercase()) } else { String::new() }));
            }
            imported.set(true);
            Ok((true, String::new()))
        };
        let (code, lines) = trust_user_store_for("macos", false, dir.path(), user, Some("p1"), &mut works).unwrap();
        assert_eq!(code, 0);
        assert!(lines[0].contains("was added"));
    }

    #[test]
    fn each_linux_store_is_the_folder_and_the_command_its_tool_reads() {
        let root = Path::new("/r");
        let debian = SystemStore::for_tool(root, "update-ca-certificates").unwrap();
        assert_eq!(debian.dir, Path::new("/r/usr/local/share/ca-certificates"));
        assert_eq!(debian.update, ["update-ca-certificates"]);
        let fedora = SystemStore::for_tool(root, "update-ca-trust").unwrap();
        assert_eq!(fedora.dir, Path::new("/r/etc/pki/ca-trust/source/anchors"));
        assert_eq!(fedora.update, ["update-ca-trust", "extract"]);
        assert!(SystemStore::for_tool(root, "trust").is_none());
        assert_eq!(debian.file_for(PRIMARY).unwrap(), Path::new("/r/usr/local/share/ca-certificates").join(format!("ragon-{PRIMARY}.crt")));
        // The overlay CA keeps its own commands and name (`ragon node remote join`).
        let ca = Path::new("/tmp/ca.pem");
        let fedora_join = trust_commands("linux", ca, NODE_ID, Some("update-ca-trust")).unwrap();
        assert_eq!(fedora_join[0].last().unwrap(), "/etc/pki/ca-trust/source/anchors/ragon-node-7c1e0c7a.crt");
        assert_eq!(fedora_join[1], ["sudo", "update-ca-trust", "extract"]);
    }

    #[test]
    fn only_a_node_id_names_a_file_in_the_store() {
        let store = SystemStore::for_tool(Path::new("/r"), "update-ca-certificates").unwrap();
        let certificate = pem("A");
        for bad in ["", "../../etc/passwd", "node-7c1e0c7a", "0F6C2A9E-1B3D-4C5E-8F70-9A1B2C3D4E5F", "0f6c2a9e1b3d4c5e8f709a1b2c3d4e5f", "0f6c2a9e-1b3d-4c5e-8f70-9a1b2c3d4e5g"] {
            assert!(store.file_for(bad).is_none(), "{bad}");
            assert!(store.plan(Some((bad, &certificate)), Path::new("-"), &[]).unwrap_err().contains("not a node id"), "{bad}");
        }
    }

    #[test]
    fn the_plan_installs_the_staged_checked_copy_with_sudo_unless_root() {
        let (root, store) = fake_store("update-ca-certificates", "sudo");
        let certificate = one_certificate(pem("A").as_bytes()).unwrap();
        let (folder, staged) = stage(&certificate).unwrap();
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), certificate);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777, 0o644);
            assert_eq!(std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let steps = store.plan(Some((PRIMARY, &certificate)), &staged, &["sudo".to_string()]).unwrap();
        let target = store.file_for(PRIMARY).unwrap().display().to_string();
        assert_eq!(steps[0], ["sudo", "install", "-m", "0644", &staged.display().to_string(), &target]);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1][0], "sudo");
        // Only the checked text is planned: anything else is refused before a command is made.
        assert!(store.plan(Some((PRIMARY, &format!("{certificate}junk"))), &staged, &[]).is_err());
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&root);
    }

    // The system store is Linux's (`install`, `sh`, update-ca-certificates or update-ca-trust):
    // the tests that run its steps run on Unix only.
    #[cfg(unix)]
    #[test]
    fn the_primarys_ca_is_added_replaced_and_removed_on_debian_and_fedora() {
        for tool in ["update-ca-certificates", "update-ca-trust"] {
            let (root, store) = fake_store(tool, tool);
            let ca = root.join("ca.pem");
            std::fs::write(&ca, pem("A")).unwrap();
            // What `ragon node remote join` and others put there is never touched.
            let overlay = store.dir.join("ragon-node-7c1e0c7a.crt");
            let other = store.dir.join("corporate.crt");
            std::fs::write(&overlay, pem("overlay")).unwrap();
            std::fs::write(&other, pem("other")).unwrap();
            let installed = store.file_for(PRIMARY).unwrap();

            // Added, and the bundle rebuilt once.
            assert_eq!(apply(&store, Some((PRIMARY, &ca))), 2, "{tool}");
            assert_eq!(std::fs::read_to_string(&installed).unwrap(), pem("A"));
            assert_eq!(updates(&root), 1);
            // Nothing to do while it is the same, and no hint after a pin.
            assert_eq!(apply(&store, Some((PRIMARY, &ca))), 0);
            assert_eq!(updates(&root), 1);
            assert_eq!(trust_ca_hint(&store, PRIMARY, &ca), None);
            // Replaced when the primary's CA changes; until then the hint names the stale one.
            std::fs::write(&ca, pem("B")).unwrap();
            assert!(trust_ca_hint(&store, PRIMARY, &ca).unwrap().contains("older primary's CA"));
            assert_eq!(apply(&store, Some((PRIMARY, &ca))), 2);
            assert_eq!(std::fs::read_to_string(&installed).unwrap(), pem("B"));
            assert_eq!(updates(&root), 2);
            // A new primary: its CA in, the old one out.
            assert!(trust_ca_hint(&store, NEXT_PRIMARY, &ca).unwrap().contains("ragon node remote trust-ca"));
            assert_eq!(apply(&store, Some((NEXT_PRIMARY, &ca))), 3);
            assert!(!installed.exists());
            assert_eq!(store.primary_files(), [store.file_for(NEXT_PRIMARY).unwrap()]);
            assert_eq!(updates(&root), 3);
            // The uninstaller's step: every primary's CA out, then nothing more to do.
            assert_eq!(apply(&store, None), 2);
            assert!(store.primary_files().is_empty());
            assert_eq!(updates(&root), 4);
            assert_eq!(apply(&store, None), 0);
            assert_eq!(updates(&root), 4);
            assert_eq!(std::fs::read_to_string(&overlay).unwrap(), pem("overlay"));
            assert_eq!(std::fs::read_to_string(&other).unwrap(), pem("other"));
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    // The system store is Linux's (`install`, `sh`, update-ca-certificates or update-ca-trust):
    // the tests that run its steps run on Unix only.
    #[cfg(unix)]
    #[test]
    fn a_first_pin_hints_at_trust_ca_until_the_store_holds_it() {
        let (root, store) = fake_store("update-ca-certificates", "hint");
        let ca = root.join("ca.pem");
        std::fs::write(&ca, pem("A")).unwrap();
        assert!(trust_ca_hint(&store, PRIMARY, &ca).unwrap().contains("run: ragon node remote trust-ca"));
        apply(&store, Some((PRIMARY, &ca)));
        assert_eq!(trust_ca_hint(&store, PRIMARY, &ca), None);
        // A pin that is not one certificate never gets a hint (trust-ca would refuse it).
        std::fs::write(&ca, format!("{}{}", pem("A"), pem("B"))).unwrap();
        assert_eq!(trust_ca_hint(&store, PRIMARY, &ca), None);
        // Nor one the pin store itself does not read: a link, or a file above its limit.
        let target = root.join("target.pem");
        std::fs::write(&target, pem("B")).unwrap();
        std::fs::remove_file(&ca).unwrap();
        std::os::unix::fs::symlink(&target, &ca).unwrap();
        assert_eq!(trust_ca_hint(&store, PRIMARY, &ca), None);
        std::fs::remove_file(&ca).unwrap();
        std::fs::write(&ca, pem("B") + &"\n".repeat(64 << 10)).unwrap();
        assert_eq!(trust_ca_hint(&store, PRIMARY, &ca), None);
        std::fs::write(&ca, pem("B")).unwrap();
        assert!(trust_ca_hint(&store, PRIMARY, &ca).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    // The system store is Linux's (`install`, `sh`, update-ca-certificates or update-ca-trust):
    // the tests that run its steps run on Unix only.
    #[cfg(unix)]
    #[test]
    fn uninstall_shows_the_store_and_the_literal_commands() {
        for tool in ["update-ca-certificates", "update-ca-trust"] {
            let (root, store) = fake_store(tool, &format!("untrust-{tool}"));
            assert_eq!(untrust_lines(&store), None, "nothing to take out");
            let ca = root.join("ca.pem");
            std::fs::write(&ca, pem("A")).unwrap();
            apply(&store, Some((PRIMARY, &ca)));
            let (line, commands) = untrust_lines(&store).unwrap();
            assert!(line.contains(&store.dir.display().to_string()) && line.contains("sudo"), "{line}");
            let file = store.file_for(PRIMARY).unwrap().display().to_string();
            assert_eq!(commands, format!("sudo rm -f {file} && sudo {}", store.update.join(" ")));
            assert!(!commands.contains("ragon "), "the binary is gone by then: {commands}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn a_file_without_a_certificate_is_never_installed() {
        let (root, store) = fake_store("update-ca-certificates", "nocert");
        assert!(one_certificate(b"-----BEGIN PRIVATE KEY-----\n").is_err());
        assert!(one_certificate(pem("not-base64!").as_bytes()).is_err());
        assert!(one_certificate(pem("overlay").as_bytes()).is_err(), "base64, but not a certificate");
        assert!(one_certificate(format!("{}trailing junk\n", pem("A")).as_bytes()).is_err());
        assert!(one_certificate(format!("junk\n{}", pem("A")).as_bytes()).is_err());
        assert_eq!(one_certificate(pem("A").replace('\n', "\r\n").as_bytes()).unwrap(), pem("A"), "a CRLF copy is the same");
        assert!(store.primary_files().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_file_with_two_certificates_is_never_installed() {
        let both = format!("{}{}", pem("A"), pem("B"));
        assert!(one_certificate(both.as_bytes()).unwrap_err().contains("exactly one PEM certificate"));
    }

    #[test]
    fn a_certificate_with_a_private_key_is_never_installed() {
        let key = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQg\n-----END PRIVATE KEY-----\n";
        assert!(one_certificate(format!("{}{key}", pem("A")).as_bytes()).is_err());
        assert!(one_certificate(format!("{key}{}", pem("A")).as_bytes()).is_err());
    }

    #[test]
    fn the_pinned_primary_is_the_one_signed_in_to_and_its_confirmed_ca() {
        let home = std::env::temp_dir().join(format!("ragon-trust-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(pinned_primary(&home), None);
        crate::auth::test_sign_in::sign_in(&home, PRIMARY, &pem("A"), None);
        let pem_path = home.join("authorities").join(format!("{}.pem", crate::auth::pin::fingerprint(&pem("A"))));
        assert_eq!(pinned_primary(&home), Some((PRIMARY.to_string(), pem_path.clone())));
        std::fs::write(&pem_path, pem("B")).unwrap();
        assert_eq!(pinned_primary(&home), None, "another certificate than the confirmed one");
        std::fs::remove_file(&pem_path).unwrap();
        assert_eq!(pinned_primary(&home), None, "signed in but no CA kept");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn reset_pin_parses_an_optional_node() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<String>>();
        assert_eq!(Request::from_args(&args(&["reset-pin"])), Request::ResetPin { node: None });
        assert_eq!(Request::from_args(&args(&["reset-pin", "--node", NODE_ID])), Request::ResetPin { node: Some(NODE_ID.into()) });
        assert_eq!(Request::from_args(&args(&["reset-pin", "x"])), Request::Usage);
    }

    fn held_home(name: &str) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        crate::auth::pin::bundle_pins(home.path(), NODE_ID, GOOD_CA, "").unwrap();
        std::fs::write(home.path().join(ragon_node_locator::NODE_FILE), serde_json::json!({"node": NODE_ID, "name": name}).to_string()).unwrap();
        let folder = home.path().join("remote");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(ca_entry::staged_file(&folder, NODE_ID), GOOD_CA).unwrap();
        home
    }

    #[test]
    fn a_reset_forgets_the_pin_only_after_the_root_step_succeeds() {
        let home = held_home("gx10-1a2b");
        let gate = crate::auth::pin::path(home.path(), NODE_ID);
        let mut ran = Vec::new();
        let refused = reset_pin_with(home.path(), NODE_ID, "darwin", None, &mut |steps| {
            ran.extend(steps.to_vec());
            Err("`sudo` failed (exit status: 1)".to_string())
        }).unwrap_err();
        assert!(gate.exists() && ca_entry::staged_file(&home.path().join("remote"), NODE_ID).exists(), "the old pin stays");
        assert!(refused.contains("the pin of") && refused.contains("security delete-certificate -Z") && refused.contains("As an administrator run"), "{refused}");
        assert!(ran[0].join(" ").contains(&ca_entry::thumbprint(GOOD_CA).unwrap()));
        let said = reset_pin_with(home.path(), NODE_ID, "darwin", None, &mut |_| Ok(())).unwrap();
        assert!(said[0].contains("Forgot the pins") && said[0].contains("ragon-node-7c1e0c7a"), "{said:?}");
        assert!(!gate.exists() && !ca_entry::staged_file(&home.path().join("remote"), NODE_ID).exists());
        assert!(reset_pin_with(home.path(), "not-an-id", "darwin", None, &mut |_| Ok(())).is_err());
    }

    #[test]
    fn a_reset_on_a_linux_without_a_trust_tool_forgets_the_pin_and_asks_for_no_root_step() {
        let home = held_home("gx10-1a2b");
        let gate = crate::auth::pin::path(home.path(), NODE_ID);
        assert!(gate.exists());
        let said = reset_pin_with(home.path(), NODE_ID, "linux", None, &mut |_| panic!("a root step ran")).unwrap();
        assert!(said[0].contains("Forgot the pins"), "{said:?}");
        assert!(!gate.exists() && !ca_entry::staged_file(&home.path().join("remote"), NODE_ID).exists());
    }

    #[test]
    fn a_claim_of_a_held_id_names_the_holder_and_installs_nothing() {
        let home = held_home("gx10-1a2b");
        let mut other = parse_bundle(&bundle_text(), "", true).unwrap();
        other.gate_ca = node_web_ca();
        let refused = pin_only_rejoin_with(home.path(), &other, &mut |_| panic!("a root step ran for a claimed id")).unwrap_err();
        assert!(refused.contains("held") || refused.contains("holds"), "{refused}");
        assert!(refused.contains("gx10-1a2b"), "names the holder: {refused}");
    }

    #[test]
    fn a_failed_root_step_in_a_pin_only_rejoin_keeps_the_old_pins() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(ragon_node_locator::NODE_FILE), serde_json::json!({"node": NODE_ID}).to_string()).unwrap();
        let mut bundle = parse_bundle(&bundle_text(), "", true).unwrap();
        bundle.gate_ca = GOOD_CA.into();
        assert!(pin_only_rejoin_with(home.path(), &bundle, &mut |_| Err("sudo refused".into())).is_err());
        assert!(!crate::auth::pin::path(home.path(), NODE_ID).exists());
        pin_only_rejoin_with(home.path(), &bundle, &mut |_| Ok(())).unwrap();
        assert!(crate::auth::pin::path(home.path(), NODE_ID).exists());
    }

    #[test]
    fn a_failed_root_step_leaves_the_staged_ca_and_a_retry_installs() {
        let folder = tempfile::tempdir().unwrap();
        let staged = folder.path().join("node-ca.crt");
        std::fs::write(&staged, format!("{}\n", GOOD_CA.trim_end())).unwrap();
        let mut bundle = parse_bundle(&bundle_text(), "", true).unwrap();
        bundle.ca = node_web_ca();
        assert_ne!(ca_entry::thumbprint(&bundle.ca), ca_entry::thumbprint(GOOD_CA));
        let mut failing = |_: &str, _: &[Vec<String>]| Err::<(), String>("sudo refused".into());
        assert!(install_ca_entry_with("darwin", &staged, &bundle, true, &mut failing).is_err());
        assert_eq!(std::fs::read_to_string(&staged).unwrap().trim(), GOOD_CA.trim(), "the old CA stays staged");
        assert!(!folder.path().join("node-ca.crt.new").exists(), "no temporary file is left");
        let mut ran = Vec::new();
        install_ca_entry_with("darwin", &staged, &bundle, true, &mut |_, steps| { ran.extend(steps.to_vec()); Ok(()) }).unwrap();
        let old_print = ca_entry::thumbprint(GOOD_CA).unwrap();
        assert!(ran.iter().any(|step| step.join(" ").contains(&old_print)), "the retry still deletes the old entry: {ran:?}");
        assert_eq!(std::fs::read_to_string(&staged).unwrap().trim(), bundle.ca.trim(), "the new CA is staged after success");
    }

    #[test]
    fn trust_ca_takes_only_remove() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<String>>();
        assert_eq!(Request::from_args(&args(&["trust-ca"])), Request::TrustCa { remove: false });
        assert_eq!(Request::from_args(&args(&["trust-ca", "--remove"])), Request::TrustCa { remove: true });
        assert_eq!(Request::from_args(&args(&["trust-ca", "--remove", "x"])), Request::Usage);
        assert_eq!(Request::from_args(&args(&["trust-ca", "--add"])), Request::Usage);
    }

    /// The real wintun 0.14.1 archive (downloaded by hand into this crate's folder as
    /// wintun-0.14.1.zip; the test checks the pinned SHA-256): both pinned DLLs come out of it
    /// through the launcher's own reader.
    #[test]
    #[ignore = "needs wintun-0.14.1.zip downloaded into the crate folder"]
    fn the_real_wintun_archive_yields_both_pinned_dlls() {
        let data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("wintun-0.14.1.zip")).unwrap();
        assert_eq!(hex(&Sha256::digest(&data)), WINTUN_SHA256);
        for arch in ["amd64", "arm64"] {
            let dll = file_from_zip(&data, &wintun_member(arch).unwrap()).unwrap();
            assert!(wintun_fits(&dll, arch), "{arch}");
        }
    }

    /// The answer a Python node sent over HTTPS (`tests/test_remote_enrolment_wire.py` makes the file
    /// with a real CA and checks its proof with an independent HMAC): this client must accept it.
    #[test]
    fn python_nodes_enrolment_answer_verifies() {
        let vector: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/enrol_answer.json")).unwrap();
        let text = |key: &str| vector[key].as_str().unwrap().to_string();
        let bundle = verify(&text("code"), &text("nonce"), &vector["answer"], &text("node_id")).expect("the node's own answer is refused");
        assert_eq!(bundle.node, text("node_id"));
        assert_eq!(bundle.setup_key, "SETUPKEY-0001");
        assert!(!bundle.ca.is_empty() && !bundle.gate_ca.is_empty());
        assert!(bundle.management_url.starts_with("https://"));
        let mut wrong = vector["answer"].clone();
        wrong["mac"] = serde_json::Value::String("0".repeat(64));
        assert!(verify(&text("code"), &text("nonce"), &wrong, &text("node_id")).is_err());
    }
}

#[cfg(all(test, windows))]
#[path = "remote_join_box.rs"]
mod box_proof;

#[cfg(test)]
#[path = "remote_join_r17_proof_tests.rs"]
mod r17_proof_tests;
