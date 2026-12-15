//! Keyed official image search APIs: Brave Images, Google CSE Images, and Unsplash.
//!
//! Live credentialed HTTP 200 verification is deferred to the owner's 12-16 credential batch (I9);
//! recorded wire evidence today covers unauthenticated provider error payloads and key-gate refusal.

use super::{clean_html_text, decode_json, http_url, language_code, normalize_date, send_checked};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(BraveImages),
        Box::new(GoogleCseImages),
        Box::new(UnsplashImages),
    ]
}

pub struct BraveImages;
pub struct GoogleCseImages;
pub struct UnsplashImages;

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
        let Some(req) = Self::request(q, ctx)? else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl BraveImages {
    fn request(q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let key = ctx
            .key("brave.images")
            .ok_or(EngineError::Refused { retry_after: None })?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 1 {
            return Ok(None);
        }
        let mut req = ctx
            .get("https://api.search.brave.com/res/v1/images/search")
            .header("X-Subscription-Token", key)
            .query(&[("q", term), ("count", "20"), ("safesearch", "off")]);
        if let Some(lang) = language_code(&q.language) {
            req = req.query(&[("search_lang", lang)]);
        }
        Ok(Some(req))
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: BraveImagesResponse = decode_json(bytes, "brave.images")?;
        if let Some(err) = payload.error.as_ref() {
            return Err(classify_brave_error(err, "brave.images"));
        }
        let mut out = Vec::with_capacity(payload.results.len());
        for row in payload.results {
            let Some(img_src) = row
                .properties
                .as_ref()
                .and_then(|p| p.url.as_deref())
                .and_then(http_url)
            else {
                continue;
            };
            let url = row
                .url
                .as_deref()
                .and_then(http_url)
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = row
                .thumbnail
                .as_ref()
                .and_then(|t| t.src.as_deref())
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));
            let title = clean_html_text(row.title.as_deref().unwrap_or(""), 200);
            if title.is_empty() {
                continue;
            }
            let content = clean_html_text(row.source.as_deref().unwrap_or(""), 200);
            let mut item = RawResult::new(url, title, content, "brave.images", Category::Images);
            item.img_src = Some(img_src);
            item.thumbnail = thumbnail;
            item.published = row.page_fetched.as_deref().and_then(normalize_date);
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct BraveImagesResponse {
    #[serde(default)]
    results: Vec<BraveImageItem>,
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

#[derive(Deserialize)]
struct BraveImageItem {
    title: Option<String>,
    url: Option<String>,
    source: Option<String>,
    page_fetched: Option<String>,
    thumbnail: Option<BraveThumb>,
    properties: Option<BraveImageProps>,
}

#[derive(Deserialize)]
struct BraveThumb {
    src: Option<String>,
}

#[derive(Deserialize)]
struct BraveImageProps {
    url: Option<String>,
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
        let Some(req) = Self::request(q, ctx)? else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl GoogleCseImages {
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

    fn request(q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let (api_key, cx) = Self::credentials(ctx)?;
        let term = q.q.trim();
        let page = q.pageno.max(1);
        // Google Custom Search caps `start` + `num` at 100 (start <= 91 for num=10).
        if term.is_empty() || page > 10 {
            return Ok(None);
        }
        let start = (page - 1) * 10 + 1;
        let mut req = ctx
            .get("https://customsearch.googleapis.com/customsearch/v1")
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

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: GoogleCseResponse = decode_json(bytes, "google cse images")?;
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
        let mut out = Vec::with_capacity(payload.items.len());
        for row in payload.items {
            let Some(img_src) = row.link.as_deref().and_then(http_url) else {
                continue;
            };
            let url = row
                .image
                .as_ref()
                .and_then(|i| i.context_link.as_deref())
                .and_then(http_url)
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = row
                .image
                .as_ref()
                .and_then(|i| i.thumbnail_link.as_deref())
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));
            let title = clean_html_text(row.title.as_deref().unwrap_or(""), 200);
            if title.is_empty() {
                continue;
            }
            let mut content = clean_html_text(row.snippet.as_deref().unwrap_or(""), 400);
            if content.is_empty() {
                content = clean_html_text(row.display_link.as_deref().unwrap_or(""), 120);
            }
            let mut item = RawResult::new(
                url,
                title,
                content,
                "google cse images",
                Category::Images,
            );
            item.img_src = Some(img_src);
            item.thumbnail = thumbnail;
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct GoogleCseResponse {
    #[serde(default)]
    items: Vec<GoogleCseItem>,
    error: Option<GoogleApiError>,
}

#[derive(Deserialize)]
struct GoogleApiError {
    code: Option<u16>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct GoogleCseItem {
    title: Option<String>,
    link: Option<String>,
    snippet: Option<String>,
    #[serde(rename = "displayLink")]
    display_link: Option<String>,
    image: Option<GoogleCseImageMeta>,
}

#[derive(Deserialize)]
struct GoogleCseImageMeta {
    #[serde(rename = "contextLink")]
    context_link: Option<String>,
    #[serde(rename = "thumbnailLink")]
    thumbnail_link: Option<String>,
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
        let Some(req) = Self::request(q, ctx)? else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl UnsplashImages {
    fn request(q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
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
            ctx.get("https://api.unsplash.com/search/photos")
                .header(reqwest::header::AUTHORIZATION, auth)
                .header("Accept-Version", "v1")
                .query(&[("query", term), ("per_page", "20")])
                .query(&[("page", page)]),
        ))
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: UnsplashResponse = decode_json(bytes, "unsplash")?;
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
        let Some(results) = payload.results else {
            return Err(EngineError::Parse("missing unsplash results array".into()));
        };
        let mut out = Vec::with_capacity(results.len());
        for row in results {
            let Some(urls) = row.urls else {
                continue;
            };
            let Some(img_src) = urls
                .regular
                .as_deref()
                .or(urls.full.as_deref())
                .or(urls.small.as_deref())
                .and_then(http_url)
            else {
                continue;
            };
            let url = row
                .links
                .as_ref()
                .and_then(|l| l.html.as_deref())
                .and_then(http_url)
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = urls
                .thumb
                .as_deref()
                .or(urls.small.as_deref())
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));
            let alt = clean_html_text(row.alt_description.as_deref().unwrap_or(""), 200);
            let desc = clean_html_text(row.description.as_deref().unwrap_or(""), 400);
            let title = if !alt.is_empty() {
                alt
            } else if !desc.is_empty() {
                desc.chars().take(120).collect()
            } else {
                "Unsplash photo".to_string()
            };
            let mut item = RawResult::new(url, title, desc, "unsplash", Category::Images);
            item.img_src = Some(img_src);
            item.thumbnail = thumbnail;
            item.author = row
                .user
                .and_then(|u| u.name)
                .map(|n| clean_html_text(&n, 120))
                .filter(|n| !n.is_empty());
            item.published = row.created_at.as_deref().and_then(normalize_date);
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct UnsplashResponse {
    results: Option<Vec<UnsplashPhoto>>,
    errors: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct UnsplashPhoto {
    created_at: Option<String>,
    description: Option<String>,
    alt_description: Option<String>,
    urls: Option<UnsplashUrls>,
    links: Option<UnsplashLinks>,
    user: Option<UnsplashUser>,
}

#[derive(Deserialize)]
struct UnsplashUrls {
    full: Option<String>,
    regular: Option<String>,
    small: Option<String>,
    thumb: Option<String>,
}

#[derive(Deserialize)]
struct UnsplashLinks {
    html: Option<String>,
}

#[derive(Deserialize)]
struct UnsplashUser {
    name: Option<String>,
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

    // Documented REST API schema shapes only; live credentialed HTTP 200 verification is
    // explicitly deferred to the owner's 12-16 credential batch (I9).
    const BRAVE_DOC_SPEC_DEFERRED_LIVE: &[u8] = br#"{"type":"images","query":{"original":"saturn"},"results":[{"type":"image_result","title":"Saturn Ring System Overview","url":"https://science.nasa.gov/saturn/rings/","source":"science.nasa.gov","page_fetched":"2026-11-20T10:15:00Z","thumbnail":{"src":"https://imgs.search.brave.com/thumb/saturn-rings.jpg"},"properties":{"url":"https://science.nasa.gov/wp-content/uploads/saturn-rings.jpg"}},{"type":"image_result","title":"Cassini Equinox Mosaic","url":"https://photojournal.jpl.nasa.gov/catalog/PIA11667","source":"photojournal.jpl.nasa.gov","thumbnail":{"src":"https://imgs.search.brave.com/thumb/pia11667.jpg"},"properties":{"url":"https://photojournal.jpl.nasa.gov/jpeg/PIA11667.jpg"}}]}"#;
    const GCSE_DOC_SPEC_DEFERRED_LIVE: &[u8] = br#"{"kind":"customsearch#search","items":[{"kind":"customsearch#result","title":"Saturn - NASA Science","link":"https://science.nasa.gov/wp-content/uploads/2023/09/saturn-globe.jpg","displayLink":"science.nasa.gov","snippet":"Cassini natural-color view of Saturn and its main ring system.","mime":"image/jpeg","image":{"contextLink":"https://science.nasa.gov/saturn/","height":1080,"width":1920,"thumbnailLink":"https://encrypted-tbn0.gstatic.com/images?q=tbn:ANd9GcSaturn01"}}]}"#;
    const UNSPLASH_DOC_SPEC_DEFERRED_LIVE: &[u8] = br#"{"total":1,"total_pages":1,"results":[{"id":"planet-saturn-01","created_at":"2025-08-14T21:30:00Z","description":"Telescope capture of Saturn and its rings against dark sky","alt_description":"planet Saturn with visible rings","urls":{"regular":"https://images.unsplash.com/photo-1614732414444-096e5f1122d5?w=1080","small":"https://images.unsplash.com/photo-1614732414444-096e5f1122d5?w=400","thumb":"https://images.unsplash.com/photo-1614732414444-096e5f1122d5?w=200"},"links":{"html":"https://unsplash.com/photos/planet-saturn-01"},"user":{"name":"Observatory Archive"}}]}"#;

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
    fn brave_images_requires_exact_engine_id_key_and_parses_doc_spec_deferred_live() {
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(BraveImages.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        let shared_only = EngineCtx::new(BTreeMap::from([("brave".into(), "tok".into())])).unwrap();
        assert_eq!(
            block_on_ready(BraveImages.search(&query("saturn", 1), &shared_only)),
            Err(EngineError::Refused { retry_after: None })
        );
        match BraveImages::parse(BRAVE_ERR) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("VALIDATION"), "got: {msg}"),
            other => panic!("expected validation Parse error preserving code, got {other:?}"),
        }
        assert_eq!(
            BraveImages::parse(br#"{"error":{"code":"RATE_LIMITED","status":429}}"#),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = BraveImages::parse(BRAVE_DOC_SPEC_DEFERRED_LIVE).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].engine, "brave.images");
        assert_eq!(hits[0].url, "https://science.nasa.gov/saturn/rings/");
        assert_eq!(
            hits[0].img_src.as_deref(),
            Some("https://science.nasa.gov/wp-content/uploads/saturn-rings.jpg")
        );
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2026-11-20T10:15:00Z")
        );

        let mut keys = BTreeMap::new();
        keys.insert("brave.images".into(), "brave_images_token".into());
        let ctx = EngineCtx::new(keys).unwrap();
        let req = BraveImages::request(&query("saturn", 1), &ctx)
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
    fn google_cse_images_requires_exact_engine_id_key_and_sends_header_auth() {
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(GoogleCseImages.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        let shared_only = EngineCtx::new(BTreeMap::from([(
            "google cse".into(),
            "AIzaTestKey:cx_engine_01".into(),
        )]))
        .unwrap();
        assert_eq!(
            block_on_ready(GoogleCseImages.search(&query("saturn", 1), &shared_only)),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            GoogleCseImages::parse(GCSE_ERR),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = GoogleCseImages::parse(GCSE_DOC_SPEC_DEFERRED_LIVE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "google cse images");
        assert_eq!(hits[0].url, "https://science.nasa.gov/saturn/");
        assert_eq!(
            hits[0].img_src.as_deref(),
            Some("https://science.nasa.gov/wp-content/uploads/2023/09/saturn-globe.jpg")
        );
        assert!(hits[0].thumbnail.is_some());

        let mut keys = BTreeMap::new();
        keys.insert("google cse images".into(), "AIzaTestKey".into());
        keys.insert("google cse images cx".into(), "cx_engine_01".into());
        let ctx = EngineCtx::new(keys).unwrap();
        let req = GoogleCseImages::request(&query("saturn", 2), &ctx)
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
        assert!(
            GoogleCseImages::request(&query("saturn", 11), &ctx)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unsplash_parses_photos_and_sends_client_id_header() {
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(UnsplashImages.search(&query("saturn", 1), &empty_ctx)),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            UnsplashImages::parse(UNSPLASH_ERR),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = UnsplashImages::parse(UNSPLASH_DOC_SPEC_DEFERRED_LIVE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "unsplash");
        assert_eq!(hits[0].url, "https://unsplash.com/photos/planet-saturn-01");
        assert_eq!(hits[0].author.as_deref(), Some("Observatory Archive"));
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2025-08-14T21:30:00Z")
        );

        let mut keys = BTreeMap::new();
        keys.insert("unsplash".into(), "access_key_123".into());
        let ctx = EngineCtx::new(keys).unwrap();
        let req = UnsplashImages::request(&query("saturn", 1), &ctx)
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
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, net::Ipv4Addr};

    #[tokio::test]
    async fn keyed_image_engines_match_core_gate_key_resolution() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        // Shared-only keys ("brave", "google cse") without engine-id keys must be refused
        // identically by core::gate::Slot::run ("API key required").
        let shared_only_ctx = EngineCtx::new(BTreeMap::from([
            ("brave".into(), "shared_tok".into()),
            ("google cse".into(), "shared_key:cx1".into()),
        ]))
        .unwrap();
        let app = router(engines(), shared_only_ctx).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let reply: Value = client
            .get(format!("http://{addr}/search"))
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
            reply["unresponsive_engines"],
            json!([
                ["brave.images", "API key required"],
                ["google cse images", "API key required"],
                ["unsplash", "API key required"]
            ])
        );
        server.abort();
    }
}
