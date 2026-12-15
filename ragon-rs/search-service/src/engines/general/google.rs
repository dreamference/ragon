//! Custom Search JSON API for an existing Programmable Search Engine.
use super::{decode, response, web_url};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;

pub(super) struct Google;
const ID: &str = "google cse";
const CX: &str = "google cse cx";

#[async_trait]
impl Engine for Google {
    fn id(&self) -> &'static str {
        ID
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::General]
    }
    fn needs_key(&self) -> bool {
        true
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(request) = request(q, ctx)? else {
            return Ok(Vec::new());
        };
        parse(&response(ctx, request).await?)
    }
}

fn request(q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
    if q.pageno > 10 {
        return Ok(None);
    }
    let key = ctx
        .key(ID)
        .ok_or(EngineError::Refused { retry_after: None })?;
    let cx = ctx
        .key(CX)
        .ok_or(EngineError::Refused { retry_after: None })?;
    let start = 1 + q.pageno.saturating_sub(1) * 10;
    let mut req = ctx
        .get("https://customsearch.googleapis.com/customsearch/v1")
        .header("X-Goog-Api-Key", key)
        .query(&[("cx", cx), ("q", q.q.as_str()), ("num", "10")])
        .query(&[("start", start)]);
    let range = match q.time_range.as_deref() {
        Some("day") => Some("d1"),
        Some("week") => Some("w1"),
        Some("month") => Some("m1"),
        Some("year") => Some("y1"),
        _ => None,
    };
    if let Some(range) = range {
        req = req.query(&[("dateRestrict", range)])
    }
    if !matches!(q.language.as_str(), "" | "all" | "auto") {
        req = req.query(&[("hl", &q.language)])
    }
    Ok(Some(req))
}

#[derive(Deserialize)]
struct Search {
    kind: String,
    #[serde(default)]
    items: Vec<Item>,
}
#[derive(Deserialize)]
struct Item {
    link: String,
    title: String,
    snippet: Option<String>,
}

fn parse(body: &[u8]) -> Result<Vec<RawResult>, EngineError> {
    let data = decode::<Search>(body)?;
    if data.kind != "customsearch#search" {
        return Err(EngineError::Parse("invalid custom search response".into()));
    }
    Ok(data
        .items
        .into_iter()
        .filter_map(|item| {
            let url = web_url(&item.link)?;
            if item.title.trim().is_empty() {
                return None;
            }
            Some(RawResult::new(
                url.as_str(),
                item.title,
                item.snippet.unwrap_or_default(),
                ID,
                Category::General,
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    #[test]
    fn custom_search_request_and_results() {
        let keys = BTreeMap::from([
            (ID.into(), "test-key".into()),
            (CX.into(), "test-engine".into()),
        ]);
        let ctx = EngineCtx::new(keys).unwrap();
        let q = Query {
            q: "igneous rock".into(),
            language: "de".into(),
            time_range: Some("day".into()),
            pageno: 2,
            categories: vec![Category::General],
        };
        let request = request(&q, &ctx).unwrap().unwrap().build().unwrap();
        assert!(request.headers().contains_key("X-Goog-Api-Key"));
        let pairs = request.url().query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(pairs["cx"], "test-engine");
        assert_eq!(pairs["start"], "11");
        assert_eq!(pairs["dateRestrict"], "d1");
        assert!(!pairs.contains_key("key"));
        let body=br#"{"kind":"customsearch#search","items":[{"link":"https://example.org/rock","title":"Basalt","snippet":"An igneous rock"}]}"#;
        assert_eq!(
            parse(body).unwrap(),
            vec![RawResult::new(
                "https://example.org/rock",
                "Basalt",
                "An igneous rock",
                ID,
                Category::General
            )]
        );
        assert!(
            parse(br#"{"kind":"customsearch#search"}"#)
                .unwrap()
                .is_empty()
        );
        assert!(
            parse(include_bytes!(
                "../../../tests/fixtures/google-cse/missing-key.json"
            ))
            .is_err()
        );
    }
}
