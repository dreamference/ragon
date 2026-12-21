//! Row 74, security review round 2: the live accounts adapter of the internet front
//! (`public_front::LiveAccounts`) against a scripted stand-in of the accounts service on loopback,
//! and the per-account internet bar list. Each test fails without the fix it names.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;

use ragon_web_server::public_front::LiveAccounts;
use ragon_web_server::public_front::barred_in;
use ragon_web_server::public_session::Tokens;
use ragon_web_server::public_signin::Accounts;
use ragon_web_server::public_signin::Grant;
use ragon_web_server::public_signin::Upstream;
use ragon_web_server::server::Config;
use ragon_web_server::server::Server;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

/// A stand-in accounts service: answers each connection with the next scripted answer and keeps
/// every request it read (head and body).
struct Scripted {
    addr: String,
    seen: Arc<Mutex<Vec<String>>>,
}

async fn scripted(answers: Vec<(u16, &'static str)>) -> Scripted {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        for (status, body) in answers {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some((head, rest)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                        .unwrap_or(0);
                    if rest.len() >= len {
                        break;
                    }
                }
            }
            log.lock().unwrap().push(String::from_utf8_lossy(&raw).to_string());
            let answer = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
            let _ = stream.shutdown().await;
        }
    });
    Scripted { addr, seen }
}

fn live(dir: &Path, accounts: &str) -> LiveAccounts {
    let config = Config {
        accounts_addr: accounts.to_string(),
        accounts_url: Some(format!("http://{accounts}")),
        ..Config::for_test(dir, dir.join(".ragon"), 1)
    };
    LiveAccounts::new(Server::new(config).unwrap(), dir.join("denied.json"))
}

fn tokens() -> Tokens {
    Tokens { access: "access-a".into(), refresh: "refresh-a".into() }
}

#[tokio::test]
async fn the_grant_names_the_internet_client_and_the_public_machine() {
    // Both reviews: without `X-Ragon-Peer` the accounts service counts the guess as the node itself.
    let dir = tempfile::tempdir().unwrap();
    let fake = scripted(vec![(400, r#"{"error":"invalid_grant"}"#), (429, r#"{"error":"slow_down"}"#)]).await;
    let accounts = live(dir.path(), &fake.addr);
    assert!(matches!(accounts.grant("203.0.113.7".parse().unwrap(), "ann", "a wrong password").await, Grant::Denied));
    assert!(matches!(accounts.grant("2001:db8::7".parse().unwrap(), "ann", "a wrong password").await, Grant::Denied));
    let seen = fake.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    let first = seen[0].to_ascii_lowercase();
    assert!(first.starts_with("post /oauth/token "), "{first}");
    assert!(first.contains("\r\nx-ragon-peer: 203.0.113.7\r\n"), "{first}");
    assert!(first.contains("machine=public-web"), "{first}");
    assert!(seen[1].to_ascii_lowercase().contains("\r\nx-ragon-peer: 2001:db8::7\r\n"), "{}", seen[1]);
}

#[tokio::test]
async fn a_session_the_primary_ended_is_ended_and_a_run_out_one_is_renewed() {
    // Both reviews (PW-31): the session is asked of the primary; a reset there ends it here.
    let dir = tempfile::tempdir().unwrap();
    let fake = scripted(vec![
        (200, r#"{"sub":"u1"}"#),
        (401, r#"{"error":"invalid_token"}"#),
        (400, r#"{"error":"invalid_grant"}"#),
        (401, r#"{"error":"invalid_token"}"#),
        (200, r#"{"access_token":"access-b","refresh_token":"refresh-b"}"#),
        (503, r#"{}"#),
    ])
    .await;
    let accounts = live(dir.path(), &fake.addr);
    assert!(matches!(accounts.check(&tokens()).await, Upstream::Alive));
    assert!(matches!(accounts.check(&tokens()).await, Upstream::Ended));
    match accounts.check(&tokens()).await {
        Upstream::Renewed(t) => assert_eq!(t, Tokens { access: "access-b".into(), refresh: "refresh-b".into() }),
        _ => panic!("a run-out access token with a live refresh token is renewed"),
    }
    assert!(matches!(accounts.check(&tokens()).await, Upstream::Unknown));
    let seen = fake.seen.lock().unwrap().clone();
    assert!(seen[0].starts_with("GET /oauth/userinfo "), "{}", seen[0]);
    assert!(seen[0].contains("Authorization: Bearer access-a\r\n"), "{}", seen[0]);
    assert!(seen[2].starts_with("POST /oauth/token ") && seen[2].contains("grant_type=refresh_token") && seen[2].contains("refresh_token=refresh-a"), "{}", seen[2]);
}

#[tokio::test]
async fn the_bar_list_bars_by_the_limiter_key_and_fails_closed_when_unreadable() {
    // Codex review 1 (PW-6): the standing comes from the node's bar list, not "nobody is barred".
    let dir = tempfile::tempdir().unwrap();
    let list = dir.path().join("denied.json");
    let accounts = live(dir.path(), "127.0.0.1:9");
    assert_eq!(barred_in(&list, "ann"), Some(false), "no list bars nobody (the spec's default)");
    assert_eq!(accounts.standing("ann").map(|s| s.barred), Some(false));
    std::fs::write(&list, r#"{"denied": [" Ann "]}"#).unwrap();
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(barred_in(&list, "ANN"), Some(true));
    assert_eq!(barred_in(&list, "bob"), Some(false));
    assert_eq!(accounts.standing("ann").map(|s| s.barred), Some(true));
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(barred_in(&list, "bob"), None, "a list others may write is not trusted");
    assert!(accounts.standing("bob").is_none());
    std::fs::write(&list, "not json").unwrap();
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(barred_in(&list, "bob"), None, "a list that cannot be understood bars everyone");
}
