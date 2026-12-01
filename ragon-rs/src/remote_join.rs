//! `ragon node remote join --code <8 digits>`: enrolling this machine in its node's overlay, on the
//! node's LAN (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §4.1).
//!
//! The node prints a code with `ragon-admin remote code` and waits. This command finds the node by a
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
//! The exchange (the node's half is `dreamference/remote/remote_enrolment.py`):
//!
//! ```text
//! POST /ragon/enrol  {"nonce": n, "proof": HMAC(code, "ragon-enrol-client|" + n), "client": host}
//! ← {"bundle": text, "mac": HMAC(code, "ragon-enrol-server|" + n + "|" + text)}
//! ```
//!
//! HMAC-SHA256 keyed with the code's eight ASCII digits, lowercase hex.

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

const USAGE: &str = "Usage: ragon node remote join --code <8 digits> [--node <name>]\n\
    On the node, on the same LAN: ragon-admin remote code\n\
       ragon node remote trust-ca [--remove]   (Linux: the primary's CA in the system store)";

/// What the node sends: everything a client needs to join, and nothing that is an address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bundle {
    pub node: String,
    pub name: String,
    pub ca: String,
    /// The per-node web CA (empty from a node that predates it).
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
/// them exactly the management host or the relay host, the management host among them. The certificate's DER is read here, with no
/// `openssl`, so the check runs everywhere `join` does; the node makes its CA this way in
/// `dreamference/remote/remote_certificate_authority.py`.
pub fn constrained_ca(pem: &str, hosts: &[&str]) -> Result<(), String> {
    let entries = ca_permitted_names(pem)?;
    // Exactly the management host and the relay host, nothing above or below them (re-check 3
    // M1(b)): the CA stays out of the overlay's names however the bundle's other fields read.
    let Some((management, relay)) = hosts.split_first() else {
        return Err("the CA has no host to be constrained to".to_string());
    };
    if let Some(extra) = entries.iter().find(|entry| entry.as_str() != *management && !relay.contains(&entry.as_str())) {
        return Err(format!("the CA permits {extra}, which is neither the management host nor the relay host"));
    }
    if !entries.iter().any(|entry| entry == *management) {
        return Err(format!("the CA in the bundle is not constrained to {management} (it permits {})", entries.join(", ")));
    }
    Ok(())
}

/// The node's web CA (re-review N2, `ragon web` in a browser): one CA, `pathlen:0`, critical name
/// constraints that permit exactly this node id's two overlay names, `ragon-<id>.<domain>` and
/// `mightling-<id>.<domain>`, and nothing else.
pub fn web_ca_for(pem: &str, node_id: &str, domain: &str) -> Result<(), String> {
    if pem.matches("-----BEGIN ").count() != 1 || !pem.trim_start().starts_with("-----BEGIN CERTIFICATE-----") {
        return Err("the web CA is not one certificate".to_string());
    }
    let mut wanted = vec![format!("ragon-{node_id}.{domain}"), format!("mightling-{node_id}.{domain}")];
    wanted.iter_mut().for_each(|name| *name = name.to_ascii_lowercase());
    let mut entries = ca_permitted_names(pem)?;
    entries.sort();
    wanted.sort();
    if entries != wanted {
        return Err(format!("the web CA permits {}, not exactly the node's two overlay names {}", entries.join(", "), wanted.join(", ")));
    }
    Ok(())
}

/// The DNS names a node's CA permits, after the checks every CA of ours must pass: one well-formed
/// certificate, critical `CA:TRUE, pathlen:0`, critical name constraints with DNS entries only and
/// no exclusions, no entry that is empty or a top-level domain.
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
        // No leading dot is trimmed: ".host" permits the subtree below host, not host itself.
        let entry = entry.strip_suffix('.').unwrap_or(&entry).to_string();
        if !constraint_entry_is_a_domain(&entry) {
            return Err(format!("the CA's name constraint {entry:?} is not a domain"));
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// The overlay domain every honest node runs on; a bundle naming another is refused (re-check 5 C1),
/// so a held domain can never be one a node joined earlier could have named as its relay host.
pub const OVERLAY_DOMAIN: &str = "netbird.selfhosted";

/// A host name in its comparison form: lowercased, one trailing dot removed, ASCII only (an IDNA
/// name is compared as its `xn--` form, so a non-ASCII name is refused here), no IP literal, two or
/// more labels, each of letters, digits and hyphens, none empty or starting or ending in a hyphen
/// (re-check 5 C2: `""`, `"."`, `".selfhosted"` and `rels://:33080` are not hosts).
pub fn plain_host(host: &str) -> Result<String, String> {
    let host = host.to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host).to_string();
    let label_ok = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    let all_digits = |label: &&str| !label.is_empty() && label.chars().all(|c| c.is_ascii_digit());
    if labels.len() < 2 || !labels.iter().all(|label| label_ok(label)) || labels.last().is_some_and(|last| all_digits(last)) {
        return Err(format!("{host:?} is not a host name of two or more labels"));
    }
    Ok(host)
}

/// The host of a relay address (`rels://host:port`): userinfo, port, path and the scheme are
/// dropped before the host is compared, because the host is what the CA must equal.
pub fn relay_host(relay: &str) -> Result<String, String> {
    let rest = relay.strip_prefix("rels://").or_else(|| relay.strip_prefix("rel://")).ok_or_else(|| format!("{relay:?} is not a relay address"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    if authority.contains('[') {
        return Err(format!("{relay:?}: the relay host is an IP literal"));
    }
    plain_host(authority.split(':').next().unwrap_or_default())
}

/// Refuses a management or relay host that is, or reaches, a name in the overlay (re-check 4 F1):
/// one that equals or lies under an overlay domain, is a parent of one (a name constraint permits a
/// whole subtree), or whose first label starts `ragon-` or `mightling-`. Both hosts must already be
/// in `plain_host` form. Every joining path (bundle, join record, the one-line script's CA and a
/// pin-only rejoin) goes through this one function.
pub fn refuse_overlay_host(host: &str, overlay_domain: &str) -> Result<(), String> {
    let domains = [OVERLAY_DOMAIN, overlay_domain.to_ascii_lowercase().trim_end_matches('.')]
        .map(str::to_string);
    for domain in &domains {
        if host == domain || host.ends_with(&format!(".{domain}")) || domain.ends_with(&format!(".{host}")) {
            return Err(format!("{host} is in or above the overlay's domain {domain}; a node's CA may not permit it"));
        }
    }
    let first = host.split('.').next().unwrap_or_default();
    if first.starts_with("ragon-") || first.starts_with("mightling-") {
        return Err(format!("{host} looks like an overlay name"));
    }
    Ok(())
}

/// The two hosts a node's remote-access CA may permit, checked and normalized: the management host
/// (from the URL) first, then the relay's. The bundle's overlay domain must be the default one.
pub fn ca_hosts(management_host: &str, relay: &str, overlay_domain: &str) -> Result<Vec<String>, String> {
    if overlay_domain.to_ascii_lowercase().trim_end_matches('.') != OVERLAY_DOMAIN {
        return Err(format!("the overlay domain {overlay_domain:?} is not {OVERLAY_DOMAIN}"));
    }
    let hosts = vec![plain_host(management_host)?, relay_host(relay)?];
    for host in &hosts {
        refuse_overlay_host(host, overlay_domain)?;
    }
    Ok(hosts)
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
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| format!("the bundle is not JSON: {error}"))?;
    let field = |key: &str| value.get(key).and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
    let bundle = Bundle {
        node: field("node"),
        name: field("name"),
        ca: field("ca"),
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
    let host = bundle.management_url.strip_prefix("https://").unwrap_or_default();
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':')) {
        return Err(format!("{} is not an HTTPS URL", bundle.management_url));
    }
    if bundle.ca.matches("-----BEGIN ").count() != 1
        || !bundle.ca.starts_with("-----BEGIN CERTIFICATE-----")
        || !bundle.ca.trim_end().ends_with("-----END CERTIFICATE-----")
    {
        return Err("the CA in the bundle is not one certificate".to_string());
    }
    let hosts = ca_hosts(host.split(':').next().unwrap_or_default(), &bundle.relay, &bundle.overlay_domain)?;
    constrained_ca(&bundle.ca, &hosts.iter().map(String::as_str).collect::<Vec<_>>())?;
    if !bundle.web_ca.is_empty() {
        web_ca_for(&bundle.web_ca, &bundle.node, &bundle.overlay_domain.to_ascii_lowercase())?;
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
        let size = usize::from_str_radix(text(124..136).trim_matches(char::from(0)), 8).ok()?;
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
    let short: String = id.chars().take(8).collect();
    trust_commands_named(os, ca, &format!("ragon-node-{short}"), linux_tool)
}

/// The same for the node's web CA, which the browser trusts: one entry per full node id,
/// `ragon-web-<id>` (file, so a second join of that id replaces it and never adds another, and it
/// never touches the remote-access CA's `ragon-node-<id8>`).
pub fn web_trust_commands(os: &str, ca: &Path, id: &str, linux_tool: Option<&str>) -> Result<Vec<Vec<String>>, String> {
    if !is_node_id(id) {
        return Err(format!("`{id}` is not a node id"));
    }
    trust_commands_named(os, ca, &format!("ragon-web-{id}"), linux_tool)
}

fn trust_commands_named(os: &str, ca: &Path, entry: &str, linux_tool: Option<&str>) -> Result<Vec<Vec<String>>, String> {
    let ca = ca.display().to_string();
    let run = |argv: &[&str]| argv.iter().map(|arg| arg.to_string()).collect::<Vec<String>>();
    match os {
        "linux" => match linux_tool.and_then(|tool| SystemStore::for_tool(Path::new("/"), tool)) {
            Some(store) => {
                let target = store.dir.join(format!("{entry}.crt")).display().to_string();
                let update: Vec<&str> = store.update.iter().map(String::as_str).collect();
                Ok(vec![run(&["sudo", "install", "-m", "0644", &ca, &target]), run(&[&["sudo"][..], &update[..]].concat())])
            }
            None => Err("this Linux has neither update-ca-certificates nor update-ca-trust".to_string()),
        },
        "darwin" => Ok(vec![run(&[
            "sudo", "security", "add-trusted-cert", "-d", "-r", "trustRoot", "-k", "/Library/Keychains/System.keychain", &ca,
        ])]),
        "windows" => Ok(vec![run(&["certutil", "-addstore", "-f", "Root", &ca])]),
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
fn stage(certificate: &str) -> Result<(PathBuf, PathBuf), String> {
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
    let certificate = one_certificate(&std::fs::read(pem).ok()?).ok()?;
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

/// The primary this client signed in to (the `active` entry of `auth.json`) and its CA pinned at
/// first contact (`<ragon home>/nodes/<id>/ca.pem`); None before either exists.
pub fn pinned_primary(ragon_home: &Path) -> Option<(String, PathBuf)> {
    let id = crate::auth::switcher::read_state(ragon_home).ok()?.active?;
    let pem = crate::auth::pin::path(ragon_home, &id);
    pem.is_file().then_some((id, pem))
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
        return Ok((0, vec!["Only Linux keeps the primary's CA in the system store.".to_string()]));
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

/// `sudo` unless this process is root.
fn sudo_prefix() -> Vec<String> {
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        return Vec::new();
    }
    vec!["sudo".to_string()]
}

/// The commands that install NetBird's client from a checked binary and start its service.
pub fn install_commands(os: &str, staged: &Path) -> Vec<Vec<String>> {
    let staged = staged.display().to_string();
    let run = |argv: &[&str]| argv.iter().map(|arg| arg.to_string()).collect::<Vec<String>>();
    if os == "windows" {
        let target = windows_client_path();
        let folder = Path::new(&target).parent().map(|p| p.display().to_string()).unwrap_or_default();
        return vec![
            run(&["cmd", "/C", "mkdir", &folder]),
            run(&["cmd", "/C", "copy", "/Y", &staged, &target]),
            run(&[&target, "service", "install"]),
            run(&[&target, "service", "start"]),
        ];
    }
    vec![
        run(&["sudo", "install", "-m", "0755", &staged, "/usr/local/bin/netbird"]),
        run(&["sudo", "/usr/local/bin/netbird", "service", "install"]),
        run(&["sudo", "/usr/local/bin/netbird", "service", "start"]),
    ]
}

fn windows_client_path() -> String {
    let base = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
    format!("{base}\\Ragon\\NetBird\\netbird.exe")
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

/// The installed client, if any: on PATH, or where this command installs it.
fn installed_client() -> Option<String> {
    let name = if cfg!(windows) { "netbird.exe" } else { "netbird" };
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path).map(|dir| dir.join(name)).find(|candidate| candidate.is_file())
    });
    let fixed = if cfg!(windows) { PathBuf::from(windows_client_path()) } else { PathBuf::from("/usr/local/bin/netbird") };
    on_path.or_else(|| fixed.is_file().then_some(fixed)).map(|path| path.display().to_string())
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
        let status = Command::new(&step[0]).args(&step[1..]).status().map_err(|error| format!("{}: {error}", step[0]))?;
        if !status.success() {
            return Err(format!("`{}` failed ({status})", step.join(" ")));
        }
    }
    Ok(())
}

// -- the command --------------------------------------------------------------------------------------

/// What `ragon node remote …` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Join { code: String, node: Option<String> },
    TrustCa { remove: bool },
    Usage,
}

impl Request {
    pub fn from_args(args: &[String]) -> Request {
        let mut code = None;
        let mut node = None;
        let mut rest = args.iter();
        match rest.next().map(String::as_str) {
            Some("join") => {}
            Some("trust-ca") => {
                return match rest.as_slice() {
                    [] => Request::TrustCa { remove: false },
                    [flag] if flag == "--remove" => Request::TrustCa { remove: true },
                    _ => Request::Usage,
                };
            }
            _ => return Request::Usage,
        }
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "--code" => code = rest.next().and_then(|value| parse_code(value)),
                "--node" => node = rest.next().cloned(),
                other => match other.strip_prefix("--code=") {
                    Some(value) => code = parse_code(value),
                    None => return Request::Usage,
                },
            }
        }
        match code {
            Some(code) => Request::Join { code, node },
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
        return adverts
            .iter()
            .find(|advert| crate::node::matches(advert, name))
            .cloned()
            .ok_or_else(|| format!("No node named {name} answered on this network."));
    }
    if let Some(remembered) = remembered.filter(|node| !node.node.is_empty())
        && let Some(advert) = adverts.iter().find(|advert| advert.node.node == remembered.node)
    {
        return Ok(advert.clone());
    }
    if let [only] = adverts {
        return Ok(only.clone());
    }
    let main: Vec<&Advert> = adverts.iter().filter(|advert| advert.main).collect();
    match main.as_slice() {
        [only] => Ok((*only).clone()),
        _ => Err("Several nodes answered; name one: ragon node remote join --code <digits> --node <name>".to_string()),
    }
}

/// Runs `ragon node remote …` and returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let (code, named) = match Request::from_args(args) {
        Request::Join { code, node } => (code, node),
        Request::TrustCa { remove } => {
            return match trust_ca(remove) {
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
        Request::Usage => {
            println!("{USAGE}");
            return 2;
        }
    };
    if ragon_node_locator::is_node() {
        eprintln!("This machine is a node: it joined the overlay at `ragon-admin remote setup`.");
        return 1;
    }
    match join(&code, named.as_deref()).await {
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

async fn join(code: &str, named: Option<&str>) -> Result<Vec<String>, String> {
    let adverts = MdnsBrowser.browse(None);
    let advert = choose(&adverts, named, ragon_node_locator::remembered().as_ref())?;
    let address = advert
        .addresses
        .iter()
        .find(|address| address.parse::<std::net::Ipv4Addr>().is_ok())
        .or(advert.addresses.first())
        .cloned()
        .ok_or("the node answered without an address")?;
    let nonce = hex(&rand::random::<[u8; 16]>());
    let client_name = hostname();
    let client = crate::proxy::direct_client(Duration::from_secs(20)).map_err(|error| error.to_string())?;
    let url = format!("http://{}:{ENROL_PORT}{ENROL_PATH}", ragon_node_locator::url_host(&address));
    let response = client
        .post(&url)
        .json(&serde_json::json!({"nonce": nonce, "proof": client_proof(code, &nonce), "client": client_name}))
        .send()
        .await
        .map_err(|_| format!("Node {} is not waiting for a code: run `ragon-admin remote code` on it first.", advert.node.name))?;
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
    let bundle = verify(code, &nonce, &answer, &advert.node.node)?;
    println!("✅ Node {} sent its bundle; its overlay name is {}.", advert.node.name, bundle.overlay_name);

    let home = ragon_node_locator::codex_home().ok_or("could not resolve CODEX_HOME")?;
    let folder = home.join("remote");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let os = os_name();
    if !is_node_id(&bundle.node) {
        return Err(format!("`{}` is not a node id", bundle.node));
    }
    // A node id is a random UUID bound to no key: a second node that claims an id this client holds
    // a web CA for (with another web CA, or none) is refused before anything is written or installed
    // (finding 13b).
    let web_claim = folder.join(format!("web-ca-{}.pem", bundle.node));
    claim_web_ca(&web_claim, &bundle.web_ca, &advert.node.name)?;
    // Where the verifier ignores name constraints only one node's web CA goes in the store (F2); the
    // join itself goes on and `ragon web` over the overlay is simply not offered for this node.
    let install_web = !bundle.web_ca.is_empty()
        && match single_node_refusal(os, &folder, &bundle.node) {
            Ok(()) => true,
            Err(why) => {
                println!("⚠️  The web CA is not installed: {why}");
                false
            }
        };
    let ca_path = folder.join(format!("node-ca-{}.crt", bundle.node));
    std::fs::write(&ca_path, format!("{}\n", bundle.ca.trim_end())).map_err(|error| error.to_string())?;
    run_steps(
        "🔐 The node's CA goes into this system's trust store (name-constrained to the box's name alone)",
        &trust_commands(os, &ca_path, &bundle.node, linux_tool())?,
    )?;
    if install_web {
        let web_path = folder.join(format!("node-web-ca-{}.crt", bundle.node));
        std::fs::write(&web_path, format!("{}\n", bundle.web_ca.trim_end())).map_err(|error| error.to_string())?;
        run_steps(
            "🔐 The node's web CA goes into this system's trust store for the browser (name-constrained to the node's two overlay names)",
            &web_trust_commands(os, &web_path, &bundle.node, linux_tool())?,
        )?;
        std::fs::write(&web_claim, format!("{}\n", bundle.web_ca.trim_end())).map_err(|error| error.to_string())?;
    }

    let netbird = match installed_client() {
        Some(path) => path,
        None => {
            let (url, sha) = client_archive(os, arch_name()).ok_or(format!("NetBird's client is not pinned for {os}/{}", arch_name()))?;
            println!("⬇️  NetBird {NETBIRD_VERSION} from {url}");
            let data = client
                .get(&url)
                .timeout(Duration::from_secs(300))
                .send()
                .await
                .and_then(|response| response.error_for_status())
                .map_err(|error| format!("could not download NetBird's client: {error}"))?
                .bytes()
                .await
                .map_err(|error| error.to_string())?;
            let digest = hex(&Sha256::digest(&data));
            if digest != sha {
                return Err(format!("{url} has SHA-256 {digest}, not the pinned {sha}; nothing was installed"));
            }
            let name = if os == "windows" { "netbird.exe" } else { "netbird" };
            let binary = file_from_tar_gz(&data, name).ok_or(format!("{url} holds no {name}"))?;
            let staged = folder.join(name);
            std::fs::write(&staged, binary).map_err(|error| error.to_string())?;
            run_steps("📦 NetBird's client is installed and its service started", &install_commands(os, &staged))?;
            let _ = std::fs::remove_file(&staged);
            installed_client().ok_or("NetBird's client is not where it was installed")?
        }
    };
    let home = ragon_node_locator::codex_home().ok_or("could not resolve CODEX_HOME")?;
    let key_file = write_key_file(&home, &bundle.setup_key)?;
    let joined = run_steps("🌐 This machine joins the overlay with the one-time key", &[up_command(&netbird, &bundle, &key_file)])
        .map_err(|error| error.replace(&bundle.setup_key, "<setup key>"));
    let _ = std::fs::remove_file(&key_file);
    joined?;

    let mut node = advert.node.clone();
    node.remote = bundle.overlay_name.clone();
    node.last_seen = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    crate::node::remember_enrolled(&node)?;
    Ok(vec![
        format!("✅ Enrolled. Off this LAN, ragon reaches {} as {} while NetBird is connected.", advert.node.name, bundle.overlay_name),
        "   `netbird status` shows the overlay; on the node, `ragon-admin remote peers` lists this machine.".to_string(),
    ])
}

/// Whether the platform's certificate verifier enforces a root's name constraints (T15b, re-check 3
/// M2): the compiled-in table, filled from the runners' results. Linux is measured here with
/// OpenSSL's verifier; macOS and Windows stay `false` until T15b has run on their runners, and an
/// unknown platform counts as not enforcing.
pub fn platform_enforces_name_constraints(os: &str) -> bool {
    matches!(os, "linux")
}

/// The full ids of the nodes whose CAs, web or remote-access, this client's
/// folder holds, counted together (re-check 4 F2).
fn held_node_ids(folder: &Path) -> std::collections::BTreeSet<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Default::default() };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let id = name.strip_prefix("web-ca-").and_then(|rest| rest.strip_suffix(".pem")).or_else(|| name.strip_prefix("node-ca-").and_then(|rest| rest.strip_suffix(".crt")))?;
            is_node_id(id).then(|| id.to_string())
        })
        .collect()
}

/// Where the verifier ignores name constraints every joined node's CA is effectively unconstrained,
/// so the system store may hold one node's CAs only (re-check 4 F2): a join of another node there is
/// refused before anything is installed. Always fine where the platform enforces them.
pub fn single_node_refusal(os: &str, folder: &Path, node_id: &str) -> Result<(), String> {
    if platform_enforces_name_constraints(os) {
        return Ok(());
    }
    let others: Vec<String> = held_node_ids(folder).into_iter().filter(|id| id != node_id).collect();
    if others.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "this {os} does not enforce a root's name constraints, so its system store may hold one node's CAs only; node {} is already joined here (nothing was installed)",
            others.join(", ")
        ))
    }
}

/// Whether this client already holds a web CA for the id: the same CA is fine (a rejoin); another
/// one is a second node claiming the id, which is refused (nothing is installed) and names the node
/// that holds it. The held file is replaced only when the held node is forgotten.
pub fn claim_web_ca(held: &Path, web_ca: &str, name: &str) -> Result<(), String> {
    match std::fs::read_to_string(held) {
        Ok(text) if text.trim() != web_ca.trim() => Err(format!(
            "this client already holds a different web CA (or this bundle has none) for that node id ({}); {name} claims the same id, so nothing was written or installed",
            held.display()
        )),
        _ => Ok(()),
    }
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

    const NODE_ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
    // Made the way the node makes its CA (remote_certificate_authority.py), constrained to
    // relay.example.org alone, and the ways one could be made to vouch for more.
    const GOOD_CA: &str = "-----BEGIN CERTIFICATE-----\n\
        MIIBhTCCASqgAwIBAgIUEGEdqD5pdQu2/aIscpSgdaXL3mkwCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEyMDExOTM1MDFaFw0zNjExMjgxOTM1MDFaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAT1miOP61uAP07p\n\
        Pmk+uPj1JL+AdDAPZ9/UxUmAHfAEB/WeNvkfgQ68a6QYz4USftxW58qOfPALj7Wn\n\
        VAOhDSWJo2owaDASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwICBDAj\n\
        BgNVHR4BAf8EGTAXoBUwE4IRcmVsYXkuZXhhbXBsZS5vcmcwHQYDVR0OBBYEFKUQ\n\
        +xKWORCkT5VUuS8zEhjkb8ZYMAoGCCqGSM49BAMCA0kAMEYCIQDsOjO+n0l7InlR\n\
        9RiKZV9Z5R1Bs7l/J+JkWTEFa2FuhAIhANklUyzY3qXPnoibHJgk51WDNEiFILHY\n\
        guomBkyXdKdl\n\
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
        MIIBkjCCATegAwIBAgIUN+Z5C1QwVPJuwyMJxIn9/NjvDwwwCgYIKoZIzj0EAwIw\n\
        DDEKMAgGA1UEAwwBdDAeFw0yNjEwMjkyMDM0NTBaFw0zNjEwMjYyMDM0NTBaMAwx\n\
        CjAIBgNVBAMMAXQwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQpdHNEPm7q7lgS\n\
        TDXlc9rFvDOdWizQy37IUON2kjfteym4U2YYMsfuobYyZVmrX/S4MkPxFnZMETUz\n\
        JjzVa/z4o3cwdTASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQEAwIBBjAd\n\
        BgNVHR4BAf8EEzARoA8wDYILZXhhbXBsZS5vcmcwEQYJYIZIAYb4QgENBAQWAmhp\n\
        MB0GA1UdDgQWBBTq5bDiI7+cmIIoWBqH41ePLIuUVTAKBggqhkjOPQQDAgNJADBG\n\
        AiEAlnX3FcBS4oQL5em6KMFHYKrxdUhzuXE0XdfbRtOpUUkCIQD9JhEfkSw93SD9\n\
        2cULAb4Qixyr13eAGkTOe5dOZZCrrA==\n\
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
    fn the_ca_must_be_constrained_to_exactly_the_management_and_relay_hosts() {
        let relay = ["relay.example.org"];
        assert_eq!(constrained_ca(GOOD_CA, &relay), Ok(()));
        // A comment is only text in the DER: it cannot pass for a constraint.
        assert!(constrained_ca(CA_WITH_A_COMMENT, &relay).is_err());
        for hosts in [vec!["relay.example.net"], vec!["evilexample.org"], vec!["org"], vec![""], vec![]] {
            assert!(constrained_ca(GOOD_CA, &hosts).is_err(), "{hosts:?}");
        }
        // The relay host may differ from the management host, and both may be permitted.
        let both = certificate(0x30, &[constrained(&[dns("mgmt.example.org"), dns("relay.example.org")])]);
        assert_eq!(constrained_ca(&both, &["mgmt.example.org", "relay.example.org"]), Ok(()));
        // Not a name above, below or besides the two hosts, and the management host must be there.
        for (label, names) in [
            ("a parent", vec!["example.org"]),
            ("a leading dot", vec![".relay.example.org"]),
            ("a third name", vec!["relay.example.org", "other.example.org"]),
            ("the overlay domain", vec!["relay.example.org", "netbird.selfhosted"]),
            ("only the relay", vec!["relay.example.org"]),
        ] {
            let subtrees: Vec<Vec<u8>> = names.iter().map(|name| dns(name)).collect();
            let ca = certificate(0x30, &[constrained(&subtrees)]);
            assert!(constrained_ca(&ca, &["mgmt.example.org", "relay.example.org"]).is_err(), "{label}");
        }
        let upper = certificate(0x30, &[constrained(&[dns("Relay.Example.ORG"), dns("mgmt.example.org.")])]);
        assert_eq!(constrained_ca(&upper, &["mgmt.example.org", "relay.example.org"]), Ok(()), "case and a trailing dot");
    }

    #[test]
    fn a_host_is_a_plain_name_of_two_or_more_labels() {
        assert_eq!(plain_host("Relay.Example.Org."), Ok("relay.example.org".to_string()));
        for host in ["", ".", ".selfhosted", "selfhosted", "a..b", "-a.example.org", "a-.example.org", "1.2.3.4", "a.b.7", "ex ample.org", "bücher.example.org", "a.example.org.."] {
            assert!(plain_host(host).is_err(), "{host:?}");
        }
        assert_eq!(relay_host("rels://Relay.Example.org.:33080"), Ok("relay.example.org".to_string()));
        assert_eq!(relay_host("rels://user:pw@relay.example.org:33080/x?y"), Ok("relay.example.org".to_string()));
        for relay in ["", "rels://:33080", "rels://.:33080", "rels://.selfhosted:33080", "rels://[::1]:33080", "rels://10.0.0.1:33080", "https://relay.example.org", "relay.example.org"] {
            assert!(relay_host(relay).is_err(), "{relay:?}");
        }
    }

    fn overlay_refusals(management: &str, relay: &str, domain: &str) -> Result<Vec<String>, String> {
        ca_hosts(management, relay, domain)
    }

    #[test]
    fn a_host_in_or_above_the_overlay_or_named_like_a_node_is_refused() {
        let id = NODE_ID;
        assert!(overlay_refusals("relay.example.org", "rels://relay.example.org:33080", "netbird.selfhosted").is_ok());
        for host in [
            format!("ragon-{id}.netbird.selfhosted"),
            format!("RAGON-{id}.NETBIRD.SELFHOSTED."),
            format!("mightling-{id}.netbird.selfhosted"),
            "anything.netbird.selfhosted".to_string(),
            "netbird.selfhosted".to_string(),
            "ragon-x.example.org".to_string(),
            "mightling-x.example.org.".to_string(),
        ] {
            for (management, relay) in [("relay.example.org".to_string(), format!("rels://{host}:33080")), (host.clone(), "rels://relay.example.org:33080".to_string())] {
                let answer = overlay_refusals(&management, &relay, "netbird.selfhosted");
                assert!(answer.is_err(), "{management} {relay}");
            }
        }
        // A single label (a parent of the overlay domain), empty, root and leading-dot relays.
        for relay in ["rels://selfhosted:33080", "rels://:33080", "rels://.:33080", "rels://.selfhosted:33080", "rels://10.1.2.3:33080"] {
            assert!(overlay_refusals("relay.example.org", relay, "netbird.selfhosted").is_err(), "{relay}");
        }
        // Any other overlay domain is refused whatever the join order (re-check 5 C1).
        assert!(overlay_refusals("relay.example.org", "rels://relay.example.org:33080", "mesh.example.org").is_err());
        assert!(overlay_refusals("relay.example.org", "rels://relay.example.org:33080", "").is_err());
    }

    #[test]
    fn verify_refuses_a_relay_that_names_the_overlay_even_when_the_ca_permits_exactly_it() {
        let nonce = "ab".repeat(16);
        let overlay = format!("ragon-{NODE_ID}.netbird.selfhosted");
        let ca = certificate(0x30, &[constrained(&[dns("relay.example.org"), dns(&overlay)])]);
        for relay in [format!("rels://{overlay}:33080"), format!("rels://{}.:33080", overlay.to_ascii_uppercase())] {
            let mut value: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
            value["ca"] = serde_json::Value::String(ca.clone());
            value["relay"] = serde_json::Value::String(relay.clone());
            let text = value.to_string();
            assert!(verify("12345678", &nonce, &answer("12345678", &nonce, &text), NODE_ID).is_err(), "{relay}");
        }
    }

    fn web_ca(names: &[&str]) -> String {
        certificate(0x30, &[constrained(&names.iter().map(|name| dns(name)).collect::<Vec<_>>())])
    }

    #[test]
    fn a_web_ca_must_permit_exactly_the_nodes_two_overlay_names() {
        let own = [format!("ragon-{NODE_ID}.netbird.selfhosted"), format!("mightling-{NODE_ID}.netbird.selfhosted")];
        let (a, b) = (own[0].as_str(), own[1].as_str());
        assert_eq!(web_ca_for(&web_ca(&[a, b]), NODE_ID, "netbird.selfhosted"), Ok(()));
        assert_eq!(web_ca_for(&web_ca(&[b, &a.to_ascii_uppercase()]), NODE_ID, "netbird.selfhosted"), Ok(()), "order and case");
        let other = "ragon-00000000-0000-0000-0000-000000000000.netbird.selfhosted";
        for (label, names) in [
            ("one of the two", vec![a]),
            ("a third name", vec![a, b, "relay.example.org"]),
            ("another node's name", vec![a, other]),
            ("the whole domain", vec![a, b, "netbird.selfhosted"]),
            ("a parent", vec!["netbird.selfhosted"]),
        ] {
            assert!(web_ca_for(&web_ca(&names), NODE_ID, "netbird.selfhosted").is_err(), "{label}");
        }
        // Without pathlen:0 it could sign other CAs.
        let no_pathlen = certificate(0x30, &[vec![extension(NAME_CONSTRAINTS, Some(0xff), &name_constraints(0xa0, &[dns(a), dns(b)]))]]);
        assert!(web_ca_for(&no_pathlen, NODE_ID, "netbird.selfhosted").is_err());
        assert!(web_ca_for(&format!("{GOOD_CA}\n{GOOD_CA}"), NODE_ID, "netbird.selfhosted").is_err(), "two certificates");
        assert!(web_ca_for(GOOD_CA, NODE_ID, "netbird.selfhosted").is_err(), "a CA for the management host");
    }

    #[test]
    fn a_bundle_with_a_wrong_web_ca_is_refused_and_one_without_is_still_accepted() {
        let nonce = "ab".repeat(16);
        let own = format!("ragon-{NODE_ID}.netbird.selfhosted");
        let both = web_ca(&[&own, &format!("mightling-{NODE_ID}.netbird.selfhosted")]);
        for (web, accepted) in [(both.as_str(), true), ("", true), (web_ca(&[&own]).as_str(), false), (GOOD_CA, false)] {
            let mut value: serde_json::Value = serde_json::from_str(&bundle_text()).unwrap();
            value["web_ca"] = serde_json::Value::String(web.to_string());
            let text = value.to_string();
            let result = verify("12345678", &nonce, &answer("12345678", &nonce, &text), NODE_ID);
            assert_eq!(result.is_ok(), accepted, "{web}");
        }
    }

    #[test]
    fn a_second_node_claiming_a_held_id_is_refused_and_a_rejoin_is_not() {
        let folder = std::env::temp_dir().join(format!("ragon-web-claim-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let held = folder.join("web-ca.pem");
        assert_eq!(claim_web_ca(&held, "CA-A", "first"), Ok(()), "nothing held");
        std::fs::write(&held, "CA-A\n").unwrap();
        assert_eq!(claim_web_ca(&held, "CA-A", "first"), Ok(()), "the same CA");
        assert!(claim_web_ca(&held, "CA-B", "impostor").unwrap_err().contains("impostor"));
        assert!(claim_web_ca(&held, "", "impostor").is_err(), "a bundle with no web CA does not skip the check");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn where_constraints_are_not_enforced_the_store_holds_one_nodes_cas_only() {
        let folder = std::env::temp_dir().join(format!("ragon-single-node-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert!(platform_enforces_name_constraints("linux"));
        assert!(!platform_enforces_name_constraints("some-new-os"), "unknown counts as not enforcing");
        assert_eq!(single_node_refusal("windows", &folder, NODE_ID), Ok(()), "the first node");
        std::fs::write(folder.join(format!("web-ca-{NODE_ID}.pem")), "x").unwrap();
        assert_eq!(single_node_refusal("windows", &folder, NODE_ID), Ok(()), "a rejoin of the same node");
        let other = "99999999-0000-0000-0000-000000000000";
        assert!(single_node_refusal("darwin", &folder, other).unwrap_err().contains(NODE_ID));
        let sibling = "7c1e0c7a-ffff-4b0c-9a7e-0d7a54f6b001";
        assert!(single_node_refusal("darwin", &folder, sibling).is_err(), "an id that shares its first eight characters");
        assert_eq!(single_node_refusal("linux", &folder, other), Ok(()), "enforced here");
        // The remote-access CA of a node counts as that node (web and remote-access together).
        let lone = std::env::temp_dir().join(format!("ragon-single-node-ra-{}", std::process::id()));
        std::fs::create_dir_all(&lone).unwrap();
        std::fs::write(lone.join("node-ca-99999999-0000-0000-0000-000000000000.crt"), "x").unwrap();
        assert!(single_node_refusal("windows", &lone, NODE_ID).is_err());
        let _ = std::fs::remove_dir_all(&folder);
        let _ = std::fs::remove_dir_all(&lone);
    }

    #[test]
    fn the_web_ca_has_its_own_entry_per_full_node_id() {
        let ca = Path::new("/tmp/x.crt");
        let commands = web_trust_commands("linux", ca, NODE_ID, Some("update-ca-certificates")).unwrap();
        assert!(commands[0].last().unwrap().ends_with(&format!("ragon-web-{NODE_ID}.crt")), "{commands:?}");
        let overlay = trust_commands("linux", ca, NODE_ID, Some("update-ca-certificates")).unwrap();
        assert!(overlay[0].last().unwrap().ends_with("ragon-node-7c1e0c7a.crt"));
        assert!(web_trust_commands("linux", ca, "../etc", Some("update-ca-certificates")).is_err());
        assert!(web_trust_commands("windows", ca, NODE_ID, None).unwrap()[0].contains(&"certutil".to_string()));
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
        assert!(constrained_ca(&trailing, &["relay.example.org"]).is_err(), "a byte past the certificate");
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
    fn a_dns_constraint_may_have_any_case_and_a_trailing_dot() {
        for name in ["relay.example.org", "Relay.Example.ORG", "relay.example.org."] {
            assert_eq!(constrained_ca(&certificate(0x30, &[constrained(&[dns(name)])]), &["relay.example.org"]), Ok(()), "{name}");
        }
    }

    #[test]
    fn a_ca_read_by_hand_still_needs_each_check() {
        let host = &["relay.example.org"][..];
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
            assert!(constrained_ca(&ca, host).is_err(), "{label}");
        }
        assert_eq!(constrained_ca(&certificate(0x30, &[good]), host), Ok(()), "the same CA without the fault");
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
            ("management_url", "https://".to_string(), "is not an HTTPS URL"),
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
    fn the_command_line_wants_join_and_eight_digits() {
        let args = |line: &str| line.split(' ').map(str::to_string).collect::<Vec<_>>();
        assert_eq!(Request::from_args(&args("join --code 12345678")), Request::Join { code: "12345678".into(), node: None });
        assert_eq!(
            Request::from_args(&args("join --code=1234-5678 --node gx10")),
            Request::Join { code: "12345678".into(), node: Some("gx10".into()) }
        );
        for bad in ["join", "join --code 1234567", "join --code abcdefgh", "leave --code 12345678", "join --code 12345678 --x"] {
            assert_eq!(Request::from_args(&args(bad)), Request::Usage, "{bad}");
        }
        assert_eq!(parse_code("1234 5678").as_deref(), Some("12345678"));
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
        assert_eq!(windows[0][..4], ["certutil", "-addstore", "-f", "Root"]);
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
        let linux = install_commands("linux", Path::new("/tmp/x/netbird"));
        assert_eq!(linux[0], vec!["sudo", "install", "-m", "0755", "/tmp/x/netbird", "/usr/local/bin/netbird"]);
        assert_eq!(linux[1][1..], ["/usr/local/bin/netbird", "service", "install"]);
        let windows = install_commands("windows", Path::new("C:\\t\\netbird.exe"));
        assert!(windows[1].last().unwrap().ends_with("\\Ragon\\NetBird\\netbird.exe"));
        assert_eq!(windows[2][1..], ["service", "install"]);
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
            node: Node { node: id.into(), name: name.into(), address: "192.168.50.5".into(), model_port: 8000, ..Node::default() },
            addresses: vec!["192.168.50.5".into()],
            proto: 1,
            state: "ready".into(),
            main,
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
        assert_eq!(
            Request::from_args(&args(&["join", "--code=1234-5678", "--node"])),
            Request::Join { code: "12345678".into(), node: None },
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
        assert_eq!(trust_commands("windows", ca, "id", None).unwrap()[0][..3], ["certutil", "-addstore", "-f"]);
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

    fn updates(root: &Path) -> usize {
        std::fs::read_to_string(root.join("update.log")).map_or(0, |log| log.lines().count())
    }

    /// What `trust_ca` does, without sudo: the pin checked, staged, planned and run.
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
        let _ = std::fs::remove_dir_all(&root);
    }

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
    fn the_pinned_primary_is_the_active_account_and_its_pinned_ca() {
        let home = std::env::temp_dir().join(format!("ragon-trust-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(pinned_primary(&home), None);
        crate::auth::switcher::set_active(&home, PRIMARY).unwrap();
        assert_eq!(pinned_primary(&home), None, "signed in but no CA pinned yet");
        let pem_path = crate::auth::pin::path(&home, PRIMARY);
        std::fs::create_dir_all(pem_path.parent().unwrap()).unwrap();
        std::fs::write(&pem_path, pem("A")).unwrap();
        assert_eq!(pinned_primary(&home), Some((PRIMARY.to_string(), pem_path)));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn trust_ca_takes_only_remove() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<String>>();
        assert_eq!(Request::from_args(&args(&["trust-ca"])), Request::TrustCa { remove: false });
        assert_eq!(Request::from_args(&args(&["trust-ca", "--remove"])), Request::TrustCa { remove: true });
        assert_eq!(Request::from_args(&args(&["trust-ca", "--remove", "x"])), Request::Usage);
        assert_eq!(Request::from_args(&args(&["trust-ca", "--add"])), Request::Usage);
    }
}
