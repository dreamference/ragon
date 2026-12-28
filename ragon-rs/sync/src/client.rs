//! The agent's side of the hub's routes: pinned HTTPS to a paired node or direct loopback.
//! A device secret authorizes requests. The client follows no redirects and uses no proxy.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

use ragon_remote_node::primary_trust::Trust;
use serde_json::Value;
use serde_json::json;

/// What an upload came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Uploaded {
    Taken { length: u64, hash: String },
    /// The hub holds something else at that offset: here is its length and hash.
    Mismatch { length: u64, hash: String },
    /// Another device owns the thread: publish under these ids.
    Owned { fork: String, thread: String },
    /// The thread was deleted.
    Gone,
}

/// What a request for the hub says besides the bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadParams {
    pub offset: u64,
    pub prefix: String,
    pub thread: Option<String>,
    pub file: Option<String>,
    pub archived: bool,
    pub fork_of: Option<String>,
}

#[derive(Clone)]
pub struct HubClient {
    base: String,
    node: Option<String>,
    secret: String,
    http: reqwest::Client,
    pairing: Option<(std::path::PathBuf, crate::config::DeviceFile, Option<String>)>,
}

/// A validated destination for pairing and for the existing sync agent.
pub struct HubEndpoint {
    base: String,
    tls: Option<(String, Vec<SocketAddr>, Trust)>,
}

impl HubEndpoint {
    pub fn loopback(port: u16) -> Self {
        Self { base: format!("http://127.0.0.1:{port}"), tls: None }
    }

    pub fn remote(host: &str, port: u16, addresses: &[IpAddr], node: &str, ca: &[u8]) -> Result<Self, String> {
        let literal = host.parse::<IpAddr>().ok();
        if literal.is_none() && (host.is_empty() || !host.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.'))) {
            return Err("The sync hub requires a host name and port".to_string());
        }
        let authority = if host.contains(':') { format!("[{host}]") } else { host.to_string() };
        let base = format!("https://{authority}:{port}");
        let url = reqwest::Url::parse(&base).map_err(|err| err.to_string())?;
        let name = url.host_str().ok_or("The sync hub URL has no host")?;
        if let Ok(ip) = name.trim_matches(['[', ']']).parse::<IpAddr>()
            && (literal != Some(ip) || !ragon_airgapped::private_ip(ip.to_canonical()))
        {
            return Err("The sync hub must be on your own network".to_string());
        }
        let sockets = if addresses.is_empty() {
            (host, port).to_socket_addrs().map_err(|err| format!("Could not resolve the sync hub: {err}"))?.collect()
        } else {
            // Discovery names every address of the node, a global IPv6 one beside the private IPv4 one: only the
            // own-network ones are ever dialled.
            addresses.iter().filter(|ip| ragon_airgapped::private_ip(ip.to_canonical())).map(|ip| SocketAddr::new(*ip, port)).collect::<Vec<_>>()
        };
        if sockets.is_empty() || sockets.iter().any(|socket| !ragon_airgapped::private_ip(socket.ip().to_canonical())) {
            return Err("The sync hub must be on your own network".to_string());
        }
        let trust = Trust { pem: ca.to_vec(), node: Some(node.to_string()), at_door: false, system: false, any_name: false };
        Ok(Self { base, tls: Some((name.to_string(), sockets, trust)) })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn from_loopback_url(base: &str) -> Result<Self, String> {
        let base = base.trim_end_matches('/');
        let url = reqwest::Url::parse(base).map_err(|err| err.to_string())?;
        let loopback = url.host_str().and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|ip| ip.to_canonical().is_loopback());
        if url.scheme() != "http" || !loopback || url.path() != "/" || !url.username().is_empty()
            || url.password().is_some() || url.query().is_some() || url.fragment().is_some()
        {
            return Err("Remote sync requires HTTPS and the paired node's certificate".to_string());
        }
        Ok(Self { base: base.to_string(), tls: None })
    }

    fn client(&self, timeout: Duration) -> Result<reqwest::Client, String> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(timeout);
        if let Some((host, addresses, trust)) = &self.tls {
            let config = trust.config().map_err(|err| format!("The sync hub's paired certificate is invalid: {err}"))?;
            builder = builder.https_only(true).use_preconfigured_tls(config).resolve_to_addrs(host, addresses);
        }
        builder.build().map_err(|err| format!("Could not make a sync client: {err}"))
    }
}

/// The text of a refusal, from its JSON `error` when it has one.
async fn refusal(response: reqwest::Response) -> String {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    format!("the hub answered {status}: {}", json_error(&text).unwrap_or_else(|| text.trim().to_string()))
}

fn json_error(text: &str) -> Option<String> {
    serde_json::from_str::<Value>(text).ok()?.get("error")?.as_str().map(str::to_string)
}

/// Pairs a device with a direct loopback hub.
pub async fn pair(base: &str, code: &str, name: &str) -> Result<(String, String), String> {
    pair_with(&HubEndpoint::from_loopback_url(base)?, code, name).await
}

/// Pairs a device with its validated hub, returning the device id and secret.
pub async fn pair_with(endpoint: &HubEndpoint, code: &str, name: &str) -> Result<(String, String), String> {
    let base = endpoint.base();
    let response = endpoint.client(Duration::from_secs(30))?
        .post(format!("{base}/api/sync/pair"))
        .header("Origin", base)
        .json(&json!({ "code": code, "name": name }))
        .send()
        .await
        .map_err(|err| format!("could not reach the node's ragon web at {base}: {err}"))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("the node's hub is off: run `ragon sync enable` on the node first".to_string());
    }
    if !response.status().is_success() {
        return Err(refusal(response).await);
    }
    let value: Value = response.json().await.map_err(|err| err.to_string())?;
    let device = value.get("device").and_then(Value::as_str).ok_or("the hub gave no device id")?;
    let secret = value.get("secret").and_then(Value::as_str).ok_or("the hub gave no secret")?;
    Ok((device.to_string(), secret.to_string()))
}

impl HubClient {
    pub fn new(base: &str, secret: &str) -> Result<HubClient, String> {
        Self::with_endpoint(&HubEndpoint::from_loopback_url(base)?, secret)
    }

    pub fn with_endpoint(endpoint: &HubEndpoint, secret: &str) -> Result<Self, String> {
        Ok(Self {
            base: endpoint.base().to_string(),
            node: endpoint.tls.as_ref().and_then(|(_, _, trust)| trust.node.clone()),
            secret: secret.to_string(),
            http: endpoint.client(Duration::from_secs(60))?,
            pairing: None,
        })
    }

    pub(crate) fn bound_to(mut self, home: &std::path::Path, device: &crate::config::DeviceFile) -> Result<Self, String> {
        let mark = crate::config::stop_mark(home).map_err(|err| format!("the sync folder could not be read: {err}"))?;
        self.pairing = Some((home.to_path_buf(), device.clone(), mark));
        Ok(self)
    }

    pub(crate) fn check_pairing(&self) -> Result<(), String> {
        if let Some((home, device, mark)) = &self.pairing {
            if crate::config::stopped_since(home, mark) {
                return Err("sync was disabled on this device".into());
            }
            match device.is_current(home) {
                Ok(true) => {}
                Ok(false) => return Err("sync pairing ended".into()),
                Err(_) => return Err("sync pairing could not be read".into()),
            }
        }
        Ok(())
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn node(&self) -> Option<&str> {
        self.node.as_deref()
    }

    /// The local receipt journal follows the pairing across changes of address.
    pub(crate) fn pairing_key(&self) -> String {
        ragon_web_server::auth::sha256_hex(&self.secret)
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http.request(method, format!("{}{path}", self.base)).bearer_auth(&self.secret).header("Origin", &self.base)
    }

    async fn send(&self, builder: reqwest::RequestBuilder) -> Result<reqwest::Response, String> {
        self.check_pairing()?;
        builder.send().await.map_err(|err| format!("could not reach the hub at {}: {err}", self.base))
    }

    pub async fn status(&self) -> Result<Value, String> {
        let response = self.send(self.request(reqwest::Method::GET, "/api/sync/status")).await?;
        if !response.status().is_success() {
            return Err(refusal(response).await);
        }
        response.json().await.map_err(|err| err.to_string())
    }

    /// Every change after `since`; with `wait`, held by the hub until there is one.
    pub async fn manifest(&self, since: u64, wait: u64) -> Result<Value, String> {
        let response = self.send(self.request(reqwest::Method::GET, &format!("/api/sync/manifest?since={since}&wait={wait}"))).await?;
        if !response.status().is_success() {
            return Err(refusal(response).await);
        }
        response.json().await.map_err(|err| err.to_string())
    }

    pub async fn upload(&self, rollout: &str, params: &UploadParams, bytes: Vec<u8>) -> Result<Uploaded, String> {
        let mut query: Vec<(&str, String)> = vec![("offset", params.offset.to_string()), ("prefix", params.prefix.clone())];
        if let Some(thread) = &params.thread {
            query.push(("thread", thread.clone()));
        }
        if let Some(file) = &params.file {
            query.push(("file", file.clone()));
        }
        if params.archived {
            query.push(("archived", "1".to_string()));
        }
        if let Some(fork_of) = &params.fork_of {
            query.push(("fork_of", fork_of.clone()));
        }
        let builder = self.request(reqwest::Method::PUT, &format!("/api/sync/rollouts/{rollout}")).query(&query).body(bytes);
        let response = self.send(builder).await?;
        let status = response.status();
        if status == reqwest::StatusCode::GONE {
            return Ok(Uploaded::Gone);
        }
        if !status.is_success() && status != reqwest::StatusCode::CONFLICT {
            return Err(refusal(response).await);
        }
        let value: Value = response.json().await.map_err(|err| err.to_string())?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let length = value.get("length").and_then(Value::as_u64).unwrap_or(0);
        Ok(match (status.is_success(), value.get("error").and_then(Value::as_str)) {
            (true, _) => Uploaded::Taken { length, hash: text("hash") },
            (false, Some("owned")) => Uploaded::Owned { fork: text("fork"), thread: text("thread") },
            _ => Uploaded::Mismatch { length, hash: text("hash") },
        })
    }

    async fn post(&self, path: &str, body: Value) -> Result<Value, String> {
        let response = self.send(self.request(reqwest::Method::POST, path).json(&body)).await?;
        if !response.status().is_success() {
            return Err(refusal(response).await);
        }
        response.json().await.map_err(|err| err.to_string())
    }

    /// A thread's archive state or name, with this device's clock reading.
    pub async fn set_meta(&self, thread: &str, body: Value) -> Result<Value, String> {
        self.post(&format!("/api/sync/threads/{thread}/meta"), body).await
    }

    /// Deletes a thread everywhere; `false` when the hub says it has no such thread. A hub that is
    /// off, or no longer knows this device, answers 404 too, but in plain text: that is an error.
    pub async fn delete(&self, thread: &str) -> Result<bool, String> {
        let path = format!("/api/sync/threads/{thread}/delete");
        let response = self.send(self.request(reqwest::Method::POST, &path).json(&json!({}))).await?;
        let status = response.status();
        if status.is_success() {
            return Ok(true);
        }
        let text = response.text().await.unwrap_or_default();
        match json_error(&text) {
            Some(said) if status == reqwest::StatusCode::NOT_FOUND && said == "no such thread" => Ok(false),
            said => Err(format!("the hub answered {status}: {}", said.unwrap_or_else(|| text.trim().to_string()))),
        }
    }

    /// Takes this device's thread off the hub, without deleting it anywhere (`[sync] exclude`).
    pub async fn withdraw(&self, thread: &str) -> Result<Value, String> {
        self.post(&format!("/api/sync/threads/{thread}/withdraw"), json!({})).await
    }

    /// A host's post (`/api/sync/host`, SYNC §18.2): its events and acks; the answer carries the
    /// commands for it. With `wait`, held by the hub until a command comes.
    pub async fn host(&self, body: Value, wait: u64) -> Result<Value, String> {
        let builder = self.request(reqwest::Method::POST, &format!("/api/sync/host?wait={wait}")).json(&body);
        let response = self.send(builder).await?;
        if !response.status().is_success() {
            return Err(refusal(response).await);
        }
        response.json().await.map_err(|err| err.to_string())
    }

    /// Ends this device's credential on the hub (`ragon sync forget`).
    pub async fn forget(&self) -> Result<Value, String> {
        self.post("/api/sync/forget", json!({})).await
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::*;

    const SECRET: &str = "not-a-secret";
    const HUB_PORT: u16 = 3100;
    const PRIVATE_V4: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 50, 10));
    const PUBLIC_V4: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 10));
    const GLOBAL_V6: IpAddr = IpAddr::V6(std::net::Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 10));

    fn assert_only_private_ipv4_is_pinned(addresses: &[IpAddr]) {
        let endpoint = HubEndpoint::remote("hub.test", HUB_PORT, addresses, "fixture", b"")
            .expect("discovery with a private IPv4 address should produce a sync endpoint");
        let (host, sockets, _) = endpoint.tls.expect("a remote hub must use pinned TLS");
        // These are the only sockets handed to the HTTP client's resolver for this host.
        assert_eq!(host, "hub.test");
        assert_eq!(sockets, [SocketAddr::new(PRIVATE_V4, HUB_PORT)]);
    }

    #[test]
    fn discovered_hub_uses_private_ipv4_when_global_ipv6_is_also_advertised() {
        assert_only_private_ipv4_is_pinned(&[PRIVATE_V4, GLOBAL_V6]);
    }

    #[test]
    fn discovered_hub_uses_private_ipv4_when_global_ipv6_is_advertised_first() {
        assert_only_private_ipv4_is_pinned(&[GLOBAL_V6, PRIVATE_V4]);
    }

    fn assert_off_network_refusal(host: &str, addresses: &[IpAddr]) {
        assert_eq!(
            HubEndpoint::remote(host, HUB_PORT, addresses, "fixture", b"").err().as_deref(),
            Some("The sync hub must be on your own network"),
        );
    }

    #[test]
    fn discovered_hub_with_only_public_addresses_is_refused() {
        assert_off_network_refusal("hub.test", &[PUBLIC_V4, GLOBAL_V6]);
    }

    #[test]
    fn public_literal_hub_is_refused_even_with_a_private_advertised_address() {
        assert_off_network_refusal(&PUBLIC_V4.to_string(), &[PRIVATE_V4]);
    }

    // Run the two DNS guards in a network namespace with a private hosts file:
    // public-hub.test maps to PUBLIC_V4, mixed-hub.test to PUBLIC_V4 and PRIVATE_V4.
    // Neither test should use the machine's live DNS.
    fn assert_fixture_dns_refusal(host: &str, expected: &[IpAddr]) {
        let mut resolved: Vec<_> = (host, HUB_PORT)
            .to_socket_addrs()
            .expect("the isolated hosts fixture must resolve")
            .map(|socket| socket.ip())
            .collect();
        resolved.sort_unstable();
        resolved.dedup();
        assert_eq!(resolved, expected, "the resolver must use the isolated hosts fixture");
        assert_off_network_refusal(host, &[]);
    }

    #[test]
    #[ignore = "requires an isolated hosts fixture; see the DNS guard setup above"]
    fn dns_hub_resolving_only_to_public_addresses_is_refused() {
        assert_fixture_dns_refusal("public-hub.test", &[PUBLIC_V4]);
    }

    #[test]
    #[ignore = "requires an isolated hosts fixture; see the DNS guard setup above"]
    fn dns_hub_resolving_to_both_private_and_public_addresses_is_refused() {
        assert_fixture_dns_refusal("mixed-hub.test", &[PUBLIC_V4, PRIVATE_V4]);
    }

    #[test]
    fn discovered_hub_keeps_other_own_network_address_ranges() {
        let own_network = [
            IpAddr::V6(std::net::Ipv6Addr::new(0xfd12, 0, 0, 0, 0, 0, 0, 1)),
            IpAddr::V6(std::net::Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 1)),
        ];
        let endpoint = HubEndpoint::remote("hub.test", HUB_PORT, &own_network, "fixture", b"")
            .expect("the sync endpoint must keep accepting local and overlay address ranges");
        let (_, sockets, _) = endpoint.tls.expect("a remote hub must pin its addresses");
        assert_eq!(sockets, own_network.map(|ip| SocketAddr::new(ip, HUB_PORT)));
    }

    #[test]
    fn empty_advertised_addresses_fall_back_to_resolving_the_host() {
        let loopback = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        let endpoint = HubEndpoint::remote(&loopback.to_string(), HUB_PORT, &[], "fixture", b"")
            .expect("an empty advertisement should still allow an own-network host");
        let (_, sockets, _) = endpoint.tls.expect("a remote hub must pin its addresses");
        assert_eq!(sockets, [SocketAddr::new(loopback, HUB_PORT)]);
    }

    /// A stand-in hub on loopback: one canned answer, resolving to the request it was asked.
    async fn stand_in(status: &str, body: &str) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let answer = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&request);
                if let Some((head, sent)) = text.split_once("\r\n\r\n") {
                    let length = head
                        .lines()
                        .find_map(|line| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("content-length")).and_then(|(_, value)| value.trim().parse::<usize>().ok()))
                        .unwrap_or(0);
                    if sent.len() >= length {
                        break;
                    }
                }
            }
            socket.write_all(answer.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&request).into_owned()
        });
        (base, served)
    }

    fn first_line(request: &str) -> &str {
        request.lines().next().unwrap_or_default()
    }

    /// An upload with the default parameters against one canned answer.
    async fn upload_answered(status: &str, body: &str) -> Result<Uploaded, String> {
        let (base, served) = stand_in(status, body).await;
        let outcome = HubClient::new(&base, SECRET).unwrap().upload("r1", &UploadParams::default(), b"line\n".to_vec()).await;
        served.await.unwrap();
        outcome
    }

    #[test]
    fn a_hub_address_loses_its_trailing_slashes() {
        assert_eq!(HubClient::new("http://127.0.0.1:3100/", SECRET).unwrap().base(), "http://127.0.0.1:3100");
        assert_eq!(HubClient::new("http://127.0.0.1:3100//", SECRET).unwrap().base(), "http://127.0.0.1:3100");
        assert_eq!(HubClient::new("http://127.0.0.1:3100", SECRET).unwrap().base(), "http://127.0.0.1:3100");
    }

    #[tokio::test]
    async fn a_request_carries_the_secret_and_the_origin_the_guard_asks_for() {
        let (base, served) = stand_in("200 OK", r#"{"cursor":9}"#).await;
        let answer = HubClient::new(&format!("{base}/"), SECRET).unwrap().manifest(5, 30).await.unwrap();
        assert_eq!(answer["cursor"], 9);

        let request = served.await.unwrap();
        assert_eq!(first_line(&request), "GET /api/sync/manifest?since=5&wait=30 HTTP/1.1");
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains(&format!("authorization: bearer {SECRET}")), "{request}");
        assert!(lower.contains(&format!("origin: {base}")), "{request}");
    }

    #[tokio::test]
    async fn an_upload_answer_says_what_became_of_the_bytes() {
        assert_eq!(upload_answered("200 OK", r#"{"length":12,"hash":"h1"}"#).await, Ok(Uploaded::Taken { length: 12, hash: "h1".to_string() }));
        assert_eq!(upload_answered("409 Conflict", r#"{"length":4,"hash":"h2"}"#).await, Ok(Uploaded::Mismatch { length: 4, hash: "h2".to_string() }));
        assert_eq!(
            upload_answered("409 Conflict", r#"{"error":"owned","fork":"f1","thread":"t1"}"#).await,
            Ok(Uploaded::Owned { fork: "f1".to_string(), thread: "t1".to_string() })
        );
        assert_eq!(upload_answered("410 Gone", "").await, Ok(Uploaded::Gone));
    }

    #[tokio::test]
    async fn a_refusal_quotes_the_hub_error_or_its_plain_text() {
        let quoted = upload_answered("403 Forbidden", r#"{"error":"revoked"}"#).await.unwrap_err();
        assert!(quoted.contains("403") && quoted.ends_with(": revoked"), "{quoted}");
        let plain = upload_answered("500 Internal Server Error", "  it broke \n").await.unwrap_err();
        assert!(plain.contains("500") && plain.ends_with(": it broke"), "{plain}");
    }

    #[tokio::test]
    async fn an_upload_says_only_the_parameters_it_has() {
        let (base, served) = stand_in("200 OK", "{}").await;
        let params = UploadParams { offset: 3, prefix: "abc".to_string(), ..UploadParams::default() };
        HubClient::new(&base, SECRET).unwrap().upload("r1", &params, b"line\n".to_vec()).await.unwrap();
        let request = served.await.unwrap();
        assert_eq!(first_line(&request), "PUT /api/sync/rollouts/r1?offset=3&prefix=abc HTTP/1.1");
        assert!(request.ends_with("\r\n\r\nline\n"), "{request}");

        let (base, served) = stand_in("200 OK", "{}").await;
        let params = UploadParams {
            offset: 0,
            prefix: String::new(),
            thread: Some("t1".to_string()),
            file: Some("rollout.jsonl".to_string()),
            archived: true,
            fork_of: Some("r0".to_string()),
        };
        HubClient::new(&base, SECRET).unwrap().upload("r1", &params, Vec::new()).await.unwrap();
        let request = served.await.unwrap();
        assert_eq!(first_line(&request), "PUT /api/sync/rollouts/r1?offset=0&prefix=&thread=t1&file=rollout.jsonl&archived=1&fork_of=r0 HTTP/1.1");
    }

    #[tokio::test]
    async fn pairing_returns_the_device_and_its_secret() {
        let (base, served) = stand_in("200 OK", r#"{"device":"d1","secret":"s1"}"#).await;
        assert_eq!(pair(&base, "CODE-1", "laptop").await, Ok(("d1".to_string(), "s1".to_string())));
        let request = served.await.unwrap();
        assert_eq!(first_line(&request), "POST /api/sync/pair HTTP/1.1");
        assert!(request.to_ascii_lowercase().contains(&format!("origin: {base}")), "{request}");
        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body, json!({ "code": "CODE-1", "name": "laptop" }));
    }

    #[tokio::test]
    async fn pairing_says_why_it_failed() {
        let (base, served) = stand_in("404 Not Found", "").await;
        assert!(pair(&base, "c", "n").await.unwrap_err().contains("ragon sync enable"));
        served.await.unwrap();

        let (base, served) = stand_in("403 Forbidden", r#"{"error":"bad code"}"#).await;
        assert!(pair(&base, "c", "n").await.unwrap_err().ends_with(": bad code"));
        served.await.unwrap();

        let (base, served) = stand_in("200 OK", r#"{"secret":"s1"}"#).await;
        assert_eq!(pair(&base, "c", "n").await, Err("the hub gave no device id".to_string()));
        served.await.unwrap();

        let (base, served) = stand_in("200 OK", r#"{"device":"d1"}"#).await;
        assert_eq!(pair(&base, "c", "n").await, Err("the hub gave no secret".to_string()));
        served.await.unwrap();
    }

    #[tokio::test]
    async fn a_thread_change_goes_to_its_own_route() {
        let (base, served) = stand_in("200 OK", r#"{"ok":true}"#).await;
        let answer = HubClient::new(&base, SECRET).unwrap().set_meta("t1", json!({ "name": "n" })).await.unwrap();
        assert_eq!(answer["ok"], true);
        assert_eq!(first_line(&served.await.unwrap()), "POST /api/sync/threads/t1/meta HTTP/1.1");

        let (base, served) = stand_in("200 OK", "{}").await;
        HubClient::new(&base, SECRET).unwrap().delete("t1").await.unwrap();
        assert_eq!(first_line(&served.await.unwrap()), "POST /api/sync/threads/t1/delete HTTP/1.1");

        let (base, served) = stand_in("200 OK", "{}").await;
        HubClient::new(&base, SECRET).unwrap().withdraw("t1").await.unwrap();
        assert_eq!(first_line(&served.await.unwrap()), "POST /api/sync/threads/t1/withdraw HTTP/1.1");

        let (base, served) = stand_in("200 OK", "{}").await;
        HubClient::new(&base, SECRET).unwrap().host(json!({ "host": "h" }), 25).await.unwrap();
        assert_eq!(first_line(&served.await.unwrap()), "POST /api/sync/host?wait=25 HTTP/1.1");

        let (base, served) = stand_in("200 OK", "{}").await;
        HubClient::new(&base, SECRET).unwrap().forget().await.unwrap();
        assert_eq!(first_line(&served.await.unwrap()), "POST /api/sync/forget HTTP/1.1");
    }

    #[tokio::test]
    async fn a_hub_that_is_away_is_named_in_the_error() {
        // Bound but never listening: connections are refused, and no test that runs beside this one can get the port.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());

        let err = HubClient::new(&base, SECRET).unwrap().status().await.unwrap_err();
        assert!(err.starts_with(&format!("could not reach the hub at {base}")), "{err}");
        let err = pair(&base, "c", "n").await.unwrap_err();
        assert!(err.starts_with(&format!("could not reach the node's ragon web at {base}")), "{err}");
    }
}
