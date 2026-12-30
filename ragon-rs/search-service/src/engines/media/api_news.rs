//! JSON news search adapters: Brave News, DuckDuckGo News, and Reuters.
//!
//! - `brave.news`: Official Brave News Search REST API (`X-Subscription-Token` resolving
//!   `"brave.news"` before shared `"brave"` matching `EngineCtx::configured` / `key`).
//! - `duckduckgo news` and `reuters`: Recorded refusal/challenge classification (`EngineError::Refused`).
//! All three positive HTTP 200 parsers are deferred pending owner 12-16 credentials (I9) and
//! Dec 16 clean-node capture (I4), so `engines()` omits them from the live default registry
//! to avoid sending traffic or spending quota on discarded 200 responses (`rel11-rv-c-matrixmedia`).
#![cfg_attr(not(test), allow(dead_code))]

use super::{check_not_challenged, decode_json, language_code, send_checked};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;
use std::borrow::Cow;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    Vec::new()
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
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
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
            .or_else(|| ctx.key("brave"))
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
            return Err(EngineError::Parse(format!("brave.news API error ({code})")));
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
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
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
    fn brave_news_stays_out_of_live_registry_and_accepts_exact_before_shared_key() {
        assert!(
            engines().is_empty(),
            "deferred JSON news engines must not be registered live"
        );
        let engine = BraveNews::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("astronomy", 1), &empty_ctx)),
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

        let shared_ctx =
            EngineCtx::new(BTreeMap::from([("brave".into(), "shared_tok".into())])).unwrap();
        let req = engine
            .request(&query("astronomy", 2), &shared_ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            req.headers()
                .get("X-Subscription-Token")
                .and_then(|v| v.to_str().ok()),
            Some("shared_tok")
        );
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
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = DuckDuckGoNews::new()
            .request(&query("astronomy", 2), &ctx)
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("s=30"));
        assert!(qs.contains("df=d"));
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
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = ReutersNews::new()
            .request(&query("astronomy", 2), &ctx)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(req.url().host_str(), Some("www.reuters.com"));
        assert!(req.url().query().unwrap_or_default().contains("offset"));
    }

    fn pairs(req: RequestBuilder) -> Vec<(String, String)> {
        req.build()
            .unwrap()
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn has(p: &[(String, String)], k: &str, v: &str) -> bool {
        p.iter().any(|(a, b)| a == k && b == v)
    }

    fn lacks(p: &[(String, String)], k: &str) -> bool {
        p.iter().all(|(a, _)| a != k)
    }

    fn q_with(term: &str, pageno: u32, lang: &str, range: Option<&str>) -> Query {
        Query {
            q: term.to_string(),
            categories: vec![Category::News],
            language: lang.to_string(),
            time_range: range.map(Into::into),
            pageno,
        }
    }

    #[test]
    fn ddg_news_request_pages_offsets_and_time_filter() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let e = DuckDuckGoNews::new();
        let p = pairs(
            e.request(&q_with("  astro  ", 3, "en", Some("week")), &ctx)
                .unwrap(),
        );
        assert!(has(&p, "q", "astro") && has(&p, "s", "60") && has(&p, "df", "w"));
        let p = pairs(e.request(&q_with("a", 0, "en", None), &ctx).unwrap());
        assert!(
            has(&p, "s", "0") && lacks(&p, "df"),
            "page 0 is page 1: {p:?}"
        );
        let p = pairs(
            e.request(&q_with("a", 10, "en", Some("bogus")), &ctx)
                .unwrap(),
        );
        assert!(has(&p, "s", "270") && lacks(&p, "df"));
        assert!(e.request(&q_with("a", 11, "en", None), &ctx).is_none());
        assert!(e.request(&q_with("   ", 1, "en", None), &ctx).is_none());
    }

    #[test]
    fn reuters_request_carries_trimmed_keyword_and_page_offset_as_json() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let e = ReutersNews::new();
        let p = pairs(e.request(&q_with(" mars ", 2, "en", None), &ctx).unwrap());
        let raw = &p.iter().find(|(k, _)| k == "query").unwrap().1;
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        assert_eq!(v["keyword"], "mars");
        assert_eq!(v["offset"], 20);
        assert_eq!(v["size"], 20);
        assert!(e.request(&q_with("mars", 11, "en", None), &ctx).is_none());
        assert!(e.request(&q_with("", 1, "en", None), &ctx).is_none());
    }

    #[test]
    fn brave_news_request_bounds_language_freshness_and_key_precedence() {
        let e = BraveNews::new();
        let both = EngineCtx::new(BTreeMap::from([
            ("brave.news".into(), "own".into()),
            ("brave".into(), "shared".into()),
        ]))
        .unwrap();
        let req = e
            .request(&q_with(" x ", 1, "pt-BR", Some("year")), &both)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            req.headers()
                .get("X-Subscription-Token")
                .and_then(|v| v.to_str().ok()),
            Some("own")
        );
        let p: Vec<_> = req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert!(has(&p, "q", "x") && has(&p, "search_lang", "pt"));
        assert!(has(&p, "freshness", "py") && has(&p, "offset", "0"));
        let p = pairs(
            e.request(&q_with("x", 1, "auto", None), &both)
                .unwrap()
                .unwrap(),
        );
        assert!(lacks(&p, "search_lang") && lacks(&p, "freshness"), "{p:?}");
        assert!(
            e.request(&q_with("x", 11, "en", None), &both)
                .unwrap()
                .is_none()
        );
        assert!(
            e.request(&q_with(" ", 1, "en", None), &both)
                .unwrap()
                .is_none()
        );
        let none = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            e.request(&q_with("x", 1, "en", None), &none).err(),
            Some(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn brave_news_error_envelope_distinguishes_refusal_from_parse_failures() {
        let refused = |b: &[u8]| {
            BraveNews::classify_or_defer(b) == Err(EngineError::Refused { retry_after: None })
        };
        assert!(refused(br#"{"error":{"code":"unauthorized"}}"#));
        assert!(refused(br#"{"error":{"code":"X","status":402}}"#));
        assert!(refused(br#"{"error":{"code":"MONTHLY_RATE_LIMIT_HIT"}}"#));
        assert!(refused(br#"{"error":{"code":"DAILY_QUOTA_EXCEEDED"}}"#));
        match BraveNews::classify_or_defer(br#"{"error":{"code":"BOOM","status":500}}"#) {
            Err(EngineError::Parse(m)) => assert!(m.contains("BOOM"), "{m}"),
            o => panic!("{o:?}"),
        }
        match BraveNews::classify_or_defer(br#"{"error":{"code":"  "}}"#) {
            Err(EngineError::Parse(m)) => assert!(m.contains("unknown"), "{m}"),
            o => panic!("{o:?}"),
        }
        match BraveNews::classify_or_defer(br#"{"results":[]}"#) {
            Err(EngineError::Parse(m)) => assert!(m.contains("deferred"), "{m}"),
            o => panic!("{o:?}"),
        }
        assert!(matches!(
            BraveNews::classify_or_defer(b"not json"),
            Err(EngineError::Parse(_))
        ));
    }
}

#[cfg(test)]
mod request_edge_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn q(term: &str, pageno: u32, lang: &str, range: Option<&str>) -> Query {
        Query {
            q: term.to_string(),
            categories: vec![Category::News],
            language: lang.to_string(),
            time_range: range.map(Into::into),
            pageno,
        }
    }

    fn keyed() -> EngineCtx {
        EngineCtx::new(BTreeMap::from([("brave.news".into(), "tok".into())])).unwrap()
    }

    fn query_of(req: RequestBuilder) -> String {
        req.build().unwrap().url().query().unwrap_or_default().to_string()
    }

    #[test]
    fn blank_terms_and_pages_past_ten_send_no_request() {
        let ctx = keyed();
        for (term, page) in [("  ", 1), ("", 1), ("x", 11)] {
            assert!(BraveNews::new().request(&q(term, page, "en", None), &ctx).unwrap().is_none());
            assert!(DuckDuckGoNews::new().request(&q(term, page, "en", None), &ctx).is_none());
            assert!(ReutersNews::new().request(&q(term, page, "en", None), &ctx).is_none());
        }
        // page 10 is the last accepted one; page 0 is clamped to 1.
        assert!(BraveNews::new().request(&q("x", 10, "en", None), &ctx).unwrap().is_some());
        let first = query_of(BraveNews::new().request(&q("x", 0, "en", None), &ctx).unwrap().unwrap());
        assert!(first.contains("offset=0"), "got: {first}");
    }

    #[test]
    fn brave_news_maps_time_range_and_language_and_drops_unknown_ones() {
        let ctx = keyed();
        for (range, want) in [("day", "pd"), ("week", "pw"), ("month", "pm"), ("year", "py")] {
            let qs = query_of(BraveNews::new().request(&q("x", 1, "en", Some(range)), &ctx).unwrap().unwrap());
            assert!(qs.contains(&format!("freshness={want}")), "{range}: {qs}");
        }
        let qs = query_of(BraveNews::new().request(&q("x", 1, "de-AT", Some("decade")), &ctx).unwrap().unwrap());
        assert!(!qs.contains("freshness"), "got: {qs}");
        assert!(qs.contains("search_lang=de"), "got: {qs}");
        let qs = query_of(BraveNews::new().request(&q("x", 1, "auto", None), &ctx).unwrap().unwrap());
        assert!(!qs.contains("search_lang"), "got: {qs}");
        assert!(qs.contains("safesearch=off") && qs.contains("count=20"), "got: {qs}");
    }

    #[test]
    fn ddg_and_reuters_page_offsets_and_ddg_date_filter() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        for (range, want) in [("day", "d"), ("week", "w"), ("month", "m"), ("year", "y")] {
            let qs = query_of(DuckDuckGoNews::new().request(&q("x", 3, "en", Some(range)), &ctx).unwrap());
            assert!(qs.contains("s=60") && qs.contains(&format!("df={want}")), "{range}: {qs}");
        }
        let qs = query_of(DuckDuckGoNews::new().request(&q("x", 1, "en", Some("bogus")), &ctx).unwrap());
        assert!(qs.contains("s=0") && !qs.contains("df="), "got: {qs}");
        let qs = query_of(ReutersNews::new().request(&q("a b", 3, "en", None), &ctx).unwrap());
        let decoded = form_urlencoded::parse(qs.as_bytes()).next().unwrap().1.to_string();
        let json: serde_json::Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(json["offset"], 40);
        assert_eq!(json["keyword"], "a b");
        assert_eq!(json["size"], 20);
    }

    #[test]
    fn brave_news_error_envelope_classification() {
        let refused = Err(EngineError::Refused { retry_after: None });
        for body in [
            r#"{"error":{"status":401}}"#,
            r#"{"error":{"status":402}}"#,
            r#"{"error":{"status":403}}"#,
            r#"{"error":{"status":429}}"#,
            r#"{"error":{"code":"token_invalid"}}"#,
            r#"{"error":{"code":"Plan_Limit_Reached"}}"#,
            r#"{"error":{"code":"MONTHLY_RATE_LIMIT_HIT"}}"#,
            r#"{"error":{"code":"DAILY_QUOTA_EXCEEDED"}}"#,
        ] {
            assert_eq!(BraveNews::classify_or_defer(body.as_bytes()), refused, "{body}");
        }
        match BraveNews::classify_or_defer(br#"{"error":{"status":500}}"#) {
            Err(EngineError::Parse(m)) => assert!(m.contains("(unknown)"), "got: {m}"),
            other => panic!("expected Parse, got {other:?}"),
        }
        match BraveNews::classify_or_defer(br#"{"error":{"code":"  ","status":400}}"#) {
            Err(EngineError::Parse(m)) => assert!(m.contains("(unknown)"), "got: {m}"),
            other => panic!("expected Parse, got {other:?}"),
        }
        match BraveNews::classify_or_defer(br#"{"error":{"code":"VALIDATION","status":422}}"#) {
            Err(EngineError::Parse(m)) => assert!(m.contains("(VALIDATION)"), "got: {m}"),
            other => panic!("expected Parse, got {other:?}"),
        }
        // No error envelope: the positive parser is deferred, not a silent empty list.
        assert!(matches!(BraveNews::classify_or_defer(br#"{"results":[]}"#), Err(EngineError::Parse(m)) if m.contains("deferred")));
        assert!(matches!(BraveNews::classify_or_defer(b"not json"), Err(EngineError::Parse(_))));
    }

    #[test]
    fn exact_brave_news_key_wins_over_shared_brave_key() {
        let ctx = EngineCtx::new(BTreeMap::from([
            ("brave".into(), "shared".into()),
            ("brave.news".into(), "exact".into()),
        ]))
        .unwrap();
        let req = BraveNews::new().request(&q("x", 1, "en", None), &ctx).unwrap().unwrap().build().unwrap();
        assert_eq!(req.headers().get("X-Subscription-Token").and_then(|v| v.to_str().ok()), Some("exact"));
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
    async fn news_key_gate_shared_alias_and_recorded_challenges_work_on_real_adapters() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let ddg_calls = Arc::new(AtomicUsize::new(0));
        let reuters_calls = Arc::new(AtomicUsize::new(0));
        let ddg_obs = ddg_calls.clone();
        let reuters_obs = reuters_calls.clone();

        let app = router(
            vec![
                Box::new(BraveNews::new()),
                Box::new(DuckDuckGoNews::with_endpoint(format!(
                    "http://{addr}/ddg-news"
                ))),
                Box::new(ReutersNews::with_endpoint(format!("http://{addr}/reuters"))),
            ],
            EngineCtx::new(BTreeMap::new()).unwrap(),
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
        )
        .route(
            "/brave-news-shared",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get("X-Subscription-Token")
                        .and_then(|v| v.to_str().ok()),
                    Some("shared_brv_tok")
                );
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    include_str!("../../../tests/fixtures/brave.news/missing-key.json"),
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

        // Shared `"brave"` credential executes real BraveNews::search over HTTP without pre-send refusal.
        let shared_ctx =
            EngineCtx::new(BTreeMap::from([("brave".into(), "shared_brv_tok".into())])).unwrap();
        let q = Query {
            q: "astronomy".into(),
            categories: vec![Category::News],
            language: "en".into(),
            time_range: None,
            pageno: 1,
        };
        assert_eq!(
            BraveNews::with_endpoint(format!("http://{addr}/brave-news-shared"))
                .search(&q, &shared_ctx)
                .await,
            Err(EngineError::Http(422))
        );
        server.abort();
    }
}

#[cfg(test)]
mod brave_news_error_classification_tests {
    use super::*;

    fn err(json: &str) -> EngineError {
        BraveNews::classify_or_defer(json.as_bytes()).unwrap_err()
    }

    fn refused(json: &str) -> bool {
        matches!(err(json), EngineError::Refused { retry_after: None })
    }

    #[test]
    fn refusal_statuses_and_codes_suspend_and_the_substring_rules_catch_unlisted_codes() {
        for status in [401, 402, 403, 429] {
            assert!(refused(&format!(
                r#"{{"error":{{"code":"OTHER","status":{status}}}}}"#
            )));
        }
        for code in [
            "token_invalid",
            "Forbidden",
            "PLAN_LIMIT_REACHED",
            "hourly_rate_limit",
            "quota_exceeded",
        ] {
            assert!(
                refused(&format!(r#"{{"error":{{"code":"{code}"}}}}"#)),
                "{code}"
            );
        }
    }

    #[test]
    fn other_errors_report_the_code_and_a_blank_code_reads_as_unknown() {
        match err(r#"{"error":{"code":"BAD_QUERY","status":422}}"#) {
            EngineError::Parse(m) => assert_eq!(m, "brave.news API error (BAD_QUERY)"),
            other => panic!("{other:?}"),
        }
        match err(r#"{"error":{"code":"","status":500}}"#) {
            EngineError::Parse(m) => assert_eq!(m, "brave.news API error (unknown)"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(err("{"), EngineError::Parse(_)));
    }
}
