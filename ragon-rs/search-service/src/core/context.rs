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
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .pool_max_idle_per_host(2)
            .build()?;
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
        let retry = res.headers().get(reqwest::header::RETRY_AFTER);
        // Fixed endpoints only. A redirect can lead to a sign-in or a challenge.
        if status.is_redirection()
            || matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::FORBIDDEN
                    | StatusCode::UNAUTHORIZED
                    | StatusCode::PROXY_AUTHENTICATION_REQUIRED
                    | StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS
                    | StatusCode::NETWORK_AUTHENTICATION_REQUIRED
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
