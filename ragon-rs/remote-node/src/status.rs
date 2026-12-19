//! `ragon node remote status` (spec §2): the Linux `RemoteAccess.status` for a node without Python.
//! The launcher gathers the facts (the box's units over the user's SSH, the port-443 handshakes,
//! the certificates, the supervisor's state file and management's peers) and prints [`lines`].
//!
//! The control plane and the tunnel are the supervisor's sidecars `netbird-server` and
//! `netbird-tunnel`, so their state comes from the supervisor's state file (`sidecars-state.json`,
//! interfaces I2) and from nothing else, as on the Admin page.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use ragon_supervisor::json;

use crate::paths::SERVER_SIDECAR;

/// The tunnel's sidecar id (`../supervisor/sidecars/netbird-tunnel.json`).
pub const TUNNEL_SIDECAR: &str = "netbird-tunnel";
/// The supervisor's state file in its state folder (`ragon_supervisor::sidecar_run::STATE`).
pub const STATE_FILE: &str = "sidecars-state.json";
/// Days before expiry at which status asks for a renewal (the Linux `RENEW_DAYS`).
pub const RENEW_DAYS: i64 = 30;
/// The name the box must refuse on port 443 (the Linux `OTHER_NAME`).
pub const OTHER_NAME: &str = "not-this-box.invalid";
/// Seconds for one connection and its handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);

/// How a TLS handshake with the box went (the Linux `_handshake` outcomes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handshake {
    /// It completed under the node's CA, or presented exactly the expected leaf.
    Verified,
    /// It completed and nothing was verified.
    Answered,
    /// It completed under a certificate the CA did not sign, or another leaf than expected.
    Foreign,
    /// The box took the connection and closed it without a handshake.
    Closed,
    /// No TCP connection.
    Unreachable,
}

impl Handshake {
    pub fn word(self) -> &'static str {
        match self {
            Handshake::Verified => "verified",
            Handshake::Answered => "answered",
            Handshake::Foreign => "foreign",
            Handshake::Closed => "closed",
            Handshake::Unreachable => "unreachable",
        }
    }
}

/// What a handshake checks: the node's CA, exactly one leaf (its SHA-256, lower-case hex), or nothing.
pub enum Expect<'a> {
    Ca(&'a [u8]),
    Leaf(&'a str),
    Nothing,
}

#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(expect: &Expect<'_>) -> Option<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().ok()?;
    Some(match expect {
        Expect::Ca(pem) => {
            let mut roots = rustls::RootCertStore::empty();
            let der = crate::ca::pem_der(pem, "CERTIFICATE")?;
            roots.add(rustls::pki_types::CertificateDer::from(der)).ok()?;
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        // The leaf is compared below; a different one, however well signed, is foreign (spec §15).
        Expect::Leaf(_) | Expect::Nothing => {
            builder.dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(provider))).with_no_client_auth()
        }
    })
}

/// One TLS handshake with `host:port` sending `server_name` (the Linux `RemoteBox._handshake`).
pub fn handshake(host: &str, port: u16, server_name: &str, expect: Expect<'_>, timeout: Duration) -> Handshake {
    let Some(address) = (host, port).to_socket_addrs().ok().and_then(|mut all| all.next()) else {
        return Handshake::Unreachable;
    };
    let Ok(mut socket) = TcpStream::connect_timeout(&address, timeout) else {
        return Handshake::Unreachable;
    };
    let (Some(config), Ok(name)) = (client_config(&expect), rustls::pki_types::ServerName::try_from(server_name.to_string())) else {
        return Handshake::Closed;
    };
    let _ = socket.set_read_timeout(Some(timeout));
    let _ = socket.set_write_timeout(Some(timeout));
    let Ok(mut tls) = rustls::ClientConnection::new(Arc::new(config), name) else {
        return Handshake::Closed;
    };
    while tls.is_handshaking() {
        match tls.complete_io(&mut socket) {
            Ok((0, 0)) => return Handshake::Closed,
            Ok(_) => {}
            Err(error) => {
                let invalid = error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                    .is_some_and(|e| matches!(e, rustls::Error::InvalidCertificate(_)));
                return if invalid { Handshake::Foreign } else { Handshake::Closed };
            }
        }
    }
    let leaf = tls.peer_certificates().and_then(|all| all.first()).map(|c| c.as_ref().to_vec()).unwrap_or_default();
    tls.send_close_notify();
    let _ = tls.complete_io(&mut socket);
    match expect {
        Expect::Ca(_) => Handshake::Verified,
        Expect::Leaf(wanted) => {
            if crate::public_cert::fingerprint(&leaf).is_some_and(|got| got.eq_ignore_ascii_case(wanted)) {
                Handshake::Verified
            } else {
                Handshake::Foreign
            }
        }
        Expect::Nothing => Handshake::Answered,
    }
}

/// The port-443 line (the Linux `RemoteBox.public_port_line`).
pub fn port_line(own: Handshake, other: Handshake, public: bool) -> String {
    if own == Handshake::Unreachable {
        return "port 443 does not take a connection (haproxy down, or a firewall in front of the box)".into();
    }
    let refused = if other == Handshake::Closed {
        "other names refused"
    } else {
        "⚠️ ANOTHER NAME GOT A TLS ANSWER: the box passes more than its own name"
    };
    match own {
        Handshake::Verified => {
            let trust = if public { "its public certificate" } else { "TLS under the node's CA" };
            format!("the box's name reaches this node's control plane ({trust}); {refused}")
        }
        Handshake::Foreign => format!(
            "❌ something other than this node answers for the box's name {}",
            if public {
                "(not the public certificate this node's control plane serves)"
            } else {
                "(a certificate the node's CA did not sign)"
            }
        ),
        _ => format!("the box takes the connection and nothing answers behind it (the tunnel is not up); {refused}"),
    }
}

/// A sidecar as the supervisor's state file reports it: `running`, `stopped`, `switched off`, or
/// `not installed` when the file does not name it (or cannot be read).
pub fn sidecar_word(state_file: Option<&str>, id: &str) -> String {
    let parsed = state_file.and_then(|text| json::parse(text).ok());
    let entry = parsed
        .as_ref()
        .and_then(|v| v.as_array())
        .and_then(|all| all.iter().find(|e| e.get("id").and_then(json::Value::as_str) == Some(id)));
    match entry {
        None => "not installed".into(),
        Some(e) if e.get("enabled").is_some_and(|v| !v.truthy()) => "switched off".into(),
        Some(e) => match e.get("state").and_then(json::Value::as_str) {
            Some("running") => "running".into(),
            Some(other) if !other.is_empty() && other.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') => {
                other.into()
            }
            _ => "stopped".into(),
        },
    }
}

/// The public certificate, when the control plane serves it (spec §15).
pub struct PublicFacts {
    /// Issuer and whole days left; None when the served certificate cannot be read.
    pub described: Option<(String, i64)>,
    /// The renewal task's state (`active`, or what the system says).
    pub renewal: String,
}

/// The relay's own public certificate, when it has its own name.
pub struct RelayFacts {
    pub name: String,
    pub described: Option<(String, i64)>,
    pub presented: Handshake,
}

/// Everything status prints, gathered by the launcher.
pub struct Facts {
    pub dns_name: String,
    pub ssh: Option<String>,
    /// The box's units (`haproxy`, `relay`), None when `ssh` did not answer.
    pub units: Option<Vec<(String, String)>>,
    pub own: Handshake,
    pub other: Handshake,
    /// Whole days the node CA's control-plane certificate has left, when it can be read.
    pub ca_days: Option<i64>,
    pub public: Option<PublicFacts>,
    pub relay: Option<RelayFacts>,
    pub box_only: bool,
    pub overlay_name: String,
    pub overlay_domain: String,
    /// [`sidecar_word`] of `netbird-tunnel` and `netbird-server`.
    pub tunnel: String,
    pub control: String,
    /// Enrolled and connected peers, None when management did not answer.
    pub peers: Option<(usize, usize)>,
    /// One warning per peer claiming this node's name.
    pub squatters: Vec<String>,
}

/// The lines status prints and whether everything answered (exit 0, else 1).
pub fn lines(f: &Facts) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut healthy = true;
    let ssh = f.ssh.as_deref().filter(|s| !s.is_empty());
    out.push(format!("Box:        {}{}", f.dns_name, ssh.map(|s| format!(" (ssh {s})")).unwrap_or_default()));
    match &f.units {
        None => {
            healthy = false;
            out.push(format!("Box units:  `ssh {}` did not answer", ssh.unwrap_or(&f.dns_name)));
        }
        Some(units) => {
            let state = |name: &str| units.iter().find(|(u, _)| u == name).map_or("unknown", |(_, s)| s.as_str());
            healthy &= state("haproxy") == "active" && state("relay") == "active";
            out.push(format!("Box units:  haproxy {}, relay {}", state("haproxy"), state("relay")));
        }
    }
    healthy &= f.own == Handshake::Verified && f.other == Handshake::Closed;
    out.push(format!("Port 443:   {}", port_line(f.own, f.other, f.public.is_some())));
    if let Some(days) = f.ca_days {
        out.push(format!(
            "{}: valid {days} more days{}",
            if f.public.is_some() { "Node CA certificates (the relay's)" } else { "Certificates" },
            if days < RENEW_DAYS { "  ⚠️ run `ragon node remote setup` to reissue" } else { "" }
        ));
    }
    if let Some(public) = &f.public {
        match &public.described {
            None => {
                healthy = false;
                out.push("Public cert: ❌ the control plane's certificate cannot be read".into());
            }
            Some((issuer, days)) => {
                let due = if *days < RENEW_DAYS { "  ⚠️ due: ragon node remote certificate renew" } else { "" };
                out.push(format!("Public cert: {issuer}, valid {days} more days{due}"));
                out.push(format!("Renewal:    {} (scheduled task, daily)", public.renewal));
                // `active` from systemd; `ready` or `running` from the Windows task scheduler.
                healthy &= *days >= 0 && matches!(public.renewal.as_str(), "active" | "ready" | "running");
            }
        }
    }
    if let Some(relay) = &f.relay {
        match &relay.described {
            None => {
                healthy = false;
                out.push(format!("Relay cert: ❌ the relay's certificate for {} cannot be read", relay.name));
            }
            Some((issuer, days)) => {
                let presented = if relay.presented == Handshake::Verified {
                    "presented by the box".to_string()
                } else {
                    format!("❌ the box does not present it ({})", relay.presented.word())
                };
                out.push(format!("Relay cert: {issuer}, valid {days} more days, {presented} ({})", relay.name));
                healthy &= relay.presented == Handshake::Verified && *days >= 0;
            }
        }
    }
    if f.box_only {
        out.push("This node:  not set up yet (--box-only): no control plane, no tunnel, no peer.".into());
        out.push(format!(
            "            ragon node remote setup {}{} finishes it.",
            f.dns_name,
            ssh.map(|s| format!(" --ssh {s}")).unwrap_or_default()
        ));
        return (out, false);
    }
    out.push(format!("This node:  {} (overlay {})", f.overlay_name, f.overlay_domain));
    healthy &= f.tunnel == "running" && f.control == "running";
    out.push(format!("Tunnel:     {} (sidecar {TUNNEL_SIDECAR})", f.tunnel));
    out.push(format!("Control:    {} (sidecar {SERVER_SIDECAR})", f.control));
    match f.peers {
        None => {
            healthy = false;
            out.push("Peers:      management did not answer".into());
        }
        Some((enrolled, connected)) => {
            out.push(format!("Peers:      {enrolled} enrolled, {connected} connected (ragon node remote peers)"));
            healthy &= f.squatters.is_empty();
            out.extend(f.squatters.iter().cloned());
        }
    }
    (out, healthy)
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
