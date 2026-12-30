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
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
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

    fn ctx(keys: &[(&str, &str)]) -> EngineCtx {
        EngineCtx::new(
            keys.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
        .unwrap()
    }

    fn query(pageno: u32, language: &str, range: Option<&str>) -> Query {
        Query {
            q: "a&b=c d".into(),
            language: language.into(),
            time_range: range.map(Into::into),
            pageno,
            categories: vec![Category::General],
        }
    }

    fn pairs(request: RequestBuilder) -> BTreeMap<String, String> {
        request
            .build()
            .unwrap()
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn pages_start_ten_results_apart_and_the_last_page_is_ten() {
        let ctx = ctx(&[(ID, "k"), (CX, "c")]);
        for (page, start) in [(0, "1"), (1, "1"), (2, "11"), (10, "91")] {
            let p = pairs(request(&query(page, "auto", None), &ctx).unwrap().unwrap());
            assert_eq!(
                (p["start"].as_str(), p["num"].as_str()),
                (start, "10"),
                "page {page}"
            );
        }
        assert!(
            request(&query(11, "auto", None), &ctx).unwrap().is_none(),
            "past the provider's 100-result window"
        );
    }

    #[test]
    fn the_query_is_sent_as_one_encoded_value_and_the_key_stays_in_the_header() {
        let ctx = ctx(&[(ID, "the-key"), (CX, "the-cx")]);
        let built = request(&query(1, "auto", None), &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            built.url().query_pairs().find(|(k, _)| k == "q").unwrap().1,
            "a&b=c d"
        );
        assert!(!built.url().as_str().contains("the-key"));
        assert_eq!(built.headers()["X-Goog-Api-Key"], "the-key");
    }

    #[test]
    fn each_time_range_maps_to_its_date_restriction_and_auto_languages_send_no_hl() {
        let ctx = ctx(&[(ID, "k"), (CX, "c")]);
        for (word, code) in [
            ("day", "d1"),
            ("week", "w1"),
            ("month", "m1"),
            ("year", "y1"),
        ] {
            assert_eq!(
                pairs(
                    request(&query(1, "auto", Some(word)), &ctx)
                        .unwrap()
                        .unwrap()
                )["dateRestrict"],
                code
            );
        }
        let none = pairs(
            request(&query(1, "auto", Some("decade")), &ctx)
                .unwrap()
                .unwrap(),
        );
        assert!(!none.contains_key("dateRestrict") && !none.contains_key("hl"));
        for language in ["", "all", "auto"] {
            assert!(
                !pairs(request(&query(1, language, None), &ctx).unwrap().unwrap())
                    .contains_key("hl")
            );
        }
        assert_eq!(
            pairs(request(&query(1, "de-AT", None), &ctx).unwrap().unwrap())["hl"],
            "de-AT"
        );
    }

    #[test]
    fn a_missing_key_or_engine_id_is_a_refusal_not_a_request() {
        for keys in [&[][..], &[(ID, "k")][..], &[(CX, "c")][..]] {
            assert!(matches!(
                request(&query(1, "auto", None), &ctx(keys)),
                Err(EngineError::Refused { retry_after: None })
            ));
        }
    }

    #[test]
    fn results_with_unusable_links_or_blank_titles_are_dropped_and_the_rest_kept() {
        let body = br#"{"kind":"customsearch#search","items":[
            {"link":"javascript:x","title":"A"},
            {"link":"https://u:p@example.org/","title":"B"},
            {"link":"https://example.org/blank","title":"  "},
            {"link":"https://example.org/ok","title":"C"}]}"#;
        let rows = parse(body).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].url.as_str(),
                rows[0].content.as_str(),
                rows[0].engine.as_str()
            ),
            ("https://example.org/ok", "", ID)
        );
    }

    #[test]
    fn a_response_of_another_kind_or_with_a_malformed_item_is_a_parse_error() {
        assert!(matches!(
            parse(br#"{"kind":"customsearch#other"}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(
            matches!(parse(br#"{"items":[]}"#), Err(EngineError::Parse(_))),
            "kind is required"
        );
        assert!(matches!(
            parse(br#"{"kind":"customsearch#search","items":[{"link":"https://a.test/"}]}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(parse(b"not json"), Err(EngineError::Parse(_))));
    }
}
