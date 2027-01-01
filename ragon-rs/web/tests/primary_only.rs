//! Only the primary serves the web UI (owner 2026-12-20; src/primary_only.rs). Real throwaway nodes:
//! each is this test binary re-run as `ragon web <command>` in a home of its own, on a loopback
//! port, with its own `node-advertise.json`. A primary and a single node serve the page; a secondary
//! sends every request to the primary's page and serves nothing else but the automations API the
//! primary dispatches work through; `ragon web open` on the secondary names the primary's page.
//! A secondary that holds its cluster's certificate accepts only its primary (FRONTDOOR R36, R59).
//!
//! The one stand-in is the network browse: a child is told what the browse would answer for each
//! node id (the `ragon` binary's real finder and its id matching are tested in ragon-rs/src/web.rs),
//! so nothing is advertised on or looked up from the machine's network. A child is also told which
//! node service is installed (none, unless its test names one), and gets nothing of the caller's
//! environment that a node reads, so the machine's own node and settings decide nothing here.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use ragon_remote_node::cluster_certificate::{self, NODE_FILE, TRUST_FILE};
use ragon_remote_node::primary_only::Places;
use ragon_web_server::auth;
use ragon_web_server::cli;
use ragon_web_server::primary_only::{self, PrimaryPage};
use ragon_web_server::server::{self, Config, Server};
use tower::ServiceExt;

const CHILD_HOME: &str = "RAGON_WEB_PRIMARY_TEST_HOME";
const CHILD_ARGS: &str = "RAGON_WEB_PRIMARY_TEST_ARGS";
const CHILD_PAGES: &str = "RAGON_WEB_PRIMARY_TEST_PAGES";
const CHILD_RAGON: &str = "RAGON_WEB_PRIMARY_TEST_RAGON";
/// The state folder of the node service that is installed on the child's machine; none when unset.
const CHILD_INSTALLED: &str = "RAGON_WEB_PRIMARY_TEST_INSTALLED";
/// Set for [`outer_environment_child`] alone.
const OUTER: &str = "RAGON_WEB_PRIMARY_TEST_OUTER";
const RAGON_ARGS: &str = "RAGON_WEB_PRIMARY_TEST_RAGON_ARGS";
const PRIMARY_ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
const SERVE_ATTEMPTS: usize = 8;

fn pick_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn port_was_taken(log: &str, port: u16) -> bool {
    let message = format!("port {port} is already in use.");
    // The test harness of the child writes "test node_child ... " in front, on the same line.
    log.lines().any(|line| line.contains(&message))
}

#[test]
fn an_occupied_port_message_only_retries_the_requested_port() {
    let port = 3100;
    let message = ragon_supervisor::firewall::listener_error(port, io::ErrorKind::AddrInUse.into());
    let log = format!("test node_child ... {message}\n");
    assert!(port_was_taken(&log, port), "{log}");
    assert!(!port_was_taken(&log, port + 1), "{log}");
    assert!(!port_was_taken(&format!("cannot listen on port {port}: invalid input"), port));
}

/// A node: `ragon web <CHILD_ARGS>` in CHILD_HOME. Does nothing unless the variables are set.
#[test]
fn node_child() {
    let (Some(home), Ok(args)) = (std::env::var_os(CHILD_HOME), std::env::var(CHILD_ARGS)) else {
        return;
    };
    // What a browse would answer here: `<node id>=<web url>`, comma-separated.
    let pages: Vec<(String, String)> = std::env::var(CHILD_PAGES)
        .unwrap_or_default()
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .map(|(id, url)| (id.to_string(), url.to_string()))
        .collect();
    primary_only::set_finder(Arc::new(move |id: &str| {
        pages.iter().find(|(node, _)| node == id).map(|(_, url)| PrimaryPage { url: url.clone() })
    }));
    let installed = std::env::var_os(CHILD_INSTALLED).map(|state| Places::only(Path::new(&state)));
    primary_only::set_installed(Arc::new(move || Ok(installed.clone())));
    let home = PathBuf::from(home);
    let environment = cli::Environment {
        codex_home: home.join(".ragon"),
        home: home.clone(),
        ragon: std::env::var_os(CHILD_RAGON).map_or_else(|| home.join("no-ragon"), PathBuf::from),
        child_env: Vec::new(),
    };
    let args: Vec<String> = args.split(' ').map(str::to_string).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let code = runtime.block_on(cli::run_cli(&args, environment));
    std::process::exit(code);
}

/// `ragon <RAGON_ARGS>`, of which only `server` is here. Does nothing unless the variable is set.
#[test]
fn ragon_child() {
    let Ok(args) = std::env::var(RAGON_ARGS) else { return };
    let args: Vec<String> = if args.contains('\n') { args.lines().map(str::to_string).collect() } else { args.split(' ').map(str::to_string).collect() };
    assert_eq!(args[0], "server");
    std::process::exit(ragon_supervisor::cli::run(&args[1..]));
}

/// The `ragon.exe` of [`ragon_in`], with the test program, the data folder and the variable written in.
const WINDOWS_RAGON: &str = r#"
fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words.first().is_some_and(|word| word == "--probe") {
        return;
    }
    let status = std::process::Command::new(TEST)
        .args(["ragon_child", "--exact", "--nocapture", "--test-threads", "1"])
        .env("ProgramData", COMMON)
        .env(ARGS, words.join("\n"))
        .status()
        .unwrap();
    std::process::exit(status.code().unwrap_or(1));
}
"#;

/// A `ragon` program that runs [`ragon_child`] on a machine whose data of all users is in `common`.
/// On Windows it is a real program, as installed: the start of a sidecar refuses a script.
fn ragon_in(dir: &Path, common: &Path) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    std::fs::create_dir_all(dir).unwrap();
    let program = if cfg!(windows) {
        let written = [("TEST", exe.display().to_string()), ("COMMON", common.display().to_string()), ("ARGS", RAGON_ARGS.to_string())];
        let constants: String = written.iter().map(|(name, value)| format!("const {name}: &str = {value:?};\n")).collect();
        let (source, program) = (dir.join("ragon.rs"), dir.join("ragon.exe"));
        std::fs::write(&source, constants + WINDOWS_RAGON).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let built = Command::new(rustc).args(["--edition", "2024", "-o"]).arg(&program).arg(&source).output().unwrap();
        assert!(built.status.success(), "{built:?}");
        program
    } else {
        let (exe, common) = (exe.display(), common.display());
        let child = format!("\"{exe}\" ragon_child --exact --nocapture --test-threads 1");
        let program = dir.join("ragon");
        std::fs::write(&program, format!("#!/bin/sh\n[ \"$1\" = --probe ] && exit 0\nexport XDG_STATE_HOME='{common}' {RAGON_ARGS}=\"$*\"\nexec {child}\n")).unwrap();
        program
    };
    #[cfg(unix)]
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // A program just written cannot start while a child of another test still holds it open.
    let started = Instant::now();
    while let Err(error) = Command::new(&program).arg("--probe").status() {
        assert!(started.elapsed() < Duration::from_secs(10), "{error}");
        std::thread::sleep(Duration::from_millis(20));
    }
    program
}

struct Node {
    home: PathBuf,
    log: PathBuf,
    child: Option<Child>,
    port: u16,
    /// The folder of the supervisor that starts this server, if one does.
    node_dir: Option<PathBuf>,
    /// The state folder of the node service that is installed on its machine, if one is.
    installed: Option<PathBuf>,
    /// What a supervisor gives this server besides that.
    given: Vec<(String, String)>,
}

impl Drop for Node {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Node {
    /// A home of its own under `dir`, with `advertise` as its node-advertise.json (none when `None`).
    fn new(dir: &Path, name: &str, advertise: Option<&str>) -> Node {
        let home = dir.join(name);
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        if let Some(text) = advertise {
            std::fs::write(home.join(".config/dreamference/node-advertise.json"), text).unwrap();
        }
        Node { log: dir.join(format!("{name}.log")), home, child: None, port: pick_port(), node_dir: None, installed: None, given: Vec::new() }
    }

    /// The node sees this test's own home, and of the caller's environment only what a program needs
    /// to start: no setting of the person who runs the tests (tracker #3996).
    fn command(&self, args: &str, pages: &str) -> Command {
        const KEPT: [&str; 13] = [
            "PATH", "SystemRoot", "SystemDrive", "windir", "COMSPEC", "PATHEXT", "TEMP", "TMP", "TMPDIR",
            "LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH", "LLVM_PROFILE_FILE",
        ];
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["node_child", "--exact", "--nocapture", "--test-threads", "1"])
            .env_clear()
            .envs(KEPT.iter().filter_map(|name| Some((name, std::env::var_os(name)?))))
            .env(CHILD_HOME, &self.home)
            .env(CHILD_ARGS, args)
            .env(CHILD_PAGES, pages)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("ProgramData", self.home.join("ProgramData"))
            .env("APPDATA", self.home.join("AppData/Roaming"))
            .env("LOCALAPPDATA", self.home.join("AppData/Local"))
            .envs(self.given.iter().cloned())
            .stdin(Stdio::null());
        if let Some(dir) = &self.node_dir {
            command.env("RAGON_NODE_DIR", dir);
        }
        if let Some(state) = &self.installed {
            command.env(CHILD_INSTALLED, state);
        }
        command
    }

    /// Starts `ragon web serve` and waits until it is ready, retrying if another process took the port.
    fn serve(&mut self, pages: &str) {
        for attempt in 1..=SERVE_ATTEMPTS {
            self.spawn(pages);
            let Err(status) = self.wait_serving() else {
                return;
            };
            self.child = None; // try_wait already reaped the child.
            let log = self.output();
            if attempt == SERVE_ATTEMPTS || !port_was_taken(&log, self.port) {
                panic!("serving: the node ended at start ({status}) on attempt {attempt}\n{log}");
            }
            self.port = pick_port();
        }
    }

    fn spawn(&mut self, pages: &str) {
        let log = std::fs::File::create(&self.log).unwrap();
        let child = self
            .command(&format!("serve --port {}", self.port), pages)
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        self.child = Some(child);
    }

    /// `ragon web <args>` to the end: exit code, standard output, standard error.
    fn run(&self, args: &str, pages: &str) -> (i32, String, String) {
        let output = self.command(args, pages).output().unwrap();
        (output.status.code().unwrap_or(-1), String::from_utf8_lossy(&output.stdout).into(), String::from_utf8_lossy(&output.stderr).into())
    }

    fn output(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Waits for the page server's start line or, on a secondary, its one line; both write the
    /// server record (the gate's HTTPS restart reads it). A listening socket alone can belong to
    /// the process that took the port.
    fn wait_serving(&mut self) -> Result<(), ExitStatus> {
        let started = Instant::now();
        let record = auth::state_dir(&self.home.join(".ragon")).join("server.json");
        loop {
            if let Some(status) = self.child.as_mut().unwrap().try_wait().unwrap() {
                return Err(status);
            }
            let said = self.output();
            if record.exists()
                && (said.contains("Ragon web server on")
                    || said.contains("This node is not the primary")
                    || said.contains("is not paired"))
                && TcpStream::connect(("127.0.0.1", self.port)).is_ok()
            {
                return Ok(());
            }
            assert!(started.elapsed() < Duration::from_secs(60), "serving: not ready after 60 s\n{said}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// A local server shows the sign-in form on the default accounts-enabled platforms.
fn assert_local_page(node: &Node, page: &Answer) {
    let (status, body) = if cfg!(target_os = "macos") {
        (403, "this Mac keeps no accounts")
    } else {
        (401, "<html")
    };
    assert_eq!(page.status, status, "{}\n{}", page.body, node.output());
    assert!(page.body.contains(body), "{}", page.body);
}

/// Local open follows the same accounts policy as the page.
fn assert_local_open(node: &Node, pages: &str, accounts_configured: bool) {
    let (code, out, err) = node.run("open --print-url", pages);
    if cfg!(target_os = "macos") && !accounts_configured {
        assert_eq!(code, 1, "{out}{err}");
        assert!(err.contains("this Mac keeps no accounts"), "{out}{err}");
        assert!(
            !out.split_whitespace().any(|word| word.starts_with("http://") || word.starts_with("https://")),
            "{out}{err}"
        );
    } else {
        assert!(code == 0 && out.contains(&format!("{}:{}", Ipv4Addr::LOCALHOST, node.port)), "{out}{err}");
    }
}

/// What pairing leaves on a node: the primary it follows and the cluster's certificate.
fn pair(home: &Path) {
    let settings = home.join(".config/dreamference");
    let folder = cluster_certificate::directory(home);
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(settings.join("node-advertise.json"), format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)).unwrap();
    std::fs::write(folder.join(TRUST_FILE), "x").unwrap();
    std::fs::write(folder.join(NODE_FILE), "x").unwrap();
}

/// One plain HTTP/1.1 request on loopback, as a browser sends it.
fn request(port: u16, method: &str, path: &str) -> Answer {
    request_with(port, method, path, "")
}

/// [`request`] with more header lines, each ended by CRLF.
fn request_with(port: u16, method: &str, path: &str, more: &str) -> Answer {
    request_ending(port, method, path, &format!("{more}Content-Length: 0\r\n\r\n"))
}

/// [`request`] whose last header lines, the empty line and the body are `end`.
fn request_ending(port: u16, method: &str, path: &str, end: &str) -> Answer {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    // In one piece: a server that answers without the body then leaves none of it unread, which would reset the connection.
    stream.write_all(format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{end}").as_bytes()).unwrap();
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let mut lines = head.lines();
    let status = lines.next().and_then(|line| line.split(' ').nth(1)).and_then(|code| code.parse().ok()).unwrap_or(0);
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    Answer { status, headers, body: body.to_string() }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ragon-web-primary-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn https_status(port: u16, ca: &Path) -> u16 {
    use rustls::pki_types::{CertificateDer, pem::PemObject};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from_pem_file(ca).unwrap()).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions().unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let socket = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await.unwrap();
            let mut socket = tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect("localhost".try_into().unwrap(), socket).await.unwrap();
            socket.write_all(format!("GET / HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut status = [0; 12];
            socket.read_exact(&mut status).await.unwrap();
            std::str::from_utf8(&status[9..]).unwrap().parse().unwrap()
        }).await.expect("the primary serves the HTTPS request promptly")
    })
}

#[test]
fn only_the_primary_serves_the_web_ui_and_the_other_node_sends_browsers_there() {
    let dir = scratch("two");
    let mut primary = Node::new(&dir, "primary", Some(r#"{"advertise": true, "auth": "primary"}"#));
    let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
    let tls_dir = primary.home.join(ragon_web_server::tls::TLS_DIR);
    ragon_web_server::node_tls::ensure(&tls_dir, "primary", &["localhost".to_string()]).unwrap();
    primary.serve("");
    let primary_url = format!("https://localhost:{}", primary.port);
    let pages = format!("{PRIMARY_ID}={primary_url}");
    secondary.serve(&pages);

    // The primary handles its own page and API.
    let page = request(primary.port, "GET", "/");
    assert_local_page(&primary, &page);
    assert_eq!(request(primary.port, "GET", "/healthz").status, 401, "the primary's API asks for a credential");

    // The secondary says once where the web UI is.
    let said = secondary.output();
    assert!(said.contains("This node is not the primary") && said.contains("node-7c1e0c7a") && said.contains(&format!("{primary_url}/")), "{said}");
    assert!(!said.contains("Ragon web server on"), "the secondary started no page server\n{said}");

    // A browser request to the secondary is sent on to the same path on the primary.
    let sent = request(secondary.port, "GET", "/?code=12345678");
    assert_eq!(sent.status, 307, "{}", sent.body);
    assert_eq!(sent.header("location"), Some(format!("{primary_url}/").as_str()), "the query (a one-time code) is not passed on");
    let port: u16 = sent.header("location").unwrap().rsplit(':').next().unwrap().split('/').next().unwrap().parse().unwrap();
    assert_eq!(https_status(port, &tls_dir.join(ragon_web_server::node_tls::CA_CERT)), page.status, "the redirect lands on the primary's TLS listener");

    // It serves nothing else: no page, no API, no static file, no cookie, whatever is asked.
    for (method, path) in [("GET", "/"), ("GET", "/healthz"), ("GET", "/api/airgapped"), ("GET", "/bridge.js"), ("GET", "/ragon-app-icon.png"), ("POST", "/api/threads"), ("GET", "/pair.js")] {
        let answer = request(secondary.port, method, path);
        assert_eq!(answer.status, 307, "{method} {path}: {}", answer.body);
        assert_eq!(answer.header("location"), Some(format!("{primary_url}{path}").as_str()), "{method} {path}");
        assert!(answer.header("set-cookie").is_none(), "{method} {path}");
        assert_eq!(answer.header("content-type"), Some("text/plain; charset=utf-8"), "{method} {path}");
        assert!(!answer.body.contains('<'), "{method} {path}: {}", answer.body);
    }
    // The one API kept: the automations routes the primary dispatches work to this node through.
    // They reach the server's own router, which asks for the member credential as before.
    for path in ["/api/automations", "/api/automations/index"] {
        let answer = request(secondary.port, "GET", path);
        assert_eq!(answer.status, 401, "{path} reaches the automations API, which wants a credential: {}", answer.body);
        assert!(answer.header("location").is_none(), "{path}");
    }
    // A Host of the asker's choosing never becomes the target.
    let mut stream = TcpStream::connect(("127.0.0.1", secondary.port)).unwrap();
    write!(stream, "GET / HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n").unwrap();
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    assert!(raw.contains(&format!("location: {primary_url}/")) && !raw.contains("evil.example"), "{raw}");

    // `ragon web open` on the secondary names the primary's page; so do `pair` and `status`.
    let (code, out, err) = secondary.run("open --print-url", &pages);
    // The child is a test binary: libtest's own words come first, the printed URL last.
    assert_eq!((code, out.split_whitespace().last()), (0, Some(format!("{primary_url}/").as_str())), "{out}{err}");
    let (code, out, err) = secondary.run("pair", &pages);
    assert!(code == 0 && out.contains(&format!("{primary_url}/")) && !out.contains("/pair"), "{out}{err}");
    let (code, out, _) = secondary.run("status", &pages);
    assert!(code == 0 && out.contains("node-7c1e0c7a"), "{out}");
    // The primary issues its own one-time link when accounts are available.
    assert_local_open(&primary, &pages, false);
    drop((primary, secondary));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An invite's or a reset's page takes a secret and a password: its hand-off to the primary goes to
/// HTTPS or to this machine, never over the network in the clear (tracker #3912).
#[test]
fn a_secondary_hands_an_invite_page_on_over_https_only() {
    for (tag, url, sent) in [
        ("plain", "http://192.0.2.7:3100", false),
        ("https", "https://primary.local:3100", true),
        ("own", "http://127.0.0.1:3100", true),
    ] {
        let dir = scratch(&format!("invite-{tag}"));
        let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
        secondary.serve(&format!("{PRIMARY_ID}={url}"));
        let answer = request(secondary.port, "GET", "/invite");
        let to = format!("{url}/invite");
        assert_eq!((answer.status, answer.header("location")), if sent { (307, Some(to.as_str())) } else { (403, None) }, "{url}: {}", answer.body);
        assert!(sent || answer.body.contains("new link"), "{url}: {}", answer.body);
        // The token of a link of before the fragment is never handed on, so the primary's page could
        // only ask for a code that a reset does not have (#3677).
        let old = request(secondary.port, "GET", "/invite?token=one-time");
        assert_eq!((old.status, old.header("location")), (403, None), "{url}: {}", old.body);
        assert!(old.body.contains("new link") && !old.body.contains("one-time"), "{url}: {}", old.body);
        assert_eq!(request(secondary.port, "GET", "/signin").status, 307, "{url}: the other pages are handed on as before");
        drop(secondary);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Tracker #3912: a redirect keeps the method and the body, so a secondary sends the secret and the new
/// password nowhere, whether it knows its primary, serves its clients or not, or gets it from a proxy.
#[test]
fn a_secondary_takes_no_invite_secret_and_sends_it_nowhere() {
    let known = |url: &str| format!("{PRIMARY_ID}={url}");
    for (tag, pages) in [("i-https", known("https://primary.local:3100")), ("i-plain", known("http://192.0.2.7:3100")), ("i-own", known("http://127.0.0.1:3100")), ("i-lost", String::new())] {
        for closed in [false, true] {
            let dir = scratch(&format!("{tag}-{closed}"));
            let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
            if closed {
                pair(&secondary.home);
            }
            secondary.serve(&pages);
            for path in ["/api/auth/invite/open", "/api/auth/invite/redeem"] {
                for more in ["", "Accept: text/html\r\n", "X-Forwarded-For: 192.0.2.9\r\nX-Forwarded-Proto: https\r\n", "X-Forwarded-For: 192.0.2.9\r\nX-Forwarded-Proto: http\r\n", "X-Forwarded-For: 192.0.2.9\r\n"] {
                    for method in ["POST", "GET"] {
                        let answer = request_with(secondary.port, method, path, more);
                        assert_eq!((answer.status, answer.header("location")), (403, None), "{tag} {closed} {method} {path} {more:?}: {}", answer.body);
                        assert!(answer.body.contains("new link"), "{tag} {closed} {path}: {}", answer.body);
                    }
                }
            }
            drop(secondary);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Tracker #4306: a redirect keeps the method and the body, so a secondary that still serves its clients
/// takes no sign-in and sends it nowhere, whatever it knows of its primary. Anything else that is more than
/// a read is handed on to HTTPS or to this machine only.
#[test]
fn a_secondary_sends_no_sign_in_on_and_nothing_with_a_body_in_the_clear() {
    let known = |url: &str| format!("{PRIMARY_ID}={url}");
    for (tag, url, private) in [
        ("s-plain", "http://192.0.2.7:3100", false),
        ("s-https", "https://primary.local:3100", true),
        ("s-own", "http://127.0.0.1:3100", true),
        ("s-lost", "", false),
    ] {
        let dir = scratch(tag);
        let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
        secondary.serve(&if url.is_empty() { String::new() } else { known(url) });
        let refused = |method: &str, path: &str, more: &str| {
            let answer = request_with(secondary.port, method, path, more);
            assert_eq!((answer.status, answer.header("location")), (403, None), "{tag} {method} {path} {more:?}: {}", answer.body);
            let error = serde_json::from_str::<serde_json::Value>(&answer.body).unwrap()["error"].clone();
            assert_eq!(error["code"], "primary_only", "{tag} {method} {path}");
            let name = if url.is_empty() { "node-7c1e0c7a" } else { url };
            assert!(error["message"].as_str().unwrap().contains(name), "{tag} {method} {path} names the primary: {}", answer.body);
        };
        for (method, path) in [
            ("POST", "/api/auth/login"),
            ("POST", "/api/auth/refresh"),
            ("POST", "/api/auth/session"),
            ("DELETE", "/api/auth/session"),
            ("POST", "/api/auth/device"),
            ("POST", "/api/auth/authorize"),
            ("POST", "/auth/enterprise/start"),
            ("POST", "/auth/enterprise/session"),
            ("POST", "/auth/enterprise/first"),
            ("POST", "/auth/enterprise/home/session"),
            ("POST", "/oauth/token"),
            ("POST", "/oauth/revoke"),
            ("POST", "/login"),
            ("POST", "/signin"),
            ("POST", "/api/sync/pair"),
        ] {
            for more in ["", "Accept: text/html\r\n", "X-Forwarded-For: 192.0.2.9\r\nX-Forwarded-Proto: https\r\n"] {
                refused(method, path, more);
            }
        }
        // The rest, an address that only looks like none of the above included.
        for (method, path) in [("POST", "/api/threads"), ("PUT", "/ragon/v1/users/me"), ("POST", "/api/emergency/promote"), ("POST", "/api/%61uth/login"), ("DELETE", "/api/x")] {
            if private {
                let answer = request(secondary.port, method, path);
                assert_eq!((answer.status, answer.header("location")), (307, Some(format!("{url}{path}").as_str())), "{tag} {method} {path}: {}", answer.body);
            } else if !url.is_empty() {
                refused(method, path, "");
            } else {
                let answer = request(secondary.port, method, path);
                assert_eq!((answer.status, answer.header("location")), (503, None), "{tag} {method} {path}: {}", answer.body);
            }
        }
        // The pages where a person signs in are the primary's, as before.
        for path in ["/", "/login", "/signin", "/device", "/oauth/authorize"] {
            let answer = request(secondary.port, "GET", path);
            let to = format!("{url}{path}");
            assert_eq!((answer.status, answer.header("location")), if url.is_empty() { (503, None) } else { (307, Some(to.as_str())) }, "{tag} {path}: {}", answer.body);
        }
        drop(secondary);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Tracker #4306: a sign-in can be a read too. The one-time code of a phone bridge or of the app, and what a
/// provider sends the browser back with, are in the query of a GET. A secondary takes none of them and sends
/// the browser nowhere with them, whatever it knows of its primary; the bare pages are handed on as before.
#[test]
fn a_secondary_sends_no_sign_in_on_that_is_a_read() {
    for (tag, url) in [("r-plain", "http://192.0.2.7:3100"), ("r-https", "https://primary.local:3100"), ("r-own", "http://127.0.0.1:3100"), ("r-lost", "")] {
        for closed in [false, true] {
            let dir = scratch(&format!("{tag}-{closed}"));
            let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
            if closed {
                pair(&secondary.home);
            }
            secondary.serve(&if url.is_empty() { String::new() } else { format!("{PRIMARY_ID}={url}") });
            let app = format!("{}: 1\r\n", auth::APP_HEADER);
            for (path, own) in [
                ("/login?code=one-time&bridge=1", ""),
                ("/login?code=one-time&bridge=1&profile=answers", ""),
                ("/login?%63ode=one-time&bridge=1", ""),
                ("/login?code=one-time", app.as_str()),
                ("/login?code=one-time", ""),
                ("/auth/enterprise/callback?state=s1&code=one-time", "Cookie: ragon_enterprise=handle-1\r\n"),
                ("/auth/enterprise/callback?state=s1&error=one-time", ""),
                ("/auth/enterprise/callback", ""),
                ("/forge/user/oauth2/ragon/callback?state=s1&code=one-time", ""),
            ] {
                for accept in ["", "Accept: text/html\r\n"] {
                    for method in ["GET", "HEAD"] {
                        let answer = request_with(secondary.port, method, path, &format!("{own}{accept}"));
                        let at = format!("{tag} closed={closed} {method} {path} {accept:?}");
                        assert_eq!((answer.status, answer.header("location"), answer.header("set-cookie")), (403, None, None), "{at}: {}", answer.body);
                        assert!(!answer.body.contains("one-time"), "{at}: {}", answer.body);
                        if method == "GET" {
                            let error = serde_json::from_str::<serde_json::Value>(&answer.body).unwrap()["error"].clone();
                            assert_eq!(error["code"], "primary_only", "{at}");
                            let name = if url.is_empty() { "node-7c1e0c7a" } else { url };
                            assert!(error["message"].as_str().unwrap().contains(name), "{at} names the primary: {}", answer.body);
                        }
                    }
                }
            }
            for path in ["/login", "/login?", "/signin", "/auth/enterprise/test", "/forge/user/login", "/forge/user/oauth2/ragon"] {
                let answer = request_with(secondary.port, "GET", path, "Accept: text/html\r\n");
                let to = format!("{url}{}", path.trim_end_matches('?'));
                assert_eq!((answer.status, answer.header("location")), if url.is_empty() { (503, None) } else { (307, Some(to.as_str())) }, "{tag} closed={closed} {path}: {}", answer.body);
            }
            drop(secondary);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// Tracker #4306: a GET or a HEAD can have a body too, and a redirect keeps it. In the clear a secondary hands
/// on only a request that is known to have none; with one, a page where a person signs in is a sign-in.
#[test]
fn a_secondary_hands_no_read_with_a_body_on_in_the_clear() {
    // The end of a request, and whether it is known there that nothing follows.
    const ENDS: [(&str, bool); 6] = [
        ("\r\n", true),
        ("Content-Length: 0\r\n\r\n", true),
        ("Content-Length: 13\r\n\r\ncode=one-time", false),
        ("Transfer-Encoding: chunked\r\n\r\nd\r\ncode=one-time\r\n0\r\n\r\n", false),
        ("Transfer-Encoding: chunked\r\n\r\n0\r\n\r\n", false),
        // Announced, and not sent yet.
        ("Content-Length: 13\r\nExpect: 100-continue\r\n\r\n", false),
    ];
    for (tag, url, private) in [
        ("b-plain", "http://192.0.2.7:3100", false),
        ("b-https", "https://primary.local:3100", true),
        ("b-own", "http://127.0.0.1:3100", true),
        ("b-lost", "", false),
    ] {
        for closed in [false, true] {
            let dir = scratch(&format!("{tag}-{closed}"));
            let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
            if closed {
                pair(&secondary.home);
            }
            secondary.serve(&if url.is_empty() { String::new() } else { format!("{PRIMARY_ID}={url}") });
            for (path, signs_in) in [("/", false), ("/threads/1", false), ("/login", true), ("/signin", true), ("/device", true), ("/pair", true), ("/oauth/authorize", true)] {
                for (end, empty) in ENDS {
                    for method in ["GET", "HEAD"] {
                        let answer = request_ending(secondary.port, method, path, &format!("Accept: text/html\r\n{end}"));
                        let to = format!("{url}{path}");
                        let expected = if !empty && signs_in {
                            (403, None)
                        } else if url.is_empty() {
                            (503, None)
                        } else if empty || private {
                            (307, Some(to.as_str()))
                        } else {
                            (403, None)
                        };
                        let at = format!("{tag} closed={closed} {method} {path} {end:?}");
                        assert_eq!((answer.status, answer.header("location")), expected, "{at}: {}", answer.body);
                        assert!(!answer.body.contains("one-time"), "{at}: {}", answer.body);
                        if expected.0 == 403 && method == "GET" {
                            assert!(answer.body.contains(r#""code":"primary_only""#), "{at}: {}", answer.body);
                        }
                    }
                }
            }
            drop(secondary);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[test]
fn a_secondary_whose_primary_cannot_be_found_says_so_in_one_plain_line() {
    let dir = scratch("lost");
    let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"primary": "{PRIMARY_ID}"}}"#)));
    secondary.serve("");
    assert!(secondary.output().contains("cannot be found"), "{}", secondary.output());
    let answer = request(secondary.port, "GET", "/");
    assert_eq!(answer.status, 503, "{}", answer.body);
    assert!(answer.header("location").is_none());
    assert_eq!(answer.body.trim().lines().count(), 1, "{}", answer.body);
    assert!(answer.body.contains("node-7c1e0c7a") && answer.body.contains("cannot be found"), "{}", answer.body);
    let (code, _, err) = secondary.run("open --print-url", "");
    assert!(code == 1 && err.contains("cannot be found"), "{err}");
    drop(secondary);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_single_node_retries_when_its_port_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let mut node = Node::new(dir.path(), "single", None);
    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = occupied.local_addr().unwrap().port();
    node.port = taken_port;

    node.serve("");

    assert_ne!(node.port, taken_port);
    assert_local_page(&node, &request(node.port, "GET", "/"));
    drop(occupied);
}

#[test]
fn a_single_node_serves_its_own_page_as_before() {
    let dir = scratch("single");
    // No settings file at all, and a lone advertised node: both are single.
    for (name, advertise) in [("bare", None), ("advertised", Some(r#"{"advertise": true}"#))] {
        let mut single = Node::new(&dir, name, advertise);
        single.serve(&format!("{PRIMARY_ID}=http://127.0.0.1:9"));
        assert!(single.output().contains("Ragon web server on"), "{}", single.output());
        assert_local_page(&single, &request(single.port, "GET", "/"));
        assert_eq!(request(single.port, "GET", "/healthz").status, 401, "{name}");
        assert_local_open(&single, "", false);
    }
    if cfg!(target_os = "macos") {
        let accounts = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut single = Node::new(&dir, "named-accounts", None);
        single.given.push(("RAGON_ACCOUNTS_URL".into(), format!("http://{}", accounts.local_addr().unwrap())));
        single.serve("");
        let page = request(single.port, "GET", "/");
        assert_eq!(page.status, 401, "{}", page.body);
        assert!(page.body.contains("<html"), "{}", page.body);
        assert_local_open(&single, "", true);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unpaired_node_serves_nothing_and_says_how_to_pair_until_it_is_paired() {
    let dir = scratch("unpaired");
    let pages = format!("{PRIMARY_ID}=http://192.0.2.7:3100");
    let mut node = Node::new(&dir, "node", Some(r#"{"advertise": true, "unpaired": true}"#));
    node.serve(&pages);
    assert!(!node.output().contains("Ragon web server on"), "{}", node.output());
    for (method, path) in [("GET", "/"), ("GET", "/healthz"), ("POST", "/api/threads"), ("GET", "/bridge.js"), ("GET", "/api/automations"), ("POST", "/pair")] {
        let answer = request(node.port, method, path);
        assert_eq!(answer.status, 503, "{method} {path}: {}", answer.body);
        assert_eq!(answer.body.trim().lines().count(), 1, "{}", answer.body);
        // With no setting, requests from the node are on, and Linux has the command.
        assert!(answer.body.contains("not paired"), "{}", answer.body);
        assert_eq!(answer.body.contains("`ragon-admin node request`"), cfg!(target_os = "linux"), "{}", answer.body);
        assert!(answer.header("location").is_none() && answer.header("set-cookie").is_none(), "{method} {path}");
    }
    for command in ["open --print-url", "pair", "status"] {
        let (code, _, err) = node.run(command, &pages);
        assert!(code == 1 && err.contains("not paired"), "{command}: {err}");
    }
    // With the user's opt-out, it names the command to run on the primary instead.
    std::fs::write(node.home.join(".config/dreamference/config.toml"), "[features]\nnode_pairing_v2 = false\n").unwrap();
    let named = request(node.port, "GET", "/").body;
    assert!(named.contains("`ragon-admin node add ") && !named.contains("node request"), "{named}");

    // Paired: browsers go to the primary at once, without a restart. Its own primary, or a
    // single node again: it serves its page, without a restart too.
    let settings = node.home.join(".config/dreamference/node-advertise.json");
    std::fs::write(&settings, format!(r#"{{"unpaired": true, "primary": "{PRIMARY_ID}"}}"#)).unwrap();
    let sent = request(node.port, "GET", "/pair");
    assert_eq!((sent.status, sent.header("location")), (307, Some("http://192.0.2.7:3100/pair")), "{}", sent.body);
    assert_eq!(request(node.port, "GET", "/api/automations").status, 401, "the primary's work reaches its API again");
    for own in [r#"{"unpaired": true, "auth": "primary"}"#, r#"{"advertise": true}"#] {
        std::fs::write(&settings, own).unwrap();
        assert_local_page(&node, &request(node.port, "GET", "/"));
    }
    drop(node);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_page_that_already_runs_closes_when_its_machine_starts_to_wait() {
    let dir = scratch("waits");
    let mut node = Node::new(&dir, "node", None);
    node.serve("");
    assert!(node.output().contains("Ragon web server on"), "{}", node.output());
    assert_eq!(request(node.port, "GET", "/pair.css").status, 200);
    let settings = node.home.join(".config/dreamference/node-advertise.json");
    std::fs::write(&settings, r#"{"unpaired": true}"#).unwrap();
    for (method, path) in [("GET", "/"), ("GET", "/pair.css"), ("GET", "/login"), ("GET", "/healthz"), ("GET", "/ws"), ("POST", "/api/auth/login"), ("GET", "/api/automations")] {
        let answer = request(node.port, method, path);
        assert!(answer.status == 503 && answer.body.contains("not paired"), "{method} {path}: {} {}", answer.status, answer.body);
    }
    std::fs::write(&settings, r#"{"unpaired": true, "auth": "primary"}"#).unwrap();
    assert_eq!(request(node.port, "GET", "/pair.css").status, 200, "it is a primary now");
    drop(node);
    let _ = std::fs::remove_dir_all(&dir);
}

/// What a browser sends when it opens a page.
const PAGE: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

/// The routes of each kind a program on another machine may call.
const CALLS: [(&str, &str); 12] = [
    ("GET", "/api/airgapped"),
    ("GET", "/api/automations"),
    ("POST", "/api/automations"),
    ("POST", "/api/automations/x/run"),
    ("GET", "/api/admin/status"),
    ("GET", "/ragon/v1/users/me"),
    ("POST", "/oauth/token"),
    ("POST", "/login"),
    ("GET", "/ws"),
    ("GET", "/ws/answers"),
    ("GET", "/healthz"),
    ("GET", "/bridge.js"),
];

/// BRIDGES_ON_PRIMARY §2.1: the Signal bridge, whose account cannot read the home, asks here whether this
/// node is paired with a primary. Accounts are on the primary, so a paired node answers its own machine
/// without a sign-in, and another machine as before.
#[tokio::test]
async fn the_bridge_on_this_machine_is_told_the_nodes_role() {
    let dir = scratch("role");
    let home = dir.join("home");
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), 3100)).unwrap();
    server.primary.follow(&home);
    let session = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let ask = async |peer: &str, more: &[(&str, &str)]| {
        let mut request = Request::builder().uri("/api/node/role").header(header::HOST, "127.0.0.1:3100");
        for (name, value) in more {
            request = request.header(*name, *value);
        }
        let mut request = request.body(Body::empty()).unwrap();
        request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>(format!("{peer}:40000").parse().unwrap()));
        let answer = server::router(server.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default())
    };
    let signed_in = [("cookie", session.as_str())];
    for (text, role) in [("{}", "single"), (r#"{"auth": "primary"}"#, "primary")] {
        std::fs::write(settings.join("node-advertise.json"), text).unwrap();
        assert_eq!(ask("127.0.0.1", &signed_in).await, (StatusCode::OK, serde_json::json!({ "role": role })));
        assert_eq!(ask("127.0.0.1", &[]).await.0, StatusCode::UNAUTHORIZED, "{role}: as every other call");
    }
    let paired = (StatusCode::OK, serde_json::json!({ "role": "secondary", "primary_id": "node-7c1e0c7a" }));
    std::fs::write(settings.join("node-advertise.json"), format!(r#"{{"primary": "{PRIMARY_ID}"}}"#)).unwrap();
    for closed in [false, true] {
        if closed {
            pair(&home);
        }
        assert_eq!(ask("127.0.0.1", &[]).await, paired, "closed: {closed}");
        for (peer, more) in [("192.0.2.9", &signed_in[..]), ("192.0.2.9", &[][..]), ("127.0.0.1", &[("x-forwarded-for", "192.0.2.9")][..])] {
            assert_ne!(ask(peer, more).await.0, StatusCode::OK, "closed: {closed}, {peer} {more:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// BRIDGES_ON_PRIMARY §2.1 and §2.2: with the role comes the name the primary advertises, when it is
/// found; never one that is no plain name, such as a host's.
#[tokio::test]
async fn the_bridge_is_told_the_primarys_advertised_name() {
    const NAMED: &str = "11111111-58a4-4b0c-9a7e-0d7a54f6b001";
    const A_HOST: &str = "22222222-58a4-4b0c-9a7e-0d7a54f6b001";
    primary_only::set_namer(Arc::new(|id: &str| match id {
        NAMED => Some("Kitchen box".to_string()),
        A_HOST => Some("box.example".to_string()),
        _ => None,
    }));
    let dir = scratch("role-name");
    let home = dir.join("home");
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), 3100)).unwrap();
    server.primary.follow(&home);
    for (id, answer) in [
        (NAMED, serde_json::json!({ "role": "secondary", "primary_id": "node-11111111", "primary_name": "Kitchen box" })),
        (A_HOST, serde_json::json!({ "role": "secondary", "primary_id": "node-22222222" })),
        (PRIMARY_ID, serde_json::json!({ "role": "secondary", "primary_id": "node-7c1e0c7a" })),
    ] {
        std::fs::write(settings.join("node-advertise.json"), format!(r#"{{"primary": "{id}"}}"#)).unwrap();
        let mut request = Request::builder().uri("/api/node/role").header(header::HOST, "127.0.0.1:3100").body(Body::empty()).unwrap();
        request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>("127.0.0.1:40000".parse().unwrap()));
        let response = server::router(server.clone()).oneshot(request).await.unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap(), answer);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The pairing closes a server that is already running, without a restart, to everybody but this
/// machine's own automations; leaving the cluster opens it again.
#[tokio::test]
async fn a_node_with_the_clusters_certificate_refuses_every_other_machine_signed_in_or_not() {
    let dir = scratch("closed");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), 3100)).unwrap();
    server.primary.follow(&home);
    let session = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let call = async |method: &str, path: &str, peer: &str, more: &[(&str, &str)]| {
        let mut request = Request::builder().method(method).uri(path).header(header::HOST, "127.0.0.1:3100");
        for (name, value) in more {
            request = request.header(*name, *value);
        }
        let mut request = request.body(Body::empty()).unwrap();
        request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>(format!("{peer}:40000").parse().unwrap()));
        let answer = server::router(server.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    let signed_in = [("cookie", session.as_str())];
    assert_eq!(call("GET", "/api/airgapped", "192.0.2.9", &signed_in).await.0, StatusCode::OK, "a single box serves a signed-in client");

    pair(&home);
    for (method, path) in CALLS {
        for more in [&signed_in[..], &[]] {
            let (status, body) = call(method, path, "192.0.2.9", more).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
            let error = serde_json::from_str::<serde_json::Value>(&body).unwrap()["error"].clone();
            assert_eq!(error["code"], "primary_only", "{method} {path}");
            assert!(error["message"].as_str().unwrap().contains("node-7c1e0c7a"), "{method} {path} names the primary: {body}");
        }
    }
    let browser = [("cookie", session.as_str()), ("accept", PAGE)];
    let (status, body) = call("GET", "/", "192.0.2.9", &browser).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "no page is served: {body}");
    assert!(body.contains("node-7c1e0c7a"), "{body}");
    assert_eq!(call("GET", "/", "192.0.2.9", &signed_in).await.0, StatusCode::FORBIDDEN, "a program that asks for the page");
    for (method, path) in [("GET", "/healthz"), ("GET", "/ws/answers"), ("GET", "/api/airgapped"), ("POST", "/login"), ("GET", "/oauth/token"), ("POST", "/oauth/authorize")] {
        assert_eq!(call(method, path, "192.0.2.9", &browser).await.0, StatusCode::FORBIDDEN, "{method} {path} is no page");
    }
    // The public page's front may still be up: the internet learns nothing about the cluster.
    let mut public = Request::builder().uri("/").header(header::ACCEPT, PAGE).body(Body::empty()).unwrap();
    public.extensions_mut().insert(ragon_web_server::public::FromPublic);
    let answer = server::router(server.clone()).oneshot(public).await.unwrap();
    assert_eq!((answer.status(), answer.headers().get(header::LOCATION)), (StatusCode::SERVICE_UNAVAILABLE, None));
    let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("node-"), "{body:?}");
    // A front on this machine connects from loopback for somebody else.
    let front = [("cookie", session.as_str()), ("x-forwarded-for", "192.0.2.9")];
    assert_eq!(call("GET", "/api/automations", "127.0.0.1", &front).await.0, StatusCode::FORBIDDEN);
    // This machine's own programs reach the automations left here, and nothing else.
    assert_ne!(call("GET", "/api/automations", "127.0.0.1", &signed_in).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call("GET", "/api/airgapped", "127.0.0.1", &signed_in).await.0, StatusCode::FORBIDDEN);

    std::fs::remove_file(cluster_certificate::directory(&home).join(NODE_FILE)).unwrap();
    std::fs::write(home.join(".config/dreamference/node-advertise.json"), r#"{"advertise": true}"#).unwrap();
    assert_eq!(call("GET", "/api/airgapped", "192.0.2.9", &signed_in).await.0, StatusCode::OK, "it left the cluster");
    let _ = std::fs::remove_dir_all(&dir);
}

/// ragon-tracker #3746: a Linux machine of its own that `ragon-admin node add` paired has the primary's
/// key and the certificate, and its settings name no primary. Strangers are refused as on any node; its
/// own person keeps the page.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_machine_that_node_add_paired_refuses_strangers_and_keeps_its_own_person() {
    use ragon_remote_node::primary_pin;
    let dir = scratch("added");
    let home = dir.join("home");
    pair(&home);
    std::fs::write(home.join(".config/dreamference/node-advertise.json"), r#"{"advertise": true, "web": true}"#).unwrap();
    let interface = std::net::Ipv4Addr::new(192, 0, 2, 20);
    let mut config = Config::for_test(&dir, home.join(".ragon"), 3100);
    config.lan_names = vec![interface.to_string(), "node.local".into()];
    let server = Server::new(config).unwrap();
    server.primary.follow(&home);
    let session = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let call = async |method: &str, path: &str, peer: &str, more: &[(&str, &str)]| {
        let mut request = Request::builder().method(method).uri(path).header(header::HOST, "127.0.0.1:3100").header(header::COOKIE, &session);
        for (name, value) in more {
            request = request.header(*name, *value);
        }
        let mut request = request.body(Body::empty()).unwrap();
        request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>(format!("{peer}:40000").parse().unwrap()));
        let answer = server::router(server.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    assert_eq!(call("GET", "/api/airgapped", "192.0.2.9", &[]).await.0, StatusCode::OK, "the certificate alone closes nothing");
    let pin = primary_pin::path(&home);
    std::fs::write(&pin, format!("Primary-Node: {PRIMARY_ID}\nkey")).unwrap();
    for host in [interface.to_string(), "node.local".into()] {
        for (peer, expected) in [(interface, StatusCode::OK), (std::net::Ipv4Addr::new(192, 0, 2, 9), StatusCode::FORBIDDEN)] {
            let mut request = Request::builder().uri("/api/airgapped").header(header::HOST, format!("{host}:3100"))
                .header(header::COOKIE, &session).body(Body::empty()).unwrap();
            request.extensions_mut().insert(ConnectInfo(std::net::SocketAddr::new(peer.into(), 40000)));
            request.extensions_mut().insert(ragon_web_server::admin::Interface(interface.into()));
            assert_eq!(server::router(server.clone()).oneshot(request).await.unwrap().status(), expected, "{host} from {peer}");
        }
    }
    for (method, path) in CALLS {
        let (status, body) = call(method, path, "192.0.2.9", &[]).await;
        assert!(status == StatusCode::FORBIDDEN && body.contains("primary_only") && body.contains("node-7c1e0c7a"), "{method} {path}: {status} {body}");
    }
    let (status, body) = call("GET", "/", "192.0.2.9", &[("accept", PAGE)]).await;
    assert!(status == StatusCode::FORBIDDEN && body.contains("primary_only"), "the remote browser is refused: {status} {body}");
    assert_eq!(call("GET", "/api/airgapped", "127.0.0.1", &[("x-forwarded-for", "192.0.2.9")]).await.0, StatusCode::FORBIDDEN);
    let mut public = Request::builder().uri("/").header(header::ACCEPT, PAGE).body(Body::empty()).unwrap();
    public.extensions_mut().insert(ragon_web_server::public::FromPublic);
    assert_eq!(server::router(server.clone()).oneshot(public).await.unwrap().status(), StatusCode::FORBIDDEN);

    // The person at the machine: the page, its calls and the tabs that are open.
    assert_eq!(call("GET", "/api/airgapped", "127.0.0.1", &[]).await.0, StatusCode::OK);
    assert_eq!(call("GET", "/", "127.0.0.1", &[("accept", PAGE)]).await.0, StatusCode::OK);
    assert_eq!(primary_only::role(&home), primary_only::Role::Single);
    assert!(server.primary.ends_tabs(false) && !server.primary.ends_tabs(true));

    // A key that names nobody opens nothing; without the certificate it is no node any more.
    std::fs::write(&pin, "Primary-Node: ").unwrap();
    assert_eq!(call("GET", "/api/airgapped", "192.0.2.9", &[]).await.0, StatusCode::FORBIDDEN);
    std::fs::remove_file(cluster_certificate::directory(&home).join(NODE_FILE)).unwrap();
    assert_eq!(call("GET", "/api/airgapped", "192.0.2.9", &[]).await.0, StatusCode::OK);
    std::fs::write(cluster_certificate::directory(&home).join("paired"), "").unwrap();
    assert_eq!(call("GET", "/api/airgapped", "192.0.2.9", &[]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call("GET", "/api/airgapped", "127.0.0.1", &[]).await.0, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pairing survives missing credentials until the node explicitly leaves the cluster.
#[cfg(target_os = "linux")]
#[test]
fn the_web_policy_keeps_a_paired_machine_closed_when_a_record_is_missing() {
    use ragon_remote_node::primary_pin;
    for secondary in [false, true] {
        for missing in [NODE_FILE, TRUST_FILE, "pin"] {
            let home = scratch(&format!("kept-{secondary}-{missing}"));
            pair(&home);
            if !secondary {
                std::fs::write(home.join(".config/dreamference/node-advertise.json"), "{}").unwrap();
            }
            let folder = cluster_certificate::directory(&home);
            let pin = primary_pin::path(&home);
            std::fs::write(&pin, format!("Primary-Node: {PRIMARY_ID}\nkey")).unwrap();
            std::fs::write(folder.join("paired"), "").unwrap();
            std::fs::remove_file(if missing == "pin" { pin } else { folder.join(missing) }).unwrap();
            let expected = if missing == "pin" && !secondary { "" } else { PRIMARY_ID };
            assert_eq!(primary_only::only_primary(&home).as_deref(), Some(expected), "secondary={secondary}, missing={missing}");
            std::fs::remove_dir_all(home).unwrap();
        }
    }
}

/// What pairing leaves in the state folder of a node service.
fn pair_service(state: &Path) {
    let (pin, folder) = (ragon_remote_node::primary_pin::path(state), cluster_certificate::directory(state));
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(&pin, format!("Primary-Node: {PRIMARY_ID}\nkey")).unwrap();
    for file in [TRUST_FILE, NODE_FILE] {
        std::fs::write(folder.join(file), "x").unwrap();
    }
}

/// Tracker #3996: a throwaway node went by the node service installed on the machine that runs the
/// tests. It goes by the one its test names: a server beside the service, and one that a supervisor
/// started without saying which service it is.
#[test]
fn a_node_goes_by_the_installed_service_its_test_names() {
    let dir = scratch("named-service");
    let beside = dir.join("beside");
    std::fs::create_dir_all(&beside).unwrap();
    publish_primary(&beside);
    let root = dir.join("root");
    let started = root.join("two");
    pair_service(&started);
    let mut wrong = Vec::new();
    for (case, state, node_dir) in [("beside", &beside, None), ("started", &started, Some(root.clone()))] {
        let mut node = Node::new(&dir, case, None);
        node.installed = Some(state.clone());
        node.node_dir = node_dir;
        node.serve("");
        let answer = request(node.port, "GET", "/");
        if answer.status != 403 || !answer.body.contains("node-7c1e0c7a") {
            wrong.push(format!("{case}: {} {}", answer.status, answer.body));
        }
    }
    assert!(wrong.is_empty(), "the node service that the test names was not asked: {wrong:#?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Says in the service's folder `state` that its node follows the primary.
fn publish_primary(state: &Path) {
    let primary = Ok(PRIMARY_ID.to_string());
    ragon_remote_node::primary_only::publish(&Places::only(state), Some(&primary)).unwrap();
}

/// Tracker #3996: the settings of the person who runs the tests reached every throwaway node. Here
/// they switch the air gap on, which the node would answer with.
#[test]
fn the_callers_settings_do_not_reach_a_node() {
    let dir = scratch("outer");
    let planted = dir.join("planted.toml");
    std::fs::write(&planted, "ragon_airgapped = \"on\"\n").unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["outer_environment_child", "--exact", "--nocapture", "--test-threads", "1"])
        .env(OUTER, "1")
        .env("DREAMFERENCE_CONFIG_PATH", &planted)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("the node answered"), "the child test did not run: {said}{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{said}{}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The caller of [`the_callers_settings_do_not_reach_a_node`]. Does nothing unless its variable is set.
#[test]
fn outer_environment_child() {
    if std::env::var_os(OUTER).is_none() {
        return;
    }
    let dir = scratch("outer-child");
    let mut node = Node::new(&dir, "node", None);
    node.serve("");
    let code = auth::issue_login_code(&auth::state_dir(&node.home.join(".ragon"))).unwrap();
    let signed_in = request(node.port, "GET", &format!("/login?code={code}&bridge=1"));
    let cookie = signed_in.header("set-cookie").expect("a session").split(';').next().unwrap().to_string();
    let answer = request_with(node.port, "GET", "/api/airgapped", &format!("Cookie: {cookie}\r\n"));
    println!("the node answered {}: {}", answer.status, answer.body);
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(!answer.body.contains("planted.toml") && !answer.body.contains(r#""level":"on""#), "the caller's settings reached the node: {}", answer.body);
    drop(node);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Windows node: its service keeps the pin and the certificate, and pairing changes nothing in the
/// home of the web server, whose settings name no primary.
#[test]
fn a_node_that_its_service_paired_is_closed_too() {
    use ragon_remote_node::primary_pin;
    let dir = scratch("service");
    let mut node = Node::new(&dir, "web", Some(r#"{"advertise": true, "web": true}"#));
    let state = dir.join("node");
    let (pin, folder) = (primary_pin::path(&state), cluster_certificate::directory(&state));
    std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    node.node_dir = Some(dir.clone());
    node.serve("");
    let open = |node: &Node| assert_local_page(node, &request(node.port, "GET", "/"));
    open(&node);
    std::fs::write(&pin, format!("Primary-Node: {PRIMARY_ID}\nkey")).unwrap();
    open(&node);
    std::fs::write(folder.join(TRUST_FILE), "x").unwrap();
    std::fs::write(folder.join(NODE_FILE), "x").unwrap();
    let closed = |node: &Node| {
        for (method, path) in [("GET", "/"), ("GET", "/api/threads"), ("POST", "/login")] {
            let answer = request(node.port, method, path);
            assert!(answer.status == 403 && answer.body.contains("primary_only") && answer.body.contains("node-7c1e0c7a"), "{method} {path}: {} {}", answer.status, answer.body);
        }
        let page = request_with(node.port, "GET", "/", &format!("Accept: {PAGE}\r\n"));
        assert!(page.status == 503 && page.body.contains("node-7c1e0c7a"), "{}", page.body);
    };
    closed(&node);
    // A pin that is there and cannot be read keeps the server closed, and the log says why.
    let whole = std::fs::read(&pin).unwrap();
    for damaged in [&b"Primary-Node: "[..], b"\xff\xfe"] {
        std::fs::write(&pin, damaged).unwrap();
        for (method, path) in [("GET", "/"), ("GET", "/api/threads"), ("POST", "/login")] {
            assert_eq!(request(node.port, method, path).status, 403, "{method} {path}");
        }
    }
    assert!(node.output().contains(pin.to_str().unwrap()), "{}", node.output());
    std::fs::write(&pin, whole).unwrap();
    closed(&node);
    // The primary removed the node.
    std::fs::remove_file(folder.join(NODE_FILE)).unwrap();
    open(&node);
    drop(node);

    std::fs::write(folder.join(NODE_FILE), "x").unwrap();
    let mut later = Node::new(&dir, "web", None);
    later.node_dir = Some(dir.clone());
    later.serve("");
    closed(&later);
    drop(later);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tracker #1968: two services keep their folders in one, and the server took the one with the usual
/// name for its own. Each server gets what the supervisor of its service gives a sidecar.
#[test]
fn a_server_goes_by_the_pairing_of_the_service_that_started_it() {
    use ragon_remote_node::primary_pin;
    use ragon_supervisor::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
    let dir = scratch("two-services");
    let policy = Policy::parse(include_str!("../../supervisor/sidecars/policy.json"), "policy").unwrap();
    for (case, paired) in ["node", "two"].into_iter().enumerate() {
        let root = dir.join(format!("root-{case}"));
        let state = root.join(paired);
        let (pin, folder) = (primary_pin::path(&state), cluster_certificate::directory(&state));
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&pin, format!("Primary-Node: {PRIMARY_ID}\nkey")).unwrap();
        for file in [TRUST_FILE, NODE_FILE] {
            std::fs::write(folder.join(file), "x").unwrap();
        }
        for service in ["node", "two"] {
            let own = root.join(service);
            std::fs::create_dir_all(&own).unwrap();
            // A sidecar of a descriptor, and one that the launcher hands over: its folder is the service's own.
            for data_root in [&root, &own] {
                let folders = Folders { install: PathBuf::new(), data_root: data_root.clone(), state: own.clone() };
                let plan = Descriptor::process("web", &["ragon".into()]).unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders);
                let mut node = Node::new(&dir, &format!("web-{case}-{service}-{}", data_root == &root), None);
                node.given = ragon_supervisor::sidecar_run::base_env(&plan.unwrap());
                node.serve("");
                let page = request(node.port, "GET", "/");
                if service == paired {
                    assert_eq!(page.status, 403, "{paired} is paired, {service} started it in {data_root:?}: {}", page.body);
                    assert!(page.body.contains("primary_only"), "{}", page.body);
                } else {
                    assert_local_page(&node, &page);
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A speech-to-text service that answers every recording with `text`; its port.
fn voice_that_says(text: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut asked = Vec::new();
            let mut chunk = [0u8; 4096];
            // The recording is the last part of the form, whose end has two more dashes.
            while !asked.ends_with(b"--\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => asked.extend_from_slice(&chunk[..read]),
                }
            }
            let body = format!(r#"{{"text":"{text}"}}"#);
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    port
}

/// Tracker #2182: the server looked for its sidecars in the folder `node`, whatever the state folder
/// of its service is called. Each server asks the voice of the service that started it.
#[test]
fn a_server_finds_the_sidecars_of_the_service_that_started_it() {
    use ragon_supervisor::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
    let dir = scratch("two-voices");
    let policy = Policy::parse(include_str!("../../supervisor/sidecars/policy.json"), "policy").unwrap();
    let root = dir.join("root");
    let services = ["node", "two"];
    for service in services {
        let own = root.join(service);
        std::fs::create_dir_all(&own).unwrap();
        let card = format!(r#"[{{"id":"voice","state":"running","port":{}}}]"#, voice_that_says(service));
        std::fs::write(own.join(ragon_supervisor::sidecar_run::STATE), card).unwrap();
    }
    let mut wrong = Vec::new();
    for service in services {
        let own = root.join(service);
        // A sidecar of a descriptor, and one that the launcher hands over: its folder is the service's own.
        for data_root in [&root, &own] {
            let folders = Folders { install: PathBuf::new(), data_root: data_root.clone(), state: own.clone() };
            let plan = Descriptor::process("web", &["ragon".into()]).unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders);
            let mut node = Node::new(&dir, &format!("web-{service}-{}", data_root == &root), None);
            node.given = ragon_supervisor::sidecar_run::base_env(&plan.unwrap());
            node.serve("");
            let code = auth::issue_login_code(&auth::state_dir(&node.home.join(".ragon"))).unwrap();
            let signed_in = request(node.port, "GET", &format!("/login?code={code}&bridge=1"));
            let cookie = signed_in.header("set-cookie").expect("a session").split(';').next().unwrap().to_string();
            let answer = record(node.port, &cookie);
            if !answer.contains(&format!(r#""text":"{service}""#)) {
                wrong.push(format!("{service} started it in {data_root:?}: {answer}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tracker #2182: the server left the request to start its voice with the service in the usual folder and
/// waited for the one that started it. The service that started it gets the request, and no other one.
#[test]
fn a_stopped_voice_is_started_by_the_service_that_started_the_server() {
    use ragon_supervisor::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
    use ragon_supervisor::sidecar_run::{STATE, base_env, take_requests};
    let dir = scratch("stopped-voices");
    let policy = Policy::parse(include_str!("../../supervisor/sidecars/policy.json"), "policy").unwrap();
    let ragon = ragon_in(&dir.join("bin"), &dir);
    let root = dir.join(if cfg!(windows) { "Ragon" } else { "ragon" });
    let services = ["node", "two"];
    for service in services {
        let voices = services.map(|service| {
            let own = root.join(service);
            std::fs::create_dir_all(&own).unwrap();
            let port = voice_that_says(service);
            let card = move |state: &str| format!(r#"[{{"id":"voice","state":"{state}","port":{port}}}]"#);
            std::fs::write(own.join(STATE), card("stopped")).unwrap();
            (service, own, card("running"))
        });
        let own = root.join(service);
        let folders = Folders { install: PathBuf::new(), data_root: root.clone(), state: own };
        let plan = Descriptor::process("web", &["ragon".into()]).unwrap().plan(&policy, &Settings::default(), Tier::Large, &folders);
        let mut node = Node::new(&dir, &format!("web-{service}"), None);
        node.given = base_env(&plan.unwrap());
        node.given.push((CHILD_RAGON.into(), ragon.display().to_string()));
        node.serve("");
        let code = auth::issue_login_code(&auth::state_dir(&node.home.join(".ragon"))).unwrap();
        let signed_in = request(node.port, "GET", &format!("/login?code={code}&bridge=1"));
        let cookie = signed_in.header("set-cookie").expect("a session").split(';').next().unwrap().to_string();
        // Both supervisors run, and each starts what it is asked for.
        let (answered, done) = std::sync::mpsc::channel::<()>();
        let supervisors = std::thread::spawn(move || {
            let mut asked = Vec::new();
            loop {
                let last = done.recv_timeout(Duration::from_millis(50)).is_ok();
                for (service, own, running) in &voices {
                    for (start, id) in take_requests(own) {
                        std::fs::write(own.join(STATE), running).unwrap();
                        asked.push((*service, start, id));
                    }
                }
                if last {
                    return asked;
                }
            }
        });
        let answer = record(node.port, &cookie);
        answered.send(()).unwrap();
        assert_eq!(supervisors.join().unwrap(), [(service, true, "voice".to_string())], "{service} started the server: {answer}");
        assert!(answer.contains(&format!(r#""text":"{service}""#)), "{service} started the server: {answer}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tracker #2182: a supervisor from before 0.9.12 does not name its state folder. Where the installed
/// services do not tell which of them it is, its server asked the voice of the service in `node`.
#[tokio::test]
async fn a_server_of_an_older_supervisor_asks_no_other_services_voice() {
    use ragon_remote_node::node_account::{FoundNode, Unsure};
    use ragon_web_server::node_sidecars::Supervisor;
    let dir = scratch("older-supervisor");
    let root = dir.join("root");
    let node = |name: &str| FoundNode { name: name.into(), program: "/x/ragon".into(), state: root.join(name) };
    for service in ["node", "two"] {
        let own = root.join(service);
        std::fs::create_dir_all(&own).unwrap();
        let card = format!(r#"[{{"id":"voice","state":"running","port":{}}},{{"id":"forge","state":"running","port":1}}]"#, voice_that_says(service));
        std::fs::write(own.join(ragon_supervisor::sidecar_run::STATE), card).unwrap();
    }
    let several = |nodes| Err(Unsure::Several { reason: "two nodes are installed".into(), nodes });
    let cases = [
        ("no service", Ok(None), Some("node")),
        ("the only one", Ok(Some(Places::only(&root.join("two")))), Some("two")),
        ("two known ones", several(Some(vec![node("node"), node("two")])), None),
        ("one is closed", several(None), None),
        ("no look at them", Err(Unsure::Unread("closed".into())), None),
    ];
    for (case, installed, asked) in cases {
        let server = Server::new(Config::for_test(&dir, dir.join(".ragon"), 3100)).unwrap();
        let state_dir = primary_only::state_folder(&root, installed).ok();
        server.set_supervised(Supervisor { node_dir: root.clone(), state_dir });
        let request = Request::builder().method("POST").uri("/api/transcribe").header(header::HOST, "127.0.0.1:3100");
        let request = request.header(header::ORIGIN, "http://127.0.0.1:3100").header(header::CONTENT_TYPE, "audio/webm");
        let mut request = request.header(header::COOKIE, format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session())).body(Body::from("sound")).unwrap();
        request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>("127.0.0.1:40000".parse().unwrap()));
        let answer = server::router(server.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        let body = String::from_utf8_lossy(&body);
        match asked {
            Some(service) => assert!(status == StatusCode::OK && body.contains(&format!(r#""text":"{service}""#)), "{case}: {status} {body}"),
            None => assert!(status == StatusCode::SERVICE_UNAVAILABLE && body.contains("not running on this node"), "{case}: {status} {body}"),
        }
        assert_eq!(server.forge_url().is_some_and(|url| !url.is_empty()), asked.is_some(), "{case}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sends a recording to be written down; the whole answer.
fn record(port: u16, cookie: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let host = format!("127.0.0.1:{port}");
    write!(
        stream,
        "POST /api/transcribe HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nCookie: {cookie}\r\nContent-Type: audio/webm\r\nConnection: close\r\nContent-Length: 5\r\n\r\nsound"
    )
    .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
}

/// The same through the real server: started as a node, or paired while it runs, and unpaired again.
#[test]
fn a_real_node_sends_browsers_to_the_primary_and_refuses_programs() {
    let dir = scratch("real");
    let primary_url = "http://192.0.2.7:3100";
    let pages = format!("{PRIMARY_ID}={primary_url}");
    let mut node = Node::new(&dir, "node", None);
    pair(&node.home);
    let mut later = Node::new(&dir, "later", Some(r#"{"advertise": true}"#));
    node.serve(&pages);
    later.serve(&pages);
    assert_local_page(&later, &request(later.port, "GET", "/"));
    pair(&later.home);

    for node in [&node, &later] {
        for path in ["/files", "/login", "/device", "/oauth/authorize"] {
            let page = request_with(node.port, "GET", path, &format!("Accept: {PAGE}\r\n"));
            assert_eq!((page.status, page.header("location")), (307, Some(format!("{primary_url}{path}").as_str())), "{path}: {}", page.body);
        }
        for (method, path) in CALLS {
            let answer = request_with(node.port, method, path, "X-Forwarded-For: 192.0.2.9\r\n");
            assert_eq!(answer.status, 403, "{method} {path}: {}", answer.body);
            assert!(answer.header("location").is_none() && answer.body.contains(primary_url), "{method} {path}: {}", answer.body);
        }
        assert_eq!(request(node.port, "GET", "/api/automations").status, 401, "this machine's own programs still need a credential");
        assert!(node.output().contains("closed to other machines"), "{}", node.output());

        // Out of the cluster again: it serves its own page, without a restart.
        std::fs::write(node.home.join(".config/dreamference/node-advertise.json"), r#"{"advertise": true}"#).unwrap();
        assert_local_page(node, &request_with(node.port, "GET", "/", &format!("Accept: {PAGE}\r\n")));
    }
    drop((node, later));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A web server that a LaunchAgent or a person started beside the installed service of a Mac or
/// Windows node: its own home says nothing, and it closes and opens with what the service says.
#[tokio::test]
async fn a_server_beside_the_nodes_service_closes_with_what_the_service_says() {
    static PLACES: std::sync::OnceLock<Places> = std::sync::OnceLock::new();
    let dir = scratch("beside");
    let (home, private, common) = (dir.join("home"), dir.join("private"), dir.join("common"));
    let state = private.join("state");
    [&home, &state, &common].iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
    PLACES.set(Places { state: state.clone(), common: Some(common.clone()), program: None }).unwrap();
    let places = PLACES.get().unwrap();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), 3100)).unwrap();
    server.primary.follow_beside(&home, || Ok(PLACES.get().cloned()));
    let session = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    let call = async || {
        let request = Request::builder().uri("/api/airgapped").header(header::HOST, "127.0.0.1:3100").header(header::COOKIE, &session);
        let mut request = request.body(Body::empty()).unwrap();
        request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>("192.0.2.9:40000".parse().unwrap()));
        let answer = server::router(server.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    use ragon_remote_node::primary_only::{FACT_FILE, publish};
    let publish = |primary: Option<&Result<String, String>>| publish(places, primary);
    assert_eq!(call().await.0, StatusCode::OK, "the service said nothing: not paired");
    publish(None).unwrap();
    assert_eq!(call().await.0, StatusCode::OK, "not paired");

    publish(Some(&Ok(PRIMARY_ID.into()))).unwrap();
    let (status, body) = call().await;
    assert!(status == StatusCode::FORBIDDEN && body.contains(r#""primary_only""#) && body.contains("node-7c1e0c7a"), "{status}: {body}");

    // There, but damaged, or not to be read as a file: closed.
    let fact = state.join(FACT_FILE);
    for text in ["", "{}", r#"{"primary": 5}"#, r#"{"primary": "a b"}"#] {
        std::fs::write(&fact, text).unwrap();
        assert_eq!(call().await.0, StatusCode::FORBIDDEN, "{text:?}");
    }
    std::fs::remove_file(&fact).unwrap();
    std::fs::create_dir(&fact).unwrap();
    assert_eq!(call().await.0, StatusCode::FORBIDDEN, "it cannot be read");
    std::fs::remove_dir(&fact).unwrap();

    publish(None).unwrap();
    assert_eq!(call().await.0, StatusCode::OK, "out of the cluster again");

    // The state folder is below one that only the service enters: that alone says nothing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| std::fs::set_permissions(&private, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0);
        assert!(std::fs::metadata(&state).is_err(), "this test needs an account that is not root");
        assert_eq!(call().await.0, StatusCode::OK, "not paired");
        mode(0o700);
        publish(Some(&Ok(PRIMARY_ID.into()))).unwrap();
        mode(0);
        let (status, body) = call().await;
        assert!(status == StatusCode::FORBIDDEN && body.contains("node-7c1e0c7a"), "paired: {status}: {body}");
        std::fs::remove_file(common.join(FACT_FILE)).unwrap();
        assert_eq!(call().await.0, StatusCode::FORBIDDEN, "it is not known");
        mode(0o700);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A machine that waits for its primary answers everybody with the line, also its own programs, a
/// signed-in client and the public page.
#[tokio::test]
async fn an_unpaired_node_answers_the_public_page_and_its_own_programs_with_the_line_too() {
    let dir = scratch("waits-all");
    let home = dir.join("home");
    std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
    std::fs::write(home.join(".config/dreamference/node-advertise.json"), r#"{"unpaired": true}"#).unwrap();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), 3100)).unwrap();
    server.primary.follow(&home);
    let session = format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session());
    for (peer, public) in [("127.0.0.1", false), ("192.0.2.9", false), ("127.0.0.1", true)] {
        for path in ["/", "/api/automations", "/api/airgapped"] {
            let mut request = Request::builder().uri(path).header(header::HOST, "127.0.0.1:3100").header(header::COOKIE, &session).body(Body::empty()).unwrap();
            request.extensions_mut().insert(ConnectInfo::<std::net::SocketAddr>(format!("{peer}:40000").parse().unwrap()));
            if public {
                request.extensions_mut().insert(ragon_web_server::public::FromPublic);
            }
            let answer = server::router(server.clone()).oneshot(request).await.unwrap();
            assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE, "{peer} {public} {path}");
            let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
            assert!(String::from_utf8_lossy(&body).contains("not paired"), "{peer} {public} {path}: {body:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The internet sign-in stands in front of the server's own routes: its page and its account
/// handlers end with them, and the internet learns nothing about the cluster.
#[tokio::test]
async fn the_public_sign_in_closes_with_the_page_of_a_machine_that_is_paired_or_waits() {
    let dir = scratch("public");
    let home = dir.join("home");
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), 3100)).unwrap();
    server.primary.follow(&home);
    let front = ragon_web_server::public_front::front(server.clone(), &home).unwrap().router();
    let call = async |method: &str, path: &str| {
        let request = Request::builder().method(method).uri(path).body(Body::empty()).unwrap();
        let answer = front.clone().oneshot(request).await.unwrap();
        let (status, location) = (answer.status(), answer.headers().get(header::LOCATION).cloned());
        let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, location, String::from_utf8_lossy(&body).into_owned())
    };
    assert_eq!(call("GET", "/auth/signin").await.0, StatusCode::OK, "a single box shows its sign-in");
    let waits = r#"{"unpaired": true}"#.to_string();
    let follows = format!(r#"{{"primary": "{PRIMARY_ID}"}}"#);
    for (role, line) in [(&waits, "not paired"), (&follows, "not served here")] {
        std::fs::write(settings.join("node-advertise.json"), role).unwrap();
        for (method, path) in [
            ("GET", "/auth/signin"),
            ("GET", "/auth/signin.js"),
            ("GET", "/auth/signin.css"),
            ("POST", "/auth/login"),
            ("GET", "/auth/signout"),
            ("GET", "/auth/csrf"),
            ("POST", "/auth/logout"),
            ("GET", "/auth/sessions"),
            ("DELETE", "/auth/sessions/x"),
            ("POST", "/auth/password"),
            ("GET", "/"),
            ("GET", "/api/automations"),
        ] {
            let (status, location, body) = call(method, path).await;
            assert_eq!((status, location), (StatusCode::SERVICE_UNAVAILABLE, None), "{role} {method} {path}: {body}");
            assert!(body.contains(line) && !body.contains("node-7c1e"), "{role} {method} {path}: {body}");
        }
    }
    std::fs::write(settings.join("node-advertise.json"), r#"{"auth": "primary"}"#).unwrap();
    assert_eq!(call("GET", "/auth/signin").await.0, StatusCode::OK, "the primary has its public page");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tab that is open when the machine is paired ends too.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_socket_ends_when_the_machine_becomes_a_node() {
    an_open_socket_ends_after("socket", pair).await;
}

/// And one that is open when the machine starts to wait for a primary.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_socket_ends_when_the_machine_starts_to_wait() {
    an_open_socket_ends_after("socket-waits", |home| {
        let settings = home.join(".config/dreamference");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(settings.join("node-advertise.json"), r#"{"unpaired": true}"#).unwrap();
    })
    .await;
}

async fn an_open_socket_ends_after(name: &str, change: fn(&Path)) {
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let dir = scratch(name);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = Server::new(Config::for_test(&dir, home.join(".ragon"), port)).unwrap();
    server.primary.follow(&home);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(server::serve(server.clone(), vec![listener], async move {
        let _ = stopped.await;
    }));
    let mut request = format!("ws://127.0.0.1:{port}/ws").into_client_request().unwrap();
    let headers = request.headers_mut();
    headers.insert("origin", format!("http://127.0.0.1:{port}").parse().unwrap());
    headers.insert("cookie", format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session()).parse().unwrap());
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
    let ended = async |socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>| {
        while let Some(Ok(message)) = socket.next().await {
            if message.is_close() {
                break;
            }
        }
    };
    assert!(tokio::time::timeout(Duration::from_secs(1), ended(&mut socket)).await.is_err(), "the tab stays open on a single box");
    change(&home);
    tokio::time::timeout(Duration::from_secs(20), ended(&mut socket)).await.expect("the tab ends");
    let _ = stop.send(());
    serving.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tab visiting the machine's LAN name stays open across the pairing and its periodic role check.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn an_own_interface_tab_stays_open_after_node_add() {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let dir = scratch("own-interface-tab");
    let home = dir.join("home");
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut config = Config::for_test(&dir, home.join(".ragon"), port);
    config.lan_names = vec!["node.local".into()];
    let server = Server::new(config).unwrap();
    server.primary.follow_beside(&home, || Ok(None));
    let peer = std::net::SocketAddr::from(([192, 0, 2, 20], 40000));
    let router = server::router(server.clone())
        .layer(axum::Extension(ConnectInfo(peer)))
        .layer(axum::Extension(ragon_web_server::admin::Interface(peer.ip())));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        axum::serve(listener, router).with_graceful_shutdown(async { let _ = stopped.await; }).await.unwrap();
    });
    let mut request = format!("ws://node.local:{port}/ws").into_client_request().unwrap();
    request.headers_mut().insert("origin", format!("http://node.local:{port}").parse().unwrap());
    request.headers_mut().insert("cookie", format!("{}={}", auth::SESSION_COOKIE, server.mint_internal_session()).parse().unwrap());
    let stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).await.unwrap();
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream).await.unwrap();
    assert!(!server.primary.ends_tabs(true), "the local tab starts open");
    // Node add records the pairing without publishing a secondary role.
    let folder = cluster_certificate::directory(&home);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(TRUST_FILE), "x").unwrap();
    std::fs::write(folder.join(NODE_FILE), "x").unwrap();
    assert!(!server.primary.ends_tabs(true), "the pairing fixture must keep the local tab open throughout");
    std::fs::write(folder.join("paired"), "").unwrap();
    assert!(server.primary.closed().is_some(), "pairing is visible to the server");
    assert!(!server.primary.ends_tabs(true), "the local tab stays open on the paired machine");
    // Give the socket's periodic role check a chance to observe the completed pairing.
    tokio::time::sleep(Duration::from_secs(6)).await;
    socket.send(Message::Ping(vec![42].into())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Pong(data))) if data.as_ref() == [42] => break,
                Some(Ok(Message::Text(_))) => continue,
                _ => panic!("the local tab ended after pairing"),
            }
        }
    }).await.expect("the local tab replies");
    drop(socket);
    let _ = stop.send(());
    serving.await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// The files every reader of the switch gives the same answer for (tests/test_node_pairing_switch.py).
#[test]
fn the_pairing_switch_is_read_as_every_other_reader_reads_it() {
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/node-pairing-switch.json")).unwrap();
    assert!(cases.len() > 40);
    let root = tempfile::tempdir().unwrap();
    for (number, case) in cases.iter().enumerate() {
        let name = case["name"].as_str().unwrap();
        let folder = root.path().join(number.to_string());
        let file = folder.join("config.toml");
        let place = case["place"].as_str().unwrap_or("file");
        // Links and closed folders are made with Unix's own calls.
        if cfg!(windows) && (place.starts_with("dangling") || place.starts_with("unreadable")) {
            continue;
        }
        match place {
            "no folder" => {}
            #[cfg(unix)]
            "dangling parent" => symlink(root.path().join("nothing"), &folder).unwrap(),
            "file as parent" => std::fs::write(&folder, "").unwrap(),
            _ => std::fs::create_dir(&folder).unwrap(),
        }
        match place {
            "folder" => std::fs::create_dir(&file).unwrap(),
            #[cfg(unix)]
            "dangling link" => symlink(root.path().join("nothing"), &file).unwrap(),
            "file" => std::fs::write(&file, case["text"].as_str().unwrap()).unwrap(),
            #[cfg(unix)]
            "unreadable parent" | "unreadable file" => {
                std::fs::write(&file, "[features]\nnode_pairing_v2 = false\n").unwrap();
                let locked = if place == "unreadable file" { &file } else { &folder };
                std::fs::set_permissions(locked, PermissionsExt::from_mode(0)).unwrap();
            }
            _ => {}
        }
        let on = primary_only::node_pairing_v2(&file);
        #[cfg(unix)]
        if place == "unreadable parent" {
            std::fs::set_permissions(&folder, PermissionsExt::from_mode(0o700)).unwrap();
        }
        assert_eq!(on, case["on"].as_bool().unwrap(), "{name}");
    }
}
