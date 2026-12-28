//! TLS in front of a plain stand-in of a primary: the authority a client confirms at a sign-in.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

/// A gate at `https://localhost:<port>` that hands every request on to a plain server.
pub struct TlsGate {
    pub gate: String,
    /// The gate's authority, which it also serves at `/ragon/v1/ca.pem`.
    pub ca_pem: String,
}

impl TlsGate {
    /// `plain` is the server behind it, `http://<host>:<port>`.
    pub fn before(plain: &str) -> Self {
        Self::with_info(plain, None)
    }

    /// The same, answering `/ragon/v1/info` itself with `info`.
    pub fn with_info(plain: &str, info: Option<String>) -> Self {
        let behind = plain.trim_start_matches("http://").trim_end_matches('/').to_string();
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params.distinguished_name.push(rcgen::DnType::CommonName, "Test primary CA");
        let key = rcgen::KeyPair::generate().unwrap();
        let ca_pem = params.clone().self_signed(&key).unwrap().pem();
        let issuer = rcgen::Issuer::new(params, key);
        let mut leaf = rcgen::CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
        leaf.extended_key_usages.push(rcgen::ExtendedKeyUsagePurpose::ServerAuth);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = leaf.signed_by(&key, &issuer).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into())
            .unwrap();
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gate = format!("https://localhost:{}", listener.local_addr().unwrap().port());
        let served = (ca_pem.clone(), info);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let (config, behind, served) = (config.clone(), behind.clone(), served.clone());
                // A client that refuses the certificate ends its connection here, with an error.
                std::thread::spawn(move || hand_on(stream, config, &behind, &served.0, served.1.as_deref()));
            }
        });
        Self { gate, ca_pem }
    }
}

/// One request, and its answer: the connection ends with it.
fn hand_on(stream: TcpStream, config: Arc<rustls::ServerConfig>, behind: &str, ca_pem: &str, info: Option<&str>) -> std::io::Result<()> {
    let session = rustls::ServerConnection::new(config).map_err(std::io::Error::other)?;
    let mut reader = BufReader::new(rustls::StreamOwned::new(session, stream));
    let mut head = String::new();
    if reader.read_line(&mut head)? == 0 {
        return Ok(());
    }
    let own = match head.split_whitespace().nth(1) {
        Some("/ragon/v1/ca.pem") => Some(ca_pem),
        Some("/ragon/v1/info") => info,
        _ => None,
    }
    .map(str::to_string);
    head.push_str("connection: close\r\n");
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().map_err(std::io::Error::other)?;
        }
        head.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let mut answer = Vec::new();
    if let Some(text) = own {
        write!(answer, "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len())?;
    } else {
        let mut server = TcpStream::connect(behind)?;
        server.write_all(head.as_bytes())?;
        server.write_all(&body)?;
        server.read_to_end(&mut answer)?;
    }
    let mut stream = reader.into_inner();
    stream.write_all(&answer)?;
    stream.conn.send_close_notify();
    stream.flush()
}
