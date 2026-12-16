//! The control plane as a native process, no container: NetBird's own combined server, built by
//! scripts/build_netbird_server.sh, started with this crate's configuration and command line,
//! answers on loopback over TLS, reports that it needs its first setup and hands the node its
//! token through `/api/setup` (spec §2 "The management token").
//!
//! It runs as an air-gapped node would: in a network namespace with only loopback, so the server
//! has no route out (a fresh start must not need one) and the first start's proof of confinement
//! ([`ragon_remote_node::confine`]) holds. It needs the server binary for this machine
//! (`NETBIRD_SERVER_BIN`), `openssl` and `curl`, so it is ignored by default and fails, rather than
//! passing, when run without them or outside such a namespace:
//! `NETBIRD_SERVER_BIN=<scripts/build_netbird_server.sh output> bwrap --unshare-net --dev-bind / / cargo test -- --include-ignored`
//! (build first, outside the namespace: cargo cannot fetch inside it). On Windows the same proof
//! is a box row.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ragon_remote_node::confine;
use ragon_remote_node::control_plane::{first_start_command, program_name, render_config, ServerConfig};
use ragon_remote_node::management::{self, Transport};
use ragon_remote_node::paths::RemoteDirs;

const NAME: &str = "remote.example.test";

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn run(program: &str, args: &[&str]) -> std::process::Output {
    Command::new(program).args(args).output().unwrap_or_else(|e| panic!("{program}: {e}"))
}

fn curl(cacert: &Path, port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
    let resolve = format!("{NAME}:{port}:127.0.0.1");
    let url = format!("https://{NAME}:{port}{path}");
    let cacert = cacert.to_string_lossy().into_owned();
    let mut args = vec!["-sS", "--max-time", "10", "--cacert", &cacert, "--resolve", &resolve, "-X", method];
    args.extend(["-H", "Content-Type: application/json", "-w", "\n%{http_code}"]);
    if let Some(body) = body {
        args.extend(["-d", body]);
    }
    args.push(&url);
    let out = run("curl", &args);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", "0"));
    (code.trim().parse().unwrap_or(0), body.to_string())
}

/// The management API over curl; the token goes through a header file, never the command line.
struct Curl<'a> {
    cacert: &'a Path,
    port: u16,
    scratch: &'a Path,
}

impl Transport for Curl<'_> {
    fn request(&mut self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> (u16, String) {
        let resolve = format!("{NAME}:{}:127.0.0.1", self.port);
        let url = format!("https://{NAME}:{}{path}", self.port);
        let cacert = self.cacert.to_string_lossy().into_owned();
        let headers = self.scratch.join("headers");
        let mut lines = String::from("Content-Type: application/json\nAccept: application/json\n");
        if let Some(token) = token {
            lines.push_str(&format!("Authorization: Token {token}\n"));
        }
        std::fs::write(&headers, lines).unwrap();
        let header_arg = format!("@{}", headers.display());
        let body_file = self.scratch.join("body");
        let body_arg = format!("@{}", body_file.display());
        let mut args = vec!["-sS", "--max-time", "10", "--cacert", &cacert, "--resolve", &resolve, "-X", method, "-H", &header_arg, "-w", "\n%{http_code}"];
        if let Some(body) = body {
            std::fs::write(&body_file, body).unwrap();
            args.extend(["--data-binary", &body_arg]);
        }
        args.push(&url);
        let out = run("curl", &args);
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (body, code) = text.rsplit_once('\n').unwrap_or(("", "0"));
        (code.trim().parse().unwrap_or(0), body.to_string())
    }
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

#[test]
#[ignore = "needs NETBIRD_SERVER_BIN (scripts/build_netbird_server.sh), openssl and curl"]
fn the_native_server_answers_on_loopback_and_hands_out_the_first_token_once() {
    let binary = PathBuf::from(std::env::var_os("NETBIRD_SERVER_BIN").expect("NETBIRD_SERVER_BIN names the server built by scripts/build_netbird_server.sh"));
    assert!(binary.is_file(), "{} is not a file", binary.display());
    assert!(have("openssl") && have("curl"), "openssl and curl are needed");
    let home = std::env::temp_dir().join(format!("ragon-remote-node-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dirs = RemoteDirs::unix(&home);
    std::fs::create_dir_all(dirs.server_data()).unwrap();
    // The built server where an install keeps it, under the name the first start runs.
    let install = home.join("install");
    std::fs::create_dir_all(&install).unwrap();
    let program = install.join(program_name(false));
    std::fs::copy(&binary, &program).unwrap();
    // Without it the first start may not hand out a token: anyone reaching the port would own it.
    let confined = confine::prove(&program).expect("run this test in a network namespace with only loopback (bwrap --unshare-net)");

    let key = dirs.server_key().to_string_lossy().into_owned();
    let crt = dirs.server_certificate().to_string_lossy().into_owned();
    let made = run(
        "openssl",
        &[
            "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes",
            "-keyout", &key, "-out", &crt, "-days", "1", "-subj", &format!("/CN={NAME}"),
            "-addext", &format!("subjectAltName=DNS:{NAME}"),
        ],
    );
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));

    let mut config = ServerConfig::new(NAME, NAME, "relay-secret-for-the-test", "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=");
    // The spec's port (33073): any other makes the server open its legacy listener there.
    assert!(TcpListener::bind(("0.0.0.0", config.listen_port)).is_ok(), "port {} is taken on this machine", config.listen_port);
    config.health_port = free_port();
    config.metrics_port = free_port();
    std::fs::write(dirs.server_config(), render_config(&config, &dirs).unwrap()).unwrap();

    // The proof is bound to the program: the first start runs exactly the proven file.
    let command = first_start_command(&install, &dirs, false, &confined).unwrap();
    assert_eq!(command.program, program);
    let log = std::fs::File::create(home.join("server.log")).unwrap();
    let child = Command::new(&command.program)
        .args(&command.args)
        .envs(command.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let pid = child.id();
    let _server = Killed(child);

    let deadline = Instant::now() + Duration::from_secs(90);
    let instance = loop {
        if TcpStream::connect(("127.0.0.1", config.listen_port)).is_ok() {
            let (code, body) = curl(&dirs.server_certificate(), config.listen_port, "GET", "/api/instance", None);
            if code == 200 {
                break body;
            }
        }
        assert!(Instant::now() < deadline, "no answer in 90 s; log:\n{}", std::fs::read_to_string(home.join("server.log")).unwrap_or_default());
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(instance.contains("\"setup_required\":true"), "{instance}");

    // The server's sockets, TCP and UDP, are exactly: management and the metrics on every address
    // (NetBird keeps only their ports), the health endpoint on loopback, and nothing else: no
    // legacy gRPC listener, no STUN (the module note in control_plane.rs).
    let sockets = String::from_utf8_lossy(&run("ss", &["-Hlntup"]).stdout).into_owned();
    let mut mine: Vec<(String, String)> = sockets
        .lines()
        .filter(|l| l.contains(&format!("pid={pid},")))
        .map(|l| {
            let words: Vec<&str> = l.split_whitespace().collect();
            (words[0].to_string(), words.get(4).unwrap_or(&"").to_string())
        })
        .collect();
    mine.sort();
    let mut expected = vec![
        ("tcp".to_string(), format!("*:{}", config.listen_port)),
        ("tcp".to_string(), format!("*:{}", config.metrics_port)),
        ("tcp".to_string(), format!("127.0.0.1:{}", config.health_port)),
    ];
    expected.sort();
    assert_eq!(mine, expected, "{sockets}");

    let mut api = Curl { cacert: &dirs.server_certificate(), port: config.listen_port, scratch: &home };
    assert_eq!(management::setup_required(&mut api), Some(true));
    let first = management::first_setup(&mut api, &confined, "ragon-test", "Pw-for-the-test-1aA!").unwrap();
    assert!(management::first_setup(&mut api, &confined, "ragon-test", "Pw-for-the-test-1aA!").is_err(), "a second /api/setup must be refused");
    assert_eq!(management::setup_required(&mut api), Some(false));

    // The node's year token replaces the one-day setup token.
    let token = management::renew_token(&mut api, &first.token, &first.user_id, "20261215").unwrap();
    assert_ne!(token, first.token);
    assert_eq!(management::owner_id(&mut api, &token).unwrap(), first.user_id);
    assert!(management::peers(&mut api, &first.token).is_none(), "the setup token was deleted");

    // A one-time key, and an overlay with no peer yet.
    let key = management::setup_key(&mut api, &token, "laptop", 10, false).unwrap();
    assert!(!key.is_empty());
    assert_eq!(management::peers(&mut api, &token), Some(Vec::new()));

    let _ = std::fs::remove_dir_all(&home);
}
