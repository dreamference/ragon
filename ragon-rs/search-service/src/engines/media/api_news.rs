//! JSON news search adapters: Brave News, DuckDuckGo News, and Reuters.
//!
//! - `brave.news`: Official Brave News Search REST API (`X-Subscription-Token` keyed by
//!   exact engine ID `"brave.news"` matching `core::gate`); live credentialed HTTP 200
//!   verification is deferred to the owner's 12-16 credential batch (I9).
//! - `duckduckgo news` and `reuters`: Both endpoints returned anti-bot blocks/challenges on
//!   the single clean-room capture (`duckduckgo.com/news.js` HTTP 403 block;
//!   `reuters.com/pf/api/v3/...` HTTP 401 DataDome interstitial). Per Q61 and I4, recorded
//!   refusals return [`EngineError::Refused`] so `core::gate` suspends the engine, and
//!   positive result parsers are explicitly deferred until an authorized clean-node HTTP 200
//!   recording is captured (Dec 16 measurement, I4).

use super::{
    check_not_challenged, clean_html_text, decode_json, http_url, language_code, normalize_date,
    send_checked,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(BraveNews),
        Box::new(DuckDuckGoNews),
        Box::new(ReutersNews),
    ]
}

pub struct BraveNews;
pub struct DuckDuckGoNews;
pub struct ReutersNews;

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
        let Some(req) = Self::request(q, ctx)? else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl BraveNews {
    fn request(q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let key = ctx
            .key("brave.news")
            .ok_or(EngineError::Refused { retry_after: None })?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return Ok(None);
        }
        let mut req = ctx
            .get("https://api.search.brave.com/res/v1/news/search")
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

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: BraveNewsResponse = decode_json(bytes, "brave.news")?;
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
        let mut out = Vec::with_capacity(payload.results.len());
        for row in payload.results {
            let Some(url) = row.url.as_deref().and_then(http_url) else {
                continue;
            };
            let title = clean_html_text(row.title.as_deref().unwrap_or(""), 240);
            if title.is_empty() {
                continue;
            }
            let content = clean_html_text(row.description.as_deref().unwrap_or(""), 400);
            let mut item = RawResult::new(url, title, content, "brave.news", Category::News);
            item.published = row.page_age.as_deref().and_then(normalize_date);
            item.thumbnail = row
                .thumbnail
                .and_then(|t| t.src)
                .and_then(|u| http_url(&u));
            item.author = row
                .meta_url
                .and_then(|m| m.hostname)
                .map(|h| clean_html_text(&h, 120))
                .filter(|h| !h.is_empty());
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct BraveNewsResponse {
    #[serde(default)]
    results: Vec<BraveNewsItem>,
    error: Option<BraveNewsApiError>,
}

#[derive(Deserialize)]
struct BraveNewsApiError {
    code: Option<String>,
    status: Option<u16>,
}

#[derive(Deserialize)]
struct BraveNewsItem {
    title: Option<String>,
    url: Option<String>,
    description: Option<String>,
    page_age: Option<String>,
    thumbnail: Option<BraveNewsThumb>,
    meta_url: Option<BraveNewsMetaUrl>,
}

#[derive(Deserialize)]
struct BraveNewsThumb {
    src: Option<String>,
}

#[derive(Deserialize)]
struct BraveNewsMetaUrl {
    hostname: Option<String>,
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
        let Some(req) = Self::request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::classify_or_defer(&send_checked(ctx, req).await?)
    }
}

impl DuckDuckGoNews {
    fn request(q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return None;
        }
        let offset = (page - 1) * 30;
        let mut req = ctx
            .get("https://duckduckgo.com/news.js")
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
        let Some(req) = Self::request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::classify_or_defer(&send_checked(ctx, req).await?)
    }
}

impl ReutersNews {
    fn request(q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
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
            ctx.get("https://www.reuters.com/pf/api/v3/content/fetch/articles-by-search-v2")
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

    // Documented Brave News Search API schema shape only; live credentialed HTTP 200
    // verification is explicitly deferred to the owner's 12-16 credential batch (I9).
    const BRAVE_NEWS_DOC_SPEC_DEFERRED_LIVE: &[u8] = br#"{"type":"news","results":[{"type":"news_result","title":"Deep Space Observatory Maps Outer Ring Halo","url":"https://esa.int/Science_Exploration/Space_Science/Outer_Ring_Halo","description":"Infrared observations reveal fine dust transport across outer planetary rings.","age":"2 hours ago","page_age":"2026-12-15T12:30:00Z","meta_url":{"hostname":"esa.int"},"thumbnail":{"src":"https://imgs.search.brave.com/thumb/esa-ring-halo.jpg"}}]}"#;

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
    fn brave_news_requires_exact_engine_id_key_and_parses_doc_spec_deferred_live() {
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(BraveNews.search(&query("astronomy", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        let shared_only = EngineCtx::new(BTreeMap::from([("brave".into(), "tok".into())])).unwrap();
        assert_eq!(
            block_on_ready(BraveNews.search(&query("astronomy", 1), &shared_only)),
            Err(EngineError::Refused { retry_after: None })
        );
        match BraveNews::parse(BRAVE_NEWS_ERR) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("VALIDATION"), "got: {msg}"),
            other => panic!("expected validation Parse error preserving code, got {other:?}"),
        }
        assert_eq!(
            BraveNews::parse(br#"{"error":{"code":"QUOTA_LIMITED","status":429}}"#),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = BraveNews::parse(BRAVE_NEWS_DOC_SPEC_DEFERRED_LIVE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "brave.news");
        assert_eq!(hits[0].category, Category::News);
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2026-12-15T12:30:00Z")
        );
        assert_eq!(hits[0].author.as_deref(), Some("esa.int"));

        let mut keys = BTreeMap::new();
        keys.insert("brave.news".into(), "brave_news_token".into());
        let ctx = EngineCtx::new(keys).unwrap();
        let req = BraveNews::request(&query("astronomy", 2), &ctx)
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
    use axum::{http::StatusCode, response::Html, routing::get};
    use serde_json::{Value, json};
    use std::{
        collections::BTreeMap,
        net::Ipv4Addr,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    struct RecordedNewsChallenge {
        id: &'static str,
        endpoint: String,
    }

    #[async_trait]
    impl Engine for RecordedNewsChallenge {
        fn id(&self) -> &'static str {
            self.id
        }
        fn categories(&self) -> &'static [Category] {
            &[Category::News]
        }
        fn needs_key(&self) -> bool {
            false
        }
        async fn search(&self, _: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
            send_checked(ctx, ctx.get(&self.endpoint)).await?;
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn news_key_gate_and_recorded_challenges_suspend_cleanly() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let ddg_calls = Arc::new(AtomicUsize::new(0));
        let reuters_calls = Arc::new(AtomicUsize::new(0));
        let ddg_obs = ddg_calls.clone();
        let reuters_obs = reuters_calls.clone();

        // Shared "brave" key alone must be rejected by core::gate::Slot::run for "brave.news".
        let ctx = EngineCtx::new(BTreeMap::from([("brave".into(), "shared_tok".into())])).unwrap();
        let app = router(
            vec![
                Box::new(BraveNews),
                Box::new(RecordedNewsChallenge {
                    id: "duckduckgo news",
                    endpoint: format!("http://{addr}/ddg-news"),
                }),
                Box::new(RecordedNewsChallenge {
                    id: "reuters",
                    endpoint: format!("http://{addr}/reuters"),
                }),
            ],
            ctx,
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
    }
}
