//! JSON news search adapters: Brave News, DuckDuckGo News, and Reuters.
//!
//! - `brave.news`: Official Brave News Search REST API (`X-Subscription-Token` keyed by
//!   exact engine ID `"brave.news"` matching `core::gate`); classifies recorded error/refusal
//!   wire payloads and explicitly defers positive HTTP 200 result parsing until authorized
//!   credentialed recordings arrive in the owner's 12-16 batch (I9).
//! - `duckduckgo news` and `reuters`: Both endpoints returned anti-bot blocks/challenges on
//!   the single clean-room capture (`duckduckgo.com/news.js` HTTP 403 block;
//!   `reuters.com/pf/api/v3/...` HTTP 401 DataDome interstitial). Per Q61 and I4, recorded
//!   refusals return [`EngineError::Refused`] so `core::gate` suspends the engine, and
//!   positive result parsers are explicitly deferred until an authorized clean-node HTTP 200
//!   recording is captured (Dec 16 measurement, I4).

use super::{check_not_challenged, decode_json, language_code, send_checked};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;
use std::borrow::Cow;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(BraveNews::new()),
        Box::new(DuckDuckGoNews::new()),
        Box::new(ReutersNews::new()),
    ]
}

pub struct BraveNews {
    endpoint: Cow<'static, str>,
}
pub struct DuckDuckGoNews {
    endpoint: Cow<'static, str>,
}
pub struct ReutersNews {
    endpoint: Cow<'static, str>,
}

#[async_trait]
impl Engine for BraveNews {
    fn id(&self) -> &'static str {
        "brave.news"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::News]
    }
    fn needs_key(&self) -> bool {
        true
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(req) = self.request(q, ctx)? else {
            return Ok(Vec::new());
        };
        Self::classify_or_defer(&send_checked(ctx, req).await?)
    }
}

impl BraveNews {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://api.search.brave.com/res/v1/news/search"),
        }
    }

    #[cfg(test)]
    fn with_endpoint(url: String) -> Self {
        Self {
            endpoint: Cow::Owned(url),
        }
    }

    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let key = ctx
            .key("brave.news")
            .ok_or(EngineError::Refused { retry_after: None })?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return Ok(None);
        }
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .header("X-Subscription-Token", key)
            .query(&[
                ("q", term),
                ("count", "20"),
                ("safesearch", "off"),
                ("text_decorations", "false"),
            ])
            .query(&[("offset", page - 1)]);
        if let Some(lang) = language_code(&q.language) {
            req = req.query(&[("search_lang", lang)]);
        }
        let freshness = match q.time_range.as_deref() {
            Some("day") => Some("pd"),
            Some("week") => Some("pw"),
            Some("month") => Some("pm"),
            Some("year") => Some("py"),
            _ => None,
        };
        if let Some(f) = freshness {
            req = req.query(&[("freshness", f)]);
        }
        Ok(Some(req))
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: BraveNewsErrorEnvelope = decode_json(bytes, "brave.news")?;
        if let Some(err) = payload.error.as_ref() {
            let code = err
                .code
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown");
            let upper = code.to_ascii_uppercase();
            let is_refused = matches!(err.status, Some(401 | 402 | 403 | 429))
                || matches!(
                    upper.as_str(),
                    "SUBSCRIPTION_TOKEN_INVALID"
                        | "TOKEN_INVALID"
                        | "UNAUTHORIZED"
                        | "FORBIDDEN"
                        | "RATE_LIMITED"
                        | "QUOTA_LIMITED"
                        | "PLAN_LIMIT_REACHED"
                )
                || upper.contains("RATE_LIMIT")
                || upper.contains("QUOTA");
            if is_refused {
                return Err(EngineError::Refused { retry_after: None });
            }
            return Err(EngineError::Parse(format!(
                "brave.news API error ({code})"
            )));
        }
        Err(EngineError::Parse(
            "brave.news: positive parser deferred pending authorized credentialed HTTP 200 recording"
                .into(),
        ))
    }
}

#[derive(Deserialize)]
struct BraveNewsErrorEnvelope {
    error: Option<BraveNewsApiError>,
}

#[derive(Deserialize)]
struct BraveNewsApiError {
    code: Option<String>,
    status: Option<u16>,
}

#[async_trait]
impl Engine for DuckDuckGoNews {
    fn id(&self) -> &'static str {
        "duckduckgo news"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::News]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(req) = self.request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::classify_or_defer(&send_checked(ctx, req).await?)
    }
}

impl DuckDuckGoNews {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://duckduckgo.com/news.js"),
        }
    }

    #[cfg(test)]
    fn with_endpoint(url: String) -> Self {
        Self {
            endpoint: Cow::Owned(url),
        }
    }

    fn request(&self, q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return None;
        }
        let offset = (page - 1) * 30;
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .query(&[("o", "json"), ("p", "-1"), ("q", term)])
            .query(&[("s", offset)]);
        let df = match q.time_range.as_deref() {
            Some("day") => Some("d"),
            Some("week") => Some("w"),
            Some("month") => Some("m"),
            Some("year") => Some("y"),
            _ => None,
        };
        if let Some(d) = df {
            req = req.query(&[("df", d)]);
        }
        Some(req)
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        check_not_challenged(bytes)?;
        Err(EngineError::Parse(
            "duckduckgo news: positive parser deferred pending recorded HTTP 200 fixture".into(),
        ))
    }
}

#[async_trait]
impl Engine for ReutersNews {
    fn id(&self) -> &'static str {
        "reuters"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::News]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(req) = self.request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::classify_or_defer(&send_checked(ctx, req).await?)
    }
}

impl ReutersNews {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed(
                "https://www.reuters.com/pf/api/v3/content/fetch/articles-by-search-v2",
            ),
        }
    }

    #[cfg(test)]
    fn with_endpoint(url: String) -> Self {
        Self {
            endpoint: Cow::Owned(url),
        }
    }

    fn request(&self, q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return None;
        }
        let offset = (page - 1) * 20;
        let query_json = serde_json::json!({
            "keyword": term,
            "offset": offset,
            "orderby": "display_date:desc",
            "size": 20,
            "website": "reuters",
        })
        .to_string();
        Some(
            ctx.get(self.endpoint.as_ref())
                .query(&[("query", query_json.as_str())]),
        )
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        check_not_challenged(bytes)?;
        Err(EngineError::Parse(
            "reuters: positive parser deferred pending recorded HTTP 200 fixture".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::media::block_on_ready;
    use std::collections::BTreeMap;

    const BRAVE_NEWS_ERR: &[u8] =
        include_bytes!("../../../tests/fixtures/brave.news/missing-key.json");
    const DDG_NEWS_REFUSED: &[u8] =
        include_bytes!("../../../tests/fixtures/duckduckgo-news/refused.txt");
    const REUTERS_CHALLENGE: &[u8] =
        include_bytes!("../../../tests/fixtures/reuters/challenge.html");

    fn query(q: &str, pageno: u32) -> Query {
        Query {
            q: q.to_string(),
            categories: vec![Category::News],
            language: "en".to_string(),
            time_range: Some("day".into()),
            pageno,
        }
    }

    #[test]
    fn brave_news_requires_exact_engine_id_key_and_defers_unrecorded_positive_parse() {
        let engine = BraveNews::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("astronomy", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        let shared_only = EngineCtx::new(BTreeMap::from([("brave".into(), "tok".into())])).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("astronomy", 1), &shared_only)),
            Err(EngineError::Refused { retry_after: None })
        );
        match BraveNews::classify_or_defer(BRAVE_NEWS_ERR) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("VALIDATION"), "got: {msg}"),
            other => panic!("expected validation Parse error preserving code, got {other:?}"),
        }
        assert_eq!(
            BraveNews::classify_or_defer(br#"{"error":{"code":"QUOTA_LIMITED","status":429}}"#),
            Err(EngineError::Refused { retry_after: None })
        );
        match BraveNews::classify_or_defer(br#"{"results":[]}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }

        let ctx = EngineCtx::new(BTreeMap::from([(
            "brave.news".into(),
            "brave_news_token".into(),
        )]))
        .unwrap();
        let req = engine
            .request(&query("astronomy", 2), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("freshness=pd"));
        assert!(qs.contains("offset=1"));
    }

    #[test]
    fn ddg_news_refuses_recorded_text_block_and_defers_unrecorded_positive_parse() {
        assert_eq!(
            DuckDuckGoNews::classify_or_defer(DDG_NEWS_REFUSED),
            Err(EngineError::Refused { retry_after: None })
        );
        match DuckDuckGoNews::classify_or_defer(br#"{"results":[]}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }
    }

    #[test]
    fn reuters_refuses_recorded_datadome_challenge_and_defers_unrecorded_positive_parse() {
        assert_eq!(
            ReutersNews::classify_or_defer(REUTERS_CHALLENGE),
            Err(EngineError::Refused { retry_after: None })
        );
        match ReutersNews::classify_or_defer(br#"{"statusCode":200}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }
    }
}

#[allow(unexpected_cfgs)]
#[cfg(all(test, engine_media))]
mod integrated_news_gate_tests {
    use super::*;
    use crate::core::router;
    use axum::{
        http::{HeaderMap, StatusCode},
        response::Html,
        routing::get,
    };
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        net::Ipv4Addr,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[tokio::test]
    async fn news_key_gate_and_recorded_challenges_suspend_real_adapters_cleanly() {
        // 1. Shared "brave" key alone must be rejected at core::gate::Slot::run for "brave.news",
        //    while real DuckDuckGoNews and ReutersNews suspend on their recorded refusal fixtures.
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let ddg_calls = Arc::new(AtomicUsize::new(0));
        let reuters_calls = Arc::new(AtomicUsize::new(0));
        let ddg_obs = ddg_calls.clone();
        let reuters_obs = reuters_calls.clone();

        let shared_ctx =
            EngineCtx::new(BTreeMap::from([("brave".into(), "shared_tok".into())])).unwrap();
        let app = router(
            vec![
                Box::new(BraveNews::new()),
                Box::new(DuckDuckGoNews::with_endpoint(format!(
                    "http://{addr}/ddg-news"
                ))),
                Box::new(ReutersNews::with_endpoint(format!("http://{addr}/reuters"))),
            ],
            shared_ctx,
        )
        .unwrap()
        .route(
            "/ddg-news",
            get(move || async move {
                ddg_obs.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::FORBIDDEN,
                    include_str!("../../../tests/fixtures/duckduckgo-news/refused.txt"),
                )
            }),
        )
        .route(
            "/reuters",
            get(move || async move {
                reuters_obs.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::UNAUTHORIZED,
                    Html(include_str!(
                        "../../../tests/fixtures/reuters/challenge.html"
                    )),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        for term in ["astronomy", "cosmology"] {
            let reply: Value = client
                .get(format!("http://{addr}/search"))
                .query(&[
                    ("q", term),
                    ("categories", "news"),
                    ("engines", "brave.news,duckduckgo news,reuters"),
                    ("format", "json"),
                ])
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(
                reply["unresponsive_engines"],
                json!([
                    ["brave.news", "API key required"],
                    ["duckduckgo news", "Suspended: access denied"],
                    ["reuters", "Suspended: access denied"]
                ])
            );
            assert_eq!(ddg_calls.load(Ordering::SeqCst), 1);
            assert_eq!(reuters_calls.load(Ordering::SeqCst), 1);
        }
        server.abort();

        // 2. Configured exact "brave.news" key passes core::gate::Slot::run and sends
        //    X-Subscription-Token on the real BraveNews::search transport path.
        let brv_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let brv_addr = brv_listener.local_addr().unwrap();
        let brv_ctx = EngineCtx::new(BTreeMap::from([(
            "brave.news".into(),
            "brv_news_tok".into(),
        )]))
        .unwrap();
        let brv_app = router(
            vec![Box::new(BraveNews::with_endpoint(format!(
                "http://{brv_addr}/brave-news"
            )))],
            brv_ctx,
        )
        .unwrap()
        .route(
            "/brave-news",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get("X-Subscription-Token")
                        .and_then(|v| v.to_str().ok()),
                    Some("brv_news_tok")
                );
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    include_str!("../../../tests/fixtures/brave.news/missing-key.json"),
                )
            }),
        );
        let brv_server =
            tokio::spawn(async move { axum::serve(brv_listener, brv_app).await.unwrap() });
        let brv_reply: Value = client
            .get(format!("http://{brv_addr}/search"))
            .query(&[
                ("q", "astronomy"),
                ("categories", "news"),
                ("engines", "brave.news"),
                ("format", "json"),
            ])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            brv_reply["unresponsive_engines"],
            json!([["brave.news", "HTTP 422"]])
        );
        brv_server.abort();
    }
}
