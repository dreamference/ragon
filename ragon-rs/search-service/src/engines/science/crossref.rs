//! Crossref REST Works API adapter (`https://www.crossref.org/documentation/retrieve-metadata/rest-api/`).

use super::{
    ExpectedEnvelope, MAX_OFFSET, PAGE_SIZE, classify_api_error_message, clean_doi,
    collapse_whitespace, page_offset, send_checked, since_date_utc, valid_http_url, xml,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use std::time::SystemTime;

const ENDPOINT: &str = "https://api.crossref.org/works";

pub struct Crossref;

#[async_trait]
impl Engine for Crossref {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "crossref"
    }

    fn categories(&self) -> &'static [Category] {
        &[Category::Science]
    }

    fn needs_key(&self) -> bool {
        false
    }

    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(request) = build_request(q, ctx, SystemTime::now())? else {
            return Ok(Vec::new());
        };
        let bytes = send_checked(ctx, self.id(), request, ExpectedEnvelope::Json).await?;
        parse_response(&bytes)
    }
}

pub(super) fn build_request(
    q: &Query,
    ctx: &EngineCtx,
    now: SystemTime,
) -> Result<Option<RequestBuilder>, EngineError> {
    let trimmed = q.q.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let offset = page_offset(q.pageno);
    if offset >= MAX_OFFSET {
        return Ok(None);
    }

    let mut url =
        Url::parse(ENDPOINT).map_err(|_| EngineError::Parse("invalid Crossref endpoint".into()))?;
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("query", trimmed)
            .append_pair("rows", &PAGE_SIZE.to_string())
            .append_pair("offset", &offset.to_string());
        if let Some((since_iso, _)) = q
            .time_range
            .as_deref()
            .and_then(|tr| since_date_utc(now, tr))
        {
            params.append_pair("filter", &format!("from-pub-date:{since_iso}"));
        }
    }

    let mut req = ctx.get(url.as_str());
    if let Some(token) = ctx.key("crossref") {
        let header_val = if token.starts_with("Bearer ") {
            token.to_string()
        } else {
            format!("Bearer {token}")
        };
        req = req.header("Crossref-Plus-API-Token", header_val);
    }
    Ok(Some(req))
}

#[derive(Deserialize)]
struct CrossrefEnvelope {
    status: Option<String>,
    message: serde_json::Value,
}

#[derive(Deserialize)]
struct CrossrefMessage {
    #[serde(default)]
    items: Vec<CrossrefWork>,
}

#[derive(Deserialize)]
struct CrossrefWork {
    #[serde(rename = "DOI")]
    doi: Option<String>,
    #[serde(rename = "URL")]
    url: Option<String>,
    #[serde(default)]
    title: Vec<String>,
    #[serde(rename = "abstract")]
    abstract_jats: Option<String>,
    #[serde(rename = "container-title", default)]
    container_title: Vec<String>,
    publisher: Option<String>,
    published: Option<DatePartsHolder>,
    #[serde(rename = "published-online")]
    published_online: Option<DatePartsHolder>,
    #[serde(rename = "published-print")]
    published_print: Option<DatePartsHolder>,
    issued: Option<DatePartsHolder>,
    #[serde(default)]
    author: Vec<CrossrefAuthor>,
}

#[derive(Deserialize)]
struct DatePartsHolder {
    #[serde(rename = "date-parts", default)]
    date_parts: Vec<Vec<Option<u32>>>,
}

#[derive(Deserialize)]
struct CrossrefAuthor {
    given: Option<String>,
    family: Option<String>,
    name: Option<String>,
}

pub(super) fn parse_response(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
    let parsed: CrossrefEnvelope = serde_json::from_slice(bytes)
        .map_err(|_| EngineError::Parse("invalid Crossref JSON".into()))?;

    if parsed
        .status
        .as_deref()
        .is_some_and(|s| !s.eq_ignore_ascii_case("ok"))
    {
        let err_msg = extract_crossref_error(&parsed.message)
            .unwrap_or_else(|| "Crossref API error".into());
        return Err(classify_api_error_message(&err_msg));
    }

    let message: CrossrefMessage = serde_json::from_value(parsed.message)
        .map_err(|_| EngineError::Parse("invalid Crossref works payload".into()))?;

    let mut out = Vec::new();
    for item in message.items {
        let doi = item.doi.as_deref().and_then(clean_doi);
        let url = item
            .url
            .as_deref()
            .and_then(valid_http_url)
            .or_else(|| {
                doi.as_deref()
                    .and_then(|d| valid_http_url(&format!("https://doi.org/{d}")))
            });
        let Some(url) = url else {
            continue;
        };

        let title = item
            .title
            .iter()
            .map(|t| xml::strip_tags_and_decode(t))
            .find(|t| !t.is_empty());
        let Some(title) = title else {
            continue;
        };

        let content = item
            .abstract_jats
            .as_deref()
            .map(xml::strip_tags_and_decode)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_citation_snippet(&item.container_title, item.publisher.as_deref()));

        let mut result = RawResult::new(url, title, content, "crossref", Category::Science);
        result.doi = doi;
        result.published = [
            item.published.as_ref(),
            item.published_online.as_ref(),
            item.published_print.as_ref(),
            item.issued.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find_map(format_date_parts);

        let authors: Vec<String> = item
            .author
            .iter()
            .filter_map(format_author)
            .collect();
        if !authors.is_empty() {
            result.author = Some(authors.join(", "));
        }
        out.push(result);
    }

    Ok(out)
}

fn extract_crossref_error(message: &serde_json::Value) -> Option<String> {
    if let Some(s) = message.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(arr) = message.as_array() {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|entry| {
                entry
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        entry
                            .get("message")
                            .and_then(|m| m.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
            })
            .collect();
        return (!parts.is_empty()).then(|| parts.join("; "));
    }
    message
        .get("message")
        .or_else(|| message.get("error"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn fallback_citation_snippet(containers: &[String], publisher: Option<&str>) -> String {
    let container = containers
        .iter()
        .map(|c| collapse_whitespace(c))
        .find(|c| !c.is_empty());
    let publisher = publisher.map(collapse_whitespace).filter(|p| !p.is_empty());
    match (container, publisher) {
        (Some(c), Some(p)) => format!("{c} ({p})"),
        (Some(c), None) => c,
        (None, Some(p)) => p,
        (None, None) => String::new(),
    }
}

fn format_date_parts(holder: &DatePartsHolder) -> Option<String> {
    let parts = holder.date_parts.first()?;
    let year = (*parts.first()?)?;
    if year == 0 {
        return None;
    }
    let month = parts.get(1).copied().flatten().filter(|&m| (1..=12).contains(&m));
    let day = parts.get(2).copied().flatten().filter(|&d| (1..=31).contains(&d));
    match (month, day) {
        (Some(m), Some(d)) => Some(format!("{year:04}-{m:02}-{d:02}")),
        (Some(m), None) => Some(format!("{year:04}-{m:02}")),
        _ => Some(format!("{year:04}")),
    }
}

fn format_author(author: &CrossrefAuthor) -> Option<String> {
    let given = author
        .given
        .as_deref()
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty());
    let family = author
        .family
        .as_deref()
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty());
    match (given, family) {
        (Some(g), Some(f)) => Some(format!("{g} {f}")),
        (None, Some(f)) => Some(f),
        (Some(g), None) => Some(g),
        (None, None) => author
            .name
            .as_deref()
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, time::Duration};

    const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/crossref/response.json");

    #[test]
    fn metadata_matches_science_contract() {
        let engine = Crossref;
        assert_eq!(engine.id(), "crossref");
        assert_eq!(engine.categories(), &[Category::Science]);
        assert!(!engine.needs_key());
    }

    #[test]
    fn parses_recorded_crossref_fixture() {
        let results = parse_response(FIXTURE).expect("valid Crossref fixture");
        assert_eq!(results.len(), 2);

        let first = &results[0];
        assert_eq!(first.url, "https://doi.org/10.1017/cbo9781139034807.023");
        assert_eq!(first.title, "Experimental quantum error correction");
        assert_eq!(
            first.content,
            "Quantum Error Correction (Cambridge University Press)"
        );
        assert_eq!(first.published.as_deref(), Some("2013-09-12"));
        assert_eq!(
            first.author.as_deref(),
            Some("Author Group1A, Contributor Group1B")
        );
        assert_eq!(first.doi.as_deref(), Some("10.1017/cbo9781139034807.023"));

        let second = &results[1];
        assert_eq!(
            second.content,
            "Fault-tolerant threshold bounds for quantum error-correcting codes under depolarizing noise."
        );
        assert_eq!(second.published.as_deref(), Some("2012"));
        assert_eq!(second.doi.as_deref(), Some("10.1016/b978-0-12-385491-9.00007-1"));
    }

    #[test]
    fn attaches_optional_plus_token_and_date_filter() {
        let mut keys = BTreeMap::new();
        keys.insert("crossref".into(), "plus-secret-token".into());
        let ctx = EngineCtx::new(keys).expect("context");
        let q = Query {
            q: "stabilizer codes".into(),
            categories: vec![Category::Science],
            language: "en".into(),
            time_range: Some("year".into()),
            pageno: 2,
        };
        let fixed_now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_800_000);
        let req = build_request(&q, &ctx, fixed_now)
            .expect("request")
            .expect("some")
            .build()
            .expect("built");

        assert_eq!(
            req.headers()
                .get("Crossref-Plus-API-Token")
                .and_then(|h| h.to_str().ok()),
            Some("Bearer plus-secret-token")
        );
        let params: BTreeMap<String, String> = req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(params.get("offset").map(String::as_str), Some("10"));
        assert!(
            params
                .get("filter")
                .is_some_and(|f| f.starts_with("from-pub-date:"))
        );
    }

    #[test]
    fn classifies_crossref_http_200_error_envelopes() {
        let refused = br#"{"status":"failed","message":[{"type":"rate-limit","message":"Rate limit exceeded"}]}"#;
        assert_eq!(
            parse_response(refused),
            Err(EngineError::Refused { retry_after: None })
        );

        let bad_query = br#"{"status":"failed","message":[{"type":"unknown-parameter","message":"Filter specified is not valid"}]}"#;
        assert!(matches!(
            parse_response(bad_query),
            Err(EngineError::Parse(msg)) if msg.contains("Filter specified is not valid")
        ));
    }

    #[test]
    fn extract_error_reads_string_array_and_object_envelopes() {
        use serde_json::json;
        assert_eq!(
            extract_crossref_error(&json!("  rate limited  ")).as_deref(),
            Some("rate limited")
        );
        assert_eq!(extract_crossref_error(&json!("   ")), None);
        assert_eq!(
            extract_crossref_error(&json!(["first", {"message": "second"}, "", {"x": 1}]))
                .as_deref(),
            Some("first; second")
        );
        assert_eq!(extract_crossref_error(&json!([])), None);
        assert_eq!(
            extract_crossref_error(&json!({"error": "boom"})).as_deref(),
            Some("boom")
        );
        assert_eq!(
            extract_crossref_error(&json!({"message": "m", "error": "e"})).as_deref(),
            Some("m")
        );
        assert_eq!(extract_crossref_error(&json!({"other": 1})), None);
    }

    #[test]
    fn date_parts_drop_invalid_month_and_day_and_zero_year() {
        let h = |p: Vec<Vec<Option<u32>>>| DatePartsHolder { date_parts: p };
        assert_eq!(
            format_date_parts(&h(vec![vec![Some(2024), Some(3), Some(9)]])).as_deref(),
            Some("2024-03-09")
        );
        assert_eq!(
            format_date_parts(&h(vec![vec![Some(2024), Some(3)]])).as_deref(),
            Some("2024-03")
        );
        assert_eq!(
            format_date_parts(&h(vec![vec![Some(2024), Some(13), Some(9)]])).as_deref(),
            Some("2024")
        );
        assert_eq!(
            format_date_parts(&h(vec![vec![Some(2024), Some(3), Some(32)]])).as_deref(),
            Some("2024-03")
        );
        assert_eq!(format_date_parts(&h(vec![vec![Some(0), Some(1)]])), None);
        assert_eq!(format_date_parts(&h(vec![vec![None]])), None);
        assert_eq!(format_date_parts(&h(vec![])), None);
    }

    #[test]
    fn author_and_citation_fallbacks_pick_the_available_parts() {
        let a = |g: Option<&str>, f: Option<&str>, n: Option<&str>| CrossrefAuthor {
            given: g.map(str::to_string),
            family: f.map(str::to_string),
            name: n.map(str::to_string),
        };
        assert_eq!(
            format_author(&a(Some(" Ada  "), Some("Lovelace"), Some("X"))).as_deref(),
            Some("Ada Lovelace")
        );
        assert_eq!(format_author(&a(None, Some("Hopper"), None)).as_deref(), Some("Hopper"));
        assert_eq!(format_author(&a(Some("Grace"), Some("  "), None)).as_deref(), Some("Grace"));
        assert_eq!(
            format_author(&a(None, None, Some("ACME  Consortium"))).as_deref(),
            Some("ACME Consortium")
        );
        assert_eq!(format_author(&a(Some(" "), None, Some(" "))), None);

        let c = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            fallback_citation_snippet(&c(&["", "Nature"]), Some("Springer")),
            "Nature (Springer)"
        );
        assert_eq!(fallback_citation_snippet(&c(&["Nature"]), Some("  ")), "Nature");
        assert_eq!(fallback_citation_snippet(&[], Some("Springer")), "Springer");
        assert_eq!(fallback_citation_snippet(&c(&[" "]), None), "");
    }
}
