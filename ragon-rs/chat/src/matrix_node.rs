//! Native Matrix processes follow the local NetBird watcher. Only the watcher supplies the
//! enrolled address and DNS identity. A disconnect or address change reaps the old child first.
use std::{
    io,
    net::Ipv4Addr,
    num::NonZeroU16,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::{Router, http::StatusCode, routing::get};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    process::Command,
    sync::watch,
};

use crate::{
    cli::Environment, matrix::MatrixApi, matrix_sidecar::MatrixSidecar, store::MatrixConfig,
};

/// EX_CONFIG: the service is installed but its enrollment files are absent.
pub(crate) const NOT_CONFIGURED: i32 = 78;
/// What `/status` says while nobody has set the service up; `ragon pair matrix` reads it.
pub const AWAITING_SETUP: &str = "not configured";
const SETUP_REPORTED: &str = ".matrix-awaiting-setup";
const PERIOD: Duration = Duration::from_secs(2);
/// Polls in a row that find no enrollment before a running service is stopped for it.
const MISSES: u32 = 3;

pub(crate) fn matches(args: &[String]) -> bool {
    args.first().is_some_and(|s| s == "serve") && args.get(1).is_some_and(|s| s == "--matrix-node")
}

#[derive(Clone)]
enum Service {
    Bridge,
    Homeserver(PathBuf),
}

#[derive(Clone)]
pub(crate) struct Args {
    service: Service,
    health: u16,
    pub(super) data: PathBuf,
    state: PathBuf,
}

impl Args {
    pub fn parse(args: &[String]) -> Result<Self, &'static str> {
        let [_, _, kind, health, data, state, tail @ ..] = args else {
            return Err("Missing Matrix node arguments");
        };
        let health = health
            .parse::<NonZeroU16>()
            .map_err(|_| "Invalid Matrix port")?
            .get();
        let service = match (kind.as_str(), tail) {
            ("bridge", []) => Service::Bridge,
            ("homeserver", [program]) if Path::new(program).is_absolute() => {
                Service::Homeserver(program.into())
            }
            _ => return Err("Invalid Matrix service arguments"),
        };
        if !Path::new(data).is_absolute() || !Path::new(state).is_absolute() {
            return Err("Matrix needs absolute service paths");
        }
        Ok(Self {
            service,
            health,
            data: data.into(),
            state: Path::new(state).join("sidecars-state.json"),
        })
    }

    fn provisioned(&self) -> io::Result<bool> {
        let files: &[&str] = match self.service {
            Service::Bridge => &["matrix.json"],
            Service::Homeserver(_) => &["tls.crt", "tls.key", "registration-token"],
        };
        for file in files {
            match self.data.join(file).metadata() {
                Ok(m) if m.is_file() => (),
                Ok(_) => return Err(io::Error::other("Expected a Matrix setup file")),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Peer {
    ip: Ipv4Addr,
    name: String,
    client_port: u16,
}

impl Peer {
    fn parse(body: &Value, client_port: u16) -> Option<Self> {
        if body["overlay_up"].as_bool() != Some(true) {
            return None;
        }
        let ip: Ipv4Addr = body["overlay_ip"].as_str()?.parse().ok()?;
        // Ragon enrolls NetBird clients in the RFC 6598 shared-address network.
        let [a, b, _, _] = ip.octets();
        let name = body["overlay_name"].as_str()?;
        if a != 100
            || !(64..128).contains(&b)
            || name.len() > 253
            || !name.contains('.')
            || name.parse::<Ipv4Addr>().is_ok()
            || !name.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return None;
        }
        Some(Self {
            ip,
            name: name.to_ascii_lowercase(),
            client_port,
        })
    }
}

fn running_port(cards: &Value, id: &str, name: &str) -> Option<NonZeroU16> {
    let card = cards.as_array()?.iter().find(|c| c["id"] == id)?;
    if card["enabled"] != true || card["state"] != "running" || card["bind"] != "loopback" {
        return None;
    }
    NonZeroU16::new(u16::try_from(card["ports"][name].as_u64()?).ok()?)
}

async fn peer(args: &Args, http: &reqwest::Client) -> Option<Peer> {
    let cards: Value = serde_json::from_slice(&tokio::fs::read(&args.state).await.ok()?).ok()?;
    let port = running_port(&cards, "netbird", "status")?;
    let client_port = match args.service {
        Service::Bridge => running_port(&cards, "matrix-homeserver", "client")?.get(),
        Service::Homeserver(_) => args.health,
    };
    let url = format!("http://{}:{port}/status", Ipv4Addr::LOCALHOST);
    let mut res = http.get(url).send().await.ok()?;
    if res.status() != StatusCode::OK {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 4096 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Peer::parse(&serde_json::from_slice(&bytes).ok()?, client_port)
}

#[derive(Clone, Copy)]
struct Status {
    healthy: bool,
    detail: &'static str,
}

impl Status {
    fn up(detail: &'static str) -> Self {
        Self {
            healthy: true,
            detail,
        }
    }
}

async fn listener(socket: TcpListener, status: watch::Receiver<Status>) -> io::Result<()> {
    let health = status.clone();
    let app = Router::new()
        .route(
            "/healthz",
            get(move || {
                let ok = health.borrow().healthy;
                async move {
                    if ok {
                        StatusCode::OK
                    } else {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                }
            }),
        )
        .route(
            "/status",
            get(move || {
                let detail = status.borrow().detail;
                async move { axum::Json(json!({"detail": detail})) }
            }),
        );
    axum::serve(socket, app).await
}

async fn ready<F: Future<Output = Option<Peer>>>(
    args: &Args,
    discover: &impl Fn() -> F,
    detail: &watch::Sender<Status>,
) -> io::Result<Peer> {
    loop {
        if !args.provisioned()? {
            detail.send_replace(Status::up(AWAITING_SETUP));
        } else if let Some(peer) = discover().await {
            if let Service::Bridge = args.service {
                let config = MatrixConfig::load(&args.data)
                    .ok_or_else(|| io::Error::other("Invalid Matrix configuration"))?;
                if !config.server_name.eq_ignore_ascii_case(&peer.name) {
                    return Err(io::Error::other(
                        "Matrix enrollment does not match the NetBird name",
                    ));
                }
                let api = MatrixApi::on_overlay(&config, peer.ip.into(), Some(peer.client_port))
                    .map_err(|e| io::Error::other(e.to_string()))?;
                let who = api
                    .request(
                        reqwest::Method::GET,
                        "/_matrix/client/v3/account/whoami",
                        None,
                        PERIOD,
                    )
                    .await;
                if who.is_ok_and(|v| v["user_id"].as_str() == Some(&config.user_id)) {
                    return Ok(peer);
                }
                detail.send_replace(Status::up("waiting for the private homeserver"));
            } else {
                return Ok(peer);
            }
        } else {
            detail.send_replace(Status::up(match args.service {
                Service::Bridge => "waiting for NetBird or the homeserver",
                Service::Homeserver(_) => "waiting for NetBird",
            }));
        }
        tokio::time::sleep(PERIOD).await;
    }
}

async fn changed<F: Future<Output = Option<Peer>>>(
    args: &Args,
    discover: &impl Fn() -> F,
    current: &Peer,
) {
    // One failed look (a state file read while it is rewritten, a status call that timed out) is not
    // a lost enrollment: killing a running homeserver for it would restart it for nothing. A different
    // identity or missing setup files change it at once; only no answer waits for `MISSES` in a row.
    let mut missed = 0;
    loop {
        tokio::time::sleep(PERIOD).await;
        if !matches!(args.provisioned(), Ok(true)) {
            return;
        }
        match discover().await {
            Some(seen) if &seen == current => missed = 0,
            Some(_) => return,
            None => {
                missed += 1;
                if missed >= MISSES {
                    return;
                }
            }
        }
    }
}

/// The supervisor has already seen a healthy waiting state. Maintain that liveness through the
/// descriptor's child-start deadline, but never mask a failed probe after the child was ready.
async fn monitor(
    args: &Args,
    current: &Peer,
    heartbeat: watch::Receiver<Option<tokio::time::Instant>>,
    status: &watch::Sender<Status>,
) {
    let (seconds, starting, active) = match args.service {
        Service::Bridge => (90, "starting Matrix bridge", "Matrix bridge on NetBird"),
        Service::Homeserver(_) => (
            120,
            "starting Matrix homeserver",
            "private homeserver on NetBird",
        ),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut seen_ready = false;
    loop {
        let ok = match args.service {
            Service::Bridge => heartbeat
                .borrow()
                .is_some_and(|last| last.elapsed() < 3 * PERIOD),
            Service::Homeserver(_) => matches!(
                tokio::time::timeout(
                    Duration::from_secs(1),
                    TcpStream::connect((current.ip, args.health))
                )
                .await,
                Ok(Ok(_))
            ),
        };
        seen_ready |= ok;
        status.send_replace(probe_status(ok, seen_ready, deadline, starting, active));
        tokio::time::sleep(PERIOD).await;
    }
}

fn probe_status(
    ok: bool,
    seen_ready: bool,
    deadline: tokio::time::Instant,
    starting: &'static str,
    active: &'static str,
) -> Status {
    if ok {
        Status::up(active)
    } else if !seen_ready && tokio::time::Instant::now() < deadline {
        Status::up(starting)
    } else {
        Status {
            healthy: false,
            detail: "Matrix readiness probe failed",
        }
    }
}

async fn service(
    args: &Args,
    environment: &Environment,
    current: &Peer,
    heartbeat: crate::matrix_sidecar::Heartbeat,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) -> io::Result<i32> {
    match &args.service {
        Service::Homeserver(program) => {
            let mut child = Command::from(ragon_safegit::programs::given(program)?.into_program()?)
                .kill_on_drop(true)
                .env("TUWUNEL_ADDRESS", current.ip.to_string())
                .env("TUWUNEL_SERVER_NAME", &current.name)
                .env("TUWUNEL_PORT", args.health.to_string())
                .spawn()?;
            tokio::select! {
                exit = child.wait() => Ok(exit?.code().unwrap_or(1)),
                _ = &mut stop => { child.kill().await?; Ok(0) }
            }
        }
        Service::Bridge => {
            let sidecar = MatrixSidecar::managed(
                args.data.clone(),
                current.ip.into(),
                current.client_port,
                heartbeat,
            );
            sidecar.serve_scoped(environment.clone(), stop).await
        }
    }
}

async fn drive(args: Args, environment: &Environment) -> io::Result<i32> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PERIOD)
        .build()
        .map_err(io::Error::other)?;
    drive_with_peer(&args, environment, || peer(&args, &http)).await
}

async fn drive_with_peer<F: Future<Output = Option<Peer>>>(
    args: &Args,
    environment: &Environment,
    discover: impl Fn() -> F,
) -> io::Result<i32> {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, args.health))
        .await
        .map_err(|err| crate::listener_error(args.health, err))?;
    let (status, rx) = watch::channel(Status::up("waiting for NetBird"));
    tokio::select! {
        result = listener(socket, rx) => result.map(|()| 0),
        result = lifecycle(args, environment, &status, &discover) => result,
    }
}

async fn lifecycle<F: Future<Output = Option<Peer>>>(
    args: &Args,
    environment: &Environment,
    status: &watch::Sender<Status>,
    discover: &impl Fn() -> F,
) -> io::Result<i32> {
    loop {
        // A fleet with a configuration hold stops at EX_CONFIG. Older fleets retry it;
        // report once per enrollment gap, then answer /status until setup is complete.
        let reported = args.data.join(SETUP_REPORTED);
        if !args.provisioned()? {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&reported)
            {
                Ok(_) => {
                    eprintln!("Matrix is not configured");
                    return Ok(NOT_CONFIGURED);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        status.send_replace(Status::up("waiting for NetBird"));
        let current = ready(args, discover, status).await?;
        match std::fs::remove_file(&reported) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let (tx, rx) = watch::channel(None);
        let (stop, cancelled) = tokio::sync::oneshot::channel();
        let running = service(args, environment, &current, tx, cancelled);
        tokio::pin!(running);
        tokio::select! {
            result = &mut running => {
                let code = result?;
                if code != NOT_CONFIGURED || args.provisioned()? { return Ok(code); }
            }
            () = changed(args, discover, &current) => {
                let _ = stop.send(());
                running.await?;
            }
            () = monitor(args, &current, rx, status) => unreachable!(),
        }
    }
}

pub(crate) async fn run(argv: &[String], environment: Environment) -> i32 {
    let result = match Args::parse(argv) {
        Ok(args) => drive(args, &environment).await,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    result.unwrap_or_else(|e| {
        eprintln!("Matrix sidecar: {e}");
        1
    })
}

/// `/folder` as a path that is absolute on this system: Windows wants a drive before it.
#[cfg(test)]
pub(crate) fn absolute(word: &str) -> String {
    if cfg!(windows) && word.starts_with('/') { format!("C:{word}") } else { word.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Environment, run_cli};

    fn observed(ip: Ipv4Addr) -> Value {
        json!({"overlay_up":true,"overlay_ip":ip,"overlay_name":"matrix.invalid"})
    }

    #[tokio::test]
    async fn an_unconfigured_inner_bridge_exits_before_opening_a_listener() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().display().to_string();
        let args = [
            "serve",
            "--matrix-sidecar",
            "6168",
            &data,
            &Ipv4Addr::new(100, 64, 0, 1).to_string(),
        ]
        .map(str::to_owned);
        let env = Environment {
            codex_home: tmp.path().into(),
            home: tmp.path().into(),
            ragon: tmp.path().join("unused"),
            accounts: None,
        };
        assert_eq!(run_cli(&args, env).await, NOT_CONFIGURED);
        assert!(tmp.path().read_dir().unwrap().next().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn homeserver_gets_its_full_start_grace_but_no_second_grace_after_readiness() {
        let address = Ipv4Addr::LOCALHOST;
        // Bound but not listening: every connection is refused, and no other process can take the
        // port before the homeserver opens it.
        let homeserver = tokio::net::TcpSocket::new_v4().unwrap();
        homeserver.bind((address, 0).into()).unwrap();
        let port = homeserver.local_addr().unwrap().port();
        let args = Args {
            service: Service::Homeserver("server".into()),
            health: port,
            data: PathBuf::new(),
            state: PathBuf::new(),
        };
        let peer = Peer {
            ip: address,
            name: "matrix.invalid".into(),
            client_port: port,
        };
        let (_tx, heartbeat) = watch::channel(None);
        let (status, mut reports) = watch::channel(Status::up("waiting"));
        let start = tokio::time::Instant::now();
        let check = async {
            // Every real TCP probe before the deadline fails while the database is opening.
            loop {
                reports.changed().await.unwrap();
                let report = *reports.borrow_and_update();
                if !report.healthy {
                    break;
                }
                assert_eq!(report.detail, "starting Matrix homeserver");
                tokio::time::advance(PERIOD).await;
            }
            assert!(start.elapsed() >= Duration::from_secs(120));
            assert!(start.elapsed() < Duration::from_secs(124));
            let backend = homeserver.listen(16).unwrap();
            // The paused clock jumps over the probe's timeout whenever the operating system has
            // not reported the connect yet, so on a loaded machine any number of probes can fail.
            // A probe that has to succeed gets its real second.
            tokio::time::resume();
            let mut ready = false;
            for _ in 0..30 {
                reports.changed().await.unwrap();
                if reports.borrow_and_update().detail == "private homeserver on NetBird" {
                    ready = true;
                    break;
                }
            }
            assert!(ready, "no probe reached the listener");
            tokio::time::pause();
            drop(backend);
            reports.changed().await.unwrap();
            assert!(!reports.borrow().healthy);
        };
        tokio::select! {
            () = monitor(&args, &peer, heartbeat, &status) => panic!("monitor stopped"),
            () = check => (),
        }
    }

    /// The other half of the rule: a homeserver that answered and then stopped is reported at once,
    /// although its start grace is still running.
    #[tokio::test]
    async fn a_homeserver_lost_inside_its_start_grace_is_reported_at_once() {
        let address = Ipv4Addr::LOCALHOST;
        let homeserver = TcpListener::bind((address, 0)).await.unwrap();
        let port = homeserver.local_addr().unwrap().port();
        let args = Args {
            service: Service::Homeserver("server".into()),
            health: port,
            data: PathBuf::new(),
            state: PathBuf::new(),
        };
        let peer = Peer {
            ip: address,
            name: "matrix.invalid".into(),
            client_port: port,
        };
        let (_tx, heartbeat) = watch::channel(None);
        let (status, mut reports) = watch::channel(Status::up("waiting"));
        let check = async {
            reports
                .wait_for(|report| report.detail == "private homeserver on NetBird")
                .await
                .unwrap();
            drop(homeserver);
            reports.changed().await.unwrap();
            let report = *reports.borrow();
            assert!(!report.healthy, "still {}", report.detail);
        };
        tokio::select! {
            () = monitor(&args, &peer, heartbeat, &status) => panic!("monitor stopped"),
            done = tokio::time::timeout(Duration::from_secs(60), check) => done.expect("no report within the start grace"),
        }
    }

    #[test]
    fn only_a_connected_enrolled_address_and_dns_identity_are_usable() {
        let mut good = observed(Ipv4Addr::new(100, 64, 0, 1));
        assert!(Peer::parse(&good, 8448).is_some());
        for ip in [
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::new(192, 168, 1, 1),
        ] {
            assert!(Peer::parse(&observed(ip), 8448).is_none());
        }
        good["overlay_up"] = false.into();
        assert!(Peer::parse(&good, 8448).is_none());
        good["overlay_up"] = true.into();
        good["overlay_name"] = "bad/path.invalid".into();
        assert!(Peer::parse(&good, 8448).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn unconfigured_service_waits_and_reaps_the_child_on_rebind_and_disconnect() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let first = Ipv4Addr::new(100, 64, 0, 8);
        let second = Ipv4Addr::new(100, 64, 0, 9);
        let (updates, state) = watch::channel(observed(first));
        let nb = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let nb_port = nb.local_addr().unwrap().port();
        let app = Router::new().route(
            "/status",
            get(move || {
                let state = state.borrow().clone();
                async move { axum::Json(state) }
            }),
        );
        let watcher = tokio::spawn(axum::serve(nb, app).into_future());
        let state_file = tmp.path().join("sidecars-state.json");
        fs::write(&state_file, json!([{"id":"netbird","bind":"loopback","state":"running","enabled":true,"ports":{"status":nb_port}}]).to_string()).unwrap();
        let script = tmp.path().join("server");
        fs::write(&script, "#!/bin/sh\nprintf '%s %s %s\\n' \"$$\" \"$TUWUNEL_ADDRESS\" \"$TUWUNEL_SERVER_NAME\" >> \"$0.log\"\nexec sleep 90\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let health = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let args = Args {
            service: Service::Homeserver(script),
            health,
            data: tmp.path().into(),
            state: state_file,
        };
        let environment = Environment {
            home: tmp.path().join("web"),
            codex_home: tmp.path().join("web/.ragon"),
            ragon: tmp.path().join("unused"),
            accounts: None,
        };
        assert_eq!(
            drive(args.clone(), &environment).await.unwrap(),
            NOT_CONFIGURED
        );
        let node = tokio::spawn(async move { drive(args, &environment).await });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let status = format!("http://{}:{health}/status", Ipv4Addr::LOCALHOST);
        let starts = tmp.path().join("server.log");
        let until = async {
            loop {
                if let Ok(resp) = http.get(&status).send().await {
                    if resp.json::<Value>().await.unwrap()["detail"] == "not configured" {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            let versions = format!(
                "http://{}:{health}/_matrix/client/versions",
                Ipv4Addr::LOCALHOST
            );
            assert_eq!(
                http.get(&versions).send().await.unwrap().status(),
                StatusCode::NOT_FOUND
            );
            assert!(!starts.exists());
            for file in ["tls.crt", "tls.key", "registration-token"] {
                fs::write(tmp.path().join(file), "fixture").unwrap();
            }
            for (index, addr) in [first, second].into_iter().enumerate() {
                let text = loop {
                    let text = fs::read_to_string(&starts).unwrap_or_default();
                    if text.lines().count() > index {
                        break text;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                };
                assert!(!tmp.path().join(SETUP_REPORTED).exists());
                assert_eq!(
                    http.get(&versions).send().await.unwrap().status(),
                    StatusCode::NOT_FOUND
                );
                // RocksDB has not opened a socket. W9 already saw the waiting 200, so
                // keep the same listener healthy beyond its three missed probes (6 seconds).
                if index == 0 {
                    for _ in 0..7 {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        let health_url = format!("http://{}:{health}/healthz", Ipv4Addr::LOCALHOST);
                        assert_eq!(
                            http.get(health_url).send().await.unwrap().status(),
                            StatusCode::OK
                        );
                        assert_eq!(
                            http.get(&status)
                                .send()
                                .await
                                .unwrap()
                                .json::<Value>()
                                .await
                                .unwrap()["detail"],
                            "starting Matrix homeserver"
                        );
                    }
                }
                let line = text.lines().nth(index).unwrap();
                assert!(line.ends_with(&format!(" {addr} matrix.invalid")));
                let pid: u32 = line.split_whitespace().next().unwrap().parse().unwrap();
                updates.send_replace(if index == 0 {
                    observed(second)
                } else {
                    json!({"overlay_up":false})
                });
                while Path::new(&format!("/proc/{pid}")).exists() {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            }
        };
        let result = tokio::time::timeout(Duration::from_secs(30), until).await;
        node.abort();
        watcher.abort();
        result.unwrap();
    }
    #[tokio::test]
    async fn bridge_health_and_status_survive_activation_and_report_a_lost_identity() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        // The reserved DNS name has no public resolution. Only the supplied
        // address and CA can reach this loopback TLS stand-in.
        let name = "matrix.invalid";
        let dir = tempfile::tempdir().unwrap();
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        // Distinguish the issuer from the leaf so OpenSSL can build the private CA chain.
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Matrix test CA");
        let ca =
            rcgen::CertifiedIssuer::self_signed(ca_params, rcgen::KeyPair::generate().unwrap())
                .unwrap();
        let server_key = rcgen::KeyPair::generate().unwrap();
        let leaf = rcgen::CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .signed_by(&server_key, &ca)
            .unwrap();
        std::fs::write(dir.path().join("server.pem"), leaf.pem()).unwrap();
        std::fs::write(dir.path().join("server.key"), server_key.serialize_pem()).unwrap();
        let ca_file = dir.path().join("ca.pem");
        std::fs::write(&ca_file, ca.pem()).unwrap();
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let tls = ragon_web_server::tls::load(dir.path()).unwrap().unwrap();
        let server = ragon_web_server::tls::SniffingListener::new(listener, tls).unwrap();

        // The first whoami admits the enrolled peer. Delay the adapter's own startup check
        // until after three supervisor probes, then independently revoke the bot identity.
        let calls = Arc::new(AtomicUsize::new(0));
        let activate = Arc::new(tokio::sync::Notify::new());
        let (identity, valid) = watch::channel(true);
        let app = Router::new().route(
            "/_matrix/client/v3/account/whoami",
            get({
                let calls = calls.clone();
                let activate = activate.clone();
                move || {
                    let call = calls.fetch_add(1, Ordering::SeqCst);
                    let activate = activate.clone();
                    let valid = *valid.borrow();
                    async move {
                        if call == 1 {
                            activate.notified().await;
                        }
                        axum::Json(json!({"user_id": if valid { "fixture" } else { "revoked" }}))
                    }
                }
            }),
        );
        let serving = tokio::spawn(axum::serve(server, app).into_future());
        let data = dir.path().join("bridge-matrix");
        std::fs::create_dir(&data).unwrap();
        std::fs::write(
            MatrixConfig::path(&data),
            serde_json::json!({
                "server_name": name, "homeserver": format!("https://{name}:1"), "ca_file":ca_file,
                "user_id":"fixture", "access_token":"fixture"
            })
            .to_string(),
        )
        .unwrap();
        let mut missing_ca = MatrixConfig::load(&data).unwrap();
        missing_ca.ca_file.clear();
        assert!(
            MatrixApi::on_overlay(&missing_ca, Ipv4Addr::LOCALHOST.into(), Some(port)).is_err()
        );
        let home = dir.path().join("web");
        let environment = crate::cli::Environment {
            codex_home: home.join(".ragon"),
            home,
            ragon: dir.path().join("no-launcher-installed"),
            accounts: Some(false),
        };

        let health = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let args = Args {
            service: Service::Bridge,
            data,
            health,
            state: dir.path().join("node"),
        };
        let (enroll, enrolled) = watch::channel(None);
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(PERIOD)
            .build()
            .unwrap();
        let base = format!("http://{}:{health}", Ipv4Addr::LOCALHOST);
        let healthz = format!("{base}/healthz");
        let status = format!("{base}/status");
        let detail = async || {
            http.get(&status)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()["detail"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let check = async {
            while http.get(&healthz).send().await.is_err() {
                tokio::task::yield_now().await;
            }
            assert_eq!(detail().await, "waiting for NetBird or the homeserver");
            enroll.send_replace(Some(Peer {
                ip: Ipv4Addr::LOCALHOST,
                name: name.into(),
                client_port: port,
            }));
            while calls.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            for _ in 0..4 {
                assert_eq!(
                    http.get(&healthz).send().await.unwrap().status(),
                    StatusCode::OK
                );
                assert_eq!(detail().await, "starting Matrix bridge");
                tokio::time::sleep(PERIOD).await;
            }
            activate.notify_one();
            while detail().await != "Matrix bridge on NetBird" {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            assert_eq!(
                http.get(&healthz).send().await.unwrap().status(),
                StatusCode::OK
            );
            identity.send_replace(false);
            while http.get(&healthz).send().await.unwrap().status() == StatusCode::OK {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            assert_eq!(
                http.get(&healthz).send().await.unwrap().status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
            enroll.send_replace(None);
            while detail().await != "waiting for NetBird or the homeserver" {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            assert_eq!(
                http.get(&healthz).send().await.unwrap().status(),
                StatusCode::OK
            );
        };
        tokio::select! {
            result = drive_with_peer(&args, &environment, || std::future::ready(enrolled.borrow().clone())) => panic!("bridge stopped: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(40), check) => result.unwrap(),
        }
        serving.abort();
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| absolute(word)).collect()
    }

    #[test]
    fn only_serve_matrix_node_selects_the_node_service() {
        assert!(matches(&words(&["serve", "--matrix-node"])));
        assert!(matches(&words(&["serve", "--matrix-node", "bridge"])));
        assert!(!matches(&words(&["serve"])));
        assert!(!matches(&words(&["serve", "--matrix"])));
        assert!(!matches(&words(&["--matrix-node", "serve"])));
        assert!(!matches(&[]));
    }

    #[test]
    fn the_node_arguments_name_a_service_a_port_and_absolute_folders() {
        let ok = Args::parse(&words(&["serve", "--matrix-node", "bridge", "8448", "/d", "/s"])).unwrap();
        assert_eq!((ok.health, ok.data.clone(), ok.state.clone()), (8448, absolute("/d").into(), absolute("/s/sidecars-state.json").into()));
        let home = Args::parse(&words(&["serve", "--matrix-node", "homeserver", "1", "/d", "/s", "/bin/hs"])).unwrap();
        assert_eq!(home.health, 1);
        assert!(matches!(home.service, Service::Homeserver(ref p) if *p == PathBuf::from(absolute("/bin/hs"))));
        let err = |list: &[&str]| Args::parse(&words(list)).err();
        assert_eq!(err(&["serve", "--matrix-node", "bridge", "8448", "/d"]), Some("Missing Matrix node arguments"));
        assert_eq!(err(&[]), Some("Missing Matrix node arguments"));
        for port in ["0", "65536", "-1", "x", ""] {
            assert_eq!(err(&["serve", "--matrix-node", "bridge", port, "/d", "/s"]), Some("Invalid Matrix port"), "{port:?}");
        }
        for bad in [
            &["serve", "--matrix-node", "bridge", "1", "/d", "/s", "extra"][..],
            &["serve", "--matrix-node", "homeserver", "1", "/d", "/s"],
            &["serve", "--matrix-node", "homeserver", "1", "/d", "/s", "relative/hs"],
            &["serve", "--matrix-node", "homeserver", "1", "/d", "/s", "/hs", "x"],
            &["serve", "--matrix-node", "other", "1", "/d", "/s"],
        ] {
            assert_eq!(err(bad), Some("Invalid Matrix service arguments"), "{bad:?}");
        }
        assert_eq!(err(&["serve", "--matrix-node", "bridge", "1", "d", "/s"]), Some("Matrix needs absolute service paths"));
        assert_eq!(err(&["serve", "--matrix-node", "bridge", "1", "/d", "s"]), Some("Matrix needs absolute service paths"));
    }

    #[test]
    fn a_service_is_provisioned_only_when_every_one_of_its_files_is_a_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let args = |kind: &[&str]| {
            let mut list = vec!["serve", "--matrix-node", kind[0], "1", tmp.path().to_str().unwrap(), "/s"];
            list.extend_from_slice(&kind[1..]);
            Args::parse(&words(&list)).unwrap()
        };
        let bridge = args(&["bridge"]);
        let home = args(&["homeserver", "/hs"]);
        assert!(!bridge.provisioned().unwrap() && !home.provisioned().unwrap());
        std::fs::write(tmp.path().join("matrix.json"), "{}").unwrap();
        assert!(bridge.provisioned().unwrap());
        std::fs::write(tmp.path().join("tls.crt"), "").unwrap();
        std::fs::write(tmp.path().join("tls.key"), "").unwrap();
        assert!(!home.provisioned().unwrap(), "the registration token is still missing");
        std::fs::create_dir(tmp.path().join("registration-token")).unwrap();
        assert!(home.provisioned().is_err(), "a folder where a file belongs is an error, not absence");
        std::fs::remove_dir(tmp.path().join("registration-token")).unwrap();
        std::fs::write(tmp.path().join("registration-token"), "t").unwrap();
        assert!(home.provisioned().unwrap());
    }

    #[test]
    fn the_overlay_address_must_sit_in_the_enrolled_range_and_the_name_must_be_a_host_name() {
        let parse = |ip: [u8; 4], name: &str| Peer::parse(&json!({"overlay_up": true, "overlay_ip": Ipv4Addr::from(ip), "overlay_name": name}), 9);
        assert!(parse([100, 64, 0, 1], "a.b").is_some());
        assert!(parse([100, 127, 255, 254], "a.b").is_some());
        assert!(parse([100, 63, 0, 1], "a.b").is_none(), "just below the range");
        assert!(parse([100, 128, 0, 1], "a.b").is_none(), "just above the range");
        assert!(parse([101, 64, 0, 1], "a.b").is_none());
        let peer = parse([100, 64, 0, 1], "Node-1.Example.INVALID").unwrap();
        assert_eq!((peer.name.as_str(), peer.client_port, peer.ip), ("node-1.example.invalid", 9, Ipv4Addr::new(100, 64, 0, 1)));
        for bad in ["nodot", "", ".a", "a.", "a..b", "-a.b", "a-.b", "a.-b", "a_b.c", "a b.c", "1.2.3.4", "é.b"] {
            assert!(parse([100, 64, 0, 1], bad).is_none(), "{bad:?}");
        }
        let label = "a".repeat(63);
        assert!(parse([100, 64, 0, 1], &format!("{label}.b")).is_some());
        assert!(parse([100, 64, 0, 1], &format!("{}.b", "a".repeat(64))).is_none());
        let long = format!("{label}.{label}.{label}.{}", "a".repeat(61));
        assert_eq!(long.len(), 253);
        assert!(parse([100, 64, 0, 1], &long).is_some());
        assert!(parse([100, 64, 0, 1], &format!("{long}a")).is_none());
        for body in [json!({}), json!({"overlay_up": "true", "overlay_ip": "100.64.0.1", "overlay_name": "a.b"}), json!({"overlay_up": true, "overlay_ip": "nope", "overlay_name": "a.b"}), json!({"overlay_up": true, "overlay_ip": "100.64.0.1"})] {
            assert!(Peer::parse(&body, 9).is_none(), "{body}");
        }
    }

    #[test]
    fn a_service_port_is_read_only_from_an_enabled_running_loopback_card() {
        let card = |extra: Value| {
            let mut c = json!({"id": "m", "enabled": true, "state": "running", "bind": "loopback", "ports": {"http": 8008}});
            for (k, v) in extra.as_object().unwrap() {
                c[k] = v.clone();
            }
            json!([{"id": "other", "enabled": true, "state": "running", "bind": "loopback", "ports": {"http": 1}}, c])
        };
        assert_eq!(running_port(&card(json!({})), "m", "http").map(NonZeroU16::get), Some(8008));
        assert_eq!(running_port(&card(json!({})), "other", "http").map(NonZeroU16::get), Some(1));
        for change in [json!({"enabled": false}), json!({"state": "stopped"}), json!({"bind": "all"}), json!({"ports": {"http": 0}}), json!({"ports": {"http": 70000}}), json!({"ports": {"http": "80"}}), json!({"ports": {}})] {
            assert_eq!(running_port(&card(change.clone()), "m", "http"), None, "{change}");
        }
        assert_eq!(running_port(&card(json!({})), "m", "other"), None);
        assert_eq!(running_port(&card(json!({})), "missing", "http"), None);
        assert_eq!(running_port(&json!({"m": {}}), "m", "http"), None, "a map is not a card list");
    }

    // Unix only: the stand-in homeserver is a shell script that logs each start. What it checks, the
    // handling of a missed probe, has no platform part.
    #[cfg(unix)]
    #[tokio::test]
    async fn one_failed_enrollment_probe_does_not_restart_the_running_homeserver() {
        use std::{fs, os::unix::fs::PermissionsExt, sync::atomic::{AtomicUsize, Ordering}};
        let tmp = tempfile::tempdir().unwrap();
        for file in ["tls.crt", "tls.key", "registration-token"] {
            fs::write(tmp.path().join(file), "fixture").unwrap();
        }
        let script = tmp.path().join("server");
        fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$$\" >> \"$0.log\"\nexec sleep 90\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let health = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap().port();
        let args = Args { service: Service::Homeserver(script.clone()), health, data: tmp.path().into(), state: tmp.path().join("sidecars-state.json") };
        let environment = Environment { home: tmp.path().join("web"), codex_home: tmp.path().join("web/.ragon"), ragon: tmp.path().join("unused"), accounts: None };
        let peer = Peer { ip: Ipv4Addr::new(100, 64, 0, 8), name: "matrix.invalid".into(), client_port: health };
        // The enrollment answers once to start, then misses one poll (a state file read mid-rewrite, a
        // status call that timed out), then answers again.
        let calls = AtomicUsize::new(0);
        let discover = || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready((n != 1).then(|| peer.clone()))
        };
        let log = tmp.path().join("server.log");
        let watch = async {
            tokio::time::sleep(Duration::from_secs(9)).await;
            let starts = fs::read_to_string(&log).unwrap_or_default().lines().count();
            assert_eq!(starts, 1, "a single missed probe must not kill and restart the homeserver");
        };
        tokio::select! {
            result = drive_with_peer(&args, &environment, discover) => panic!("the node stopped: {result:?}"),
            () = watch => {}
        }
        if let Ok(text) = fs::read_to_string(&log) {
            for pid in text.lines() {
                let _ = std::process::Command::new("kill").arg(pid).status();
            }
        }
    }
}
