//! Whether a certificate is that of the primary a client means: the one rule of every Rust client that
//! trusts a primary by an authority (dreamference/node/primary_trust.py is the Python one).
//!
//! The authority of a cluster signs a certificate for every machine of it, and a former primary keeps
//! the one it had, with the role and with the cluster's own name. So neither the signature, nor the
//! role, nor the name asked for is enough: the certificate has to name the id of that one primary.

use std::net::IpAddr;
use std::sync::{Arc, OnceLock};

use rustls::client::WebPkiServerVerifier;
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
        client(self.verifier()?)
    }

    /// The TLS configuration of a process that calls the primary at `host` and other servers too: only
    /// this trust counts at `host`, and there nobody else is taken. At every other name `others`
    /// vouch, and with `system` the system's authorities.
    ///
    /// # Errors
    /// The authority is no certificate, or `host` is no name or address.
    pub fn config_at(&self, host: &str, others: Vec<CertificateDer<'static>>, system: bool) -> Result<ClientConfig, String> {
        let host = ServerName::try_from(host.trim_matches(['[', ']']).to_string()).map_err(|error| error.to_string())?;
        let primary = self.verifier()?;
        let mut roots = if system { system_roots().clone() } else { RootCertStore::empty() };
        // One that cannot be read vouches for nobody.
        roots.add_parsable_certificates(others);
        let others = if roots.is_empty() {
            None
        } else {
            Some(WebPkiServerVerifier::builder_with_provider(Arc::new(roots), primary.provider.clone()).build().map_err(|error| error.to_string())?)
        };
        let provider = primary.provider.clone();
        client_with(provider, Arc::new(AtHost { host, primary, others }))
    }

    fn verifier(&self) -> Result<OnePrimary, String> {
        let authority = CertificateDer::from_pem_slice(&self.pem).map_err(|error| format!("{error:?}"))?;
        let anchor = Anchor { roots: roots([authority])?, node: self.node.clone(), at_door: self.at_door, given: false };
        Ok(OnePrimary::new(vec![anchor], self.system, self.any_name))
    }
}

/// An authority that this computer was given for a machine, which may be one that no cluster signed for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Given {
    /// The authority (PEM), or several.
    pub pem: Vec<u8>,
    /// The id of the machine.
    pub node: Option<String>,
}

/// The TLS configuration of a client that trusts those `given` and nobody else. What one of them signed
/// passes by its name; a certificate with a role of a cluster has to pass [`check`] for that machine too.
///
/// # Errors
/// None was given, or one is no certificate.
pub fn given(given: &[Given]) -> Result<ClientConfig, String> {
    client(verifier(given)?)
}

fn verifier(given: &[Given]) -> Result<OnePrimary, String> {
    let anchor = |given: &Given| {
        let authorities = CertificateDer::pem_slice_iter(&given.pem).collect::<Result<Vec<_>, _>>().map_err(|error| format!("{error:?}"))?;
        Ok(Anchor { roots: roots(authorities)?, node: given.node.clone(), at_door: false, given: true })
    };
    let anchors = given.iter().map(anchor).collect::<Result<Vec<_>, String>>()?;
    if anchors.is_empty() { Err("no certificate".into()) } else { Ok(OnePrimary::new(anchors, false, false)) }
}

fn roots(authorities: impl IntoIterator<Item = CertificateDer<'static>>) -> Result<RootCertStore, String> {
    let mut roots = RootCertStore::empty();
    for authority in authorities {
        roots.add(authority).map_err(|error| error.to_string())?;
    }
    if roots.is_empty() { Err("no certificate".into()) } else { Ok(roots) }
}

fn client(verifier: OnePrimary) -> Result<ClientConfig, String> {
    client_with(verifier.provider.clone(), Arc::new(verifier))
}

fn client_with(provider: Arc<rustls::crypto::CryptoProvider>, verifier: Arc<dyn ServerCertVerifier>) -> Result<ClientConfig, String> {
    let builder = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|error| error.to_string())?;
    let mut config = builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth();
    // A resumed session shows no certificate, and every connection has to show its own.
    config.resumption = rustls::client::Resumption::disabled();
    Ok(config)
}

/// An authority and the one machine it is trusted for.
#[derive(Debug)]
struct Anchor {
    roots: RootCertStore,
    node: Option<String>,
    at_door: bool,
    /// A certificate without a role of a cluster passes too.
    given: bool,
}

#[derive(Debug)]
struct OnePrimary {
    anchors: Vec<Anchor>,
    system: bool,
    any_name: bool,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl OnePrimary {
    fn new(anchors: Vec<Anchor>, system: bool, any_name: bool) -> Self {
        Self { anchors, system, any_name, provider: Arc::new(rustls::crypto::aws_lc_rs::default_provider()) }
    }
}

/// The primary at its own name, and the servers at every other one ([`Trust::config_at`]).
#[derive(Debug)]
struct AtHost {
    host: ServerName<'static>,
    primary: OnePrimary,
    others: Option<Arc<WebPkiServerVerifier>>,
}

/// Whether both name one host: letter case, a last dot and an IPv4 address written as IPv6 do not matter.
fn same_host(one: &ServerName<'_>, other: &ServerName<'_>) -> bool {
    match (one, other) {
        (ServerName::DnsName(one), ServerName::DnsName(other)) => one.as_ref().trim_end_matches('.').eq_ignore_ascii_case(other.as_ref().trim_end_matches('.')),
        (ServerName::IpAddress(one), ServerName::IpAddress(other)) => IpAddr::from(*one).to_canonical() == IpAddr::from(*other).to_canonical(),
        _ => false,
    }
}

impl ServerCertVerifier for AtHost {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if same_host(&self.host, server_name) {
            return self.primary.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now);
        }
        let others = self.others.as_ref().ok_or(rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer))?;
        others.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.primary.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &rustls::DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.primary.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.primary.supported_verify_schemes()
    }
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
        let signed_under = |roots: &RootCertStore| rustls::client::verify_server_cert_signed_by_trust_anchor(&leaf, roots, intermediates, now, algorithms);
        let role = has_role(end_entity);
        let verdict = |anchor: &Anchor| {
            let pinned = signed_under(&anchor.roots);
            if pinned.is_err() {
                if !self.system {
                    return pinned.map(|()| false);
                }
                signed_under(system_roots())?;
            }
            // The pinned authority may be among the system's too: a cluster's certificate is never just a name.
            if role || (pinned.is_ok() && !anchor.given) {
                check(end_entity, anchor.node.as_deref(), anchor.at_door).map_err(rustls::Error::General)?;
            }
            // Under its own pinned authority the certificate has just been held against the id of that machine.
            Ok(pinned.is_ok() && anchor.node.is_some() && (role || !anchor.given))
        };
        let mut passed = Err(rustls::Error::General("no authority".into()));
        for (index, anchor) in self.anchors.iter().enumerate() {
            let this = verdict(anchor);
            // Of several refusals, that it is another machine says more than that another signed for it.
            if index == 0 || this.is_ok() || matches!(this, Err(rustls::Error::General(_))) {
                passed = this;
            }
            if passed.is_ok() {
                break;
            }
        }
        let identified = passed?;
        // An address is only the route, and no certificate names one: there the identity alone counts.
        if !self.any_name && !(identified && matches!(server_name, ServerName::IpAddress(_))) {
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

    /// An authority, and what it signs for a machine with that role and those names.
    fn authority() -> (String, impl Fn(Option<&str>, &[&str]) -> CertificateDer<'static>) {
        let mut params = rcgen::CertificateParams::default();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = rcgen::KeyPair::generate().unwrap();
        let pem = params.self_signed(&key).unwrap().pem();
        let issuer = rcgen::Issuer::new(params, key);
        (pem, move |role, names| {
            let mut params = rcgen::CertificateParams::new(names.iter().map(|name| name.to_string()).collect::<Vec<_>>()).unwrap();
            if let Some(role) = role {
                params.distinguished_name.push(rcgen::DnType::OrganizationName, role);
            }
            params.signed_by(&rcgen::KeyPair::generate().unwrap(), &issuer).unwrap().der().clone()
        })
    }

    /// Bugs #2963 and #2968: at the primary's host the pin alone counts, at another the usual authorities.
    #[test]
    fn a_pin_counts_at_its_own_host_and_the_other_authorities_everywhere_else() {
        let (cluster, by_cluster) = authority();
        let (public, by_public) = authority();
        let public = CertificateDer::from_pem_slice(public.as_bytes()).unwrap();
        let trust = Trust { pem: cluster.into(), node: Some("one".into()), at_door: false, system: false, any_name: false };
        let at = |others: Vec<CertificateDer<'static>>| AtHost {
            host: ServerName::try_from("ragon.local").unwrap(),
            primary: trust.verifier().unwrap(),
            others: (!others.is_empty()).then(|| {
                let mut roots = RootCertStore::empty();
                roots.add_parsable_certificates(others);
                WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::new(rustls::crypto::aws_lc_rs::default_provider())).build().unwrap()
            }),
        };
        let takes = |verifier: &AtHost, shown: &CertificateDer<'static>, name: &'static str| verifier.verify_server_cert(shown, &[], &ServerName::try_from(name).unwrap(), &[], UnixTime::now()).is_ok();
        let primary = by_cluster(Some(PRIMARY_ORGANIZATION), &["ragon.local", "one.node.ragon.internal", "example.com"]);
        let former = by_cluster(Some(PRIMARY_ORGANIZATION), &["ragon.local", "two.node.ragon.internal"]);
        let vouched = by_public(None, &["ragon.local", "example.com"]);
        let (with, without) = (at(vec![public]), at(Vec::new()));
        for verifier in [&with, &without] {
            for name in ["ragon.local", "RAGON.local", "ragon.local."] {
                assert!(takes(verifier, &primary, name), "{name}");
                assert!(!takes(verifier, &former, name) && !takes(verifier, &vouched, name), "{name}");
            }
            assert!(!takes(verifier, &primary, "example.com"), "the pin vouches for its own host only");
        }
        assert!(takes(&with, &vouched, "example.com") && !takes(&without, &vouched, "example.com"));
        assert!(same_host(&ServerName::try_from("127.0.0.1").unwrap(), &ServerName::try_from("::ffff:127.0.0.1").unwrap()));
        assert!(trust.config_at("[2001:db8::1]", Vec::new(), false).is_ok() && trust.config_at("no name", Vec::new(), false).is_err());
    }

    /// Bug #5935: no certificate names an address, so there the machine has to prove who it is.
    #[test]
    fn at_an_address_the_identity_counts_and_nothing_less() {
        let (cluster, by_cluster) = authority();
        let (_, by_stranger) = authority();
        let trust = |node: Option<&str>| Trust { pem: cluster.clone().into(), node: node.map(str::to_string), at_door: false, system: false, any_name: false };
        let takes = |verifier: &OnePrimary, shown: &CertificateDer<'static>, name: &'static str| verifier.verify_server_cert(shown, &[], &ServerName::try_from(name).unwrap(), &[], UnixTime::now()).is_ok();
        let named = |id: &str| [format!("{id}.node.ragon.internal"), "ragon.local".to_string()];
        let signed = |role, id: &str| by_cluster(role, &named(id).each_ref().map(String::as_str));
        let primary = signed(Some(PRIMARY_ORGANIZATION), "one");
        let one = trust(Some("one")).verifier().unwrap();
        for address in ["192.0.2.1", "2001:db8::1"] {
            assert!(takes(&one, &primary, address), "{address}");
            assert!(!takes(&one, &signed(Some(PRIMARY_ORGANIZATION), "two"), address), "another primary of the cluster");
            assert!(!takes(&one, &signed(Some("ragon-node"), "one"), address), "a member of the cluster");
            assert!(!takes(&one, &by_stranger(Some(PRIMARY_ORGANIZATION), &["one.node.ragon.internal"]), address), "another authority");
            assert!(!takes(&trust(None).verifier().unwrap(), &primary, address), "nobody said which machine is meant");
            // A given authority may be anybody's: without a role its certificate is only a name.
            let given = verifier(&[Given { pem: cluster.clone().into(), node: Some("one".into()) }]).unwrap();
            assert!(takes(&given, &primary, address) && !takes(&given, &signed(None, "one"), address));
        }
        assert!(!takes(&one, &primary, "other.local"), "a name is still compared");
    }

    /// Whether a client that trusts by `verifier` takes `shown` for ragon.local.
    fn takes(verifier: &OnePrimary, shown: &CertificateDer<'static>) -> Result<(), String> {
        let name = ServerName::try_from("ragon.local").unwrap();
        verifier.verify_server_cert(shown, &[], &name, &[], UnixTime::now()).map(drop).map_err(|error| error.to_string())
    }

    /// Tracker #2507.
    #[test]
    fn a_given_authority_vouches_for_its_machine_and_not_for_another_of_the_cluster() {
        let (cluster, by_cluster) = authority();
        let (own, by_own) = authority();
        let (_, by_stranger) = authority();
        let node = |pem: &str, node: Option<&str>| Given { pem: pem.into(), node: node.map(str::to_string) };
        let primary = by_cluster(Some(PRIMARY_ORGANIZATION), &["ragon.local", "one.node.ragon.internal"]);
        let former = by_cluster(Some(PRIMARY_ORGANIZATION), &["ragon.local", "two.node.ragon.internal"]);
        let member = by_cluster(Some("ragon-node"), &["ragon.local", "two.node.ragon.internal"]);

        // In whichever place its authority is, and beside others in one file.
        for given_ones in [
            vec![node(&cluster, Some("one")), node(&own, Some("two"))],
            vec![node(&own, Some("two")), node(&cluster, Some("one"))],
            vec![node(&format!("{own}{cluster}"), Some("one"))],
        ] {
            let config = verifier(&given_ones).unwrap();
            assert_eq!(takes(&config, &primary), Ok(()));
            assert!(takes(&config, &former).unwrap_err().contains("does not name node one"));
            assert!(takes(&config, &member).unwrap_err().contains(ANOTHER));
            // What no cluster signed passes by its name, whatever organization it is of.
            assert_eq!(takes(&config, &by_own(None, &["ragon.local"])), Ok(()));
            assert_eq!(takes(&config, &by_own(Some("Example"), &["ragon.local"])), Ok(()));
            assert!(takes(&config, &by_own(None, &["other.local"])).is_err());
            assert!(takes(&config, &by_stranger(None, &["ragon.local"])).is_err());
        }
        // Without an id only the role is checked.
        let config = verifier(&[node(&cluster, None)]).unwrap();
        assert!(takes(&config, &former).is_ok() && takes(&config, &member).is_err());
        assert!(given(&[]).is_err() && given(&[node("none", None)]).is_err());
    }
}
