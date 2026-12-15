//! NCBI PubMed E-utilities adapter (`https://www.ncbi.nlm.nih.gov/books/NBK25499/`).

use super::{
    MAX_OFFSET, PAGE_SIZE, clean_doi, collapse_whitespace, page_offset, send_checked,
    since_date_utc, xml,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use std::{collections::BTreeMap, time::SystemTime};

const ESEARCH_ENDPOINT: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esearch.fcgi";
const EFETCH_ENDPOINT: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/efetch.fcgi";

pub struct PubMed;

#[async_trait]
impl Engine for PubMed {
    fn id(&self) -> &'static str {
        "pubmed"
    }

    fn categories(&self) -> &'static [Category] {
        &[Category::Science]
    }

    fn needs_key(&self) -> bool {
        false
    }

    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(esearch_req) = build_esearch_request(q, ctx, SystemTime::now())? else {
            return Ok(Vec::new());
        };
        let esearch_bytes = send_checked(ctx, esearch_req, false).await?;
        let ids = parse_esearch_ids(&esearch_bytes)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        let efetch_req = build_efetch_request(&ids, ctx)?;
        let efetch_bytes = send_checked(ctx, efetch_req, true).await?;
        parse_efetch_xml(&efetch_bytes, &ids)
    }
}

pub(super) fn build_esearch_request(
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

    let mut url = Url::parse(ESEARCH_ENDPOINT)
        .map_err(|_| EngineError::Parse("invalid PubMed esearch endpoint".into()))?;
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("db", "pubmed")
            .append_pair("retmode", "json")
            .append_pair("term", trimmed)
            .append_pair("retstart", &offset.to_string())
            .append_pair("retmax", &PAGE_SIZE.to_string())
            .append_pair("sort", "relevance");
        if let Some((_, days)) = q
            .time_range
            .as_deref()
            .and_then(|tr| since_date_utc(now, tr))
        {
            params
                .append_pair("reldate", &days.to_string())
                .append_pair("datetype", "pdat");
        }
        if let Some(key) = ctx.key("pubmed") {
            params.append_pair("api_key", key);
        }
    }

    Ok(Some(ctx.get(url.as_str())))
}

pub(super) fn build_efetch_request(
    ids: &[String],
    ctx: &EngineCtx,
) -> Result<RequestBuilder, EngineError> {
    let mut url = Url::parse(EFETCH_ENDPOINT)
        .map_err(|_| EngineError::Parse("invalid PubMed efetch endpoint".into()))?;
    {
        let mut params = url.query_pairs_mut();
        params
            .append_pair("db", "pubmed")
            .append_pair("retmode", "xml")
            .append_pair("id", &ids.join(","));
        if let Some(key) = ctx.key("pubmed") {
            params.append_pair("api_key", key);
        }
    }
    Ok(ctx.get(url.as_str()))
}

#[derive(Deserialize)]
struct EsearchEnvelope {
    error: Option<String>,
    esearchresult: Option<EsearchBody>,
}

#[derive(Deserialize)]
struct EsearchBody {
    #[serde(default)]
    idlist: Vec<String>,
    #[serde(rename = "ERROR")]
    error: Option<String>,
}

pub(super) fn parse_esearch_ids(bytes: &[u8]) -> Result<Vec<String>, EngineError> {
    let parsed: EsearchEnvelope = serde_json::from_slice(bytes)
        .map_err(|_| EngineError::Parse("invalid PubMed esearch JSON".into()))?;

    let err_msg = parsed
        .error
        .or_else(|| parsed.esearchresult.as_ref().and_then(|r| r.error.clone()));
    if let Some(msg) = err_msg {
        let lower = msg.to_ascii_lowercase();
        if lower.contains("rate limit") || lower.contains("too many") {
            return Err(EngineError::Refused { retry_after: None });
        }
        return Err(EngineError::Parse(msg));
    }

    let ids = parsed
        .esearchresult
        .map(|r| r.idlist)
        .unwrap_or_default()
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .collect();
    Ok(ids)
}

pub(super) fn parse_efetch_xml(
    bytes: &[u8],
    ordered_ids: &[String],
) -> Result<Vec<RawResult>, EngineError> {
    let body = std::str::from_utf8(bytes)
        .map_err(|_| EngineError::Parse("invalid UTF-8 in PubMed XML".into()))?;
    if !body.contains("<PubmedArticleSet") {
        return Err(EngineError::Parse(
            "missing <PubmedArticleSet> in PubMed response".into(),
        ));
    }

    let mut by_pmid: BTreeMap<String, RawResult> = BTreeMap::new();
    let mut extras: Vec<RawResult> = Vec::new();

    for article_xml in xml::blocks(body, "PubmedArticle") {
        if let Some((pmid, item)) = parse_single_article(article_xml) {
            if ordered_ids.contains(&pmid) {
                by_pmid.insert(pmid, item);
            } else {
                extras.push(item);
            }
        }
    }

    let mut out = Vec::with_capacity(by_pmid.len() + extras.len());
    for id in ordered_ids {
        if let Some(item) = by_pmid.remove(id) {
            out.push(item);
        }
    }
    out.extend(extras);
    Ok(out)
}

fn parse_single_article(article_xml: &str) -> Option<(String, RawResult)> {
    let citation = xml::blocks(article_xml, "MedlineCitation")
        .into_iter()
        .next()?;
    let pmid = xml::first_text(citation, "PMID")?;
    if !pmid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let article = xml::blocks(citation, "Article").into_iter().next()?;
    let title = xml::first_text(article, "ArticleTitle")?;
    let content = extract_abstract(article)
        .or_else(|| {
            xml::blocks(article, "Journal")
                .into_iter()
                .next()
                .and_then(|j| xml::first_text(j, "Title"))
        })
        .unwrap_or_default();

    let url = format!("https://pubmed.ncbi.nlm.nih.gov/{pmid}/");
    let mut result = RawResult::new(url, title, content, "pubmed", Category::Science);
    result.published = extract_pub_date(article);
    result.author = extract_authors(article);
    result.doi = extract_doi(article_xml, article);

    Some((pmid, result))
}

fn extract_abstract(article: &str) -> Option<String> {
    let abs_block = xml::blocks(article, "Abstract").into_iter().next()?;
    let mut parts = Vec::new();
    for (attrs, inner) in xml::tags_with_attrs(abs_block, "AbstractText") {
        let Some(inner_xml) = inner else {
            continue;
        };
        let text = xml::strip_tags_and_decode(inner_xml);
        if text.is_empty() {
            continue;
        }
        if let Some(label) = xml::attr_value(attrs, "Label")
            .map(|l| collapse_whitespace(&l))
            .filter(|l| !l.is_empty())
        {
            parts.push(format!("{label}: {text}"));
        } else {
            parts.push(text);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn extract_authors(article: &str) -> Option<String> {
    let list_block = xml::blocks(article, "AuthorList").into_iter().next()?;
    let mut authors = Vec::new();
    for author in xml::blocks(list_block, "Author") {
        let fore = xml::first_text(author, "ForeName");
        let last = xml::first_text(author, "LastName");
        let name = match (fore, last) {
            (Some(f), Some(l)) => Some(format!("{f} {l}")),
            (None, Some(l)) => Some(l),
            (Some(f), None) => Some(f),
            (None, None) => xml::first_text(author, "CollectiveName"),
        };
        if let Some(n) = name.filter(|s| !s.is_empty()) {
            authors.push(n);
        }
    }
    (!authors.is_empty()).then(|| authors.join(", "))
}

fn extract_pub_date(article: &str) -> Option<String> {
    let pub_date = xml::blocks(article, "PubDate")
        .into_iter()
        .next()
        .or_else(|| xml::blocks(article, "ArticleDate").into_iter().next())?;

    if let Some(year_str) = xml::first_text(pub_date, "Year") {
        let year: u32 = year_str.parse().ok()?;
        let month = xml::first_text(pub_date, "Month").and_then(|m| parse_month(&m));
        let day = xml::first_text(pub_date, "Day")
            .and_then(|d| d.parse::<u32>().ok())
            .filter(|&d| (1..=31).contains(&d));
        return match (month, day) {
            (Some(m), Some(d)) => Some(format!("{year:04}-{m:02}-{d:02}")),
            (Some(m), None) => Some(format!("{year:04}-{m:02}")),
            _ => Some(format!("{year:04}")),
        };
    }

    xml::first_text(pub_date, "MedlineDate").and_then(|md| {
        md.split(|c: char| !c.is_ascii_digit())
            .find(|tok| tok.len() == 4)
            .map(str::to_string)
    })
}

fn parse_month(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if let Ok(num) = trimmed.parse::<u32>() {
        return (1..=12).contains(&num).then_some(num);
    }
    let prefix = trimmed.get(..3)?.to_ascii_lowercase();
    match prefix.as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn extract_doi(article_xml: &str, article: &str) -> Option<String> {
    for pubmed_data in xml::blocks(article_xml, "PubmedData") {
        for (attrs, inner) in xml::tags_with_attrs(pubmed_data, "ArticleId") {
            if xml::attr_value(attrs, "IdType")
                .is_some_and(|t| t.eq_ignore_ascii_case("doi"))
                && let Some(raw) = inner.map(xml::strip_tags_and_decode)
                && let Some(doi) = clean_doi(&raw)
            {
                return Some(doi);
            }
        }
    }
    for (attrs, inner) in xml::tags_with_attrs(article, "ELocationID") {
        if xml::attr_value(attrs, "EIdType")
            .is_some_and(|t| t.eq_ignore_ascii_case("doi"))
            && let Some(raw) = inner.map(xml::strip_tags_and_decode)
            && let Some(doi) = clean_doi(&raw)
        {
            return Some(doi);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const ESEARCH_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/pubmed/esearch.json");
    const EFETCH_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/pubmed/efetch.xml");

    #[test]
    fn metadata_matches_science_contract() {
        let engine = PubMed;
        assert_eq!(engine.id(), "pubmed");
        assert_eq!(engine.categories(), &[Category::Science]);
        assert!(!engine.needs_key());
    }

    #[test]
    fn parses_recorded_esearch_and_efetch_fixtures() {
        let ids = parse_esearch_ids(ESEARCH_FIXTURE).expect("valid esearch JSON");
        assert_eq!(ids, vec!["36002485", "36949196"]);

        let results = parse_efetch_xml(EFETCH_FIXTURE, &ids).expect("valid efetch XML");
        assert_eq!(results.len(), 2);

        let first = &results[0];
        assert_eq!(first.url, "https://pubmed.ncbi.nlm.nih.gov/36002485/");
        assert_eq!(
            first.title,
            "Quantum error correction with silicon spin qubits."
        );
        assert!(
            first
                .content
                .starts_with("Future large-scale quantum computers will rely")
        );
        assert_eq!(first.engine, "pubmed");
        assert_eq!(first.published.as_deref(), Some("2022-08"));
        assert_eq!(
            first.author.as_deref(),
            Some("Research Investigator11, Research Investigator12")
        );
        assert_eq!(first.doi.as_deref(), Some("10.1038/s41586-022-04986-6"));

        let second = &results[1];
        assert_eq!(second.url, "https://pubmed.ncbi.nlm.nih.gov/36949196/");
        assert_eq!(second.published.as_deref(), Some("2023-04"));
        assert_eq!(second.doi.as_deref(), Some("10.1038/s41586-023-05782-6"));
    }

    #[test]
    fn maps_eutils_json_rate_limit_error_to_refused() {
        let rate_limited = br#"{"error":"API rate limit exceeded","count":"3"}"#;
        assert_eq!(
            parse_esearch_ids(rate_limited),
            Err(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn builds_esearch_and_efetch_requests_with_optional_key() {
        let mut keys = BTreeMap::new();
        keys.insert("pubmed".into(), "ncbi-key".into());
        let ctx = EngineCtx::new(keys).expect("context");
        let q = Query {
            q: "silicon spin qubits".into(),
            categories: vec![Category::Science],
            language: "auto".into(),
            time_range: Some("month".into()),
            pageno: 2,
        };
        let fixed_now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_800_000);
        let search_req = build_esearch_request(&q, &ctx, fixed_now)
            .expect("esearch")
            .expect("some")
            .build()
            .expect("built");
        let params: BTreeMap<String, String> = search_req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(params.get("retstart").map(String::as_str), Some("10"));
        assert_eq!(params.get("reldate").map(String::as_str), Some("30"));
        assert_eq!(params.get("datetype").map(String::as_str), Some("pdat"));
        assert_eq!(params.get("api_key").map(String::as_str), Some("ncbi-key"));

        let fetch_req = build_efetch_request(&["36002485".into(), "36949196".into()], &ctx)
            .expect("efetch")
            .build()
            .expect("built");
        let fetch_params: BTreeMap<String, String> = fetch_req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            fetch_params.get("id").map(String::as_str),
            Some("36002485,36949196")
        );
        assert_eq!(
            fetch_params.get("api_key").map(String::as_str),
            Some("ncbi-key")
        );
    }
}
