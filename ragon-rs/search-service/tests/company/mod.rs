//! A company network whose proxy reads https (#5518): it answers CONNECT itself and shows a
//! certificate signed by the company's own authority, which the computer trusts and no public
//! list names. `SSL_CERT_FILE` stands in for the computer's own list, as it does for curl.
//! The web commands' and the desk's tests include this file too.

use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use rcgen::BasicConstraints;
use rcgen::CertificateParams;
use rcgen::CertifiedIssuer;
use rcgen::DistinguishedName;
use rcgen::DnType;
use rcgen::DnValue;
use rcgen::IsCa;
use rcgen::KeyPair;
use rustls::AlertDescription;
use rustls::ServerConfig;
use rustls::ServerConnection;
use rustls::StreamOwned;
use rustls::pki_types::PrivateKeyDer;

/// Not a name that resolves: a request that gets here went through the proxy.
pub const SITE: &str = "docs.company-test.invalid";

/// The environment of a program on the company's network, whatever the shell of the test has set:
/// its proxy, and `authorities` as the computer's own list. Never airgapped.
///
/// # Safety
/// No other thread of this process may read the environment.
#[allow(dead_code)] // Not every program's tests call it.
pub unsafe fn set_environment(proxy: &str, authorities: &Path) {
    unsafe {
        for name in [
            "ALL_PROXY",
            "all_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "NO_PROXY",
            "no_proxy",
            "SSL_CERT_DIR",
            "RAGON_AIRGAPPED",
            "CODEX_THREAD_ID",
            "CODEX_SESSION_ID",
        ] {
            std::env::remove_var(name);
        }
        std::env::set_var("DREAMFERENCE_RAGON_AIRGAPPED", "off");
        std::env::set_var("https_proxy", proxy);
        std::env::set_var("SSL_CERT_FILE", authorities);
    }
}

pub struct Company {
    authority: CertifiedIssuer<'static, KeyPair>,
}

impl Company {
    pub fn new(name: &str) -> Company {
        let mut names = DistinguishedName::new();
        names.push(DnType::CommonName, name);
        Company::named(names, KeyPair::generate().unwrap())
    }

    /// An impostor: the name of a public authority that is built in everywhere, and a key of its
    /// own. Who knows the real one finds the signature wrong; who does not, finds no authority.
    #[allow(dead_code)] // Not every program's tests call it.
    pub fn posing_as_a_built_in_authority() -> Company {
        let mut names = DistinguishedName::new();
        for (kind, text) in [
            (DnType::CountryName, "US"),
            (DnType::OrganizationName, "Internet Security Research Group"),
            (DnType::CommonName, "ISRG Root X2"),
        ] {
            // The name must be the same byte for byte.
            names.push(kind, DnValue::PrintableString(text.try_into().unwrap()));
        }
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).unwrap();
        Company::named(names, key)
    }

    fn named(names: DistinguishedName, key: KeyPair) -> Company {
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name = names;
        Company {
            authority: CertifiedIssuer::self_signed(params, key).unwrap(),
        }
    }

    /// The authority's certificate in a file, in a folder of its own.
    pub fn list(&self, folder: &tempfile::TempDir) -> PathBuf {
        let path = folder.path().join("authorities.pem");
        std::fs::write(&path, self.authority.pem()).unwrap();
        path
    }

    /// Starts the proxy; gives its address.
    pub fn inspecting_proxy(&self, content_type: &'static str, body: &'static [u8]) -> String {
        let config = self.server();
        proxy(move |stream| {
            let mut tls = accept(&config, stream);
            // A client that does not trust the certificate hangs up here.
            if read_head(&mut tls).is_empty() {
                return;
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = tls.write_all(head.as_bytes());
            let _ = tls.write_all(body);
            tls.conn.send_close_notify();
            let _ = tls.flush();
            let _ = tls.read(&mut [0u8; 64]);
        })
    }

    /// Starts the proxy for clients that refuse its certificate; gives its address and what each
    /// client says is wrong with the certificate (`None`: it accepted it).
    #[allow(dead_code)] // Not every program's tests call it.
    pub fn refused_proxy(&self) -> (String, Receiver<Option<AlertDescription>>) {
        let config = self.server();
        let (said, reasons) = std::sync::mpsc::channel();
        let address = proxy(move |stream| {
            let mut tls = accept(&config, stream);
            let error = tls.conn.complete_io(&mut tls.sock).err();
            let _ = said.send(error.map(|error| {
                match error.get_ref().and_then(|error| error.downcast_ref()) {
                    Some(rustls::Error::AlertReceived(reason)) => *reason,
                    _ => panic!("not a refusal: {error}"),
                }
            }));
        });
        (address, reasons)
    }

    fn server(&self) -> Arc<ServerConfig> {
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec![SITE.to_string()])
            .unwrap()
            .signed_by(&key, &self.authority)
            .unwrap();
        let config =
            ServerConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(
                    vec![leaf.der().clone()],
                    PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
                )
                .unwrap();
        Arc::new(config)
    }
}

/// A list of this computer's in which no certificate can be read.
#[allow(dead_code)] // Not every program's tests call it.
pub fn unusable_list(folder: &tempfile::TempDir) -> PathBuf {
    let path = folder.path().join("unusable.pem");
    // "not a certificate"
    let text = "-----BEGIN CERTIFICATE-----\nbm90IGEgY2VydGlmaWNhdGU=\n-----END CERTIFICATE-----\n";
    std::fs::write(&path, text).unwrap();
    path
}

/// Answers the client's CONNECT; what follows is TLS.
fn accept(
    config: &Arc<ServerConfig>,
    mut stream: TcpStream,
) -> StreamOwned<ServerConnection, TcpStream> {
    let head = read_head(&mut stream);
    assert!(head.starts_with(&format!("CONNECT {SITE}:443 ")), "{head}");
    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
    StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), stream)
}

fn proxy(answer: impl Fn(TcpStream) + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            answer(stream);
        }
    });
    address
}

/// Up to and including the blank line; empty when the other side stops first.
fn read_head(stream: &mut impl Read) -> String {
    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return String::new(),
        }
    }
    String::from_utf8(head).unwrap()
}
