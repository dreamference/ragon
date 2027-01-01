//! Providers build search API requests here and send them through the bounded transport.
use super::settings::{self, Keys};
use crate::EngineError;
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};
use std::{io, path::PathBuf, sync::Mutex};
const MAX_BYTES: usize = 2 * 1024 * 1024;
static NEXT_AGENT: AtomicUsize = AtomicUsize::new(0);
const AGENTS: [&str; 2] = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0 Safari/537.36 RagonSearch/0.1 (+https://github.com/dreamference/ragon)",
    "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0 RagonSearch/0.1 (+https://github.com/dreamference/ragon)",
];
#[derive(Clone)]
pub struct EngineCtx {
    client: Client,
    keys: Arc<Keys>,
    store: Option<Arc<NodeStore>>,
}

struct NodeStore {
    roots: Vec<PathBuf>,
    current: Mutex<(Arc<Keys>, u64)>,
}
impl EngineCtx {
    /// Keys are indexed by engine ID. Additional credentials may use a documented secondary name.
    pub fn new(keys: BTreeMap<String, String>) -> Result<Self, reqwest::Error> {
        let builder = || {
            Client::builder()
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .pool_max_idle_per_host(2)
        };
        let client = builder().build();
        // reqwest gives up on a computer's list with nothing usable in it. The built-in
        // authorities do without one.
        #[cfg(not(windows))]
        let client = client.or_else(|_| builder().tls_built_in_native_certs(false).build());
        let client = client?;
        Ok(Self {
            client,
            keys: Arc::new(keys),
            store: None,
        })
    }
    /// Legacy per-engine keys are read at startup. The owner can add or remove
    /// the named record while the service runs.
    pub fn from_node() -> Result<Self, Box<dyn std::error::Error>> {
        let (keys, roots) =
            settings::key_sources().map_err(|_| "Cannot read private search credentials")?;
        let mut ctx = Self::new(keys)?;
        ctx.store = Some(Arc::new(NodeStore {
            roots,
            current: Mutex::new((ctx.keys.clone(), 0)),
        }));
        Ok(ctx)
    }

    /// Take one consistent key set for the whole request. Cache entries from a
    /// previous set keep their old revision, including entries still in flight.
    pub(crate) fn snapshot(&self) -> io::Result<(Self, u64)> {
        let Some(store) = &self.store else {
            return Ok((self.clone(), 0));
        };
        let mut current = store.current.lock().unwrap();
        let mut keys = (*self.keys).clone();
        settings::apply_provider_record(&store.roots, &mut keys)?;
        if *current.0 != keys {
            current.0 = Arc::new(keys);
            current.1 += 1;
        }
        let ctx = Self {
            client: self.client.clone(),
            keys: current.0.clone(),
            store: None,
        };
        Ok((ctx, current.1))
    }

    /// Look up the engine override first, then its shared provider credential.
    pub fn key(&self, id: &str) -> Option<&str> {
        let exact = |name: &str| {
            self.keys
                .get(name)
                .map(String::as_str)
                .filter(|s| !s.is_empty())
        };
        exact(id).or_else(|| match id {
            "brave.images" | "brave.news" => exact("brave"),
            "google cse images" => exact("google cse"),
            "google cse images cx" => exact("google cse cx").or_else(|| exact("google_cse_cx")),
            _ => None,
        })
    }

    pub(crate) fn configured(&self, engine: &str) -> bool {
        match engine {
            "google cse" => self.key(engine).is_some() && self.key("google cse cx").is_some(),
            "google cse images" => {
                let combined = self
                    .keys
                    .get(engine)
                    .and_then(|raw| raw.split_once(':'))
                    .is_some_and(|(key, cx)| !key.trim().is_empty() && !cx.trim().is_empty());
                combined
                    || (self.key(engine).is_some() && self.key("google cse images cx").is_some())
            }
            _ => self.key(engine).is_some(),
        }
    }

    pub fn get(&self, url: &str) -> RequestBuilder {
        self.client.get(url)
    }
    pub fn post(&self, url: &str) -> RequestBuilder {
        self.client.post(url)
    }
    pub fn airgapped(&self) -> bool {
        std::env::var_os("RAGON_AIRGAPPED").is_some_and(|v| v != "0")
            || ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On
    }
    pub async fn send(&self, request: RequestBuilder) -> Result<Vec<u8>, EngineError> {
        if self.airgapped() {
            return Err(EngineError::Refused { retry_after: None });
        }
        let mut req = request
            .build()
            .map_err(|_| EngineError::Parse("invalid provider request".into()))?;
        let agent = AGENTS[NEXT_AGENT.fetch_add(1, Ordering::Relaxed) % AGENTS.len()];
        req.headers_mut().insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(agent),
        );
        let mut res = self.client.execute(req).await.map_err(transport_error)?;
        let status = res.status();
        if matches!(
            status,
            StatusCode::PROXY_AUTHENTICATION_REQUIRED | StatusCode::NETWORK_AUTHENTICATION_REQUIRED
        ) {
            return Err(EngineError::Http(status.as_u16()));
        }
        let retry = res.headers().get(reqwest::header::RETRY_AFTER);
        // Fixed endpoints only. A redirect can lead to a sign-in or a challenge.
        if status.is_redirection()
            || matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::FORBIDDEN
                    | StatusCode::UNAUTHORIZED
                    | StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
                    | StatusCode::PAYMENT_REQUIRED
            )
            || (status.is_server_error() && retry.is_some())
        {
            let retry_after = retry.and_then(|h| h.to_str().ok()).and_then(|v| {
                v.parse::<u64>().ok().map(Duration::from_secs).or_else(|| {
                    httpdate::parse_http_date(v)
                        .ok()?
                        .duration_since(SystemTime::now())
                        .ok()
                })
            });
            return Err(EngineError::Refused { retry_after });
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = res.chunk().await.map_err(transport_error)? {
            if chunk.len() > MAX_BYTES - bytes.len() {
                return Err(EngineError::Parse("provider response too large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        if html_challenge(&bytes) {
            return Err(EngineError::Refused {
                retry_after: Some(Duration::from_secs(3600)),
            });
        }
        if !status.is_success() {
            return Err(EngineError::Http(status.as_u16()));
        }
        Ok(bytes)
    }
    pub async fn json<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
    ) -> Result<T, EngineError> {
        serde_json::from_slice(&self.send(request).await?)
            .map_err(|_| EngineError::Parse("invalid JSON".into()))
    }
    pub async fn text(&self, request: RequestBuilder) -> Result<String, EngineError> {
        String::from_utf8(self.send(request).await?)
            .map_err(|_| EngineError::Parse("invalid response text".into()))
    }
}
// A challenge marker anywhere in HTML is a refusal, even on a successful
// response or alongside result cards. JSON snippets are data, not HTML pages.
fn html_challenge(bytes: &[u8]) -> bool {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'<') {
        return false;
    }
    let lower = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    // A feed is data: its channel title echoes the query and its items quote
    // headlines, so the marker text in it is not a challenge page.
    let head = &lower[..lower.floor_char_boundary(512)];
    if ["<rss", "<feed", "<pubmedarticleset"]
        .iter()
        .any(|root| head.contains(root))
    {
        return false;
    }
    [
        "anomaly-modal",
        "cf-chl-",
        "g-recaptcha",
        "h-captcha",
        "captcha-form",
        "verify you are human",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn transport_error(err: reqwest::Error) -> EngineError {
    if err.is_timeout() {
        EngineError::Timeout
    } else {
        // The sidecar is the gateway to the provider. Keep its URL private.
        EngineError::Http(StatusCode::BAD_GATEWAY.as_u16())
    }
}

#[cfg(test)]
mod credential_tests {
    use super::*;
    #[test]
    fn credential_revisions_track_storing_and_removing_a_record() {
        use std::{fs, io::Write};
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = EngineCtx::new(Keys::new()).unwrap();
        ctx.store = Some(Arc::new(NodeStore {
            roots: vec![dir.path().to_owned()],
            current: Mutex::new((ctx.keys.clone(), 0)),
        }));
        assert_eq!(ctx.snapshot().unwrap().1, 0);
        let path = dir.path().join("search-test-keys.json");
        let mut staged = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        staged
            .write_all(br#"{"brave":"b","yep":"y","google cse":"g","google cse cx":"cx"}"#)
            .unwrap();
        staged.persist(&path).unwrap();
        let (stored, revision) = ctx.snapshot().unwrap();
        assert!(stored.configured("google cse"));
        assert_eq!(revision, 1);
        assert_eq!(ctx.snapshot().unwrap().1, revision);
        fs::remove_file(path).unwrap();
        let (removed, revision) = ctx.snapshot().unwrap();
        assert_eq!(revision, 2);
        assert!(!removed.configured("google cse"));
    }

    #[test]
    fn media_adapters_and_gate_use_the_same_owner_credentials() {
        let mut keys = Keys::from([
            ("brave".into(), "shared-brave".into()),
            ("google cse".into(), "shared-google".into()),
            ("google cse cx".into(), "shared-cx".into()),
        ]);
        let shared = EngineCtx::new(keys.clone()).unwrap();
        for (engine, value) in [
            ("brave.images", "shared-brave"),
            ("brave.news", "shared-brave"),
            ("google cse images", "shared-google"),
        ] {
            assert_eq!(shared.key(engine), Some(value));
            assert!(shared.configured(engine));
        }
        assert_eq!(shared.key("google cse images cx"), Some("shared-cx"));
        assert!(!shared.configured("unsplash"));
        assert_eq!(shared.key("brave.other"), None);
        keys.insert("brave.images".into(), "image-override".into());
        keys.insert("google cse images".into(), "image-key".into());
        keys.insert("google cse images cx".into(), "image-cx".into());
        let exact = EngineCtx::new(keys.clone()).unwrap();
        assert_eq!(exact.key("brave.images"), Some("image-override"));
        assert_eq!(exact.key("brave.news"), Some("shared-brave"));
        assert_eq!(exact.key("google cse images"), Some("image-key"));
        assert_eq!(exact.key("google cse images cx"), Some("image-cx"));
        keys.remove("google cse images cx");
        keys.remove("google cse cx");
        let missing = EngineCtx::new(keys.clone()).unwrap();
        assert!(!missing.configured("google cse images"));
        keys.insert("google cse images".into(), "image-key:image-cx".into());
        assert!(
            EngineCtx::new(keys)
                .unwrap()
                .configured("google cse images")
        );
    }

    #[test]
    fn html_challenge_markers_refuse_even_inside_result_cards() {
        assert!(html_challenge(
            br#" <html><form id="captcha-form"></form></html>"#
        ));
        assert!(html_challenge(
            br#"<a data-title="G-RECAPTCHA" href="/result">Card</a>"#
        ));
        assert!(!html_challenge(br#"{"snippet":"verify you are human"}"#));
        assert!(!html_challenge(br#"<a href="/result">Card</a>"#));
    }

    #[test]
    fn a_news_feed_that_quotes_a_marker_phrase_is_not_a_challenge() {
        let rss = br#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel><title>"verify you are human" - Google News</title><item><title>Why sites ask you to verify you are human</title></item></channel></rss>"#;
        assert!(!html_challenge(rss));
        let atom = br#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><entry><summary>a g-recaptcha study</summary></entry></feed>"#;
        assert!(!html_challenge(atom));
    }

    #[test]
    fn provider_presence_includes_the_cse_id_and_shared_brave_key() {
        let mut keys = BTreeMap::from([
            ("google cse".into(), "fixture".into()),
            ("brave".into(), "fixture".into()),
        ]);
        let ctx = EngineCtx::new(keys.clone()).unwrap();
        assert!(!ctx.configured("google cse"));
        assert!(!ctx.configured("google cse images"));
        assert!(ctx.configured("brave.news"));
        assert!(ctx.configured("brave.images"));
        assert!(!ctx.configured("yep"));
        keys.insert("google cse cx".into(), "id".into());
        let ctx = EngineCtx::new(keys).unwrap();
        assert!(ctx.configured("google cse"));
        assert!(ctx.configured("google cse images"));
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use axum::{Router, http::StatusCode as Code, routing::get};
    use std::net::Ipv4Addr;

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn ctx() -> EngineCtx {
        EngineCtx::new(BTreeMap::new()).unwrap()
    }

    async fn fetch(base: &str, path: &str) -> Result<Vec<u8>, EngineError> {
        let ctx = ctx();
        ctx.send(ctx.get(&format!("{base}{path}"))).await
    }

    fn refused(err: EngineError) -> Option<Duration> {
        match err {
            EngineError::Refused { retry_after } => retry_after,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn refusal_statuses_and_redirects_are_refused_but_other_failures_keep_their_code() {
        let app = Router::new()
            .route("/a", get(|| async { (Code::TOO_MANY_REQUESTS, "x") }))
            .route("/b", get(|| async { (Code::FORBIDDEN, "x") }))
            .route("/c", get(|| async { (Code::UNAUTHORIZED, "x") }))
            .route("/d", get(|| async { (Code::PAYMENT_REQUIRED, "x") }))
            .route(
                "/e",
                get(|| async { (Code::UNAVAILABLE_FOR_LEGAL_REASONS, "x") }),
            )
            .route(
                "/f",
                get(|| async { (Code::PROXY_AUTHENTICATION_REQUIRED, "x") }),
            )
            .route(
                "/g",
                get(|| async { (Code::NETWORK_AUTHENTICATION_REQUIRED, "x") }),
            )
            .route(
                "/redirect",
                get(|| async { (Code::FOUND, [("location", "/ok")], "") }),
            )
            .route("/ok", get(|| async { "fine" }))
            .route("/404", get(|| async { (Code::NOT_FOUND, "x") }))
            .route("/500", get(|| async { (Code::INTERNAL_SERVER_ERROR, "x") }));
        let base = serve(app).await;
        for path in ["/a", "/b", "/c", "/d", "/e", "/redirect"] {
            let err = fetch(&base, path).await.unwrap_err();
            assert_eq!(refused(err), None, "{path}");
        }
        assert!(matches!(
            fetch(&base, "/f").await,
            Err(EngineError::Http(407))
        ));
        assert!(matches!(
            fetch(&base, "/g").await,
            Err(EngineError::Http(511))
        ));
        assert!(matches!(
            fetch(&base, "/404").await,
            Err(EngineError::Http(404))
        ));
        // A server error without Retry-After is a plain HTTP failure, not a refusal.
        assert!(matches!(
            fetch(&base, "/500").await,
            Err(EngineError::Http(500))
        ));
        assert_eq!(fetch(&base, "/ok").await.unwrap(), b"fine");
    }

    #[tokio::test]
    async fn retry_after_is_read_as_seconds_or_a_future_date_and_ignored_otherwise() {
        let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(3600));
        let past = httpdate::fmt_http_date(SystemTime::now() - Duration::from_secs(3600));
        let app = Router::new()
            .route(
                "/secs",
                get(|| async { (Code::TOO_MANY_REQUESTS, [("retry-after", "120")], "") }),
            )
            .route(
                "/date",
                get(move || {
                    let future = future.clone();
                    async move { (Code::TOO_MANY_REQUESTS, [("retry-after", future)], "") }
                }),
            )
            .route(
                "/past",
                get(move || {
                    let past = past.clone();
                    async move { (Code::TOO_MANY_REQUESTS, [("retry-after", past)], "") }
                }),
            )
            .route(
                "/junk",
                get(|| async { (Code::TOO_MANY_REQUESTS, [("retry-after", "soon")], "") }),
            )
            .route(
                "/five03",
                get(|| async { (Code::SERVICE_UNAVAILABLE, [("retry-after", "7")], "") }),
            );
        let base = serve(app).await;
        let secs = refused(fetch(&base, "/secs").await.unwrap_err());
        assert_eq!(secs, Some(Duration::from_secs(120)));
        let date = refused(fetch(&base, "/date").await.unwrap_err()).unwrap();
        assert!(date > Duration::from_secs(3000) && date <= Duration::from_secs(3600));
        assert_eq!(refused(fetch(&base, "/past").await.unwrap_err()), None);
        assert_eq!(refused(fetch(&base, "/junk").await.unwrap_err()), None);
        // A server error that names a retry time is a refusal carrying it.
        let five03 = refused(fetch(&base, "/five03").await.unwrap_err());
        assert_eq!(five03, Some(Duration::from_secs(7)));
    }

    #[tokio::test]
    async fn a_body_is_capped_at_two_mebibytes() {
        let app = Router::new()
            .route("/exact", get(|| async { vec![b'a'; MAX_BYTES] }))
            .route("/over", get(|| async { vec![b'a'; MAX_BYTES + 1] }));
        let base = serve(app).await;
        assert_eq!(fetch(&base, "/exact").await.unwrap().len(), MAX_BYTES);
        match fetch(&base, "/over").await {
            Err(EngineError::Parse(msg)) => assert_eq!(msg, "provider response too large"),
            other => panic!("expected the size refusal, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_challenge_page_is_refused_for_an_hour_whatever_its_status_while_json_is_data() {
        let page = "<html><div class=\"g-recaptcha\"></div></html>";
        let app = Router::new()
            .route("/ok", get(move || async move { page }))
            .route("/err", get(move || async move { (Code::BAD_GATEWAY, page) }))
            .route(
                "/json",
                get(|| async { r#"{"title":"how to solve a captcha-form","h":"g-recaptcha"}"# }),
            );
        let base = serve(app).await;
        for path in ["/ok", "/err"] {
            let err = fetch(&base, path).await.unwrap_err();
            assert_eq!(refused(err), Some(Duration::from_secs(3600)), "{path}");
        }
        assert!(fetch(&base, "/json").await.unwrap().starts_with(b"{"));
    }

    #[tokio::test]
    async fn json_and_text_helpers_turn_bad_bodies_into_parse_errors_not_http_errors() {
        let app = Router::new()
            .route("/obj", get(|| async { r#"{"n":3}"# }))
            .route("/bad", get(|| async { "not json" }))
            .route("/latin", get(|| async { vec![0xff_u8, 0xfe, b'x'] }))
            .route("/gone", get(|| async { (Code::GONE, r#"{"n":3}"#) }));
        let base = serve(app).await;
        let ctx = ctx();
        let value: serde_json::Value = ctx.json(ctx.get(&format!("{base}/obj"))).await.unwrap();
        assert_eq!(value["n"], 3);
        let err = ctx
            .json::<serde_json::Value>(ctx.get(&format!("{base}/bad")))
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Parse(ref m) if m == "invalid JSON"));
        let err = ctx.text(ctx.get(&format!("{base}/latin"))).await.unwrap_err();
        assert!(matches!(err, EngineError::Parse(ref m) if m == "invalid response text"));
        // The status is checked before the body is decoded.
        let err = ctx
            .json::<serde_json::Value>(ctx.get(&format!("{base}/gone")))
            .await
            .unwrap_err();
        assert!(matches!(err, EngineError::Http(410)));
    }

    #[tokio::test]
    async fn an_unreachable_provider_is_a_bad_gateway_without_its_address() {
        // This end of an open connection has the port: nobody listens there, so it refuses, and no test that runs
        // beside this one can get it. (A port that is only bound leaves the caller waiting on a Mac.)
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let held = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let addr = held.local_addr().unwrap();
        // Windows repeats a refused connection for two seconds, as long as the product's connect
        // timeout: without one here, the refusal itself is what comes back on every platform.
        let mut ctx = ctx();
        ctx.client = Client::new();
        let err = ctx.send(ctx.get(&format!("http://{addr}/"))).await.unwrap_err();
        assert!(matches!(err, EngineError::Http(502)), "{err:?}");
    }
}

#[cfg(test)]
mod snapshot_and_key_tests {
    use super::*;
    use std::io::Write;

    const RECORD_JSON: &str = r#"{"brave":"b","yep":"y","google cse":"g","google cse cx":"cx"}"#;

    fn node_ctx(dir: &std::path::Path) -> EngineCtx {
        let mut ctx = EngineCtx::new(Keys::new()).unwrap();
        ctx.store = Some(Arc::new(NodeStore {
            roots: vec![dir.to_owned()],
            current: Mutex::new((ctx.keys.clone(), 0)),
        }));
        ctx
    }

    fn store_record(dir: &std::path::Path, body: &str) {
        let mut staged = tempfile::NamedTempFile::new_in(dir).unwrap();
        staged.write_all(body.as_bytes()).unwrap();
        staged.persist(dir.join("search-test-keys.json")).unwrap();
    }

    #[test]
    fn a_context_without_a_store_snapshots_to_revision_zero_with_its_own_keys() {
        let ctx = EngineCtx::new(Keys::from([("yep".into(), "k".into())])).unwrap();
        let (copy, revision) = ctx.snapshot().unwrap();
        assert_eq!(revision, 0);
        assert_eq!(copy.key("yep"), Some("k"));
    }

    #[test]
    fn rewriting_the_record_with_the_same_content_keeps_the_revision() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = node_ctx(dir.path());
        store_record(dir.path(), RECORD_JSON);
        let (_, first) = ctx.snapshot().unwrap();
        assert_eq!(first, 1);
        store_record(dir.path(), RECORD_JSON);
        assert_eq!(ctx.snapshot().unwrap().1, first);
        store_record(
            dir.path(),
            r#"{"brave":"b2","yep":"y","google cse":"g","google cse cx":"cx"}"#,
        );
        let (changed, second) = ctx.snapshot().unwrap();
        assert_eq!(second, first + 1);
        assert_eq!(changed.key("brave.news"), Some("b2"));
    }

    #[test]
    fn a_snapshot_is_detached_from_the_store_so_it_never_rereads_the_record() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = node_ctx(dir.path());
        store_record(dir.path(), RECORD_JSON);
        let (request_ctx, _) = ctx.snapshot().unwrap();
        assert!(request_ctx.store.is_none());
        std::fs::remove_file(dir.path().join("search-test-keys.json")).unwrap();
        let (again, revision) = request_ctx.snapshot().unwrap();
        assert_eq!(revision, 0);
        assert!(again.configured("google cse"));
    }

    #[test]
    fn a_malformed_record_fails_the_snapshot_and_a_repaired_one_resumes_at_the_next_revision() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = node_ctx(dir.path());
        store_record(dir.path(), RECORD_JSON);
        assert_eq!(ctx.snapshot().unwrap().1, 1);
        store_record(dir.path(), r#"{"brave":"b","yep":"y"}"#);
        assert!(ctx.snapshot().is_err());
        store_record(dir.path(), "not json");
        assert!(ctx.snapshot().is_err());
        // The failed reads did not advance or reset the revision.
        store_record(dir.path(), RECORD_JSON);
        assert_eq!(ctx.snapshot().unwrap().1, 1);
        store_record(
            dir.path(),
            r#"{"brave":"b3","yep":"y","google cse":"g","google cse cx":"cx"}"#,
        );
        assert_eq!(ctx.snapshot().unwrap().1, 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_record_readable_by_other_users_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ctx = node_ctx(dir.path());
        store_record(dir.path(), RECORD_JSON);
        let path = dir.path().join("search-test-keys.json");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(ctx.snapshot().is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(ctx.snapshot().unwrap().1, 1);
    }

    #[test]
    fn an_empty_override_falls_through_to_the_shared_key_and_the_underscore_cx_alias_works() {
        let keys = Keys::from([
            ("brave".into(), "shared".into()),
            ("brave.images".into(), String::new()),
            ("google cse images".into(), "k".into()),
            ("google_cse_cx".into(), "alias-cx".into()),
        ]);
        let ctx = EngineCtx::new(keys).unwrap();
        assert_eq!(ctx.key("brave.images"), Some("shared"));
        assert_eq!(ctx.key("google cse images cx"), Some("alias-cx"));
        assert!(ctx.configured("google cse images"));
        let ctx = EngineCtx::new(Keys::from([("brave".into(), String::new())])).unwrap();
        assert_eq!(ctx.key("brave.news"), None);
        assert!(!ctx.configured("brave.news"));
    }
}
