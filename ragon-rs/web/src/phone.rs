//! The phone page (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §8, RS-3): a page for a small
//! screen that lists the sessions of every node through the primary, attaches to one, answers its
//! approvals and starts a cloud task. The session traffic is the page's own `/ws` (the same relay
//! every tab uses, so the router of §7.3 and the relay of §7.4 serve it unchanged); this module adds
//! the page, its route check and the one call `/ws` cannot make, the cloud-task create.
//!
//! The `phone-page` file in the web state directory enables the phone page. It is absent by
//! default; `ragon web phone on` writes it, and `--primary` writes `phone-primary`. `phone-internet`
//! is a separate opt-in for public access. Notifications also require
//! `[features] remote_sessions = true` in the Ragon configuration.
//!
//! Three ways reach the page, and every one needs a signed-in credential: the LAN (and this
//! machine), the user's overlay, and the internet through the user's relay box. A request that
//! came through a front the server does not know by name is the internet route, the strictest, so
//! an unknown route never gets more than the internet's. The internet route is separate work
//! (RS16): it is refused here unless the user has switched it on (`phone-internet` in the state
//! folder, absent by default), and even then it is refused to a request with no credential.
//!
//! Everything that decides is a plain function, tested without a server.

use std::path::Path;

use axum::http::HeaderMap;
use axum::http::HeaderValue;
use axum::http::header;
use rustls::pki_types::ServerName;
use serde_json::Value;
use serde_json::json;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

/// The page and its script, compiled in.
pub const PHONE_HTML: &str = include_str!("../static/phone.html");
pub const PHONE_JS: &str = include_str!("../static/phone.js");
/// The service worker that handles a tap on one of the page's notifications.
pub const PHONE_SW_JS: &str = include_str!("../static/phone-sw.js");
/// The marker that enables the phone page on this node.
pub const PAGE_MARKER: &str = "phone-page";
/// The marker that turns the internet route on; absent means off.
pub const INTERNET_MARKER: &str = "phone-internet";
/// The optional file naming the primary's loopback address (`127.0.0.1:PORT`) for cloud tasks, for
/// a gate on another port; without it they go to the gate the sign-in uses ([`cloud_primary`]).
pub const PRIMARY_MARKER: &str = "phone-primary";
/// The internet-route risk sentence the page shows, and the only place it is written. RS15 owns the
/// final wording (the remote-sessions docs and PUBLIC_WEB carry the same sentence word for word, a
/// test there compares them); until then this is the stand-in. The page takes it from
/// `/api/phone/route` and shows nothing else on the internet route when it is empty.
pub const RISK_SENTENCE: &str = "You are on the internet route. Anyone who can sign in to this account can do from here what they can do on the LAN, including approvals and Full Access.";

/// The risk sentence for a route: set on the internet route only, empty otherwise.
pub fn risk_for(route: Route) -> &'static str {
    if route == Route::Internet { RISK_SENTENCE } else { "" }
}

/// The longest prompt a phone may send.
pub const PROMPT_MAX: usize = 16 << 10;

/// How a request reached the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Lan,
    Overlay,
    Internet,
}

impl Route {
    pub fn name(self) -> &'static str {
        match self {
            Route::Lan => "lan",
            Route::Overlay => "overlay",
            Route::Internet => "internet",
        }
    }
}

/// Which route a request came by. `public_host` is whether `Host` is one of the overlay front's
/// configured names (`Server::public_host`); `forwarded` whether the request carries a forwarding
/// header (`Server::through_proxy` without the host test). Fail closed: anything forwarded that is
/// not the configured overlay front is the internet.
pub fn route_of(host: Option<&str>, public_host: bool, forwarded: bool) -> Route {
    let host = host.map(|h| h.trim().to_ascii_lowercase()).unwrap_or_default();
    let name = host.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(host.as_str(), |(n, _)| n);
    if public_host || name.ends_with(".netbird.selfhosted") {
        // A client that adds a forwarding header to a request for the overlay's name is no more than
        // the front itself, which adds the same.
        return Route::Overlay;
    }
    if forwarded { Route::Internet } else { Route::Lan }
}

/// Whether the phone page is switched on.
pub fn page_on(state: &Path) -> bool {
    std::fs::symlink_metadata(state.join(PAGE_MARKER)).is_ok_and(|meta| meta.is_file())
}

/// Whether the internet route is switched on.
pub fn internet_on(state: &Path) -> bool {
    std::fs::symlink_metadata(state.join(INTERNET_MARKER)).is_ok_and(|meta| meta.is_file())
}

/// Whether the release switch enables phone notifications.
pub fn notifications_on(codex_home: &Path) -> bool {
    let Ok(config) = std::fs::read_to_string(codex_home.join("config.toml")) else {
        return false;
    };
    let Ok(config) = config.parse::<toml::Table>() else {
        return false;
    };
    config.get("features").and_then(|features| features.get("remote_sessions")).and_then(toml::Value::as_bool) == Some(true)
}

/// Why a request is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    SignIn,
    InternetOff,
    WatchOnly,
}

impl Refusal {
    pub fn status(self) -> u16 {
        match self {
            Refusal::SignIn => 401,
            Refusal::InternetOff | Refusal::WatchOnly => 403,
        }
    }
    pub fn sentence(self) -> &'static str {
        match self {
            Refusal::SignIn => "Sign in first.",
            Refusal::InternetOff => "The phone page is not switched on for the internet.",
            Refusal::WatchOnly => "This device may watch threads only.",
        }
    }
}

/// The decision for one request: the credential comes first on every route.
pub fn decide(route: Route, signed_in: bool, watch_device: bool, internet_enabled: bool, changes: bool) -> Result<(), Refusal> {
    if !signed_in {
        return Err(Refusal::SignIn);
    }
    if route == Route::Internet && !internet_enabled {
        return Err(Refusal::InternetOff);
    }
    if changes && watch_device {
        return Err(Refusal::WatchOnly);
    }
    Ok(())
}

/// The body of a cloud-task create (`/backend-api/wham/tasks`, §7.5), from the page's fields, or
/// why they are not acceptable. Nothing but these two fields and a branch name is passed on.
pub fn cloud_task_body(input: &Value) -> Result<Value, &'static str> {
    let environment = input.get("environment_id").and_then(Value::as_str).unwrap_or("");
    let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
    // Only an omitted branch defaults; any supplied non-string (null included) is refused, as RS4 does.
    let branch = match input.get("branch") {
        None => "main",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("branch is not a branch name"),
    };
    // The primary's own rules (RS4, `model_gate_cloud.py`): an environment id is `[A-Za-z0-9_-]{1,64}`;
    // a branch starts with a letter or digit and is `[A-Za-z0-9._/-]{1,200}` without `..`.
    let id_ok = |s: &str| (1..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    let branch_ok = |s: &str| {
        (1..=200).contains(&s.len())
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '_' | '-'))
    };
    if !id_ok(environment) {
        return Err("environment_id is missing or not an id");
    }
    if !branch_ok(branch) || branch.contains("..") {
        return Err("branch is not a branch name");
    }
    if prompt.trim().is_empty() || prompt.len() > PROMPT_MAX {
        return Err("prompt is empty or too long");
    }
    Ok(json!({
        "new_task": { "environment_id": environment, "branch": branch, "run_environment_in_qa_mode": false },
        "input_items": [{ "type": "message", "role": "user", "content": [{ "content_type": "text", "text": prompt }] }],
    }))
}

/// The primary's address for cloud tasks: loopback only, so the call never leaves the machine and
/// the node's credential is never sent to another host.
pub fn primary_address(state: &Path) -> Option<String> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(state.join(PRIMARY_MARKER)).ok()?;
    if !file.metadata().ok()?.is_file() { return None; }
    let mut text = String::new();
    file.take(129).read_to_string(&mut text).ok()?;
    if text.len() > 128 { return None; }
    let text = text.trim();
    is_loopback(text).then(|| text.to_string())
}

/// Switches the page on or off (`ragon web phone on|off`); the internet route keeps its own switch.
pub fn set_page(state: &Path, on: bool) -> std::io::Result<()> {
    if on { crate::auth::write_private(&state.join(PAGE_MARKER), "") } else { remove(&state.join(PAGE_MARKER)) }
}

/// Names the gate cloud tasks go to, `HOST:PORT` on this machine; None goes back to the default.
pub fn set_primary(state: &Path, address: Option<&str>) -> std::io::Result<()> {
    match address {
        None => remove(&state.join(PRIMARY_MARKER)),
        Some(address) if is_loopback(address) => crate::auth::write_private(&state.join(PRIMARY_MARKER), &format!("{address}\n")),
        Some(_) => Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not an address on this machine")),
    }
}

fn remove(file: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(file) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Whether an authority is `HOST:PORT` on this machine.
pub(crate) fn is_loopback(authority: &str) -> bool {
    authority
        .rsplit_once(':')
        .is_some_and(|(host, port)| matches!(host, "127.0.0.1" | "localhost" | "[::1]") && port.parse::<u16>().is_ok_and(|p| p != 0))
}

/// Where a cloud task goes: the address in [`PRIMARY_MARKER`], else this machine's own gate, the one
/// the Account page already asks (`accounts_url`; only a primary serves pages, so its gate is the
/// primary). A file that is there but not usable is refused, never replaced by the default.
pub fn cloud_primary(state: &Path, accounts_url: Option<&str>) -> Option<String> {
    if std::fs::symlink_metadata(state.join(PRIMARY_MARKER)).is_ok() {
        return primary_address(state);
    }
    crate::account::upstream(accounts_url).filter(|authority| is_loopback(authority))
}

/// This machine's own gate, and the only authority it is believed by.
pub(crate) struct Gate {
    authority: String,
    host: ServerName<'static>,
    tls: std::sync::Arc<rustls::ClientConfig>,
}

/// The gate at [`cloud_primary`] when this machine is the primary. None sends nothing.
pub(crate) fn gate(server: &crate::server::Server) -> Option<Gate> {
    let config = &server.config;
    let authority = cloud_primary(&config.state_dir, config.accounts_url.as_deref())?;
    let (host, port) = authority.rsplit_once(':')?;
    let host = host.trim_matches(['[', ']']).to_string();
    let tls = server.primary.here(&config.codex_home)?.gate_tls(&host, port.parse().ok()?)?;
    Some(Gate { host: ServerName::try_from(host).ok()?, tls: std::sync::Arc::new(tls), authority })
}

impl Gate {
    pub(crate) fn authority(&self) -> &str {
        &self.authority
    }

    /// A connection to it, once it has shown its certificate. Nothing is sent before that.
    pub(crate) async fn connect(&self) -> std::io::Result<TlsStream<TcpStream>> {
        let stream = TcpStream::connect(&self.authority).await?;
        tokio_rustls::TlsConnector::from(self.tls.clone()).connect(self.host.clone(), stream).await
    }
}

/// POSTs the create call to the primary on loopback and returns its status and JSON answer.
/// `credential` is the node's own `Authorization` value ([`crate::server::Server::primary_credential`]).
pub(crate) async fn post_to_primary(gate: &Gate, credential: HeaderValue, payload: &Value) -> Result<(u16, Value), String> {
    ask_primary("POST", "/backend-api/wham/tasks", gate, credential, Some(payload)).await
}

/// One call to the primary on loopback, signed as this node: its status and JSON answer.
pub(crate) async fn ask_primary(method: &str, path: &str, gate: &Gate, credential: HeaderValue, payload: Option<&Value>) -> Result<(u16, Value), String> {
    use axum::body::Body;
    use hyper_util::rt::TokioIo;
    let wait = std::time::Duration::from_secs(10);
    let stream = tokio::time::timeout(wait, gate.connect())
        .await
        .map_err(|_| "the primary did not answer in time".to_string())?
        .map_err(|_| "the primary is not answering".to_string())?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|_| "the primary is not answering".to_string())?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let request = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, gate.authority())
        .header(header::AUTHORIZATION, credential)
        .header(header::CONTENT_TYPE, "application/json")
        .body(payload.map_or_else(Body::empty, |payload| Body::from(payload.to_string())))
        .map_err(|_| "bad request".to_string())?;
    let response = tokio::time::timeout(wait, sender.send_request(request))
        .await
        .map_err(|_| "the primary did not answer in time".to_string())?
        .map_err(|_| "the primary closed the connection".to_string())?;
    let status = response.status().as_u16();
    let bytes = tokio::time::timeout(wait, axum::body::to_bytes(Body::new(response.into_body()), 1 << 20))
        .await
        .map_err(|_| "the primary did not answer in time".to_string())?
        .map_err(|_| "the primary's answer was too large".to_string())?;
    match serde_json::from_slice(&bytes) {
        Ok(answer) => Ok((status, answer)),
        // A success the page cannot read is not a success.
        Err(_) if (200..300).contains(&status) => Err("the primary's answer was not JSON".to_string()),
        Err(_) => Ok((status, json!({ "error": "the primary's answer was not JSON" }))),
    }
}

/// `Host`, as the page's route check reads it.
pub fn host_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::HOST).and_then(|v| v.to_str().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_fail_toward_the_internet() {
        assert_eq!(route_of(Some("lan-box.test:8000"), false, false), Route::Lan);
        assert_eq!(route_of(Some("127.0.0.1:8000"), false, false), Route::Lan);
        assert_eq!(route_of(None, false, false), Route::Lan);
        assert_eq!(route_of(Some("ragon-1.netbird.selfhosted:8000"), false, false), Route::Overlay);
        assert_eq!(route_of(Some("front.example"), true, true), Route::Overlay);
        assert_eq!(route_of(Some("home.example.org"), false, true), Route::Internet);
        // A forged overlay-looking suffix inside another name is no overlay name.
        assert_eq!(route_of(Some("x.netbird.selfhosted.evil.example"), false, true), Route::Internet);
    }

    #[test]
    fn nothing_opens_without_a_credential() {
        for route in [Route::Lan, Route::Overlay, Route::Internet] {
            for on in [false, true] {
                assert_eq!(decide(route, false, false, on, false), Err(Refusal::SignIn));
            }
        }
        assert_eq!(decide(Route::Internet, true, false, false, false), Err(Refusal::InternetOff));
        assert_eq!(decide(Route::Internet, true, false, true, false), Ok(()));
        assert_eq!(decide(Route::Lan, true, true, false, true), Err(Refusal::WatchOnly));
        assert_eq!(decide(Route::Lan, true, true, false, false), Ok(()));
    }

    #[test]
    fn the_risk_sentence_belongs_to_the_internet_route_only() {
        assert_eq!(risk_for(Route::Internet), RISK_SENTENCE);
        assert!(!RISK_SENTENCE.is_empty());
        assert_eq!(risk_for(Route::Lan), "");
        assert_eq!(risk_for(Route::Overlay), "");
        // One source: the page holds no copy of its own.
        assert!(!PHONE_HTML.contains(RISK_SENTENCE) && !PHONE_JS.contains(RISK_SENTENCE));
    }

    #[test]
    fn a_cloud_task_body_matches_the_primarys_rules() {
        for bad in ["a.b", "a/b", &"e".repeat(65)] {
            assert!(cloud_task_body(&json!({ "environment_id": bad, "prompt": "p" })).is_err(), "{bad}");
        }
        for bad in [".hidden", "-x", "/abs", "a..b", &"b".repeat(201)] {
            assert!(cloud_task_body(&json!({ "environment_id": "e", "prompt": "p", "branch": bad })).is_err(), "{bad}");
        }
        assert!(cloud_task_body(&json!({ "environment_id": "env_1-a", "prompt": "p", "branch": "feat/x_1.2" })).is_ok());
        let body = cloud_task_body(&json!({ "environment_id": "e", "prompt": "hi" })).unwrap();
        assert_eq!(body["input_items"][0]["content"][0]["text"], "hi");
        assert_eq!(body["input_items"][0]["type"], "message");
        assert_eq!(body["input_items"][0]["role"], "user");
    }

    #[test]
    fn a_cloud_task_body_takes_only_checked_fields() {
        let ok = cloud_task_body(&json!({ "environment_id": "env-1", "prompt": "fix it", "branch": "main", "x": 1 })).unwrap();
        assert_eq!(ok["new_task"]["environment_id"], "env-1");
        assert!(ok.get("x").is_none());
        assert!(cloud_task_body(&json!({ "environment_id": "a b", "prompt": "p" })).is_err());
        assert!(cloud_task_body(&json!({ "environment_id": "e", "prompt": "  " })).is_err());
        for wrong in [json!(7), json!(true), json!(["main"]), json!({ "a": 1 })] {
            assert!(cloud_task_body(&json!({ "environment_id": "e", "prompt": "p", "branch": wrong })).is_err(), "{wrong}");
        }
        let omitted = cloud_task_body(&json!({ "environment_id": "e", "prompt": "p" })).unwrap();
        assert_eq!(omitted["new_task"]["branch"], "main");
        assert!(cloud_task_body(&json!({ "environment_id": "e", "prompt": "p", "branch": "../x" })).is_err());
        assert!(cloud_task_body(&json!({ "environment_id": "e", "prompt": "p".repeat(PROMPT_MAX + 1) })).is_err());
    }

    #[test]
    fn the_primary_is_loopback_only() {
        let dir = std::env::temp_dir().join(format!("phone-primary-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let set = |v: &str| std::fs::write(dir.join(PRIMARY_MARKER), v).unwrap();
        set("127.0.0.1:8000\n");
        assert_eq!(primary_address(&dir).as_deref(), Some("127.0.0.1:8000"));
        set(&format!("localhost:123{}", " ".repeat(128)));
        assert_eq!(primary_address(&dir), None);
        #[cfg(unix)]
        {
            let path = dir.join(PRIMARY_MARKER);
            std::fs::rename(&path, dir.join("other")).unwrap();
            std::fs::write(dir.join("other"), "localhost:123").unwrap();
            std::os::unix::fs::symlink(dir.join("other"), &path).unwrap();
            std::os::unix::fs::symlink(dir.join("other"), dir.join(INTERNET_MARKER)).unwrap();
            assert_eq!(primary_address(&dir), None);
            assert!(!internet_on(&dir));
            std::fs::remove_file(path).unwrap();
        }
        set("primary.example.org:8000");
        assert_eq!(primary_address(&dir), None);
        set("127.0.0.1:0");
        assert_eq!(primary_address(&dir), None);
        // A file that is not usable never falls back to the default.
        assert_eq!(cloud_primary(&dir, None), None);
        set("localhost:8100");
        assert_eq!(cloud_primary(&dir, None).as_deref(), Some("localhost:8100"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(primary_address(&dir), None);
        // No file: the gate on this machine, and nothing that is not on it.
        assert_eq!(cloud_primary(&dir, None).as_deref(), Some("127.0.0.1:8000"));
        assert_eq!(cloud_primary(&dir, Some("http://localhost:8123/")).as_deref(), Some("localhost:8123"));
        for elsewhere in ["http://primary.example.org:8000", "https://127.0.0.1:8000", "http://127.0.0.1", "http://127.0.0.1:0", ""] {
            assert_eq!(cloud_primary(&dir, Some(elsewhere)), None, "{elsewhere}");
        }
    }
}
