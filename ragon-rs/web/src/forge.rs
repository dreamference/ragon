//! `/forge/`: the node's forge (Forgejo) through `ragon web`, signed in
//! (specs/DREAMFERENCE_RAGON_FORGEJO.md §2.2, §2.7).
//!
//! A paired device with the `control` scope, or this machine's own session, sees the forge signed
//! in as `owner` without typing a password: `ragon web` signs in to the forge itself with the
//! owner's password file and keeps that session here, in the server. A browser signed in with a
//! Ragon account may instead sign in on the forge's own page and use that Forgejo session. Its
//! cookies are scoped to this mount and renamed for that Ragon browser session, so they cannot
//! sign in on the forge's own port. Forgejo's
//! reverse-proxy header sign-in stays off: any process on the node can reach the forge's port.
//!
//! The forge's `ROOT_URL` ends in `/forge/` (the Python side writes it), so its pages link under
//! `/forge/`; Forgejo itself serves at its root, so the prefix is taken off on the way in. Git over
//! HTTP (`…/info/refs`, `git-upload-pack`, `git-receive-pack`) passes through with the client's own
//! credentials and none of ours, only on the LAN and loopback names, never through an overlay
//! front or any other reverse proxy (`Server::through_proxy`): it is what the forge's own port
//! already offers on the LAN, so the clone URLs the forge shows work.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::HeaderMap;
use axum::http::HeaderName;
use axum::http::HeaderValue;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::Uri;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use hyper_util::rt::TokioIo;

use crate::auth;

/// Where the node's forge answers on loopback when the configuration names no other.
pub const DEFAULT_FORGE_URL: &str = "http://127.0.0.1:3200";
/// The path the forge is served under, as its `ROOT_URL` says.
pub const PREFIX: &str = "/forge";
/// The registered callback of the node's `ragon` source (AUTH §14.2).
pub(crate) const OAUTH_CALLBACK: &str = "/forge/user/oauth2/ragon/callback";
/// The forge's own sign-in page, and what is under its OAuth sources.
const SIGN_IN_PAGE: &str = "/forge/user/login";
const OAUTH_ROUTES: &str = "/forge/user/oauth2/";
/// The forge account a paired device is signed in as.
pub const OWNER: &str = "owner";
/// The owner's password, written by `ragon-admin node enable` (FORGEJO §2.2), relative to the
/// folder of the user's configuration file (`~/.config/dreamference`).
pub const PASSWORD_FILE: &str = "forge/owner-password";
/// How long connecting to the forge may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a sign-in may take.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15);

/// The policy for the forge's pages, when the forge sends none of its own: Forgejo's templates
/// carry inline scripts and styles, so this is looser than the UI's; it still keeps everything on
/// this origin.
pub const FORGE_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; worker-src 'self' blob:; media-src 'self' blob:; \
object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'self'";

/// Headers that belong to one connection, never passed on (RFC 9110 §7.6.1), plus the ones this
/// proxy sets itself.
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// The forge's cookies, kept in the server for every signed-in device alike.
#[derive(Default)]
struct Jar {
    cookies: BTreeMap<String, String>,
    signed_in: bool,
}

impl Jar {
    fn header(&self) -> Option<HeaderValue> {
        if self.cookies.is_empty() {
            return None;
        }
        let text = self.cookies.iter().map(|(name, value)| format!("{name}={value}")).collect::<Vec<_>>().join("; ");
        HeaderValue::from_str(&text).ok()
    }

    /// Takes in one `Set-Cookie`: a value, or a removal (empty, or `Max-Age` of zero or less).
    fn absorb(&mut self, set_cookie: &str) {
        let mut parts = set_cookie.split(';');
        let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else { return };
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() {
            return;
        }
        let expired = parts.any(|attribute| {
            let attribute = attribute.trim().to_ascii_lowercase();
            attribute.strip_prefix("max-age=").is_some_and(|age| age.trim().parse::<i64>().map(|age| age <= 0).unwrap_or(false))
        });
        if expired || value.is_empty() {
            self.cookies.remove(name);
        } else {
            self.cookies.insert(name.to_string(), value.to_string());
        }
    }
}

/// What `ragon web` keeps for the forge: the signed-in cookies.
#[derive(Default)]
pub struct ForgeProxy {
    jar: tokio::sync::Mutex<Jar>,
}

/// Where the forge answers: the configured base URL's host and port (plain HTTP only).
pub fn upstream(forge_url: Option<&str>) -> Option<String> {
    let url = forge_url.unwrap_or(DEFAULT_FORGE_URL).trim().trim_end_matches('/');
    let authority = url.strip_prefix("http://")?;
    (!authority.is_empty() && !authority.contains('/') && !authority.contains('@')).then(|| authority.to_string())
}

/// The owner's password file, beside the user's configuration file; None without one.
pub fn password_file(user_config: Option<&Path>) -> Option<PathBuf> {
    Some(user_config?.parent()?.join(PASSWORD_FILE))
}

/// Whether a path under `/forge/` is git's smart HTTP protocol, which carries its own credentials.
pub fn is_git(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("/forge/") else { return false };
    let parts: Vec<&str> = rest.split('/').collect();
    let tail = match parts.as_slice() {
        [owner, repo, tail @ ..] if !owner.is_empty() && !repo.is_empty() => tail,
        _ => return false,
    };
    matches!(tail, ["info", "refs"] | ["git-upload-pack"] | ["git-receive-pack"])
}

/// A `Location` the forge sends, made relative when it points under `/forge/`: Forgejo writes its
/// `ROOT_URL`'s host, which is not the name a phone's front or an address reaches `ragon web` by.
pub fn local_location(location: &str) -> String {
    for scheme in ["http://", "https://"] {
        if let Some(rest) = location.strip_prefix(scheme) {
            let path = rest.find('/').map(|at| &rest[at..]).unwrap_or("/");
            if path == PREFIX || path.starts_with("/forge/") || path.starts_with("/forge?") {
                return path.to_string();
            }
        }
    }
    location.to_string()
}

/// Encodes a form value (`application/x-www-form-urlencoded`).
fn form_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn page(status: StatusCode, title: &str, line: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><title>{title}</title>\
<link rel=\"stylesheet\" href=\"/pair.css\"><main><h1>{title}</h1><p>{line}</p><p><a href=\"/\">Back to Ragon</a></p></main>"
    );
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response()
}

/// Sends one request to the forge and returns its response.
async fn send(authority: &str, request: axum::http::Request<Body>) -> Result<axum::http::Response<hyper::body::Incoming>, String> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(authority))
        .await
        .map_err(|_| "the forge did not answer in time".to_string())?
        .map_err(|_| "the forge is not answering".to_string())?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.map_err(|_| "the forge is not answering".to_string())?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    sender.send_request(request).await.map_err(|_| "the forge closed the connection".to_string())
}

fn is_sign_in_page(response: &axum::http::Response<hyper::body::Incoming>) -> bool {
    response.status().is_redirection()
        && response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|location| local_location(location).starts_with(SIGN_IN_PAGE))
}

impl ForgeProxy {
    pub fn new() -> ForgeProxy {
        ForgeProxy::default()
    }

    /// Signs in as `owner` with the password file, keeping the cookies the forge sets.
    async fn sign_in(&self, jar: &mut Jar, authority: &str, password: &str, host: &str) -> Result<(), String> {
        jar.signed_in = false;
        // The sign-in page first, for the cookies a form post is checked against.
        let first = axum::http::Request::builder()
            .method(Method::GET)
            .uri("/user/login")
            .header(header::HOST, host)
            .body(Body::empty())
            .map_err(|_| "a bad request".to_string())?;
        let response = tokio::time::timeout(SIGN_IN_TIMEOUT, send(authority, first)).await.map_err(|_| "the forge is too slow".to_string())??;
        for value in response.headers().get_all(header::SET_COOKIE) {
            if let Ok(text) = value.to_str() {
                jar.absorb(text);
            }
        }
        let html = axum::body::to_bytes(Body::new(response.into_body()), 4 * 1024 * 1024).await.unwrap_or_default();
        let csrf = csrf_field(&String::from_utf8_lossy(&html));
        let mut form = format!("user_name={}&password={}&remember=on", form_value(OWNER), form_value(password));
        if let Some(csrf) = csrf {
            form.push_str(&format!("&_csrf={}", form_value(&csrf)));
        }
        let mut post = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/user/login")
            .header(header::HOST, host)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(cookies) = jar.header() {
            post = post.header(header::COOKIE, cookies);
        }
        let post = post.body(Body::from(form)).map_err(|_| "a bad request".to_string())?;
        let response = tokio::time::timeout(SIGN_IN_TIMEOUT, send(authority, post)).await.map_err(|_| "the forge is too slow".to_string())??;
        for value in response.headers().get_all(header::SET_COOKIE) {
            if let Ok(text) = value.to_str() {
                jar.absorb(text);
            }
        }
        // Forgejo answers a good sign-in with a redirect away from the sign-in page, and a bad one
        // with the page again (200).
        let away = response.status().is_redirection() && !is_sign_in_page(&response);
        if !away {
            return Err("the forge refused the owner's password".to_string());
        }
        jar.signed_in = true;
        Ok(())
    }

    /// Answers a request under `/forge/`. The caller has checked the credential (or that it is
    /// git's protocol on a LAN name, [`is_git`]).
    /// `password_file` is the owner's password file ([`password_file`], or on a supervised Windows
    /// node the native forge's, node_sidecars.rs `forge_password_file`).
    /// `browser_device` is the account session already verified by the web guard. Such a browser
    /// may hold a Forgejo session of its own, from the forge's sign-in page. Without one it sees
    /// the forge as `owner`, like any other device.
    pub async fn handle(
        &self,
        forge_url: Option<&str>,
        password_file: Option<&Path>,
        browser_device: Option<&str>,
        request: Request,
    ) -> Response {
        let path = request.uri().path().to_string();
        if path == PREFIX {
            let query = request.uri().query().map(|query| format!("?{query}")).unwrap_or_default();
            return (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, format!("{PREFIX}/{query}"))]).into_response();
        }
        let Some(authority) = upstream(forge_url) else {
            return page(StatusCode::NOT_FOUND, "No forge here", "The forge's address is not one this server can reach.");
        };
        let git = is_git(&path);
        let browser_prefix = browser_device.filter(|_| !git).map(|device| format!("ragon_forge_{}_", auth::sha256_hex(device)));
        let own_cookies = browser_prefix.as_deref().and_then(|prefix| browser_cookies(request.headers(), prefix));
        let signing_in = path == SIGN_IN_PAGE || path.starts_with(OAUTH_ROUTES);
        let own_session = browser_prefix.is_some() && (signing_in || own_cookies.is_some());
        let password = password_file.and_then(|file| std::fs::read_to_string(file).ok()).map(|text| text.trim().to_string());
        if password.is_none() && !git && !own_session {
            return page(
                StatusCode::NOT_FOUND,
                "No forge on this node",
                "This node has no forge set up. <code>ragon-admin forge on</code> on the node starts it.",
            );
        }
        let (parts, mut body) = request.into_parts();
        let rest = &path[PREFIX.len()..];
        let target = match parts.uri.query() {
            Some(query) => format!("{rest}?{query}"),
            None => rest.to_string(),
        };
        let Ok(target) = target.parse::<Uri>() else {
            return page(StatusCode::BAD_REQUEST, "Not a forge address", "That address cannot be passed to the forge.");
        };
        let host = parts.headers.get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("localhost").to_string();
        let headers = outgoing_headers(&parts.headers, git);
        let replayable = matches!(parts.method, Method::GET | Method::HEAD);

        let mut ended = None;
        if git || own_session {
            // Git's own credentials, or the browser's own Forgejo session.
            let sent = std::mem::replace(&mut body, Body::empty());
            let response = match send(&authority, build(&parts.method, &target, &headers, own_cookies, sent)).await {
                Ok(response) => response,
                Err(reason) => return page(StatusCode::BAD_GATEWAY, "The forge is not answering", &reason),
            };
            // A page opened with cookies of a sign-in that ended, or was never finished, opens as
            // `owner`. A change is never repeated as someone else.
            let as_owner = own_session && !signing_in && replayable && password.is_some() && is_sign_in_page(&response);
            if !as_owner {
                return incoming(response, None, browser_prefix.as_deref());
            }
            ended = browser_prefix.as_deref();
        }
        let password = password.unwrap_or_default();

        // The lock is held to sign in and to read or take in cookies, never while the forge works.
        let cookies = {
            let mut jar = self.jar.lock().await;
            if !jar.signed_in
                && let Err(reason) = self.sign_in(&mut jar, &authority, &password, &host).await
            {
                return page(StatusCode::BAD_GATEWAY, "Signing in to the forge failed", &format!("{reason}."));
            }
            jar.header()
        };
        let mut response = match send(&authority, build(&parts.method, &target, &headers, cookies, body)).await {
            Ok(response) => response,
            Err(reason) => return page(StatusCode::BAD_GATEWAY, "The forge is not answering", &reason),
        };
        if is_sign_in_page(&response) {
            // The forge's session ended (expired, or signed out on the forge): sign in again, and
            // ask once more when the request can be repeated.
            let cookies = {
                let mut jar = self.jar.lock().await;
                if let Err(reason) = self.sign_in(&mut jar, &authority, &password, &host).await {
                    return page(StatusCode::BAD_GATEWAY, "Signing in to the forge failed", &format!("{reason}."));
                }
                jar.header()
            };
            if replayable {
                response = match send(&authority, build(&parts.method, &target, &headers, cookies, Body::empty())).await {
                    Ok(response) => response,
                    Err(reason) => return page(StatusCode::BAD_GATEWAY, "The forge is not answering", &reason),
                };
            }
        }
        let mut jar = self.jar.lock().await;
        let mut out = incoming(response, Some(&mut jar), None);
        for expired in ended.map(|prefix| expired_cookies(&parts.headers, prefix)).unwrap_or_default() {
            out.headers_mut().append(header::SET_COOKIE, expired);
        }
        out
    }
}

/// The `_csrf` field of a Forgejo form, when the page has one (older releases did).
fn csrf_field(html: &str) -> Option<String> {
    let at = html.find("name=\"_csrf\"")?;
    let rest = &html[at..];
    let value = rest.find("value=\"")? + "value=\"".len();
    let end = rest[value..].find('"')?;
    Some(rest[value..value + end].to_string())
}

/// The request's headers as the forge gets them: without this server's cookies, without the
/// connection's own headers, and without credentials unless git's protocol carries them.
fn outgoing_headers(headers: &HeaderMap, git: bool) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        let lower = name.as_str();
        if HOP_BY_HOP.contains(&lower) || lower == "cookie" || lower.starts_with("x-forwarded-") || lower == "forwarded" {
            continue;
        }
        if lower == "authorization" && !git {
            continue;
        }
        out.append(name.clone(), value.clone());
    }
    out
}

/// Remove the mount's namespace before forwarding cookies from this browser session.
fn browser_cookies(headers: &HeaderMap, prefix: &str) -> Option<HeaderValue> {
    let cookies = headers.get_all(header::COOKIE).iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().strip_prefix(prefix))
        .collect::<Vec<_>>().join("; ");
    if cookies.is_empty() {
        return None;
    }
    HeaderValue::from_str(&cookies).ok()
}

/// Removals of the cookies this browser session holds for the mount.
fn expired_cookies(headers: &HeaderMap, prefix: &str) -> Vec<HeaderValue> {
    headers.get_all(header::COOKIE).iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('=').map(|(name, _)| name))
        .filter(|name| name.starts_with(prefix))
        .filter_map(|name| HeaderValue::from_str(&format!("{name}=; Path={PREFIX}/; Max-Age=0")).ok())
        .collect()
}

/// Keep the cookie on this host and under the mount, preserving its lifetime and security flags.
fn browser_set_cookie(value: &HeaderValue, prefix: &str) -> Option<HeaderValue> {
    let mut parts = value.to_str().ok()?.split(';').map(str::trim);
    let pair = parts.next()?;
    let (name, _) = pair.split_once('=')?;
    if name.is_empty() {
        return None;
    }
    let mut scoped = format!("{prefix}{pair}; Path={PREFIX}/");
    for attr in parts {
        let name = attr.split('=').next().unwrap_or_default().trim();
        if !attr.is_empty() && !name.eq_ignore_ascii_case("path") && !name.eq_ignore_ascii_case("domain") {
            scoped.push_str("; ");
            scoped.push_str(attr);
        }
    }
    HeaderValue::from_str(&scoped).ok()
}

fn build(method: &Method, target: &Uri, headers: &HeaderMap, cookies: Option<HeaderValue>, body: Body) -> axum::http::Request<Body> {
    let mut request = axum::http::Request::new(body);
    *request.method_mut() = method.clone();
    *request.uri_mut() = target.clone();
    *request.headers_mut() = headers.clone();
    if let Some(cookies) = cookies {
        request.headers_mut().insert(header::COOKIE, cookies);
    }
    request
}

/// Keep owner and browser cookies separate, make mounted redirects relative, and set a default policy.
fn incoming(
    response: axum::http::Response<hyper::body::Incoming>,
    jar: Option<&mut Jar>,
    browser_prefix: Option<&str>,
) -> Response {
    let (parts, body) = response.into_parts();
    let mut out = Response::new(Body::new(body));
    *out.status_mut() = parts.status;
    let mut jar = jar;
    for (name, value) in &parts.headers {
        let lower = name.as_str();
        if HOP_BY_HOP.contains(&lower) {
            continue;
        }
        if lower == "set-cookie" {
            if let Some(value) = browser_prefix.and_then(|prefix| browser_set_cookie(value, prefix)) {
                out.headers_mut().append(header::SET_COOKIE, value);
            }
            if let (Some(jar), Ok(text)) = (jar.as_deref_mut(), value.to_str()) {
                jar.absorb(text);
            }
            continue;
        }
        if lower == "location"
            && let Ok(text) = value.to_str()
            && let Ok(local) = HeaderValue::from_str(&local_location(text))
        {
            out.headers_mut().append(header::LOCATION, local);
            continue;
        }
        out.headers_mut().append(name.clone(), value.clone());
    }
    out.headers_mut().entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(FORGE_CSP));
    out.headers_mut().entry(HeaderName::from_static("x-frame-options")).or_insert(HeaderValue::from_static("SAMEORIGIN"));
    out
}

/// Whether a request may see the forge signed in: this machine's own session, or a paired browser
/// with the `control` scope. A `watch` device follows threads; it gets no write access anywhere.
pub fn may_sign_in(state_dir: &Path, owner_session: bool, headers: &HeaderMap) -> bool {
    if owner_session {
        return true;
    }
    let cookies = headers.get(header::COOKIE).and_then(|value| value.to_str().ok());
    auth::device_for_cookie(state_dir, cookies).is_some_and(|device| device.scope == auth::Scope::Control)
}

/// The page a `watch` device gets instead of the forge.
pub fn watch_only() -> Response {
    page(
        StatusCode::FORBIDDEN,
        "The forge needs control",
        "This device is paired to watch only. The node's owner can give it control on the Devices page.",
    )
}

/// How the Admin caller reached `ragon web`, for projecting a selected-node Forge link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminLinkContext<'a> {
    Web { origin: &'a str, may_sign_in: bool },
    Desktop { host: &'a str },
    ApiKey,
}

fn valid_host_label(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let tb = trimmed.as_bytes();
    let stripped = if tb.len() > 6 && tb[tb.len() - 6..].eq_ignore_ascii_case(b".local") {
        &trimmed[..trimmed.len() - 6]
    } else {
        trimmed
    };
    let bytes = stripped.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return None;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return None;
    }
    if !bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') {
        return None;
    }
    Some(stripped.to_ascii_lowercase())
}

fn clean_authority(host: &str) -> Option<String> {
    let trimmed = host.trim();
    if trimmed.is_empty()
        || trimmed.contains(['@', '/', '?', '#', '\\'])
        || trimmed.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (v6, tail) = rest.split_once(']')?;
        v6.parse::<std::net::Ipv6Addr>().ok()?;
        if !tail.is_empty() {
            let port = crate::ascii_uint::<u16>(tail.strip_prefix(':')?).filter(|p| *p > 0)?;
            return Some(format!("[{}]:{port}", v6.to_ascii_lowercase()));
        }
        return Some(format!("[{}]", v6.to_ascii_lowercase()));
    }
    let (name, port) = match trimmed.rsplit_once(':') {
        Some((name, port)) => {
            let parsed = crate::ascii_uint::<u16>(port).filter(|p| *p > 0)?;
            (name, Some(parsed))
        }
        None => (trimmed, None),
    };
    if name.is_empty()
        || name.contains(':')
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    Some(match port {
        Some(port) => format!("{}:{port}", name.to_ascii_lowercase()),
        None => name.to_ascii_lowercase(),
    })
}

fn clean_origin(origin: &str) -> Option<String> {
    let trimmed = origin.trim().trim_end_matches('/');
    let (scheme, rest) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https://", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http://", rest)
    } else {
        return None;
    };
    let authority = clean_authority(rest)?;
    Some(format!("{scheme}{authority}"))
}

/// Projects the selected node's trusted Forge admin link into `forge.status` fields, refusing
/// unauthorized callers and unavailable or untrusted destinations with zero credentials.
#[allow(clippy::too_many_arguments)]
pub fn project_admin_link(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    selected_node: &str,
    primary_node: Option<&str>,
    selected_name: Option<&str>,
    web_port: u16,
    forge_url: Option<&str>,
    local_password_ready: Option<bool>,
    overlay: bool,
    context: AdminLinkContext<'_>,
) {
    use serde_json::Value;

    fields.remove("adminUrl");
    fields.remove("linkRefused");
    let refuse = |fields: &mut serde_json::Map<String, Value>, why: &str| {
        fields.insert("adminUrl".to_string(), Value::Null);
        fields.insert("linkRefused".to_string(), Value::String(why.to_string()));
    };
    if overlay {
        return refuse(fields, "unauthorized");
    }
    let local_base = match context {
        AdminLinkContext::ApiKey | AdminLinkContext::Web { may_sign_in: false, .. } => {
            return refuse(fields, "unauthorized");
        }
        AdminLinkContext::Web { origin, may_sign_in: true } => {
            let Some(base) = clean_origin(origin) else {
                return refuse(fields, "unauthorized");
            };
            base
        }
        AdminLinkContext::Desktop { host } => {
            let Some(authority) = clean_authority(host) else {
                return refuse(fields, "unauthorized");
            };
            format!("http://{authority}")
        }
    };
    let Some(primary_id) = primary_node else {
        return refuse(fields, "unavailable");
    };
    let ready = fields.get("enabled").and_then(Value::as_bool) == Some(true)
        && fields.get("running").and_then(Value::as_bool) == Some(true)
        && matches!(fields.get("role").and_then(Value::as_str), Some("record" | "mirror"))
        && fields.get("ownerReady").and_then(Value::as_bool) == Some(true)
        && fields
            .get("nodeId")
            .is_none_or(|id| id.is_null() || id.as_str() == Some(selected_node));
    if !ready {
        return refuse(fields, "unavailable");
    }
    let url = if selected_node == primary_id {
        if upstream(forge_url).is_none() || local_password_ready == Some(false) {
            return refuse(fields, "unavailable");
        }
        format!("{local_base}{PREFIX}/")
    } else {
        if fields.get("webShared").and_then(Value::as_bool) != Some(true) {
            return refuse(fields, "unavailable");
        }
        let Some(label) = selected_name.and_then(valid_host_label) else {
            return refuse(fields, "unavailable");
        };
        match fields.get("host") {
            None | Some(Value::Null) => {}
            Some(Value::String(reported)) if valid_host_label(reported).as_deref() == Some(label.as_str()) => {}
            Some(_) => return refuse(fields, "unavailable"),
        }
        match fields.get("webPort") {
            None | Some(Value::Null) => {}
            Some(port) if port.as_u64() == Some(u64::from(web_port)) => {}
            Some(_) => return refuse(fields, "unavailable"),
        }
        format!("https://{label}.local:{web_port}{PREFIX}/")
    };
    if url.contains(['@', '?', '#']) || !url.ends_with("/forge/") {
        return refuse(fields, "unavailable");
    }
    fields.insert("adminUrl".to_string(), Value::String(url));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_paths_are_recognised_and_nothing_else() {
        assert!(is_git("/forge/dreamference/ragon.git/info/refs"));
        assert!(is_git("/forge/dreamference/ragon.git/git-upload-pack"));
        assert!(is_git("/forge/dreamference/ragon/git-receive-pack"));
        assert!(!is_git("/forge/dreamference/ragon"));
        assert!(!is_git("/forge/dreamference/ragon/src/branch/main/info/refs"));
        assert!(!is_git("/forge//x/info/refs"));
        assert!(!is_git("/ws"));
        assert!(!is_git("/forge/user/login"));
    }

    #[test]
    fn locations_under_the_prefix_become_relative() {
        assert_eq!(local_location("http://gx10-1a2b.local:3100/forge/user/login"), "/forge/user/login");
        assert_eq!(local_location("https://front.example/forge/x?y=1"), "/forge/x?y=1");
        assert_eq!(local_location("/forge/"), "/forge/");
        assert_eq!(local_location("https://elsewhere.example/other"), "https://elsewhere.example/other");
    }

    #[test]
    fn the_jar_keeps_values_and_drops_removals() {
        let mut jar = Jar::default();
        jar.absorb("session=abc; Path=/forge; HttpOnly; SameSite=Lax");
        jar.absorb("lang=en-US; Path=/forge");
        jar.absorb("persistent=; Path=/forge/; Max-Age=0");
        assert_eq!(jar.header().unwrap(), "lang=en-US; session=abc");
        jar.absorb("session=; Path=/forge/; Max-Age=0; HttpOnly");
        jar.absorb("lang=fr; Max-Age=-1");
        assert!(jar.header().is_none());
    }

    #[test]
    fn upstream_takes_plain_http_only() {
        assert_eq!(upstream(None).as_deref(), Some("127.0.0.1:3200"));
        assert_eq!(upstream(Some("http://127.0.0.1:9/")).as_deref(), Some("127.0.0.1:9"));
        assert_eq!(upstream(Some("https://127.0.0.1:9")), None);
        assert_eq!(upstream(Some("http://user@127.0.0.1:9")), None);
        assert_eq!(upstream(Some("http://127.0.0.1:9/sub")), None);
    }

    #[test]
    fn form_values_are_encoded() {
        assert_eq!(form_value("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(csrf_field("<input name=\"_csrf\" value=\"tok\">").as_deref(), Some("tok"));
        assert_eq!(csrf_field("<input name=\"user_name\">"), None);
    }

    #[test]
    fn project_admin_link_validates_destinations_and_strips_untrusted_urls() {
        use serde_json::json;

        let mut primary_fields = json!({
            "nodeId": "n1",
            "enabled": true,
            "running": true,
            "role": "record",
            "ownerReady": true,
            "adminUrl": "https://owner:secret@evil.example/forge/"
        })
        .as_object()
        .unwrap()
        .clone();
        project_admin_link(
            &mut primary_fields,
            "n1",
            Some("n1"),
            Some("studio"),
            3100,
            None,
            Some(true),
            false,
            AdminLinkContext::Web { origin: "https://studio.local:3100", may_sign_in: true },
        );
        assert_eq!(primary_fields["adminUrl"], json!("https://studio.local:3100/forge/"));
        assert!(!primary_fields.contains_key("linkRefused"));

        // Watch / unauthorized web caller gets refused even when node is ready.
        project_admin_link(
            &mut primary_fields,
            "n1",
            Some("n1"),
            Some("studio"),
            3100,
            None,
            Some(true),
            false,
            AdminLinkContext::Web { origin: "https://studio.local:3100", may_sign_in: false },
        );
        assert!(primary_fields["adminUrl"].is_null());
        assert_eq!(primary_fields["linkRefused"], json!("unauthorized"));

        // Member node projects distinct .local destination only when webShared and host matches.
        let mut member_fields = json!({
            "nodeId": "n2",
            "host": "attic",
            "webPort": 3100,
            "webShared": true,
            "enabled": true,
            "running": true,
            "role": "mirror",
            "ownerReady": true
        })
        .as_object()
        .unwrap()
        .clone();
        project_admin_link(
            &mut member_fields,
            "n2",
            Some("n1"),
            Some("attic"),
            3100,
            None,
            None,
            false,
            AdminLinkContext::Desktop { host: "127.0.0.1:3100" },
        );
        assert_eq!(member_fields["adminUrl"], json!("https://attic.local:3100/forge/"));

        // Host mismatch or webShared=false refuses as unavailable.
        member_fields.insert("host".into(), json!("spoofed-host"));
        project_admin_link(
            &mut member_fields,
            "n2",
            Some("n1"),
            Some("attic"),
            3100,
            None,
            None,
            false,
            AdminLinkContext::Desktop { host: "127.0.0.1:3100" },
        );
        assert!(member_fields["adminUrl"].is_null());
        assert_eq!(member_fields["linkRefused"], json!("unavailable"));
    }

    #[test]
    fn non_ascii_names_and_hosts_refuse_without_panicking() {
        use serde_json::json;
        for (name, host) in [("abc\u{e9}xxxxx", "attic"), ("attic", "abc\u{e9}xxxxx"), ("caf\u{e9}\u{e9}\u{e9}", "attic"), ("attic", "h\u{e9}llo\u{e9}\u{e9}"), ("\u{e9}\u{e9}\u{e9}\u{e9}", "\u{e9}\u{e9}\u{e9}")] {
            let mut fields = serde_json::Map::new();
            for (k, v) in [
                ("enabled", json!(true)),
                ("running", json!(true)),
                ("role", json!("mirror")),
                ("ownerReady", json!(true)),
                ("webShared", json!(true)),
                ("host", json!(host)),
            ] {
                fields.insert(k.into(), v);
            }
            project_admin_link(
                &mut fields,
                "n2",
                Some("n1"),
                Some(name),
                3100,
                None,
                None,
                false,
                AdminLinkContext::Desktop { host: "127.0.0.1:3100" },
            );
            assert!(fields["adminUrl"].is_null());
            assert_eq!(fields["linkRefused"], json!("unavailable"));
        }
    }
}

#[cfg(test)]
mod radix_plus_tests {
    use super::*;

    #[test]
    fn a_signed_port_in_a_forge_host_is_refused() {
        assert_eq!(clean_authority("example.org:8443").as_deref(), Some("example.org:8443"));
        assert_eq!(clean_authority("example.org:+8443"), None);
        assert_eq!(clean_authority("example.org:\u{668}443"), None);
        assert_eq!(clean_authority("[::1]:+8443"), None);
    }
}
