//! Whom an https connection trusts: the public authorities built in, and those this computer
//! trusts (#5518). A company adds its own to the computer's list; without them every page behind
//! its proxy is refused. The built-in ones stay, for a computer that has no list.

use std::sync::Arc;
use std::sync::OnceLock;

use rustls::ClientConfig;
use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use ureq::ReadWrite;
use ureq::TlsConnector;

/// Reads the computer's list at the first https connection, once per command: a command that
/// only asks the search service on this machine never needs it.
pub struct ComputerTrust;

impl TlsConnector for ComputerTrust {
    fn connect(
        &self,
        dns_name: &str,
        io: Box<dyn ReadWrite>,
    ) -> Result<Box<dyn ReadWrite>, ureq::Error> {
        static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
        CONFIG
            .get_or_init(|| {
                // A list that cannot be read leaves the built-in authorities.
                let roots = authorities(rustls_native_certs::load_native_certs().certs);
                let config = ClientConfig::builder_with_provider(
                    rustls::crypto::ring::default_provider().into(),
                )
                .with_safe_default_protocol_versions()
                .expect("ring has the suites of TLS 1.2 and 1.3")
                .with_root_certificates(roots)
                .with_no_client_auth();
                Arc::new(config)
            })
            .connect(dns_name, io)
    }
}

/// The built-in authorities and `computer`'s; a certificate that is not one is left out.
fn authorities(computer: Vec<CertificateDer<'static>>) -> RootCertStore {
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    roots.add_parsable_certificates(computer);
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_authorities_stay_whatever_the_computer_lists() {
        let built_in = webpki_roots::TLS_SERVER_ROOTS.len();
        assert!(built_in > 0);
        assert_eq!(authorities(Vec::new()).len(), built_in);
        let unreadable = CertificateDer::from(b"not a certificate".to_vec());
        assert_eq!(authorities(vec![unreadable]).len(), built_in);
    }
}
