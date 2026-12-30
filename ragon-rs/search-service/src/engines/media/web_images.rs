//! Web search image tabs: DuckDuckGo Images and Startpage Images.
//!
//! Both endpoints returned interactive anti-bot challenges on the single clean-room
//! capture (`duckduckgo.com/i.js` HTTP 202 JSON challenge; `startpage.com/sp/search`
//! HTTP 200 Anubis HTML challenge). Per Q61 and I4, no challenge solving or post-refusal
//! retry is performed: these adapters classify recorded challenges as [`EngineError::Refused`]
//! so `core::gate` suspends the engine, and explicitly defer positive result parsing until
//! an authorized clean-node HTTP 200 recording is captured (Dec 16 measurement, I4).
//! Until recorded HTTP 200 parsers land, `engines()` omits both adapters from the live
//! default registry so zero live traffic is sent only to discard 200 responses.
#![cfg_attr(not(test), allow(dead_code))]

use super::{check_not_challenged, language_code, send_checked};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use std::borrow::Cow;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    Vec::new()
}

pub struct DuckDuckGoImages {
    endpoint: Cow<'static, str>,
}
pub struct StartpageImages {
    endpoint: Cow<'static, str>,
}

#[async_trait]
impl Engine for DuckDuckGoImages {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "duckduckgo images"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::Images]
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

impl DuckDuckGoImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://duckduckgo.com/i.js"),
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
        let offset = (page - 1) * 100;
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .query(&[("o", "json"), ("p", "-1"), ("q", term)])
            .query(&[("s", offset)]);
        let time_filter = match q.time_range.as_deref() {
            Some("day") => Some("time:Day"),
            Some("week") => Some("time:Week"),
            Some("month") => Some("time:Month"),
            Some("year") => Some("time:Year"),
            _ => None,
        };
        if let Some(f) = time_filter {
            req = req.query(&[("f", f)]);
        }
        Some(req)
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        check_not_challenged(bytes)?;
        Err(EngineError::Parse(
            "duckduckgo images: positive parser deferred pending recorded HTTP 200 fixture".into(),
        ))
    }
}

#[async_trait]
impl Engine for StartpageImages {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "startpage images"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::Images]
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

impl StartpageImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://www.startpage.com/sp/search"),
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
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .query(&[("cat", "images"), ("query", term)])
            .query(&[("page", page)]);
        if let Some(lang) = language_code(&q.language) {
            req = req.query(&[("language", lang)]);
        }
        let date_filter = match q.time_range.as_deref() {
            Some("day") => Some("d"),
            Some("week") => Some("w"),
            Some("month") => Some("m"),
            Some("year") => Some("y"),
            _ => None,
        };
        if let Some(d) = date_filter {
            req = req.query(&[("with_date", d)]);
        }
        Some(req)
    }

    fn classify_or_defer(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        check_not_challenged(bytes)?;
        Err(EngineError::Parse(
            "startpage images: positive parser deferred pending recorded HTTP 200 fixture".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const DDG_CHALLENGE: &[u8] =
        include_bytes!("../../../tests/fixtures/duckduckgo-images/challenge.json");
    const SP_CHALLENGE: &[u8] =
        include_bytes!("../../../tests/fixtures/startpage-images/challenge.html");

    fn query(q: &str, pageno: u32) -> Query {
        Query {
            q: q.to_string(),
            categories: vec![Category::Images],
            language: "de-DE".to_string(),
            time_range: Some("day".into()),
            pageno,
        }
    }

    #[test]
    fn ddg_images_refuses_recorded_202_json_challenge_and_defers_unrecorded_positive_parse() {
        assert!(
            engines().is_empty(),
            "deferred web image engines must not be registered live"
        );
        assert_eq!(
            DuckDuckGoImages::classify_or_defer(DDG_CHALLENGE),
            Err(EngineError::Refused { retry_after: None })
        );
        match DuckDuckGoImages::classify_or_defer(br#"{"results":[]}"#) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }

        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = DuckDuckGoImages::new()
            .request(&query("saturn", 2), &ctx)
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("s=100"));
        assert!(qs.contains("time%3ADay"));
    }

    #[test]
    fn startpage_images_refuses_recorded_anubis_challenge_and_defers_unrecorded_positive_parse() {
        assert_eq!(
            StartpageImages::classify_or_defer(SP_CHALLENGE),
            Err(EngineError::Refused { retry_after: None })
        );
        match StartpageImages::classify_or_defer(b"<html><body>results</body></html>") {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("deferred"), "got: {msg}"),
            other => panic!("expected deferred Parse diagnostic, got {other:?}"),
        }

        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = StartpageImages::new()
            .request(&query("saturn", 3), &ctx)
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("cat=images"));
        assert!(qs.contains("language=de"));
        assert!(qs.contains("with_date=d"));
        assert!(qs.contains("page=3"));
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

    #[test]
    fn ddg_images_request_offsets_by_hundred_and_maps_time_filter() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let e = DuckDuckGoImages::new();
        let p = pairs(e.request(&query(" saturn ", 3), &ctx).unwrap());
        assert!(has(&p, "q", "saturn") && has(&p, "s", "200") && has(&p, "f", "time:Day"));
        let mut q = query("saturn", 1);
        q.time_range = Some("month".into());
        assert!(has(&pairs(e.request(&q, &ctx).unwrap()), "f", "time:Month"));
        q.time_range = None;
        let p = pairs(e.request(&q, &ctx).unwrap());
        assert!(lacks(&p, "f") && has(&p, "s", "0"));
        assert!(e.request(&query("saturn", 11), &ctx).is_none());
        assert!(e.request(&query("  ", 1), &ctx).is_none());
    }

    #[test]
    fn startpage_images_request_uses_language_prefix_page_and_date_filter() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let e = StartpageImages::new();
        let p = pairs(e.request(&query("saturn", 4), &ctx).unwrap());
        assert!(has(&p, "cat", "images") && has(&p, "page", "4"));
        assert!(
            has(&p, "language", "de") && has(&p, "with_date", "d"),
            "{p:?}"
        );
        let mut q = query("saturn", 1);
        q.language = "all".into();
        q.time_range = Some("year".into());
        let p = pairs(e.request(&q, &ctx).unwrap());
        assert!(lacks(&p, "language") && has(&p, "with_date", "y"));
        assert!(e.request(&query("saturn", 11), &ctx).is_none());
        assert!(e.request(&query("", 1), &ctx).is_none());
    }
}

#[allow(unexpected_cfgs)]
#[cfg(all(test, engine_media))]
mod integrated_refusal_replay_tests {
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

    #[tokio::test]
    async fn recorded_ddg_and_startpage_challenges_suspend_real_adapters_in_core_gate() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let ddg_calls = Arc::new(AtomicUsize::new(0));
        let sp_calls = Arc::new(AtomicUsize::new(0));
        let ddg_obs = ddg_calls.clone();
        let sp_obs = sp_calls.clone();

        let app = router(
            vec![
                Box::new(DuckDuckGoImages::with_endpoint(format!(
                    "http://{addr}/ddg"
                ))),
                Box::new(StartpageImages::with_endpoint(format!("http://{addr}/sp"))),
            ],
            EngineCtx::new(BTreeMap::new()).unwrap(),
        )
        .unwrap()
        .route(
            "/ddg",
            get(move || async move {
                ddg_obs.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::ACCEPTED,
                    include_str!("../../../tests/fixtures/duckduckgo-images/challenge.json"),
                )
            }),
        )
        .route(
            "/sp",
            get(move || async move {
                sp_obs.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    Html(include_str!(
                        "../../../tests/fixtures/startpage-images/challenge.html"
                    )),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        for term in ["saturn", "neptune"] {
            let reply: Value = client
                .get(format!("http://{addr}/search"))
                .query(&[
                    ("q", term),
                    ("categories", "images"),
                    ("engines", "duckduckgo images,startpage images"),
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
                    ["duckduckgo images", "Suspended: access denied"],
                    ["startpage images", "Suspended: access denied"]
                ])
            );
            assert_eq!(ddg_calls.load(Ordering::SeqCst), 1);
            assert_eq!(sp_calls.load(Ordering::SeqCst), 1);
        }
        server.abort();
    }
}
