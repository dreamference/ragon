//! RS8, T14's client pieces that run on Linux: trust and attach for the Windows and macOS rules
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §8, §14.4). Everything is on loopback and offline: a
//! stand-in node (a TLS listener under a test CA that answers a WebSocket upgrade), a squatter (the
//! same name under another CA), a plain listener, and a stand-in for the system's certificate tool.
//! The operating-system name is a parameter, so the Windows and macOS rules run here; the runs on
//! the real systems are later box rows.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ragon_launcher::remote_attach::{self as attach, Host, Refusal};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const NODE: &str = "22222222-bbbb";
const BEARER: &str = "BEARER-TOKEN-THE-SQUATTER-MUST-NOT-SEE";

struct Ca {
    cert: rcgen::Certificate,
    issuer: rcgen::Issuer<'static, KeyPair>,
}

fn ca(name: &str) -> Ca {
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.distinguished_name.push(DnType::CommonName, name);
    let key = KeyPair::generate().unwrap();
    let cert = params.clone().self_signed(&key).unwrap();
    Ca { cert, issuer: rcgen::Issuer::new(params, key) }
}

fn acceptor(ca: &Ca, names: &[&str]) -> TlsAcceptor {
    let params = CertificateParams::new(names.iter().map(|n| n.to_string()).collect::<Vec<_>>()).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = params.signed_by(&key, &ca.issuer).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into())
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

#[derive(Clone, Copy)]
enum Answer {
    Upgrade,
    WrongAccept,
    Headers(&'static str),
    Ok200,
    Redirect,
}

/// Everything the stand-in read after its TLS handshake succeeded.
type Seen = Arc<Mutex<Vec<String>>>;

async fn node(ca: &Ca, names: &[&str], answer: Answer) -> (SocketAddr, Seen) {
    let tls = acceptor(ca, names);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { return };
            let (tls, log) = (tls.clone(), log.clone());
            tokio::spawn(async move {
                let Ok(mut stream) = tls.accept(stream).await else { return };
                let mut buf = vec![0u8; 16384];
                let Ok(n) = stream.read(&mut buf).await else { return };
                let request = String::from_utf8_lossy(&buf[..n]).to_string();
                log.lock().unwrap().push(request.clone());
                let key = request
                    .lines()
                    .find_map(|l| l.strip_prefix("sec-websocket-key: ").or_else(|| l.strip_prefix("Sec-WebSocket-Key: ")))
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let reply = match answer {
                    Answer::Upgrade => format!(
                        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: {}\r\n\r\n",
                        attach::accept_for(&key)
                    ),
                    Answer::Headers(headers) => format!(
                        "HTTP/1.1 101 Switching Protocols\r\n{headers}Sec-WebSocket-Accept: {}\r\n\r\n", attach::accept_for(&key)
                    ),
                    Answer::WrongAccept => "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: AAAA\r\n\r\n".to_string(),
                    Answer::Ok200 => "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    Answer::Redirect => "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.flush().await;
                let _ = tokio::time::timeout(std::time::Duration::from_millis(300), stream.read(&mut buf)).await;
            });
        }
    });
    (addr, seen)
}

/// A listener that speaks no TLS and records every byte it is sent.
async fn plain_listener() -> (SocketAddr, Arc<Mutex<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let bytes: Arc<Mutex<Vec<u8>>> = Arc::default();
    let log = bytes.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    log.lock().unwrap().extend_from_slice(&buf[..n]);
                }
            });
        }
    });
    (addr, bytes)
}

fn pin(home: &Path, ca: &Ca) -> PathBuf {
    let path = home.join("nodes").join(NODE).join("ca.pem");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, ca.cert.pem()).unwrap();
    path
}

fn plan(os: &str, home: &Path, port: u16) -> Result<attach::Plan, Refusal> {
    attach::prepare(os, home, NODE, &format!("wss://localhost:{port}/"), Some(BEARER), None)
}

// -- attach against the stand-in node --------------------------------------------------------------

#[test]
async fn a_pinned_node_accepts_the_session_connection_on_every_client_system() {
    let home = tempfile::tempdir().unwrap();
    let gate = ca("node ca");
    pin(home.path(), &gate);
    let (addr, seen) = node(&gate, &["localhost"], Answer::Upgrade).await;
    for os in ["windows", "macos", "darwin", "linux"] {
        let plan = plan(os, home.path(), addr.port()).unwrap();
        // The only trust handed to Codex is the pin.
        assert_eq!(plan.pin.env(), vec![("CODEX_CA_CERTIFICATE", plan.pin.ca_path.to_string_lossy().into_owned())]);
        attach::probe(&plan, BEARER).await.unwrap_or_else(|e| panic!("{os}: {e}"));
    }
    let requests = seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 4);
    assert!(requests.iter().all(|r| r.contains(&format!("Bearer {BEARER}")) && r.starts_with("GET / HTTP/1.1")));
}

#[test]
async fn a_squatter_under_another_ca_sees_no_bearer() {
    let home = tempfile::tempdir().unwrap();
    pin(home.path(), &ca("the real node ca"));
    let (addr, seen) = node(&ca("a squatter's ca"), &["localhost"], Answer::Upgrade).await;
    let plan = plan("windows", home.path(), addr.port()).unwrap();
    assert!(matches!(attach::probe(&plan, BEARER).await, Err(Refusal::Unreachable(_))));
    assert!(seen.lock().unwrap().is_empty(), "the squatter read application bytes");
}

#[test]
async fn a_certificate_for_another_name_sees_no_bearer() {
    let home = tempfile::tempdir().unwrap();
    let gate = ca("node ca");
    pin(home.path(), &gate);
    let (addr, seen) = node(&gate, &["somewhere-else.example"], Answer::Upgrade).await;
    let plan = plan("macos", home.path(), addr.port()).unwrap();
    assert!(matches!(attach::probe(&plan, BEARER).await, Err(Refusal::Unreachable(_))));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
async fn a_plain_listener_on_a_wss_address_never_gets_the_bearer() {
    let home = tempfile::tempdir().unwrap();
    pin(home.path(), &ca("node ca"));
    let (addr, bytes) = plain_listener().await;
    let plan = plan("windows", home.path(), addr.port()).unwrap();
    assert!(attach::probe(&plan, BEARER).await.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let got = bytes.lock().unwrap().clone();
    assert!(!String::from_utf8_lossy(&got).contains("BEARER"), "the bearer reached a plain listener");
    assert!(!got.windows(6).any(|w| w == b"Bearer"));
}

#[test]
async fn only_a_websocket_upgrade_counts() {
    let home = tempfile::tempdir().unwrap();
    let gate = ca("node ca");
    pin(home.path(), &gate);
    for answer in [Answer::Ok200, Answer::WrongAccept, Answer::Redirect] {
        let (addr, _) = node(&gate, &["localhost"], answer).await;
        let plan = plan("macos", home.path(), addr.port()).unwrap();
        assert!(matches!(attach::probe(&plan, BEARER).await, Err(Refusal::NotAnUpgrade(_))));
    }
}

#[test]
async fn upgrade_requires_both_protocol_headers() {
    let home = tempfile::tempdir().unwrap();
    let gate = ca("node ca");
    pin(home.path(), &gate);
    for headers in [
        "Connection: Upgrade\r\n", "Upgrade: websocket\r\n",
        "Connection: keep-alive\r\nUpgrade: websocket\r\n",
        "Connection: Upgrade\r\nUpgrade: h2c\r\n",
    ] {
        let (addr, _) = node(&gate, &["localhost"], Answer::Headers(headers)).await;
        let plan = plan("macos", home.path(), addr.port()).unwrap();
        assert!(matches!(attach::probe(&plan, BEARER).await, Err(Refusal::NotAnUpgrade(_))), "{headers}");
    }
    let headers = "Connection: keep-alive, UpGrAdE\r\nUpgrade: WebSocket\r\n";
    let (addr, _) = node(&gate, &["localhost"], Answer::Headers(headers)).await;
    attach::probe(&plan("macos", home.path(), addr.port()).unwrap(), BEARER).await.unwrap();
}

#[test]
async fn system_roots_are_never_used() {
    // The stand-in's CA is in no store anywhere; only the pin could make this pass. With the pin of
    // another CA the dial fails, so nothing but the pin decides.
    let home = tempfile::tempdir().unwrap();
    let real = ca("real");
    let (addr, seen) = node(&real, &["localhost"], Answer::Upgrade).await;
    pin(home.path(), &ca("another"));
    let plan = plan("linux", home.path(), addr.port()).unwrap();
    assert!(attach::probe(&plan, BEARER).await.is_err());
    assert!(seen.lock().unwrap().is_empty());
}

// -- the checks before any dial ---------------------------------------------------------------------

#[test]
fn no_pin_is_a_refusal_and_creates_nothing() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(plan("windows", home.path(), 8000), Err(Refusal::NotPinned(NODE.into())));
    assert!(!home.path().join("nodes").exists(), "an attach must never pin");
}

#[test]
fn a_bad_pin_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let gate = ca("node ca");
    let path = pin(home.path(), &gate);
    for bad in [String::new(), "not a certificate".to_string(), format!("{}{}", gate.cert.pem(), ca("second").cert.pem())] {
        std::fs::write(&path, bad).unwrap();
        assert_eq!(plan("macos", home.path(), 8000), Err(Refusal::PinNotOneCertificate));
    }
}

#[test]
fn a_unknown_system_is_refused() {
    let home = tempfile::tempdir().unwrap();
    pin(home.path(), &ca("node ca"));
    assert!(matches!(plan("freebsd", home.path(), 8000), Err(Refusal::UnknownOs(_))));
    assert!(matches!(plan("", home.path(), 8000), Err(Refusal::UnknownOs(_))));
}

#[test]
fn a_changed_ca_stops_with_the_known_sentence() {
    let home = tempfile::tempdir().unwrap();
    let gate = ca("node ca");
    pin(home.path(), &gate);
    let address = "wss://localhost:8000/";
    assert!(attach::prepare("windows", home.path(), NODE, address, Some(BEARER), Some(&gate.cert.pem())).is_ok());
    let other = ca("other").cert.pem();
    let error = attach::prepare("windows", home.path(), NODE, address, Some(BEARER), Some(&other)).unwrap_err();
    assert_eq!(error, Refusal::Changed(NODE.into()));
    assert!(error.to_string().contains("has changed. If the node was set up again, run ragon login."));
    assert_eq!(attach::prepare("windows", home.path(), NODE, address, Some(BEARER), Some("junk")), Err(Refusal::PinNotOneCertificate));
}

#[test]
fn a_bearer_never_goes_over_plain_ws_to_another_machine() {
    let home = tempfile::tempdir().unwrap();
    pin(home.path(), &ca("node ca"));
    for address in ["ws://spark-1.local:8000/", "ws://192.168.1.20:8000/", "ws://[fd00::1]:8000/", "ws://localhost.evil.example:8000/"] {
        assert_eq!(attach::prepare("macos", home.path(), NODE, address, Some(BEARER), None), Err(Refusal::BearerOverPlain), "{address}");
    }
    for address in ["ws://127.0.0.1:8000/", "ws://localhost:8000/", "ws://[::1]:8000/", "wss://spark-1.local:8000/"] {
        assert!(attach::prepare("macos", home.path(), NODE, address, Some(BEARER), None).is_ok(), "{address}");
    }
    assert_eq!(attach::prepare("macos", home.path(), NODE, "wss://spark-1.local:8000/", None, None), Err(Refusal::NoBearer));
    assert_eq!(attach::prepare("macos", home.path(), NODE, "wss://spark-1.local:8000/", Some("  "), None), Err(Refusal::NoBearer));
}

#[test]
fn addresses_follow_codexs_checks() {
    for bad in [
        "", "http://h:8000/", "https://h:8000/", "wss://h/", "wss://h:8000", "wss://h:8000/x", "wss://h:8000/?a=1", "wss://h:8000/#f",
        "wss://u:p@h:8000/", "wss://u@h:8000/", "wss://:8000/", "wss://h:8000/ ", "wss://h\\@evil:8000/", "wss://h:8000/\n", "spark-1:8000",
    ] {
        assert!(attach::parse_target(bad).is_err(), "{bad:?}");
    }
    let ok = attach::parse_target("wss://Spark-1.LOCAL.:8000/").unwrap();
    assert_eq!((ok.host.as_str(), ok.port, ok.secure, ok.loopback), ("spark-1.local", 8000, true, false));
    assert_eq!(attach::parse_target("ws://[::1]:9/").unwrap().http_url(), "http://[::1]:9/");
}

#[test]
fn explicit_default_ports_are_accepted_only_in_the_authority() {
    for (url, port) in [("wss://node.example:443/", 443), ("ws://localhost:80/", 80), ("ws://[::1]:80/", 80)] {
        assert_eq!(attach::parse_target(url).unwrap().port, port);
    }
    for bad in ["ws://localhost/", "wss://node.example:/", "wss://node.example:443/extra/../",
                "wss://@node.example:443/", "ws://[::1]/"] {
        assert!(attach::parse_target(bad).is_err(), "{bad}");
    }
}

#[test]
fn oversized_pins_are_refused_even_when_the_extra_bytes_are_whitespace() {
    let home = tempfile::tempdir().unwrap();
    let original = pinned(home.path());
    std::fs::write(&original.ca_path, original.pem + &" ".repeat(1 << 20)).unwrap();
    assert!(attach::load_pin(Host::Linux, home.path(), NODE).is_err());
}

#[cfg(unix)]
#[test]
fn an_oversized_store_listing_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let listing = dir.path().join("listing");
    std::fs::File::create(&listing).unwrap().set_len((4 << 20) + 1).unwrap();
    assert!(attach::run_command(&["cat".into(), listing.display().to_string()]).is_err());
}

#[cfg(unix)]
#[test]
fn a_link_to_a_certificate_is_not_a_pin() {
    let home = tempfile::tempdir().unwrap();
    let original = pinned(home.path());
    let other = home.path().join("other.pem");
    std::fs::rename(&original.ca_path, &other).unwrap();
    std::os::unix::fs::symlink(other, &original.ca_path).unwrap();
    assert!(attach::load_pin(Host::Linux, home.path(), NODE).is_err());
}

#[test]
fn import_uses_the_checked_bytes_even_if_the_pin_path_has_changed() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    std::fs::write(&pin.ca_path, ca("replacement").cert.pem()).unwrap();
    let mut tool = Tool::new(Host::MacOs, &pin);
    let mut imported = None;
    attach::ensure_user_store_trust("macos", home.path(), &pin, &mut |args| {
        if args.iter().any(|a| a == "add-trusted-cert") {
            let path = PathBuf::from(args.last().unwrap());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), pin.pem);
            imported = Some(path);
        }
        tool.run(args)
    }).unwrap();
    assert!(!imported.unwrap().exists());
}

#[test]
fn the_pin_path_given_to_codex_is_local_and_absolute() {
    for bad in [r"\\server\share\ca.pem", "//server/share/ca.pem", r"ca.pem", r"..\ca.pem", r"C:ca.pem", r"\\?\C:relative.pem", "", "C:\\a\nb"] {
        assert!(attach::pin_path_ok(Host::Windows, bad).is_err(), "{bad:?}");
    }
    for ok in [r"C:\Users\x\.ragon\nodes\n\ca.pem", r"c:/Users/x/ca.pem", r"\\?\C:\Users\x\ca.pem"] {
        assert!(attach::pin_path_ok(Host::Windows, ok).is_ok(), "{ok:?}");
    }
    assert!(attach::pin_path_ok(Host::MacOs, "ca.pem").is_err());
    assert!(attach::pin_path_ok(Host::MacOs, "/Users/x/.ragon/nodes/n/ca.pem").is_ok());
    assert!(attach::pin_path_ok(Host::MacOs, "/a\0b").is_err());
}

// -- the user's own trust store, against a stand-in for the system's tool ----------------------------

/// Stands in for `certutil` or `security`: a listing prints the stored hashes in the system's own
/// format; an import stores the hash of the file it was given when `imports` is true.
struct Tool {
    host: Host,
    stored: Vec<String>,
    imports: bool,
    refuses: bool,
    calls: Vec<Vec<String>>,
    fingerprint: String,
}

impl Tool {
    fn new(host: Host, pin: &attach::Pin) -> Tool {
        Tool { host, stored: Vec::new(), imports: true, refuses: false, calls: Vec::new(), fingerprint: pin.fingerprint.clone() }
    }
    fn run(&mut self, argv: &[String]) -> attach::CommandResult {
        self.calls.push(argv.to_vec());
        let listing = argv.iter().any(|a| a == "-store" || a == "find-certificate");
        if listing {
            let text: String = self
                .stored
                .iter()
                .map(|hash| match self.host {
                    Host::Windows => format!("================ Certificate 0 ================\nCert Hash(sha256): {}\n", hash.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(" ")),
                    _ => format!("keychain: \"login\"\nSHA-256 hash: {}\nSHA-1 hash: 00112233\n", hash.to_uppercase()),
                })
                .collect();
            return Ok((true, text));
        }
        if self.refuses {
            return Ok((false, String::new()));
        }
        if self.imports {
            self.stored.push(self.fingerprint.clone());
        }
        Ok((true, String::new()))
    }
}

fn pinned(home: &Path) -> attach::Pin {
    pin(home, &ca("node ca"));
    attach::load_pin(Host::Linux, home, NODE).unwrap()
}

#[test]
fn the_import_goes_to_the_users_store_only_and_is_read_back() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    for (os, host) in [("windows", Host::Windows), ("macos", Host::MacOs), ("darwin", Host::MacOs)] {
        let mut tool = Tool::new(host, &pin);
        assert_eq!(attach::ensure_user_store_trust(os, Path::new("/Users/x"), &pin, &mut |a| tool.run(a)), Ok(true));
        let import = tool.calls.iter().find(|c| !c.iter().any(|a| a == "-store" || a == "find-certificate")).unwrap();
        let joined = import.join(" ");
        match host {
            Host::Windows => assert!(joined.contains("certutil.exe -user ") && joined.contains("-addstore Root"), "{joined}"),
            _ => {
                assert!(joined.contains("login.keychain-db") && !joined.contains("System.keychain") && !import.iter().any(|a| a == "-d" || a == "sudo"), "{joined}");
            }
        }
        // Run again: already there, no second import.
        let before = tool.calls.len();
        assert_eq!(attach::ensure_user_store_trust(os, Path::new("/Users/x"), &pin, &mut |a| tool.run(a)), Ok(false));
        assert_eq!(tool.calls.len(), before + 1, "only the listing ran");
    }
}

/// `certutil.exe -user` as Windows answers it: the store's listing gives each certificate's SHA-1
/// only, under a label in the system's language; one thumbprint with a file name writes that
/// certificate's DER there.
struct Certutil {
    label: &'static str,
    stored: Vec<Vec<u8>>,
    /// What an export writes in place of the stored certificate.
    exports: Option<Vec<u8>>,
    calls: Vec<Vec<String>>,
}

impl Certutil {
    fn run(&mut self, argv: &[String]) -> attach::CommandResult {
        use sha1::Digest as _;
        self.calls.push(argv.to_vec());
        assert!(argv[0].ends_with("certutil.exe") && argv[1] == "-user", "never the machine's store: {argv:?}");
        let sha1 = |der: &[u8]| sha1::Sha1::digest(der).iter().map(|b| format!("{b:02x}")).collect::<String>();
        let words: Vec<&str> = argv[2..].iter().map(String::as_str).collect();
        let text = |label: &str, der: &[u8]| {
            format!("================ Certificate 0 ================\nSerial Number: 01\n{label}(sha1): {}\nNo key provider information\n", sha1(der))
        };
        match words[..] {
            ["-store", "Root"] => Ok((true, self.stored.iter().map(|der| text(self.label, der)).collect())),
            ["-store", "Root", print, file] => match self.stored.iter().find(|der| sha1(der).eq_ignore_ascii_case(print)) {
                Some(der) => {
                    std::fs::write(file, self.exports.as_ref().unwrap_or(der)).unwrap();
                    Ok((true, text(self.label, der)))
                }
                None => Ok((false, "CertUtil: -store command FAILED: 0x80090011 (-2146893807 NTE_NOT_FOUND)\n".into())),
            },
            ["-f", "-addstore", "Root", file] => {
                let pem = std::fs::read_to_string(file).unwrap();
                self.stored.push(der(&pem));
                Ok((true, String::new()))
            }
            _ => panic!("certutil has no such call: {argv:?}"),
        }
    }
    fn imports(&self) -> usize {
        self.calls.iter().filter(|call| call.iter().any(|word| word == "-addstore")).count()
    }
}

fn der(pem: &str) -> Vec<u8> {
    use base64::Engine as _;
    let body: String = pem.lines().filter(|line| !line.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(body).unwrap()
}

/// Tracker #6146: certutil's listing has no SHA-256 line, so the import was never seen.
#[test]
#[ignore = "bug #6146"]
fn the_windows_store_is_read_back_from_what_certutil_really_prints() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    for label in ["Cert Hash", "Zertifikathash", "Hash cert."] {
        let mut tool = Certutil { label, stored: vec![der(&ca("another").cert.pem())], exports: None, calls: Vec::new() };
        let mut ensure = || attach::ensure_user_store_trust("windows", home.path(), &pin, &mut |argv| tool.run(argv));
        assert_eq!(ensure(), Ok(true), "{label}: imported and seen");
        assert_eq!(ensure(), Ok(false), "{label}: already there");
        assert_eq!(tool.imports(), 1, "{label}: the second run imports nothing");
    }
}

/// The SHA-1 only finds the certificate; what the store holds is judged by its SHA-256.
#[test]
fn a_stored_certificate_with_another_sha256_is_not_the_pinned_one() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    let other = der(&ca("another").cert.pem());
    let mut tool = Certutil { label: "Cert Hash", stored: vec![der(&pin.pem)], exports: Some(other), calls: Vec::new() };
    assert_eq!(attach::ensure_user_store_trust("windows", home.path(), &pin, &mut |argv| tool.run(argv)), Err(Refusal::NotInUserStore));
}

#[test]
fn an_import_that_leaves_nothing_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    let mut tool = Tool::new(Host::Windows, &pin);
    tool.imports = false;
    assert_eq!(attach::ensure_user_store_trust("windows", Path::new("C:\\Users\\x"), &pin, &mut |a| tool.run(a)), Err(Refusal::NotInUserStore));
}

#[test]
fn a_refused_or_missing_tool_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    let mut tool = Tool::new(Host::MacOs, &pin);
    tool.refuses = true;
    assert!(matches!(attach::ensure_user_store_trust("macos", Path::new("/Users/x"), &pin, &mut |a| tool.run(a)), Err(Refusal::StoreCommandFailed(_))));
    let mut missing = |_: &[String]| -> attach::CommandResult { Err(std::io::ErrorKind::NotFound.into()) };
    assert!(matches!(attach::ensure_user_store_trust("windows", Path::new("C:\\"), &pin, &mut missing), Err(Refusal::StoreCommandFailed(_))));
}

#[test]
fn linux_and_unknown_systems_have_no_user_store_step() {
    let home = tempfile::tempdir().unwrap();
    let pin = pinned(home.path());
    let mut never = |_: &[String]| -> attach::CommandResult { panic!("nothing may run") };
    assert!(attach::ensure_user_store_trust("linux", Path::new("/home/x"), &pin, &mut never).is_err());
    assert!(attach::ensure_user_store_trust("plan9", Path::new("/"), &pin, &mut never).is_err());
}

#[test]
fn the_listing_must_name_this_certificate_in_a_sha256_line() {
    let pin = pinned(tempfile::tempdir().unwrap().path());
    let f = pin.fingerprint.clone();
    assert!(attach::listing_holds(&format!("SHA-256 hash: {}", f.to_uppercase()), &f));
    assert!(attach::listing_holds(&format!("Cert Hash(sha256): {}", f.as_bytes().chunks(2).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join(" ")), &f));
    // The hash in a subject line, a SHA-1 line, a prefix, or another hash does not count.
    assert!(!attach::listing_holds(&format!("subject: {f}"), &f));
    assert!(!attach::listing_holds(&format!("SHA-1 hash: {f}"), &f));
    assert!(!attach::listing_holds(&format!("SHA-256 hash: {}", &f[..32]), &f));
    assert!(!attach::listing_holds(&format!("SHA-256 hash: {f}00"), &f));
    assert!(!attach::listing_holds("", &f));
}
