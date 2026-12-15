//! Web search image tabs: DuckDuckGo Images and Startpage Images.
//!
//! Single-request adapters with strict challenge detection (`EngineError::Refused`):
//! neither token scraping nor anti-bot PoW solving is ever performed (Q61).

use super::{
    clean_html_text, decode_json, decode_utf8, http_url, language_code, send_checked,
    unescape_entities,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![Box::new(DuckDuckGoImages), Box::new(StartpageImages)]
}

pub struct DuckDuckGoImages;
pub struct StartpageImages;

#[async_trait]
impl Engine for DuckDuckGoImages {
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
        let Some(req) = Self::request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl DuckDuckGoImages {
    fn request(q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return None;
        }
        let offset = (page - 1) * 100;
        let mut req = ctx
            .get("https://duckduckgo.com/i.js")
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

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let payload: DdgImagesResponse = decode_json(bytes, "duckduckgo images")?;
        let mut out = Vec::with_capacity(payload.results.len());
        for row in payload.results {
            let Some(img_src) = row.image.as_deref().and_then(http_url) else {
                continue;
            };
            let url = row
                .url
                .as_deref()
                .and_then(http_url)
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = row
                .thumbnail
                .as_deref()
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));
            let title = clean_html_text(row.title.as_deref().unwrap_or(""), 200);
            if title.is_empty() {
                continue;
            }
            let content = clean_html_text(row.source.as_deref().unwrap_or(""), 200);
            let mut item = RawResult::new(
                url,
                title,
                content,
                "duckduckgo images",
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
struct DdgImagesResponse {
    #[serde(default)]
    results: Vec<DdgImageItem>,
}

#[derive(Deserialize)]
struct DdgImageItem {
    title: Option<String>,
    image: Option<String>,
    thumbnail: Option<String>,
    url: Option<String>,
    source: Option<String>,
}

#[async_trait]
impl Engine for StartpageImages {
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
        let Some(req) = Self::request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl StartpageImages {
    fn request(q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 10 {
            return None;
        }
        let mut req = ctx
            .get("https://www.startpage.com/sp/search")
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

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let html = decode_utf8(bytes, "startpage images")?;
        let mut out = Vec::new();
        let marker = "data-img-metadata=";
        let mut cursor = html.as_str();
        while let Some(idx) = cursor.find(marker) {
            let after = &cursor[idx + marker.len()..];
            let Some(&quote_byte) = after.as_bytes().first() else {
                break;
            };
            if !matches!(quote_byte, b'"' | b'\'') {
                cursor = after;
                continue;
            }
            let quote = quote_byte as char;
            let body = &after[1..];
            let Some(end) = body.find(quote) else {
                break;
            };
            let raw_json = unescape_entities(&body[..end]);
            cursor = &body[end + 1..];

            let Ok(card) = serde_json::from_str::<StartpageImageCard>(&raw_json) else {
                continue;
            };
            let Some(img_src) = card.image_url.as_deref().and_then(http_url) else {
                continue;
            };
            let url = card
                .page_url
                .as_deref()
                .or(card.click_url.as_deref())
                .and_then(http_url)
                .unwrap_or_else(|| img_src.clone());
            let thumbnail = card
                .thumbnail_url
                .as_deref()
                .and_then(http_url)
                .or_else(|| Some(img_src.clone()));
            let title = clean_html_text(card.title.as_deref().unwrap_or(""), 200);
            if title.is_empty() {
                continue;
            }
            let content = clean_html_text(card.display_url.as_deref().unwrap_or(""), 200);
            let mut item = RawResult::new(
                url,
                title,
                content,
                "startpage images",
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
struct StartpageImageCard {
    title: Option<String>,
    #[serde(rename = "pageUrl")]
    page_url: Option<String>,
    #[serde(rename = "clickUrl")]
    click_url: Option<String>,
    #[serde(rename = "imageUrl")]
    image_url: Option<String>,
    #[serde(rename = "thumbnailUrl")]
    thumbnail_url: Option<String>,
    #[serde(rename = "displayUrl")]
    display_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const DDG_CHALLENGE: &[u8] =
        include_bytes!("../../../tests/fixtures/duckduckgo-images/challenge.json");
    const SP_CHALLENGE: &[u8] =
        include_bytes!("../../../tests/fixtures/startpage-images/challenge.html");

    // Public response-schema samples (live non-challenged wire captures scheduled on Dec 16 clean node, I4).
    const DDG_SCHEMA_SAMPLE: &[u8] = br#"{"query":"saturn","results":[{"title":"Saturn Fact Sheet","image":"https://nssdc.gsfc.nasa.gov/planetary/image/saturn.jpg","thumbnail":"https://tse1.mm.bing.net/th?id=OIP.SaturnFactSheet","url":"https://nssdc.gsfc.nasa.gov/planetary/factsheet/saturnfact.html","source":"NASA GSFC"}]}"#;
    const SP_SCHEMA_SAMPLE: &[u8] = r#"<!DOCTYPE html><html lang="en"><body><div class="image-container" data-img-metadata='{"title":"Saturn Cassini Portrait &amp; 土星観測","pageUrl":"https://solarsystem.nasa.gov/planets/saturn/overview/","imageUrl":"https://solarsystem.nasa.gov/system/resources/detail_files/saturn.jpg","thumbnailUrl":"https://www.startpage.com/av/proxy-image?piurl=saturn_thumb.jpg","displayUrl":"solarsystem.nasa.gov"}'></div></body></html>"#.as_bytes();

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
    fn ddg_images_refuses_recorded_202_json_challenge_and_parses_results() {
        assert_eq!(
            DuckDuckGoImages::parse(DDG_CHALLENGE),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = DuckDuckGoImages::parse(DDG_SCHEMA_SAMPLE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "duckduckgo images");
        assert_eq!(hits[0].title, "Saturn Fact Sheet");
        assert_eq!(
            hits[0].img_src.as_deref(),
            Some("https://nssdc.gsfc.nasa.gov/planetary/image/saturn.jpg")
        );
        assert_eq!(hits[0].content, "NASA GSFC");

        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = DuckDuckGoImages::request(&query("saturn", 2), &ctx)
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("s=100"));
        assert!(qs.contains("time%3ADay"));
    }

    #[test]
    fn startpage_images_refuses_recorded_anubis_challenge_and_parses_cards() {
        assert_eq!(
            StartpageImages::parse(SP_CHALLENGE),
            Err(EngineError::Refused { retry_after: None })
        );

        let hits = StartpageImages::parse(SP_SCHEMA_SAMPLE).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].engine, "startpage images");
        assert_eq!(hits[0].title, "Saturn Cassini Portrait & 土星観測");
        assert_eq!(
            hits[0].url,
            "https://solarsystem.nasa.gov/planets/saturn/overview/"
        );
        assert_eq!(
            hits[0].img_src.as_deref(),
            Some("https://solarsystem.nasa.gov/system/resources/detail_files/saturn.jpg")
        );

        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = StartpageImages::request(&query("saturn", 3), &ctx)
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("cat=images"));
        assert!(qs.contains("language=de"));
        assert!(qs.contains("with_date=d"));
        assert!(qs.contains("page=3"));
    }
}
