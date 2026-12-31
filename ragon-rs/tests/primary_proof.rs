//! What a primary receives: a stand-in on loopback records every request, and none may hold a
//! credential of a sign-in that is not for it (tracker #5076). Every credential here is made up, every
//! home and process is the test's own. Each test also shows that the right primary does get its sign-in,
//! so that silence means a refusal.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use codex_login::{AuthCredentialsStoreMode, AuthKeyringBackendKind, AuthManager};
use ragon_launcher::auth;
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio_rustls::{TlsAcceptor, TlsConnector};

const FILE: AuthCredentialsStoreMode = AuthCredentialsStoreMode::File;
/// The name on the VPN that every fixture certificate has too.
const OVERLAY: &str = "ragon-fixture-0001.netbird.selfhosted";

// --- authorities and stand-ins ---

struct Ca {
    cert: rcgen::Certificate,
    issuer: rcgen::Issuer<'static, KeyPair>,
}

impl Ca {
    fn new(name: &str) -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.distinguished_name.push(DnType::CommonName, name);
        let key = KeyPair::generate().unwrap();
        let cert = params.clone().self_signed(&key).unwrap();
        Self { cert, issuer: rcgen::Issuer::new(params, key) }
    }

    fn sha256(&self) -> String {
        hex(&Sha256::digest(self.cert.der()))
    }

    /// A server certificate for loopback; with `primary`, the one a cluster gives its primary of that id.
    fn server(&self, primary: Option<&str>) -> TlsAcceptor {
        acceptor(server_config().with_cert_resolver(Arc::new(Shown { named: self.leaf(primary), local: None })))
    }

    /// The door of a cluster under this authority: its own certificate for the primary `id`, and for the
    /// name `localhost` the one of the machine behind it, under the authority `machine`.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn door(&self, id: &str, machine: &Ca) -> TlsAcceptor {
        acceptor(server_config().with_cert_resolver(Arc::new(Shown { named: self.leaf(Some(id)), local: Some(machine.leaf(None)) })))
    }

    fn leaf(&self, primary: Option<&str>) -> Arc<CertifiedKey> {
        let mut names = vec!["localhost".to_string(), "127.0.0.1".to_string(), "fixture.local".to_string(), OVERLAY.to_string()];
        names.extend(primary.map(|id| format!("{id}.node.ragon.internal")));
        let mut params = CertificateParams::new(names).unwrap();
        if primary.is_some() {
            params.distinguished_name.push(DnType::OrganizationName, "ragon-primary");
        }
        let key = KeyPair::generate().unwrap();
        let leaf = params.signed_by(&key, &self.issuer).unwrap();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into();
        Arc::new(CertifiedKey::new(vec![leaf.der().clone()], rustls::crypto::aws_lc_rs::sign::any_supported_type(&key).unwrap()))
    }
}

/// Which certificate a server shows: `local` for the name `localhost` where there is one, else `named`.
#[derive(Debug)]
struct Shown {
    named: Arc<CertifiedKey>,
    local: Option<Arc<CertifiedKey>>,
}

impl ResolvesServerCert for Shown {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let local = self.local.as_ref().filter(|_| hello.server_name() == Some("localhost"));
        Some(local.unwrap_or(&self.named).clone())
    }
}

fn server_config() -> rustls::ConfigBuilder<rustls::ServerConfig, rustls::server::WantsServerCert> {
    rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
}

fn acceptor(config: rustls::ServerConfig) -> TlsAcceptor {
    TlsAcceptor::from(Arc::new(config))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// How a stand-in answers. A test changes it while the stand-in runs.
struct Face {
    /// `None`: whoever holds the port now has no TLS at all.
    tls: Option<TlsAcceptor>,
    /// Whether a request without TLS is answered too.
    plain: bool,
    info: Value,
    /// The answers to the two public authority documents.
    ca: String,
    machine_ca: String,
    /// The token set of a renewal, held back until the test says so.
    renewed: Value,
    hold: Option<Arc<Notify>>,
}

struct Request {
    tls: bool,
    /// Request line, headers and body as they arrived.
    text: String,
}

/// A machine that says it is a primary, and what it was sent.
#[derive(Clone)]
struct Standin {
    addr: SocketAddr,
    face: Arc<Mutex<Face>>,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Standin {
    /// The primary `id` under its own authority `ca`.
    async fn primary(id: &str, ca: &Ca) -> Self {
        Self::machine(id, id, ca, ca.server(None)).await
    }

    /// The machine `node` that says `primary` is its primary and that it follows nobody. A document
    /// without `follows` would read as one of a follower.
    async fn machine(node: &str, primary: &str, ca: &Ca, tls: TlsAcceptor) -> Self {
        let face = Face {
            tls: Some(tls),
            plain: false,
            info: json!({
                "node_id": node, "node_name": format!("box-{node}"), "primary_id": primary,
                "primary_name": format!("cluster-{primary}"), "accounts": true, "follows": null,
            }),
            ca: ca.cert.pem(),
            machine_ca: ca.cert.pem(),
            renewed: json!({}),
            hold: None,
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let me = Self { addr: listener.local_addr().unwrap(), face: Arc::new(Mutex::new(face)), seen: Arc::default() };
        let served = me.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(served.clone().connection(stream));
            }
        });
        me
    }

    async fn connection(self, stream: TcpStream) {
        let mut first = [0u8; 1];
        // 0x16 opens a TLS greeting; no HTTP method starts with it.
        if !matches!(stream.peek(&mut first).await, Ok(1)) {
            return;
        }
        let (tls, plain) = self.with(|face| (face.tls.clone(), face.plain));
        match tls {
            Some(tls) if first[0] == 0x16 => {
                if let Ok(stream) = tls.accept(stream).await {
                    self.answer(stream, true, true).await;
                }
            }
            _ => self.answer(stream, false, plain).await,
        }
    }

    async fn answer(&self, mut stream: impl AsyncRead + AsyncWrite + Unpin, tls: bool, served: bool) {
        let mut bytes = Vec::new();
        let mut part = [0u8; 16384];
        while !complete(&bytes) {
            match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut part)).await {
                Ok(Ok(size)) if size > 0 => bytes.extend_from_slice(&part[..size]),
                _ => break, // What arrived counts, whole or not.
            }
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let path = text.split_whitespace().nth(1).unwrap_or_default().to_string();
        self.seen.lock().unwrap().push(Request { tls, text });
        let (info, ca, machine_ca, renewed, hold) =
            self.with(|face| (face.info.to_string(), face.ca.clone(), face.machine_ca.clone(), face.renewed.to_string(), face.hold.clone()));
        let (status, body) = match path.as_str() {
            _ if !served => ("426 Upgrade Required", String::from("{}")),
            "/ragon/v1/info" => ("200 OK", info),
            "/ragon/v1/ca.pem" => ("200 OK", ca),
            "/ragon/v1/machine-ca.pem" => ("200 OK", machine_ca),
            "/oauth/token" => {
                if let Some(hold) = hold {
                    hold.notified().await;
                }
                ("200 OK", renewed)
            }
            "/ragon/v1/setup" => ("404 Not Found", String::from("{}")),
            _ => ("200 OK", String::from(r#"{"choices":[{"message":{"content":"1"}}]}"#)),
        };
        let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = stream.write_all(reply.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    fn with<T>(&self, change: impl FnOnce(&mut Face) -> T) -> T {
        change(&mut self.face.lock().unwrap())
    }

    fn https(&self) -> String {
        format!("https://localhost:{}", self.addr.port())
    }

    fn http(&self) -> String {
        format!("http://localhost:{}", self.addr.port())
    }

    fn got(&self, secret: &str) -> bool {
        self.seen.lock().unwrap().iter().any(|request| request.text.contains(secret))
    }

    fn asked(&self, path: &str) -> bool {
        self.seen.lock().unwrap().iter().any(|request| request.text.split_whitespace().nth(1) == Some(path))
    }

    /// Nothing of `secrets` arrived, in no header and no body, and no request had a credential at all.
    fn got_nothing_of(&self, secrets: &[String], why: &str) {
        for request in self.seen.lock().unwrap().iter() {
            let text = request.text.to_ascii_lowercase();
            let line = request.text.lines().next().unwrap_or_default();
            for secret in secrets {
                assert!(!text.contains(&secret.to_ascii_lowercase()), "{why}: a credential arrived with {line}");
            }
            for header in ["\r\nauthorization:", "\r\ncookie:", "\r\nx-api-key:"] {
                assert!(!text.contains(header), "{why}: {line} had {}", header.trim());
            }
        }
    }

    fn forget(&self) {
        self.seen.lock().unwrap().clear();
    }
}

/// Whether `bytes` hold a whole request: the headers, and a body of the length they give. A chunked
/// body ends with its empty chunk.
fn complete(bytes: &[u8]) -> bool {
    let Some(end) = bytes.windows(4).position(|part| part == b"\r\n\r\n") else { return false };
    let head = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
    if head.contains("transfer-encoding: chunked") {
        return bytes.ends_with(b"0\r\n\r\n");
    }
    let length = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
    bytes.len() >= end + 4 + length
}

// --- the stored sign-in ---

/// A made-up sign-in at the primary `id`.
struct SignIn {
    id: String,
    record: Value,
    entry: Value,
    /// What of it must reach no other machine.
    secrets: Vec<String>,
}

impl SignIn {
    fn account(id: &str, ca: &Ca) -> Self {
        let set = token_set(id, "first");
        let text = |name: &str| set[name].as_str().unwrap().to_string();
        let entry = auth::token_entry(&text("id_token"), &text("access_token"), &text("refresh_token"));
        let secrets = vec![text("id_token"), text("access_token"), text("refresh_token")];
        Self { id: id.into(), record: record(id, ca, "account", None), entry, secrets }
    }

    fn key(id: &str, ca: &Ca) -> Self {
        let key = format!("sk-ragon-fixture-{id}");
        let entry = json!({"auth_mode": "apikey", "OPENAI_API_KEY": key});
        Self { id: id.into(), record: record(id, ca, "key", Some(&key)), entry, secrets: vec![key] }
    }

    /// Writes it as the launcher does. Returns the two files.
    fn store(&self, home: &Path) -> Files {
        std::fs::write(home.join("primary.json"), self.record.to_string()).unwrap();
        std::fs::write(home.join("auth.json"), self.entry.to_string()).unwrap();
        files(home)
    }

    /// The bearer Codex sends for it.
    fn bearer(&self) -> &str {
        self.secrets.get(1).unwrap_or(&self.secrets[0])
    }
}

type Files = [Option<String>; 2];

fn files(home: &Path) -> Files {
    ["auth.json", "primary.json"].map(|name| std::fs::read_to_string(home.join(name)).ok())
}

fn token_set(id: &str, generation: &str) -> Value {
    use base64::Engine as _;
    let claims = json!({
        "sub": format!("user-{id}"), "exp": 4_000_000_000_u64,
        "https://ragon.dev/auth": {"org": id},
        "https://api.openai.com/auth": {"chatgpt_account_id": format!("uid-{id}")},
    });
    let part = |value: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
    let (head, body) = (part(&json!({"alg": "none"})), part(&claims));
    json!({
        "id_token": format!("{head}.{body}.id-{id}-{generation}"),
        "access_token": format!("{head}.{body}.access-{id}-{generation}"),
        "refresh_token": format!("refresh-{id}-{generation}"),
        "expires_in": 3600, "token_type": "Bearer",
    })
}

fn record(id: &str, ca: &Ca, kind: &str, key: Option<&str>) -> Value {
    let mut record = json!({
        "primary_id": id, "primary_name": format!("cluster-{id}"), "authority_sha256": ca.sha256(), "kind": kind,
    });
    if let Some(key) = key {
        let digest = Sha256::new().chain_update(b"ragon api key\0").chain_update(key.as_bytes()).finalize();
        record["key_mark"] = json!(hex(&digest[..16]));
    }
    record
}

// --- the client ---

fn home() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap()).join("codex-home");
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: the test's own process, before it starts any thread that reads the environment.
    unsafe { std::env::set_var("CODEX_HOME", &home) };
    home
}

fn set(name: &str, value: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: the test's own process; its runtime has one thread.
    unsafe { std::env::set_var(name, value) }
}

fn unset(name: &str) {
    // SAFETY: as for `set`.
    unsafe { std::env::remove_var(name) }
}

/// Codex's account manager as `exec` makes it: a key in the environment counts.
async fn manager(home: &Path) -> Arc<AuthManager> {
    AuthManager::shared(
        home.to_path_buf(),
        true,
        FILE,
        None,
        None,
        AuthKeyringBackendKind::default(),
        codex_login::test_support::transport_default_auth_route_config(),
    )
    .await
}

fn client() -> reqwest::Client {
    codex_http_client::build_reqwest_client_with_custom_ca(reqwest::Client::builder().timeout(Duration::from_secs(5))).unwrap()
}

/// One model request as Codex sends it: the credential Codex picks, its own HTTP client, and the address
/// the start gave it. Whether it was answered.
async fn send(manager: &AuthManager, gate: &str) -> bool {
    let at = std::env::var(auth::ISSUER_ENV).unwrap_or_else(|_| gate.to_string());
    let Some(token) = manager.auth().await.and_then(|auth| auth.get_token().ok()) else { return false };
    let request = client().post(format!("{at}/v1/responses")).bearer_auth(token).body("{}");
    request.send().await.is_ok_and(|answer| answer.status().is_success())
}

/// A start at `gate` and, where it is let through, one model request. A start that ends with an error is
/// the end of the launcher: Codex never runs. Whether the request was answered.
async fn session(home: &Path, gate: &str) -> bool {
    match auth::start(gate, home, false).await {
        Ok(_) => send(&*manager(home).await, gate).await,
        Err(_) => false,
    }
}

// --- the tests ---

#[test]
async fn the_signed_in_primary_gets_its_sign_in_at_every_address_it_has() {
    let (home, ca) = (home(), Ca::new("one"));
    for signed in [SignIn::account("alpha", &ca), SignIn::key("alpha", &ca)] {
        let before = signed.store(&home);
        for tls in [ca.server(None), ca.server(Some("alpha"))] {
            let gate = Standin::machine("alpha", "alpha", &ca, tls).await;
            assert!(session(&home, &gate.https()).await, "the sign-in did not work at its own primary");
            assert!(gate.got(signed.bearer()));
        }
        assert_eq!(files(&home), before);
    }
}

#[test]
async fn an_environment_key_waits_for_a_confirmed_primary() {
    let (home, ca, key) = (home(), Ca::new("one"), "sk-ragon-fixture-env");
    let gate = Standin::primary("alpha", &ca).await;
    set("RAGON_API_KEY", key);
    for fingerprint in [None, Some(Ca::new("two").sha256())] {
        if let Some(value) = fingerprint {
            set("RAGON_CLUSTER_FINGERPRINT", value);
        }
        session(&home, &gate.https()).await;
        assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
        gate.got_nothing_of(&[key.into()], "a machine nobody confirmed");
        gate.forget();
    }
    set("RAGON_CLUSTER_FINGERPRINT", ca.sha256());
    assert!(session(&home, &gate.https()).await && gate.got(key), "the confirmed primary got no key");
    assert_eq!(files(&home), [None, None], "a run with a key wrote a sign-in");
    assert!(!home.join("nodes").exists(), "a run with a key keeps what it met");
}

#[test]
async fn a_primary_without_accounts_gets_no_key() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::key("alpha", &ca);
    let before = signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    gate.with(|face| {
        face.info["accounts"] = json!(false);
        face.plain = true;
    });
    set("RAGON_API_KEY", "sk-ragon-fixture-env");
    set("OPENAI_API_KEY", "sk-fixture-vendor");
    let secrets = [signed.secrets.clone(), vec!["sk-ragon-fixture-env".into(), "sk-fixture-vendor".into()]].concat();
    for at in [gate.http(), gate.https()] {
        session(&home, &at).await;
        assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
        gate.got_nothing_of(&secrets, "a primary without accounts");
        gate.forget();
    }
    assert_eq!(files(&home), before);
}

/// The primary this computer is signed in to says that it has no accounts any more: the same id and
/// authority, and still nothing is sent there, neither by a session nor by a command.
#[test]
async fn a_primary_that_turns_its_accounts_off_gets_no_credential() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    let before = signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    assert!(session(&home, &gate.https()).await && gate.got(signed.bearer()), "with accounts it gets the sign-in");
    gate.with(|face| face.info["accounts"] = json!(false));
    let own = "sk-ragon-fixture-env".to_string();
    for key in [None, Some(&own)] {
        if let Some(key) = key {
            set("RAGON_API_KEY", key);
        }
        gate.forget();
        for (which, words) in [("login", vec!["status".to_string()]), ("sessions", Vec::new())] {
            let mut out = Vec::new();
            let mut io = auth::commands::Io { input: &mut std::io::empty(), out: &mut out, tty: false };
            let _ = auth::commands::run(which, &words, &gate.https(), &home, &mut io).await;
        }
        session(&home, &gate.https()).await;
        assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
        gate.got_nothing_of(&[signed.secrets.clone(), vec![own.clone()]].concat(), "a primary that has no accounts now");
        assert_eq!(files(&home), before);
    }
}

/// A machine that follows another one is no primary, also where it gives its own id as the primary's.
#[test]
async fn a_machine_that_follows_another_gets_nothing() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    let before = signed.store(&home);
    for named in [true, false] {
        let gate = Standin::primary("alpha", &ca).await;
        gate.with(|face| {
            face.info["follows"] = json!("beta");
            if !named {
                face.info.as_object_mut().unwrap().remove("primary_id");
            }
        });
        assert!(!session(&home, &gate.https()).await);
        assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
        gate.got_nothing_of(&signed.secrets, "a machine that follows another");
    }
    assert_eq!(files(&home), before);
    let gate = Standin::primary("alpha", &ca).await;
    assert!(session(&home, &gate.https()).await && gate.got(signed.bearer()));
}

/// The start names the primary without TLS, the session goes on over TLS: this process's own clients
/// reach it there too, and only it.
#[test]
async fn a_start_without_tls_leaves_the_proven_primary_trusted() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    gate.with(|face| face.plain = true);
    assert!(auth::trust_pinned_ca(&gate.http(), &home).await.unwrap().is_none());
    auth::start(&gate.http(), &home, false).await.unwrap();
    let direct = async |at: String| {
        let client = ragon_launcher::proxy::direct_client(Duration::from_secs(5)).unwrap();
        client.get(format!("{at}/ragon/v1/info")).send().await.is_ok()
    };
    assert!(direct(gate.https()).await, "the proven primary is not trusted by the start's own client");
    let stranger = Standin::primary("alpha", &Ca::new("two")).await;
    assert!(!direct(stranger.https()).await, "another authority is trusted");
}

/// The sign-in is one private file. A setting for another store does not move it, and a managed one
/// ends the start.
#[test]
async fn the_sign_in_store_is_the_file_whatever_is_configured() {
    only_the_file_store().await;
}

/// The switch of Codex's own tests opens no other store in a release build. `runs/5327.sh` also
/// compiles these two with the switch set, as a release build started from such a shell would be.
#[cfg(not(debug_assertions))]
#[test]
async fn a_release_build_reads_no_other_store_with_the_switch_of_codex_tests() {
    // SAFETY: this case has a process of its own, and nothing else in it has started yet.
    unsafe { std::env::set_var(ragon_launcher::UPSTREAM_TESTS_ENV, "1") };
    only_the_file_store().await;
}

#[cfg(not(debug_assertions))]
#[test]
fn a_release_build_binds_the_sign_in_with_the_switch_of_codex_tests() {
    // SAFETY: as above.
    unsafe { std::env::set_var(ragon_launcher::UPSTREAM_TESTS_ENV, "1") };
    assert!(!auth::store::upstream_test_store());
}

async fn only_the_file_store() {
    let home = home();
    let load = async |requirements: Option<PathBuf>| {
        let loader = codex_config::LoaderOverrides { system_requirements_path: requirements, ..Default::default() };
        codex_core::config::ConfigBuilder::default().codex_home(home.clone()).loader_overrides(loader).build().await
    };
    for store in ["keyring", "auto", "ephemeral"] {
        let setting = format!("cli_auth_credentials_store = \"{store}\"\n");
        std::fs::write(home.join("config.toml"), &setting).unwrap();
        assert_eq!(load(None).await.unwrap().cli_auth_credentials_store_mode, FILE, "{store}");
        std::fs::remove_file(home.join("config.toml")).unwrap();
        let managed = home.join("requirements.toml");
        std::fs::write(&managed, &setting).unwrap();
        let refused = load(Some(managed)).await.map(|_| ()).expect_err(store).to_string();
        assert!(refused.contains("file store"), "{store}: {refused}");
    }
}

#[test]
async fn a_changed_authority_gets_nothing() {
    let (home, ca) = (home(), Ca::new("one"));
    for signed in [SignIn::account("alpha", &ca), SignIn::key("alpha", &ca)] {
        let before = signed.store(&home);
        let gate = Standin::primary("alpha", &Ca::new("two")).await;
        gate.with(|face| face.plain = true);
        for at in [gate.https(), gate.http()] {
            let answered = session(&home, &at).await;
            assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
            gate.got_nothing_of(&signed.secrets, "another authority under the same name");
            assert!(!answered);
            gate.forget();
        }
        assert_eq!(files(&home), before);
    }
}

/// Every machine of a cluster has a certificate of its authority. Only the primary's own id counts.
#[test]
async fn another_machine_of_the_same_authority_gets_nothing() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    let before = signed.store(&home);
    for (primary, tls) in [("alpha", ca.server(None)), ("mu", ca.server(None)), ("alpha", ca.server(Some("mu"))), ("mu", ca.server(Some("mu")))] {
        let other = Standin::machine("mu", primary, &ca, tls).await;
        let answered = session(&home, &other.https()).await;
        assert!(other.asked("/ragon/v1/info"), "the machine was never asked");
        other.got_nothing_of(&signed.secrets, "another machine of the cluster");
        assert!(!answered);
    }
    assert_eq!(files(&home), before);
}

/// An authority's certificate is public: that a machine can show it proves nothing.
#[test]
async fn a_machine_that_only_shows_the_authority_gets_nothing() {
    let (home, ca, own) = (home(), Ca::new("one"), Ca::new("two"));
    let signed = SignIn::account("alpha", &ca);
    let before = signed.store(&home);
    for (shown, machine) in [(&ca, &ca), (&ca, &own), (&own, &ca)] {
        let other = Standin::primary("alpha", &own).await;
        other.with(|face| (face.ca, face.machine_ca) = (shown.cert.pem(), machine.cert.pem()));
        let answered = session(&home, &other.https()).await;
        assert!(other.asked("/ragon/v1/info"), "the machine was never asked");
        other.got_nothing_of(&signed.secrets, "a machine with another key");
        assert!(!answered);
        // Codex's own TLS rules would stop the request too; the start must not get that far.
        assert!(auth::start(&other.https(), &home, false).await.is_err(), "the start took it for the primary");
    }
    assert_eq!(files(&home), before);
}

/// At a loopback address the primary of a cluster shows its machine's authority, not the cluster's. The
/// record says which machine the cluster confirmed.
#[test]
async fn a_cluster_sign_in_works_at_its_confirmed_machine_only() {
    let (home, cluster, machine) = (home(), Ca::new("cluster"), Ca::new("machine"));
    let mut signed = SignIn::account("alpha", &cluster);
    let gate = Standin::primary("alpha", &machine).await;
    for confirmed in [None, Some(Ca::new("other").sha256())] {
        if let Some(sha256) = confirmed {
            signed.record["machine_sha256"] = json!(sha256);
        }
        let before = signed.store(&home);
        session(&home, &gate.https()).await;
        assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
        gate.got_nothing_of(&signed.secrets, "a machine the cluster did not confirm");
        assert_eq!(files(&home), before);
        gate.forget();
    }
    signed.record["machine_sha256"] = json!(machine.sha256());
    let before = signed.store(&home);
    assert!(session(&home, &gate.https()).await && gate.got(signed.bearer()), "the confirmed machine got nothing");
    assert_eq!(files(&home), before);
}

/// Tests in which `fixture.local` is this machine and port 443 the test's own door. The fixture is a library
/// that glibc loads first (fixtures/closed_model_port.c).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod door {
    use super::*;

    const PORT: &str = "RAGON_TEST_DOOR_PORT";

    /// Whether this process has that network. The first call of a test runs it again in one that has.
    fn here(test: &str) -> bool {
        if std::env::var_os(PORT).is_some() {
            return true;
        }
        let library = home().join("network.so");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.c");
        let built = std::process::Command::new("cc").args(["-shared", "-fPIC"]).arg(source).args(["-ldl", "-o"]).arg(&library).status();
        assert!(built.unwrap().success(), "the network of the test was not built");
        let mut again = std::process::Command::new(std::env::current_exe().unwrap());
        again.args(["--exact", &format!("door::{test}"), "--nocapture"]).env("LD_PRELOAD", library).env(PORT, "0");
        assert!(again.status().unwrap().success(), "{test} failed in its own network");
        false
    }

    struct Place {
        home: PathBuf,
        cluster: Ca,
        machine: Ca,
        other: Ca,
        gate: Standin,
    }

    impl Place {
        async fn new() -> Self {
            let (cluster, machine) = (Ca::new("cluster"), Ca::new("machine"));
            let gate = Standin::primary("alpha", &machine).await;
            Self { home: home(), cluster, machine, other: Ca::new("other"), gate }
        }

        /// A door of the primary `id` that shows `ca` as its authority and says that `named` is its machine's.
        async fn door(&self, id: &str, tls: TlsAcceptor, ca: &Ca, named: &Ca) -> Standin {
            let door = Standin::machine(id, id, ca, tls).await;
            door.with(|face| face.machine_ca = named.cert.pem());
            door
        }

        async fn genuine(&self) -> Standin {
            self.door("alpha", self.cluster.door("alpha", &self.machine), &self.cluster, &self.machine).await
        }

        /// Doors of somebody else. All they lack is a key: every authority is public.
        async fn forged(&self) -> [(&'static str, Standin); 2] {
            let tls = || self.other.door("alpha", &self.other);
            [
                ("a door of another authority", self.door("alpha", tls(), &self.other, &self.machine).await),
                ("a door that only shows the authority", self.door("alpha", tls(), &self.cluster, &self.machine).await),
            ]
        }

        /// With `door` at port 443 the gate gets nothing of `signed`, and the sign-in stays as it is.
        async fn refuses(&self, signed: &SignIn, what: &str, door: &Standin) {
            open(door);
            self.gate.forget();
            let before = signed.store(&self.home);
            let answered = session(&self.home, &at(&self.gate)).await;
            assert!(self.gate.asked("/ragon/v1/info"), "{what}: the machine was never asked");
            assert!(door.asked("/ragon/v1/info"), "{what}: the door was never asked");
            self.gate.got_nothing_of(&signed.secrets, what);
            door.got_nothing_of(&signed.secrets, what);
            assert!(!answered, "{what}");
            assert_eq!(files(&self.home), before, "{what}");
        }
    }

    fn open(door: &Standin) {
        set(PORT, door.addr.port().to_string());
    }

    fn at(gate: &Standin) -> String {
        format!("https://fixture.local:{}", gate.addr.port())
    }

    /// At an address of its own the primary of a cluster shows its machine's authority. The door says which
    /// machine is the primary.
    #[test]
    async fn a_cluster_vouches_for_its_primary() {
        if !here("a_cluster_vouches_for_its_primary") {
            return;
        }
        let place = Place::new().await;
        let signed = SignIn::account("alpha", &place.cluster);
        let genuine = place.genuine().await;
        open(&genuine);
        let before = signed.store(&place.home);
        assert!(session(&place.home, &at(&place.gate)).await && place.gate.got(signed.bearer()), "the cluster's primary got nothing");
        genuine.got_nothing_of(&signed.secrets, "the door");
        assert_eq!(files(&place.home)[0], before[0]);

        // A machine that the genuine door does not name.
        let stranger = Standin::primary("alpha", &place.other).await;
        let before = signed.store(&place.home);
        let answered = session(&place.home, &at(&stranger)).await;
        assert!(stranger.asked("/ragon/v1/info"), "the machine was never asked");
        stranger.got_nothing_of(&signed.secrets, "a machine the door does not name");
        assert!(!answered);
        assert_eq!(files(&place.home), before);

        for (what, door) in &place.forged().await {
            place.refuses(&signed, what, door).await;
        }
        let door = place.door("alpha", place.cluster.door("alpha", &place.machine), &place.cluster, &place.other).await;
        place.refuses(&signed, "a door that names another machine", &door).await;
        let door = place.door("mu", place.cluster.door("mu", &place.machine), &place.cluster, &place.machine).await;
        place.refuses(&signed, "the door of another member", &door).await;
    }

    /// Bug #5935: a benchmark's container has the address of its node, no name that resolves there, a key and
    /// the fingerprint of the machine's own authority. A door at that address may be that of another machine.
    #[test]
    async fn an_address_is_enough_for_the_machine_whose_fingerprint_is_confirmed() {
        if !here("an_address_is_enough_for_the_machine_whose_fingerprint_is_confirmed") {
            return;
        }
        let key = "sk-ragon-fixture-env";
        set("RAGON_API_KEY", key);
        let place = Place::new().await;
        // `box-alpha.local`, the name it gives itself, does not resolve in this network either.
        let gate = format!("https://192.0.2.1:{}", place.gate.addr.port());
        let relayed = place.door("mu", place.other.door("mu", &place.other), &place.other, &place.other).await;
        for (what, door) in [("its cluster's door", place.genuine().await), ("another machine's door", relayed)] {
            open(&door);
            for wrong in [None, Some(Ca::new("nobody").sha256())] {
                match wrong {
                    Some(value) => set("RAGON_CLUSTER_FINGERPRINT", value),
                    None => unset("RAGON_CLUSTER_FINGERPRINT"),
                }
                assert!(!session(&place.home, &gate).await, "{what}: nobody confirmed it");
                place.gate.got_nothing_of(&[key.into()], what);
            }
            set("RAGON_CLUSTER_FINGERPRINT", place.machine.sha256());
            assert!(session(&place.home, &gate).await && place.gate.got(key), "{what}: the confirmed machine got no key");
            assert!(door.asked("/ragon/v1/info"), "{what}: the door was never asked");
            door.got_nothing_of(&[key.into()], what);
            place.gate.forget();
        }
        for (what, door) in &place.forged().await {
            open(door);
            assert!(!session(&place.home, &gate).await, "{what}");
            assert!(door.asked("/ragon/v1/info"), "{what}: the door was never asked");
            place.gate.got_nothing_of(&[key.into()], what);
        }
    }

    /// A door that does not answer says nothing about the primary: wait, do not ask to sign in again.
    #[test]
    async fn a_silent_door_is_not_another_identity() {
        if !here("a_silent_door_is_not_another_identity") {
            return;
        }
        let place = Place::new().await;
        let signed = SignIn::account("alpha", &place.cluster);
        let before = signed.store(&place.home);
        let none = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        set(PORT, none.to_string());
        let error = auth::start(&at(&place.gate), &place.home, false).await.expect_err("nobody vouched for the machine");
        place.gate.got_nothing_of(&signed.secrets, "a machine nobody vouched for");
        assert_eq!(files(&place.home), before);
        let said = format!("{error:#}").to_lowercase();
        assert!(!said.contains("changed") && !said.contains("sign in again"), "a silent door reads as another identity: {said}");
    }

    /// A sign-in made at the machine alone moves to its cluster without a question when both say so: the
    /// door names the machine, and the machine names the cluster.
    #[test]
    async fn a_sign_in_moves_to_the_cluster_of_its_machine_only() {
        if !here("a_sign_in_moves_to_the_cluster_of_its_machine_only") {
            return;
        }
        let place = Place::new().await;
        let signed = SignIn::account("alpha", &place.machine);
        for (what, door) in &place.forged().await {
            place.refuses(&signed, what, door).await;
        }
        let genuine = place.genuine().await;
        open(&genuine);
        place.gate.forget();
        let before = signed.store(&place.home);
        assert!(session(&place.home, &at(&place.gate)).await && place.gate.got(signed.bearer()), "the sign-in was lost with the new cluster");
        let after = files(&place.home);
        assert_eq!(after[0], before[0]);
        let record: Value = serde_json::from_str(after[1].as_deref().unwrap()).unwrap();
        assert_eq!(record["authority_sha256"], json!(place.cluster.sha256()), "the record did not move to the cluster");
    }
}

/// Codex's own clients keep to the primary's authority: one that this computer trusts is not enough.
#[test]
async fn an_authority_the_computer_trusts_does_not_stand_in_for_the_primary() {
    let (home, ca, trusted) = (home(), Ca::new("one"), Ca::new("two"));
    let roots = home.join("computer.pem");
    std::fs::write(&roots, trusted.cert.pem()).unwrap();
    set("SSL_CERT_FILE", &roots);
    let signed = SignIn::account("alpha", &ca);
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    auth::start(&gate.https(), &home, false).await.unwrap();
    let codex = manager(&home).await;
    assert!(send(&codex, &gate.https()).await && gate.got(signed.bearer()));
    gate.forget();
    gate.with(|face| face.tls = Some(trusted.server(Some("alpha"))));
    let answered = send(&codex, &gate.https()).await;
    gate.got_nothing_of(&signed.secrets, "a machine the computer trusts");
    assert!(!answered, "another authority was taken for the primary's");
    // The same for a WebSocket, which takes its TLS rules from here.
    let tls = TlsConnector::from(codex_http_client::build_rustls_client_config_with_custom_ca().unwrap());
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let stream = TcpStream::connect(gate.addr).await.unwrap();
    assert!(tls.connect(name.clone(), stream).await.is_err(), "a WebSocket would trust it");
    // Control: under the primary's own authority the same connection stands.
    gate.with(|face| face.tls = Some(ca.server(None)));
    let stream = TcpStream::connect(gate.addr).await.unwrap();
    assert!(tls.connect(name, stream).await.is_ok(), "a WebSocket does not reach the primary");
}

/// Whether Codex's pool of clients, which the MCP servers' requests use too, gets an answer from `url`.
async fn pool_reaches(url: &str) -> bool {
    use codex_http_client::{ClientRouteClass, HttpClientFactory, OutboundProxyPolicy, RouteAwareClientPool};
    let pool = RouteAwareClientPool::new(HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault), ClientRouteClass::Other);
    pool.get(url).send().await.is_ok_and(|answer| answer.status().is_success())
}

/// Whether a WebSocket of Codex's would be opened to `name` at `to`.
async fn socket_trusts(name: &str, to: &Standin) -> bool {
    let tls = TlsConnector::from(codex_http_client::build_rustls_client_config_with_custom_ca().unwrap());
    let stream = TcpStream::connect(to.addr).await.unwrap();
    tls.connect(rustls::pki_types::ServerName::try_from(name.to_string()).unwrap(), stream).await.is_ok()
}

/// A session over the VPN holds the node to its pin, before and after the sign-in, and leaves every
/// other server to the authorities this computer trusts.
#[test]
async fn route_aware_pool_preserves_system_trust_for_non_overlay_host() {
    let (home, pin, public) = (home(), Ca::new("node"), Ca::new("a public authority"));
    let (roots, pinned) = (home.join("computer.pem"), home.join("pin.pem"));
    std::fs::write(&roots, public.cert.pem()).unwrap();
    std::fs::write(&pinned, pin.cert.pem()).unwrap();
    set("SSL_CERT_FILE", &roots);
    set("CODEX_CA_CERTIFICATE", &pinned);
    let (node, other) = (Standin::primary("alpha", &pin).await, Standin::primary("other", &public).await);
    let bind = |to: &Standin| {
        ragon_launcher::proxy::bind_overlay(Some(ragon_launcher::proxy::OverlayBinding {
            node_id: "alpha".into(),
            name: OVERLAY.into(),
            addresses: vec![to.addr],
            ca_pem: pin.cert.pem().into_bytes(),
            ca_path: pinned.clone(),
        }));
    };
    let at = |to: &Standin| format!("https://{OVERLAY}:{}", to.addr.port());
    for signed_in in [false, true] {
        bind(&node);
        if signed_in {
            SignIn::account("alpha", &pin).store(&home);
            auth::start(&at(&node), &home, false).await.unwrap();
        }
        assert!(pool_reaches(&at(&node)).await && socket_trusts(OVERLAY, &node).await, "the node, signed in: {signed_in}");
        assert!(pool_reaches(&other.https()).await, "another server, signed in: {signed_in}");
        assert!(socket_trusts("localhost", &other).await, "another server's WebSocket, signed in: {signed_in}");
        // An authority that this computer trusts does not stand in for the node's pin.
        bind(&other);
        other.forget();
        assert!(!pool_reaches(&at(&other)).await && !socket_trusts(OVERLAY, &other).await, "signed in: {signed_in}");
        // The WebSocket check above leaves a connection without a request.
        assert!(other.seen.lock().unwrap().iter().all(|request| request.text.is_empty()), "a request went to another machine under the node's name");
    }
}

/// The address given to Codex is the proven one: who holds the port later without TLS gets nothing.
#[test]
async fn a_loopback_port_that_changes_hands_gets_nothing() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    gate.with(|face| face.plain = true);
    auth::start(&gate.http(), &home, false).await.unwrap();
    let codex = manager(&home).await;
    assert!(send(&codex, &gate.http()).await && gate.got(signed.bearer()));
    let open = |request: &Request| !request.tls && signed.secrets.iter().any(|secret| request.text.contains(secret.as_str()));
    assert!(!gate.seen.lock().unwrap().iter().any(open), "the sign-in went over the port without TLS");
    gate.forget();
    gate.with(|face| face.tls = None);
    let answered = send(&codex, &gate.http()).await;
    let _ = codex.refresh_token_from_authority().await;
    gate.got_nothing_of(&signed.secrets, "the port's next holder");
    assert!(!answered);
}

/// A session keeps to the sign-in it started with.
#[test]
async fn a_running_session_never_takes_the_next_sign_in() {
    let (home, ca, other) = (home(), Ca::new("one"), Ca::new("two"));
    for next in [SignIn::account("beta", &other), SignIn::key("beta", &other)] {
        let signed = SignIn::account("alpha", &ca);
        signed.store(&home);
        let gate = Standin::primary("alpha", &ca).await;
        auth::start(&gate.https(), &home, false).await.unwrap();
        let running = manager(&home).await;
        assert!(send(&running, &gate.https()).await && gate.got(signed.bearer()));
        gate.forget();
        let after = next.store(&home);
        running.reload().await;
        // The running session, and a process it starts in the same environment.
        for codex in [running, manager(&home).await] {
            send(&codex, &gate.https()).await;
            let _ = codex.refresh_token().await;
            for secret in &next.secrets {
                assert!(!gate.got(secret), "the first primary got the sign-in of {}", next.id);
            }
        }
        assert_eq!(files(&home), after, "the running session changed the next sign-in");
    }
}

/// The same user signs in again at the same primary: a running session goes on, with the new tokens.
#[test]
async fn a_running_session_goes_on_after_the_same_user_signs_in_again() {
    let (home, ca) = (home(), Ca::new("one"));
    let mut signed = SignIn::account("alpha", &ca);
    signed.record["generation"] = json!("one");
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    auth::start(&gate.https(), &home, false).await.unwrap();
    let running = manager(&home).await;
    assert!(send(&running, &gate.https()).await && gate.got(signed.bearer()));
    let set = token_set("alpha", "second");
    let text = |name: &str| set[name].as_str().unwrap();
    signed.entry = auth::token_entry(text("id_token"), text("access_token"), text("refresh_token"));
    signed.record["generation"] = json!("two");
    let after = signed.store(&home);
    running.reload().await;
    assert!(send(&running, &gate.https()).await, "the running session was signed out");
    assert!(gate.got(text("access_token")), "the running session kept the old tokens");
    assert_eq!(files(&home), after);
}

/// A renewal that is under way while the sign-in changes leaves no trace in the new state.
#[test]
async fn a_renewal_under_way_leaves_the_next_state_alone() {
    let (home, ca, other) = (home(), Ca::new("one"), Ca::new("two"));
    let signed = SignIn::account("alpha", &ca);
    for next in [Some(SignIn::key("beta", &other)), Some(SignIn::account("beta", &other)), None] {
        signed.store(&home);
        let (gate, hold) = (Standin::primary("alpha", &ca).await, Arc::new(Notify::new()));
        gate.with(|face| (face.renewed, face.hold) = (token_set("alpha", "second"), Some(hold.clone())));
        auth::start(&gate.https(), &home, false).await.unwrap();
        let codex = manager(&home).await;
        let change = async {
            for _ in 0..200 {
                if gate.asked("/oauth/token") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(gate.got("refresh-alpha-first"), "no renewal was under way");
            let after = match &next {
                Some(next) => next.store(&home),
                None => {
                    std::fs::remove_file(home.join("primary.json")).unwrap();
                    std::fs::remove_file(home.join("auth.json")).unwrap();
                    [None, None]
                }
            };
            hold.notify_one();
            after
        };
        let (_, after) = tokio::join!(codex.refresh_token_from_authority(), change);
        assert_eq!(files(&home), after, "the renewal wrote over the next state");
    }
    // Control: with nothing changed the renewal is kept.
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    gate.with(|face| face.renewed = token_set("alpha", "second"));
    auth::start(&gate.https(), &home, false).await.unwrap();
    manager(&home).await.refresh_token_from_authority().await.unwrap();
    assert!(files(&home)[0].as_ref().unwrap().contains("refresh-alpha-second"));
}

/// The save of a renewal that finds no credential any more: somebody signed out in between. A renewal is
/// saved by `store::renew` (patch 0041); a person's sign-in, by `save_auth`, may fill an empty place.
#[test]
async fn a_renewal_does_not_fill_an_empty_place() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    auth::start(&gate.https(), &home, false).await.unwrap();
    let save = |generation: &str| {
        let set = token_set("alpha", generation);
        let entry = auth::token_entry(set["id_token"].as_str().unwrap(), set["access_token"].as_str().unwrap(), set["refresh_token"].as_str().unwrap());
        auth::store::renew(&home, &entry)
    };
    save("second").expect("a renewal of the stored sign-in is kept");
    for gone in ["auth.json", "primary.json"] {
        std::fs::remove_file(home.join(gone)).unwrap();
        assert!(save("third").is_err(), "without {gone} the renewal was stored");
        assert_eq!(files(&home)[0], None);
    }
}

/// `--remote` names a machine; the saved sign-in goes there only when it proves to be the primary.
#[test]
async fn the_executor_gives_its_sign_in_to_a_proven_primary_only() {
    let (home, ca, other) = (home(), Ca::new("one"), Ca::new("two"));
    let id_token = |signed: &SignIn| signed.entry.pointer("/tokens/id_token").and_then(Value::as_str).map(str::to_string);
    let run = async |signed: &SignIn, at: String| {
        let command = clap::Command::new("codex").subcommand(
            clap::Command::new("exec-server").args(["remote", "environment-id"].map(|name| clap::Arg::new(name).long(name))),
        );
        let line = ["ragon", "exec-server", "--remote", &at, "--environment-id", "env"].map(std::ffi::OsString::from).to_vec();
        if ragon_launcher::prepare_args(&command, line).await.is_ok() && codex_http_client::ragon_check_sign_in(&at, id_token(signed).as_deref()).is_ok() {
            // Codex's order: its check, then the credential goes to the address named.
            if let Some(token) = manager(&home).await.auth().await.and_then(|auth| auth.get_token().ok()) {
                let _ = client().post(format!("{at}/register")).bearer_auth(token).send().await;
            }
        }
    };
    for signed in [SignIn::account("alpha", &ca), SignIn::key("alpha", &ca)] {
        let before = signed.store(&home);
        let stranger = Standin::primary("alpha", &other).await;
        stranger.with(|face| face.plain = true);
        for at in [stranger.http(), stranger.https()] {
            run(&signed, at).await;
            stranger.got_nothing_of(&signed.secrets, "a machine the executor was sent to");
        }
        for tls in [ca.server(None), ca.server(Some("mu"))] {
            let member = Standin::machine("mu", "alpha", &ca, tls).await;
            run(&signed, member.https()).await;
            member.got_nothing_of(&signed.secrets, "another machine of the cluster");
        }
        let gate = Standin::primary("alpha", &ca).await;
        run(&signed, gate.https()).await;
        assert!(gate.got(signed.bearer()), "the executor's own primary got nothing");
        assert_eq!(files(&home), before);
    }
}

/// The executor asks the primary for its accounts like every start: where there are none, it goes
/// without the stored sign-in and without the key of its run.
#[test]
async fn the_executor_gives_nothing_to_a_primary_without_accounts() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    let before = signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    let own = "sk-ragon-fixture-env".to_string();
    let run = async |at: String| {
        let command = clap::Command::new("codex").subcommand(
            clap::Command::new("exec-server").args(["remote", "environment-id"].map(|name| clap::Arg::new(name).long(name))),
        );
        let line = ["ragon", "exec-server", "--remote", &at, "--environment-id", "env"].map(std::ffi::OsString::from).to_vec();
        ragon_launcher::prepare_args(&command, line).await.unwrap();
        // What Codex would send: the key of the environment, else the stored sign-in.
        let token = match std::env::var("CODEX_API_KEY") {
            Ok(key) => Some(key),
            Err(_) => manager(&home).await.auth().await.and_then(|auth| auth.get_token().ok()),
        };
        if let Some(token) = token {
            let _ = client().post(format!("{at}/register")).bearer_auth(token).send().await;
        }
    };
    for accounts in [false, true] {
        gate.with(|face| face.info["accounts"] = json!(accounts));
        for key in [None, Some(&own)] {
            // SAFETY: the test's own process; its runtime has one thread.
            unsafe {
                std::env::remove_var("RAGON_API_KEY");
                std::env::remove_var("CODEX_API_KEY");
            }
            if let Some(key) = key {
                set("RAGON_API_KEY", key);
            }
            gate.forget();
            run(gate.https()).await;
            assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
            if accounts {
                assert!(gate.got(key.map_or(signed.bearer(), String::as_str)), "with accounts it gets the sign-in");
            } else {
                gate.got_nothing_of(&[signed.secrets.clone(), vec![own.clone()]].concat(), "a primary without accounts");
            }
            assert_eq!(files(&home), before);
        }
    }
}

/// A key for another service stays here, whatever the machine says about its accounts.
#[test]
async fn a_key_of_another_service_is_never_sent() {
    let (home, ca, vendor) = (home(), Ca::new("one"), "sk-fixture-vendor");
    set("OPENAI_API_KEY", vendor);
    set("DREAMFERENCE_DIGEST_INSIDE", "1");
    set("DREAMFERENCE_DIGEST_MODEL", "1");
    let gate = Standin::primary("alpha", &ca).await;
    gate.with(|face| face.plain = true);
    for at in [gate.http(), gate.https()] {
        session(&home, &at).await;
        assert!(gate.asked("/ragon/v1/info"), "the machine was never asked");
        gate.got_nothing_of(&[vendor.into()], "a machine nobody confirmed");
    }
    // Signed in, the stored sign-in goes there and the other key does not hide it.
    let signed = SignIn::account("alpha", &ca);
    signed.store(&home);
    assert!(session(&home, &gate.https()).await && gate.got(signed.bearer()));
    assert!(!gate.got(vendor), "the primary got the key of another service");
    // The digest's model step asks the same primary.
    gate.forget();
    ragon_launcher::digest::configure(&home, &gate.https(), "model");
    let step = ragon_digest::model::selector().expect("the digest's model step is on");
    let _ = step.ask("which lines").await;
    assert!(gate.asked("/v1/chat/completions"), "the model step asked nothing");
    assert!(!gate.got(vendor), "the model step sent the key of another service");
}

/// Codex would take these two before the stored sign-in. A start hands on neither.
#[test]
async fn an_inherited_codex_credential_is_never_sent() {
    let (home, ca) = (home(), Ca::new("one"));
    let signed = SignIn::account("alpha", &ca);
    let before = signed.store(&home);
    let foreign = token_set("beta", "inherited")["access_token"].as_str().unwrap().to_string();
    for (name, value) in [("CODEX_API_KEY", "sk-fixture-inherited"), ("CODEX_ACCESS_TOKEN", foreign.as_str())] {
        let gate = Standin::primary("alpha", &ca).await;
        set(name, value);
        let answered = session(&home, &gate.https()).await;
        assert!(!gate.got(value), "{name} was sent");
        assert!(answered && gate.got(signed.bearer()), "{name} hid the stored sign-in");
        unset(name);
    }
    assert_eq!(files(&home), before);
}

/// A sign-out ends the sign-in its session started with, and no later one.
#[test]
async fn a_sign_out_leaves_the_next_sign_in_alone() {
    let (home, ca, other) = (home(), Ca::new("one"), Ca::new("two"));
    let signed = SignIn::account("alpha", &ca);
    for next in [SignIn::account("beta", &other), SignIn::key("beta", &other)] {
        let gate = Standin::primary("alpha", &ca).await;
        for revoke in [false, true] {
            signed.store(&home);
            auth::start(&gate.https(), &home, false).await.unwrap();
            let codex = manager(&home).await;
            assert!(send(&codex, &gate.https()).await);
            let after = next.store(&home);
            let _ = if revoke { codex.logout_with_revoke().await } else { codex.logout().await };
            let _ = codex_login::logout(&home, FILE, AuthKeyringBackendKind::Direct);
            assert_eq!(files(&home), after, "the sign-out removed the sign-in of {}", next.id);
            for secret in &next.secrets {
                assert!(!gate.got(secret), "the first primary got the sign-in of {}", next.id);
            }
        }
    }
    // Control: with nothing changed the sign-out ends it.
    signed.store(&home);
    let gate = Standin::primary("alpha", &ca).await;
    auth::start(&gate.https(), &home, false).await.unwrap();
    manager(&home).await.logout().await.unwrap();
    assert_eq!(files(&home), [None, None]);
}
