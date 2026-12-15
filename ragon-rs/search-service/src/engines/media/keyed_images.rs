//! Keyed official image search APIs: Brave Images, Google CSE Images, and Unsplash.
//!
//! Each adapter authenticates strictly via HTTP headers using its exact engine-ID key in
//! `EngineCtx` (matching `core::gate`), classifies recorded unauthenticated/refusal wire
//! responses, and explicitly defers positive HTTP 200 result parsing until authorized
//! credentialed recordings arrive in the owner's 12-16 batch (I9).

use super::{decode_json, language_code, send_checked};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;
use std::borrow::Cow;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(BraveImages::new()),
        Box::new(GoogleCseImages::new()),
        Box::new(UnsplashImages::new()),
    ]
}

pub struct BraveImages {
    endpoint: Cow<'static, str>,
}
pub struct GoogleCseImages {
    endpoint: Cow<'static, str>,
}
pub struct UnsplashImages {
    endpoint: Cow<'static, str>,
}

#[async_trait]
impl Engine for BraveImages {
    fn id(&self) -> &'static str {
        "brave.images"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::Images]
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

impl BraveImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://api.search.brave.com/res/v1/images/search"),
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
            .key("brave.images")
            .ok_or(EngineError::Refused { retry_after: None })?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 1 {
            return Ok(None);
        }
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .header("X-Subscription-Token", key)
            .query(&[("q", term), ("count", "20"), ("safesearch", "off")]);
        if let Some(lang) = language_code(&q.language) {
            req = req.query(&[("search_lang", lang)]);
        }
        Ok(Some(req))
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: BraveErrorEnvelope = decode_json(bytes, "brave.images")?;
        if let Some(err) = payload.error.as_ref() {
            return Err(classify_brave_error(err, "brave.images"));
        }
        Err(EngineError::Parse(
            "brave.images: positive parser deferred pending authorized credentialed HTTP 200 recording"
                .into(),
        ))
    }
}

#[derive(Deserialize)]
struct BraveErrorEnvelope {
    error: Option<BraveApiError>,
}

#[derive(Deserialize)]
struct BraveApiError {
    code: Option<String>,
    detail: Option<String>,
    status: Option<u16>,
}

fn classify_brave_error(err: &BraveApiError, label: &str) -> EngineError {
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
        EngineError::Refused { retry_after: None }
    } else if let Some(detail) = err.detail.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        EngineError::Parse(format!("{label} API error ({code}): {detail}"))
    } else {
        EngineError::Parse(format!("{label} API error ({code})"))
    }
}

#[async_trait]
impl Engine for GoogleCseImages {
    fn id(&self) -> &'static str {
        "google cse images"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::Images]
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

impl GoogleCseImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://customsearch.googleapis.com/customsearch/v1"),
        }
    }

    #[cfg(test)]
    fn with_endpoint(url: String) -> Self {
        Self {
            endpoint: Cow::Owned(url),
        }
    }

    fn credentials<'a>(ctx: &'a EngineCtx) -> Result<(&'a str, &'a str), EngineError> {
        let raw = ctx
            .key("google cse images")
            .ok_or(EngineError::Refused { retry_after: None })?;
        if let Some((api_key, cx)) = raw.split_once(':') {
            let api_key = api_key.trim();
            let cx = cx.trim();
            if !api_key.is_empty() && !cx.is_empty() {
                return Ok((api_key, cx));
            }
        }
        let cx = ctx
            .key("google cse images cx")
            .or_else(|| ctx.key("google cse cx"))
            .or_else(|| ctx.key("google_cse_cx"))
            .ok_or(EngineError::Refused { retry_after: None })?;
        Ok((raw, cx))
    }

    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let (api_key, cx) = Self::credentials(ctx)?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        // Google Custom Search caps `start` + `num` at 100 (start <= 91 for num=10).
        if term.is_empty() || page > 10 {
            return Ok(None);
        }
        let start = (page - 1) * 10 + 1;
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .header("X-Goog-Api-Key", api_key)
            .query(&[
                ("cx", cx),
                ("searchType", "image"),
                ("num", "10"),
                ("safe", "off"),
                ("q", term),
            ])
            .query(&[("start", start)]);
        if let Some(lang) = language_code(&q.language) {
            let lr = format!("lang_{lang}");
            req = req.query(&[("lr", lr.as_str())]);
        }
        let restrict = match q.time_range.as_deref() {
            Some("day") => Some("d1"),
            Some("week") => Some("w1"),
            Some("month") => Some("m1"),
            Some("year") => Some("y1"),
            _ => None,
        };
        if let Some(dr) = restrict {
            req = req.query(&[("dateRestrict", dr)]);
        }
        Ok(Some(req))
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: GoogleErrorEnvelope = decode_json(bytes, "google cse images")?;
        if let Some(err) = payload.error.as_ref() {
            let status = err.status.as_deref().map(str::trim).unwrap_or("");
            let is_refused = matches!(err.code, Some(401 | 402 | 403 | 429))
                || matches!(
                    status,
                    "PERMISSION_DENIED" | "UNAUTHENTICATED" | "RESOURCE_EXHAUSTED"
                );
            if is_refused {
                return Err(EngineError::Refused { retry_after: None });
            }
            let code_label = if !status.is_empty() {
                status.to_string()
            } else if let Some(c) = err.code {
                c.to_string()
            } else {
                "unknown".to_string()
            };
            return Err(EngineError::Parse(format!(
                "google cse images API error ({code_label})"
            )));
        }
        Err(EngineError::Parse(
            "google cse images: positive parser deferred pending authorized credentialed HTTP 200 recording"
                .into(),
        ))
    }
}

#[derive(Deserialize)]
struct GoogleErrorEnvelope {
    error: Option<GoogleApiError>,
}

#[derive(Deserialize)]
struct GoogleApiError {
    code: Option<u16>,
    status: Option<String>,
}

#[async_trait]
impl Engine for UnsplashImages {
    fn id(&self) -> &'static str {
        "unsplash"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::Images]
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

impl UnsplashImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://api.unsplash.com/search/photos"),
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
            .key("unsplash")
            .ok_or(EngineError::Refused { retry_after: None })?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 25 {
            return Ok(None);
        }
        let auth = format!("Client-ID {key}");
        Ok(Some(
            ctx.get(self.endpoint.as_ref())
                .header(reqwest::header::AUTHORIZATION, auth)
                .header("Accept-Version", "v1")
                .query(&[("query", term), ("per_page", "20")])
                .query(&[("page", page)]),
        ))
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: UnsplashErrorEnvelope = decode_json(bytes, "unsplash")?;
        if let Some(errors) = payload.errors.as_ref() {
            let summary = errors.to_string();
            let lower = summary.to_ascii_lowercase();
            if lower.contains("oauth")
                || lower.contains("access token")
                || lower.contains("unauthorized")
                || lower.contains("forbidden")
                || lower.contains("rate limit")
            {
                return Err(EngineError::Refused { retry_after: None });
            }
            return Err(EngineError::Parse(format!("unsplash API error: {summary}")));
        }
        Err(EngineError::Parse(
            "unsplash: positive parser deferred pending authorized credentialed HTTP 200 recording"
                .into(),
        ))
    }
}

#[derive(Deserialize)]
struct UnsplashErrorEnvelope {
    errors: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::media::block_on_ready;
    use std::collections::BTreeMap;

    const BRAVE_ERR: &[u8] =
        include_bytes!("../../../tests/fixtures/brave.images/missing-key.json");
    const GCSE_ERR: &[u8] =
        include_bytes!("../../../tests/fixtures/google-cse-images/forbidden.json");
    const UNSPLASH_ERR: &[u8] =
        include_bytes!("../../../tests/fixtures/unsplash/unauthorized.json");

    fn query(q: &str, pageno: u32) -> Query {
        Query {
            q: q.to_string(),
            categories: vec![Category::Images],
            language: "en".to_string(),
            time_range: Some("month".into()),
            pageno,
        }
    }

    #[test]
    fn brave_images_requires_exact_engine_id_key_and_defers_unrecorded_positive_parse() {
        let engine = BraveImages::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        let shared_only = EngineCtx::new(BTreeMap::from([("brave".into(), "tok".into())])).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &shared_only)),
            Err(EngineError::Refused { retry_after: None })
        );
        match BraveImages::classify_or_defer(BRAVE_ERR) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("VALIDATION"), "got: {msg}"),
            other => panic!("expected validation Parse error preserving code, got {other:?}"),
        }
        assert_eq!(
            BraveImages::classify_or_defer(br#"{"error":{"code":"RATE_LIMITED","status":429}}"#),
            Err(EngineError::Refused { retry_after: None })
        );
        match BraveImages::classify_or_defer(br#"{"results":[]}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }

        let ctx = EngineCtx::new(BTreeMap::from([(
            "brave.images".into(),
            "brave_images_token".into(),
        )]))
        .unwrap();
        let req = engine
            .request(&query("saturn", 1), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            req.headers()
                .get("X-Subscription-Token")
                .and_then(|v| v.to_str().ok()),
            Some("brave_images_token")
        );
    }

    #[test]
    fn google_cse_images_requires_exact_engine_id_key_and_defers_unrecorded_positive_parse() {
        let engine = GoogleCseImages::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        let shared_only = EngineCtx::new(BTreeMap::from([(
            "google cse".into(),
            "AIzaTestKey:cx_engine_01".into(),
        )]))
        .unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &shared_only)),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            GoogleCseImages::classify_or_defer(GCSE_ERR),
            Err(EngineError::Refused { retry_after: None })
        );
        match GoogleCseImages::classify_or_defer(br#"{"items":[]}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }

        let ctx = EngineCtx::new(BTreeMap::from([
            ("google cse images".into(), "AIzaTestKey".into()),
            ("google cse images cx".into(), "cx_engine_01".into()),
        ]))
        .unwrap();
        let req = engine
            .request(&query("saturn", 2), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            req.headers()
                .get("X-Goog-Api-Key")
                .and_then(|v| v.to_str().ok()),
            Some("AIzaTestKey")
        );
        let qs = req.url().query().unwrap_or_default();
        assert!(!qs.contains("key="));
        assert!(qs.contains("searchType=image"));
        assert!(qs.contains("cx=cx_engine_01"));
        assert!(qs.contains("start=11"));
        assert!(qs.contains("dateRestrict=m1"));
        assert!(engine.request(&query("saturn", 11), &ctx).unwrap().is_none());
    }

    #[test]
    fn unsplash_sends_client_id_header_and_defers_unrecorded_positive_parse() {
        let engine = UnsplashImages::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            UnsplashImages::classify_or_defer(UNSPLASH_ERR),
            Err(EngineError::Refused { retry_after: None })
        );
        match UnsplashImages::classify_or_defer(br#"{"results":[]}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }

        let ctx = EngineCtx::new(BTreeMap::from([(
            "unsplash".into(),
            "access_key_123".into(),
        )]))
        .unwrap();
        let req = engine
            .request(&query("saturn", 1), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            req.headers()
                .get(reqwest::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok()),
            Some("Client-ID access_key_123")
        );
    }
}

#[allow(unexpected_cfgs)]
#[cfg(all(test, engine_media))]
mod integrated_key_gate_tests {
    use super::*;
    use crate::core::router;
    use axum::{
        http::{HeaderMap, StatusCode},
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
    async fn keyed_image_engines_enforce_exact_gate_keys_and_replay_recorded_refusals_on_real_path() {
        // 1. Shared-only keys ("brave", "google cse") must be refused identically at core::gate::Slot::run.
        let gate_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let gate_addr = gate_listener.local_addr().unwrap();
        let shared_only_ctx = EngineCtx::new(BTreeMap::from([
            ("brave".into(), "shared_tok".into()),
            ("google cse".into(), "shared_key:cx1".into()),
        ]))
        .unwrap();
        let gate_app = router(engines(), shared_only_ctx).unwrap();
        let gate_server =
            tokio::spawn(async move { axum::serve(gate_listener, gate_app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let gate_reply: Value = client
            .get(format!("http://{gate_addr}/search"))
            .query(&[
                ("q", "saturn"),
                ("categories", "images"),
                ("engines", "brave.images,google cse images,unsplash"),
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
            gate_reply["unresponsive_engines"],
            json!([
                ["brave.images", "API key required"],
                ["google cse images", "API key required"],
                ["unsplash", "API key required"]
            ])
        );
        gate_server.abort();

        // 2. Exact engine-ID keys pass core::gate::Slot::run, invoke real Engine::search with
        //    HTTP header credentials, and suspend on recorded 403/401 refusal fixtures.
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let gcse_calls = Arc::new(AtomicUsize::new(0));
        let unsplash_calls = Arc::new(AtomicUsize::new(0));
        let gcse_obs = gcse_calls.clone();
        let unsplash_obs = unsplash_calls.clone();

        let keyed_ctx = EngineCtx::new(BTreeMap::from([
            ("brave.images".into(), "brv_img_tok".into()),
            ("google cse images".into(), "AIzaImgKey".into()),
            ("google cse images cx".into(), "cx_img_01".into()),
            ("unsplash".into(), "uns_key_01".into()),
        ]))
        .unwrap();
        let app = router(
            vec![
                Box::new(BraveImages::with_endpoint(format!("http://{addr}/brave"))),
                Box::new(GoogleCseImages::with_endpoint(format!("http://{addr}/gcse"))),
                Box::new(UnsplashImages::with_endpoint(format!(
                    "http://{addr}/unsplash"
                ))),
            ],
            keyed_ctx,
        )
        .unwrap()
        .route(
            "/brave",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get("X-Subscription-Token")
                        .and_then(|v| v.to_str().ok()),
                    Some("brv_img_tok")
                );
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    include_str!("../../../tests/fixtures/brave.images/missing-key.json"),
                )
            }),
        )
        .route(
            "/gcse",
            get(move |headers: HeaderMap| {
                let gcse_obs = gcse_obs.clone();
                async move {
                    assert_eq!(
                        headers.get("X-Goog-Api-Key").and_then(|v| v.to_str().ok()),
                        Some("AIzaImgKey")
                    );
                    gcse_obs.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::FORBIDDEN,
                        include_str!("../../../tests/fixtures/google-cse-images/forbidden.json"),
                    )
                }
            }),
        )
        .route(
            "/unsplash",
            get(move |headers: HeaderMap| {
                let unsplash_obs = unsplash_obs.clone();
                async move {
                    assert_eq!(
                        headers
                            .get(reqwest::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok()),
                        Some("Client-ID uns_key_01")
                    );
                    unsplash_obs.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::UNAUTHORIZED,
                        include_str!("../../../tests/fixtures/unsplash/unauthorized.json"),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        for term in ["saturn", "titan"] {
            let reply: Value = client
                .get(format!("http://{addr}/search"))
                .query(&[
                    ("q", term),
                    ("categories", "images"),
                    ("engines", "brave.images,google cse images,unsplash"),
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
                    ["brave.images", "HTTP 422"],
                    ["google cse images", "Suspended: access denied"],
                    ["unsplash", "Suspended: access denied"]
                ])
            );
            assert_eq!(gcse_calls.load(Ordering::SeqCst), 1);
            assert_eq!(unsplash_calls.load(Ordering::SeqCst), 1);
        }
        server.abort();
    }
}
