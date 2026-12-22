//! The session's refresh at the accounts service, against a stand-in that holds each grant until
//! the test answers it: a late answer changes only the session it started from, and a refresh that
//! comes back for another account ends the session.

use std::sync::Arc;

use ragon_web_server::web_login::{Identity, Login};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// A grant the stand-in received: the request's body, and where its answer goes.
type Grant = (String, oneshot::Sender<(u16, Value)>);

async fn reply(mut stream: TcpStream, status: u16, answer: Value) {
    let payload = answer.to_string();
    let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
    let _ = stream.write_all(reply.as_bytes()).await;
}

/// `users/me` names user 8 for a Bearer starting with `other`, user 7 for any other.
async fn accounts() -> (Arc<Login>, mpsc::UnboundedReceiver<Grant>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (grants, received) = mpsc::unbounded_channel::<Grant>();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else { return };
            let grants = grants.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let text = loop {
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text.lines().find_map(|l| l.strip_prefix("Content-Length: ")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if raw.len() >= end + 4 + length {
                            break text;
                        }
                    }
                };
                if text.starts_with("POST /oauth/token") {
                    let (answer, answered) = oneshot::channel();
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
                    let _ = grants.send((body, answer));
                    if let Ok((status, value)) = answered.await {
                        reply(stream, status, value).await;
                    }
                } else {
                    let id = if text.contains("Authorization: Bearer other") { 8 } else { 7 };
                    reply(stream, 200, json!({ "username": "ann", "user_id": id, "role": "admin" })).await;
                }
            });
        }
    });
    (Arc::new(Login::new(&addr)), received)
}

fn sign_in(login: &Login, access: &str, refresh: &str) {
    let identity = Identity { user_id: "7".into(), username: "ann".into(), role: "admin".into(), key_name: None, binding_verified: false };
    login.set_session(access, refresh, identity);
}

/// Starts a refresh and waits until its grant reaches the stand-in.
async fn start(login: &Arc<Login>, grants: &mut mpsc::UnboundedReceiver<Grant>) -> (JoinHandle<Value>, Grant) {
    let login = login.clone();
    let task = tokio::spawn(async move { login.refresh_answer(json!(1)).await });
    (task, grants.recv().await.unwrap())
}

fn tokens(access: &str, refresh: &str) -> (u16, Value) {
    (200, json!({ "access_token": access, "refresh_token": refresh }))
}

fn refused() -> (u16, Value) {
    (400, json!({ "error": "invalid_grant" }))
}

/// The refresh token the session presents next; None when no one is signed in.
async fn next_refresh(login: &Arc<Login>, grants: &mut mpsc::UnboundedReceiver<Grant>) -> Option<String> {
    if !login.has_session() {
        return None;
    }
    let (task, (body, answer)) = start(login, grants).await;
    answer.send(refused()).unwrap();
    task.await.unwrap();
    body.split('&').find_map(|field| field.strip_prefix("refresh_token=")).map(str::to_string)
}

#[tokio::test]
async fn a_late_success_does_not_undo_a_sign_out() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (task, (_, answer)) = start(&login, &mut grants).await;
    login.clear_session();
    answer.send(tokens("a2", "r2")).unwrap();
    let answered = task.await.unwrap();
    assert!(answered["error"].is_object(), "{answered}");
    assert!(!login.has_session(), "the signed-out session is back");
}

#[tokio::test]
async fn a_late_success_does_not_replace_a_newer_session() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (task, (_, answer)) = start(&login, &mut grants).await;
    login.clear_session();
    sign_in(&login, "b1", "s1");
    answer.send(tokens("a2", "r2")).unwrap();
    task.await.unwrap();
    assert_eq!(next_refresh(&login, &mut grants).await.as_deref(), Some("s1"));
}

#[tokio::test]
async fn a_late_refusal_does_not_end_a_newer_session() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (task, (_, answer)) = start(&login, &mut grants).await;
    login.clear_session();
    sign_in(&login, "b1", "s1");
    answer.send(refused()).unwrap();
    task.await.unwrap();
    assert_eq!(next_refresh(&login, &mut grants).await.as_deref(), Some("s1"));
}

#[tokio::test]
async fn of_two_refreshes_at_once_a_later_refusal_keeps_the_renewed_session() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (first, (_, first_answer)) = start(&login, &mut grants).await;
    let (second, (_, second_answer)) = start(&login, &mut grants).await;
    first_answer.send(tokens("a2", "r2")).unwrap();
    assert_eq!(first.await.unwrap()["result"]["accessToken"], "a2");
    second_answer.send(refused()).unwrap();
    assert_eq!(second.await.unwrap()["result"]["accessToken"], "a2");
    assert_eq!(next_refresh(&login, &mut grants).await.as_deref(), Some("r2"));
}

#[tokio::test]
async fn of_two_refreshes_at_once_a_later_success_does_not_revive_an_ended_session() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (first, (_, first_answer)) = start(&login, &mut grants).await;
    let (second, (_, second_answer)) = start(&login, &mut grants).await;
    first_answer.send(refused()).unwrap();
    first.await.unwrap();
    second_answer.send(tokens("a2", "r2")).unwrap();
    let answered = second.await.unwrap();
    assert!(answered["error"].is_object(), "{answered}");
    assert!(!login.has_session());
}

#[tokio::test]
async fn a_refresh_that_answers_for_another_account_ends_the_session() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "rt-of-another");
    let (task, (_, answer)) = start(&login, &mut grants).await;
    answer.send(tokens("other-a2", "other-r2")).unwrap();
    let answered = task.await.unwrap();
    assert!(answered["error"].is_object(), "{answered}");
    assert!(!login.has_session(), "the session turned into another account's");
}
