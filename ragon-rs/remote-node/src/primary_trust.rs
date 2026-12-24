//! Whether a certificate is that of the primary a client means: the one rule of every Rust client that
//! trusts a primary by an authority (dreamference/node/primary_trust.py is the Python one).
//!
//! The authority of a cluster signs a certificate for every machine of it, and a former primary keeps
//! the one it had, with the role and with the cluster's own name. So neither the signature, nor the
//! role, nor the name asked for is enough: the certificate has to name the id of that one primary.

use std::sync::{Arc, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, RootCertStore};
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

use crate::cluster_certificate::node_name;

/// Names a primary in the certificate of its door (`PRIMARY_ORGANIZATION`).
const PRIMARY_ORGANIZATION: &str = "ragon-primary";
/// What every role of a cluster's machine starts with.
const ROLES: &str = "ragon-";
const ANOTHER: &str = "it showed another machine's certificate, not a primary's";
const NOT_NAMED: &str = "its certificate does not name node ";

/// Checks the certificate (DER) of a machine that is to be the primary `node`, once its signature is
/// known to be good. The root helper writes the role (host_root_helper.py, `sign-node`,
/// `sign-primary`), and the primary has its node name put in beside the door's names. A machine's own
/// authority, at the model port, signs for itself only: its certificate has no role and no node name,
/// and passes unless it is shown at the door (`at_door`). Without a `node` only the role is checked.
///
/// # Errors
/// Why it is not that primary's.
pub fn check(certificate: &[u8], node: Option<&str>, at_door: bool) -> Result<(), String> {
    let (_, parsed) = X509Certificate::from_der(certificate).map_err(|_| ANOTHER)?;
    let roles: Vec<_> = parsed.subject().iter_organization().collect();
    if roles.iter().any(|role| role.as_str() != Ok(PRIMARY_ORGANIZATION)) {
        return Err(ANOTHER.into());
    }
    let Some(node) = node.filter(|_| at_door || !roles.is_empty()) else { return Ok(()) };
    let names = parsed.subject_alternative_name().ok().flatten();
    let named = node_name(node).is_some_and(|own| {
        names.is_some_and(|names| names.value.general_names.iter().any(|name| matches!(name, GeneralName::DNSName(name) if name.eq_ignore_ascii_case(&own))))
    });
    if named { Ok(()) } else { Err(format!("{NOT_NAMED}{node}")) }
}

/// Whether `certificate` has a role of a cluster, whoever signed it.
fn has_role(certificate: &[u8]) -> bool {
    X509Certificate::from_der(certificate)
        .is_ok_and(|(_, parsed)| parsed.subject().iter_organization().any(|role| role.as_str().is_ok_and(|role| role.starts_with(ROLES))))
}

/// The refusal of [`check`] in `error` or in what caused it; `None` when it failed for another reason.
pub fn refusal(error: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut next = Some(error);
    while let Some(error) = next {
        let text = error.to_string();
        if let Some(at) = text.find(ANOTHER).or_else(|| text.find(NOT_NAMED)) {
            return Some(text[at..].to_string());
        }
        next = error.source();
    }
    None
}

/// What a client trusts of one primary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trust {
    /// The authority (PEM).
    pub pem: Vec<u8>,
    /// The id of the primary.
    pub node: Option<String>,
    /// The client asks at the primary's door by a name for which it shows its cluster's certificate.
    pub at_door: bool,
    /// Whom the system's own authorities vouch for passes too, by name: another server than the primary.
    pub system: bool,
    /// The name asked for is not compared. For a client that finds out why a name is refused.
    pub any_name: bool,
}

impl Trust {
    /// The TLS configuration of a client that sends nothing before the other side has passed.
    ///
    /// # Errors
    /// The authority is no certificate.
    pub fn config(&self) -> Result<ClientConfig, String> {
        let authority = CertificateDer::from_pem_slice(&self.pem).map_err(|error| format!("{error:?}"))?;
        let mut roots = RootCertStore::empty();
        roots.add(authority).map_err(|error| error.to_string())?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|error| error.to_string())?;
        let verifier = Arc::new(OnePrimary { trust: self.clone(), roots, provider });
        let mut config = builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth();
        // A resumed session shows no certificate, and every connection has to show its own.
        config.resumption = rustls::client::Resumption::disabled();
        Ok(config)
    }
}

#[derive(Debug)]
struct OnePrimary {
    trust: Trust,
    roots: RootCertStore,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

/// The system's authorities, read once.
fn system_roots() -> &'static RootCertStore {
    static ROOTS: OnceLock<RootCertStore> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let mut roots = RootCertStore::empty();
        // One that cannot be read vouches for nobody.
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        roots
    })
}

impl ServerCertVerifier for OnePrimary {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let leaf = rustls::server::ParsedCertificate::try_from(end_entity)?;
        let algorithms = self.provider.signature_verification_algorithms.all;
        let signed_under = |roots| rustls::client::verify_server_cert_signed_by_trust_anchor(&leaf, roots, intermediates, now, algorithms);
        let pinned = signed_under(&self.roots);
        if let Err(error) = &pinned {
            if !self.trust.system {
                return Err(error.clone());
            }
            signed_under(system_roots())?;
        }
        // The pinned authority may be among the system's too: a cluster's certificate is never just a name.
        if pinned.is_ok() || has_role(end_entity) {
            check(end_entity, self.trust.node.as_deref(), self.trust.at_door).map_err(rustls::Error::General)?;
        }
        if !self.trust.any_name {
            rustls::client::verify_server_name(&leaf, server_name)?;
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn certificate(role: Option<&str>, names: &[&str]) -> Vec<u8> {
        let mut params = rcgen::CertificateParams::new(names.iter().map(|name| name.to_string()).collect::<Vec<_>>()).unwrap();
        params.distinguished_name = rcgen::DistinguishedName::new();
        if let Some(role) = role {
            params.distinguished_name.push(rcgen::DnType::OrganizationName, role);
        }
        params.self_signed(&rcgen::KeyPair::generate().unwrap()).unwrap().der().to_vec()
    }

    #[test]
    fn only_the_primary_of_that_id_passes_with_a_role_or_at_the_door() {
        let primary = certificate(Some(PRIMARY_ORGANIZATION), &["ragon.local", "One.node.ragon.internal"]);
        let former = certificate(Some(PRIMARY_ORGANIZATION), &["ragon.local", "two.node.ragon.internal"]);
        let member = certificate(Some("ragon-node"), &["one.node.ragon.internal"]);
        let own = certificate(None, &["ragon.local"]);
        for at_door in [true, false] {
            assert_eq!(check(&primary, Some("one"), at_door), Ok(()));
            assert_eq!(check(&former, Some("one"), at_door), Err(format!("{NOT_NAMED}one")));
            assert_eq!(check(&member, Some("one"), at_door), Err(ANOTHER.to_string()));
            assert_eq!(check(&own, Some("one"), at_door).is_ok(), !at_door);
        }
        assert_eq!(check(b"none", Some("one"), false), Err(ANOTHER.to_string()));
    }

    #[test]
    fn a_refusal_is_found_below_other_errors() {
        let refused = std::io::Error::other(rustls::Error::General(format!("{NOT_NAMED}one")));
        assert_eq!(refusal(&refused), Some(format!("{NOT_NAMED}one")));
        assert_eq!(refusal(&std::io::Error::other("connection reset")), None);
    }

    #[test]
    fn what_is_no_authority_gives_no_client() {
        let trust = Trust { pem: b"none".to_vec(), node: None, at_door: false, system: true, any_name: false };
        assert!(trust.config().is_err());
    }
}
