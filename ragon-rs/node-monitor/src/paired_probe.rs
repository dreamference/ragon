//! Use the gate leaf learned from an ordinary authenticated pairing info exchange.
use crate::host::{Host, HttpResponse, RealHost, time_left};
use openssl::ssl::{Ssl, SslContextBuilder, SslMethod, SslOptions, SslVerifyMode, SslVersion};
use openssl::x509::{X509, store::X509StoreBuilder, verify::X509VerifyFlags};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::Instant;

const MAX_PROOF: usize = 16 * 1024;
const MAX_HTTP: usize = 128 * 1024;
type Stamp = (u64, u64, i64);

#[derive(Deserialize)]
struct GateCertificate {
    node: String,
    port: u16,
    leaf: String,
    record: Stamp,
    identity: Stamp,
    keys: BTreeSet<String>,
}

fn refused() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

fn stamp(path: &Path) -> io::Result<Stamp> {
    let file = std::fs::metadata(path)?;
    Ok((
        file.dev(),
        file.ino(),
        file.ctime() * 1_000_000_000 + file.ctime_nsec(),
    ))
}

fn current_keys(alias: &str, found: &str) -> io::Result<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    for line in found
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let mut fields = line.split_whitespace();
        let host = fields.next().ok_or_else(refused)?;
        // ssh-keygen -F matched the hashed entry against this exact alias.
        if host != alias && !host.starts_with("|1|") {
            return Err(refused());
        }
        let algorithm = fields.next().ok_or_else(refused)?;
        let key = fields.next().ok_or_else(refused)?;
        keys.insert(format!("{algorithm} {key}"));
    }
    if keys.is_empty() {
        return Err(refused());
    }
    Ok(keys)
}

impl GateCertificate {
    fn read(path: &Path) -> io::Result<Self> {
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(refused());
        }
        let mut raw = Vec::new();
        file.take(MAX_PROOF as u64 + 1).read_to_end(&mut raw)?;
        if raw.len() > MAX_PROOF {
            return Err(refused());
        }
        Ok(serde_json::from_slice(&raw)?)
    }
}

pub(crate) fn get(
    host: &RealHost,
    node: &str,
    address: SocketAddr,
    path: &str,
    deadline: Instant,
) -> io::Result<HttpResponse> {
    let home = host.home().ok_or_else(refused)?;
    probe(
        host,
        Path::new(&home),
        node,
        address,
        path,
        deadline,
        |addr, until| host.connect_model(addr, until),
    )
}

fn probe(
    host: &RealHost,
    home: &Path,
    node: &str,
    address: SocketAddr,
    path: &str,
    deadline: Instant,
    connect: impl FnOnce(SocketAddr, Instant) -> io::Result<TcpStream>,
) -> io::Result<HttpResponse> {
    let start = Instant::now();
    if !matches!(path, "/v1/models" | "/metrics")
        || node.is_empty()
        || node.len() > 64
        || !node.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
    {
        return Err(refused());
    }
    let dir = home.join(".config/dreamference/nodes");
    let name = format!("{node}.json");
    let cache = dir.join("model-probe").join(&name);
    let known_hosts = dir.join("known_hosts");
    let record = dir.join(name);
    let identity = home.join(".ssh/ragon-node_ed25519");
    let state = || -> io::Result<_> {
        Ok((
            stamp(&cache)?,
            stamp(&record)?,
            stamp(&identity)?,
            stamp(&known_hosts)?,
        ))
    };
    let before = state()?;
    let proof = GateCertificate::read(&cache)?;
    if proof.node != node
        || proof.port != address.port()
        || proof.record != before.1
        || proof.identity != before.2
    {
        return Err(refused());
    }
    let alias = format!("ragon-node-{node}");
    let found = host.run_model_resolver(
        "ssh-keygen",
        &[
            "-F",
            &alias,
            "-f",
            known_hosts.to_str().ok_or_else(refused)?,
        ],
        time_left(deadline)?,
    )?;
    if !found.success || current_keys(&alias, &found.stdout)? != proof.keys {
        return Err(refused());
    }
    let leaf = X509::from_pem(proof.leaf.as_bytes())?;
    let stream = connect(address, deadline)?;
    let raw = tls_get(stream, &leaf, address, path, deadline)?;
    if state()? != before {
        return Err(refused());
    }
    authenticated_response(&raw, node, start.elapsed())
}

fn authenticated_response(
    raw: &[u8],
    node: &str,
    elapsed: std::time::Duration,
) -> io::Result<HttpResponse> {
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    let httparse::Status::Complete(offset) = response.parse(raw).map_err(io::Error::other)? else {
        return Err(refused());
    };
    let body = &raw[offset..];
    let mut identity_seen = false;
    let mut length_seen = false;
    let mut chunked = false;
    for header in response.headers.iter() {
        let value = header.value;
        if header.name.eq_ignore_ascii_case("x-ragon-node-id") {
            if identity_seen || value != node.as_bytes() {
                return Err(refused());
            }
            identity_seen = true;
        }
        if header.name.eq_ignore_ascii_case("content-length") {
            if length_seen
                || chunked
                || std::str::from_utf8(value)
                    .ok()
                    .and_then(|n| n.parse::<usize>().ok())
                    != Some(body.len())
            {
                return Err(refused());
            }
            length_seen = true;
        }
        if header.name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || length_seen || !value.eq_ignore_ascii_case(b"chunked") {
                return Err(refused());
            }
            chunked = true;
        }
    }
    let bytes = if chunked {
        decode_chunks(body)?
    } else {
        body.to_vec()
    };
    Ok(HttpResponse {
        status: response.code.ok_or_else(refused)?,
        body: String::from_utf8(bytes).map_err(io::Error::other)?,
        elapsed,
    })
}

fn decode_chunks(mut wire: &[u8]) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let httparse::Status::Complete((offset, size)) =
            httparse::parse_chunk_size(wire).map_err(|_| io::ErrorKind::InvalidData)?
        else {
            return Err(refused());
        };
        wire = &wire[offset..];
        if size == 0 {
            // Gate probes have no trailers. Refuse extra bytes or another response.
            return if wire == b"\r\n" {
                Ok(body)
            } else {
                Err(refused())
            };
        }
        let size = usize::try_from(size).map_err(io::Error::other)?;
        let (chunk, rest) = wire.split_at_checked(size).ok_or_else(refused)?;
        body.extend_from_slice(chunk);
        wire = rest.strip_prefix(b"\r\n").ok_or_else(refused)?;
    }
}

// OpenSSL can perform multiple socket calls inside one handshake or TLS record read.
struct TimedSocket {
    stream: TcpStream,
    deadline: Instant,
}
impl Read for TimedSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream
            .set_read_timeout(Some(time_left(self.deadline)?))?;
        self.stream.read(buf)
    }
}
impl Write for TimedSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream
            .set_write_timeout(Some(time_left(self.deadline)?))?;
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn tls_get(
    stream: TcpStream,
    leaf: &X509,
    address: SocketAddr,
    path: &str,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    let mut roots = X509StoreBuilder::new()?;
    roots.set_flags(X509VerifyFlags::PARTIAL_CHAIN)?;
    roots.add_cert(leaf.to_owned())?;
    // Start with an empty store. Loading ambient roots for every fleet socket wastes
    // the monitor's bounded memory and cannot establish the pairing.
    let mut builder = SslContextBuilder::new(SslMethod::tls_client())?;
    builder.set_security_level(2);
    builder.set_cipher_list("ECDHE+AESGCM:ECDHE+CHACHA20")?;
    builder.set_cert_store(roots.build());
    builder.set_verify(SslVerifyMode::PEER);
    builder.set_min_proto_version(Some(SslVersion::TLS1_2))?;
    builder.set_options(SslOptions::NO_COMPRESSION | SslOptions::NO_RENEGOTIATION);
    // Every product gate leaf covers localhost. Connect only on the already route-bound socket.
    let mut ssl = Ssl::new(&builder.build())?;
    ssl.param_mut().set_host("localhost")?;
    ssl.set_hostname("localhost")?;
    let mut tls = ssl
        .connect(TimedSocket { stream, deadline })
        .map_err(|_| refused())?;
    let peer = tls.ssl().peer_certificate().ok_or_else(refused)?;
    if peer.to_der()? != leaf.to_der()? {
        return Err(refused());
    }
    write!(
        tls,
        "GET {path} HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )?;
    let mut raw = Vec::new();
    Read::by_ref(&mut tls)
        .take(MAX_HTTP as u64 + 1)
        .read_to_end(&mut raw)?;
    if !tls
        .get_shutdown()
        .contains(openssl::ssl::ShutdownState::RECEIVED)
    {
        return Err(refused());
    }
    if raw.len() > MAX_HTTP {
        return Err(io::ErrorKind::InvalidData.into());
    }
    time_left(deadline)?;
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openssl::asn1::{Asn1Integer, Asn1Time};
    use openssl::bn::BigNum;
    use openssl::ec::{EcGroup, EcKey};
    use openssl::hash::MessageDigest;
    use openssl::nid::Nid;
    use openssl::pkey::{PKey, Private};
    use openssl::ssl::SslAcceptor;
    use openssl::x509::{
        X509NameBuilder,
        extension::{BasicConstraints, SubjectAlternativeName},
    };
    use std::fs;
    use std::net::Ipv4Addr;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::thread;
    use std::time::Duration;

    const NODE: &str = "paired-node";
    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const BUDGET: Duration = Duration::from_secs(2);

    fn certificate(issuer: Option<(&X509, &PKey<Private>)>) -> (X509, PKey<Private>) {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let mut name = X509NameBuilder::new().unwrap();
        name.append_entry_by_text(
            "CN",
            if issuer.is_some() {
                "localhost"
            } else {
                "test issuer"
            },
        )
        .unwrap();
        let name = name.build();
        let mut leaf = X509::builder().unwrap();
        leaf.set_version(2).unwrap();
        let serial =
            Asn1Integer::from_bn(&BigNum::from_u32(if issuer.is_some() { 2 } else { 1 }).unwrap())
                .unwrap();
        leaf.set_serial_number(&serial).unwrap();
        leaf.set_subject_name(&name).unwrap();
        leaf.set_issuer_name(issuer.map_or(name.as_ref(), |(ca, _)| ca.subject_name()))
            .unwrap();
        leaf.set_pubkey(&key).unwrap();
        leaf.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        leaf.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        if let Some((ca, _)) = issuer {
            let san = SubjectAlternativeName::new()
                .dns("localhost")
                .build(&leaf.x509v3_context(Some(ca), None))
                .unwrap();
            leaf.append_extension(san).unwrap();
        } else {
            leaf.append_extension(BasicConstraints::new().critical().ca().build().unwrap())
                .unwrap();
        }
        leaf.sign(issuer.map_or(&key, |(_, key)| key), MessageDigest::sha256())
            .unwrap();
        (leaf.build(), key)
    }

    fn gate(
        leaf: &X509,
        key: &PKey<Private>,
        path: &str,
        address: SocketAddr,
    ) -> (TcpStream, thread::JoinHandle<Option<String>>) {
        let mut server = SslAcceptor::mozilla_intermediate(SslMethod::tls_server()).unwrap();
        server.set_certificate(leaf).unwrap();
        server.set_private_key(key).unwrap();
        let server = server.build();
        let (client, peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(BUDGET)).unwrap();
        peer.set_write_timeout(Some(BUDGET)).unwrap();
        let body = format!("paired answer for {path}");
        let thread = thread::spawn(move || {
            let mut tls = server.accept(peer).ok()?;
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && request.len() < 1024 {
                tls.read_exact(&mut byte).ok()?;
                request.push(byte[0]);
            }
            write!(
                tls,
                "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .ok()?;
            let _ = tls.shutdown();
            let request = String::from_utf8(request).unwrap();
            assert!(request.contains(&format!("\r\nHost: {address}\r\n")));
            Some(request)
        });
        (TcpStream::from(OwnedFd::from(client)), thread)
    }

    #[test]
    fn both_gets_authenticate_the_exact_tls_stream_and_reject_a_substituted_leaf() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".config/dreamference/nodes");
        fs::create_dir_all(dir.join("model-probe")).unwrap();
        let record = dir.join(format!("{NODE}.json"));
        fs::write(&record, "{}").unwrap();
        fs::create_dir(home.path().join(".ssh")).unwrap();
        let identity = home.path().join(".ssh/ragon-node_ed25519");
        fs::write(&identity, "fixture").unwrap();
        let known = dir.join("known_hosts");
        fs::write(&known, format!("ragon-node-{NODE} {KEY}\n")).unwrap();
        assert!(
            std::process::Command::new("ssh-keygen")
                .args(["-H", "-f"])
                .arg(&known)
                .output()
                .unwrap()
                .status
                .success()
        );
        let (ca, ca_key) = certificate(None);
        let (leaf, key) = certificate(Some((&ca, &ca_key)));
        let (other, other_key) = certificate(Some((&ca, &ca_key)));
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 8123));
        let cache = dir.join("model-probe").join(format!("{NODE}.json"));
        let proof = serde_json::json!({
            "node": NODE, "port": address.port(), "leaf": String::from_utf8(leaf.to_pem().unwrap()).unwrap(),
            "record": stamp(&record).unwrap(), "identity": stamp(&identity).unwrap(), "keys": [KEY],
        });
        fs::write(&cache, proof.to_string()).unwrap();
        let host = RealHost::new(home.path().to_owned());
        for path in ["/v1/models", "/metrics"] {
            for (presented, private, valid) in [(&leaf, &key, true), (&other, &other_key, false)] {
                let (stream, peer) = gate(presented, private, path, address);
                let reply = probe(
                    &host,
                    home.path(),
                    NODE,
                    address,
                    path,
                    Instant::now() + BUDGET,
                    |addr, _| {
                        assert_eq!(addr, address);
                        Ok(stream)
                    },
                );
                let sent = peer.join().unwrap();
                if valid {
                    assert_eq!(reply.unwrap().body, format!("paired answer for {path}"));
                    assert!(
                        sent.unwrap()
                            .starts_with(&format!("GET {path} HTTP/1.0\r\n"))
                    );
                } else {
                    assert!(reply.is_err());
                    assert!(sent.is_none(), "no GET to the substitute");
                }
            }
        }
        let (stream, peer) = gate(&leaf, &key, "/metrics", address);
        let revoked = probe(
            &host,
            home.path(),
            NODE,
            address,
            "/metrics",
            Instant::now() + BUDGET,
            |_, _| {
                fs::remove_file(&cache)?;
                Ok(stream)
            },
        );
        assert!(peer.join().unwrap().is_some());
        assert!(revoked.is_err());
        fs::write(&cache, proof.to_string()).unwrap();

        let no_connect = |_, _| panic!("unbound trust must be refused before connecting");
        let check = |node, addr| {
            probe(
                &host,
                home.path(),
                node,
                addr,
                "/metrics",
                Instant::now() + BUDGET,
                no_connect,
            )
        };
        let mut wrong_port = address;
        wrong_port.set_port(8124);
        assert!(check(NODE, wrong_port).is_err());
        assert!(check("other-node", address).is_err());
        fs::write(&known, format!("ragon-node-other {KEY}\n")).unwrap();
        assert!(check(NODE, address).is_err());
        fs::write(&known, format!("ragon-node-{NODE} {KEY}\n")).unwrap();
        fs::rename(&record, record.with_extension("old")).unwrap();
        fs::write(record, "{}").unwrap();
        assert!(check(NODE, address).is_err());
    }

    #[test]
    fn stalled_tls_handshake_uses_the_probe_deadline() {
        let (leaf, _) = certificate(None);
        let (near, _silent_peer) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let end = start + Duration::from_millis(40);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 8123));
        assert!(
            tls_get(
                TcpStream::from(OwnedFd::from(near)),
                &leaf,
                address,
                "/metrics",
                end
            )
            .is_err()
        );
        assert!(start.elapsed() < BUDGET);
    }

    #[test]
    fn ambiguous_identity_or_incomplete_framing_is_refused() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n";
        assert_eq!(
            authenticated_response(chunked, NODE, BUDGET).unwrap().body,
            "ok"
        );
        assert!(authenticated_response(&chunked[..chunked.len() - 1], NODE, BUDGET).is_err());
        for head in [
            "Content-Length: 8",
            "X-Ragon-Node-Id: other",
            "X-Ragon-Node-Id: paired-node\r\nX-Ragon-Node-Id: paired-node",
            "Transfer-Encoding: gzip",
        ] {
            let raw = format!("HTTP/1.0 200 OK\r\n{head}\r\n\r\nok");
            assert!(authenticated_response(raw.as_bytes(), NODE, BUDGET).is_err());
        }
    }
}
