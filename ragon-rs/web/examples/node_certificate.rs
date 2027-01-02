//! The web server's half of tests/test_certificate_two_at_once.py: the real certificate work of
//! `ragon web`, on the scratch home given as the only argument, never the machine's own.
//!
//! `node_certificate <home>` prints `ready`. At each line on stdin it looks at the node's certificate
//! as a starting server does, and prints `<issued|kept> <the leaf's SHA-256 a client is shown>`. At the
//! line `listen` it only reads the certificate, once, and prints what that running server shows then.
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ragon_web_server::{cli, node_tls, tls};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};

fn server(dir: &Path) -> Arc<rustls::ServerConfig> {
    tls::load(dir).expect("the server reads its certificate").expect("a certificate")
}

/// The leaf that a client which trusts this node's authority gets from the web server's own TLS.
fn shown(dir: &Path, config: Arc<rustls::ServerConfig>) -> CertificateDer<'static> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(dir.join(node_tls::CA_CERT)).expect("ca.pem")).expect("a trusted authority");
    let trust = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from("localhost").expect("a name");
    let mut client = rustls::ClientConnection::new(Arc::new(trust), name).expect("a client");
    let mut server = rustls::ServerConnection::new(config).expect("a server");
    while client.is_handshaking() || server.is_handshaking() {
        let mut wire = Vec::new();
        client.write_tls(&mut wire).expect("the client writes");
        server.read_tls(&mut wire.as_slice()).expect("the server reads");
        server.process_new_packets().expect("the server goes on");
        wire.clear();
        server.write_tls(&mut wire).expect("the server writes");
        client.read_tls(&mut wire.as_slice()).expect("the client reads");
        client.process_new_packets().expect("the client accepts the certificate");
    }
    client.peer_certificates().expect("a chain")[0].clone().into_owned()
}

fn main() {
    let home = PathBuf::from(std::env::args_os().nth(1).expect("home"));
    let dir = home.join(tls::TLS_DIR);
    let mut running = None;
    println!("ready");
    for line in std::io::stdin().lock().lines() {
        let (said, leaf) = if line.expect("a line") == "listen" {
            ("shown", shown(&dir, running.get_or_insert_with(|| server(&dir)).clone()))
        } else {
            let host = cli::certificate_host();
            let names = cli::certificate_names(&host, cli::held_overlay_name(&home), &dir);
            let issued = node_tls::ensure(&dir, &host, &names).expect("the certificate");
            (if issued { "issued" } else { "kept" }, shown(&dir, server(&dir)))
        };
        let digest = <sha2::Sha256 as sha2::Digest>::digest(leaf.as_ref());
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        println!("{said} {hex}");
        std::io::stdout().flush().expect("stdout");
    }
}
