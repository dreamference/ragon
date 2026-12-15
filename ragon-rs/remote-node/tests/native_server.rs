//! The control plane as a native process, no container: NetBird's own combined server, built by
//! scripts/build_netbird_server.sh, started with this crate's configuration and command line,
//! answers on loopback over TLS, reports that it needs its first setup and hands the node its
//! token through `/api/setup` (spec §2 "The management token").
//!
//! It needs the server binary for this machine (`NETBIRD_SERVER_BIN`), `openssl` and `curl`, so it
//! is skipped (with a line saying so) where they are missing; on Windows the same proof is a box
//! row (scratch/reports/rel11-win3-proofs.md).

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ragon_remote_node::control_plane::{render_config, server_command, ServerConfig};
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

fn have(tool: &str) -> bool {
    Command::new(tool).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

#[test]
fn the_native_server_answers_on_loopback_and_hands_out_the_first_token_once() {
    let Some(binary) = std::env::var_os("NETBIRD_SERVER_BIN").map(PathBuf::from) else {
        eprintln!("skipped: NETBIRD_SERVER_BIN is not set (scripts/build_netbird_server.sh builds it)");
        return;
    };
    if !have("openssl") || !have("curl") {
        eprintln!("skipped: openssl or curl is missing");
        return;
    }
    let home = std::env::temp_dir().join(format!("ragon-remote-node-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dirs = RemoteDirs::unix(&home);
    std::fs::create_dir_all(dirs.server_data()).unwrap();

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
    config.listen_port = free_port();
    config.health_port = free_port();
    config.metrics_port = free_port();
    std::fs::write(dirs.server_config(), render_config(&config, &dirs).unwrap()).unwrap();

    let install = binary.parent().unwrap();
    let mut command = server_command(install, &dirs, false, true);
    command.program = binary.clone();
    let log = std::fs::File::create(home.join("server.log")).unwrap();
    let child = Command::new(&command.program)
        .args(&command.args)
        .envs(command.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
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

    let setup = r#"{"email":"owner@ragon-test.invalid","password":"Pw-for-the-test-1aA!","name":"Ragon node","create_pat":true,"pat_expire_in":1}"#;
    let (code, body) = curl(&dirs.server_certificate(), config.listen_port, "POST", "/api/setup", Some(setup));
    assert_eq!(code, 200, "{body}");
    assert!(body.contains("\"personal_access_token\""), "{body}");
    let (again, _) = curl(&dirs.server_certificate(), config.listen_port, "POST", "/api/setup", Some(setup));
    assert_ne!(again, 200, "a second /api/setup must be refused");

    let _ = std::fs::remove_dir_all(&home);
}
