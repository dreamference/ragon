//! The TLS of a node's port, on a node without Python (macOS, Windows): it accepts its primary's
//! certificate only (FRONTDOOR R35). The Linux node's is `ClusterTls.node_server_context`
//! (dreamference/node/cluster_tls.py), with the same rules: TLS 1.3, a certificate for a client
//! from this authority that is not on its revocation list, and no resumed session, which would
//! skip that list.
//!
//! Nothing listens with it yet: ragon-tracker #1118 puts it on the port.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, CertificateRevocationListDer, PrivateKeyDer};
use rustls::server::{NoServerSessionStorage, WebPkiClientVerifier};
use rustls::{RootCertStore, ServerConfig};

use crate::cluster_certificate::{NODE_FILE, TRUST_FILE, Trust};

type Files = (Vec<u8>, String);

/// The port's configuration, always that of the files as they are now.
pub struct NodePort {
    folder: PathBuf,
    current: Mutex<Option<(Files, Arc<ServerConfig>)>>,
}

impl NodePort {
    /// The port of the node whose certificates are in `folder` (`cluster_certificate::directory`).
    pub fn new(folder: &Path) -> NodePort {
        NodePort { folder: folder.to_path_buf(), current: Mutex::new(None) }
    }

    /// The configuration for the next connection: ask for it once for each, so that a revocation
    /// or a renewal needs no restart. Connections already open are the caller's to close.
    ///
    /// # Errors
    /// When a file is missing or unusable. Never a reason to serve without TLS: end the connection.
    pub fn config(&self) -> Result<Arc<ServerConfig>, String> {
        let read = |name: &str| fs::read(self.folder.join(name)).map_err(|error| format!("the cluster certificate is missing: {name}: {error}"));
        // The certificate is read first: an install writes it last, so the trust read after it is
        // never older than it.
        let own = read(NODE_FILE)?;
        let trust = String::from_utf8(read(TRUST_FILE)?).map_err(|_| "the cluster certificate is unusable: not text")?;
        let files = (own, trust);
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((held, config)) = current.as_ref()
            && *held == files
        {
            return Ok(config.clone());
        }
        let config = Arc::new(build(&files).map_err(|error| format!("the cluster certificate is unusable: {error}"))?);
        *current = Some((files, config.clone()));
        Ok(config)
    }
}

fn build((own, trust): &Files) -> Result<ServerConfig, String> {
    let trust = Trust::parse(trust)?;
    let chain = CertificateDer::pem_slice_iter(own).collect::<Result<Vec<_>, _>>().map_err(|error| format!("{error:?}"))?;
    let key = PrivateKeyDer::from_pem_slice(own).map_err(|error| format!("{error:?}"))?;
    let mut roots = RootCertStore::empty();
    roots.add(CertificateDer::from(trust.authority)).map_err(|error| error.to_string())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .with_crls([CertificateRevocationListDer::from(trust.list)])
        .only_check_end_entity_revocation()
        .build()
        .map_err(|error| error.to_string())?;
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .and_then(|builder| builder.with_client_cert_verifier(verifier).with_single_cert(chain, key))
        .map_err(|error| error.to_string())?;
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(config)
}
