//! The session's refresh at the accounts service, against a stand-in that holds each grant until
//! the test answers it: a late answer changes only the session it started from, only a refusal ends
//! a session, and a refresh that comes back for another account ends it. `orders!` goes through
//! every order of two events while two refreshes are on their way.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use ragon_web_server::server::{self, Config, Server};
use ragon_web_server::web_login::{Identity, Login};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tower::ServiceExt;

/// A grant the stand-in received: the request's body, and where its answer goes. Dropping the
/// sender closes the connection without an answer.
type Grant = (String, oneshot::Sender<(u16, Value)>);

async fn reply(mut stream: TcpStream, status: u16, answer: Value) {
    let payload = answer.to_string();
    let reply = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}", payload.len());
    let _ = stream.write_all(reply.as_bytes()).await;
}

async fn accounts() -> (Arc<Login>, mpsc::UnboundedReceiver<Grant>) {
    let (addr, received) = stand_in().await;
    (Arc::new(Login::new(&addr)), received)
}

/// `users/me` names user 8 for a Bearer starting with `other`, cannot say for one starting with
/// `unasked`, and names user 7 for any other. For one starting with `held` the test answers it, like
/// a grant: the request's body is then empty.
async fn stand_in() -> (String, mpsc::UnboundedReceiver<Grant>) {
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
                        let length = text.to_ascii_lowercase().lines().find_map(|l| l.strip_prefix("content-length: ").map(str::to_string)).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if raw.len() >= end + 4 + length {
                            break text;
                        }
                    }
                };
                if text.starts_with("POST /oauth/token") || text.contains("Authorization: Bearer held") {
                    let (answer, answered) = oneshot::channel();
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default().to_string();
                    let _ = grants.send((body, answer));
                    if let Ok((status, value)) = answered.await {
                        reply(stream, status, value).await;
                    }
                } else if text.contains("Authorization: Bearer unasked") {
                    reply(stream, 503, json!({ "error": "unavailable" })).await;
                } else {
                    let id = if text.contains("Authorization: Bearer other") { 8 } else { 7 };
                    reply(stream, 200, json!({ "username": "ann", "user_id": id, "role": "admin" })).await;
                }
            });
        }
    });
    (addr, received)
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

/// The access token the session holds, as a new app-server connection is given it.
fn held_access(login: &Login) -> Option<String> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    login.register(99, tx);
    login.forget(99);
    let sent: Value = serde_json::from_str(rx.try_recv().ok()?.to_text().unwrap()).unwrap();
    sent["params"]["accessToken"].as_str().map(str::to_string)
}

/// The pair the session holds: its access token and the refresh token it presents next.
async fn held(login: &Arc<Login>, grants: &mut mpsc::UnboundedReceiver<Grant>) -> Option<(String, String)> {
    let access = held_access(login);
    let refresh = next_refresh(login, grants).await;
    assert_eq!(access.is_some(), refresh.is_some());
    access.zip(refresh)
}

#[derive(Clone, Copy, Debug)]
enum Event {
    SignOut,
    /// The same person signs in again, with the very same tokens: only the sign-in is new.
    SignIn,
    /// A refresh is answered with the successor. The service answers every refresh of one token
    /// within its grace with the same successor and a new access token.
    Success,
    /// A refresh is refused: `invalid_grant`.
    Refusal,
    /// A refresh finds the service out of order (503).
    Outage,
    /// A refresh brings the successor, but who it is for cannot be asked.
    Unchecked,
}

/// Two refreshes of the session (a1, r1) are on their way; `first` happens, then `second`. A
/// refresh neither of them answers succeeds at the end. Returns what the session holds then, and
/// what each refresh told the app-server.
async fn order(first: Event, second: Event) -> (Option<(String, String)>, [Option<String>; 2]) {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let mut waiting = std::collections::VecDeque::new();
    for _ in 0..2 {
        waiting.push_back(start(&login, &mut grants).await);
    }
    let mut told = Vec::new();
    for event in [first, second, Event::Success, Event::Success] {
        let answer = match event {
            Event::SignOut => {
                login.clear_session();
                continue;
            }
            Event::SignIn => {
                sign_in(&login, "a1", "r1");
                continue;
            }
            Event::Success => tokens(if told.is_empty() { "a2" } else { "a2-too" }, "r2"),
            Event::Refusal => refused(),
            Event::Outage => (503, json!({ "error": { "code": "accounts_unavailable" } })),
            Event::Unchecked => tokens("unasked-a2", "r2"),
        };
        let Some((task, (_, reply))) = waiting.pop_front() else { continue };
        reply.send(answer).unwrap();
        let answered = task.await.unwrap();
        assert!(answered["result"].is_object() != answered["error"].is_object(), "{answered}");
        told.push(answered["result"]["accessToken"].as_str().map(str::to_string));
    }
    (held(&login, &mut grants).await, told.try_into().unwrap())
}

macro_rules! orders {
    ($($name:ident: $first:ident, $second:ident => $held:expr, $told:expr;)*) => {$(
        #[tokio::test]
        async fn $name() {
            let held: Option<(&str, &str)> = $held;
            let told: [Option<&str>; 2] = $told;
            let (holds, answered) = order(Event::$first, Event::$second).await;
            assert_eq!(holds.as_ref().map(|(a, r)| (a.as_str(), r.as_str())), held, "the session holds");
            assert_eq!(answered.each_ref().map(Option::as_deref), told, "the two refreshes were told");
        }
    )*};
}

orders! {
    order_sign_out_sign_out: SignOut, SignOut => None, [None, None];
    order_sign_out_sign_in: SignOut, SignIn => Some(("a1", "r1")), [None, None];
    order_sign_out_success: SignOut, Success => None, [None, None];
    order_sign_out_refusal: SignOut, Refusal => None, [None, None];
    order_sign_out_outage: SignOut, Outage => None, [None, None];
    order_sign_out_unchecked: SignOut, Unchecked => None, [None, None];

    order_sign_in_sign_out: SignIn, SignOut => None, [None, None];
    order_sign_in_sign_in: SignIn, SignIn => Some(("a1", "r1")), [None, None];
    order_sign_in_success: SignIn, Success => Some(("a1", "r1")), [None, None];
    order_sign_in_refusal: SignIn, Refusal => Some(("a1", "r1")), [None, None];
    order_sign_in_outage: SignIn, Outage => Some(("a1", "r1")), [None, None];
    order_sign_in_unchecked: SignIn, Unchecked => Some(("a1", "r1")), [None, None];

    order_success_sign_out: Success, SignOut => None, [Some("a2"), None];
    order_success_sign_in: Success, SignIn => Some(("a1", "r1")), [Some("a2"), None];
    order_success_success: Success, Success => Some(("a2", "r2")), [Some("a2"), Some("a2")];
    order_success_refusal: Success, Refusal => Some(("a2", "r2")), [Some("a2"), Some("a2")];
    order_success_outage: Success, Outage => Some(("a2", "r2")), [Some("a2"), Some("a2")];
    order_success_unchecked: Success, Unchecked => Some(("a2", "r2")), [Some("a2"), Some("a2")];

    order_refusal_sign_out: Refusal, SignOut => None, [None, None];
    order_refusal_sign_in: Refusal, SignIn => Some(("a1", "r1")), [None, None];
    order_refusal_success: Refusal, Success => None, [None, None];
    order_refusal_refusal: Refusal, Refusal => None, [None, None];
    order_refusal_outage: Refusal, Outage => None, [None, None];
    order_refusal_unchecked: Refusal, Unchecked => None, [None, None];

    order_outage_sign_out: Outage, SignOut => None, [None, None];
    order_outage_sign_in: Outage, SignIn => Some(("a1", "r1")), [None, None];
    order_outage_success: Outage, Success => Some(("a2-too", "r2")), [None, Some("a2-too")];
    order_outage_refusal: Outage, Refusal => None, [None, None];
    order_outage_outage: Outage, Outage => Some(("a1", "r1")), [None, None];
    order_outage_unchecked: Outage, Unchecked => Some(("a1", "r2")), [None, None];

    order_unchecked_sign_out: Unchecked, SignOut => None, [None, None];
    order_unchecked_sign_in: Unchecked, SignIn => Some(("a1", "r1")), [None, None];
    order_unchecked_success: Unchecked, Success => Some(("a2-too", "r2")), [None, Some("a2-too")];
    // The refused token is spent; its successor, not refused yet, is asked next.
    order_unchecked_refusal: Unchecked, Refusal => Some(("a1", "r2")), [None, None];
    order_unchecked_outage: Unchecked, Outage => Some(("a1", "r2")), [None, None];
    order_unchecked_unchecked: Unchecked, Unchecked => Some(("a1", "r2")), [None, None];
}

/// A late success after the same person signed in again with OTHER tokens: the old session's
/// refresh is not told the new session's token either.
#[tokio::test]
async fn a_late_success_is_not_answered_with_a_newer_sign_ins_token() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (task, (_, answer)) = start(&login, &mut grants).await;
    sign_in(&login, "b1", "s1");
    answer.send(tokens("a2", "r2")).unwrap();
    let answered = task.await.unwrap();
    assert!(answered["error"].is_object(), "{answered}");
    assert_eq!(held(&login, &mut grants).await, Some(("b1".into(), "s1".into())));
}

/// Every failure that says nothing about the token leaves the session, and a success of the other
/// refresh still counts.
#[tokio::test]
async fn a_temporary_failure_first_leaves_the_session_for_a_later_success() {
    let page = (400, json!("a proxy's own page"));
    let limited = (429, json!({ "error": "slow_down" }));
    let empty = (200, json!({}));
    for failure in [Some((500, json!({}))), Some((502, json!({}))), Some((504, json!({}))), Some(limited), Some(page), Some(empty), None] {
        let (login, mut grants) = accounts().await;
        sign_in(&login, "a1", "r1");
        let (first, (_, first_answer)) = start(&login, &mut grants).await;
        let (second, (_, second_answer)) = start(&login, &mut grants).await;
        let said = format!("{failure:?}");
        match failure {
            Some(failure) => first_answer.send(failure).unwrap(),
            None => drop(first_answer), // the connection breaks off
        }
        let answered = first.await.unwrap();
        assert!(answered["error"].is_object(), "{said}: {answered}");
        assert!(login.has_session(), "{said} ended the session");
        second_answer.send(tokens("a2", "r2")).unwrap();
        assert_eq!(second.await.unwrap()["result"]["accessToken"], "a2", "{said}");
        assert_eq!(held(&login, &mut grants).await, Some(("a2".into(), "r2".into())), "{said}");
    }
}

/// An outage of `users/me`, then an older answer: the checked pair moves on, and the unchecked
/// successor further along stays the next token to present, because the one before it is spent.
#[tokio::test]
async fn an_older_answer_does_not_bring_a_spent_token_back() {
    let (login, mut grants) = accounts().await;
    sign_in(&login, "a1", "r1");
    let (slow, (_, slow_answer)) = start(&login, &mut grants).await;
    for (spent, next) in [("r1", "r2"), ("r2", "r3")] {
        let (task, (body, answer)) = start(&login, &mut grants).await;
        assert!(body.contains(&format!("refresh_token={spent}")), "{body}");
        answer.send(tokens("unasked", next)).unwrap();
        assert!(task.await.unwrap()["error"].is_object());
    }
    assert_eq!(held_access(&login).as_deref(), Some("a1"), "an unchecked token was handed out");
    slow_answer.send(tokens("a2", "r2")).unwrap();
    assert_eq!(slow.await.unwrap()["result"]["accessToken"], "a2");
    assert_eq!(held(&login, &mut grants).await, Some(("a2".into(), "r3".into())));
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn web(tag: &str) -> (Arc<Server>, mpsc::UnboundedReceiver<Grant>, Scratch) {
    let (accounts_addr, grants) = stand_in().await;
    let dir = PathBuf::from("/tmp").join(format!("rr-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = Config { accounts_addr, ..Config::for_test(&dir, dir.join("home"), 3100) };
    let server = Server::new(config).unwrap();
    // The home names its account, as in auth_login.rs, for the two admin routes.
    std::fs::create_dir_all(&server.config.state_dir).unwrap();
    std::fs::write(server.config.state_dir.join("served-account.json"), r#"{"user_id": "7", "username": "ann"}"#).unwrap();
    (server, grants, Scratch(dir))
}

/// The browser's three refresh routes, and whether the body names the grant.
const ROUTES: [(&str, bool); 3] = [("/api/auth/refresh", false), ("/api/admin/v1/access/refresh", false), ("/api/admin/v1/account/token", true)];

/// Starts a browser's refresh at `/api/auth/refresh` and waits until its grant reaches the stand-in.
async fn browser(server: &Arc<Server>, grants: &mut mpsc::UnboundedReceiver<Grant>, token: &str) -> (JoinHandle<StatusCode>, Grant) {
    browser_at(server, grants, ROUTES[0], token).await
}

/// `browser` at one of the `ROUTES`. An answer that is no success must carry no token (an admin route's
/// error has a random hexadecimal `requestId`, so an access token is looked for as a whole value).
async fn browser_at(server: &Arc<Server>, grants: &mut mpsc::UnboundedReceiver<Grant>, (uri, names_grant): (&str, bool), token: &str) -> (JoinHandle<StatusCode>, Grant) {
    let mut body = json!({ "refresh_token": token });
    if names_grant {
        body["grant_type"] = json!("refresh_token");
    }
    let request = Request::builder()
        .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0))))
        .method("POST")
        .uri(uri)
        .header(header::HOST, "127.0.0.1:3100")
        .header(header::ORIGIN, "http://127.0.0.1:3100")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let router = server::router(server.clone());
    let task = tokio::spawn(async move {
        let response = router.oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(status == StatusCode::OK || !["access_token", "refresh_token", "\"a2\"", "-a2", "r2"].iter().any(|t| body.contains(t)), "{status}: {body}");
        status
    });
    (task, grants.recv().await.unwrap())
}

#[tokio::test]
async fn a_browsers_refresh_moves_both_halves_of_the_session() {
    let (server, mut grants, _dir) = web("both").await;
    sign_in(&server.login, "a1", "r1");
    let (task, (_, answer)) = browser(&server, &mut grants, "r1").await;
    answer.send(tokens("a2", "r2")).unwrap();
    assert_eq!(task.await.unwrap(), StatusCode::OK);
    assert_eq!(held(&server.login, &mut grants).await, Some(("a2".into(), "r2".into())));
}

#[tokio::test]
async fn a_browsers_refresh_that_cannot_be_checked_leaves_the_checked_pair() {
    let (server, mut grants, _dir) = web("unchecked").await;
    sign_in(&server.login, "a1", "r1");
    let (task, (_, answer)) = browser(&server, &mut grants, "r1").await;
    answer.send(tokens("unasked-a2", "r2")).unwrap();
    assert_eq!(task.await.unwrap(), StatusCode::BAD_GATEWAY);
    assert_eq!(held(&server.login, &mut grants).await, Some(("a1".into(), "r2".into())));
}

#[tokio::test]
async fn a_browsers_refresh_for_another_account_ends_the_session() {
    let (server, mut grants, _dir) = web("another").await;
    sign_in(&server.login, "a1", "rt-of-another");
    let (task, (_, answer)) = browser(&server, &mut grants, "rt-of-another").await;
    answer.send(tokens("other-a2", "other-r2")).unwrap();
    assert_eq!(task.await.unwrap(), StatusCode::BAD_REQUEST);
    assert!(!server.login.has_session());
}

/// A browser's refresh answered after a sign-out or a newer sign-in (also one with the very same
/// tokens) changes nothing, and the browser gets no token that would bring the old session back.
#[tokio::test]
async fn a_browsers_late_refresh_neither_changes_nor_revives_a_session() {
    for (n, route) in ROUTES.into_iter().enumerate() {
        for newer in [None, Some(("a1", "r1")), Some(("b1", "s1"))] {
            let (server, mut grants, _dir) = web(&format!("late-{n}-{}", newer.map_or("out", |(a, _)| a))).await;
            sign_in(&server.login, "a1", "r1");
            let (task, (_, answer)) = browser_at(&server, &mut grants, route, "r1").await;
            server.login.clear_session();
            if let Some((access, refresh)) = newer {
                sign_in(&server.login, access, refresh);
            }
            answer.send(tokens("a2", "r2")).unwrap();
            assert_eq!(task.await.unwrap(), StatusCode::CONFLICT, "{route:?} {newer:?}");
            assert_eq!(held(&server.login, &mut grants).await, newer.map(|(a, r)| (a.into(), r.into())), "{route:?} {newer:?}");
        }
    }
}

/// A hand-over whose token is still being checked when someone signs out or signs in anew (also with
/// the very same tokens) sets no session, whether or not one was held when it began. One that nothing
/// overtook sets it.
#[tokio::test]
async fn a_hand_over_checked_after_a_sign_out_or_a_new_sign_in_sets_no_session() {
    for (n, uri) in ["/api/auth/session", "/api/admin/v1/access/session"].into_iter().enumerate() {
        for signed_in in [false, true] {
            for (tag, newer) in [("none", None), ("out", None), ("same", Some(("held-a1", "r1"))), ("new", Some(("b1", "s1")))] {
                let said = format!("{uri}, signed in before: {signed_in}, meanwhile: {tag}");
                let (server, mut grants, _dir) = web(&format!("hand-{n}-{signed_in}-{tag}")).await;
                if signed_in {
                    sign_in(&server.login, "a0", "r0");
                }
                let request = Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(header::HOST, "127.0.0.1:3100")
                    .header(header::ORIGIN, "http://127.0.0.1:3100")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::AUTHORIZATION, "Bearer held-a1")
                    .body(Body::from(json!({ "refresh_token": "r1" }).to_string()))
                    .unwrap();
                let task = tokio::spawn(server::router(server.clone()).oneshot(request));
                let (_, checked) = grants.recv().await.unwrap();
                if tag != "none" {
                    server.login.clear_session();
                }
                if let Some((access, refresh)) = newer {
                    sign_in(&server.login, access, refresh);
                }
                checked.send((200, json!({ "username": "ann", "user_id": 7, "role": "admin" }))).unwrap();
                let status = task.await.unwrap().unwrap().status();
                let (expected, left) = if tag == "none" { (StatusCode::OK, Some(("held-a1", "r1"))) } else { (StatusCode::CONFLICT, newer) };
                assert_eq!(held(&server.login, &mut grants).await, left.map(|(a, r)| (a.into(), r.into())), "{said}");
                assert_eq!(status, expected, "{said}");
            }
        }
    }
}

/// The browser's and the app-server's refresh of one token, in both orders: one successor, and the
/// first access token that came stays.
#[tokio::test]
async fn a_browsers_refresh_and_the_app_servers_at_once_end_in_one_pair() {
    for browser_first in [true, false] {
        let (server, mut grants, _dir) = web(if browser_first { "race-b" } else { "race-a" }).await;
        sign_in(&server.login, "a1", "r1");
        let (page, (_, page_answer)) = browser(&server, &mut grants, "r1").await;
        let (app, (_, app_answer)) = start(&server.login, &mut grants).await;
        let first = if browser_first {
            page_answer.send(tokens("a2-page", "r2")).unwrap();
            assert_eq!(page.await.unwrap(), StatusCode::OK);
            app_answer.send(tokens("a2-app", "r2")).unwrap();
            assert_eq!(app.await.unwrap()["result"]["accessToken"], "a2-page");
            "a2-page"
        } else {
            app_answer.send(tokens("a2-app", "r2")).unwrap();
            assert_eq!(app.await.unwrap()["result"]["accessToken"], "a2-app");
            page_answer.send(tokens("a2-page", "r2")).unwrap();
            assert_eq!(page.await.unwrap(), StatusCode::OK);
            "a2-app"
        };
        assert_eq!(held(&server.login, &mut grants).await, Some((first.into(), "r2".into())));
    }
}

/// The app-server renewed twice while the browser's refresh was on its way: its older answer does
/// not bring the session back to a spent token.
#[tokio::test]
async fn a_browsers_older_answer_does_not_rewind_the_session() {
    let (server, mut grants, _dir) = web("older").await;
    sign_in(&server.login, "a1", "r1");
    let (page, (_, page_answer)) = browser(&server, &mut grants, "r1").await;
    for (access, refresh) in [("a2", "r2"), ("a3", "r3")] {
        let (task, (_, answer)) = start(&server.login, &mut grants).await;
        answer.send(tokens(access, refresh)).unwrap();
        assert_eq!(task.await.unwrap()["result"]["accessToken"], access);
    }
    page_answer.send(tokens("a2-page", "r2")).unwrap();
    assert_eq!(page.await.unwrap(), StatusCode::OK);
    assert_eq!(held(&server.login, &mut grants).await, Some(("a3".into(), "r3".into())));
}

/// More than 30 seconds after the app-server's refresh the service answers the browser's first
/// token with a new successor and drops the one nobody redeemed: the session takes the new one.
#[tokio::test]
async fn a_successor_issued_anew_replaces_the_one_the_service_dropped() {
    let (server, mut grants, _dir) = web("anew").await;
    sign_in(&server.login, "a1", "r1");
    let (task, (_, answer)) = start(&server.login, &mut grants).await;
    answer.send(tokens("a2", "r2")).unwrap();
    task.await.unwrap();
    let (page, (_, page_answer)) = browser(&server, &mut grants, "r1").await;
    page_answer.send(tokens("a2-anew", "r2-anew")).unwrap();
    assert_eq!(page.await.unwrap(), StatusCode::OK);
    assert_eq!(held(&server.login, &mut grants).await, Some(("a2-anew".into(), "r2-anew".into())));
}

/// The same two successors while both are being checked: whichever check ends first, and whoever
/// asked for it, the session goes on with the one issued later.
#[tokio::test]
async fn two_successors_of_one_step_keep_the_order_they_were_issued_in() {
    let sound = || (200, json!({ "username": "ann", "user_id": 7, "role": "admin" }));
    for browser_is_later in [true, false] {
        for later_ends_first in [true, false] {
            for later_is_checked in [true, false] {
                let said = format!("browser later: {browser_is_later}, later ends first: {later_ends_first}, later checked: {later_is_checked}");
                let (server, mut grants, _dir) = web(&format!("issued-{browser_is_later}-{later_ends_first}-{later_is_checked}")).await;
                sign_in(&server.login, "a1", "r1");
                let (page, (_, page_answer)) = browser(&server, &mut grants, "r1").await;
                let (app, (_, app_answer)) = start(&server.login, &mut grants).await;
                let (earlier, later) = if browser_is_later { (app_answer, page_answer) } else { (page_answer, app_answer) };
                earlier.send(tokens("held-first", "r2-first")).unwrap();
                let (_, earlier_check) = grants.recv().await.unwrap();
                later.send(tokens("held-later", "r2-later")).unwrap();
                let (_, later_check) = grants.recv().await.unwrap();
                let later_said = if later_is_checked { sound() } else { (503, json!({})) };
                // Each check is settled, and its refresh answered, before the other one is.
                let (mut page, mut app) = (Some(page), Some(app));
                let mut page_status = None;
                let mut checks = vec![(false, earlier_check, sound()), (true, later_check, later_said)];
                if later_ends_first {
                    checks.reverse();
                }
                for (is_later, check, verdict) in checks {
                    check.send(verdict).unwrap();
                    if is_later == browser_is_later {
                        page_status = Some(page.take().unwrap().await.unwrap());
                    } else {
                        app.take().unwrap().await.unwrap();
                    }
                }
                let access = if later_is_checked { "held-later" } else { "held-first" };
                assert_eq!(held(&server.login, &mut grants).await, Some((access.into(), "r2-later".into())), "{said}");
                // The browser is not told an unchecked set, nor an offer the session knows to be
                // replaced. It knows that once the later one's check has ended.
                let told = if browser_is_later { later_is_checked } else { !later_ends_first };
                assert_eq!(page_status, Some(if told { StatusCode::OK } else { StatusCode::BAD_GATEWAY }), "{said}");
            }
        }
    }
}

/// The browser is told by its own answer's check, also when the app-server renewed the session
/// while the browser's refresh was on its way.
#[tokio::test]
async fn a_session_renewed_meanwhile_does_not_vouch_for_the_browsers_answer() {
    for (n, route) in ROUTES.into_iter().enumerate() {
        for (access, refresh, status) in [("unasked-a2", "r2", StatusCode::BAD_GATEWAY), ("other-a2", "other-r2", StatusCode::BAD_REQUEST)] {
            let (server, mut grants, _dir) = web(&format!("vouch-{n}-{access}")).await;
            sign_in(&server.login, "a1", "r1");
            let (page, (_, page_answer)) = browser_at(&server, &mut grants, route, "r1").await;
            let (app, (_, app_answer)) = start(&server.login, &mut grants).await;
            app_answer.send(tokens("a2", "r2")).unwrap();
            app.await.unwrap();
            page_answer.send(tokens(access, refresh)).unwrap();
            assert_eq!(page.await.unwrap(), status, "{route:?} {access}");
            assert_eq!(held(&server.login, &mut grants).await, Some(("a2".into(), "r2".into())), "{route:?} {access}");
        }
    }
}

/// A browser's refusal ends the session only for the token the session would present next, of the
/// same sign-in.
#[tokio::test]
async fn a_browsers_refusal_of_the_token_still_held_ends_the_session_on_every_route() {
    for (n, route) in ROUTES.into_iter().enumerate() {
        let (server, mut grants, _dir) = web(&format!("refused-{n}")).await;
        sign_in(&server.login, "a1", "r1");
        let (page, (_, answer)) = browser_at(&server, &mut grants, route, "r1").await;
        answer.send(refused()).unwrap();
        assert_eq!(page.await.unwrap(), StatusCode::BAD_REQUEST, "{route:?}");
        assert!(!server.login.has_session(), "{route:?}");

        sign_in(&server.login, "a1", "r1");
        let (page, (_, answer)) = browser_at(&server, &mut grants, route, "r1").await;
        sign_in(&server.login, "a1", "r1");
        answer.send(refused()).unwrap();
        assert_eq!(page.await.unwrap(), StatusCode::BAD_REQUEST, "{route:?}");
        assert!(server.login.has_session(), "{route:?}: a newer sign-in ended");

        let (page, (_, answer)) = browser_at(&server, &mut grants, route, "r1").await;
        let (app, (_, app_answer)) = start(&server.login, &mut grants).await;
        app_answer.send(tokens("a2", "r2")).unwrap();
        app.await.unwrap();
        answer.send(refused()).unwrap();
        assert_eq!(page.await.unwrap(), StatusCode::BAD_REQUEST, "{route:?}");
        assert_eq!(held(&server.login, &mut grants).await, Some(("a2".into(), "r2".into())), "{route:?}: the spent token ended the session");
    }
}

/// A failure that says nothing about the token reaches the browser and ends nothing.
#[tokio::test]
async fn a_browsers_temporary_failure_ends_nothing_on_any_route() {
    for (n, route) in ROUTES.into_iter().enumerate() {
        let (server, mut grants, _dir) = web(&format!("failed-{n}")).await;
        sign_in(&server.login, "a1", "r1");
        for failure in [Some((503, json!({}))), Some((429, json!({ "error": "slow_down" }))), Some((400, json!("a proxy's own page"))), None] {
            let said = format!("{route:?} {failure:?}");
            let (page, (body, answer)) = browser_at(&server, &mut grants, route, "r1").await;
            assert!(body.contains("refresh_token=r1"), "{said}: {body}");
            let status = failure.as_ref().map_or(502, |(status, _)| *status);
            match failure {
                Some(failure) => answer.send(failure).unwrap(),
                None => drop(answer), // the connection breaks off
            }
            assert_eq!(page.await.unwrap().as_u16(), status, "{said}");
            assert!(server.login.has_session(), "{said}");
        }
        assert_eq!(held(&server.login, &mut grants).await, Some(("a1".into(), "r1".into())), "{route:?}");
    }
}
