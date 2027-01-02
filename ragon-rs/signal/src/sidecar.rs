//! Supervisor entry point. The only listener exposes health on loopback.
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::serve::{RoleCheck, Stop, serve_inner};

#[derive(Clone)]
pub(crate) enum Phase {
    AwaitingSetup,
    Starting,
    Running,
    /// The bridge waits without a connection, for this reason: its node is paired with a primary, or
    /// its role is not known yet. Healthy, for a restart would change neither.
    Waiting(String),
}

async fn health(State(phase): State<watch::Receiver<Phase>>) -> StatusCode {
    match *phase.borrow() {
        Phase::Starting => StatusCode::SERVICE_UNAVAILABLE,
        Phase::AwaitingSetup | Phase::Running | Phase::Waiting(_) => StatusCode::OK,
    }
}

async fn status(State(phase): State<watch::Receiver<Phase>>) -> Json<Value> {
    let detail = match &*phase.borrow() {
        Phase::AwaitingSetup => "awaiting setup".to_string(),
        Phase::Starting => "starting".to_string(),
        Phase::Running => "running".to_string(),
        Phase::Waiting(why) => why.clone(),
    };
    Json(json!({ "detail": detail }))
}

pub(crate) async fn run(state: &Path, port: u16, homes: &[PathBuf]) -> Result<(), Stop> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|err| Stop::Failed(format!("cannot bind Signal health port {port}: {err}. If the port is in use, stop the program that holds it or choose another with --port.")))?;
    run_on(state, listener, homes).await
}

async fn run_on(state: &Path, listener: TcpListener, homes: &[PathBuf]) -> Result<(), Stop> {
    let config = state.join("bridge.json");
    let configured = || {
        config
            .try_exists()
            .map_err(|err| Stop::Failed(format!("cannot read Signal state: {err}")))
    };
    let (tx, rx) = watch::channel(if configured()? {
        Phase::Starting
    } else {
        Phase::AwaitingSetup
    });
    let routes = Router::new()
        .route("/healthz", get(health))
        .route("/status", get(status))
        .with_state(rx);
    let daemon = async {
        // Setup publishes the configuration last, after the web credential and Signal link exist.
        while !configured()? {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        tx.send_replace(Phase::Starting);
        #[cfg(windows)]
        crate::native_link::private_directory(state).map_err(Stop::Failed)?;
        serve_inner(state, None, Some(&tx), RoleCheck::of(homes)).await
    };
    tokio::select! {
        result = daemon => result,
        result = axum::serve(listener, routes).into_future() =>
            Err(Stop::Failed(format!("Signal health server stopped: {result:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn a_clean_install_reports_awaiting_setup_and_rejects_bad_state() {
        let state =
            std::env::temp_dir().join(format!("signal-sidecar-health-{}", rand::random::<u64>()));
        std::fs::create_dir(&state).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let dir = state.clone();
        let server = tokio::spawn(async move { run_on(&dir, listener, &[]).await });
        for (path, expected) in [
            ("/healthz", ""),
            ("/status", r#"{"detail":"awaiting setup"}"#),
        ] {
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut reply = String::new();
            tokio::time::timeout(Duration::from_secs(2), socket.read_to_string(&mut reply))
                .await
                .unwrap()
                .unwrap();
            assert!(reply.starts_with("HTTP/1.1 200 "));
            assert_eq!(reply.split_once("\r\n\r\n").unwrap().1, expected);
        }
        // A corrupt configuration must reach the supervisor as a failure.
        std::fs::write(state.join("bridge.json"), b"{}").unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(Stop::Failed(_))));
        std::fs::remove_dir_all(state).unwrap();
    }

    async fn sidecar_reply(addr: std::net::SocketAddr, path: &str) -> String {
        let mut socket = TcpStream::connect(addr).await.unwrap();
        socket
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).await.unwrap();
        reply
    }

    async fn settled_replies(addr: std::net::SocketAddr) -> [String; 2] {
        let mut answers = [String::new(), String::new()];
        for _ in 0..100 {
            answers = [
                sidecar_reply(addr, "/healthz").await,
                sidecar_reply(addr, "/status").await,
            ];
            if !answers[1].contains("starting") {
                // Health could have sampled Starting before status saw the settled phase.
                return [
                    sidecar_reply(addr, "/healthz").await,
                    sidecar_reply(addr, "/status").await,
                ];
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        answers
    }

    #[tokio::test]
    async fn the_waiting_status_is_paired_with_fresh_health() {
        let (phase, receiver) = watch::channel(Phase::Starting);
        let routes = Router::new()
            .route(
                "/healthz",
                get(move |state| async move {
                    let code = health(state).await;
                    // Finish startup after health sampled the phase and before status can read it.
                    phase.send_replace(Phase::Waiting("waiting for role".to_string()));
                    code
                }),
            )
            .route("/status", get(status))
            .with_state(receiver);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, routes).await });
        let replies = tokio::time::timeout(Duration::from_secs(5), settled_replies(addr)).await;
        server.abort();
        let [health, status] = replies.unwrap();
        assert_eq!(
            status.split_once("\r\n\r\n").unwrap().1,
            r#"{"detail":"waiting for role"}"#
        );
        assert!(health.starts_with("HTTP/1.1 200 "), "{health}");
    }

    /// On Windows this answer ends the line that `ragon-signal status` prints, so it says why the
    /// bridge is off. The supervisor leaves a healthy sidecar alone.
    #[tokio::test]
    async fn the_status_of_a_bridge_that_waits_for_its_role_says_why() {
        let dir = std::env::temp_dir().join(format!("signal-sidecar-role-{}", rand::random::<u64>()));
        let (home, state) = (dir.join("home"), dir.join("state"));
        std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        // Nothing listens there.
        let web = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap().port();
        let config = json!({
            "mode": "dedicated", "account": "+15550000", "ownUuid": "bridge", "port": web, "node": "test-node",
            "signalCli": "signal-cli", "signalCliArgs": [], "signalCliVersion": "0.14.9",
        });
        crate::state::Config::from_json(&config).unwrap().save(&state).unwrap();
        crate::state::save_cookie(&state, "ragon_device=test").unwrap();
        let mut told = Vec::new();
        for role in [r#"{"primary":"7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"}"#, "{}"] {
            std::fs::write(home.join(".config/dreamference/node-advertise.json"), role).unwrap();
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (state, homes) = (state.clone(), [home.clone()]);
            let server = tokio::spawn(async move { run_on(&state, listener, &homes).await });
            let [health, status] = settled_replies(addr).await;
            server.abort();
            let body: Value = serde_json::from_str(status.split_once("\r\n\r\n").unwrap().1).unwrap();
            told.push((health.starts_with("HTTP/1.1 200 "), body["detail"].as_str().unwrap().to_string()));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(told[0], (true, "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon signal setup` there.".to_string()));
        assert!(told[1].0 && told[1].1.starts_with(&format!("ragon web is not answering on port {web}")), "{told:?}");
    }

    #[tokio::test]
    async fn health_is_unavailable_only_while_starting_and_status_names_each_phase() {
        for (phase, code, detail) in [
            (Phase::AwaitingSetup, StatusCode::OK, "awaiting setup"),
            (Phase::Starting, StatusCode::SERVICE_UNAVAILABLE, "starting"),
            (Phase::Running, StatusCode::OK, "running"),
            (Phase::Waiting("why it waits".to_string()), StatusCode::OK, "why it waits"),
        ] {
            let (_tx, rx) = watch::channel(phase);
            assert_eq!(health(State(rx.clone())).await, code, "{detail}");
            let Json(body) = status(State(rx)).await;
            assert_eq!(body, json!({ "detail": detail }));
        }
    }
}
