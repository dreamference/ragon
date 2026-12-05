//! Minimal HTTP/1.1 client for `/api/automations` (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §3.3,
//! §4.1, §4.10).
//!
//! Connects only to loopback, private LAN or NetBird CGNAT (`100.64.0.0/10`) addresses, never to
//! public internet hosts (§4.10). On loopback it can mint a one-time login code in
//! `<codex_home>/web/logins/` (matching `ragon_web_server::auth::issue_login_code`) and trade it
//! for a `ragon_session` cookie; on a paired client it uses `RAGON_AUTOMATIONS_COOKIE` or
//! `<codex_home>/web/device-cookie`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::Rng;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::Environment;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const LOGIN_CODE_LIFETIME_SECS: u64 = 120;

#[derive(Clone, Debug)]
pub struct HttpReply {
    pub status: u16,
    pub body: Value,
}

#[derive(Clone, Debug)]
struct Endpoint {
    host: String,
    port: u16,
    authority: String,
}

pub struct ApiClient {
    authority: String,
    addr: SocketAddr,
    cookie: Option<String>,
    codex_home: std::path::PathBuf,
    is_loopback_target: bool,
}

impl ApiClient {
    /// Client targeting the primary's `/api/automations` when configured (§3.3).
    pub fn primary(env: &Environment) -> Result<Option<Self>, String> {
        let Some(raw) = &env.primary_api_url else {
            return Ok(None);
        };
        let endpoint = parse_http_url(raw)?;
        let is_loopback_target = is_loopback_host(&endpoint.host);
        let addr = resolve_allowed_addr(&endpoint.host, endpoint.port)?;
        verify_local_target(is_loopback_target, addr)?;
        let cookie = env.api_cookie.clone().or_else(|| read_device_cookie(&env.codex_home));
        Ok(Some(Self {
            authority: endpoint.authority,
            addr,
            cookie,
            codex_home: env.codex_home.clone(),
            is_loopback_target,
        }))
    }

    /// Client targeting this machine's own `ragon web` on loopback (`127.0.0.1:<port>`).
    pub fn local_web(env: &Environment) -> Self {
        let port = env.local_web_port;
        Self {
            addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            authority: format!("{}:{port}", Ipv4Addr::LOCALHOST),
            cookie: env.api_cookie.clone().or_else(|| read_device_cookie(&env.codex_home)),
            codex_home: env.codex_home.clone(),
            is_loopback_target: true,
        }
    }

    /// Address a mutation through the authenticated primary index. The unscoped
    /// collection on a legacy scheduler belongs exclusively to its own machine.
    pub fn request_owner(
        &mut self,
        method: &str,
        suffix: &str,
        expected_owner: Option<&str>,
        body: Option<&Value>,
    ) -> Result<HttpReply, String> {
        let index = self.request("GET", "/api/automations", None)?;
        if index.status != 200 {
            return Err(format!("primary ownership lookup failed (HTTP {})", index.status));
        }
        if self.cookie.is_none() {
            return Err("owner forwarding requires an authenticated primary".into());
        }
        let machine = index.body["machine"].as_str().filter(|s| !s.is_empty())
            .ok_or("primary index did not identify its machine")?;
        let owner = if suffix.is_empty() {
            expected_owner.ok_or("create requires an owner")?
        } else {
            let id = suffix.trim_start_matches('/').split('/').next().unwrap_or("");
            let (owner, _) = ragon_automations_sched::api::indexed_automation(&index.body, id)
                .map_err(|err| err.body["error"].as_str().unwrap_or("ownership lookup failed").to_owned())?;
            if expected_owner.is_some_and(|expected| expected != owner) {
                return Err("automation ownership has changed".into());
            }
            owner
        };
        let path = if owner == machine {
            format!("/api/automations{suffix}")
        } else {
            let collection = ragon_automations_sched::api::owner_collection(owner)?;
            format!("{collection}{suffix}")
        };
        self.request(method, &path, body)
    }

    pub fn request(&mut self, method: &str, path: &str, body: Option<&Value>) -> Result<HttpReply, String> {
        let addr = self.addr;
        verify_local_target(self.is_loopback_target, addr)?;
        if self.cookie.is_none() && self.is_loopback_target {
            let web_state = self.codex_home.join("web");
            if web_state.is_dir() {
                self.cookie = Some(loopback_sign_in(&web_state, addr, &self.authority)?);
            }
        }

        let payload = match body {
            Some(val) => serde_json::to_vec(val).map_err(|err| err.to_string())?,
            None => Vec::new(),
        };
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {authority}\r\nOrigin: http://{authority}\r\nAccept: application/json\r\nConnection: close\r\n",
            authority = self.authority
        );
        if let Some(cookie) = &self.cookie {
            let sanitized: String = cookie.chars().filter(|c| *c != '\r' && *c != '\n').collect();
            req.push_str(&format!("Cookie: {sanitized}\r\n"));
        }
        if !payload.is_empty() || matches!(method, "POST" | "PATCH" | "PUT") {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        req.push_str("\r\n");

        let mut wire = Vec::with_capacity(req.len() + payload.len());
        wire.extend_from_slice(req.as_bytes());
        wire.extend_from_slice(&payload);

        let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|err| format!("could not connect to {}: {err}", self.authority))?;
        if self.is_loopback_target {
            verify_local_target(true, stream.peer_addr().map_err(|err| err.to_string())?)?;
        }
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let delivery_error = |err: String| {
            if matches!(method, "GET" | "HEAD") { err } else {
                format!("{err}; delivery unconfirmed, check the owner before retrying")
            }
        };
        stream.write_all(&wire).map_err(|err| delivery_error(err.to_string()))?;
        let raw = read_bounded(&mut stream).map_err(&delivery_error)?;
        let (status, _headers, body_bytes) = split_http_response(&raw).map_err(&delivery_error)?;
        let parsed = match serde_json::from_slice(&body_bytes) {
            Ok(value) => value,
            Err(_) if (200..300).contains(&status) => {
                return Err(delivery_error("missing or invalid JSON response".into()));
            }
            Err(_) => Value::Null,
        };
        Ok(HttpReply { status, body: parsed })
    }
}

/// Whether `ip` is loopback, private LAN, link-local or NetBird CGNAT (`100.64.0.0/10`).
pub fn is_allowed_node_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (64..=127).contains(&octets[1]);
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_allowed_node_ip(IpAddr::V4(mapped));
            }
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
    }
}

fn verify_local_target(local: bool, addr: SocketAddr) -> Result<(), String> {
    if local && !addr.ip().is_loopback() {
        return Err("local sign-in requires a verified loopback address".into());
    }
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn parse_http_url(raw: &str) -> Result<Endpoint, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let rest = trimmed
        .strip_prefix("http://")
        .ok_or_else(|| "primary API URL must start with http://".to_string())?;
    if rest.contains('@') || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return Err("primary API URL must be http://host[:port] without path or credentials".to_string());
    }
    let (host, port) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let (v6, tail) = after_bracket
            .split_once(']')
            .ok_or_else(|| "unclosed IPv6 bracket in primary API URL".to_string())?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| "invalid port in primary API URL".to_string())?,
            None if tail.is_empty() => 3100,
            None => return Err("invalid host/port in primary API URL".to_string()),
        };
        (v6.to_string(), port)
    } else if let Some((h, p)) = rest.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| "invalid port in primary API URL".to_string())?;
        (h.to_string(), port)
    } else {
        (rest.to_string(), 3100)
    };
    if host.trim().is_empty() || host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("invalid host in primary API URL".to_string());
    }
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok(Endpoint { host, port, authority })
}

fn resolve_allowed_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("could not resolve {host}:{port}: {err}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("could not resolve {host}:{port}"));
    }
    for addr in &addrs {
        if !is_allowed_node_ip(addr.ip()) {
            return Err(format!(
                "refusing to connect to {} ({}): automations talk only to loopback, LAN or overlay nodes",
                host,
                addr.ip()
            ));
        }
    }
    Ok(addrs[0])
}

fn read_device_cookie(codex_home: &Path) -> Option<String> {
    let path = codex_home.join("web/device-cookie");
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('=') {
        Some(trimmed.to_string())
    } else {
        Some(format!("ragon_device={trimmed}"))
    }
}

fn loopback_sign_in(web_state: &Path, addr: SocketAddr, authority: &str) -> Result<String, String> {
    verify_local_target(true, addr)?;
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
        .map_err(|err| format!("ragon web is not answering on {authority}: {err}"))?;
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    verify_local_target(true, stream.peer_addr().map_err(|err| err.to_string())?)?;
    let code = issue_login_code(web_state)?;
    let req = format!("GET /login?code={code} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).map_err(|err| err.to_string())?;
    let raw = read_bounded(&mut stream)?;
    let (status, headers, _body) = split_http_response(&raw)?;
    if status != 303 {
        return Err(format!("local sign-in refused (HTTP {status})"));
    }
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("set-cookie")
            && let Some(pair) = value.split(';').next()
            && pair.trim().strip_prefix("ragon_session=").is_some_and(|value| !value.is_empty())
        {
            return Ok(pair.trim().to_string());
        }
    }
    Err("ragon web did not return a session cookie".to_string())
}

fn issue_login_code(web_state: &Path) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    let code: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let hash: String = Sha256::digest(code.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let logins_dir = web_state.join("logins");
    create_private_dir(&logins_dir).map_err(|err| format!("could not create logins directory: {err}"))?;
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let body = json!({ "expires": now_secs + LOGIN_CODE_LIFETIME_SECS }).to_string();
    write_private_file(&logins_dir.join(hash), body.as_bytes())
        .map_err(|err| format!("could not write login code: {err}"))?;
    Ok(code)
}

pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub(crate) fn write_private_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        create_private_dir(parent)?;
    }
    let mut nonce = [0u8; 8];
    rand::rng().fill(&mut nonce);
    let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let staging = path.with_file_name(format!(".{file_name}.{suffix}.tmp"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staging)?;
        if let Err(err) = f.write_all(contents).and_then(|()| f.sync_all()) {
            let _ = std::fs::remove_file(&staging);
            return Err(err);
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(err) = std::fs::write(&staging, contents) {
            let _ = std::fs::remove_file(&staging);
            return Err(err);
        }
    }
    if let Err(err) = std::fs::rename(&staging, path) {
        let _ = std::fs::remove_file(&staging);
        return Err(err);
    }
    Ok(())
}

fn read_bounded(stream: &mut TcpStream) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if buf.len() + n > MAX_RESPONSE_BYTES {
                    return Err("HTTP response exceeded 8 MiB limit".to_string());
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("error reading HTTP response: {err}")),
        }
    }
    Ok(buf)
}

fn split_http_response(raw: &[u8]) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response from ragon web".to_string())?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "empty HTTP status line".to_string())?;
    let mut fields = status_line.split_whitespace();
    if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err("invalid HTTP status line".into());
    }
    let status = fields.next()
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "invalid HTTP status line".to_string())?;
    let mut headers = Vec::new();
    let mut chunked = false;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            let name_trim = name.trim().to_string();
            let val_trim = val.trim().to_string();
            if name_trim.eq_ignore_ascii_case("transfer-encoding")
                && val_trim.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
            headers.push((name_trim, val_trim));
        }
    }
    let rest = &raw[sep + 4..];
    if !chunked {
        for (_, value) in headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("content-length")) {
            if value.parse::<usize>().ok() != Some(rest.len()) {
                return Err("incomplete or invalid HTTP response length".into());
            }
        }
    }
    let body = if chunked { decode_chunked(rest)? } else { rest.to_vec() };
    Ok((status, headers, body))
}

fn decode_chunked(mut rest: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated chunked response".to_string());
        };
        let size_str = String::from_utf8_lossy(&rest[..line_end]);
        let hex_part = size_str.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| "invalid HTTP chunk size".to_string())?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            if !rest.ends_with(b"\r\n") {
                return Err("truncated chunked response".into());
            }
            break;
        }
        if size > MAX_RESPONSE_BYTES || rest.get(size..).is_none_or(|tail| !tail.starts_with(b"\r\n")) {
            return Err("truncated chunk payload".to_string());
        }
        if out.len() + size > MAX_RESPONSE_BYTES {
            return Err("chunked HTTP response exceeded 8 MiB limit".to_string());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_credentials_require_a_loopback_socket_before_issuance() {
        let state = tempfile::tempdir().unwrap();
        let addr = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 1), 0));
        assert!(is_allowed_node_ip(addr.ip()));
        assert!(loopback_sign_in(state.path(), addr, "localhost").unwrap_err().contains("loopback"));
        assert!(!state.path().join("logins").exists());

        let mut client = ApiClient {
            authority: "localhost".into(),
            addr,
            cookie: Some("ragon_session=fixture".into()),
            codex_home: state.path().into(),
            is_loopback_target: true,
        };
        assert!(client.request("GET", "/api/automations", None).unwrap_err().contains("loopback"));
    }

    #[test]
    fn rejected_authorities_do_not_echo_the_input() {
        for url in [
            "http://device:private-fixture@localhost",
            "https://private-fixture",
            "http://localhost:private-fixture",
            "http://[private-fixture",
        ] {
            assert!(!parse_http_url(url).unwrap_err().contains("private-fixture"));
        }
    }
}
