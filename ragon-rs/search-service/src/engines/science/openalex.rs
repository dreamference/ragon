//! OpenAlex Works API adapter (`https://docs.openalex.org/api-entities/works/search-works`).

use super::{
    ExpectedEnvelope, MAX_OFFSET, PAGE_SIZE, classify_api_error_message, clean_doi,
    collapse_whitespace, page_offset, send_checked, since_date_utc, valid_http_url,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use std::{collections::BTreeMap, time::SystemTime};

const ENDPOINT: &str = "https://api.openalex.org/works";
const SELECT_FIELDS: &str = "id,doi,title,display_name,publication_date,primary_location,authorships,abstract_inverted_index";
const MAX_ABSTRACT_WORDS: usize = 1500;

pub struct OpenAlex;

#[async_trait]
impl Engine for OpenAlex {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "openalex"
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
    let page = q.pageno.max(1);
    if page_offset(page) >= MAX_OFFSET {
        return Ok(None);
    }

    let mut url =
        Url::parse(ENDPOINT).map_err(|_| EngineError::Parse("invalid OpenAlex endpoint".into()))?;
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("search", trimmed)
            .append_pair("page", &page.to_string())
            .append_pair("per-page", &PAGE_SIZE.to_string())
            .append_pair("select", SELECT_FIELDS);
        if let Some((since_iso, _)) = q
            .time_range
            .as_deref()
            .and_then(|tr| since_date_utc(now, tr))
        {
            params.append_pair("filter", &format!("from_publication_date:{since_iso}"));
        }
        if let Some(key) = ctx.key("openalex") {
            params.append_pair("api_key", key);
        }
    }

    Ok(Some(ctx.get(url.as_str())))
}

#[derive(Deserialize)]
struct OpenAlexResponse {
    error: Option<String>,
    message: Option<String>,
    results: Option<Vec<OpenAlexWork>>,
}

#[derive(Deserialize)]
struct OpenAlexWork {
    id: Option<String>,
    doi: Option<String>,
    title: Option<String>,
    display_name: Option<String>,
    publication_date: Option<String>,
    primary_location: Option<PrimaryLocation>,
    #[serde(default)]
    authorships: Vec<Authorship>,
    abstract_inverted_index: Option<BTreeMap<String, Vec<usize>>>,
}

#[derive(Deserialize)]
struct PrimaryLocation {
    landing_page_url: Option<String>,
    source: Option<LocationSource>,
}

#[derive(Deserialize)]
struct LocationSource {
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct Authorship {
    author: Option<AuthorSummary>,
    raw_author_name: Option<String>,
}

#[derive(Deserialize)]
struct AuthorSummary {
    display_name: Option<String>,
}

pub(super) fn parse_response(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
    let parsed: OpenAlexResponse = serde_json::from_slice(bytes)
        .map_err(|_| EngineError::Parse("invalid OpenAlex JSON".into()))?;

    if parsed.error.is_some() || (parsed.results.is_none() && parsed.message.is_some()) {
        let detail = match (parsed.error, parsed.message) {
            (Some(e), Some(m)) => format!("{e}: {m}"),
            (Some(e), None) => e,
            (None, Some(m)) => m,
            (None, None) => "OpenAlex API error".into(),
        };
        return Err(classify_api_error_message(&detail));
    }
    let Some(works) = parsed.results else {
        return Err(EngineError::Parse("missing OpenAlex results array".into()));
    };

    let mut out = Vec::new();
    for work in works {
        let doi = work.doi.as_deref().and_then(clean_doi);
        let landing = work
            .primary_location
            .as_ref()
            .and_then(|loc| loc.landing_page_url.as_deref())
            .and_then(valid_http_url);
        let url = landing
            .or_else(|| {
                doi.as_deref()
                    .and_then(|d| valid_http_url(&format!("https://doi.org/{d}")))
            })
            .or_else(|| work.id.as_deref().and_then(valid_http_url));
        let Some(url) = url else {
            continue;
        };

        let title = work
            .title
            .as_deref()
            .map(collapse_whitespace)
            .filter(|t| !t.is_empty())
            .or_else(|| {
                work.display_name
                    .as_deref()
                    .map(collapse_whitespace)
                    .filter(|t| !t.is_empty())
            });
        let Some(title) = title else {
            continue;
        };

        let content = work
            .abstract_inverted_index
            .as_ref()
            .map(reconstruct_abstract)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                work.primary_location
                    .as_ref()
                    .and_then(|loc| loc.source.as_ref())
                    .and_then(|src| src.display_name.as_deref())
                    .map(collapse_whitespace)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();

        let mut result = RawResult::new(url, title, content, "openalex", Category::Science);
        result.doi = doi;
        result.published = work
            .publication_date
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_string);

        let authors: Vec<String> = work
            .authorships
            .iter()
            .filter_map(|a| {
                a.author
                    .as_ref()
                    .and_then(|au| au.display_name.as_deref())
                    .or(a.raw_author_name.as_deref())
                    .map(collapse_whitespace)
                    .filter(|n| !n.is_empty())
            })
            .collect();
        if !authors.is_empty() {
            result.author = Some(authors.join(", "));
        }

        out.push(result);
    }

    Ok(out)
}

fn reconstruct_abstract(index: &BTreeMap<String, Vec<usize>>) -> String {
    let mut positioned: Vec<(usize, &str)> = Vec::new();
    for (token, positions) in index {
        let word = token.trim();
        if word.is_empty() {
            continue;
        }
        for &pos in positions {
            if pos < MAX_ABSTRACT_WORDS {
                positioned.push((pos, word));
            }
        }
    }
    if positioned.is_empty() {
        return String::new();
    }
    positioned.sort_unstable_by_key(|&(pos, _)| pos);
    positioned.dedup_by_key(|(pos, _)| *pos);

    let mut out = String::new();
    for (_, word) in positioned {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    collapse_whitespace(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_title_falls_back_to_the_display_name() {
        let body = br#"{"results":[{"id":"https://openalex.org/W1","title":"","display_name":"Real Title"}]}"#;
        let rows = parse_response(body).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Real Title");
    }
    use std::time::Duration;

    const FIXTURE: &[u8] = include_bytes!("../../../tests/fixtures/openalex/response.json");

    #[test]
    fn metadata_matches_science_contract() {
        let engine = OpenAlex;
        assert_eq!(engine.id(), "openalex");
        assert_eq!(engine.categories(), &[Category::Science]);
        assert!(!engine.needs_key());
    }

    #[test]
    fn parses_recorded_openalex_fixture_and_reconstructs_abstract() {
        let results = parse_response(FIXTURE).expect("valid OpenAlex fixture");
        assert_eq!(results.len(), 2);

        let first = &results[0];
        assert_eq!(first.url, "https://doi.org/10.1088/0034-4885/76/7/076001");
        assert_eq!(first.title, "Quantum error correction for beginners");
        assert_eq!(
            first.content,
            "Quantum error correction (QEC) and fault-tolerant quantum computation represent one of the most vital theoretical aspects of quantum information processing. It was well known"
        );
        assert_eq!(first.published.as_deref(), Some("2013-06-20"));
        assert_eq!(first.author.as_deref(), Some("Researcher 1A"));
        assert_eq!(first.doi.as_deref(), Some("10.1088/0034-4885/76/7/076001"));
    }

    #[test]
    fn builds_select_filter_and_optional_api_key_params() {
        let mut keys = BTreeMap::new();
        keys.insert("openalex".into(), "oa-key-123".into());
        let ctx = EngineCtx::new(keys).expect("context");
        let q = Query {
            q: "fault tolerance".into(),
            categories: vec![Category::Science],
            language: "auto".into(),
            time_range: Some("week".into()),
            pageno: 4,
        };
        let fixed_now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_800_000);
        let req = build_request(&q, &ctx, fixed_now)
            .expect("request")
            .expect("some")
            .build()
            .expect("built");

        let params: BTreeMap<String, String> = req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(params.get("page").map(String::as_str), Some("4"));
        assert_eq!(params.get("per-page").map(String::as_str), Some("10"));
        assert_eq!(params.get("api_key").map(String::as_str), Some("oa-key-123"));
        assert!(
            params
                .get("filter")
                .is_some_and(|f| f.starts_with("from_publication_date:"))
        );
    }

    #[test]
    fn classifies_openalex_http_200_error_envelopes() {
        let refused = br#"{"error":"Rate limit exceeded","message":"Too many requests per day"}"#;
        assert_eq!(
            parse_response(refused),
            Err(EngineError::Refused { retry_after: None })
        );

        let bad_query = br#"{"error":"Invalid query parameters","message":"Unknown filter field"}"#;
        assert!(matches!(
            parse_response(bad_query),
            Err(EngineError::Parse(msg)) if msg.contains("Unknown filter field")
        ));
    }

    #[test]
    fn reconstruct_abstract_orders_words_and_skips_blank_or_far_positions() {
        let mut idx: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        idx.insert("world".into(), vec![1, 3]);
        idx.insert("hello".into(), vec![0]);
        idx.insert("  ".into(), vec![2]);
        idx.insert("late".into(), vec![MAX_ABSTRACT_WORDS]);
        assert_eq!(reconstruct_abstract(&idx), "hello world world");

        assert_eq!(reconstruct_abstract(&BTreeMap::new()), "");
        let mut only_far = BTreeMap::new();
        only_far.insert("x".to_string(), vec![MAX_ABSTRACT_WORDS + 5]);
        assert_eq!(reconstruct_abstract(&only_far), "");
    }

    #[test]
    fn reconstruct_abstract_keeps_one_word_per_colliding_position() {
        let mut idx: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        idx.insert("a".into(), vec![0, 1]);
        idx.insert("b".into(), vec![1, 2]);
        let out = reconstruct_abstract(&idx);
        assert_eq!(out.split(' ').count(), 3, "{out}");
        assert!(out.starts_with("a ") && out.ends_with(" b"), "{out}");
    }
}
