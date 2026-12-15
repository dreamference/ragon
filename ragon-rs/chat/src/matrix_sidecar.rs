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

pub(crate) struct MatrixSidecar {
    pub port: u16,
    pub data_dir: PathBuf,
    pub overlay: IpAddr,
    client_port: Option<u16>,
}

impl MatrixSidecar {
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
    ) -> Result<Health, MatrixError> {
        let api = MatrixApi::on_overlay(config, self.overlay, self.client_port)?;
        let sync = matrix::start_client(
            api.clone(),
            config,
            self.data_dir.clone(),
            hub,
            outbound,
            accounts,
        )
        .await?;
        Ok(Health {
            port: self.port,
            api,
            bot: config.user_id.clone(),
            sync,
        })
    }
}

pub(crate) struct Health {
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
    }) = config
    else {
        return std::future::pending().await;
    };
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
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
    tokio::select! {
        result = axum::serve(listener, Router::new().route("/healthz", get(probe))).into_future() => result,
        _ = &mut sync => Err(std::io::Error::other("Matrix sync stopped")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::is_bridge_command;

    #[tokio::test]
    async fn sidecar_requires_an_overlay_and_pins_the_server_name_to_its_address() {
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

        // The reserved DNS name has no public resolution. Only the supplied
        // address and CA can reach this loopback TLS stand-in.
        let name = "matrix.invalid";
        let dir = tempfile::tempdir().unwrap();
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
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
        let route = "/_matrix/client/v3/account/whoami";
        let app = Router::new().route(
            route,
            get(|| async { axum::Json(serde_json::json!({"user_id":"fixture"})) }),
        );
        let serving = tokio::spawn(axum::serve(server, app).into_future());
        let mut config = MatrixConfig {
            server_name: name.into(),
            homeserver: format!("https://{name}:1"),
            ca_file: ca_file.to_string_lossy().into_owned(),
            ..MatrixConfig::default()
        };
        let address = Ipv4Addr::LOCALHOST.into();
        let client = MatrixApi::on_overlay(&config, address, Some(port)).unwrap();
        assert_eq!(
            client
                .request(reqwest::Method::GET, route, None, Duration::from_secs(2))
                .await
                .unwrap()["user_id"],
            "fixture"
        );
        config.ca_file.clear();
        assert!(MatrixApi::on_overlay(&config, address, Some(port)).is_err());
        serving.abort();
    }
}
