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

use crate::{matrix::MatrixApi, store::MatrixConfig};

/// EX_CONFIG: the service is installed but its enrollment files are absent.
pub(crate) const NOT_CONFIGURED: i32 = 78;
const SETUP_REPORTED: &str = ".matrix-awaiting-setup";
const PERIOD: Duration = Duration::from_secs(2);

pub(crate) fn matches(args: &[String]) -> bool {
    args.first().is_some_and(|s| s == "serve") && args.get(1).is_some_and(|s| s == "--matrix-node")
}

#[derive(Clone, Copy)]
enum Service {
    Bridge,
    Homeserver,
}

#[derive(Clone)]
pub(crate) struct Args {
    service: Service,
    health: u16,
    data: PathBuf,
    state: PathBuf,
    program: PathBuf,
}

impl Args {
    pub fn parse(args: &[String]) -> Result<Self, &'static str> {
        let [_, _, kind, health, data, state, program] = args else {
            return Err("Missing Matrix node arguments");
        };
        let health = health
            .parse::<NonZeroU16>()
            .map_err(|_| "Invalid Matrix port")?
            .get();
        let service = match kind.as_str() {
            "bridge" => Service::Bridge,
            "homeserver" => Service::Homeserver,
            _ => return Err("Invalid Matrix service"),
        };
        if ![data, state, program]
            .iter()
            .all(|p| Path::new(p).is_absolute())
        {
            return Err("Matrix needs absolute service paths");
        }
        Ok(Self {
            service,
            health,
            data: data.into(),
            state: Path::new(state).join("sidecars-state.json"),
            program: program.into(),
        })
    }

    fn provisioned(&self) -> io::Result<bool> {
        let files: &[&str] = match self.service {
            Service::Bridge => &["matrix.json"],
            Service::Homeserver => &["tls.crt", "tls.key", "registration-token"],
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

    fn command(&self, peer: &Peer) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.kill_on_drop(true);
        match self.service {
            Service::Bridge => {
                cmd.args([
                    "chat",
                    "serve",
                    "--matrix-sidecar",
                    &self.health.to_string(),
                ])
                .arg(&self.data)
                .arg(std::net::SocketAddrV4::new(peer.ip, peer.client_port).to_string());
            }
            Service::Homeserver => {
                // Loopback at this port serves only I2 health. Matrix TLS binds the enrolled interface.
                cmd.env("TUWUNEL_ADDRESS", peer.ip.to_string())
                    .env("TUWUNEL_SERVER_NAME", &peer.name)
                    .env("TUWUNEL_PORT", self.health.to_string());
            }
        }
        cmd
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
        Service::Homeserver => args.health,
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

async fn listener(
    port: u16,
    detail: watch::Receiver<&'static str>,
    backend: Option<Ipv4Addr>,
) -> io::Result<()> {
    let probe = move || async move {
        if let Some(ip) = backend {
            let probe = TcpStream::connect((ip, port));
            if !matches!(
                tokio::time::timeout(Duration::from_secs(1), probe).await,
                Ok(Ok(_))
            ) {
                return StatusCode::SERVICE_UNAVAILABLE;
            }
        }
        StatusCode::OK
    };
    let app = Router::new().route("/healthz", get(probe)).route(
        "/status",
        get(move || {
            let value = *detail.borrow();
            async move { axum::Json(json!({"detail":value})) }
        }),
    );
    axum::serve(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?, app).await
}

async fn ready(
    args: &Args,
    http: &reqwest::Client,
    detail: &watch::Sender<&'static str>,
) -> io::Result<Peer> {
    loop {
        if !args.provisioned()? {
            detail.send_replace("not configured");
        } else if let Some(peer) = peer(args, http).await {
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
                detail.send_replace("waiting for the private homeserver");
            } else {
                return Ok(peer);
            }
        } else {
            detail.send_replace(match args.service {
                Service::Bridge => "waiting for NetBird or the homeserver",
                Service::Homeserver => "waiting for NetBird",
            });
        }
        tokio::time::sleep(PERIOD).await;
    }
}

async fn changed(args: &Args, http: &reqwest::Client, current: &Peer) {
    loop {
        tokio::time::sleep(PERIOD).await;
        if peer(args, http).await.as_ref() != Some(current)
            || !matches!(args.provisioned(), Ok(true))
        {
            return;
        }
    }
}

async fn drive(args: Args) -> io::Result<i32> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(PERIOD)
        .build()
        .map_err(io::Error::other)?;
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
        let (detail, rx) = watch::channel("waiting for NetBird");
        let current = tokio::select! {
            result = ready(&args, &http, &detail) => result?,
            result = listener(args.health, rx.clone(), None) => return result.map(|()| 0),
        };
        match std::fs::remove_file(&reported) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut child = args.command(&current).spawn()?;
        detail.send_replace("private homeserver on NetBird");
        let active_health = async {
            match args.service {
                Service::Homeserver => listener(args.health, rx, Some(current.ip)).await,
                Service::Bridge => std::future::pending().await, // The child serves authenticated health.
            }
        };
        tokio::select! {
            result = child.wait() => {
                let code = result?.code().unwrap_or(1);
                if code != NOT_CONFIGURED || args.provisioned()? { return Ok(code) }
            }
            result = active_health => return result.map(|()| 0),
            () = changed(&args, &http, &current) => { child.kill().await?; }
        }
    }
}

pub(crate) async fn run(argv: &[String]) -> i32 {
    let result = match Args::parse(argv) {
        Ok(args) => drive(args).await,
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
            service: Service::Homeserver,
            health,
            data: tmp.path().into(),
            state: state_file,
            program: script,
        };
        assert_eq!(drive(args.clone()).await.unwrap(), NOT_CONFIGURED);
        let node = tokio::spawn(drive(args));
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
}
