//! The rest of `ragon node remote setup` around [`crate::setup::control_plane`]: what it was given
//! checked against this node, the plan said before anything changes, the box's facts judged, the
//! control plane's certificate put where it serves it, and `remote.json` (the Linux
//! `_setup_inputs`, `plan_lines`, `_stage_box_facts`, `RemoteRelayCertificate.box_files` and
//! `_stage_node_peer`'s record). The launcher runs the stages in the Linux order: the box's facts,
//! the certificates, the control plane, the box, the tunnel, the node's own peer.

use std::path::{Path, PathBuf};

use ragon_supervisor::json::Value;

use crate::box_deploy::{self, RELAY_PORT, STUN_PORT};
use crate::ca;
use crate::control_plane::{self, BOX_PUBLIC_PORT, NETBIRD_VERSION, OVERLAY_DOMAIN};
use crate::paths::RemoteDirs;

/// Kept across a rerun: what `remote certificate` recorded (spec §15) and the relay's own name.
pub const KEPT_KEYS: [&str; 3] = ["public_certificate", "relay_name", "relay_pushed"];

/// What setup writes anew each time ([`record`]), `box_only` by leaving it out. A field in neither
/// list (the hooks name and its cleanup record, a later version's) stays with its box.
const REBUILT_KEYS: [&str; 10] = [
    "dns_name",
    "overlay_name",
    "overlay_domain",
    "netbird_version",
    "ca_scope",
    "set_up",
    "ssh",
    "node_peer",
    "peer_check_pending",
    "box_only",
];

/// The run's facts once its inputs are checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inputs {
    pub dns_name: String,
    /// The domain a new CA may sign under.
    pub scope: String,
    /// The SSH destination when it is not the DNS name.
    pub ssh_to: Option<String>,
    pub node_id: String,
    pub overlay_name: String,
}

impl Inputs {
    pub fn destination(&self) -> &str {
        self.ssh_to.as_deref().unwrap_or(&self.dns_name)
    }
}

fn text<'a>(record: Option<&'a Value>, key: &str) -> Option<&'a str> {
    record?.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// Checks what `setup` was given against this node and what is set up already (the Linux
/// `_setup_inputs`): Err is the exit status and the reason.
pub fn inputs(
    dirs: &RemoteDirs,
    dns_name: &str,
    ssh: Option<&str>,
    ca_scope: Option<&str>,
    node_id: Option<&str>,
    existing: Option<&Value>,
) -> Result<Inputs, (i32, String)> {
    let dns_name = dns_name.trim().to_ascii_lowercase().trim_end_matches('.').to_string();
    let scope = ca_scope
        .map(str::to_string)
        .unwrap_or_else(|| ca::default_ca_scope(&dns_name))
        .trim()
        .to_ascii_lowercase()
        .trim_matches('.')
        .to_string();
    // A dotted address has a numeric last label: no top-level domain is numeric (the Linux check).
    let numeric_tld = dns_name.rsplit('.').next().is_some_and(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit()));
    if !box_deploy::valid_dns_name(&dns_name) || !dns_name.contains('.') || numeric_tld {
        return Err((2, format!("{dns_name:?} is not a DNS name (an address is refused: remote access writes none down). Give the box's public name, e.g. remote.example.org.")));
    }
    if let Some(rule) = unsafe_host_reason(&dns_name) {
        return Err((2, format!("{dns_name} {rule}. Nothing was set up.")));
    }
    if !ca::in_scope(&dns_name, &scope) {
        return Err((2, format!("{dns_name} is not under the CA scope {scope}.")));
    }
    let Some(node_id) = node_id.map(str::trim).filter(|id| crate::inventory::canonical_node_id(id).as_deref() == Some(*id)) else {
        return Err((1, "This machine is not a Ragon node yet (it has no node id). Start its model server once: ragon server start".into()));
    };
    let before = text(existing, "dns_name");
    if before.is_some_and(|name| name != dns_name) && ca::ca_certificate(dirs).is_file() && !ca::permits(dirs, &dns_name) {
        return Err((
            1,
            format!(
                "Remote access is set up through {}, and the node's CA may not sign {dns_name}.\n   A box under another name needs a new CA and a new enrolment of every client:\n   ragon node remote remove --purge, then ragon node remote setup {dns_name}",
                before.unwrap_or_default()
            ),
        ));
    }
    let mut ssh_to = ssh.map(str::to_string);
    if ssh_to.is_none() && before == Some(dns_name.as_str()) {
        ssh_to = text(existing, "ssh").map(str::to_string);
    }
    let ssh_to = ssh_to.map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && *s != dns_name);
    if let Some(problem) = ssh_to.as_deref().and_then(box_deploy::ssh_destination_problem) {
        return Err((2, problem));
    }
    Ok(Inputs { overlay_name: control_plane::overlay_name(node_id), node_id: node_id.to_string(), dns_name, scope, ssh_to })
}

/// What `setup` will change, said before anything is done (the Linux `plan_lines`, with the
/// supervisor's sidecars where Linux has a container and a user unit).
/// Which rule the box's name breaks (`RemoteSettings.unsafe_host_reason`, spec §4.1 step 2, R17 F1):
/// a name only a node's overlay name may have (`ragon-`, `mightling-`), or one equal to, under or
/// above the overlay domain, which the node's CA would then sign for. The client's join refuses
/// the same names, so a box under one could never be enrolled. `name` is lower-case, no trailing dot.
fn unsafe_host_reason(name: &str) -> Option<String> {
    if NODE_PEER_PREFIXES.iter().any(|prefix| name.starts_with(prefix)) {
        return Some("starts with ragon- or mightling-, a name only a node's overlay name may have".to_string());
    }
    let domain = OVERLAY_DOMAIN;
    if name == domain {
        Some(format!("is the overlay domain {domain}"))
    } else if name.ends_with(&format!(".{domain}")) {
        Some(format!("lies under the overlay domain {domain}"))
    } else if domain.ends_with(&format!(".{name}")) {
        Some(format!("lies above the overlay domain {domain}"))
    } else {
        None
    }
}

pub fn plan_lines(inputs: &Inputs) -> Vec<String> {
    let dns = &inputs.dns_name;
    vec![
        format!("Remote access through {dns} (NetBird {NETBIRD_VERSION}). This will:"),
        "  On this node:".into(),
        format!(
            "    - make the node's certificate authority (name-constrained to {} and the relay's name, nothing else) if there is none, and certificates from it",
            inputs.dns_name
        ),
        "    - run NetBird's management and signal as the node's sidecar netbird-server, on loopback, behind its firewall blocks".into(),
        format!("    - keep an SSH tunnel to {dns} (the node's sidecar netbird-tunnel)"),
        format!("    - install NetBird's client and the CA, and join the overlay as {}", inputs.overlay_name),
        format!("  On {dns}, over your SSH (ssh {}, root or passwordless sudo):", inputs.destination()),
        format!("    - install haproxy (the only package) on {BOX_PUBLIC_PORT}, TCP only, passing the box's own name to the tunnel"),
        format!("    - install NetBird's relay with STUN (ports {RELAY_PORT} TCP/UDP and {STUN_PORT} UDP), a pinned binary"),
        "    - add the account ragon-tunnel, which may only hold the tunnel's listener".into(),
        format!("    - open {BOX_PUBLIC_PORT}/tcp, {RELAY_PORT}/tcp+udp and {STUN_PORT}/udp in its firewall if ufw or firewalld runs"),
        "  Nothing else is installed on the box, and it never holds a key of the overlay.".into(),
    ]
}

fn fact<'a>(facts: &'a [(String, String)], key: &str) -> Option<&'a str> {
    facts.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Why the box cannot take the setup, from [`box_deploy::probe`]'s facts (the Linux `_stage_box_facts`).
pub fn box_problem(facts: &[(String, String)], inputs: &Inputs) -> Option<String> {
    let (dns, destination) = (&inputs.dns_name, inputs.destination());
    Some(if let Some(error) = fact(facts, "error") {
        format!(
            "`ssh {destination}` did not work: {error}\n   Set it up so that `ssh {destination}` logs in with your key (or name a Host alias with --ssh), then run this again."
        )
    } else if fact(facts, "root") != Some("yes") {
        format!("On {dns} you are neither root nor allowed passwordless sudo; the setup needs one.")
    } else if fact(facts, "arch").is_none_or(str::is_empty) {
        format!("{dns} is neither amd64 nor arm64; NetBird's relay is pinned for those two.")
    } else if !matches!(fact(facts, "packages"), Some("apt" | "dnf")) {
        format!("{dns} has neither apt nor dnf to install haproxy from.")
    } else if !fact(facts, "host_key").is_some_and(|key| key.starts_with("ssh-ed25519 ")) {
        format!("{dns} has no ed25519 host key for the tunnel to check.")
    } else {
        return None;
    })
}

/// The box's fact `key` ([`box_problem`] said there is one).
pub fn box_fact<'a>(facts: &'a [(String, String)], key: &str) -> &'a str {
    fact(facts, key).unwrap_or_default()
}

/// The relay's own public name once it has a certificate of its own, else the box's name.
pub fn relay_name<'a>(existing: Option<&'a Value>, dns_name: &'a str) -> &'a str {
    text(existing, "relay_name").unwrap_or(dns_name)
}

/// The certificate and key the box's relay gets: the relay's public ones once it has them, else
/// the node CA's, so a rerun never puts the node CA's back (`RemoteRelayCertificate.box_files`).
pub fn relay_files(dirs: &RemoteDirs, dns_name: &str, relay_name: &str, node_ca: (PathBuf, PathBuf)) -> (PathBuf, PathBuf) {
    if relay_name == dns_name {
        return node_ca;
    }
    let public = crate::public_cert::files(dirs, relay_name, false);
    if public.0.is_file() && public.1.is_file() { public } else { node_ca }
}

/// The overlay name the node holds already, when the record says it enrolled (or was checking
/// its name) under one of its own names (`RemoteSettings.enrolled_overlay_name`).
pub fn enrolled_overlay_name(node_id: &str, existing: Option<&Value>) -> Option<String> {
    let record = existing?;
    let flag = |key: &str| record.get(key) == Some(&Value::Bool(true));
    if !flag("node_peer") && !flag("peer_check_pending") {
        return None;
    }
    let name = text(existing, "overlay_name")?.to_ascii_lowercase();
    let name = name.trim_end_matches('.');
    let domain = text(existing, "overlay_domain").unwrap_or(OVERLAY_DOMAIN).to_ascii_lowercase();
    let domain = domain.trim_end_matches('.');
    let id = node_id.to_ascii_lowercase();
    if !name.split('.').all(|label| box_deploy::valid_dns_name(label)) {
        return None;
    }
    let own = NODE_PEER_PREFIXES.iter().any(|p| name == format!("{p}{id}.{domain}"));
    own.then(|| name.to_string())
}

/// The node peer's name prefixes: `ragon_node_locator::OVERLAY_PREFIX` and its legacy ones (the
/// crate does not link the locator; the launcher's tests check they agree).
pub const NODE_PEER_PREFIXES: [&str; 2] = ["ragon-", "mightling-"];

/// How far the node's own peer got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerOutcome {
    /// Management names the node by this overlay name.
    Confirmed(String),
    /// Not yet confirmed under this name (a rerun checks again).
    Pending(String),
    /// Not joined: the box and the tunnel are up, the node is no peer.
    NotJoined,
}

/// `remote.json` for this run: the new facts, what a rerun keeps ([`KEPT_KEYS`], and on the same
/// box every field this version does not write), and the node's peer as far as it got. `set_up` is the local time, `%Y-%m-%dT%H:%M:%S%z`.
pub fn record(existing: Option<&Value>, inputs: &Inputs, peer: &PeerOutcome, set_up: &str) -> Value {
    let mut out = Value::Object(Vec::new());
    out.set("dns_name", Value::str(&inputs.dns_name));
    out.set("overlay_name", Value::str(&inputs.overlay_name));
    out.set("overlay_domain", Value::str(OVERLAY_DOMAIN));
    out.set("netbird_version", Value::str(NETBIRD_VERSION));
    out.set("ca_scope", Value::str(&inputs.scope));
    out.set("set_up", Value::str(set_up));
    if let Some(ssh) = &inputs.ssh_to {
        out.set("ssh", Value::str(ssh));
    }
    for key in KEPT_KEYS {
        if let Some(value) = existing.and_then(|r| r.get(key)).filter(|v| v.truthy()) {
            out.set(key, value.clone());
        }
    }
    if let Some(Value::Object(fields)) = existing.filter(|r| text(Some(*r), "dns_name") == Some(inputs.dns_name.as_str())) {
        for (key, value) in fields {
            if !KEPT_KEYS.contains(&key.as_str()) && !REBUILT_KEYS.contains(&key.as_str()) {
                out.set(key, value.clone());
            }
        }
    }
    let domain_of = |name: &str| name.split_once('.').map_or(OVERLAY_DOMAIN.to_string(), |(_, d)| d.to_string());
    match peer {
        PeerOutcome::Confirmed(name) => {
            out.set("overlay_name", Value::str(name));
            out.set("overlay_domain", Value::str(domain_of(name)));
            out.set("node_peer", Value::Bool(true));
        }
        PeerOutcome::Pending(name) => {
            out.set("overlay_name", Value::str(name));
            out.set("overlay_domain", Value::str(domain_of(name)));
            out.set("peer_check_pending", Value::Bool(true));
        }
        PeerOutcome::NotJoined => {
            // A peer the node held before stays its own until a rerun confirms or loses it.
            for key in ["node_peer", "peer_check_pending"] {
                if let Some(Value::Bool(true)) = existing.and_then(|r| r.get(key)) {
                    out.set(key, Value::Bool(true));
                    if let Some(name) = text(existing, "overlay_name") {
                        out.set("overlay_name", Value::str(name));
                        out.set("overlay_domain", Value::str(domain_of(name)));
                    }
                }
            }
        }
    }
    out
}

/// Writes `remote.json` whole (temporary file, then rename), private like the rest of the state. It
/// names that box from now on, so the box's note as an unfinished one goes; another box's stays.
pub fn write_record(dirs: &RemoteDirs, record: &Value) -> Result<(), String> {
    crate::setup::write_private(&dirs.state, &dirs.record(), &record.to_json_pretty()).map_err(|e| e.0)?;
    // A note that cannot be used stays as it is: `remove` says so.
    if let Ok(mut boxes) = unfinished_boxes(dirs) {
        boxes.retain(|noted| destination(noted) != destination(record));
        keep_unfinished(dirs, boxes)?;
    }
    Ok(())
}

/// The note of the boxes that setup began to change, or that a removal did not reach, and that
/// `remote.json` need not name. A file of its own: everything that reads `remote.json` takes the box
/// there for one that is set up.
pub fn unfinished_box(dirs: &RemoteDirs) -> PathBuf {
    dirs.state.join("box-unfinished.json")
}

/// Where ssh reaches the box that `named` names, as `remote.json` does; None when it names none.
pub fn destination(named: &Value) -> Option<&str> {
    let name = text(Some(named), "dns_name")?;
    Some(text(Some(named), "ssh").unwrap_or(name))
}

/// The boxes of [`unfinished_box`]: none without the file, Err when it is there and cannot be used.
pub fn unfinished_boxes(dirs: &RemoteDirs) -> Result<Vec<Value>, String> {
    let path = unfinished_box(dirs);
    let Some(held) = crate::record_fault::text(&path)? else { return Ok(Vec::new()) };
    ragon_supervisor::json::parse(&held)
        .ok()
        .and_then(|note| note.get("boxes").and_then(Value::as_array).cloned())
        .filter(|boxes| boxes.iter().all(|noted| destination(noted).is_some()))
        .ok_or_else(|| format!("{} cannot be used", path.display()))
}

/// Writes [`unfinished_box`] with these boxes, each once; without any the file goes.
pub fn keep_unfinished(dirs: &RemoteDirs, boxes: Vec<Value>) -> Result<(), String> {
    let path = unfinished_box(dirs);
    let mut kept: Vec<Value> = Vec::new();
    for noted in boxes {
        if !kept.iter().any(|held| destination(held) == destination(&noted)) {
            kept.push(noted);
        }
    }
    if kept.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not remove {}: {e}", path.display())),
            _ => Ok(()),
        };
    }
    let mut note = Value::Object(Vec::new());
    note.set("boxes", Value::Array(kept));
    crate::setup::write_private(&dirs.state, &path, &note.to_json_pretty()).map_err(|e| e.0)
}

/// A box as [`unfinished_box`] names it.
pub fn named_box(dns_name: &str, ssh_to: Option<&str>) -> Value {
    let mut named = Value::Object(Vec::new());
    named.set("dns_name", Value::str(dns_name));
    if let Some(ssh) = ssh_to {
        named.set("ssh", Value::str(ssh));
    }
    named
}

/// Adds this setup's box to [`unfinished_box`].
pub fn note_box(dirs: &RemoteDirs, inputs: &Inputs) -> Result<(), String> {
    let mut boxes = unfinished_boxes(dirs)
        .map_err(|why| format!("{why}: it may name a box that still has to be cleaned. Repair it, or delete it when that box is gone for good."))?;
    boxes.push(named_box(&inputs.dns_name, inputs.ssh_to.as_deref()));
    keep_unfinished(dirs, boxes)
}

/// The lock that setup and remove hold from their first look at the records to their end, as
/// `ragon-admin remote` does with the same file. Nothing deletes it: a command that waits for the old
/// file would hold a lock that the next one, with a new file, does not see.
pub fn command_lock(dirs: &RemoteDirs) -> PathBuf {
    dirs.state.join("hooks.lock")
}

/// Takes [`command_lock`], after the command that holds it now.
pub fn one_command(dirs: &RemoteDirs) -> Result<std::fs::File, String> {
    let path = command_lock(dirs);
    let failed = |e: std::io::Error| format!("Could not lock {}: {e}", path.display());
    ca::private_folder(&dirs.state, &dirs.state).map_err(|e| e.to_string())?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(failed)?;
    if file.try_lock().is_err() {
        println!("Another remote access command is running; waiting for it to finish…");
        file.lock().map_err(failed)?;
    }
    Ok(file)
}

/// Puts the node CA's control-plane certificate and key where the control plane serves them,
/// unless it serves the public certificate (spec §15: it stays the control plane's across a
/// rerun). Each file is written only when it changes.
pub fn serve_certificate(dirs: &RemoteDirs, public: bool, issued: (&Path, &Path)) -> Result<(), String> {
    let served = crate::public_cert::served_files(dirs);
    if public && served.0.is_file() && served.1.is_file() {
        return Ok(());
    }
    // Both new files are written in full beside the pair in use before either replaces it (the key
    // first, as `public_cert::serve` does): a write that fails never leaves a certificate that is
    // not its key's, which the control plane would refuse to load at its next start.
    let mut staged: Vec<(PathBuf, &PathBuf)> = Vec::new();
    let staging = (|| -> Result<(), String> {
        for (from, to) in [(issued.1, &served.1), (issued.0, &served.0)] {
            let text = std::fs::read_to_string(from).map_err(|e| format!("Cannot read {}: {e}", from.display()))?;
            if std::fs::read_to_string(to).ok().as_deref().map(str::trim_end) != Some(text.trim_end()) {
                let new = to.with_file_name(format!("{}.new", to.file_name().unwrap_or_default().to_string_lossy()));
                crate::setup::write_private(&dirs.server, &new, text.trim_end()).map_err(|e| e.0)?;
                staged.push((new, to));
            }
        }
        Ok(())
    })();
    if let Err(error) = staging {
        staged.iter().for_each(|(new, _)| drop(std::fs::remove_file(new)));
        return Err(error);
    }
    let mut moved = Ok(());
    for (new, to) in &staged {
        if moved.is_ok() {
            moved = crate::ca::replace(new, to).map_err(|e| e.to_string());
        }
        if moved.is_err() {
            let _ = std::fs::remove_file(new);
        }
    }
    moved
}

#[cfg(test)]
#[path = "setup_run_tests.rs"]
mod tests;
