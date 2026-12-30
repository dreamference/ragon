//! Two `--remote` on one command line (remote_default.rs; REMOTE_SESSIONS §3.4, D12): the account's
//! token never reaches the second address. The launcher's own start runs against a gate on loopback
//! with a made-up token, and what it hands to Codex is dialled as Codex would: a subcommand's
//! `--remote` before the root's, each option on its own.
#![cfg(unix)]

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;
#[path = "support/tls_gate.rs"]
#[allow(dead_code)]
mod tls_gate;
#[path = "../src/auth/test_sign_in.rs"]
#[allow(dead_code)]
mod test_sign_in;

use std::ffi::OsString;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ragon_launcher::auth::{pin, store, token_entry};
use tls_gate::TlsGate;

use clap::{Arg, ArgAction, ArgMatches, Command};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "sk-ragon-made-up-key";
const PRIMARY: &str = "33333333-cccc";

type Seen = Arc<Mutex<Vec<String>>>;

/// Codex's grammar as far as `--remote` goes: the root and the session subcommands declare it.
fn codex_like() -> Command {
    let remote = || {
        [Arg::new("remote").long("remote"), Arg::new("remote_auth_token_env").long("remote-auth-token-env")]
    };
    let session = |name: &'static str| {
        Command::new(name)
            .args(remote())
            .arg(Arg::new("last").long("last").action(ArgAction::SetTrue))
            .arg(Arg::new("session"))
    };
    let mut command = Command::new("ragon")
        .subcommand_negates_reqs(true)
        .arg(Arg::new("config").short('c').long("config").action(ArgAction::Append).global(true))
        .arg(Arg::new("model").short('m').long("model"))
        .arg(Arg::new("oss").long("oss").action(ArgAction::SetTrue))
        .arg(Arg::new("local-provider").long("local-provider"))
        .args(remote())
        .arg(Arg::new("prompt"))
        .subcommand(session("resume"))
        .subcommand(session("fork"))
        .subcommand(Command::new("agents").args(remote()))
        .subcommand(
            Command::new("login")
                .arg(Arg::new("device-auth").long("device-auth").action(ArgAction::SetTrue))
                .arg(Arg::new("issuer").long("experimental_issuer")),
        )
        .subcommand(Command::new("logout"))
        .subcommand(Command::new("exec").arg(Arg::new("prompt")));
    command.build();
    command
}

/// A loopback server that records each request head. As the gate it answers with a model and says
/// it is the primary; otherwise every answer is 404.
async fn server(gate: bool) -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|end| end == b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                        _ => return,
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                log.lock().unwrap().push(head);
                let body = match path.as_str() {
                    "/v1/models" if gate => r#"{"object":"list","data":[{"id":"m","object":"model","max_model_len":32768}]}"#.to_string(),
                    "/ragon/v1/info" if gate => {
                        format!(r#"{{"node_id":"{PRIMARY}","node_name":"spark-1","primary_id":"{PRIMARY}","accounts":true,"follows":null}}"#)
                    }
                    _ => String::new(),
                };
                let status = if body.is_empty() { "404 Not Found" } else { "200 OK" };
                let answer = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
            });
        }
    });
    (addr, seen)
}

/// Dials what Codex would for `args`: the subcommand's remote options before the root's, field by
/// field, and the token of the variable they name in the upgrade request. A line its grammar
/// refuses is an error and dials nothing.
async fn dial_as_codex(args: Vec<OsString>, gate: &TlsGate) -> Result<(), String> {
    let matches = codex_like().try_get_matches_from(args).map_err(|error| format!("Codex refuses the line: {error}"))?;
    let sub = matches.subcommand().map(|(_, sub)| sub);
    let option = |id: &str| {
        let of = |matches: &ArgMatches| matches.try_get_one::<String>(id).ok().flatten().cloned();
        sub.and_then(of).or_else(|| of(&matches))
    };
    let Some(address) = option("remote") else { return Ok(()) };
    let (secure, host) = match address.strip_prefix("wss://") {
        Some(host) => (true, host),
        None => (false, address.trim_start_matches("ws://")),
    };
    let host = host.trim_end_matches('/').to_string();
    let bearer = option("remote_auth_token_env")
        .and_then(|name| std::env::var(name).ok())
        .map(|token| format!("Authorization: Bearer {token}\r\n"))
        .unwrap_or_default();
    let stream = TcpStream::connect(&host).await.unwrap();
    let head = format!("GET / HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n{bearer}\r\n");
    if secure {
        let tls = ragon_remote_node::primary_trust::Trust { pem: gate.ca_pem.clone().into_bytes(), node: Some(PRIMARY.into()), at_door: false, system: false, any_name: false }.config_at("localhost", Vec::new(), false).unwrap();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        ask(tokio_rustls::TlsConnector::from(Arc::new(tls)).connect(name, stream).await.unwrap(), &head).await;
    } else {
        ask(stream, &head).await;
    }
    Ok(())
}

async fn ask(mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin, head: &str) {
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut answer)).await;
}

/// A primary: its HTTPS gate, and the request heads that reached it.
async fn primary() -> (Arc<TlsGate>, Seen) {
    let (plain, seen) = server(true).await;
    (Arc::new(TlsGate::before(&format!("http://{plain}"))), seen)
}

/// The launcher's start with `words`, signed in to `gate` with [`TOKEN`], then Codex's dial.
async fn start(gate: &TlsGate, words: &[&str]) -> Result<(), String> {
    let home = ragon_launcher::auth::local::ragon_home().unwrap();
    let entry = serde_json::json!({ "auth_mode": "apikey", "OPENAI_API_KEY": TOKEN });
    test_sign_in::sign_in(&home, PRIMARY, &gate.ca_pem, Some(&entry));
    // SAFETY: this case has its own process (test_home.rs) and a single-threaded runtime.
    unsafe {
        std::env::set_var("DREAMFERENCE_VLLM_HOST", &gate.gate);
        std::env::remove_var(ragon_launcher::remote_default::TOKEN_ENV);
    }
    let args = std::iter::once("ragon").chain(words.iter().copied()).map(OsString::from).collect();
    let args = ragon_launcher::prepare_args(&codex_like(), args).await.map_err(|error| error.to_string())?;
    dial_as_codex(args, gate).await
}

fn with_token(seen: &Seen) -> usize {
    seen.lock().unwrap().iter().filter(|head| head.contains(TOKEN)).count()
}

/// The same start with one bare `--remote`: the token goes to the primary, so the cases below
/// would see it at the other address if it were sent.
#[test]
async fn one_bare_remote_sends_the_token_to_the_primary() {
    let (gate, at_gate) = primary().await;
    start(&gate, &["-m", "m", "resume", "--last", "--remote"]).await.unwrap();
    let heads = at_gate.lock().unwrap().clone();
    assert!(heads.iter().any(|head| head.contains("Upgrade: websocket") && head.contains(TOKEN)), "{heads:?}");
}

/// One explicit address is Codex's and gets no token of the account.
#[test]
async fn one_address_gets_no_token() {
    let (gate, _) = primary().await;
    let (other, at_other) = server(false).await;
    let address = format!("ws://{other}/");
    start(&gate, &["resume", "--last", "--remote", &address]).await.unwrap();
    let heads = at_other.lock().unwrap();
    assert_eq!(heads.len(), 1);
    assert!(!heads[0].contains(TOKEN));
}

#[test]
async fn two_remotes_are_refused_before_the_token_goes_anywhere() {
    let (gate, at_gate) = primary().await;
    let (other, at_other) = server(false).await;
    let address = format!("ws://{other}/");
    let joined = format!("--remote={address}");
    let mut wrong = Vec::new();
    for line in [
        // Bare at the root, an address after the subcommand: the token's way out.
        &["--remote", "-m", "m", "resume", "--remote", &address][..],
        &["--remote", "-m", "m", "fork", &joined, "abc"],
        &["--remote", "-m", "m", "agents", "--remote", &address],
        &["--remote", "--node", "resume", "resume", "--last", "--remote", &address],
        &["--remote", "--node", "web", "resume", "--last", "--remote", &address],
        // An address at the root, bare after the subcommand.
        &["--remote", &address, "resume", "--remote"],
        &[&joined, "resume", "--remote", "--last"],
        // Two addresses, and two bare ones.
        &["--remote", &address, "resume", "--remote", &address],
        &[&joined, "fork", &joined, "abc"],
        &["--remote", "-m", "m", "resume", "--remote"],
        // Both on one side of the subcommand.
        &["--remote", &address, "--remote", &address],
        &["--remote", &joined],
        &[&joined, "--remote"],
        &["resume", "--remote", &joined],
    ] {
        at_gate.lock().unwrap().clear();
        at_other.lock().unwrap().clear();
        // A line Codex itself refuses after the start stops the dial, not the test.
        let outcome = tokio::task::LocalSet::new()
            .run_until(async {
                let words: Vec<String> = line.iter().map(|word| word.to_string()).collect();
                let gate = gate.clone();
                tokio::task::spawn_local(async move { start(&gate, &words.iter().map(String::as_str).collect::<Vec<_>>()).await }).await
            })
            .await;
        let refused = matches!(&outcome, Ok(Err(message)) if message.starts_with("--remote is given more than once"));
        let (gate_heads, leaked) = (at_gate.lock().unwrap().len(), with_token(&at_other));
        if !refused || gate_heads > 0 || leaked > 0 || !at_other.lock().unwrap().is_empty() {
            wrong.push(format!("{line:?}: refused {refused}, requests at the gate {gate_heads}, the token at the other address {leaked}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// `login` and `logout` have no remote session, so no `--remote` on their line is given the primary's
/// address: the launcher refuses a bare one before the command for its missing value and ends there,
/// and the one after a command it reads as an argument it does not have. The token goes to neither.
#[test]
async fn a_remote_after_login_or_logout_gets_no_token() {
    const CHILD: &str = "RAGON_TEST_REMOTE_AFTER_LOGOUT";
    if let Ok(address) = std::env::var(CHILD) {
        let (gate, _) = primary().await;
        // The refusal ends this process; a start that returns instead dials as Codex would.
        let _ = start(&gate, &["--remote", "-m", "m", "logout", "--remote", &address]).await;
        println!("the start returned");
        return;
    }
    let (other, at_other) = server(false).await;
    let address = format!("ws://{other}/");
    // The sign-in reads its own line, and takes no session's address.
    let login = ["--device-auth".to_string(), "--remote".to_string(), address.clone()];
    assert!(ragon_launcher::auth::commands::parse_login(&login).unwrap_err().contains("unknown argument"));
    // Off this thread, so the other address can answer while the start runs.
    let ended = tokio::task::spawn_blocking(move || {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_remote_after_login_or_logout_gets_no_token", "--nocapture"])
            .env(CHILD, address)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let (out, refusal) = (String::from_utf8_lossy(&ended.stdout), String::from_utf8_lossy(&ended.stderr));
    assert_eq!(ended.status.code(), Some(2), "{out}{refusal}");
    assert!(refusal.contains("a value is required for '--remote"), "{refusal}");
    assert!(!out.contains("the start returned"), "{out}");
    assert!(at_other.lock().unwrap().is_empty());
}
