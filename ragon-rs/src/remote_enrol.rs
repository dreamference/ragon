//! The one-client enrolment listener (REMOTE_ACCESS §4.1).
use std::io;
use std::net::IpAddr;
use std::time::Duration;

use rand::Rng;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::time::{Instant, timeout, timeout_at};

use super::{ENROL_PATH, client_proof, lan_enrolment_address, same, server_mac};

const WRONG_ATTEMPTS: u8 = 10;
pub(super) const CODE_LIFETIME: Duration = Duration::from_secs(600);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a refused peer's request is read before the 403 (see `serve`).
const REFUSAL_READ: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 4096;
const MAX_HEADER: usize = 8192;

pub(super) fn new_code() -> String {
    format!("{:08}", rand::rng().random_range(0..100_000_000u32))
}

fn allowed(peer: IpAddr) -> bool {
    lan_enrolment_address(&peer.to_canonical())
}

enum Request {
    Proof(Value),
    WrongPath,
    WrongMethod,
}

async fn read_request(stream: &mut TcpStream) -> io::Result<Request> {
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

async fn send(stream: &mut TcpStream, status: &str, body: Value) -> io::Result<()> {
    let body = body.to_string();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await
}

fn valid_nonce<'a>(code: &str, request: &'a Value) -> Option<&'a str> {
    let nonce = request["nonce"].as_str()?;
    let proof = request["proof"].as_str()?;
    if nonce.len() != 32 || !nonce.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) {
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
                Ok(Ok(Request::WrongMethod)) => ("405 Method Not Allowed", json!({"error":"method not allowed"})),
                Ok(Ok(Request::Proof(request))) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    if let Some(nonce) = valid_nonce(code, &request) {
                        if !profile_allowed() || Instant::now() >= deadline {
                            return Err("The enrolment window closed; the code has been withdrawn.".into());
                        }
                        let client = match &request["client"] {
                            Value::String(name) if !name.is_empty() => name.clone(),
                            Value::Number(number) if number.as_f64() != Some(0.0) => number.to_string(),
                            Value::Bool(true) => "True".into(),
                            _ => "client".into(),
                        };
                        let client: String = client.chars().take(63).collect();
                        match mint(&client) {
                            Some(bundle) => {
                                let text = bundle.to_string();
                                spent = true;
                                ("200 OK", json!({"mac":server_mac(code, nonce, &text),"bundle":text}))
                            }
                            None => (
                                "500 Internal Server Error",
                                json!({"error":"the node could not mint a setup key"}),
                            ),
                        }
                    } else {
                        left -= 1;
                        ("401 Unauthorized", json!({"error":"wrong code","attempts_left":left}))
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
            return Err("Code withdrawn after ten wrong attempts.".into());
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
        let url = format!("http://{}{ENROL_PATH}", listener.local_addr().unwrap());
        let open = Arc::new(AtomicBool::new(false));
        let profile = Arc::clone(&open);
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &new_code(),
                Instant::now() + CODE_LIFETIME,
                || {
                    let category = if profile.load(Ordering::SeqCst) {
                        "DomainAuthenticated"
                    } else {
                        "Public"
                    };
                    super::super::primary::enrolment_profiles_allowed(&["Private".into(), category.into()])
                },
                |_| panic!("a refused request minted a key"),
            )
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap();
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
            assert_eq!(response.json::<Value>().await.unwrap()["attempts_left"], remaining);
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
                Instant::now(),
                || true,
                |_| panic!("an expired code minted a key"),
            )
        });
        assert_eq!(server.await.unwrap().unwrap_err(), "Code expired; nobody used it.");
    }

    #[test]
    async fn launcher_client_and_listener_agree_on_the_signed_bundle() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let code = new_code();
        let session_code = code.clone();
        let server = tokio::task::spawn_blocking(move || {
            serve(
                &Handle::current(),
                listener,
                &session_code,
                Instant::now() + CODE_LIFETIME,
                || true,
                |client| {
                    assert_eq!(client, "laptop");
                    Some(json!({"node":"fixture"}))
                },
            )
        });
        let nonce = "1a".repeat(16);
        let proof = client_proof(&code, &nonce);
        let url = format!("http://{addr}{ENROL_PATH}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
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
        assert_eq!(serde_json::from_str::<Value>(text).unwrap()["node"], "fixture");
        assert!(server.await.unwrap().is_ok());
    }

    #[test]
    fn a_nonce_is_valid_only_as_32_lowercase_hex_with_the_codes_proof() {
        let code = "12345678";
        let nonce = "0a".repeat(16);
        let proof = client_proof(code, &nonce);
        let ask = |nonce: &str, proof: &str| valid_nonce(code, &json!({"nonce": nonce, "proof": proof})).map(str::to_string);
        assert_eq!(ask(&nonce, &proof), Some(nonce.clone()));
        // The proof is compared case-insensitively; the nonce is not.
        assert_eq!(ask(&nonce, &proof.to_ascii_uppercase()), Some(nonce.clone()));
        assert_eq!(ask(&"0A".repeat(16), &client_proof(code, &"0A".repeat(16))), None);
        assert_eq!(ask(&nonce[1..], &client_proof(code, &nonce[1..])), None);
        let long = format!("{nonce}0");
        assert_eq!(ask(&long, &client_proof(code, &long)), None);
        let bad = "g".repeat(32);
        assert_eq!(ask(&bad, &client_proof(code, &bad)), None);
        assert_eq!(ask(&nonce, &client_proof("87654321", &nonce)), None);
        assert_eq!(ask(&nonce, ""), None);
        assert_eq!(valid_nonce(code, &json!({"proof": proof})), None);
        assert_eq!(valid_nonce(code, &json!({"nonce": nonce})), None);
        assert_eq!(valid_nonce(code, &json!({"nonce": 7, "proof": proof})), None);
    }
}
