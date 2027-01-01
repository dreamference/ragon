//! `ragon node remote status` (spec §2): the Linux `RemoteAccess.status` for a node without Python.
//! The launcher gathers the facts (the box's units over the user's SSH, the port-443 handshakes,
//! the certificates, the supervisor's state file and management's peers) and prints [`lines`].
//!
//! The control plane and the tunnel are the supervisor's sidecars `netbird-server` and
//! `netbird-tunnel`, so their state comes from the supervisor's state file (`sidecars-state.json`,
//! interfaces I2) and from nothing else, as on the Admin page.

use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ragon_supervisor::json;

use crate::former_relay;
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
    /// It completed under the node's CA, or under the system's store with exactly the expected leaf.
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

/// The system's trust store, as the Linux `ssl.create_default_context()` reads it (the Windows
/// certificate store, the macOS keychain, the distribution's bundle elsewhere).
pub fn system_roots() -> rustls::RootCertStore {
    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots
}

fn client_config(expect: &Expect<'_>, system: impl FnOnce() -> rustls::RootCertStore) -> Option<rustls::ClientConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().ok()?;
    Some(match expect {
        Expect::Ca(pem) => {
            let mut roots = rustls::RootCertStore::empty();
            let der = crate::ca::pem_der(pem, "CERTIFICATE")?;
            roots.add(rustls::pki_types::CertificateDer::from(der)).ok()?;
            builder.with_root_certificates(roots).with_no_client_auth()
        }
        // The chain, its expiry and the name are checked against the system's store, and the leaf
        // is compared below: a different one, however well signed, is foreign (spec §15).
        Expect::Leaf(_) => builder.with_root_certificates(system()).with_no_client_auth(),
        Expect::Nothing => {
            builder.dangerous().with_custom_certificate_verifier(Arc::new(AnyCertificate(provider))).with_no_client_auth()
        }
    })
}

/// One TLS handshake with `host:port` sending `server_name` (the Linux `RemoteBox._handshake`).
pub fn handshake(host: &str, port: u16, server_name: &str, expect: Expect<'_>, timeout: Duration) -> Handshake {
    handshake_under(host, port, server_name, expect, timeout, system_roots)
}

/// The first address of `host:port` that takes a connection, each tried in turn (the Linux
/// `socket.create_connection`: a name whose first address family is unreachable still connects).
fn connect(host: &str, port: u16, timeout: Duration) -> Option<TcpStream> {
    (host, port).to_socket_addrs().ok()?.find_map(|address| TcpStream::connect_timeout(&address, timeout).ok())
}

/// [`handshake`] with `system` as the system's trust store (tests hand their own CA).
/// A socket whose reads and writes share one deadline, so a box that sends a byte at a time cannot
/// hold the handshake past `timeout` (a per-read timeout restarts with every byte).
struct Deadlined {
    socket: TcpStream,
    deadline: Instant,
}

impl Deadlined {
    fn left(&self) -> std::io::Result<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(std::io::ErrorKind::TimedOut.into()) } else { Ok(left) }
    }
}

impl std::io::Read for Deadlined {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.socket.set_read_timeout(Some(self.left()?))?;
        self.socket.read(buf)
    }
}

impl std::io::Write for Deadlined {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.socket.set_write_timeout(Some(self.left()?))?;
        self.socket.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.socket.flush()
    }
}

pub(crate) fn handshake_under(
    host: &str,
    port: u16,
    server_name: &str,
    expect: Expect<'_>,
    timeout: Duration,
    system: impl FnOnce() -> rustls::RootCertStore,
) -> Handshake {
    let Some(socket) = connect(host, port, timeout) else {
        return Handshake::Unreachable;
    };
    let (Some(config), Ok(name)) = (client_config(&expect, system), rustls::pki_types::ServerName::try_from(server_name.to_string())) else {
        return Handshake::Closed;
    };
    let mut socket = Deadlined { socket, deadline: Instant::now() + timeout };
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

/// One sidecar's card in the supervisor's state file (interfaces I2, `ragon_supervisor::fleet`'s
/// `card`): `state` is `running` only once the health check answered; `running` is true for a live
/// process (starting, healthy or not answering); `reason` is set whenever it is held or not running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    pub enabled: bool,
    pub running: bool,
    pub healthy: bool,
    pub reason: Option<String>,
    pub line: String,
}

/// The card of `id`; None when the file does not name it or cannot be read.
pub fn card(state_file: Option<&str>, id: &str) -> Option<Card> {
    let parsed = json::parse(state_file?).ok()?;
    let entry = parsed.as_array()?.iter().find(|e| e.get("id").and_then(json::Value::as_str) == Some(id))?;
    let text = |key: &str| entry.get(key).and_then(json::Value::as_str).map(str::to_string);
    Some(Card {
        enabled: entry.get("enabled").is_none_or(json::Value::truthy),
        running: entry.get("running").is_some_and(json::Value::truthy),
        healthy: text("state").as_deref() == Some("running"),
        reason: text("reason"),
        line: text("line").unwrap_or_default(),
    })
}

/// Printable as it is: one short line without control characters.
fn printable(text: &str) -> bool {
    !text.is_empty() && text.chars().count() <= 160 && !text.chars().any(char::is_control)
}

/// A sidecar as the supervisor's state file reports it: `running` (answering its health check),
/// `starting` or `not answering` (a live process not yet or no longer answering), `stopping` or
/// `switched off, stopping` (held, its process still ending), `switched off`, the supervisor's own
/// reason when it is not running (`restarting in 4 s (exit 1)`, `stopped (stop request)`, ...),
/// `stopped`, or `not installed` when the file does not name it (or cannot be read).
pub fn sidecar_word(state_file: Option<&str>, id: &str) -> String {
    let Some(card) = card(state_file, id) else {
        return "not installed".into();
    };
    if card.healthy && card.running {
        return "running".into();
    }
    if card.running {
        return match (card.reason.is_some(), card.enabled) {
            (true, false) => "switched off, stopping".into(),
            (true, true) => "stopping".into(),
            (false, _) if card.line.contains(&format!("({id}): not answering")) => "not answering".into(),
            (false, _) => "starting".into(),
        };
    }
    if !card.enabled {
        return "switched off".into();
    }
    card.reason.filter(|r| printable(r)).unwrap_or_else(|| "stopped".into())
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
    /// The node CA permits more than the control plane's and relay's names (made before 0.9.11).
    pub ca_wide: bool,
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
            healthy &= former_relay::units_ok(units);
            let told: Vec<String> = units.iter().map(|(unit, state)| format!("{unit} {state}")).collect();
            out.push(format!("Box units:  {}", told.join(", ")));
            out.extend(former_relay::advice(units).map(|advice| format!("⚠️  {advice}")));
        }
    }
    healthy &= f.own == Handshake::Verified && f.other == Handshake::Closed;
    out.push(format!("Port 443:   {}", port_line(f.own, f.other, f.public.is_some())));
    if f.ca_wide {
        out.push(format!("Node CA:    ⚠️ {}", crate::ca::wide_notice(&f.dns_name)));
    }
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
