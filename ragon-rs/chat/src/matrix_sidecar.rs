//! Supervisor arguments and the local readiness probe for the Matrix-only bridge.

use std::{
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    time::Duration,
};

use axum::{Router, http::StatusCode, routing::get};

use crate::hub::{Inbound, Outbound};
use crate::matrix::{self, MatrixApi, MatrixError};
use crate::store::MatrixConfig;
use tokio::sync::mpsc;

pub(crate) type Heartbeat = tokio::sync::watch::Sender<Option<tokio::time::Instant>>;

pub(crate) struct MatrixSidecar {
    pub port: u16,
    heartbeat: Option<Heartbeat>,
    pub data_dir: PathBuf,
    pub overlay: IpAddr,
    client_port: Option<u16>,
}

impl MatrixSidecar {
    pub fn managed(
        data_dir: PathBuf,
        overlay: IpAddr,
        client_port: u16,
        heartbeat: Heartbeat,
    ) -> Self {
        Self {
            port: 0,
            data_dir,
            overlay,
            client_port: Some(client_port),
            heartbeat: Some(heartbeat),
        }
    }

    pub async fn serve_scoped(
        self,
        environment: crate::cli::Environment,
        stop: tokio::sync::oneshot::Receiver<()>,
    ) -> std::io::Result<i32> {
        // Dropping this enrollment's runtime cancels its hub, renderer and sync tasks before
        // the driver allows a new NetBird address to start. No second launcher or gate lookup.
        tokio::task::spawn_blocking(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            Ok(runtime.block_on(async {
                tokio::select! {
                    code = crate::cli::serve(&environment, Some(self)) => code,
                    _ = stop => 0,
                }
            }))
        })
        .await
        .map_err(std::io::Error::other)?
    }

    pub fn matches(args: &[String]) -> bool {
        args.first().is_some_and(|verb| verb == "serve")
            && args.get(1).is_some_and(|flag| flag == "--matrix-sidecar")
    }

    pub fn parse(args: &[String]) -> Result<Self, &'static str> {
        let [_, _, port, data_dir, overlay] = args else {
            return Err(
                "The Matrix sidecar needs its health port, data directory and NetBird address",
            );
        };
        let port = port
            .parse::<std::num::NonZeroU16>()
            .map_err(|_| "Invalid Matrix health port")?
            .get();
        let data_dir = PathBuf::from(data_dir);
        if !data_dir.is_absolute() {
            return Err("The Matrix data directory must be absolute");
        }
        let (overlay, client_port) = match overlay.parse::<std::net::SocketAddr>() {
            Ok(addr) if addr.port() != 0 => (addr.ip(), Some(addr.port())),
            _ => (
                overlay
                    .parse::<IpAddr>()
                    .map_err(|_| "NetBird has no usable address")?,
                None,
            ),
        };
        let overlay = overlay.to_canonical();
        if overlay.is_unspecified()
            || overlay.is_loopback()
            || overlay.is_multicast()
            || overlay == IpAddr::V4(Ipv4Addr::BROADCAST)
        {
            return Err("NetBird has no usable unicast address");
        }
        Ok(Self {
            port,
            heartbeat: None,
            data_dir,
            overlay,
            client_port,
        })
    }

    pub async fn start(
        &self,
        config: &MatrixConfig,
        hub: mpsc::UnboundedSender<Inbound>,
        outbound: mpsc::UnboundedReceiver<Outbound>,
        accounts: bool,
        groups: bool,
    ) -> Result<Health, MatrixError> {
        let api = MatrixApi::on_overlay(config, self.overlay, self.client_port)?;
        let sync = matrix::start_client(
            api.clone(),
            config,
            self.data_dir.clone(),
            hub,
            outbound,
            accounts,
            groups,
            self.data_dir.parent().map(std::path::Path::to_path_buf),
        )
        .await?;
        Ok(Health {
            port: self.port,
            heartbeat: self.heartbeat.clone(),
            api,
            bot: config.user_id.clone(),
            sync,
        })
    }
}

pub(crate) struct Health {
    heartbeat: Option<Heartbeat>,
    port: u16,
    api: MatrixApi,
    bot: String,
    sync: tokio::task::JoinHandle<()>,
}

/// Normal chat has no listener. A supervised bridge reports ready only while
/// the pinned homeserver still recognizes the provisioned bot.
pub(crate) async fn health(config: Option<Health>) -> std::io::Result<()> {
    let Some(Health {
        port,
        api,
        bot,
        mut sync,
        heartbeat,
    }) = config
    else {
        return std::future::pending().await;
    };
    let probe = move || {
        let api = api.clone();
        let bot = bot.clone();
        async move {
            let limit = Duration::from_secs(1);
            let request = api.request(
                reqwest::Method::GET,
                "/_matrix/client/v3/account/whoami",
                None,
                limit,
            );
            match tokio::time::timeout(limit, request).await {
                Ok(Ok(reply)) if reply["user_id"].as_str() == Some(bot.as_str()) => StatusCode::OK,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            }
        }
    };
    if let Some(tx) = heartbeat {
        let report = async {
            loop {
                let ok = probe().await == StatusCode::OK;
                tx.send_replace(ok.then(tokio::time::Instant::now));
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        };
        return tokio::select! {
            () = report => Ok(()),
            _ = &mut sync => Err(std::io::Error::other("Matrix sync stopped")),
        };
    }
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|err| crate::listener_error(port, err))?;
    tokio::select! {
        result = axum::serve(listener, Router::new().route("/healthz", get(probe))).into_future() => result,
        _ = &mut sync => Err(std::io::Error::other("Matrix sync stopped")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::is_bridge_command;

    struct TlsFixture(tokio::net::TcpListener, tokio_rustls::TlsAcceptor);

    impl axum::serve::Listener for TlsFixture {
        type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
        type Addr = std::net::SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            let (socket, addr) = self.0.accept().await.unwrap();
            (self.1.accept(socket).await.unwrap(), addr)
        }

        fn local_addr(&self) -> std::io::Result<Self::Addr> {
            self.0.local_addr()
        }
    }

    #[tokio::test]
    async fn managed_matrix_redeems_with_the_node_service_key() {
        use axum::{Json, http::HeaderMap, routing::{post, put}};
        use serde_json::{Value, json};

        const BOT: &str = "@bot:matrix.test";
        const HUMAN: &str = "@member:matrix.test";
        const ROOM: &str = "!private:matrix.test";

        let sandbox = tempfile::tempdir().unwrap();
        let node = sandbox.path().join("node");
        let data = node.join("bridge-matrix");
        let secrets = node.join("secrets");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir(&secrets).unwrap();
        crate::store::write_private(&secrets.join("service-key"), "fixture-service").unwrap();

        let gate = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        crate::bindings::write_primary(&data, &format!("http://{}", gate.local_addr().unwrap()), "node", None).unwrap();
        let accounts = Router::new().route("/ragon/v1/bindings/redeem", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            if headers.get("authorization").and_then(|value| value.to_str().ok()) != Some("Bearer fixture-service")
                || body != json!({"code": "ABC234", "chat_kind": "matrix", "chat_identity": HUMAN})
            {
                return (StatusCode::UNAUTHORIZED, Json(json!({})));
            }
            (StatusCode::OK, Json(json!({"username": "member", "key": "fixture-binding"})))
        }));
        tokio::spawn(async move { axum::serve(gate, accounts).await.unwrap() });

        let cert = rcgen::generate_simple_self_signed(vec!["matrix.test".into()]).unwrap();
        let ca_file = data.join("matrix-ca.pem");
        std::fs::write(&ca_file, cert.cert.pem()).unwrap();
        let tls = rustls::ServerConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions().unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], cert.signing_key.serialize_der().try_into().unwrap()).unwrap();
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (notice, mut notices) = mpsc::unbounded_channel();
        let homeserver = Router::new()
            .route("/_matrix/client/v3/account/whoami", get(|| async { Json(json!({"user_id": BOT})) }))
            .route("/_matrix/client/v3/createRoom", post(|| async { Json(json!({"room_id": ROOM})) }))
            .route("/_matrix/client/v3/sync", get(|axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                match query.get("since").map(String::as_str) {
                    None => Json(json!({"next_batch": "ready"})),
                    Some("ready") => Json(json!({"next_batch": "sent", "rooms": {"join": {
                        ROOM: {"timeline": {"events": [{"type": "m.room.message", "sender": HUMAN,
                            "content": {"msgtype": "m.text", "body": "/pair ABC234"}}]}}
                    }}})),
                    Some(_) => std::future::pending().await,
                }
            }))
            .route("/_matrix/client/v3/rooms/{room}/joined_members", get(|| async { Json(json!({"joined": {BOT: {}, HUMAN: {}}})) }))
            .route("/_matrix/client/v3/rooms/{room}/state", get(|| async { Json(json!([
                {"type": "m.room.member", "state_key": BOT, "content": {"membership": "join"}},
                {"type": "m.room.member", "state_key": HUMAN, "content": {"membership": "join"}},
                {"type": "m.room.join_rules", "state_key": "", "content": {"join_rule": "invite"}},
                {"type": "m.room.history_visibility", "state_key": "", "content": {"history_visibility": "joined"}}
            ])) }))
            .route("/_matrix/client/v3/rooms/{room}/send/{kind}/{txn}", put(move |Json(body): Json<Value>| {
                let _ = notice.send(body);
                async { Json(json!({"event_id": "$notice"})) }
            }));
        let listener = TlsFixture(listener, tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(tls)));
        tokio::spawn(async move { axum::serve(listener, homeserver).await.unwrap() });

        let config_path = MatrixConfig::path(&data);
        crate::store::write_private(&config_path, &json!({
            "homeserver": "https://matrix.test", "server_name": "matrix.test", "user_id": BOT,
            "access_token": "fixture-bot", "allowed": [HUMAN], "ca_file": ca_file,
        }).to_string()).unwrap();
        let config = MatrixConfig::load(&data).unwrap();
        let (heartbeat, _) = tokio::sync::watch::channel(None);
        let sidecar = MatrixSidecar::managed(data.clone(), Ipv4Addr::LOCALHOST.into(), port, heartbeat);
        let (inbound, _messages) = mpsc::unbounded_channel();
        let (_outbound, outgoing) = mpsc::unbounded_channel();
        let health = sidecar.start(&config, inbound, outgoing, true, false).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(5), notices.recv()).await.unwrap().unwrap();
        health.sync.abort();

        assert_eq!(reply["body"], "Paired to member on node. Send a message to start.");
        let bindings = crate::bindings::Bindings::load(&data);
        assert!(bindings.get("matrix", HUMAN).is_some_and(|binding| binding.chat == "matrix:!private:matrix.test"));
    }

    #[test]
    fn sidecar_requires_a_usable_overlay_address_and_port() {
        let mut args = vec![
            "serve".to_owned(),
            "--matrix-sidecar".to_owned(),
            "6168".to_owned(),
            std::env::temp_dir().display().to_string(),
            "{overlay_addr}".to_owned(),
        ];
        assert!(is_bridge_command(&args));
        assert!(MatrixSidecar::parse(&args).is_err());
        for addr in [Ipv4Addr::LOCALHOST, Ipv4Addr::UNSPECIFIED] {
            args[4] = addr.to_string();
            assert!(MatrixSidecar::parse(&args).is_err());
        }
        args[4] = Ipv4Addr::new(192, 0, 2, 1).to_string();
        assert_eq!(MatrixSidecar::parse(&args).unwrap().port, 6168);
        args[2] = "0".into();
        assert!(MatrixSidecar::parse(&args).is_err());
    }

    #[test]
    fn the_overlay_may_carry_a_client_port_and_must_be_unicast() {
        let args = |overlay: &str, dir: &str| {
            vec![
                "serve".to_owned(),
                "--matrix-sidecar".to_owned(),
                "6168".to_owned(),
                dir.to_owned(),
                overlay.to_owned(),
            ]
        };
        let dir = std::env::temp_dir().display().to_string();
        let sidecar = MatrixSidecar::parse(&args("192.0.2.1:8448", &dir)).unwrap();
        assert_eq!(sidecar.client_port, Some(8448));
        assert_eq!(sidecar.overlay, IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)));
        // A zero port in the address is ignored when the bare address still parses.
        assert!(MatrixSidecar::parse(&args("192.0.2.1:0", &dir)).is_err());
        assert_eq!(MatrixSidecar::parse(&args("192.0.2.1", &dir)).unwrap().client_port, None);
        // IPv4-mapped loopback is canonicalised before the unicast check.
        for bad in ["::ffff:127.0.0.1", "224.0.0.1", "255.255.255.255", "::", "::1", "not-an-ip"] {
            assert!(MatrixSidecar::parse(&args(bad, &dir)).is_err(), "{bad}");
        }
        assert!(MatrixSidecar::parse(&args("192.0.2.1", "relative/dir")).is_err());
        assert!(MatrixSidecar::parse(&args("192.0.2.1", &dir)[..4]).is_err());
        assert!(!MatrixSidecar::matches(&["serve".to_owned(), "--other".to_owned()]));
        assert!(MatrixSidecar::matches(&args("192.0.2.1", &dir)));
    }
}
