//! The launcher's start by a node's own two addresses once accounts are on (the sign-in area).
//!
//! 0.9.9's readiness wait asked the node's secure address with a client that trusted no node CA, so
//! a node's own certificate left `ragon` waiting; the pin was read afterwards. These tests serve a
//! plain local address and a secure one with a self-made certificate, both on ports the test picks,
//! from the test's own temp folder. The secure server is the system's `openssl s_server`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::auth::pin;
use super::wait_for_model_within;

const MODELS: &str = r#"{"object":"list","data":[{"id":"t-model","object":"model","owned_by":"t-owner","max_model_len":4096}]}"#;

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-signin-area-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A plain http model list on a local port; returns its address.
fn plain_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{MODELS}", MODELS.len());
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    format!("http://localhost:{port}")
}

/// A secure model list with a certificate made for the test; returns the child, the address and the certificate's text.
fn secure_server(dir: &Path) -> Option<(Child, String, String)> {
    let key = dir.join("key.pem");
    let cert = dir.join("cert.pem");
    let made = Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost"])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !made.success() {
        return None;
    }
    let root = dir.join("www");
    std::fs::create_dir_all(root.join("v1")).ok()?;
    std::fs::write(root.join("v1").join("models"), MODELS).ok()?;
    let port = free_port();
    let child = Command::new("openssl")
        .args(["s_server", "-WWW", "-quiet", "-accept"])
        .arg(port.to_string())
        .arg("-cert")
        .arg(&cert)
        .arg("-key")
        .arg(&key)
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some((child, format!("https://localhost:{port}"), std::fs::read_to_string(&cert).ok()?));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut child = child;
    let _ = child.kill();
    None
}

#[tokio::test]
async fn the_wait_ends_at_once_on_the_plain_local_address() {
    let host = plain_server();
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100)).await.unwrap();
    assert_eq!(model.id, "t-model");
}

#[tokio::test]
async fn the_wait_by_the_secure_name_needs_the_nodes_ca_and_gives_up_in_time_without_it() {
    let dir = scratch("secure");
    let Some((mut server, host, cert)) = secure_server(&dir) else {
        eprintln!("no openssl on this machine: the secure half is not run");
        return;
    };
    // The node's own certificate is not trusted until the launcher has pinned it: the wait must
    // end by its limit, never hang, and say so.
    let started = std::time::Instant::now();
    let refused = wait_for_model_within(&host, Duration::from_secs(2), Duration::from_millis(200)).await;
    assert!(refused.is_err());
    assert!(started.elapsed() < Duration::from_secs(10), "the wait outlived its limit");
    // The pinned CA, trusted by the process's direct clients, makes the same address answer.
    crate::proxy::trust_node_ca(cert.as_bytes());
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100)).await.unwrap();
    assert_eq!(model.id, "t-model");
    let _ = server.kill();
    let _ = server.wait();
}

#[test]
fn a_pin_for_an_older_certificate_is_a_change_until_it_is_reset() {
    let home = scratch("pin");
    let older = "-----BEGIN CERTIFICATE-----\nT0xERVI=\n-----END CERTIFICATE-----\n";
    let newer = "-----BEGIN CERTIFICATE-----\nTkVXRVI=\n-----END CERTIFICATE-----\n";
    assert!(matches!(pin::check_or_pin(&home, "t-node-1", older).unwrap(), pin::Outcome::Pinned(_)));
    assert!(matches!(pin::check_or_pin(&home, "t-node-1", older).unwrap(), pin::Outcome::Known(_)));
    // The node was installed again and made a new certificate.
    assert_eq!(pin::check_or_pin(&home, "t-node-1", newer).unwrap(), pin::Outcome::Changed);
    assert!(pin::reset(&home, "t-node-1"));
    assert!(matches!(pin::check_or_pin(&home, "t-node-1", newer).unwrap(), pin::Outcome::Pinned(_)));
    // Another node's pin is its own.
    assert!(matches!(pin::check_or_pin(&home, "t-node-2", older).unwrap(), pin::Outcome::Pinned(_)));
}

#[test]
fn the_nodes_own_machine_is_the_local_address_and_its_secure_name_is_asked_over_https() {
    for local in ["http://localhost:8000", "http://127.0.0.1:8000", "http://[::1]:8000", "https://localhost:8000"] {
        assert!(super::host_is_local(local), "{local}");
        assert_eq!(super::auth::wants_pin(local), local.starts_with("https://"));
    }
    assert!(!super::host_is_local("https://t-node.local:8000"));
    assert!(super::auth::wants_pin("https://t-node.local:8000"));
    assert!(!super::auth::wants_pin("http://localhost:8000"));
}
