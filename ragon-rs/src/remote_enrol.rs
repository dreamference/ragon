//! The one-client enrolment listener (REMOTE_ACCESS §4.1).
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::Rng;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, SignatureScheme};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_rustls::TlsAcceptor;

use super::{ENROL_PATH, client_proof, lan_enrolment_address, parse_code, same, server_mac};

const WRONG_ATTEMPTS: u8 = 10;
const WITHDRAWN: &str = "Code withdrawn after ten wrong attempts.";
pub(super) const CODE_LIFETIME: Duration = Duration::from_secs(600);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a refused peer's request is read before the 403 (see `serve`).
const REFUSAL_READ: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 4096;
const MAX_HEADER: usize = 8192;

pub(super) fn new_code() -> String {
    format!("{:08}", rand::rng().random_range(0..100_000_000u32))
}

const PAIRING_NAME: &str = "pairing.invalid";
/// The first byte of a TLS connection (a handshake record).
const TLS_HANDSHAKE: u8 = 0x16;
pub(super) const SHORT_CODE: &str = "This pairing code is incomplete. Copy the full code the node shows, with the part after the dot. \
     A node that shows only eight digits runs an older Ragon: update it, then make a new code there.";
const OLDER_CLIENT_ANSWER: &str = "this node needs the full pairing code. Update Ragon on this computer, make a new code on \
     the node, then run the command it shows";
const OLDER_CLIENT_USED: &str = "A client with an older Ragon used this code, so the code is withdrawn and nothing was \
     enrolled. Update Ragon on the client, then make a new code.";
const BASE32_ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const PIN_BYTES: usize = 16;
const PIN_BASE32_LEN: usize = 26;
const PIN_BASE64_LEN: usize = 43;
const PIN_GROUP: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PairingPin {
    Prefix128([u8; PIN_BYTES]),
    Full256([u8; 32]),
}

impl PairingPin {
    fn matches(&self, cert_der: &[u8]) -> bool {
        let digest: [u8; 32] = Sha256::digest(cert_der).into();
        match self {
            Self::Prefix128(prefix) => digest[..PIN_BYTES] == *prefix,
            Self::Full256(full) => digest == *full,
        }
    }
}

pub(super) fn encode_pin_base32(prefix: &[u8; PIN_BYTES]) -> String {
    let bits = u128::from_be_bytes(*prefix);
    let mut raw = String::with_capacity(PIN_BASE32_LEN);
    for index in 0..25 {
        let shift = 123 - index * 5;
        raw.push(BASE32_ALPHABET[((bits >> shift) & 0x1f) as usize] as char);
    }
    raw.push(BASE32_ALPHABET[((bits & 0x7) << 2) as usize] as char);
    raw.as_bytes()
        .chunks(PIN_GROUP)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("-")
}

fn decode_pin_base32(text: &str) -> Option<[u8; PIN_BYTES]> {
    let cleaned: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace() && *byte != b'-')
        .collect();
    if cleaned.len() != PIN_BASE32_LEN {
        return None;
    }
    let mut bits = 0u128;
    for (index, raw) in cleaned.into_iter().enumerate() {
        let val = match raw.to_ascii_lowercase() {
            b'a'..=b'z' => u128::from(raw.to_ascii_lowercase() - b'a'),
            b'2'..=b'7' => u128::from(raw - b'2' + 26),
            _ => return None,
        };
        if index + 1 == PIN_BASE32_LEN {
            if val & 0b11 != 0 {
                return None;
            }
            bits = (bits << 3) | (val >> 2);
        } else {
            bits = (bits << 5) | val;
        }
    }
    Some(bits.to_be_bytes())
}

pub(super) fn format_pairing_code(code: &str, pin: &str) -> String {
    if code.len() == 8 && code.bytes().all(|byte| byte.is_ascii_digit()) {
        format!("{}-{}.{pin}", &code[..4], &code[4..])
    } else {
        format!("{code}.{pin}")
    }
}

pub(super) fn pairing_parts(text: &str) -> Option<(String, PairingPin)> {
    let (code, pin) = text.trim().split_once('.')?;
    let digits = parse_code(code)?;
    if let Some(prefix) = decode_pin_base32(pin) {
        return Some((digits, PairingPin::Prefix128(prefix)));
    }
    let trimmed = pin.trim();
    if trimmed.len() != PIN_BASE64_LEN {
        return None;
    }
    let full: [u8; 32] = URL_SAFE_NO_PAD.decode(trimmed).ok()?.try_into().ok()?;
    Some((digits, PairingPin::Full256(full)))
}

pub(super) fn parse_pairing_code(text: &str) -> Option<String> {
    let (code, pin) = pairing_parts(text)?;
    let encoded = match pin {
        PairingPin::Prefix128(prefix) => encode_pin_base32(&prefix),
        PairingPin::Full256(full) => URL_SAFE_NO_PAD.encode(full),
    };
    Some(format!("{code}.{encoded}"))
}

pub(super) fn is_short_pairing_code(text: &str) -> bool {
    if parse_pairing_code(text).is_some() {
        return false;
    }
    let trimmed = text.trim();
    let Some((digits, pin)) = trimmed.split_once('.') else {
        return parse_code(trimmed).is_some();
    };
    if parse_code(digits).is_none() {
        return false;
    }
    if !pin
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ' '))
    {
        return false;
    }
    let compact_len = pin
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace() && *ch != '-')
        .count();
    let raw_len = pin.chars().filter(|ch| !ch.is_ascii_whitespace()).count();
    compact_len < PIN_BASE32_LEN || (!pin.contains('-') && raw_len < PIN_BASE64_LEN)
}

pub(super) fn new_tls() -> Result<(TlsAcceptor, String), String> {
    let made = rcgen::generate_simple_self_signed(vec![PAIRING_NAME.into()])
        .map_err(|error| error.to_string())?;
    let cert = made.cert.der().clone();
    let digest: [u8; 32] = Sha256::digest(&cert).into();
    let prefix: [u8; PIN_BYTES] = digest[..PIN_BYTES].try_into().expect("16-byte prefix");
    let pin = encode_pin_base32(&prefix);
    let key = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()).into();
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .and_then(|builder| {
            builder
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
        })
        .map_err(|error| error.to_string())?;
    Ok((TlsAcceptor::from(Arc::new(config)), pin))
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

#[derive(Debug)]
struct PairingCertificate {
    pin: PairingPin,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PairingCertificate {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if self.pin.matches(end_entity) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(
                CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            signature,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub(super) fn pairing_client(
    address: SocketAddr,
    pin: PairingPin,
) -> Result<(reqwest::Client, String), String> {
    let provider = provider();
    // Rustls verifies possession of the pinned leaf's private key during the handshake.
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| error.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PairingCertificate { pin, provider }))
        .with_no_client_auth();
    let client = crate::proxy::direct_client_builder(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .resolve(PAIRING_NAME, address)
        .use_preconfigured_tls(config)
        .build()
        .map_err(|error| error.to_string())?;
    let url = format!("https://{PAIRING_NAME}:{}{ENROL_PATH}", address.port());
    Ok((client, url))
}

/// Why a pairing did not reach the node, and what to do about it.
fn failed_pairing(error: &reqwest::Error, node: &str) -> String {
    let mut nobody = error.is_timeout();
    let mut other_certificate = false;
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = cause {
        cause = error.source();
        if let Some(error) = error.downcast_ref::<io::Error>() {
            nobody |= matches!(
                error.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::HostUnreachable
                    | io::ErrorKind::NetworkUnreachable
            );
            // An io::Error's source skips the error it wraps.
            if let Some(inner) = error.get_ref() {
                cause = Some(inner);
            }
        }
        other_certificate |= matches!(
            error.downcast_ref::<Error>(),
            Some(Error::InvalidCertificate(_))
        );
    }
    if other_certificate {
        format!(
            "This code is not from the pairing node {node} has open now. Make a new code there and copy it in full."
        )
    } else if nobody {
        format!(
            "Node {node} is not waiting for a code: on the Windows node run `ragon node remote code`, or on a Linux node run `ragon-admin remote code`."
        )
    } else {
        format!(
            "Node {node} did not answer the way this code needs. Update Ragon on the node, then make a new code there and copy it in full."
        )
    }
}

/// Sends one enrolment request to `address` over the connection the full code names.
/// Returns the code's digits, the nonce and the node's answer.
pub(super) async fn exchange(
    full_code: &str,
    address: SocketAddr,
    node_name: &str,
    client_name: &str,
) -> Result<(String, String, reqwest::Response), String> {
    let (code, pin) = pairing_parts(full_code).ok_or(SHORT_CODE)?;
    let (client, url) = pairing_client(address, pin)?;
    let nonce = super::hex(&rand::random::<[u8; 16]>());
    let answer = client
        .post(&url)
        .json(&json!({"nonce": nonce, "proof": client_proof(&code, &nonce), "client": client_name}))
        .send()
        .await
        .map_err(|error| failed_pairing(&error, node_name))?;
    Ok((code, nonce, answer))
}

/// Refuses a request that came without TLS, as an older client sends it. Returns the end of the
/// session when that request used the code.
fn refuse_older_client(
    runtime: &Handle,
    stream: &mut TcpStream,
    code: &str,
    deadline: Instant,
    denied: bool,
    left: &mut u8,
) -> Result<(), String> {
    let Ok(Ok(request)) = runtime.block_on(timeout_at(deadline, read_request(stream))) else {
        return Ok(());
    };
    let used = match &request {
        Request::Proof(request) => {
            let used = valid_nonce(code, request).is_some();
            if !used && !denied {
                *left -= 1;
            }
            used
        }
        _ => false,
    };
    // The refusal stands whether or not the client reads it.
    let _ = runtime.block_on(timeout(
        REQUEST_TIMEOUT,
        send(
            stream,
            "426 Upgrade Required",
            json!({"error": OLDER_CLIENT_ANSWER}),
        ),
    ));
    if used {
        return Err(OLDER_CLIENT_USED.into());
    }
    if *left == 0 {
        return Err(WITHDRAWN.into());
    }
    Ok(())
}

fn allowed(peer: IpAddr) -> bool {
    lan_enrolment_address(&peer.to_canonical())
}

enum Request {
    Proof(Value),
    WrongPath,
    WrongMethod,
}

async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Request> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 1024];
    let (offset, length) = loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        let parsed = req.parse(&buffer).map_err(|_| io::ErrorKind::InvalidData)?;
        if let httparse::Status::Complete(offset) = parsed {
            if offset > MAX_HEADER {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if req.method != Some("POST") {
                return Ok(Request::WrongMethod);
            }
            if req.path != Some(ENROL_PATH) {
                return Ok(Request::WrongPath);
            }
            let mut size = None;
            for header in req.headers.iter() {
                if header.name.eq_ignore_ascii_case("transfer-encoding") {
                    return Ok(Request::Proof(Value::Null));
                }
                if header.name.eq_ignore_ascii_case("content-length") {
                    let parsed = std::str::from_utf8(header.value)
                        .ok()
                        .and_then(|s| s.trim().parse::<usize>().ok());
                    if size.is_some() || parsed.is_none() {
                        return Ok(Request::Proof(Value::Null));
                    }
                    size = parsed;
                }
            }
            break (offset, size.unwrap_or(0));
        }
        if buffer.len() >= MAX_HEADER {
            return Err(io::ErrorKind::InvalidData.into());
        }
    };
    let end = offset + length.min(MAX_BODY);
    if buffer.len() < end {
        let received = buffer.len();
        buffer.resize(end, 0);
        stream.read_exact(&mut buffer[received..]).await?;
    }
    Ok(Request::Proof(
        serde_json::from_slice(&buffer[offset..end]).unwrap_or(Value::Null),
    ))
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), status: &str, body: Value) -> io::Result<()> {
    let body = body.to_string();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    // Once the whole Content-Length response is flushed, a client that closes as soon as it reads
    // the answer (before reading TLS close_notify) resets the socket on Windows.
    let _ = stream.shutdown().await;
    Ok(())
}

fn valid_nonce<'a>(code: &str, request: &'a Value) -> Option<&'a str> {
    let nonce = request["nonce"].as_str()?;
    let proof = request["proof"].as_str()?;
    if nonce.len() != 32
        || !nonce
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    same(&proof.to_ascii_lowercase(), &client_proof(code, nonce)).then_some(nonce)
}

/// Runs on the launcher's blocking worker, so management (the injected synchronous mint call)
/// never blocks an async executor. One accepted request finishes before the next socket is read.
pub(super) fn serve(
    runtime: &Handle,
    listener: TcpListener,
    code: &str,
    tls: TlsAcceptor,
    deadline: Instant,
    profile_allowed: impl Fn() -> bool,
    mut mint: impl FnMut(&str) -> Option<Value>,
) -> Result<(), String> {
    let mut left = WRONG_ATTEMPTS;
    while Instant::now() < deadline {
        let (mut stream, peer) = match runtime.block_on(timeout_at(deadline, listener.accept())) {
            Ok(Ok(connection)) => connection,
            Ok(Err(err)) => return Err(format!("Enrolment listener: {err}")),
            Err(_) => break,
        };
        let request_deadline = deadline.min(Instant::now() + REQUEST_TIMEOUT);
        let denied = !allowed(peer.ip()) || !profile_allowed();
        let handshake_deadline = if denied {
            request_deadline.min(Instant::now() + REFUSAL_READ)
        } else {
            request_deadline
        };
        let mut first = [0];
        match runtime.block_on(timeout_at(handshake_deadline, stream.peek(&mut first))) {
            Ok(Ok(1)) if first[0] == TLS_HANDSHAKE => (),
            Ok(Ok(1)) => {
                refuse_older_client(
                    runtime,
                    &mut stream,
                    code,
                    handshake_deadline,
                    denied,
                    &mut left,
                )?;
                continue;
            }
            _ => continue,
        }
        let mut stream = match runtime.block_on(timeout_at(handshake_deadline, tls.accept(stream)))
        {
            Ok(Ok(stream)) => stream,
            _ => continue,
        };
        let mut spent = false;
        let (status, body) = if denied {
            // Read the request before refusing it: a socket closed with unread bytes is reset on
            // Windows, and the joiner then sees a connection aborted (10053) instead of this 403
            // and its reason. At most REFUSAL_READ, so a silent refused peer holds the one-at-a-time
            // listener no longer than that.
            let drain = request_deadline.min(Instant::now() + REFUSAL_READ);
            let _ = runtime.block_on(timeout_at(drain, read_request(&mut stream)));
            (
                "403 Forbidden",
                json!({"error":"enrolment is on the node's local network only"}),
            )
        } else {
            match runtime.block_on(timeout_at(request_deadline, read_request(&mut stream))) {
                Ok(Ok(Request::WrongPath)) => ("404 Not Found", json!({"error":"not found"})),
                Ok(Ok(Request::WrongMethod)) => (
                    "405 Method Not Allowed",
                    json!({"error":"method not allowed"}),
                ),
                Ok(Ok(Request::Proof(request))) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    if let Some(nonce) = valid_nonce(code, &request) {
                        if !profile_allowed() || Instant::now() >= deadline {
                            return Err(
                                "The enrolment window closed; the code has been withdrawn.".into(),
                            );
                        }
                        let client = match &request["client"] {
                            Value::String(name) if !name.is_empty() => name.clone(),
                            Value::Number(number) if number.as_f64() != Some(0.0) => {
                                number.to_string()
                            }
                            Value::Bool(true) => "True".into(),
                            _ => "client".into(),
                        };
                        let client: String = client.chars().take(63).collect();
                        match mint(&client) {
                            Some(bundle) => {
                                let text = bundle.to_string();
                                spent = true;
                                (
                                    "200 OK",
                                    json!({"mac":server_mac(code, nonce, &text),"bundle":text}),
                                )
                            }
                            None => (
                                "500 Internal Server Error",
                                json!({"error":"the node could not mint a setup key"}),
                            ),
                        }
                    } else {
                        left -= 1;
                        (
                            "401 Unauthorized",
                            json!({"error":"wrong code","attempts_left":left}),
                        )
                    }
                }
                _ => continue,
            }
        };
        let delivered = runtime.block_on(timeout(REQUEST_TIMEOUT, send(&mut stream, status, body)));
        if spent {
            return if matches!(delivered, Ok(Ok(()))) {
                Ok(())
            } else {
                Err("The connection closed while delivering the bundle. Mint a new code.".into())
            };
        }
        if left == 0 {
            return Err(WITHDRAWN.into());
        }
    }
    Err("Code expired; nobody used it.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn enrolment_checks_the_canonical_lan_address() {
        use std::net::Ipv6Addr;

        let lan = Ipv4Addr::new(192, 168, 1, 7);
        let private = Ipv4Addr::new(10, 0, 0, 2);
        let overlay = Ipv4Addr::new(100, 64, 0, 1);
        let public = Ipv4Addr::new(8, 8, 8, 8);
        let link_local = Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1);
        for (addr, expected) in [
            (lan.into(), true),
            (private.to_ipv6_mapped().into(), true),
            (link_local.into(), true),
            (overlay.into(), false),
            (overlay.to_ipv6_mapped().into(), false),
            (public.into(), false),
            (Ipv4Addr::new(198, 18, 0, 1).into(), false),
            (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).into(), false),
        ] {
            assert_eq!(allowed(addr), expected);
        }
    }

    #[test]
    async fn closed_profile_refuses_then_ten_wrong_proofs_withdraw_the_code() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tls, fingerprint) = new_tls().unwrap();
        let (_, pin) = pairing_parts(&format!("12345678.{fingerprint}")).unwrap();
        let open = Arc::new(AtomicBool::new(false));
        let profile = Arc::clone(&open);
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &new_code(),
                tls,
                Instant::now() + REQUEST_TIMEOUT,
                || {
                    let category = if profile.load(Ordering::SeqCst) {
                        "DomainAuthenticated"
                    } else {
                        "Public"
                    };
                    super::super::primary::enrolment_profiles_allowed(&[
                        "Private".into(),
                        category.into(),
                    ])
                },
                |_| panic!("a refused request minted a key"),
            )
        });
        let (client, url) = pairing_client(address, pin).unwrap();
        let refused = client.get(&url).send().await.unwrap();
        assert_eq!(refused.status(), 403);
        open.store(true, Ordering::SeqCst);
        for remaining in (0..10).rev() {
            let response = client
                .post(&url)
                .json(&json!({"nonce":"ab".repeat(16),"proof":""}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 401);
            assert_eq!(
                response.json::<Value>().await.unwrap()["attempts_left"],
                remaining
            );
        }
        assert_eq!(
            server.await.unwrap().unwrap_err(),
            "Code withdrawn after ten wrong attempts."
        );
    }

    #[test]
    async fn an_expired_code_cannot_mint_a_key() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &new_code(),
                new_tls().unwrap().0,
                Instant::now(),
                || true,
                |_| panic!("an expired code minted a key"),
            )
        });
        assert_eq!(
            server.await.unwrap().unwrap_err(),
            "Code expired; nobody used it."
        );
    }

    #[test]
    async fn launcher_client_and_listener_agree_on_the_signed_bundle() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let code = new_code();
        let session_code = code.clone();
        let (tls, fingerprint) = new_tls().unwrap();
        let (_, pin) = pairing_parts(&format!("{code}.{fingerprint}")).unwrap();
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &session_code,
                tls,
                Instant::now() + REQUEST_TIMEOUT,
                || true,
                |client| {
                    assert_eq!(client, "laptop");
                    Some(json!({"node":"fixture"}))
                },
            )
        });
        let nonce = "1a".repeat(16);
        let proof = client_proof(&code, &nonce);
        let (client, url) = pairing_client(addr, pin).unwrap();
        let refused = client
            .post(&url)
            .json(&json!({"nonce":nonce,"proof":""}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 401);
        assert_eq!(refused.json::<Value>().await.unwrap()["attempts_left"], 9);
        let reply = client
            .post(&url)
            .json(&json!({"nonce":nonce,"proof":proof,"client":"laptop"}))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        let reply = reply.json::<Value>().await.unwrap();
        let text = reply["bundle"].as_str().unwrap();
        assert_eq!(reply["mac"], server_mac(&code, &nonce, text));
        assert_eq!(
            serde_json::from_str::<Value>(text).unwrap()["node"],
            "fixture"
        );
        assert!(server.await.unwrap().is_ok());
    }

    /// One pairing window of a node: its address and the full code it shows.
    async fn window() -> (
        SocketAddr,
        String,
        tokio::task::JoinHandle<Result<(), String>>,
    ) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tls, fingerprint) = new_tls().unwrap();
        let code = new_code();
        let full = format!("{code}.{fingerprint}");
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &code,
                tls,
                Instant::now() + REQUEST_TIMEOUT,
                || true,
                |_| Some(json!({"node":"fixture"})),
            )
        });
        (address, full, server)
    }

    /// A listener on the way: passes one connection on to `node`, or answers it itself as an older
    /// node does, and returns every byte it saw in both directions.
    async fn on_the_way(
        node: Option<SocketAddr>,
    ) -> (SocketAddr, tokio::task::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = tokio::spawn(async move {
            let (mut client, _) = listener.accept().await.unwrap();
            let mut seen = Vec::new();
            let (mut up, mut down) = ([0; 4096], [0; 4096]);
            let Some(node) = node else {
                while let Ok(Ok(n)) = timeout(Duration::from_secs(1), client.read(&mut up)).await {
                    if n == 0 {
                        break;
                    }
                    seen.extend_from_slice(&up[..n]);
                    let _ = send(&mut client, "200 OK", json!({"mac":"","bundle":"{}"})).await;
                }
                return seen;
            };
            let mut server = TcpStream::connect(node).await.unwrap();
            loop {
                tokio::select! {
                    Ok(n) = client.read(&mut up) => {
                        if n == 0 { break; }
                        seen.extend_from_slice(&up[..n]);
                        server.write_all(&up[..n]).await.unwrap();
                    }
                    Ok(n) = server.read(&mut down) => {
                        if n == 0 { break; }
                        seen.extend_from_slice(&down[..n]);
                        client.write_all(&down[..n]).await.unwrap();
                    }
                    else => break,
                }
            }
            seen
        });
        (address, seen)
    }

    fn holds(seen: &[u8], text: &str) -> bool {
        seen.windows(text.len()).any(|part| part == text.as_bytes())
    }

    #[test]
    async fn a_pairing_shows_nothing_made_from_the_code_on_the_way() {
        let (node, full, server) = window().await;
        let (address, seen) = on_the_way(Some(node)).await;
        let (code, nonce, answer) = exchange(&full, address, "fixture", "laptop").await.unwrap();
        let answer = answer.json::<Value>().await.unwrap();
        let bundle = answer["bundle"].as_str().unwrap();
        assert_eq!(answer["mac"], server_mac(&code, &nonce, bundle));
        assert!(server.await.unwrap().is_ok());
        let seen = seen.await.unwrap();
        assert!(!seen.is_empty(), "the pairing went another way");
        for private in [
            &code,
            &nonce,
            &client_proof(&code, &nonce),
            &server_mac(&code, &nonce, bundle),
            "\"proof\"",
            "fixture",
        ] {
            assert!(
                !holds(&seen, private),
                "the pairing must stay private on the way"
            );
        }
    }

    #[test]
    async fn a_pairing_without_its_pinned_connection_is_refused_before_it_sends_a_request() {
        let pin = URL_SAFE_NO_PAD.encode([7; 32]);
        // An older node: it listens without TLS.
        let (address, seen) = on_the_way(None).await;
        let older = exchange(&format!("12345678.{pin}"), address, "fixture", "laptop").await;
        let seen = seen.await.unwrap();
        assert!(
            !holds(&seen, "\"proof\""),
            "a request went out without the pinned connection"
        );
        let refused = older.err().expect("an older node must be refused");
        assert!(refused.contains("Update Ragon on the node"), "{refused}");

        // Another certificate than the one the code names.
        let (node, full, server) = window().await;
        let (code, _) = full.split_once('.').unwrap();
        let refused = exchange(&format!("{code}.{pin}"), node, "fixture", "laptop").await;
        let refused = refused.err().unwrap();
        assert!(refused.contains("Make a new code there"), "{refused}");
        assert!(
            !server.is_finished(),
            "the node answered a request that must not arrive"
        );
        let (digits, nonce, answer) = exchange(&full, node, "fixture", "laptop").await.unwrap();
        let answer = answer.json::<Value>().await.unwrap();
        assert_eq!(
            answer["mac"],
            server_mac(&digits, &nonce, answer["bundle"].as_str().unwrap())
        );
        assert!(server.await.unwrap().is_ok());

        // The window is closed: the answer names the command, not an update.
        let refused = exchange(&full, node, "fixture", "laptop")
            .await
            .err()
            .unwrap();
        assert!(refused.contains("`ragon-admin remote code`"), "{refused}");

        // The eight digits an older node shows: nothing connects.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let refused = exchange("12345678", address, "fixture", "laptop").await;
        assert_eq!(refused.err().as_deref(), Some(SHORT_CODE));
        assert!(
            timeout(Duration::from_millis(200), listener.accept())
                .await
                .is_err()
        );
    }

    #[test]
    async fn an_older_client_is_refused_in_plain_words_and_its_code_is_withdrawn() {
        let (address, full, server) = window().await;
        let code = full.split_once('.').unwrap().0.to_string();
        let nonce = "1a".repeat(16);
        let older = reqwest::Client::builder().no_proxy().build().unwrap();
        for proof in ["".to_string(), client_proof(&code, &nonce)] {
            assert!(
                !server.is_finished(),
                "a wrong proof is one attempt, not the end"
            );
            let answer = older
                .post(format!("http://{address}{ENROL_PATH}"))
                .json(&json!({"nonce":nonce,"proof":proof}))
                .send()
                .await
                .unwrap();
            assert_eq!(answer.status(), 426);
            let answer = answer.json::<Value>().await.unwrap();
            assert_eq!(answer, json!({"error": OLDER_CLIENT_ANSWER}));
        }
        assert_eq!(server.await.unwrap().unwrap_err(), OLDER_CLIENT_USED);
    }

    #[test]
    async fn protected_pairing_requires_the_pinned_tls_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let code = new_code();
        let session_code = code.clone();
        let (tls, fingerprint) = new_tls().unwrap();
        let full = format!("{code}.{fingerprint}");
        let parsed =
            super::super::Request::from_args(&["join".into(), "--code".into(), full.clone()]);
        assert_eq!(
            parsed,
            super::super::Request::Join {
                code: full.clone(),
                node: None
            }
        );
        let (digits, pin) = pairing_parts(&full).unwrap();
        assert_eq!(digits, code);
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &session_code,
                tls,
                Instant::now() + REQUEST_TIMEOUT,
                || true,
                |_| Some(json!({"node":"fixture"})),
            )
        });
        let nonce = "1a".repeat(16);
        let request = json!({"nonce":nonce,"proof":client_proof(&digits, &nonce)});
        let (wrong_client, wrong_url) =
            pairing_client(address, PairingPin::Prefix128([0; PIN_BYTES])).unwrap();
        assert!(
            wrong_client
                .post(wrong_url)
                .json(&request)
                .send()
                .await
                .is_err()
        );
        let (client, url) = pairing_client(address, pin).unwrap();
        let answer = client
            .post(url)
            .json(&request)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(
            answer["mac"],
            server_mac(&digits, &nonce, answer["bundle"].as_str().unwrap())
        );
        assert!(server.await.unwrap().is_ok());
    }

    #[test]
    fn a_nonce_is_valid_only_as_32_lowercase_hex_with_the_codes_proof() {
        let code = "12345678";
        let nonce = "0a".repeat(16);
        let proof = client_proof(code, &nonce);
        let ask = |nonce: &str, proof: &str| {
            valid_nonce(code, &json!({"nonce": nonce, "proof": proof})).map(str::to_string)
        };
        assert_eq!(ask(&nonce, &proof), Some(nonce.clone()));
        // The proof is compared case-insensitively; the nonce is not.
        assert_eq!(
            ask(&nonce, &proof.to_ascii_uppercase()),
            Some(nonce.clone())
        );
        assert_eq!(
            ask(&"0A".repeat(16), &client_proof(code, &"0A".repeat(16))),
            None
        );
        assert_eq!(ask(&nonce[1..], &client_proof(code, &nonce[1..])), None);
        let long = format!("{nonce}0");
        assert_eq!(ask(&long, &client_proof(code, &long)), None);
        let bad = "g".repeat(32);
        assert_eq!(ask(&bad, &client_proof(code, &bad)), None);
        assert_eq!(ask(&nonce, &client_proof("87654321", &nonce)), None);
        assert_eq!(ask(&nonce, ""), None);
        assert_eq!(valid_nonce(code, &json!({"proof": proof})), None);
        assert_eq!(valid_nonce(code, &json!({"nonce": nonce})), None);
        assert_eq!(
            valid_nonce(code, &json!({"nonce": 7, "proof": proof})),
            None
        );
    }

    #[test]
    async fn peer_closing_once_headers_or_body_arrive_does_not_fail_bundle_delivery() {
        use std::pin::Pin;
        use std::task::{Context, Poll};

        struct ClientClosesOnHeadersOrBeforeShutdown {
            sent: Vec<u8>,
            headers_flushed_in_prior_write: bool,
            fail_before_flush: bool,
        }

        impl AsyncWrite for ClientClosesOnHeadersOrBeforeShutdown {
            fn poll_write(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                if self.fail_before_flush || self.headers_flushed_in_prior_write {
                    return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
                }
                self.sent.extend_from_slice(buf);
                if holds(&self.sent, "\r\n\r\n") {
                    self.headers_flushed_in_prior_write = true;
                }
                Poll::Ready(Ok(buf.len()))
            }

            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                if self.fail_before_flush {
                    return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
                }
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                // On Windows, a client that drops its socket as soon as it reads the
                // Content-Length response resets the socket before TLS close_notify completes.
                Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
            }
        }

        let payload = json!({"mac": "ab", "bundle": "{\"node\":\"fixture\"}"});
        let mut peer = ClientClosesOnHeadersOrBeforeShutdown {
            sent: Vec::new(),
            headers_flushed_in_prior_write: false,
            fail_before_flush: false,
        };
        send(&mut peer, "200 OK", payload.clone())
            .await
            .expect("delivery succeeds once headers and body are flushed in one write");
        let wire = String::from_utf8(peer.sent).unwrap();
        let (_, body) = wire.split_once("\r\n\r\n").unwrap();
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), payload);

        let mut lost = ClientClosesOnHeadersOrBeforeShutdown {
            sent: Vec::new(),
            headers_flushed_in_prior_write: false,
            fail_before_flush: true,
        };
        assert!(
            send(&mut lost, "200 OK", payload).await.is_err(),
            "a reset before flushing the response must still fail delivery"
        );

        // End-to-end through real `serve` and `exchange`: a bundle larger than the socket send
        // buffer blocks `serve` in `send` until the client reads the body (just as OS scheduling on
        // a busy Windows runner pauses `serve` between writes). Reading the JSON body completes
        // delivery cleanly instead of resetting the connection after headers arrive.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tls, fingerprint) = new_tls().unwrap();
        let code = new_code();
        let full = format!("{code}.{fingerprint}");
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &code,
                tls,
                Instant::now() + REQUEST_TIMEOUT,
                || true,
                |_| Some(json!({"node": "fixture", "pad": "x".repeat(512 * 1024)})),
            )
        });
        let (digits, nonce, answer) = exchange(&full, address, "fixture", "laptop").await.unwrap();
        let answer = answer.json::<Value>().await.unwrap();
        let bundle = answer["bundle"].as_str().unwrap();
        assert_eq!(answer["mac"], server_mac(&digits, &nonce, bundle));
        assert!(server.await.unwrap().is_ok());
    }

    #[test]
    async fn the_pairing_pin_is_grouped_case_insensitive_and_verifies_the_listener() {
        let vector = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        assert_eq!(
            encode_pin_base32(&vector),
            "aeru-kz4j-vpg6-77w4-xkmh-mvbs-ca"
        );
        assert_eq!(
            decode_pin_base32("AERU KZ4J-VPG6-77W4-XKMH-MVBS-CA"),
            Some(vector)
        );
        assert_eq!(decode_pin_base32("aeru-kz4j-vpg6-77w4-xkmh-mvbs-cb"), None);
        assert_eq!(
            format_pairing_code("12345678", "aeru-kz4j-vpg6-77w4-xkmh-mvbs-ca"),
            "1234-5678.aeru-kz4j-vpg6-77w4-xkmh-mvbs-ca"
        );
        let (tls, pin) = new_tls().unwrap();
        let groups: Vec<&str> = pin.split('-').collect();
        assert_eq!(
            groups.iter().map(|group| group.len()).collect::<Vec<_>>(),
            vec![4, 4, 4, 4, 4, 4, 2],
            "{pin}"
        );
        assert!(
            pin.chars()
                .all(|ch| ch == '-' || matches!(ch, 'a'..='z' | '2'..='7')),
            "{pin}"
        );
        let code = new_code();
        let upper_typed = format!("{}-{}.{}", &code[..4], &code[4..], pin.to_ascii_uppercase());
        let compact_typed = format!("{code}.{}", pin.replace('-', ""));
        for typed in [&upper_typed, &compact_typed] {
            let parsed =
                super::super::Request::from_args(&["join".into(), "--code".into(), typed.clone()]);
            assert_eq!(
                parsed,
                super::super::Request::Join {
                    code: format!("{code}.{pin}"),
                    node: None,
                },
                "{typed}"
            );
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let session_code = code.clone();
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &session_code,
                tls,
                Instant::now() + REQUEST_TIMEOUT,
                || true,
                |_| Some(json!({"node":"fixture"})),
            )
        });
        let (digits, nonce, response) = exchange(&upper_typed, address, "fixture", "laptop")
            .await
            .unwrap();
        assert_eq!(digits, code);
        assert_eq!(response.status(), 200);
        let answer = response.json::<Value>().await.unwrap();
        assert_eq!(
            answer["mac"],
            server_mac(&digits, &nonce, answer["bundle"].as_str().unwrap())
        );
        assert!(server.await.unwrap().is_ok());
    }
}
