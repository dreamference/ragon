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
use ragon_remote_node::control_plane::{first_start_command, program_name, render_config, server_command, ServerConfig};
use ragon_remote_node::management::{self, Transport};
use ragon_remote_node::paths::RemoteDirs;
use ragon_remote_node::setup;

const NAME: &str = "remote.example.test";

/// Both tests bind the control plane's fixed port (33073): they take turns.
static PORT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn port_turn() -> std::sync::MutexGuard<'static, ()> {
    PORT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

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
        if cfg!(windows) {
            // Windows' curl.exe (Schannel) asks for a revocation list, which the node's CA has none of.
            args.push("--ssl-no-revoke");
        }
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
    let _turn = port_turn();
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
            "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
            "-pkeyopt", "ec_param_enc:named_curve", "-nodes",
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

/// The supervised start and the first start as this test's own children (the launcher runs the
/// first through the supervisor's sidecar instead).
struct Children {
    windows: bool,
    install: PathBuf,
    dirs: RemoteDirs,
    log: PathBuf,
    child: Option<Killed>,
    starts: Vec<&'static str>,
}

impl Children {
    fn spawn(&mut self, command: &ragon_remote_node::control_plane::Command, which: &'static str) -> Result<(), String> {
        setup::Processes::stop_server(self)?;
        let log = std::fs::OpenOptions::new().create(true).append(true).open(&self.log).map_err(|e| e.to_string())?;
        let child = Command::new(&command.program)
            .args(&command.args)
            .envs(command.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdout(log.try_clone().map_err(|e| e.to_string())?)
            .stderr(log)
            .spawn()
            .map_err(|e| e.to_string())?;
        self.child = Some(Killed(child));
        self.starts.push(which);
        Ok(())
    }
}

impl setup::Processes for Children {
    fn stop_tunnel(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn start_supervised(&mut self) -> Result<(), String> {
        let command = server_command(&self.install, &self.dirs, self.windows);
        self.spawn(&command, "supervised")
    }
    fn start_first(&mut self, command: &ragon_remote_node::control_plane::Command) -> Result<(), String> {
        self.spawn(command, "first")
    }
    fn stop_server(&mut self) -> Result<(), String> {
        self.child = None;
        // The port is free again before the next start binds it.
        let deadline = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(("127.0.0.1", ragon_remote_node::control_plane::CONTROL_PLANE_PORT)).is_ok() {
            if Instant::now() > deadline {
                return Err("the server kept its port".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }
}

#[test]
#[ignore = "needs NETBIRD_SERVER_BIN (scripts/build_netbird_server.sh), openssl and curl"]
fn the_setup_stage_makes_the_owner_once_and_a_rerun_renews_the_token_on_the_real_server() {
    let _turn = port_turn();
    let binary = PathBuf::from(std::env::var_os("NETBIRD_SERVER_BIN").expect("NETBIRD_SERVER_BIN names the server built by scripts/build_netbird_server.sh"));
    assert!(binary.is_file(), "{} is not a file", binary.display());
    assert!(have("openssl") && have("curl"), "openssl and curl are needed");
    let home = std::env::temp_dir().join(format!("ragon-remote-setup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let dirs = RemoteDirs::unix(&home);
    std::fs::create_dir_all(&dirs.server).unwrap();
    let install = home.join("install");
    std::fs::create_dir_all(&install).unwrap();
    std::fs::copy(&binary, install.join(program_name(false))).unwrap();
    let key = dirs.server_key().to_string_lossy().into_owned();
    let crt = dirs.server_certificate().to_string_lossy().into_owned();
    let made = run(
        "openssl",
        &[
            "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1",
            "-pkeyopt", "ec_param_enc:named_curve", "-nodes",
            "-keyout", &key, "-out", &crt, "-days", "1", "-subj", &format!("/CN={NAME}"),
            "-addext", &format!("subjectAltName=DNS:{NAME}"),
        ],
    );
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));

    let mut stage = setup::Stage::new(&dirs, &install, false, NAME, NAME, "0123456789abcdef", "20261216");
    stage.health_port = free_port();
    stage.metrics_port = free_port();
    let log = home.join("server.log");
    let mut children = Children { windows: false, install: install.clone(), dirs: dirs.clone(), log: log.clone(), child: None, starts: Vec::new() };
    let mut api = Curl { cacert: &dirs.server_certificate(), port: ragon_remote_node::control_plane::CONTROL_PLANE_PORT, scratch: &home };
    let show = |what: &str| format!("{what}; log:\n{}", std::fs::read_to_string(&log).unwrap_or_default());

    // The first setup: the owner on the confined first start, then the supervised start.
    let token = setup::control_plane(&stage, &mut api, &mut children, confine::prove).unwrap_or_else(|e| panic!("{}", show(&e.0)));
    assert_eq!(children.starts, ["supervised", "first", "supervised"]);
    assert_eq!(setup::read_kept(&dirs, setup::ADMIN_TOKEN).unwrap().as_deref(), Some(token.as_str()));
    assert!(management::first_setup(&mut api, &confine::prove(&install.join(program_name(false))).unwrap(), "ragon-x", "Pw-1aA!-pw-1aA!").is_err(), "the owner is made once");
    let user = management::owner_id(&mut api, &token).unwrap_or_else(|e| panic!("{}", show(&e.0)));
    assert!(!management::setup_key(&mut api, &token, "laptop", 10, false).unwrap().is_empty());

    // A rerun: the supervised start answers with its owner (the store key was kept), the token is
    // renewed, the old one deleted, and no first start happens.
    children.starts.clear();
    let renewed = setup::control_plane(&stage, &mut api, &mut children, confine::prove).unwrap_or_else(|e| panic!("{}", show(&e.0)));
    assert_eq!(children.starts, ["supervised"]);
    assert_ne!(renewed, token);
    assert_eq!(management::owner_id(&mut api, &renewed).unwrap(), user);
    assert!(management::peers(&mut api, &token).is_none(), "the old token was deleted");
    assert_eq!(management::peers(&mut api, &renewed), Some(Vec::new()));

    drop(children);
    let _ = std::fs::remove_dir_all(&home);
}

/// Box row W7-3a (scratch/reports/rel11-win3-proofs.md): the setup stage on Windows, with the real
/// server behind the real firewall blocks the install makes for its confined descriptor, the
/// node CA's certificate (no openssl on Windows) and Windows' own curl.exe as the transport.
#[cfg(windows)]
mod box_proof {
    use super::*;
    use ragon_remote_node::ca;
    use ragon_supervisor::sidecar::{Descriptor, Folders, Policy, Settings, Tier};
    use ragon_supervisor::sidecar_run::firewall_rules;

    const SERVICE: &str = "ragon-w73-proof";
    const ROOT: &str = r"C:\rfp\w73";
    const DESCRIPTOR: &str = include_str!("../../supervisor/sidecars/netbird-server.json");
    const POLICY: &str = include_str!("../../supervisor/sidecars/policy.json");

    fn folders() -> Folders {
        Folders { install: Path::new(ROOT).join("install"), data_root: Path::new(ROOT).join("data"), state: Path::new(ROOT).join("data").join("node") }
    }

    /// The rules the install makes for the control plane (switched off, as before `remote setup`).
    fn rules() -> Vec<ragon_supervisor::firewall::SidecarRule> {
        let d = Descriptor::parse(DESCRIPTOR, "netbird-server.json").unwrap();
        let policy = Policy::parse(POLICY, "policy.json").unwrap();
        let settings = Settings::parse("{}", "sidecars.json").unwrap();
        firewall_rules(&[d.plan(&policy, &settings, Tier::Small, &folders()).unwrap()])
    }

    /// Takes the rules and the folders away, whatever the test did.
    struct Cleanup;

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = ragon_supervisor::firewall::remove(SERVICE);
            let _ = std::fs::remove_dir_all(ROOT);
        }
    }

    #[test]
    #[ignore = "W7-3a box proof: elevated Windows, NETBIRD_SERVER_BIN = the windows/amd64 netbird-server.exe; makes and removes firewall rules"]
    fn w7_3a_the_setup_stage_makes_the_owner_behind_the_real_firewall_and_a_rerun_renews() {
        let _turn = port_turn();
        let binary = PathBuf::from(std::env::var_os("NETBIRD_SERVER_BIN").expect("NETBIRD_SERVER_BIN names netbird-server.exe"));
        assert!(!Path::new(ROOT).exists(), "{ROOT} is left from an earlier run: remove it first");
        assert!(TcpListener::bind(("0.0.0.0", ragon_remote_node::control_plane::CONTROL_PLANE_PORT)).is_ok(), "port 33073 is taken");
        let _cleanup = Cleanup;
        let f = folders();
        std::fs::create_dir_all(&f.install).unwrap();
        let program = f.install.join(program_name(true));
        std::fs::copy(&binary, &program).unwrap();
        let dirs = RemoteDirs::windows(&f.data_root);
        // The installer makes these (interface I2); the proof stands in for it.
        std::fs::create_dir_all(&dirs.state).unwrap();
        std::fs::create_dir_all(&dirs.server).unwrap();

        // Unconfined, the stage refuses before any start.
        let mut children = Children { windows: true, install: f.install.clone(), dirs: dirs.clone(), log: Path::new(ROOT).join("server.log"), child: None, starts: Vec::new() };
        let ca_file = ca::ca_certificate(&dirs);
        let mut api = Curl { cacert: &ca_file, port: ragon_remote_node::control_plane::CONTROL_PLANE_PORT, scratch: &f.data_root };
        let stage = setup::Stage::new(&dirs, &f.install, true, NAME, NAME, "0123456789abcdef", "20261217");
        let refused = setup::control_plane(&stage, &mut api, &mut children, confine::prove).unwrap_err();
        println!("W7-3a: before the rules: {}", refused.0);
        assert!(children.starts.is_empty(), "nothing starts unconfined");

        ragon_supervisor::firewall::apply_sidecars(SERVICE, &rules()).unwrap();
        ca::ensure(&dirs, &[NAME]).unwrap();
        let (crt, key) = ca::issue(&dirs, "control-plane", &[NAME]).unwrap();
        std::fs::copy(&crt, dirs.server_certificate()).unwrap();
        std::fs::copy(&key, dirs.server_key()).unwrap();

        let log = Path::new(ROOT).join("server.log");
        let show = |what: &str| format!("{what}; log:\n{}", std::fs::read_to_string(&log).unwrap_or_default());
        let token = setup::control_plane(&stage, &mut api, &mut children, confine::prove).unwrap_or_else(|e| panic!("{}", show(&e.0)));
        assert_eq!(children.starts, ["supervised", "first", "supervised"]);
        println!("W7-3a: first setup: starts {:?}, token kept in {}", children.starts, dirs.state.join(setup::ADMIN_TOKEN).display());
        assert!(!management::setup_key(&mut api, &token, "laptop", 10, false).unwrap().is_empty());

        children.starts.clear();
        let renewed = setup::control_plane(&stage, &mut api, &mut children, confine::prove).unwrap_or_else(|e| panic!("{}", show(&e.0)));
        assert_eq!(children.starts, ["supervised"], "a rerun has no first start");
        assert_ne!(renewed, token);
        assert!(management::peers(&mut api, &token).is_none(), "the old token was deleted");
        assert_eq!(management::peers(&mut api, &renewed), Some(Vec::new()));
        println!("W7-3a: rerun: starts {:?}, token renewed, old token refused", children.starts);
        drop(children);
    }
}
