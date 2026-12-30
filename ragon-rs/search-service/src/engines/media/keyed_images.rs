//! Keyed official image search APIs: Brave Images, Google CSE Images, and Unsplash.
//!
//! Positive HTTP 200 result parsing for these credentialed providers is deferred until
//! authorized live HTTP 200 recordings arrive in the owner's 12-16 batch (I9). Until then,
//! `engines()` registers none of them in the live default engine set so no paid quota is
//! consumed only to discard a 200 response (`rel11-rv-c-matrixmedia`). Key lookup accepts
//! both exact engine-ID keys and shared provider aliases (`"brave"`, `"google cse"` +
//! `"google cse cx"`), matching `EngineCtx::configured()` on `rel11/w-search-keys` and
//! `EngineCtx::key()` on `rel11/w-search-core-keys`.
#![cfg_attr(not(test), allow(dead_code))]

use super::{decode_json, language_code, send_checked};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;
use std::borrow::Cow;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    // Kept out of live registration until recorded credentialed HTTP 200 parsers land.
    Vec::new()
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
            .or_else(|| ctx.key("brave"))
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
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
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
        // Explicit engine override takes precedence over shared `"google cse"` credential,
        // matching `EngineCtx::configured` and `EngineCtx::key` on `w-search-core-keys`.
        if let Some(exact) = ctx.key("google cse images")
            && let Some((api_key, cx)) = exact.split_once(':')
        {
            let api_key = api_key.trim();
            let cx = cx.trim();
            if !api_key.is_empty() && !cx.is_empty() {
                return Ok((api_key, cx));
            }
        }
        let raw = ctx
            .key("google cse images")
            .or_else(|| ctx.key("google cse"))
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

    fn brave_err(code: Option<&str>, detail: Option<&str>, status: Option<u16>) -> BraveApiError {
        BraveApiError {
            code: code.map(Into::into),
            detail: detail.map(Into::into),
            status,
        }
    }

    #[test]
    fn brave_errors_with_auth_or_quota_status_are_refusals_whatever_the_code() {
        for status in [401u16, 402, 403, 429] {
            assert_eq!(
                classify_brave_error(&brave_err(Some("WHATEVER"), Some("d"), Some(status)), "x"),
                EngineError::Refused { retry_after: None },
                "status {status}"
            );
        }
        // other statuses do not refuse on their own
        assert!(matches!(
            classify_brave_error(&brave_err(Some("BAD"), None, Some(500)), "x"),
            EngineError::Parse(_)
        ));
    }

    #[test]
    fn brave_error_codes_match_case_insensitively_and_by_rate_limit_or_quota_substring() {
        for code in [
            "token_invalid",
            " Subscription_Token_Invalid ",
            "plan_limit_reached",
            "RATE_LIMITED",
            "daily_rate_limit_exceeded",
            "Monthly_Quota_Used",
        ] {
            assert_eq!(
                classify_brave_error(&brave_err(Some(code), None, None), "x"),
                EngineError::Refused { retry_after: None },
                "{code}"
            );
        }
    }

    #[test]
    fn brave_other_errors_become_parse_errors_naming_label_code_and_detail() {
        assert_eq!(
            classify_brave_error(&brave_err(Some("VALIDATION"), Some("  bad q  "), None), "brave.images"),
            EngineError::Parse("brave.images API error (VALIDATION): bad q".into())
        );
        // blank code reads as unknown; blank detail is dropped
        assert_eq!(
            classify_brave_error(&brave_err(Some("  "), Some("   "), None), "brave.images"),
            EngineError::Parse("brave.images API error (unknown)".into())
        );
        assert_eq!(
            classify_brave_error(&brave_err(None, None, None), "brave.images"),
            EngineError::Parse("brave.images API error (unknown)".into())
        );
    }

    #[test]
    fn brave_images_body_without_error_defers_and_garbage_is_a_parse_error() {
        let Err(EngineError::Parse(msg)) = BraveImages::classify_or_defer(br#"{"results":[]}"#) else {
            panic!("expected parse error");
        };
        assert!(msg.contains("deferred"), "{msg}");
        let Err(EngineError::Parse(msg)) = BraveImages::classify_or_defer(b"not json") else {
            panic!("expected parse error");
        };
        assert!(msg.contains("invalid brave.images JSON"), "{msg}");
        assert_eq!(
            BraveImages::classify_or_defer(br#"{"error":{"code":"RATE_LIMITED"}}"#),
            Err(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn brave_images_stays_out_of_live_registry_and_accepts_exact_before_shared_key() {
        assert!(
            engines().is_empty(),
            "deferred keyed image engines must not be registered live"
        );
        let engine = BraveImages::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &empty_ctx)),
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

        // Shared `"brave"` key works when `"brave.images"` is absent.
        let shared_ctx =
            EngineCtx::new(BTreeMap::from([("brave".into(), "shared_tok".into())])).unwrap();
        let shared_req = engine
            .request(&query("saturn", 1), &shared_ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            shared_req
                .headers()
                .get("X-Subscription-Token")
                .and_then(|v| v.to_str().ok()),
            Some("shared_tok")
        );

        // Exact `"brave.images"` override wins over shared `"brave"`.
        let override_ctx = EngineCtx::new(BTreeMap::from([
            ("brave".into(), "shared_tok".into()),
            ("brave.images".into(), "override_tok".into()),
        ]))
        .unwrap();
        let override_req = engine
            .request(&query("saturn", 1), &override_ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            override_req
                .headers()
                .get("X-Subscription-Token")
                .and_then(|v| v.to_str().ok()),
            Some("override_tok")
        );
    }

    #[test]
    fn google_cse_images_accepts_shared_and_exact_credentials_with_header_auth() {
        let engine = GoogleCseImages::new();
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(engine.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            GoogleCseImages::classify_or_defer(GCSE_ERR),
            Err(EngineError::Refused { retry_after: None })
        );

        // Shared `"google cse"` + `"google cse cx"` works cleanly.
        let shared_ctx = EngineCtx::new(BTreeMap::from([
            ("google cse".into(), "AIzaSharedKey".into()),
            ("google cse cx".into(), "cx_shared_01".into()),
        ]))
        .unwrap();
        let req = engine
            .request(&query("saturn", 2), &shared_ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            req.headers()
                .get("X-Goog-Api-Key")
                .and_then(|v| v.to_str().ok()),
            Some("AIzaSharedKey")
        );
        let qs = req.url().query().unwrap_or_default();
        assert!(!qs.contains("key="));
        assert!(qs.contains("searchType=image"));
        assert!(qs.contains("cx=cx_shared_01"));
        assert!(qs.contains("start=11"));
        assert!(qs.contains("dateRestrict=m1"));
        assert!(
            engine
                .request(&query("saturn", 11), &shared_ctx)
                .unwrap()
                .is_none()
        );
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
    async fn keyed_image_adapters_replay_recorded_refusals_and_shared_aliases_on_real_path() {
        // 1. Unconfigured keys are refused at core::gate::Slot::run ("API key required").
        let gate_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let gate_addr = gate_listener.local_addr().unwrap();
        let gate_app = router(
            vec![
                Box::new(BraveImages::new()),
                Box::new(GoogleCseImages::new()),
                Box::new(UnsplashImages::new()),
            ],
            EngineCtx::new(BTreeMap::new()).unwrap(),
        )
        .unwrap();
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

        // 2. Real Engine::search over loopback HTTP accepts shared `"brave"` and `"google cse"`
        //    aliases (no false refusal when `EngineCtx::configured()` passes) and suspends in
        //    `core::gate` on recorded 403/401 wire fixtures.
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
            "/brave-shared",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get("X-Subscription-Token")
                        .and_then(|v| v.to_str().ok()),
                    Some("shared_brv_tok")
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
            "/gcse-shared",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers.get("X-Goog-Api-Key").and_then(|v| v.to_str().ok()),
                    Some("shared_gkey")
                );
                (
                    StatusCode::FORBIDDEN,
                    include_str!("../../../tests/fixtures/google-cse-images/forbidden.json"),
                )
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

        // Verify shared-only credentials execute real Engine::search over HTTP without pre-send refusal.
        let shared_ctx = EngineCtx::new(BTreeMap::from([
            ("brave".into(), "shared_brv_tok".into()),
            ("google cse".into(), "shared_gkey".into()),
            ("google cse cx".into(), "shared_cx".into()),
        ]))
        .unwrap();
        let q = Query {
            q: "saturn".into(),
            categories: vec![Category::Images],
            language: "en".into(),
            time_range: None,
            pageno: 1,
        };
        assert_eq!(
            BraveImages::with_endpoint(format!("http://{addr}/brave-shared"))
                .search(&q, &shared_ctx)
                .await,
            Err(EngineError::Http(422))
        );
        assert_eq!(
            GoogleCseImages::with_endpoint(format!("http://{addr}/gcse-shared"))
                .search(&q, &shared_ctx)
                .await,
            Err(EngineError::Refused { retry_after: None })
        );
        server.abort();
    }
}

#[cfg(test)]
mod brave_error_classification_tests {
    use super::*;

    fn err(json: &str) -> EngineError {
        BraveImages::classify_or_defer(json.as_bytes()).unwrap_err()
    }

    fn refused(json: &str) -> bool {
        matches!(err(json), EngineError::Refused { retry_after: None })
    }

    #[test]
    fn a_refusal_status_or_code_suspends_whatever_the_other_field_says() {
        for status in [401, 402, 403, 429] {
            assert!(refused(&format!(
                r#"{{"error":{{"code":"OTHER","status":{status}}}}}"#
            )));
        }
        for code in [
            "token_invalid",
            "Unauthorized",
            "PLAN_LIMIT_REACHED",
            " forbidden ",
        ] {
            assert!(
                refused(&format!(r#"{{"error":{{"code":"{code}"}}}}"#)),
                "{code}"
            );
        }
        // Substring rules cover provider codes that are not listed by name.
        assert!(refused(r#"{"error":{"code":"daily_rate_limit_hit"}}"#));
        assert!(refused(
            r#"{"error":{"code":"MONTHLY_QUOTA_SPENT","status":500}}"#
        ));
    }

    #[test]
    fn other_errors_are_parse_errors_that_carry_the_code_and_a_trimmed_detail() {
        match err(r#"{"error":{"code":"BAD_QUERY","detail":"  q is too long  ","status":422}}"#) {
            EngineError::Parse(m) => {
                assert_eq!(m, "brave.images API error (BAD_QUERY): q is too long")
            }
            other => panic!("{other:?}"),
        }
        // A blank code reads as "unknown" and a blank detail is dropped.
        match err(r#"{"error":{"code":"  ","detail":"   ","status":500}}"#) {
            EngineError::Parse(m) => assert_eq!(m, "brave.images API error (unknown)"),
            other => panic!("{other:?}"),
        }
        match err(r#"{"error":{"status":500}}"#) {
            EngineError::Parse(m) => assert_eq!(m, "brave.images API error (unknown)"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_body_that_is_not_json_or_has_no_error_is_a_parse_error_not_a_suspension() {
        assert!(matches!(err("not json"), EngineError::Parse(_)));
        match err(r#"{"results":[]}"#) {
            EngineError::Parse(m) => assert!(m.contains("deferred"), "{m}"),
            other => panic!("{other:?}"),
        }
    }
}
