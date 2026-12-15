//! NCBI PubMed E-utilities adapter (`https://www.ncbi.nlm.nih.gov/books/NBK25499/`).
//!
//! Dispatches `esearch.fcgi` and `efetch.fcgi` through the shared per-provider
//! pacer so both requests honor the I4 ten-second minimum interval for `pubmed`.

use super::{
    ExpectedEnvelope, MAX_OFFSET, PAGE_SIZE, ProviderPacer, check_refusal_body,
    classify_api_error_message, clean_doi, collapse_whitespace, global_pacer, page_offset,
    since_date_utc, xml,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::{RequestBuilder, Url};
use serde::Deserialize;
use std::{collections::BTreeMap, future::Future, time::SystemTime};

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
        execute_paced_search(
            q,
            ctx,
            global_pacer(),
            SystemTime::now(),
            |request| ctx.send(request),
        )
        .await
    }
}

pub(super) async fn execute_paced_search<F, Fut>(
    q: &Query,
    ctx: &EngineCtx,
    pacer: &ProviderPacer,
    now: SystemTime,
    mut transport: F,
) -> Result<Vec<RawResult>, EngineError>
where
    F: FnMut(RequestBuilder) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, EngineError>>,
{
    let Some(esearch_req) = build_esearch_request(q, ctx, now)? else {
        return Ok(Vec::new());
    };
    if ctx.airgapped() {
        return Err(EngineError::Refused { retry_after: None });
    }
    pacer.acquire("pubmed").await;
    let esearch_bytes = transport(esearch_req).await?;
    check_refusal_body(&esearch_bytes, ExpectedEnvelope::Json)?;
    let ids = parse_esearch_ids(&esearch_bytes)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let efetch_req = build_efetch_request(&ids, ctx)?;
    if ctx.airgapped() {
        return Err(EngineError::Refused { retry_after: None });
    }
    pacer.acquire("pubmed").await;
    let efetch_bytes = transport(efetch_req).await?;
    check_refusal_body(&efetch_bytes, ExpectedEnvelope::PubmedArticleSet)?;
    parse_efetch_xml(&efetch_bytes, &ids)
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
        return Err(classify_api_error_message(&msg));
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
        if let Some(err) = xml::first_text(body, "ERROR") {
            return Err(classify_api_error_message(&err));
        }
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

    if by_pmid.is_empty()
        && extras.is_empty()
        && let Some(err_block) = xml::blocks(body, "ErrorList").into_iter().next()
    {
        let err_msg = xml::strip_tags_and_decode(err_block);
        if !err_msg.is_empty() {
            return Err(classify_api_error_message(&err_msg));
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
    use std::{
        pin::pin,
        sync::{Arc, Mutex},
        task::{Context, Poll, Wake, Waker},
        thread::{self, Thread},
        time::{Duration, Instant},
    };

    const ESEARCH_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/pubmed/esearch.json");
    const EFETCH_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/pubmed/efetch.xml");

    struct ThreadParkWaker(Thread);
    impl Wake for ThreadParkWaker {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }

    fn block_on<F: Future>(fut: F) -> F::Output {
        let waker = Waker::from(Arc::new(ThreadParkWaker(thread::current())));
        let mut cx = Context::from_waker(&waker);
        let mut pinned = pin!(fut);
        loop {
            match pinned.as_mut().poll(&mut cx) {
                Poll::Ready(val) => return val,
                Poll::Pending => thread::park_timeout(Duration::from_millis(100)),
            }
        }
    }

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
        let bad_query = br#"{"esearchresult":{"ERROR":"Invalid db name"}}"#;
        assert!(matches!(
            parse_esearch_ids(bad_query),
            Err(EngineError::Parse(msg)) if msg.contains("Invalid db name")
        ));

        let efetch_rate_limited =
            b"<?xml version=\"1.0\"?><eFetchResult><ERROR>API rate limit exceeded</ERROR></eFetchResult>";
        assert_eq!(
            parse_efetch_xml(efetch_rate_limited, &["36002485".into()]),
            Err(EngineError::Refused { retry_after: None })
        );
        let efetch_bad_uid =
            b"<?xml version=\"1.0\"?><eFetchResult><ERROR>Invalid uid 99999999999</ERROR></eFetchResult>";
        assert!(matches!(
            parse_efetch_xml(efetch_bad_uid, &["36002485".into()]),
            Err(EngineError::Parse(msg)) if msg.contains("Invalid uid")
        ));
    }

    #[test]
    fn paces_esearch_and_efetch_requests_through_shared_provider_pacer() {
        assert_eq!(global_pacer().interval(), Duration::from_secs(10));
        if EngineCtx::new(BTreeMap::new())
            .expect("ctx")
            .airgapped()
        {
            return;
        }

        let ctx = EngineCtx::new(BTreeMap::new()).expect("context");
        let q = Query {
            q: "quantum error correction".into(),
            categories: vec![Category::Science],
            language: "auto".into(),
            time_range: None,
            pageno: 1,
        };
        let min_gap = Duration::from_millis(45);
        let pacer = ProviderPacer::new(min_gap);
        let dispatches: Arc<Mutex<Vec<(String, Instant)>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&dispatches);

        let results = block_on(execute_paced_search(
            &q,
            &ctx,
            &pacer,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_800_000),
            move |req_builder| {
                let req = req_builder.build().expect("valid request");
                let path = req.url().path().to_string();
                recorded
                    .lock()
                    .expect("mutex")
                    .push((path.clone(), Instant::now()));
                async move {
                    if path.ends_with("esearch.fcgi") {
                        Ok(ESEARCH_FIXTURE.to_vec())
                    } else {
                        Ok(EFETCH_FIXTURE.to_vec())
                    }
                }
            },
        ))
        .expect("paced two-step search succeeds");

        assert_eq!(results.len(), 2);
        let calls = dispatches.lock().expect("mutex");
        assert_eq!(calls.len(), 2);
        assert!(calls[0].0.ends_with("esearch.fcgi"));
        assert!(calls[1].0.ends_with("efetch.fcgi"));
        let elapsed = calls[1].1.saturating_duration_since(calls[0].1);
        assert!(
            elapsed >= min_gap,
            "EFetch must wait for provider pacer interval (elapsed {elapsed:?} < {min_gap:?})"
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
