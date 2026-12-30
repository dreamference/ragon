//! Semantic Scholar Academic Graph API adapter (`https://api.semanticscholar.org/api-docs/graph`).

use super::{
    ExpectedEnvelope, PAGE_SIZE, classify_api_error_message, clean_doi,
    collapse_whitespace, page_offset, send_checked, since_date_utc, valid_http_url,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use std::time::SystemTime;

const ENDPOINT: &str = "https://api.semanticscholar.org/graph/v1/paper/search";
const FIELDS: &str = "paperId,url,title,abstract,year,publicationDate,authors,externalIds,venue";

pub struct SemanticScholar;

#[async_trait]
impl Engine for SemanticScholar {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "semantic scholar"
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
    // The API refuses a window past offset + limit = 1000.
    if offset + u64::from(PAGE_SIZE) > 1000 {
        return Ok(None);
    }

    let mut url = Url::parse(ENDPOINT)
        .map_err(|_| EngineError::Parse("invalid Semantic Scholar endpoint".into()))?;
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("query", trimmed)
            .append_pair("offset", &offset.to_string())
            .append_pair("limit", &PAGE_SIZE.to_string())
            .append_pair("fields", FIELDS);
        if let Some((since_iso, _)) = q
            .time_range
            .as_deref()
            .and_then(|tr| since_date_utc(now, tr))
        {
            params.append_pair("publicationDateOrYear", &format!("{since_iso}:"));
        }
    }

    let mut req = ctx.get(url.as_str());
    if let Some(key) = ctx
        .key("semantic scholar")
        .or_else(|| ctx.key("semantic_scholar"))
    {
        req = req.header("x-api-key", key);
    }
    Ok(Some(req))
}

#[derive(Deserialize)]
struct SearchBatch {
    #[serde(default)]
    data: Option<Vec<PaperItem>>,
    message: Option<String>,
    code: Option<String>,
}

#[derive(Deserialize)]
struct PaperItem {
    #[serde(rename = "paperId")]
    paper_id: Option<String>,
    url: Option<String>,
    title: Option<String>,
    #[serde(rename = "abstract")]
    abstract_text: Option<String>,
    venue: Option<String>,
    year: Option<i32>,
    #[serde(rename = "publicationDate")]
    publication_date: Option<String>,
    #[serde(default)]
    authors: Vec<PaperAuthor>,
    #[serde(rename = "externalIds")]
    external_ids: Option<ExternalIds>,
}

#[derive(Deserialize)]
struct PaperAuthor {
    name: Option<String>,
}

#[derive(Deserialize)]
struct ExternalIds {
    #[serde(rename = "DOI", alias = "doi")]
    doi: Option<String>,
}

pub(super) fn parse_response(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
    let batch: SearchBatch = serde_json::from_slice(bytes)
        .map_err(|_| EngineError::Parse("invalid Semantic Scholar JSON".into()))?;

    if matches!(batch.code.as_deref(), Some("429" | "403" | "401")) {
        return Err(EngineError::Refused { retry_after: None });
    }
    if let Some(msg) = batch.message.as_deref().filter(|_| batch.data.is_none()) {
        return Err(classify_api_error_message(msg));
    }
    let Some(papers) = batch.data else {
        return Err(EngineError::Parse(
            "missing Semantic Scholar data array".into(),
        ));
    };

    let mut out = Vec::new();
    for paper in papers {
        let doi = paper
            .external_ids
            .as_ref()
            .and_then(|ext| ext.doi.as_deref())
            .and_then(clean_doi);

        let url = paper
            .url
            .as_deref()
            .and_then(valid_http_url)
            .or_else(|| {
                paper
                    .paper_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| {
                        !id.is_empty()
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    })
                    .map(|id| format!("https://www.semanticscholar.org/paper/{id}"))
            })
            .or_else(|| {
                doi.as_deref()
                    .and_then(|d| valid_http_url(&format!("https://doi.org/{d}")))
            });
        let Some(url) = url else {
            continue;
        };

        let Some(title) = paper
            .title
            .as_deref()
            .map(collapse_whitespace)
            .filter(|t| !t.is_empty())
        else {
            continue;
        };

        let content = paper
            .abstract_text
            .as_deref()
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                paper
                    .venue
                    .as_deref()
                    .map(collapse_whitespace)
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or_default();

        let mut result = RawResult::new(url, title, content, "semantic scholar", Category::Science);
        result.doi = doi;
        result.published = paper
            .publication_date
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_string)
            .or_else(|| paper.year.filter(|&y| y > 0).map(|y| y.to_string()));

        let authors: Vec<String> = paper
            .authors
            .iter()
            .filter_map(|a| a.name.as_deref())
            .map(collapse_whitespace)
            .filter(|n| !n.is_empty())
            .collect();
        if !authors.is_empty() {
            result.author = Some(authors.join(", "));
        }

        out.push(result);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_past_the_apis_thousand_result_window_is_not_requested() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let q = |pageno| Query {
            q: "x".into(),
            categories: vec![Category::Science],
            language: "auto".into(),
            time_range: None,
            pageno,
        };
        assert!(build_request(&q(100), &ctx, SystemTime::now()).unwrap().is_some());
        assert!(build_request(&q(101), &ctx, SystemTime::now()).unwrap().is_none());
    }
    use std::{collections::BTreeMap, time::Duration};

    const REFUSED_429: &[u8] =
        include_bytes!("../../../tests/fixtures/semantic-scholar/refused_429.json");

    // Official Semantic Scholar Academic Graph OpenAPI `/paper/search` response shape
    // (`PaperRelevanceSearchBatch` / `BasePaper`) for offline parser schema verification.
    // `tests/fixtures/semantic-scholar/refused_429.json` holds the authentic wire capture;
    // live HTTP-200 capture is deferred to the authorized Dec 16 paced run (`rel11-win3-proofs.md`).
    const OPENAPI_DOC_SAMPLE: &[u8] = br#"{
      "total": 1420,
      "offset": 0,
      "next": 2,
      "data": [
        {
          "paperId": "5c5751d45e298cea054f32b392c12c61027d2fe7",
          "url": "https://www.semanticscholar.org/paper/5c5751d45e298cea054f32b392c12c61027d2fe7",
          "title": "Surface codes: Towards practical large-scale quantum computation",
          "abstract": "Surface code quantum error correction achieves high fault-tolerance thresholds using nearest-neighbor two-qubit interactions on a two-dimensional lattice.",
          "venue": "Physical Review A",
          "year": 2012,
          "publicationDate": "2012-09-18",
          "authors": [
            {"authorId": "1000001", "name": "Author 1A"},
            {"authorId": "1000002", "name": "Author 1B"}
          ],
          "externalIds": {
            "DOI": "10.1103/PhysRevA.86.032324",
            "ArXiv": "1208.0928",
            "CorpusId": 119268437
          }
        },
        {
          "paperId": "8f2a9c4b1d3e7f6051a2b3c4d5e6f708192a3b4c",
          "url": "https://www.semanticscholar.org/paper/8f2a9c4b1d3e7f6051a2b3c4d5e6f708192a3b4c",
          "title": "Suppressing quantum errors by scaling a surface code logical qubit",
          "abstract": null,
          "venue": "Nature",
          "year": 2023,
          "publicationDate": "2023-02-22",
          "authors": [
            {"authorId": "1000003", "name": "Quantum AI Collaboration"}
          ],
          "externalIds": {
            "DOI": "10.1038/s41586-022-05434-1",
            "PubMed": "36813892"
          }
        }
      ]
    }"#;

    #[test]
    fn metadata_matches_science_contract() {
        let engine = SemanticScholar;
        assert_eq!(engine.id(), "semantic scholar");
        assert_eq!(engine.categories(), &[Category::Science]);
        assert!(!engine.needs_key());
    }

    #[test]
    fn parses_paper_batch_and_venue_fallback() {
        let results = parse_response(OPENAPI_DOC_SAMPLE).expect("valid Semantic Scholar batch");
        assert_eq!(results.len(), 2);

        let first = &results[0];
        assert_eq!(
            first.url,
            "https://www.semanticscholar.org/paper/5c5751d45e298cea054f32b392c12c61027d2fe7"
        );
        assert_eq!(
            first.title,
            "Surface codes: Towards practical large-scale quantum computation"
        );
        assert!(first.content.starts_with("Surface code quantum error correction"));
        assert_eq!(first.engine, "semantic scholar");
        assert_eq!(first.published.as_deref(), Some("2012-09-18"));
        assert_eq!(first.author.as_deref(), Some("Author 1A, Author 1B"));
        assert_eq!(first.doi.as_deref(), Some("10.1103/PhysRevA.86.032324"));

        let second = &results[1];
        assert_eq!(second.content, "Nature");
        assert_eq!(second.published.as_deref(), Some("2023-02-22"));
        assert_eq!(second.doi.as_deref(), Some("10.1038/s41586-022-05434-1"));
    }

    #[test]
    fn maps_recorded_throttle_payload_to_refused() {
        assert_eq!(
            parse_response(REFUSED_429),
            Err(EngineError::Refused { retry_after: None })
        );
        let bad_query = br#"{"message":"Query parameter limit must be <= 100"}"#;
        assert!(matches!(
            parse_response(bad_query),
            Err(EngineError::Parse(msg)) if msg.contains("limit must be <= 100")
        ));
    }

    #[test]
    fn attaches_optional_api_key_header_and_date_range() {
        let mut keys = BTreeMap::new();
        keys.insert("semantic scholar".into(), "s2-api-key".into());
        let ctx = EngineCtx::new(keys).expect("context");
        let q = Query {
            q: "surface code".into(),
            categories: vec![Category::Science],
            language: "auto".into(),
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
            req.headers().get("x-api-key").and_then(|h| h.to_str().ok()),
            Some("s2-api-key")
        );
        let params: BTreeMap<String, String> = req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(params.get("offset").map(String::as_str), Some("10"));
        assert!(
            params
                .get("publicationDateOrYear")
                .is_some_and(|v| v.ends_with(':'))
        );
    }

    #[test]
    fn url_falls_back_from_given_url_to_paper_id_to_doi_and_else_drops_the_row() {
        let body = br#"{"data":[
            {"url":"javascript:x","paperId":"abc-1_Z","title":"id"},
            {"url":"ftp://x/y","paperId":"a/b","title":"doi","externalIds":{"DOI":"doi:10.1/xyz"}},
            {"paperId":"bad id","title":"dropped"},
            {"url":"https://example.org/p","title":"given"}]}"#;
        let rows = parse_response(body).unwrap();
        let urls: Vec<_> = rows.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://www.semanticscholar.org/paper/abc-1_Z",
                "https://doi.org/10.1/xyz",
                "https://example.org/p",
            ]
        );
        assert_eq!(rows[1].doi.as_deref(), Some("10.1/xyz"));
    }

    #[test]
    fn blank_titles_are_dropped_and_text_whitespace_is_collapsed() {
        let body = br#"{"data":[
            {"paperId":"a","title":"  \n "},
            {"paperId":"b"},
            {"paperId":"c","title":" Two \n words ","abstract":"  one\t two\n","venue":"V"},
            {"paperId":"d","title":"T","abstract":"   ","venue":" Journal \n X "}]}"#;
        let rows = parse_response(body).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Two words");
        assert_eq!(rows[0].content, "one two");
        assert_eq!(rows[1].content, "Journal X");
    }

    #[test]
    fn published_prefers_the_date_then_a_positive_year() {
        let body = br#"{"data":[
            {"paperId":"a","title":"A","publicationDate":" 2020-01-02 ","year":1999},
            {"paperId":"b","title":"B","publicationDate":"  ","year":2015},
            {"paperId":"c","title":"C","year":0},
            {"paperId":"d","title":"D","year":-5},
            {"paperId":"e","title":"E"}]}"#;
        let rows = parse_response(body).unwrap();
        let got: Vec<_> = rows.iter().map(|r| r.published.as_deref()).collect();
        assert_eq!(got, [Some("2020-01-02"), Some("2015"), None, None, None]);
    }

    #[test]
    fn blank_author_names_are_skipped_and_no_authors_leaves_the_field_empty() {
        let body = br#"{"data":[
            {"paperId":"a","title":"A","authors":[{"name":" X \n Y "},{"name":""},{},{"name":"Z"}]},
            {"paperId":"b","title":"B","authors":[{"name":"  "}]},
            {"paperId":"c","title":"C"}]}"#;
        let rows = parse_response(body).unwrap();
        assert_eq!(rows[0].author.as_deref(), Some("X Y, Z"));
        assert_eq!(rows[1].author, None);
        assert_eq!(rows[2].author, None);
    }

    #[test]
    fn error_envelopes_and_malformed_bodies_are_classified() {
        for code in ["401", "403", "429"] {
            let body = format!(r#"{{"code":"{code}","message":"Forbidden"}}"#);
            assert_eq!(
                parse_response(body.as_bytes()),
                Err(EngineError::Refused { retry_after: None }),
                "{code}"
            );
        }
        assert!(matches!(parse_response(b"{}"), Err(EngineError::Parse(m)) if m.contains("data")));
        assert!(matches!(parse_response(b"<html>"), Err(EngineError::Parse(_))));
        // A message next to a data array is not an error.
        let ok = parse_response(br#"{"message":"note","data":[]}"#).unwrap();
        assert!(ok.is_empty());
    }
}
