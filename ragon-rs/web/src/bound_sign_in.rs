//! The home's one sign-in, as this server reads and uses it: `auth.json` counts only with the record of
//! the primary it belongs to (`primary.json`), so an older file, a damaged one or one without that record
//! is signed out. It is sent to this machine's own primary and to no other: a home may be signed in to
//! another primary than the one whose services answer on this machine's loopback.

use std::path::{Path, PathBuf};

use ragon_primary_store as store;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde_json::Value;
use sha2::Digest;

use crate::primary_only::Role;

/// The cluster's authority on a machine of it (dreamference/node/cluster_tls.py).
const CLUSTER_AUTHORITY: &str = ".local/share/dreamference/cluster-tls/trust.pem";

/// The primary the home is signed in to, and the credential as the app-server keeps it.
pub fn read(codex_home: &Path) -> Option<(store::Primary, Value)> {
    let primary = store::primary(codex_home).ok()??;
    let document = store::read_bound(codex_home, &primary).ok()??;
    Some((primary, document))
}

/// The account the home is signed in to; None for a key, which is no person's sign-in.
pub fn account(codex_home: &Path) -> Option<String> {
    text(&read(codex_home)?.1, "account_id")
}

/// [`account`] for one who must know that nobody is signed in: an error is a store that does not answer.
///
/// # Errors
/// The record or the sign-in could not be read.
pub(crate) fn account_if_known(codex_home: &Path) -> std::io::Result<Option<String>> {
    let Some(primary) = store::primary(codex_home)? else { return Ok(None) };
    match store::read_bound(codex_home, &primary)? {
        Some(document) => Ok(text(&document, "account_id")),
        None if store::primary(codex_home)?.as_ref() == Some(&primary) => Ok(None),
        None => Err(std::io::Error::other("the sign-in was replaced while it was read")),
    }
}

/// Whether the home was signed in to another primary than the one of this machine since: a bridge set up
/// here stops until it is set up again. A record that names nobody stops it too, and so does a node that
/// cannot say whose it is; a home without a record, and a computer that is no node, say nothing.
pub(crate) fn elsewhere(server: &crate::server::Server) -> bool {
    let home = &server.config.codex_home;
    let recorded = || home.join("primary.json").symlink_metadata().is_ok();
    let Some(here) = server.primary.here(home) else { return server.primary.is_node() && recorded() };
    match store::primary(home) {
        Ok(Some(record)) => !here.is(&record),
        _ => recorded(),
    }
}

/// A field of the sign-in's tokens that says something.
pub(crate) fn text(document: &Value, field: &str) -> Option<String> {
    document.get("tokens")?.get(field)?.as_str().filter(|text| !text.is_empty()).map(str::to_string)
}

/// The primary that answers on this machine's loopback: itself, or the one it follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Here {
    id: String,
    authorities: Vec<PathBuf>,
    /// The authority of this machine's own gate, on the primary alone.
    gate: Option<PathBuf>,
}

impl Here {
    /// None for a computer that is no node, and for one that waits for its primary.
    pub(crate) fn of(role: &Role, home: &Path, codex_home: &Path, node_id: Option<&Path>) -> Option<Here> {
        let cluster = home.join(CLUSTER_AUTHORITY);
        match role {
            Role::Unpaired => None,
            Role::Secondary(id) => {
                let pins = codex_home.join("nodes").join(id);
                let authorities = ["ca.pem", "door-ca.pem", "machine-ca.pem"].iter().map(|file| pins.join(file)).chain([cluster]).collect();
                Some(Here { id: id.clone(), authorities, gate: None }).filter(|here| !here.id.is_empty())
            }
            Role::Single | Role::Primary => {
                let id = std::fs::read_to_string(node_id?).ok()?.trim().to_string();
                let machine = home.join(crate::tls::TLS_DIR).join("ca.pem");
                (!id.is_empty()).then(|| Here { id, authorities: vec![machine.clone(), cluster], gate: Some(machine) })
            }
        }
    }

    /// Whether `record` names this primary, by its id and by an authority of it that this machine has.
    pub(crate) fn is(&self, record: &store::Primary) -> bool {
        record.primary_id == self.id && self.authorities.iter().any(|file| shows(file, &record.authority_sha256))
    }

    /// The TLS configuration of a client of this machine's own gate at `host` and `port`.
    pub(crate) fn gate_tls(&self, host: &str, port: u16) -> Option<rustls::ClientConfig> {
        let pem = std::fs::read(self.gate.as_ref()?).ok()?;
        crate::accounts_forward::trust(&pem, Some(&self.id), host, port, false).config().ok()
    }
}

pub(crate) fn node_id_file(home: &Path) -> Option<PathBuf> {
    if cfg!(windows) { ragon_node_locator::node_id_file() } else { Some(home.join(".config/dreamference/node-id")) }
}

/// The SHA-256 of the authority a node with the home `home` answers for: its cluster's where it has one, else
/// that of its own certificate `machine` (PEM). None when the cluster's is there and cannot be read: the
/// machine's is never named in its place.
pub(crate) fn authority_named(home: Option<&Path>, machine: &[u8]) -> Option<String> {
    let cluster = match home.map(|home| std::fs::read(home.join(CLUSTER_AUTHORITY))) {
        None => None,
        Some(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => None,
        Some(kept) => Some(kept.ok()?),
    };
    let der = CertificateDer::pem_slice_iter(cluster.as_deref().unwrap_or(machine)).next()?.ok()?;
    rustls::server::ParsedCertificate::try_from(&der).ok()?;
    Some(sha256_hex(&der))
}

fn sha256_hex(der: &[u8]) -> String {
    sha2::Sha256::digest(der).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether a certificate in the PEM `file` has the SHA-256 `authority`.
fn shows(file: &Path, authority: &str) -> bool {
    let Ok(pem) = std::fs::read(file) else { return false };
    CertificateDer::pem_slice_iter(&pem).flatten().any(|der| sha256_hex(&der).eq_ignore_ascii_case(authority))
}
