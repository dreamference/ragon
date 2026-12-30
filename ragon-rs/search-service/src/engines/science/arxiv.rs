//! arXiv Atom 1.0 API adapter (`https://info.arxiv.org/help/api/user-manual.html`).

use super::{
    ExpectedEnvelope, MAX_OFFSET, PAGE_SIZE, classify_api_error_message, clean_doi, page_offset,
    send_checked, since_date_utc, valid_http_url, xml,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::{RequestBuilder, Url};
use std::time::SystemTime;

const ENDPOINT: &str = "https://export.arxiv.org/api/query";

pub struct Arxiv;

#[async_trait]
impl Engine for Arxiv {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "arxiv"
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
        let bytes = send_checked(ctx, self.id(), request, ExpectedEnvelope::AtomFeed).await?;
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

    let base_expr = format!("all:{trimmed}");
    let search_query = if let Some((since_iso, _)) = q
        .time_range
        .as_deref()
        .and_then(|tr| since_date_utc(now, tr))
    {
        let compact = since_iso.replace('-', "");
        format!("({base_expr}) AND submittedDate:[{compact}0000 TO 999912312359]")
    } else {
        base_expr
    };

    let mut url =
        Url::parse(ENDPOINT).map_err(|_| EngineError::Parse("invalid arXiv endpoint".into()))?;
    url.query_pairs_mut()
        .append_pair("search_query", &search_query)
        .append_pair("start", &offset.to_string())
        .append_pair("max_results", &PAGE_SIZE.to_string());

    Ok(Some(ctx.get(url.as_str())))
}

pub(super) fn parse_response(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
    let body = std::str::from_utf8(bytes)
        .map_err(|_| EngineError::Parse("invalid UTF-8 in arXiv Atom feed".into()))?;
    if !body.contains("<feed") {
        return Err(EngineError::Parse("missing Atom <feed> in arXiv response".into()));
    }

    let mut out = Vec::new();
    for entry in xml::blocks(body, "entry") {
        let id_url = xml::first_text(entry, "id");
        if id_url
            .as_deref()
            .is_some_and(|u| u.contains("arxiv.org/api/errors"))
        {
            let msg = xml::first_text(entry, "summary")
                .unwrap_or_else(|| "arXiv query error".to_string());
            return Err(classify_api_error_message(&msg));
        }

        let alt_link = xml::tags_with_attrs(entry, "link")
            .into_iter()
            .find(|(attrs, _)| {
                xml::attr_value(attrs, "rel").as_deref() == Some("alternate")
                    || xml::attr_value(attrs, "type").as_deref() == Some("text/html")
            })
            .and_then(|(attrs, _)| xml::attr_value(attrs, "href"));

        let raw_url = alt_link.or(id_url);
        let Some(url) = raw_url.as_deref().and_then(normalize_arxiv_url) else {
            continue;
        };
        let Some(title) = xml::first_text(entry, "title") else {
            continue;
        };
        let content = xml::first_text(entry, "summary").unwrap_or_default();

        let mut result = RawResult::new(url, title, content, "arxiv", Category::Science);
        result.published =
            xml::first_text(entry, "published").or_else(|| xml::first_text(entry, "updated"));

        let authors: Vec<String> = xml::blocks(entry, "author")
            .into_iter()
            .filter_map(|a| xml::first_text(a, "name"))
            .collect();
        if !authors.is_empty() {
            result.author = Some(authors.join(", "));
        }
        result.doi = xml::first_text(entry, "doi").and_then(|d| clean_doi(&d));

        out.push(result);
    }

    Ok(out)
}

fn normalize_arxiv_url(raw: &str) -> Option<String> {
    let upgraded = if let Some(rest) = raw.trim().strip_prefix("http://arxiv.org/") {
        format!("https://arxiv.org/{rest}")
    } else {
        raw.trim().to_string()
    };
    valid_http_url(&upgraded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, time::Duration};

    const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/arxiv/response.xml");

    fn sample_query() -> Query {
        Query {
            q: "quantum error correction".into(),
            categories: vec![Category::Science],
            language: "auto".into(),
            time_range: None,
            pageno: 1,
        }
    }

    #[test]
    fn metadata_matches_science_contract() {
        let engine = Arxiv;
        assert_eq!(engine.id(), "arxiv");
        assert_eq!(engine.categories(), &[Category::Science]);
        assert!(!engine.needs_key());
    }

    #[test]
    fn parses_recorded_atom_fixture() {
        let results = parse_response(FIXTURE).expect("valid Atom fixture");
        assert_eq!(results.len(), 2);

        let first = &results[0];
        assert_eq!(first.url, "https://arxiv.org/abs/1311.2485v2");
        assert_eq!(first.title, "Continuous-time quantum error correction");
        assert!(
            first
                .content
                .starts_with("Continuous-time quantum error correction (CTQEC)")
        );
        assert_eq!(first.engine, "arxiv");
        assert_eq!(first.category, Category::Science);
        assert_eq!(first.published.as_deref(), Some("2013-11-11T16:34:10Z"));
        assert_eq!(first.author.as_deref(), Some("Author 1-1"));
        assert_eq!(first.doi.as_deref(), Some("10.1017/cbo9781139034807.008"));

        let second = &results[1];
        assert_eq!(second.url, "https://arxiv.org/abs/1610.04013v1");
        assert_eq!(
            second.title,
            "Entanglement-Assisted Quantum Error-Correcting Codes"
        );
        assert_eq!(second.author.as_deref(), Some("Author 2-1, Author 2-2"));
        assert_eq!(second.doi, None);
    }

    #[test]
    fn builds_paginated_and_time_filtered_query_url() {
        let ctx = EngineCtx::new(BTreeMap::new()).expect("context");
        let mut q = sample_query();
        q.pageno = 3;
        q.time_range = Some("month".into());
        let fixed_now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_800_000);

        let req = build_request(&q, &ctx, fixed_now)
            .expect("valid request")
            .expect("non-empty query")
            .build()
            .expect("built reqwest");

        let params: BTreeMap<String, String> = req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(params.get("start").map(String::as_str), Some("20"));
        assert_eq!(params.get("max_results").map(String::as_str), Some("10"));
        let sq = params.get("search_query").expect("search_query");
        assert!(sq.contains("(all:quantum error correction) AND submittedDate:["));
    }

    #[test]
    fn surfaces_arxiv_error_feed_and_rejects_non_atom() {
        let error_feed = br#"<?xml version="1.0" encoding="UTF-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom">
              <entry>
                <id>http://arxiv.org/api/errors#incorrect_id_format</id>
                <title>Error</title>
                <summary>incorrect id format</summary>
              </entry>
            </feed>"#;
        assert!(matches!(
            parse_response(error_feed),
            Err(EngineError::Parse(msg)) if msg.contains("incorrect id format")
        ));
        let throttled_feed = br#"<?xml version="1.0" encoding="UTF-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom">
              <entry>
                <id>http://arxiv.org/api/errors#rate_limit</id>
                <title>Error</title>
                <summary>Rate limit exceeded for automated queries</summary>
              </entry>
            </feed>"#;
        assert_eq!(
            parse_response(throttled_feed),
            Err(EngineError::Refused { retry_after: None })
        );
        assert!(matches!(
            parse_response(b"not xml at all"),
            Err(EngineError::Parse(_))
        ));
    }

    #[test]
    fn parses_atom_entry_whose_title_starts_with_captcha() {
        let feed = br#"<?xml version="1.0" encoding="UTF-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom">
              <entry>
                <id>http://arxiv.org/abs/2402.12345v1</id>
                <title>CAPTCHA: Automated Queries and Access Denied Robustness</title>
                <link href="https://arxiv.org/abs/2402.12345v1" rel="alternate" type="text/html" />
                <summary>Evaluates automated queries resilience and access denied recovery under rate limit exceeded workloads.</summary>
                <published>2024-02-19T12:00:00Z</published>
              </entry>
            </feed>"#;
        super::super::check_refusal_body(feed, ExpectedEnvelope::AtomFeed)
            .expect("valid Atom envelope must not be treated as challenge");
        let results = parse_response(feed).expect("parsed paper");
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].title,
            "CAPTCHA: Automated Queries and Access Denied Robustness"
        );
    }

    #[test]
    fn normalize_arxiv_url_upgrades_http_and_rejects_non_http() {
        assert_eq!(
            normalize_arxiv_url("  http://arxiv.org/abs/2401.00001v1 ").as_deref(),
            Some("https://arxiv.org/abs/2401.00001v1")
        );
        assert_eq!(
            normalize_arxiv_url("https://arxiv.org/abs/2401.00001").as_deref(),
            Some("https://arxiv.org/abs/2401.00001")
        );
        assert_eq!(normalize_arxiv_url("javascript:alert(1)"), None);
        assert_eq!(normalize_arxiv_url("ftp://arxiv.org/abs/1"), None);
        assert_eq!(normalize_arxiv_url(""), None);
    }
}
