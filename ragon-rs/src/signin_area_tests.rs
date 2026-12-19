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

/// Runs `name` again in a child process with `HOME` at a fresh folder for `tag` and an empty
/// system trust store. In the child it returns that folder; in the parent it waits for the child
/// and returns `None`. The node CA a process trusts (`proxy::trust_node_ca`) is set once per
/// process, so each test that sets it runs alone.
fn in_child(name: &str, tag: &str) -> Option<PathBuf> {
    if std::env::var_os("RAGON_SIGNIN_AREA_CHILD").is_some() {
        return Some(PathBuf::from(std::env::var_os("HOME").unwrap()));
    }
    let home = scratch(tag);
    let store = home.join("empty-store");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("none.pem"), "").unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("signin_area_tests::{name}"), "--nocapture", "--test-threads=1"])
        .env("RAGON_SIGNIN_AREA_CHILD", "1")
        .env("HOME", &home)
        // Windows reads the home from USERPROFILE and keeps the node marker under ProgramData.
        .env("USERPROFILE", &home)
        .env("ProgramData", home.join("ProgramData"))
        .env("SSL_CERT_FILE", store.join("none.pem"))
        .env("SSL_CERT_DIR", &store)
        .env_remove("CODEX_CA_CERTIFICATE")
        .status()
        .unwrap();
    assert!(status.success(), "{name} failed in its child process");
    None
}

fn openssl(dir: &Path, args: &[&str]) -> bool {
    Command::new("openssl").args(args).current_dir(dir).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|done| done.success())
}

/// A node's gate on `https://localhost:<port>` as the node makes it: its own CA and a server
/// certificate for `localhost` signed by it, with the `serverAuth` usage the node's gate sets
/// (model_gate_tls.py): macOS's verifier refuses a TLS server certificate without it. It serves the model list, the node's info (id
/// `node_id`) and its CA. Returns the child, the address and the CA's path; `None` without openssl.
fn secure_server(dir: &Path, node_id: &str) -> Option<(Child, String, PathBuf)> {
    let made = openssl(dir, &["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=Test node CA", "-keyout", "ca.key", "-out", "ca.pem", "-addext", "basicConstraints=critical,CA:TRUE"])
        && openssl(dir, &["req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost", "-keyout", "key.pem", "-out", "gate.csr"])
        && std::fs::write(dir.join("extensions"), "subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n").is_ok()
        && openssl(dir, &["x509", "-req", "-in", "gate.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "extensions", "-out", "cert.pem"]);
    if !made {
        return None;
    }
    let root = dir.join("www");
    std::fs::create_dir_all(root.join("v1")).ok()?;
    std::fs::create_dir_all(root.join("ragon").join("v1")).ok()?;
    std::fs::write(root.join("v1").join("models"), MODELS).ok()?;
    std::fs::write(root.join("ragon").join("v1").join("info"), format!(r#"{{"node_id":"{node_id}","accounts":true}}"#)).ok()?;
    std::fs::copy(dir.join("ca.pem"), root.join("ragon").join("v1").join("ca.pem")).ok()?;
    let port = free_port();
    let child = Command::new("openssl")
        .args(["s_server", "-WWW", "-quiet", "-accept"])
        .arg(port.to_string())
        .arg("-cert")
        .arg(dir.join("cert.pem"))
        .arg("-key")
        .arg(dir.join("key.pem"))
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    for _ in 0..50 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some((child, format!("https://localhost:{port}"), dir.join("ca.pem")));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut child = child;
    let _ = child.kill();
    None
}

#[test]
async fn the_wait_ends_at_once_on_the_plain_local_address() {
    let host = plain_server();
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100)).await.unwrap();
    assert_eq!(model.id, "t-model");
}

#[test]
async fn the_wait_by_the_secure_name_needs_the_nodes_ca_and_gives_up_in_time_without_it() {
    let Some(dir) = in_child("the_wait_by_the_secure_name_needs_the_nodes_ca_and_gives_up_in_time_without_it", "secure") else {
        return;
    };
    let Some((mut server, host, ca)) = secure_server(&dir, "t-node") else {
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
    crate::proxy::trust_node_ca(&std::fs::read(&ca).unwrap());
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100)).await.unwrap();
    assert_eq!(model.id, "t-model");
    let _ = server.kill();
    let _ = server.wait();
}

/// The launcher's start on an HTTPS host (prepare_args): `auth::trust_pinned_ca`, then the wait.
/// A gate whose id has no pin, on a machine that is not a node, gets no CA and the wait fails as
/// before; once the id is pinned the same start trusts the pin from the first request and hands it
/// to Codex. In 0.9.9 the pin was read only after the wait (`auth::start`).
#[test]
async fn the_start_trusts_the_pinned_ca_before_the_readiness_wait() {
    let Some(dir) = in_child("the_start_trusts_the_pinned_ca_before_the_readiness_wait", "pinned") else {
        return;
    };
    let Some((mut server, host, ca)) = secure_server(&dir, "t-node") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await, None, "no pin, not a node: no CA");
    assert!(std::env::var_os(super::auth::CA_ENV).is_none());
    assert!(wait_for_model_within(&host, Duration::from_secs(1), Duration::from_millis(200)).await.is_err());
    // Another node's pin is not this gate's.
    let other = pin::path(&codex_home, "t-other");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::copy(&ca, &other).unwrap();
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await, None);
    let pinned = pin::path(&codex_home, "t-node");
    std::fs::create_dir_all(pinned.parent().unwrap()).unwrap();
    std::fs::copy(&ca, &pinned).unwrap();
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await, Some(pinned.clone()));
    assert_eq!(std::env::var_os(super::auth::CA_ENV), Some(pinned.into_os_string()));
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100)).await.unwrap();
    assert_eq!(model.id, "t-model");
    let _ = server.kill();
    let _ = server.wait();
}

/// A node's own machine before its first pin (the first account was just made through the form):
/// the start trusts the CA the node's gate made (`~/.local/share/dreamference/tls/ca.pem`) and the
/// wait by the secure address answers.
#[test]
async fn on_the_nodes_own_machine_the_start_trusts_its_own_ca_before_the_wait() {
    let Some(dir) = in_child("on_the_nodes_own_machine_the_start_trusts_its_own_ca_before_the_wait", "own") else {
        return;
    };
    let Some((mut server, host, ca)) = secure_server(&dir, "t-own") else {
        eprintln!("no openssl on this machine: not run");
        return;
    };
    let codex_home = dir.join("codex-home");
    std::fs::create_dir_all(&codex_home).unwrap();
    let marker = ragon_node_locator::node_id_file().unwrap();
    assert!(marker.starts_with(&dir), "HOME is the test's folder");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "t-own\n").unwrap();
    let own = dir.join(".local/share/dreamference/tls/ca.pem");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::copy(&ca, &own).unwrap();
    assert_eq!(super::auth::trust_pinned_ca(&host, &codex_home).await, Some(own.clone()));
    assert_eq!(std::env::var_os(super::auth::CA_ENV), Some(own.into_os_string()));
    let (model, _) = wait_for_model_within(&host, Duration::from_secs(5), Duration::from_millis(100)).await.unwrap();
    assert_eq!(model.id, "t-model");
    let _ = server.kill();
    let _ = server.wait();
}

/// A plain HTTP host trusts no CA at all.
#[test]
async fn a_plain_host_trusts_no_ca() {
    let home = scratch("plain-ca");
    assert_eq!(super::auth::trust_pinned_ca("http://localhost:1", &home).await, None);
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
