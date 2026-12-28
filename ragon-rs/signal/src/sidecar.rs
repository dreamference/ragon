//! Supervisor entry point. The only listener exposes health on loopback.
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::Duration;

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::serve::{Stop, serve_inner};

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    AwaitingSetup,
    Starting,
    Running,
}

async fn health(State(phase): State<watch::Receiver<Phase>>) -> StatusCode {
    match *phase.borrow() {
        Phase::Starting => StatusCode::SERVICE_UNAVAILABLE,
        Phase::AwaitingSetup | Phase::Running => StatusCode::OK,
    }
}

async fn status(State(phase): State<watch::Receiver<Phase>>) -> Json<Value> {
    let detail = match *phase.borrow() {
        Phase::AwaitingSetup => "awaiting setup",
        Phase::Starting => "starting",
        Phase::Running => "running",
    };
    Json(json!({ "detail": detail }))
}

pub(crate) async fn run(state: &Path, port: u16) -> Result<(), Stop> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|err| Stop::Failed(format!("cannot bind Signal health port {port}: {err}. If the port is in use, stop the program that holds it or choose another with --port.")))?;
    run_on(state, listener).await
}

async fn run_on(state: &Path, listener: TcpListener) -> Result<(), Stop> {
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
        serve_inner(state, None, Some(&tx)).await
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
        let server = tokio::spawn(async move { run_on(&dir, listener).await });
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

    #[tokio::test]
    async fn health_is_unavailable_only_while_starting_and_status_names_each_phase() {
        for (phase, code, detail) in [
            (Phase::AwaitingSetup, StatusCode::OK, "awaiting setup"),
            (Phase::Starting, StatusCode::SERVICE_UNAVAILABLE, "starting"),
            (Phase::Running, StatusCode::OK, "running"),
        ] {
            let (_tx, rx) = watch::channel(phase);
            assert_eq!(health(State(rx.clone())).await, code, "{detail}");
            let Json(body) = status(State(rx)).await;
            assert_eq!(body, json!({ "detail": detail }));
        }
    }
}
