//! A machine that is its own primary, and a home signed in to it or to another: the files a server
//! reads for that, and a stand-in gate with the machine's certificate.
#![allow(dead_code)]

use std::path::Path;

use ragon_web_server::node_tls;
use ragon_web_server::server::Server;
use ragon_web_server::tls;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use serde_json::json;
use sha2::Digest;

pub const OWN: &str = "00000000-0000-4000-8000-000000000001";
pub const OTHER: &str = "00000000-0000-4000-8000-000000000002";

/// Makes the machine at `dir` the primary [`OWN`], with its certificate. Again: nothing changes.
pub fn machine(dir: &Path) {
    let settings = dir.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("node-id"), format!("{OWN}\n")).unwrap();
    std::fs::create_dir_all(dir.join(tls::TLS_DIR)).unwrap();
    node_tls::ensure(&dir.join(tls::TLS_DIR), "box", &node_tls::names("box", None)).unwrap();
}

/// Tells `server` that it runs on the machine at `dir`.
pub fn runs_on(server: &Server, dir: &Path) {
    machine(dir);
    server.primary.follow_with_node_id(dir, dir.join(".config/dreamference/node-id"));
}

/// What the gate of the machine at `dir` accepts connections with.
pub fn acceptor(dir: &Path) -> tokio_rustls::TlsAcceptor {
    tokio_rustls::TlsAcceptor::from(tls::load(&dir.join(tls::TLS_DIR)).unwrap().unwrap())
}

/// The SHA-256 of the certificate authority of the machine at `dir`.
pub fn authority(dir: &Path) -> String {
    let der = CertificateDer::from_pem_file(dir.join(tls::TLS_DIR).join("ca.pem")).unwrap();
    sha2::Sha256::digest(&der).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Signs the home in as `account` at the machine's own primary.
pub fn sign_in(dir: &Path, codex_home: &Path, account: &str, access_token: &str) {
    machine(dir);
    sign_in_to(codex_home, (OWN, &authority(dir)), account, access_token);
}

/// Signs the home in at the `primary` of this id and authority.
pub fn sign_in_to(codex_home: &Path, primary: (&str, &str), account: &str, access_token: &str) {
    let claims = json!({ "sub": account, "preferred_username": "ada", "https://ragon.dev/auth": { "org": primary.0 } });
    let id_token = format!("e30.{}.s", base64url(claims.to_string().as_bytes()));
    let tokens = json!({ "id_token": id_token, "access_token": access_token, "refresh_token": "r", "account_id": account });
    std::fs::create_dir_all(codex_home).unwrap();
    std::fs::write(codex_home.join("auth.json"), json!({ "tokens": tokens }).to_string()).unwrap();
    let record = json!({ "primary_id": primary.0, "primary_name": "box", "authority_sha256": primary.1, "kind": "account" });
    std::fs::write(codex_home.join("primary.json"), record.to_string()).unwrap();
}

pub fn base64url(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().fold(0u32, |bits, byte| bits << 8 | u32::from(*byte)) << (8 * (3 - chunk.len()));
        out.extend((0..=chunk.len()).map(|at| DIGITS[(bits >> (18 - 6 * at)) as usize & 63] as char));
    }
    out
}
