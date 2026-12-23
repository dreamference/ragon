//! Only the primary serves the web UI (owner 2026-12-20; src/primary_only.rs). Real throwaway nodes:
//! each is this test binary re-run as `ragon web <command>` in a home of its own, on a loopback
//! port, with its own `node-advertise.json`. A primary and a single node serve the page; a secondary
//! sends every request to the primary's page and serves nothing else but the automations API the
//! primary dispatches work through; `ragon web open` on the secondary names the primary's page.
//!
//! The one stand-in is the network browse: a child is told what the browse would answer for each
//! node id (the `ragon` binary's real finder and its id matching are tested in ragon-rs/src/web.rs),
//! so nothing is advertised on or looked up from the machine's network.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ragon_web_server::auth;
use ragon_web_server::cli;
use ragon_web_server::primary_only::{self, PrimaryPage};

const CHILD_HOME: &str = "RAGON_WEB_PRIMARY_TEST_HOME";
const CHILD_ARGS: &str = "RAGON_WEB_PRIMARY_TEST_ARGS";
const CHILD_PAGES: &str = "RAGON_WEB_PRIMARY_TEST_PAGES";
const PRIMARY_ID: &str = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";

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
    let home = PathBuf::from(home);
    let environment = cli::Environment {
        codex_home: home.join(".ragon"),
        home: home.clone(),
        ragon: home.join("no-ragon"),
        child_env: Vec::new(),
    };
    let args: Vec<String> = args.split(' ').map(str::to_string).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let code = runtime.block_on(cli::run_cli(&args, environment));
    std::process::exit(code);
}

struct Node {
    home: PathBuf,
    log: PathBuf,
    child: Option<Child>,
    port: u16,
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
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Node { log: dir.join(format!("{name}.log")), home, child: None, port }
    }

    fn command(&self, args: &str, pages: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["node_child", "--exact", "--nocapture", "--test-threads", "1"])
            .env(CHILD_HOME, &self.home)
            .env(CHILD_ARGS, args)
            .env(CHILD_PAGES, pages)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env_remove("RAGON_NODE_DIR")
            .stdin(Stdio::null());
        command
    }

    /// `ragon web serve --port <port>` in the background.
    fn serve(&mut self, pages: &str) {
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

    /// Waits until `ready` holds, failing with the node's output if it ends or takes a minute.
    fn wait(&mut self, what: &str, ready: impl Fn(&Node) -> bool) {
        let started = Instant::now();
        while !ready(self) {
            if let Some(status) = self.child.as_mut().and_then(|child| child.try_wait().unwrap()) {
                panic!("{what}: the node ended at start ({status})\n{}", self.output());
            }
            assert!(started.elapsed() < Duration::from_secs(60), "{what}: not ready after 60 s\n{}", self.output());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Waits for the page server's start line or, on a secondary, its one line; both write the
    /// server record (the gate's HTTPS restart reads it).
    fn wait_serving(&mut self) {
        let record = auth::state_dir(&self.home.join(".ragon")).join("server.json");
        self.wait("serving", |node| {
            let said = node.output();
            record.exists() && (said.contains("Ragon web server on") || said.contains("This node is not the primary") || said.contains("is not paired"))
        });
        let port = self.port;
        self.wait("listening", |_| TcpStream::connect(("127.0.0.1", port)).is_ok());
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

/// One plain HTTP/1.1 request on loopback, as a browser sends it.
fn request(port: u16, method: &str, path: &str) -> Answer {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").unwrap();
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

#[test]
fn only_the_primary_serves_the_web_ui_and_the_other_node_sends_browsers_there() {
    let dir = scratch("two");
    let mut primary = Node::new(&dir, "primary", Some(r#"{"advertise": true, "auth": "primary"}"#));
    let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"advertise": true, "primary": "{PRIMARY_ID}"}}"#)));
    let primary_url = format!("http://127.0.0.1:{}", primary.port);
    let pages = format!("{PRIMARY_ID}={primary_url}");
    primary.serve(&pages);
    secondary.serve(&pages);
    primary.wait_serving();
    secondary.wait_serving();

    // The primary serves the page and answers.
    let page = request(primary.port, "GET", "/");
    // Signed out, the root is the sign-in page, which answers 401 with its HTML.
    assert_eq!(page.status, 401, "{}", primary.output());
    assert!(page.body.contains("<html") || page.body.contains("<!DOCTYPE") || page.body.contains("<!doctype"), "{}", page.body);
    assert_eq!(request(primary.port, "GET", "/healthz").status, 401, "the primary's API asks for a credential");

    // The secondary says once where the web UI is.
    let said = secondary.output();
    assert!(said.contains("This node is not the primary") && said.contains("node-7c1e0c7a") && said.contains(&format!("{primary_url}/")), "{said}");
    assert!(!said.contains("Ragon web server on"), "the secondary started no page server\n{said}");

    // Every request to the secondary is sent on to the same path on the primary, and that lands on
    // the primary's page.
    let sent = request(secondary.port, "GET", "/?code=12345678");
    assert_eq!(sent.status, 307, "{}", sent.body);
    assert_eq!(sent.header("location"), Some(format!("{primary_url}/").as_str()), "the query (a one-time code) is not passed on");
    let port: u16 = sent.header("location").unwrap().rsplit(':').next().unwrap().split('/').next().unwrap().parse().unwrap();
    let landed = request(port, "GET", "/");
    assert_eq!((landed.status, landed.body.len()), (page.status, page.body.len()), "the redirect lands on the primary's page");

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
    // On the primary, `open` is its own one-time link, as before.
    let (code, out, err) = primary.run("open --print-url", &pages);
    assert!(code == 0 && out.contains(&format!("127.0.0.1:{}", primary.port)), "{out}{err}");
    drop((primary, secondary));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_secondary_whose_primary_cannot_be_found_says_so_in_one_plain_line() {
    let dir = scratch("lost");
    let mut secondary = Node::new(&dir, "secondary", Some(&format!(r#"{{"primary": "{PRIMARY_ID}"}}"#)));
    secondary.serve("");
    secondary.wait_serving();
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
fn a_single_node_serves_its_own_page_as_before() {
    let dir = scratch("single");
    // No settings file at all, and a lone advertised node: both are single.
    for (name, advertise) in [("bare", None), ("advertised", Some(r#"{"advertise": true}"#))] {
        let mut single = Node::new(&dir, name, advertise);
        single.serve(&format!("{PRIMARY_ID}=http://127.0.0.1:9"));
        single.wait_serving();
        assert!(single.output().contains("Ragon web server on"), "{}", single.output());
        assert_eq!(request(single.port, "GET", "/").status, 401, "{name}: the sign-in page");
        assert_eq!(request(single.port, "GET", "/healthz").status, 401, "{name}");
        let (code, out, err) = single.run("open --print-url", "");
        assert!(code == 0 && out.contains(&format!("127.0.0.1:{}", single.port)), "{name}: {out}{err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unpaired_node_serves_nothing_and_says_how_to_pair_until_it_is_paired() {
    let dir = scratch("unpaired");
    let pages = format!("{PRIMARY_ID}=http://192.0.2.7:3100");
    let mut node = Node::new(&dir, "node", Some(r#"{"advertise": true, "unpaired": true}"#));
    node.serve(&pages);
    node.wait_serving();
    assert!(!node.output().contains("Ragon web server on"), "{}", node.output());
    for (method, path) in [("GET", "/"), ("GET", "/healthz"), ("POST", "/api/threads"), ("GET", "/bridge.js"), ("GET", "/api/automations"), ("POST", "/pair")] {
        let answer = request(node.port, method, path);
        assert_eq!(answer.status, 503, "{method} {path}: {}", answer.body);
        assert_eq!(answer.body.trim().lines().count(), 1, "{}", answer.body);
        assert!(answer.body.contains("not paired") && answer.body.contains("`ragon-admin node add "), "{}", answer.body);
        assert!(answer.header("location").is_none() && answer.header("set-cookie").is_none(), "{method} {path}");
    }
    for command in ["open --print-url", "pair", "status"] {
        let (code, _, err) = node.run(command, &pages);
        assert!(code == 1 && err.contains("not paired"), "{command}: {err}");
    }
    // With the switch for requests from the node, it names that command (Linux has it).
    std::fs::write(node.home.join(".config/dreamference/config.toml"), "[features]\nnode_pairing_v2 = true\n").unwrap();
    let named = request(node.port, "GET", "/").body;
    assert_eq!(named.contains("`ragon-admin node request`"), cfg!(target_os = "linux"), "{named}");

    // Paired: browsers go to the primary at once, without a restart. Its own primary: a restart.
    let settings = node.home.join(".config/dreamference/node-advertise.json");
    std::fs::write(&settings, format!(r#"{{"unpaired": true, "primary": "{PRIMARY_ID}"}}"#)).unwrap();
    let sent = request(node.port, "GET", "/pair");
    assert_eq!((sent.status, sent.header("location")), (307, Some("http://192.0.2.7:3100/pair")), "{}", sent.body);
    assert_eq!(request(node.port, "GET", "/api/automations").status, 401, "the primary's work reaches its API again");
    std::fs::write(&settings, r#"{"unpaired": true, "auth": "primary"}"#).unwrap();
    let own = request(node.port, "GET", "/");
    assert!(own.status == 503 && own.body.contains("Restart `ragon web`"), "{}", own.body);
    drop(node);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_page_that_already_runs_closes_when_its_machine_starts_to_wait() {
    let dir = scratch("waits");
    let mut node = Node::new(&dir, "node", None);
    node.serve("");
    node.wait_serving();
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
