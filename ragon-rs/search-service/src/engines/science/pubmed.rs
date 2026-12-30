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
#[cfg(test)]
use std::sync::Arc;
use std::{borrow::Cow, collections::BTreeMap, future::Future, time::SystemTime};

const ESEARCH_ENDPOINT: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/esearch.fcgi";
const EFETCH_ENDPOINT: &str = "https://eutils.ncbi.nlm.nih.gov/entrez/eutils/efetch.fcgi";

pub struct PubMed {
    esearch_endpoint: Cow<'static, str>,
    efetch_endpoint: Cow<'static, str>,
    #[cfg(test)]
    test_pacer: Option<Arc<ProviderPacer>>,
}

impl Default for PubMed {
    fn default() -> Self {
        Self::new()
    }
}

impl PubMed {
    pub fn new() -> Self {
        Self {
            esearch_endpoint: Cow::Borrowed(ESEARCH_ENDPOINT),
            efetch_endpoint: Cow::Borrowed(EFETCH_ENDPOINT),
            #[cfg(test)]
            test_pacer: None,
        }
    }

    #[cfg(test)]
    #[allow(dead_code)]
    fn with_endpoints_and_pacer(
        esearch_endpoint: String,
        efetch_endpoint: String,
        pacer: Arc<ProviderPacer>,
    ) -> Self {
        Self {
            esearch_endpoint: Cow::Owned(esearch_endpoint),
            efetch_endpoint: Cow::Owned(efetch_endpoint),
            test_pacer: Some(pacer),
        }
    }
}

#[async_trait]
impl Engine for PubMed {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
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
        #[cfg(test)]
        let pacer: &ProviderPacer = self
            .test_pacer
            .as_deref()
            .unwrap_or_else(|| global_pacer());
        #[cfg(not(test))]
        let pacer: &ProviderPacer = global_pacer();

        execute_paced_search_at(
            q,
            ctx,
            pacer,
            SystemTime::now(),
            &self.esearch_endpoint,
            &self.efetch_endpoint,
            |request| ctx.send(request),
        )
        .await
    }
}

#[cfg(test)]
pub(super) async fn execute_paced_search<F, Fut>(
    q: &Query,
    ctx: &EngineCtx,
    pacer: &ProviderPacer,
    now: SystemTime,
    transport: F,
) -> Result<Vec<RawResult>, EngineError>
where
    F: FnMut(RequestBuilder) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, EngineError>>,
{
    execute_paced_search_at(
        q,
        ctx,
        pacer,
        now,
        ESEARCH_ENDPOINT,
        EFETCH_ENDPOINT,
        transport,
    )
    .await
}

pub(super) async fn execute_paced_search_at<F, Fut>(
    q: &Query,
    ctx: &EngineCtx,
    pacer: &ProviderPacer,
    now: SystemTime,
    esearch_endpoint: &str,
    efetch_endpoint: &str,
    mut transport: F,
) -> Result<Vec<RawResult>, EngineError>
where
    F: FnMut(RequestBuilder) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, EngineError>>,
{
    let Some(esearch_req) = build_esearch_request_at(esearch_endpoint, q, ctx, now)? else {
        return Ok(Vec::new());
    };
    if ctx.airgapped() {
        return Err(EngineError::Refused { retry_after: None });
    }
    pacer.acquire("pubmed").await;
    let esearch_result = transport(esearch_req).await;
    pacer.note_completed("pubmed");
    let esearch_bytes = esearch_result?;
    check_refusal_body(&esearch_bytes, ExpectedEnvelope::Json)?;
    let ids = parse_esearch_ids(&esearch_bytes)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let efetch_req = build_efetch_request_at(efetch_endpoint, &ids, ctx)?;
    if ctx.airgapped() {
        return Err(EngineError::Refused { retry_after: None });
    }
    pacer.acquire("pubmed").await;
    let efetch_bytes = transport(efetch_req).await?;
    check_refusal_body(&efetch_bytes, ExpectedEnvelope::PubmedArticleSet)?;
    parse_efetch_xml(&efetch_bytes, &ids)
}

#[cfg(test)]
pub(super) fn build_esearch_request(
    q: &Query,
    ctx: &EngineCtx,
    now: SystemTime,
) -> Result<Option<RequestBuilder>, EngineError> {
    build_esearch_request_at(ESEARCH_ENDPOINT, q, ctx, now)
}

fn build_esearch_request_at(
    endpoint: &str,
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

    let mut url = Url::parse(endpoint)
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

#[cfg(test)]
pub(super) fn build_efetch_request(
    ids: &[String],
    ctx: &EngineCtx,
) -> Result<RequestBuilder, EngineError> {
    build_efetch_request_at(EFETCH_ENDPOINT, ids, ctx)
}

fn build_efetch_request_at(
    endpoint: &str,
    ids: &[String],
    ctx: &EngineCtx,
) -> Result<RequestBuilder, EngineError> {
    let mut url = Url::parse(endpoint)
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
        // The reference list holds the DOIs of cited papers, not of this article.
        let pubmed_data = pubmed_data
            .split("<ReferenceList")
            .next()
            .unwrap_or(pubmed_data);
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

    #[test]
    fn a_cited_papers_doi_in_the_reference_list_is_not_the_articles_doi() {
        let xml = br#"<PubmedArticleSet><PubmedArticle><MedlineCitation><PMID>1</PMID><Article><ArticleTitle>T</ArticleTitle><ELocationID EIdType="doi">10.1/own</ELocationID></Article></MedlineCitation><PubmedData><ArticleIdList><ArticleId IdType="pubmed">1</ArticleId></ArticleIdList><ReferenceList><Reference><ArticleIdList><ArticleId IdType="doi">10.9/cited</ArticleId></ArticleIdList></Reference></ReferenceList></PubmedData></PubmedArticle></PubmedArticleSet>"#;
        let rows = parse_efetch_xml(xml, &["1".to_string()]).unwrap();
        assert_eq!(rows[0].doi.as_deref(), Some("10.1/own"));
    }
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
        let engine = PubMed::new();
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

#[allow(unexpected_cfgs)]
#[cfg(all(test, engine_science))]
mod integrated_router_tests {
    use super::super::MIN_PROVIDER_INTERVAL;
    use super::*;
    use crate::core::router;
    use axum::{http::StatusCode, routing::get};
    use serde_json::{Value, json};
    use std::{
        net::Ipv4Addr,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    const ESEARCH_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/pubmed/esearch.json");
    const EFETCH_FIXTURE: &[u8] =
        include_bytes!("../../../tests/fixtures/pubmed/efetch.xml");

    #[tokio::test]
    async fn pubmed_completes_ten_second_paced_esearch_and_efetch_through_core_router_gate() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("loopback listener");
        let addr = listener.local_addr().expect("local addr");

        let dispatches: Arc<Mutex<Vec<(&'static str, Instant)>>> = Arc::new(Mutex::new(Vec::new()));
        let esearch_log = Arc::clone(&dispatches);
        let efetch_log = Arc::clone(&dispatches);

        let engine = PubMed::with_endpoints_and_pacer(
            format!("http://{addr}/entrez/eutils/esearch.fcgi"),
            format!("http://{addr}/entrez/eutils/efetch.fcgi"),
            Arc::new(ProviderPacer::new(MIN_PROVIDER_INTERVAL)),
        );

        let app = router(
            vec![Box::new(engine)],
            EngineCtx::new(BTreeMap::new()).expect("ctx"),
        )
        .expect("router")
        .route(
            "/entrez/eutils/esearch.fcgi",
            get(move || {
                let log = Arc::clone(&esearch_log);
                async move {
                    log.lock().expect("log").push(("esearch", Instant::now()));
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        ESEARCH_FIXTURE,
                    )
                }
            }),
        )
        .route(
            "/entrez/eutils/efetch.fcgi",
            get(move || {
                let log = Arc::clone(&efetch_log);
                async move {
                    log.lock().expect("log").push(("efetch", Instant::now()));
                    (
                        StatusCode::OK,
                        [("content-type", "application/xml")],
                        EFETCH_FIXTURE,
                    )
                }
            }),
        );

        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("client");

        let reply: Value = client
            .get(format!("http://{addr}/search"))
            .query(&[
                ("q", "quantum error correction"),
                ("categories", "science"),
                ("engines", "pubmed"),
                ("format", "json"),
            ])
            .send()
            .await
            .expect("search response")
            .error_for_status()
            .expect("200 OK")
            .json()
            .await
            .expect("search JSON");

        assert_eq!(
            reply["unresponsive_engines"],
            json!([]),
            "PubMed 10 s paced ESearch+EFetch must succeed within core gate's 25 s budget"
        );
        let results = reply["results"].as_array().expect("results array");
        assert_eq!(results.len(), 2);
        assert_eq!(
            results[0]["url"],
            json!("https://pubmed.ncbi.nlm.nih.gov/36002485/")
        );
        assert_eq!(
            results[0]["title"],
            json!("Quantum error correction with silicon spin qubits.")
        );
        assert_eq!(results[0]["engines"], json!(["pubmed"]));
        assert_eq!(results[0]["publishedDate"], json!("2022-08"));
        assert_eq!(
            results[1]["url"],
            json!("https://pubmed.ncbi.nlm.nih.gov/36949196/")
        );

        {
            let calls = dispatches.lock().expect("log");
            assert_eq!(
                calls.len(),
                2,
                "core gate must not time out at 8 s or retry ESearch"
            );
            assert_eq!(calls[0].0, "esearch");
            assert_eq!(calls[1].0, "efetch");
            let gap = calls[1].1.saturating_duration_since(calls[0].1);
            assert!(
                gap >= MIN_PROVIDER_INTERVAL,
                "real-path ESearch->EFetch gap ({gap:?}) must honor 10 s I4 minimum"
            );
        }

        let config: Value = client
            .get(format!("http://{addr}/config"))
            .send()
            .await
            .expect("config response")
            .error_for_status()
            .expect("config 200")
            .json()
            .await
            .expect("config JSON");
        assert_eq!(config["engines"][0]["name"], json!("pubmed"));
        assert_eq!(config["engines"][0]["state"], json!("ready"));

        server.abort();
    }

    #[tokio::test]
    async fn pubmed_http_200_rate_limit_suspends_engine_in_core_router_gate() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("loopback listener");
        let addr = listener.local_addr().expect("local addr");
        let esearch_calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&esearch_calls);

        let engine = PubMed::with_endpoints_and_pacer(
            format!("http://{addr}/entrez/eutils/esearch.fcgi"),
            format!("http://{addr}/entrez/eutils/efetch.fcgi"),
            Arc::new(ProviderPacer::new(MIN_PROVIDER_INTERVAL)),
        );

        let app = router(
            vec![Box::new(engine)],
            EngineCtx::new(BTreeMap::new()).expect("ctx"),
        )
        .expect("router")
        .route(
            "/entrez/eutils/esearch.fcgi",
            get(move || {
                let count = Arc::clone(&observed);
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        r#"{"error":"API rate limit exceeded","count":"3"}"#,
                    )
                }
            }),
        );

        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().expect("client");

        for query in ["quantum error correction", "stabilizer codes"] {
            let reply: Value = client
                .get(format!("http://{addr}/search"))
                .query(&[
                    ("q", query),
                    ("categories", "science"),
                    ("engines", "pubmed"),
                    ("format", "json"),
                ])
                .send()
                .await
                .expect("response")
                .error_for_status()
                .expect("200")
                .json()
                .await
                .expect("json");
            assert_eq!(
                reply["unresponsive_engines"],
                json!([["pubmed", "Suspended: access denied"]])
            );
            assert_eq!(esearch_calls.load(Ordering::SeqCst), 1);
        }

        server.abort();
    }

    fn article(pmid: &str, body: &str) -> String {
        format!(
            "<PubmedArticle><MedlineCitation><PMID>{pmid}</PMID><Article>{body}</Article>\
             </MedlineCitation></PubmedArticle>"
        )
    }

    #[test]
    fn parse_month_accepts_numbers_and_names_and_rejects_the_rest() {
        assert_eq!(parse_month("3"), Some(3));
        assert_eq!(parse_month(" 12 "), Some(12));
        assert_eq!(parse_month("0"), None);
        assert_eq!(parse_month("13"), None);
        assert_eq!(parse_month("Sep"), Some(9));
        assert_eq!(parse_month("DECEMBER"), Some(12));
        assert_eq!(parse_month("Foo"), None);
        assert_eq!(parse_month("Ja"), None);
    }

    #[test]
    fn pub_date_degrades_from_full_to_year_and_reads_medline_date() {
        let full = "<PubDate><Year>2021</Year><Month>Mar</Month><Day>5</Day></PubDate>";
        assert_eq!(extract_pub_date(full).as_deref(), Some("2021-03-05"));
        let no_day = "<PubDate><Year>2021</Year><Month>7</Month></PubDate>";
        assert_eq!(extract_pub_date(no_day).as_deref(), Some("2021-07"));
        let bad_day = "<PubDate><Year>2021</Year><Month>7</Month><Day>40</Day></PubDate>";
        assert_eq!(extract_pub_date(bad_day).as_deref(), Some("2021-07"));
        let day_no_month = "<PubDate><Year>2021</Year><Day>5</Day></PubDate>";
        assert_eq!(extract_pub_date(day_no_month).as_deref(), Some("2021"));
        let bad_month = "<PubDate><Year>2021</Year><Month>Zzz</Month><Day>5</Day></PubDate>";
        assert_eq!(extract_pub_date(bad_month).as_deref(), Some("2021"));
        let medline = "<PubDate><MedlineDate>1998 Dec-1999 Jan</MedlineDate></PubDate>";
        assert_eq!(extract_pub_date(medline).as_deref(), Some("1998"));
        let article_date = "<ArticleDate><Year>2019</Year><Month>01</Month></ArticleDate>";
        assert_eq!(extract_pub_date(article_date).as_deref(), Some("2019-01"));
        assert_eq!(extract_pub_date("<PubDate><Year>abc</Year></PubDate>"), None);
        assert_eq!(extract_pub_date("<Article></Article>"), None);
    }

    #[test]
    fn authors_fall_back_to_last_fore_or_collective_name() {
        let xml = "<AuthorList>\
            <Author><ForeName>Ada</ForeName><LastName>Lovelace</LastName></Author>\
            <Author><LastName>Turing</LastName></Author>\
            <Author><ForeName>Plato</ForeName></Author>\
            <Author><CollectiveName>The Group</CollectiveName></Author>\
            <Author></Author></AuthorList>";
        assert_eq!(
            extract_authors(xml).as_deref(),
            Some("Ada Lovelace, Turing, Plato, The Group")
        );
        assert_eq!(extract_authors("<AuthorList></AuthorList>"), None);
        assert_eq!(extract_authors("<Article></Article>"), None);
    }

    #[test]
    fn abstract_joins_labelled_sections_and_skips_empty_ones() {
        let xml = "<Abstract>\
            <AbstractText Label=\"BACKGROUND\">Known &amp; unknown.</AbstractText>\
            <AbstractText Label=\"  \">Plain.</AbstractText>\
            <AbstractText></AbstractText>\
            <AbstractText Label=\"RESULTS\">It <i>works</i>.</AbstractText></Abstract>";
        assert_eq!(
            extract_abstract(xml).as_deref(),
            Some("BACKGROUND: Known & unknown. Plain. RESULTS: It works.")
        );
        assert_eq!(extract_abstract("<Abstract><AbstractText/></Abstract>"), None);
        assert_eq!(extract_abstract("<Article></Article>"), None);
    }

    #[test]
    fn doi_prefers_pubmed_data_then_elocation_and_rejects_invalid() {
        let both = "<PubmedArticle><Article>\
            <ELocationID EIdType=\"doi\">10.2/elocation</ELocationID></Article>\
            <PubmedData><ArticleIdList>\
            <ArticleId IdType=\"pubmed\">123</ArticleId>\
            <ArticleId IdType=\"doi\">https://doi.org/10.1/pubmeddata</ArticleId>\
            </ArticleIdList></PubmedData></PubmedArticle>";
        let art = xml::blocks(both, "Article").into_iter().next().unwrap();
        assert_eq!(extract_doi(both, art).as_deref(), Some("10.1/pubmeddata"));

        let only_eloc = "<PubmedArticle><Article>\
            <ELocationID EIdType=\"pii\">S123</ELocationID>\
            <ELocationID EIdType=\"DOI\">doi:10.2/elocation</ELocationID></Article>\
            </PubmedArticle>";
        let art = xml::blocks(only_eloc, "Article").into_iter().next().unwrap();
        assert_eq!(extract_doi(only_eloc, art).as_deref(), Some("10.2/elocation"));

        let junk = "<PubmedArticle><Article>\
            <ELocationID EIdType=\"doi\">not a doi</ELocationID></Article></PubmedArticle>";
        let art = xml::blocks(junk, "Article").into_iter().next().unwrap();
        assert_eq!(extract_doi(junk, art), None);
    }

    #[test]
    fn efetch_orders_by_requested_ids_appends_extras_and_drops_bad_pmids() {
        let body = format!(
            "<PubmedArticleSet>{}{}{}{}{}</PubmedArticleSet>",
            article("22", "<ArticleTitle>Second</ArticleTitle>"),
            article("11", "<ArticleTitle>First</ArticleTitle>"),
            article("99", "<ArticleTitle>Extra</ArticleTitle>"),
            article("x1", "<ArticleTitle>Bad pmid</ArticleTitle>"),
            article("33", "<Journal><Title>No title</Title></Journal>"),
        );
        let ids = vec!["11".to_string(), "22".to_string(), "33".to_string()];
        let out = parse_efetch_xml(body.as_bytes(), &ids).unwrap();
        let titles: Vec<&str> = out.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["First", "Second", "Extra"]);
        assert_eq!(out[0].url, "https://pubmed.ncbi.nlm.nih.gov/11/");
    }

    #[test]
    fn efetch_content_falls_back_to_journal_title_without_abstract() {
        let body = format!(
            "<PubmedArticleSet>{}</PubmedArticleSet>",
            article(
                "5",
                "<Journal><Title>Journal of Tests</Title></Journal>\
                 <ArticleTitle>T</ArticleTitle>"
            )
        );
        let out = parse_efetch_xml(body.as_bytes(), &["5".to_string()]).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].content, "Journal of Tests");
    }

    #[test]
    fn efetch_rejects_non_utf8_missing_set_and_error_bodies() {
        assert!(matches!(
            parse_efetch_xml(&[0xff, 0xfe], &[]),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            parse_efetch_xml(b"<html>nope</html>", &[]),
            Err(EngineError::Parse(_))
        ));
        let rate = b"<eFetchResult><ERROR>API rate limit exceeded</ERROR></eFetchResult>";
        assert!(!matches!(
            parse_efetch_xml(rate, &[]),
            Ok(_) | Err(EngineError::Parse(_))
        ));
        let listed = b"<PubmedArticleSet><ErrorList><PMID>1</PMID>\
            <Reason>too many requests</Reason></ErrorList></PubmedArticleSet>";
        assert!(!matches!(
            parse_efetch_xml(listed, &[]),
            Ok(_) | Err(EngineError::Parse(_))
        ));
        let empty = parse_efetch_xml(b"<PubmedArticleSet></PubmedArticleSet>", &[]).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn esearch_keeps_only_numeric_ids_and_surfaces_errors() {
        let ok = br#"{"esearchresult":{"idlist":[" 12 ","","ab3","45","6.7"]}}"#;
        assert_eq!(parse_esearch_ids(ok).unwrap(), ["12", "45"]);
        assert!(parse_esearch_ids(br#"{}"#).unwrap().is_empty());
        assert!(matches!(
            parse_esearch_ids(b"not json"),
            Err(EngineError::Parse(_))
        ));
        let top = br#"{"error":"rate limit exceeded"}"#;
        assert!(!matches!(
            parse_esearch_ids(top),
            Ok(_) | Err(EngineError::Parse(_))
        ));
        let nested = br#"{"esearchresult":{"idlist":["1"],"ERROR":"too many requests"}}"#;
        assert!(parse_esearch_ids(nested).is_err());
    }
}
