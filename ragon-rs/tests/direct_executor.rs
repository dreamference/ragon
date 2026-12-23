//! Release-binary proof. Set RAGON_DIRECT_EXECUTOR_PROOF to the built Ragon executable.

#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use std::net::Ipv4Addr;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use codex_exec_server::ExecServerClient;
use codex_exec_server::FsReadFileParams;
use codex_exec_server::RemoteExecServerConnectArgs;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use codex_utils_path_uri::PathUri;
use futures::SinkExt;
use futures::StreamExt;
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::Request;
use tokio_tungstenite::tungstenite::handshake::server::Response;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_json;
use wiremock::matchers::header;
use wiremock::matchers::header_regex;
use wiremock::matchers::method;
use wiremock::matchers::path;

const TIMEOUT: Duration = Duration::from_secs(20);
const ENVIRONMENT_ID: &str = "selected-executor";
const SIGNED_CREDENTIAL: &str = "AWS4-HMAC-SHA256 Credential=fixture-key/";
const SESSION_TOKEN: &str = "fixture-session";

fn executor(
    binary: &Path,
    home: &TempDir,
    registry: &MockServer,
    feature: Option<bool>,
) -> Result<Command> {
    let config = feature.map_or_else(String::new, |enabled| {
        format!("[features]\nremote_sessions = {enabled}\n")
    });
    std::fs::write(home.path().join("config.toml"), config)?;
    let mut command = Command::new(binary);
    command
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("CODEX_HOME", home.path())
        .env("AWS_ACCESS_KEY_ID", "fixture-key")
        .env("AWS_SECRET_ACCESS_KEY", "fixture-secret")
        .env("AWS_SESSION_TOKEN", SESSION_TOKEN)
        .env("AWS_REGION", "us-east-1")
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .args([
            "exec-server",
            "--remote",
            &registry.uri(),
            "--environment-id",
            ENVIRONMENT_ID,
            "--remote-transport",
            "direct",
            "--aws-sigv4",
            "--exit-on-stdin-close",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    Ok(command)
}

fn release_binary() -> Result<PathBuf> {
    std::env::var_os("RAGON_DIRECT_EXECUTOR_PROOF")
        .map(PathBuf::from)
        .context("set RAGON_DIRECT_EXECUTOR_PROOF to the built Ragon executable")
}

#[test]
#[ignore = "requires a built release executable"]
async fn direct_executor_reads_from_registered_environment_when_enabled() -> Result<()> {
    let binary = release_binary()?;
    timeout(TIMEOUT, prove_registered_read(&binary))
        .await
        .context("direct registration, connection or file read timed out")??;
    eprintln!("Verified signed direct registration, connection and file read");
    Ok(())
}

async fn prove_registered_read(binary: &Path) -> Result<()> {
    let home = TempDir::new()?;
    let file = home.path().join("selected.txt");
    let bytes = b"contents from selected executor\n";
    std::fs::write(&file, bytes)?;
    let outgoing = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let incoming = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let registry = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/cloud/environment/{ENVIRONMENT_ID}/direct/register"
        )))
        .and(header_regex(
            "authorization",
            &format!("^{SIGNED_CREDENTIAL}"),
        ))
        .and(header("x-amz-security-token", SESSION_TOKEN))
        .and(body_json(json!({"transport": "direct_jsonrpc_v1"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "environment_id": ENVIRONMENT_ID,
            "transport": "direct_jsonrpc_v1",
            "registration_id": "fixture-registration",
            "url": format!("ws://{}/{ENVIRONMENT_ID}", outgoing.local_addr()?),
        })))
        .mount(&registry)
        .await;

    let mut child = executor(binary, &home, &registry, Some(true))?.spawn()?;
    let stdin = child.stdin.take().context("missing executor stdin")?;
    let client = async {
        let client = ExecServerClient::connect_websocket(RemoteExecServerConnectArgs {
            websocket_url: format!("ws://{}", incoming.local_addr()?),
            client_name: "direct-registry-proof".to_owned(),
            connect_timeout: TIMEOUT,
            initialize_timeout: TIMEOUT,
            resume_session_id: None,
            http_client_factory: HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
        })
        .await?;
        let read = client
            .fs_read_file(FsReadFileParams {
                path: PathUri::from_host_native_path(&file)?,
                follow_symlinks: None,
                sandbox: None,
            })
            .await?;
        anyhow::ensure!(
            STANDARD.decode(read.data_base64)? == bytes,
            "unexpected file contents"
        );
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        result = serve_connection(&outgoing, &incoming) => {
            result?;
            anyhow::bail!("fixture connection ended before the file read");
        }
        result = client => result?,
        status = child.wait() => anyhow::bail!("executor exited before the read: {}", status?),
    }

    drop(stdin);
    let output = child.wait_with_output().await?;
    anyhow::ensure!(
        output.status.success(),
        "executor shutdown failed: {}",
        output.status
    );
    let requests = registry
        .received_requests()
        .await
        .context("missing registry log")?;
    assert_eq!(requests.len(), 1, "expected one direct registration");
    Ok(())
}

async fn serve_connection(outgoing: &TcpListener, incoming: &TcpListener) -> Result<()> {
    let (executor, _) = outgoing.accept().await?;
    let executor = accept_hdr_async(executor, |request: &Request, response: Response| {
        assert_eq!(request.uri().path(), format!("/{ENVIRONMENT_ID}"));
        assert!(
            request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with(SIGNED_CREDENTIAL)),
            "executor WebSocket handshake must use AWS credentials"
        );
        assert!(
            request
                .headers()
                .get("x-amz-security-token")
                .is_some_and(|value| value == SESSION_TOKEN),
            "executor WebSocket handshake must carry the session token"
        );
        Ok(response)
    })
    .await?;
    let (client, _) = incoming.accept().await?;
    forward_frames(executor, accept_async(client).await?).await
}

async fn forward_frames(
    mut executor: WebSocketStream<TcpStream>,
    mut client: WebSocketStream<TcpStream>,
) -> Result<()> {
    loop {
        tokio::select! {
            Some(message) = executor.next() => client.send(message?).await?,
            Some(message) = client.next() => executor.send(message?).await?,
            else => return Ok(()),
        }
    }
}

#[test]
#[ignore = "requires a built release executable"]
async fn direct_executor_never_registers_when_disabled() -> Result<()> {
    let binary = release_binary()?;
    for feature in [None, Some(false)] {
        let home = TempDir::new()?;
        let registry = MockServer::start().await;
        let output = timeout(
            TIMEOUT,
            executor(&binary, &home, &registry, feature)?.output(),
        )
        .await
        .context("disabled direct executor failed to exit")??;
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("Direct exec-server requires [features] remote_sessions = true"),
            "disabled invocation must report the feature gate"
        );
        assert!(
            registry
                .received_requests()
                .await
                .context("missing registry log")?
                .is_empty()
        );
    }
    eprintln!("Verified that explicit and default off prevent network registration");
    Ok(())
}
