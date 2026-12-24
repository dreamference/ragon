//! TLS configurations for the service's front and the node's client (rustls, the aws-lc provider
//! named explicitly). Protocol versions are rustls's safe defaults: 1.2 and 1.3 only. There is no
//! switch that skips certificate or host-name verification: a client built here always verifies,
//! against the system's roots or against roots the caller hands in.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use std::path::Path;
use std::sync::Arc;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// The server's configuration from a PEM chain and a PEM private key. An unreadable, empty or
/// mismatched file is an error; the caller stops (it never serves plain instead).
pub fn server_config(cert_pem: &Path, key_pem: &Path) -> Result<Arc<ServerConfig>, String> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_pem)
        .map_err(|e| format!("cannot read the certificate file: {e}"))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("the certificate file is damaged: {e}"))?;
    if certs.is_empty() {
        return Err("the certificate file holds no certificate".to_string());
    }
    let key = PrivateKeyDer::from_pem_file(key_pem).map_err(|e| format!("cannot read the key file: {e}"))?;
    let cfg = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| format!("the certificate and key do not match: {e}"))?;
    Ok(Arc::new(cfg))
}

/// The client's configuration: `roots` when given (tests), else the system's trust store. An empty
/// store is an error, never an open door.
pub fn client_config(roots: Option<RootCertStore>) -> Result<Arc<ClientConfig>, String> {
    let roots = match roots {
        Some(r) => r,
        None => {
            let mut store = RootCertStore::empty();
            let loaded = rustls_native_certs::load_native_certs();
            for cert in loaded.certs {
                let _ = store.add(cert);
            }
            store
        }
    };
    if roots.is_empty() {
        return Err("no trusted certificate roots are available to verify the name service".to_string());
    }
    let cfg = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}
