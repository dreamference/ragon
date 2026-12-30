//! Keyless public image search adapters: Wikimedia Commons, Openverse, and Bing Images.

use super::{
    clean_html_text, decode_json, decode_utf8, http_url, normalize_date, send_checked,
    unescape_entities,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;
use std::{borrow::Cow, collections::BTreeMap, time::Duration};

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(WikimediaCommonsImages::new()),
        Box::new(OpenverseImages::new()),
        Box::new(BingImages::new()),
    ]
}

pub struct WikimediaCommonsImages {
    endpoint: Cow<'static, str>,
}
pub struct OpenverseImages {
    endpoint: Cow<'static, str>,
}
pub struct BingImages {
    endpoint: Cow<'static, str>,
}

#[async_trait]
impl Engine for WikimediaCommonsImages {
    fn id(&self) -> &'static str {
        "wikicommons.images"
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
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl WikimediaCommonsImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://commons.wikimedia.org/w/api.php"),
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
        if term.is_empty() || page > 50 {
            return None;
        }
        let offset = (page - 1) * 20;
        Some(
            ctx.get(self.endpoint.as_ref())
                .query(&[
                    ("action", "query"),
                    ("format", "json"),
                    ("generator", "search"),
                    ("gsrnamespace", "6"),
                    ("gsrlimit", "20"),
                    ("prop", "imageinfo"),
                    ("iiprop", "url|extmetadata"),
                    ("iiurlwidth", "320"),
                    ("gsrsearch", term),
                ])
                .query(&[("gsroffset", offset)]),
        )
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: CommonsResponse = decode_json(bytes, "wikicommons.images")?;
        if payload.error.is_some() || !payload.errors.is_empty() {
            let mut first_parse_err = None;
            for err in payload.error.iter().chain(payload.errors.iter()) {
                match classify_mediawiki_error(err) {
                    refused @ EngineError::Refused { .. } => return Err(refused),
                    other => {
                        if first_parse_err.is_none() {
                            first_parse_err = Some(other);
                        }
                    }
                }
            }
            return Err(first_parse_err
                .unwrap_or_else(|| EngineError::Parse("wikicommons API error (unknown)".into())));
        }
        let Some(query) = payload.query else {
            return Ok(Vec::new());
        };
        let mut pages: Vec<CommonsPage> = query.pages.into_values().collect();
        pages.sort_by_key(|p| p.index.unwrap_or(i64::MAX));

        let mut out = Vec::with_capacity(pages.len());
        for page in pages {
            let Some(info) = page.imageinfo.into_iter().next() else {
                continue;
            };
            let Some(img_src) = info.url.as_deref().and_then(http_url) else {
                continue;
            };
            let url = info
                .descriptionurl
                .as_deref()
                .and_then(http_url)
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = info
                .thumburl
                .as_deref()
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));

            let meta = info.extmetadata.unwrap_or_default();
            let raw_title = meta
                .object_name
                .as_ref()
                .map(|v| v.value.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.title.strip_prefix("File:").unwrap_or(&page.title));
            let title = clean_html_text(raw_title, 200);
            if title.is_empty() {
                continue;
            }

            let desc = meta
                .image_description
                .as_ref()
                .map(|v| clean_html_text(&v.value, 400))
                .unwrap_or_default();
            let license = meta
                .license_short_name
                .as_ref()
                .map(|v| clean_html_text(&v.value, 80))
                .unwrap_or_default();
            let content = match (desc.is_empty(), license.is_empty()) {
                (false, false) => format!("{desc} ({license})"),
                (false, true) => desc,
                (true, false) => license,
                (true, true) => String::new(),
            };

            let author = meta
                .artist
                .as_ref()
                .map(|v| clean_html_text(&v.value, 120))
                .filter(|s| !s.is_empty());
            let published = meta
                .date_time_original
                .as_ref()
                .or(meta.date_time.as_ref())
                .and_then(|v| normalize_date(&clean_html_text(&v.value, 40)));

            let mut item = RawResult::new(url, title, content, "wikicommons.images", Category::Images);
            item.img_src = Some(img_src);
            item.thumbnail = thumbnail;
            item.author = author;
            item.published = published;
            out.push(item);
        }
        Ok(out)
    }
}

fn classify_mediawiki_error(err: &CommonsApiError) -> EngineError {
    let code = err
        .code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let code_lower = code.to_ascii_lowercase();
    let detail = err
        .info
        .as_deref()
        .or(err.text.as_deref())
        .map(str::trim)
        .unwrap_or("");
    let detail_lower = detail.to_ascii_lowercase();
    let lag_val = err.lag.or_else(|| err.data.as_ref().and_then(|d| d.lag));
    let retry_after = lag_val
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| Duration::from_secs((v.ceil() as u64).max(5)))
        .or_else(|| (code_lower == "maxlag").then(|| Duration::from_secs(5)));

    let is_refused = matches!(
        code_lower.as_str(),
        "maxlag"
            | "ratelimited"
            | "readonly"
            | "readapidenied"
            | "permissiondenied"
            | "writeapidenied"
            | "blocked"
            | "autoblocked"
            | "systemblocked"
            | "torunblocked"
            | "torblocked"
            | "disabled"
            | "searchdisabled"
            | "srsearch-disabled"
            | "gsrsearch-disabled"
            | "cirrussearch-too-busy-error"
            | "cirrussearch-regex-too-busy-error"
            | "cirrussearch-backend-error"
            | "cirrussearch-nowhere-to-search"
            | "concurrency-limit"
            | "internal_api_error_dbconnectionerror"
            | "internal_api_error_dbreadonlyerror"
    ) || code_lower.starts_with("globalblocking-")
        || code_lower.starts_with("poolcounter-")
        || code_lower.starts_with("pool-")
        || code_lower.starts_with("abusefilter-")
        || code_lower.contains("too-busy")
        || code_lower.contains("ratelimit")
        || code_lower.contains("throttle")
        || code_lower.contains("overload")
        || code_lower.contains("queue-full")
        || code_lower.contains("queuefull")
        || detail_lower.contains("try again later")
        || detail_lower.contains("too busy")
        || detail_lower.contains("action throttled")
        || detail_lower.contains("pool queue is full");

    if is_refused {
        EngineError::Refused { retry_after }
    } else if detail.is_empty() {
        EngineError::Parse(format!("wikicommons API error ({code})"))
    } else {
        EngineError::Parse(format!("wikicommons API error ({code}): {detail}"))
    }
}

#[derive(Deserialize)]
struct CommonsResponse {
    query: Option<CommonsQuery>,
    error: Option<CommonsApiError>,
    #[serde(default)]
    errors: Vec<CommonsApiError>,
}

#[derive(Deserialize)]
struct CommonsApiError {
    code: Option<String>,
    info: Option<String>,
    text: Option<String>,
    lag: Option<f64>,
    data: Option<CommonsApiErrorData>,
}

#[derive(Deserialize)]
struct CommonsApiErrorData {
    lag: Option<f64>,
}

#[derive(Deserialize)]
struct CommonsQuery {
    #[serde(default)]
    pages: BTreeMap<String, CommonsPage>,
}

#[derive(Deserialize)]
struct CommonsPage {
    #[serde(default)]
    title: String,
    index: Option<i64>,
    #[serde(default)]
    imageinfo: Vec<CommonsImageInfo>,
}

#[derive(Deserialize)]
struct CommonsImageInfo {
    url: Option<String>,
    thumburl: Option<String>,
    descriptionurl: Option<String>,
    extmetadata: Option<CommonsExtMetadata>,
}

#[derive(Default, Deserialize)]
struct CommonsExtMetadata {
    #[serde(rename = "ObjectName")]
    object_name: Option<CommonsMetaVal>,
    #[serde(rename = "ImageDescription")]
    image_description: Option<CommonsMetaVal>,
    #[serde(rename = "Artist")]
    artist: Option<CommonsMetaVal>,
    #[serde(rename = "LicenseShortName")]
    license_short_name: Option<CommonsMetaVal>,
    #[serde(rename = "DateTimeOriginal")]
    date_time_original: Option<CommonsMetaVal>,
    #[serde(rename = "DateTime")]
    date_time: Option<CommonsMetaVal>,
}

#[derive(Deserialize)]
struct CommonsMetaVal {
    #[serde(default)]
    value: String,
}

#[async_trait]
impl Engine for OpenverseImages {
    fn id(&self) -> &'static str {
        "openverse"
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
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl OpenverseImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://api.openverse.org/v1/images/"),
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
        let token = ctx.key("openverse");
        if term.is_empty() || page > 20 || (token.is_none() && page > 1) {
            return None;
        }
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .query(&[("q", term)])
            .query(&[("page", page)]);
        if let Some(bearer) = token {
            req = req.bearer_auth(bearer);
        }
        Some(req)
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: OpenverseResponse = decode_json(bytes, "openverse")?;
        let Some(results) = payload.results else {
            let detail = payload.detail.as_deref().map(str::trim).unwrap_or("");
            let lower = detail.to_ascii_lowercase();
            if lower.contains("throttl")
                || lower.contains("rate limit")
                || lower.contains("rate-limit")
                || lower.contains("rate_limit")
                || lower.contains("token")
                || lower.contains("credential")
                || lower.contains("permission")
                || lower.contains("denied")
            {
                return Err(EngineError::Refused { retry_after: None });
            }
            let msg = if detail.is_empty() {
                "missing openverse results array".to_string()
            } else {
                format!("openverse API error: {detail}")
            };
            return Err(EngineError::Parse(msg));
        };
        let mut out = Vec::with_capacity(results.len());
        for row in results {
            let Some(img_src) = row.url.as_deref().and_then(http_url) else {
                continue;
            };
            let url = row
                .foreign_landing_url
                .as_deref()
                .and_then(http_url)
                .or_else(|| row.detail_url.as_deref().and_then(http_url))
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = row
                .thumbnail
                .as_deref()
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));
            let mut title = clean_html_text(row.title.as_deref().unwrap_or(""), 200);
            if title.is_empty() {
                title = "Image".to_string();
            }
            let content = if let Some(attr) = row
                .attribution
                .as_deref()
                .map(|s| clean_html_text(s, 400))
                .filter(|s| !s.is_empty())
            {
                attr
            } else {
                let mut parts = Vec::new();
                if let Some(lic) = row.license.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(ver) = row.license_version.as_deref().filter(|s| !s.is_empty()) {
                        parts.push(format!("CC {} {}", lic.to_ascii_uppercase(), ver));
                    } else {
                        parts.push(lic.to_ascii_uppercase());
                    }
                }
                if let Some(src) = row.source.as_deref().filter(|s| !s.is_empty()) {
                    parts.push(src.to_string());
                }
                parts.join(" · ")
            };

            let mut item = RawResult::new(url, title, content, "openverse", Category::Images);
            item.img_src = Some(img_src);
            item.thumbnail = thumbnail;
            item.author = row
                .creator
                .as_deref()
                .map(|s| clean_html_text(s, 120))
                .filter(|s| !s.is_empty());
            out.push(item);
        }
        Ok(out)
    }
}

#[derive(Deserialize)]
struct OpenverseResponse {
    results: Option<Vec<OpenverseItem>>,
    detail: Option<String>,
}

#[derive(Deserialize)]
struct OpenverseItem {
    title: Option<String>,
    url: Option<String>,
    foreign_landing_url: Option<String>,
    detail_url: Option<String>,
    thumbnail: Option<String>,
    creator: Option<String>,
    license: Option<String>,
    license_version: Option<String>,
    source: Option<String>,
    attribution: Option<String>,
}

#[async_trait]
impl Engine for BingImages {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "bing images"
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
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl BingImages {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://www.bing.com/images/async"),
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
        if term.is_empty() || page > 15 {
            return None;
        }
        let first = (page - 1) * 35 + 1;
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .query(&[("q", term), ("count", "35"), ("adlt", "off")])
            .query(&[("first", first)]);
        let qft = match q.time_range.as_deref() {
            Some("day") => Some("+filterui:age-lt1440"),
            Some("week") => Some("+filterui:age-lt10080"),
            Some("month") => Some("+filterui:age-lt43200"),
            Some("year") => Some("+filterui:age-lt525600"),
            _ => None,
        };
        if let Some(filter) = qft {
            req = req.query(&[("qft", filter)]);
        }
        Some(req)
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let html = decode_utf8(bytes, "bing images")?;
        let mut out = Vec::new();
        let mut cursor = html.as_str();
        while let Some(pos) = find_bing_card_attr(cursor) {
            let after = &cursor[pos..];
            let quote = after.as_bytes()[0] as char;
            let body = &after[1..];
            let Some(end) = body.find(quote) else {
                break;
            };
            let raw_attr = &body[..end];
            cursor = &body[end + 1..];

            let decoded = unescape_entities(raw_attr);
            if !decoded.trim_start().starts_with('{') {
                continue;
            }
            let Ok(card) = serde_json::from_str::<BingCard>(&decoded) else {
                continue;
            };
            let Some(img_src) = http_url(&card.murl) else {
                continue;
            };
            let url = http_url(&card.purl).unwrap_or_else(|| img_src.clone());
            let thumbnail = http_url(&card.turl).or_else(|| Some(img_src.clone()));
            let mut title = clean_html_text(&card.t, 200);
            let desc = clean_html_text(&card.desc, 400);
            if title.is_empty() {
                title.clone_from(&desc);
            }
            if title.is_empty() {
                continue;
            }
            let content = if desc == title { String::new() } else { desc };
            let mut item = RawResult::new(url, title, content, "bing images", Category::Images);
            item.img_src = Some(img_src);
            item.thumbnail = thumbnail;
            out.push(item);
        }
        Ok(out)
    }
}

fn find_bing_card_attr(haystack: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i].is_ascii_whitespace()
            && bytes[i + 1] == b'm'
            && bytes[i + 2] == b'='
            && matches!(bytes[i + 3], b'"' | b'\'')
        {
            return Some(i + 3);
        }
        i += 1;
    }
    None
}

#[derive(Deserialize)]
struct BingCard {
    #[serde(default)]
    purl: String,
    #[serde(default)]
    murl: String,
    #[serde(default)]
    turl: String,
    #[serde(default)]
    t: String,
    #[serde(default)]
    desc: String,
}

#[cfg(test)]
mod tests {
    #[test]
    fn openverse_error_text_with_generate_is_a_parse_error_not_a_refusal() {
        let body = br#"{"detail":"Could not generate results"}"#;
        assert!(matches!(
            OpenverseImages::parse(body),
            Err(EngineError::Parse(_))
        ));
        let body = br#"{"detail":"Request was throttled"}"#;
        assert!(matches!(
            OpenverseImages::parse(body),
            Err(EngineError::Refused { .. })
        ));
    }

    use super::*;
    use crate::engines::media::block_on_ready;
    use std::{collections::BTreeMap, time::Duration};

    const COMMONS_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/wikicommons.images/saturn.json");
    const OPENVERSE_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/openverse/saturn.json");
    const BING_IMAGES_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/bing-images/saturn.html");

    fn sample_query(q: &str, pageno: u32) -> Query {
        Query {
            q: q.to_string(),
            categories: vec![Category::Images],
            language: "en".to_string(),
            time_range: None,
            pageno,
        }
    }

    #[test]
    fn bing_card_attr_needs_leading_whitespace_and_a_quote() {
        assert_eq!(find_bing_card_attr(r#"<a m="{}">"#), Some(5));
        assert_eq!(find_bing_card_attr("<a\tm='{}'>"), Some(5));
        // No whitespace before `m=`, or no quote after it: not a card attribute.
        assert_eq!(find_bing_card_attr(r#"<a data-m="{}">"#), None);
        assert_eq!(find_bing_card_attr(r#"<a m=x>"#), None);
        assert_eq!(find_bing_card_attr(""), None);
    }

    #[test]
    fn bing_cards_skip_malformed_entries_and_keep_valid_ones() {
        let html = concat!(
            // not JSON object
            r#"<a m="plain text">x</a>"#,
            // broken JSON
            r#"<a m="{&quot;murl&quot;:">x</a>"#,
            // non-http image URL
            r#"<a m="{&quot;murl&quot;:&quot;ftp://h/a.png&quot;,&quot;t&quot;:&quot;A&quot;}">x</a>"#,
            // no title and no description
            r#"<a m="{&quot;murl&quot;:&quot;https://h/b.png&quot;}">x</a>"#,
            // valid, single-quoted attribute, no page url and no thumbnail
            r#"<a m='{"murl":"https://h/c.png","t":"Ring &amp; moon","desc":"Ring &amp; moon"}'>x</a>"#,
            // valid, title empty so the description becomes the title
            r#"<a m="{&quot;murl&quot;:&quot;https://h/d.png&quot;,&quot;purl&quot;:&quot;https://p/d&quot;,&quot;turl&quot;:&quot;https://t/d.png&quot;,&quot;desc&quot;:&quot;Only desc&quot;}">x</a>"#,
        );
        let hits = BingImages::parse(html.as_bytes()).unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        let c = &hits[0];
        assert_eq!(c.title, "Ring & moon");
        // description equal to the title is not repeated
        assert_eq!(c.content, "");
        // page URL and thumbnail fall back to the image URL
        assert_eq!(c.url, "https://h/c.png");
        assert_eq!(c.img_src.as_deref(), Some("https://h/c.png"));
        assert_eq!(c.thumbnail.as_deref(), Some("https://h/c.png"));
        let d = &hits[1];
        assert_eq!(d.title, "Only desc");
        assert_eq!(d.content, "");
        assert_eq!(d.url, "https://p/d");
        assert_eq!(d.thumbnail.as_deref(), Some("https://t/d.png"));
    }

    #[test]
    fn bing_cards_stop_at_an_unterminated_attribute_and_keep_earlier_hits() {
        let html = concat!(
            r#"<a m="{&quot;murl&quot;:&quot;https://h/a.png&quot;,&quot;t&quot;:&quot;A&quot;}">x</a>"#,
            r#"<a m="{&quot;murl&quot;:&quot;https://h/b.png"#,
        );
        let hits = BingImages::parse(html.as_bytes()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "A");
        assert!(BingImages::parse(b"<html>no cards</html>").unwrap().is_empty());
        assert!(matches!(
            BingImages::parse(&[0xff, 0xfe, b'<']),
            Err(EngineError::Parse(_))
        ));
    }

    #[test]
    fn bing_request_maps_each_time_range_and_omits_unknown_ones() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        for (range, want) in [
            ("day", Some("age-lt1440")),
            ("month", Some("age-lt43200")),
            ("year", Some("age-lt525600")),
            ("decade", None),
        ] {
            let mut q = sample_query("saturn", 1);
            q.time_range = Some(range.into());
            let req = BingImages::new().request(&q, &ctx).unwrap().build().unwrap();
            let qs = req.url().query().unwrap_or_default().to_string();
            match want {
                Some(w) => assert!(qs.contains(w), "{range}: {qs}"),
                None => assert!(!qs.contains("qft"), "{range}: {qs}"),
            }
            assert!(qs.contains("first=1"), "{qs}");
        }
    }

    #[test]
    fn parses_wikimedia_commons_fixture_in_relevance_index_order() {
        let hits = WikimediaCommonsImages::parse(COMMONS_FIXTURE).expect("valid commons fixture");
        assert_eq!(hits.len(), 2);
        // Page 29232326 has index=1, page 7228953 has index=2.
        assert_eq!(
            hits[0].title,
            "Top view of the rings of Saturn by Cassini - October 10, 2013"
        );
        assert_eq!(
            hits[0].url,
            "https://commons.wikimedia.org/wiki/File:Top_view_of_the_rings_of_Saturn_by_Cassini_-_October_10,_2013.jpg"
        );
        assert!(
            hits[0]
                .img_src
                .as_deref()
                .is_some_and(|u| u.starts_with("https://upload.wikimedia.org/"))
        );
        assert!(
            hits[0]
                .thumbnail
                .as_deref()
                .is_some_and(|u| u.starts_with("https://thumb.wikimedia.org/"))
        );
        assert_eq!(hits[0].published.as_deref(), Some("2013-10-27T23:26:53"));
        assert!(hits[0].content.contains("Public domain"));
        assert!(
            hits[1]
                .author
                .as_deref()
                .is_some_and(|a| a.contains("NASA"))
        );
        assert_eq!(hits[1].published.as_deref(), Some("2008-07-23"));
    }

    #[test]
    fn wikimedia_commons_handles_empty_query_response_and_pagination() {
        let empty = br#"{"batchcomplete":""}"#;
        assert!(WikimediaCommonsImages::parse(empty).unwrap().is_empty());

        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let engine = WikimediaCommonsImages::new();
        let req = engine
            .request(&sample_query("saturn", 3), &ctx)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(req.url().host_str(), Some("commons.wikimedia.org"));
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("gsrnamespace=6"));
        assert!(qs.contains("gsroffset=40"));
        assert!(engine.request(&sample_query("saturn", 51), &ctx).is_none());
    }

    #[test]
    fn wikimedia_commons_classifies_refusal_and_overload_errors_distinct_from_input_errors() {
        let maxlag = br#"{"error":{"code":"maxlag","info":"Waiting for db: 7 seconds lagged.","lag":7}}"#;
        assert_eq!(
            WikimediaCommonsImages::parse(maxlag),
            Err(EngineError::Refused {
                retry_after: Some(Duration::from_secs(7))
            })
        );

        for refusal_payload in [
            &br#"{"error":{"code":"ratelimited","info":"You've exceeded your rate limit."}}"#[..],
            &br#"{"error":{"code":"cirrussearch-too-busy-error","info":"Search is currently too busy. Please try again later."}}"#[..],
            &br#"{"error":{"code":"cirrussearch-backend-error","info":"We could not complete your search due to a temporary problem. Please try again later."}}"#[..],
            &br#"{"error":{"code":"pool-queuefull","info":"Pool queue is full"}}"#[..],
            &br#"{"error":{"code":"readapidenied","info":"You need read permission to use this module."}}"#[..],
            &br#"{"errors":[{"code":"globalblocking-ipblocked","text":"Your IP is blocked."}]}"#[..],
        ] {
            assert_eq!(
                WikimediaCommonsImages::parse(refusal_payload),
                Err(EngineError::Refused { retry_after: None })
            );
        }

        let query_too_long = br#"{"error":{"code":"cirrussearch-query-too-long","info":"Search request is longer than the maximum allowed length."}}"#;
        match WikimediaCommonsImages::parse(query_too_long) {
            Err(EngineError::Parse(msg)) => {
                assert!(msg.contains("cirrussearch-query-too-long"), "got: {msg}");
            }
            other => panic!("expected EngineError::Parse preserving code, got {other:?}"),
        }

        let badvalue = br#"{"error":{"code":"badvalue","info":"Unrecognized value for parameter gsrnamespace."}}"#;
        match WikimediaCommonsImages::parse(badvalue) {
            Err(EngineError::Parse(msg)) => assert!(msg.contains("badvalue"), "got: {msg}"),
            other => panic!("expected EngineError::Parse preserving code, got {other:?}"),
        }
    }

    #[test]
    fn parses_openverse_fixture_and_respects_anonymous_page_cap() {
        let hits = OpenverseImages::parse(OPENVERSE_FIXTURE).expect("valid openverse fixture");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].engine, "openverse");
        assert_eq!(hits[0].category, Category::Images);
        assert_eq!(hits[0].title, "Cassini's Last View of Saturn");
        assert!(hits[0].url.starts_with("https://"));
        assert!(
            hits[0]
                .img_src
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
        );
        assert!(
            hits[0]
                .thumbnail
                .as_deref()
                .is_some_and(|u| u.starts_with("https://api.openverse.org/"))
        );
        // Openverse exposes only its catalog index timestamp (`indexed_on`), not publication date.
        assert!(hits[0].published.is_none());
        assert!(hits[1].published.is_none());

        let engine = OpenverseImages::new();
        let anon_ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        assert!(engine.request(&sample_query("saturn", 1), &anon_ctx).is_some());
        // Page 2 without OAuth token short-circuits offline without network call.
        let page2 = block_on_ready(engine.search(&sample_query("saturn", 2), &anon_ctx))
            .expect("anonymous page 2 returns empty");
        assert!(page2.is_empty());

        let mut keys = BTreeMap::new();
        keys.insert("openverse".into(), "ov_test_token".into());
        let authed_ctx = EngineCtx::new(keys).unwrap();
        let authed_req = engine
            .request(&sample_query("saturn", 2), &authed_ctx)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            authed_req
                .headers()
                .get(reqwest::header::AUTHORIZATION)
                .and_then(|h| h.to_str().ok()),
            Some("Bearer ov_test_token")
        );
    }

    #[test]
    fn parses_bing_images_fixture_and_rejects_challenge_pages() {
        let hits = BingImages::parse(BING_IMAGES_FIXTURE).expect("valid bing images fixture");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].engine, "bing images");
        assert_eq!(hits[0].category, Category::Images);
        assert!(hits[0].url.starts_with("https://"));
        assert!(
            hits[0]
                .img_src
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
        );
        assert!(
            hits[0]
                .thumbnail
                .as_deref()
                .is_some_and(|u| u.starts_with("https://"))
        );
        assert!(!hits[0].title.is_empty());

        let challenge = br#"<html><head><title>Captcha</title></head><body><div class="g-recaptcha"></div></body></html>"#;
        assert_eq!(
            BingImages::parse(challenge),
            Err(EngineError::Refused { retry_after: None })
        );

        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let mut q = sample_query("saturn", 2);
        q.time_range = Some("week".into());
        let req = BingImages::new().request(&q, &ctx).unwrap().build().unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("first=36"));
        assert!(qs.contains("age-lt10080"));
    }
}

#[allow(unexpected_cfgs)]
#[cfg(all(test, engine_media))]
mod integrated_send_tests {
    use super::*;
    use crate::core::router;
    use axum::{http::StatusCode, response::Html, routing::get};
    use serde_json::{Value, json};
    use std::{
        net::Ipv4Addr,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[tokio::test]
    async fn open_image_adapters_serve_recorded_fixtures_through_router_without_openverse_published_date() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();

        let app = router(
            vec![
                Box::new(WikimediaCommonsImages::with_endpoint(format!(
                    "http://{addr}/commons"
                ))),
                Box::new(OpenverseImages::with_endpoint(format!(
                    "http://{addr}/openverse"
                ))),
                Box::new(BingImages::with_endpoint(format!("http://{addr}/bing-ok"))),
            ],
            EngineCtx::new(BTreeMap::new()).unwrap(),
        )
        .unwrap()
        .route(
            "/commons",
            get(|| async {
                (
                    StatusCode::OK,
                    include_str!("../../../tests/fixtures/wikicommons.images/saturn.json"),
                )
            }),
        )
        .route(
            "/openverse",
            get(|| async {
                (
                    StatusCode::OK,
                    include_str!("../../../tests/fixtures/openverse/saturn.json"),
                )
            }),
        )
        .route(
            "/bing-ok",
            get(|| async {
                (
                    StatusCode::OK,
                    Html(include_str!("../../../tests/fixtures/bing-images/saturn.html")),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        // Exercise real OpenverseImages::search -> EngineCtx::send -> core::rank JSON output.
        let ov_reply: Value = client
            .get(format!("http://{addr}/search"))
            .query(&[
                ("q", "saturn"),
                ("categories", "images"),
                ("engines", "openverse"),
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
        let ov_results = ov_reply["results"].as_array().unwrap();
        assert_eq!(ov_results.len(), 2);
        for item in ov_results {
            assert!(
                item["publishedDate"].is_null(),
                "Openverse indexed_on must not be serialized as publishedDate: {item}"
            );
        }

        // Wikimedia Commons genuinely carries EXIF DateTimeOriginal -> publishedDate present.
        let commons_reply: Value = client
            .get(format!("http://{addr}/search"))
            .query(&[
                ("q", "saturn"),
                ("categories", "images"),
                ("engines", "wikicommons.images"),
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
        let commons_results = commons_reply["results"].as_array().unwrap();
        assert_eq!(commons_results.len(), 2);
        assert_eq!(
            commons_results[0]["publishedDate"],
            json!("2013-10-27T23:26:53")
        );

        // Bing Images traverses real BingImages::search -> EngineCtx::send HTML scan -> BingImages::parse.
        let bing_reply: Value = client
            .get(format!("http://{addr}/search"))
            .query(&[
                ("q", "saturn"),
                ("categories", "images"),
                ("engines", "bing images"),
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
        assert_eq!(bing_reply["results"].as_array().unwrap().len(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn bing_images_suspends_in_core_gate_when_html_challenge_arrives_over_ctx_send() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let challenge_calls = Arc::new(AtomicUsize::new(0));
        let observed = challenge_calls.clone();

        let app = router(
            vec![Box::new(BingImages::with_endpoint(format!(
                "http://{addr}/bing-challenge"
            )))],
            EngineCtx::new(BTreeMap::new()).unwrap(),
        )
        .unwrap()
        .route(
            "/bing-challenge",
            get(move || async move {
                observed.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    Html("<!DOCTYPE html><html><head><title>Captcha</title></head><body><div class=\"g-recaptcha\"></div></body></html>"),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        for term in ["saturn", "jupiter"] {
            let reply: Value = client
                .get(format!("http://{addr}/search"))
                .query(&[
                    ("q", term),
                    ("categories", "images"),
                    ("engines", "bing images"),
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
                json!([["bing images", "Suspended: access denied"]])
            );
            assert_eq!(challenge_calls.load(Ordering::SeqCst), 1);
        }
        server.abort();
    }
}
