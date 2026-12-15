//! JSON news search adapters: Brave News, DuckDuckGo News, and Reuters.

use super::{
    clean_html_text, decode_json, http_url, language_code, normalize_date, send_checked,
    unix_to_iso8601,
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
            .or_else(|| ctx.key("brave"))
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
        Self::parse(&send_checked(ctx, req).await?)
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

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: DdgNewsResponse = decode_json(bytes, "duckduckgo news")?;
        let mut out = Vec::with_capacity(payload.results.len());
        for row in payload.results {
            let Some(url) = row.url.as_deref().and_then(http_url) else {
                continue;
            };
            let title = clean_html_text(row.title.as_deref().unwrap_or(""), 240);
            if title.is_empty() {
                continue;
            }
            let content = clean_html_text(row.excerpt.as_deref().unwrap_or(""), 400);
            let mut item =
                RawResult::new(url, title, content, "duckduckgo news", Category::News);
            item.published = row.date.and_then(unix_to_iso8601);
            item.thumbnail = row.image.as_deref().and_then(http_url);
            item.author = row
                .source
                .as_deref()
                .map(|s| clean_html_text(s, 120))
                .filter(|s| !s.is_empty());
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct DdgNewsResponse {
    #[serde(default)]
    results: Vec<DdgNewsItem>,
}

#[derive(Deserialize)]
struct DdgNewsItem {
    date: Option<i64>,
    excerpt: Option<String>,
    image: Option<String>,
    source: Option<String>,
    title: Option<String>,
    url: Option<String>,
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
        Self::parse(&send_checked(ctx, req).await?)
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

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: ReutersResponse = decode_json(bytes, "reuters")?;
        let Some(result) = payload.result else {
            if matches!(payload.status_code, Some(401 | 402 | 403 | 429)) {
                return Err(EngineError::Refused { retry_after: None });
            }
            let detail = match payload.status_code {
                Some(code) => format!("missing reuters result object (status {code})"),
                None => "missing reuters result object".to_string(),
            };
            return Err(EngineError::Parse(detail));
        };
        let mut out = Vec::with_capacity(result.articles.len());
        for row in result.articles {
            let Some(raw_url) = row.canonical_url.as_deref() else {
                continue;
            };
            let resolved = if raw_url.starts_with('/') {
                format!("https://www.reuters.com{raw_url}")
            } else {
                raw_url.to_string()
            };
            let Some(url) = http_url(&resolved) else {
                continue;
            };
            let title = clean_html_text(row.title.as_deref().unwrap_or(""), 240);
            if title.is_empty() {
                continue;
            }
            let content = clean_html_text(row.description.as_deref().unwrap_or(""), 400);
            let mut item = RawResult::new(url, title, content, "reuters", Category::News);
            item.published = row
                .published_time
                .as_deref()
                .or(row.display_time.as_deref())
                .and_then(normalize_date);
            item.thumbnail = row
                .thumbnail
                .and_then(|t| t.url)
                .and_then(|u| http_url(&u));
            item.author = row
                .authors
                .into_iter()
                .find_map(|a| a.name)
                .map(|n| clean_html_text(&n, 120))
                .filter(|n| !n.is_empty());
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct ReutersResponse {
    #[serde(rename = "statusCode")]
    status_code: Option<u16>,
    result: Option<ReutersResult>,
}

#[derive(Deserialize)]
struct ReutersResult {
    #[serde(default)]
    articles: Vec<ReutersArticle>,
}

#[derive(Deserialize)]
struct ReutersArticle {
    canonical_url: Option<String>,
    title: Option<String>,
    description: Option<String>,
    published_time: Option<String>,
    display_time: Option<String>,
    #[serde(default)]
    authors: Vec<ReutersAuthor>,
    thumbnail: Option<ReutersThumb>,
}

#[derive(Deserialize)]
struct ReutersAuthor {
    name: Option<String>,
}

#[derive(Deserialize)]
struct ReutersThumb {
    url: Option<String>,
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

    // Official/public API schema samples (live wire captures pending owner 12-16 credentials and Dec 16 clean-node check, I4/I9).
    const BRAVE_NEWS_SCHEMA_SAMPLE: &[u8] = br#"{"type":"news","results":[{"type":"news_result","title":"Deep Space Observatory Maps Outer Ring Halo","url":"https://esa.int/Science_Exploration/Space_Science/Outer_Ring_Halo","description":"Infrared observations reveal fine dust transport across outer planetary rings.","age":"2 hours ago","page_age":"2026-12-15T12:30:00Z","meta_url":{"hostname":"esa.int"},"thumbnail":{"src":"https://imgs.search.brave.com/thumb/esa-ring-halo.jpg"}}]}"#;
    const DDG_NEWS_SCHEMA_SAMPLE: &[u8] = br#"{"query":"astronomy","results":[{"date":1765800000,"excerpt":"Radio interferometer array completes wide-field survey of distant pulsars.","image":"https://tse2.mm.bing.net/th?id=ON.PulsarSurvey","source":"European Southern Observatory","title":"Wide-Field Radio Survey Catalogues New Millisecond Pulsars","url":"https://www.eso.org/public/news/eso2619/"}]}"#;
    const REUTERS_SCHEMA_SAMPLE: &[u8] = br#"{"statusCode":200,"message":"OK","result":{"articles":[{"id":"RWSPACE20261215","canonical_url":"/science/orbital-telescope-captures-exoplanet-spectrum-2026-12-15/","title":"Orbital telescope captures high-resolution exoplanet spectrum","description":"Spectroscopic measurements detect water vapor and carbon dioxide bands in a temperate sub-Neptune atmosphere.","published_time":"2026-12-15T11:45:00Z","kicker":{"name":"Science"},"authors":[{"name":"Reuters Science Desk"}],"thumbnail":{"url":"https://cloudfront-us-east-2.images.arcpublishing.com/reuters/EXOPLANET.jpg"}}]}}"#;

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
    fn brave_news_parses_results_and_uses_shared_brave_key_and_freshness() {
        let empty_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert_eq!(
            block_on_ready(BraveNews.search(&query("astronomy", 1), &empty_ctx)),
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

        let hits = BraveNews::parse(BRAVE_NEWS_SCHEMA_SAMPLE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "brave.news");
        assert_eq!(hits[0].category, Category::News);
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2026-12-15T12:30:00Z")
        );
        assert_eq!(hits[0].author.as_deref(), Some("esa.int"));

        let mut keys = BTreeMap::new();
        keys.insert("brave".into(), "shared_token".into());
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
    fn ddg_news_refuses_recorded_text_block_and_converts_unix_timestamps() {
        assert_eq!(
            DuckDuckGoNews::parse(DDG_NEWS_REFUSED),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = DuckDuckGoNews::parse(DDG_NEWS_SCHEMA_SAMPLE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "duckduckgo news");
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2025-12-15T12:00:00Z")
        );
        assert_eq!(
            hits[0].author.as_deref(),
            Some("European Southern Observatory")
        );
    }

    #[test]
    fn reuters_refuses_recorded_datadome_challenge_and_resolves_canonical_paths() {
        assert_eq!(
            ReutersNews::parse(REUTERS_CHALLENGE),
            Err(EngineError::Refused { retry_after: None })
        );

        assert_eq!(
            ReutersNews::parse(br#"{"statusCode":429,"message":"Too Many Requests"}"#),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = ReutersNews::parse(REUTERS_SCHEMA_SAMPLE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "reuters");
        assert_eq!(
            hits[0].url,
            "https://www.reuters.com/science/orbital-telescope-captures-exoplanet-spectrum-2026-12-15/"
        );
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2026-12-15T11:45:00Z")
        );
        assert_eq!(hits[0].author.as_deref(), Some("Reuters Science Desk"));
    }
}
