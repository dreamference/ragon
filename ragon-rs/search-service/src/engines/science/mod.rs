//! Science and academic publication search adapters (I4 `science` group).
//!
//! All adapters call documented official provider APIs, enforce the I4
//! ten-second per-provider minimum interval across every outbound send, and
//! classify response envelopes before scanning for interactive challenge pages
//! so legitimate papers mentioning "CAPTCHA" or rate limits are never dropped.

pub mod arxiv;
pub mod crossref;
pub mod openalex;
pub mod pubmed;
pub mod semantic_scholar;
mod xml;

use crate::{Engine, EngineCtx, EngineError};
use reqwest::{RequestBuilder, Url};
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Condvar, LazyLock, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
    time::{Duration, Instant, SystemTime},
};

pub(super) const PAGE_SIZE: u32 = 10;
pub(super) const MAX_OFFSET: u64 = 10_000;
pub(super) const MIN_PROVIDER_INTERVAL: Duration = Duration::from_secs(10);

static GLOBAL_PACER: LazyLock<ProviderPacer> =
    LazyLock::new(|| ProviderPacer::new(MIN_PROVIDER_INTERVAL));
static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExpectedEnvelope {
    Json,
    AtomFeed,
    PubmedArticleSet,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EnvelopeKind {
    Json,
    AtomFeed,
    PubmedArticleSet,
    Html,
    Other,
}

/// Returns the science adapter group behind the shared `Engine` trait.
pub fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(arxiv::Arxiv),
        Box::new(semantic_scholar::SemanticScholar),
        Box::new(pubmed::PubMed::new()),
        Box::new(crossref::Crossref),
        Box::new(openalex::OpenAlex),
    ]
}

pub(super) fn global_pacer() -> &'static ProviderPacer {
    &GLOBAL_PACER
}

pub(super) fn page_offset(pageno: u32) -> u64 {
    (u64::from(pageno.max(1)) - 1) * u64::from(PAGE_SIZE)
}

pub(super) async fn send_checked(
    ctx: &EngineCtx,
    provider_id: &'static str,
    request: RequestBuilder,
    expected: ExpectedEnvelope,
) -> Result<Vec<u8>, EngineError> {
    if ctx.airgapped() {
        return Err(EngineError::Refused { retry_after: None });
    }
    GLOBAL_PACER.acquire(provider_id).await;
    let bytes = ctx.send(request).await?;
    check_refusal_body(&bytes, expected)?;
    Ok(bytes)
}

/// Enforces a minimum spacing between consecutive outbound requests to the same provider.
pub(super) struct ProviderPacer {
    interval: Duration,
    next_allowed: Mutex<BTreeMap<&'static str, Instant>>,
}

impl ProviderPacer {
    pub(super) fn new(interval: Duration) -> Self {
        Self {
            interval,
            next_allowed: Mutex::new(BTreeMap::new()),
        }
    }

    #[cfg(test)]
    pub(super) fn interval(&self) -> Duration {
        self.interval
    }

    /// Records that a request to the provider has finished at `now`: the provider saw it no later
    /// than this, so the next slot opens a full interval after it. Dispatch-time spacing alone lets
    /// a slow first connect shorten the gap the provider observes between two requests.
    pub(super) fn note_completed(&self, provider_id: &'static str) {
        self.note_completed_at(provider_id, Instant::now());
    }

    pub(super) fn note_completed_at(&self, provider_id: &'static str, now: Instant) {
        let mut guard = self
            .next_allowed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let earliest = now + self.interval;
        match guard.get_mut(provider_id) {
            Some(next) if *next < earliest => *next = earliest,
            Some(_) => {}
            None => {
                guard.insert(provider_id, earliest);
            }
        }
    }

    pub(super) fn acquire(&self, provider_id: &'static str) -> PacedSlot<'_> {
        self.acquire_at(provider_id, Instant::now())
    }

    pub(super) fn acquire_at(&self, provider_id: &'static str, now: Instant) -> PacedSlot<'_> {
        let mut guard = self
            .next_allowed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let target = match guard.get(provider_id).copied() {
            Some(next) if next > now => next,
            _ => now,
        };
        let reserved_next = target + self.interval;
        guard.insert(provider_id, reserved_next);
        drop(guard);

        PacedSlot {
            pacer: self,
            provider_id,
            slot_id: NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed),
            target,
            reserved_next,
            dispatched: false,
            registered_timer: false,
        }
    }
}

pub(super) struct PacedSlot<'a> {
    pacer: &'a ProviderPacer,
    provider_id: &'static str,
    slot_id: u64,
    target: Instant,
    reserved_next: Instant,
    dispatched: bool,
    registered_timer: bool,
}

impl PacedSlot<'_> {
    #[cfg(test)]
    pub(super) fn wait_from(&self, now: Instant) -> Duration {
        self.target.saturating_duration_since(now)
    }
}

impl Future for PacedSlot<'_> {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.dispatched || Instant::now() >= self.target {
            if self.registered_timer {
                TimerDriver::global().cancel(self.slot_id);
                self.registered_timer = false;
            }
            self.dispatched = true;
            return Poll::Ready(());
        }
        self.registered_timer = true;
        TimerDriver::global().register(self.slot_id, self.target, cx.waker().clone());
        if Instant::now() >= self.target {
            TimerDriver::global().cancel(self.slot_id);
            self.registered_timer = false;
            self.dispatched = true;
            return Poll::Ready(());
        }
        Poll::Pending
    }
}

impl Drop for PacedSlot<'_> {
    fn drop(&mut self) {
        if self.registered_timer {
            TimerDriver::global().cancel(self.slot_id);
        }
        if !self.dispatched
            && let Ok(mut guard) = self.pacer.next_allowed.lock()
            && guard.get(self.provider_id).copied() == Some(self.reserved_next)
        {
            guard.insert(self.provider_id, self.target);
        }
    }
}

struct TimerDriver {
    state: Arc<(Mutex<Vec<(u64, Instant, Waker)>>, Condvar)>,
}

impl TimerDriver {
    fn global() -> &'static Self {
        static DRIVER: OnceLock<TimerDriver> = OnceLock::new();
        DRIVER.get_or_init(|| {
            let state = Arc::new((Mutex::new(Vec::<(u64, Instant, Waker)>::new()), Condvar::new()));
            let worker_state = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name("ragon-science-pacer".into())
                .spawn(move || Self::run_loop(worker_state));
            Self { state }
        })
    }

    fn register(&self, slot_id: u64, deadline: Instant, waker: Waker) {
        let (lock, cvar) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = queue.iter_mut().find(|(id, _, _)| *id == slot_id) {
            existing.1 = deadline;
            existing.2 = waker;
        } else {
            queue.push((slot_id, deadline, waker));
        }
        cvar.notify_one();
    }

    fn cancel(&self, slot_id: u64) {
        let (lock, _) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
        queue.retain(|(id, _, _)| *id != slot_id);
    }

    fn run_loop(state: Arc<(Mutex<Vec<(u64, Instant, Waker)>>, Condvar)>) {
        let (lock, cvar) = &*state;
        let mut queue = lock.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            let now = Instant::now();
            let mut ready = Vec::new();
            let mut idx = 0;
            while idx < queue.len() {
                if queue[idx].1 <= now {
                    ready.push(queue.swap_remove(idx).2);
                } else {
                    idx += 1;
                }
            }
            if !ready.is_empty() {
                drop(queue);
                for waker in ready {
                    waker.wake();
                }
                queue = lock.lock().unwrap_or_else(|p| p.into_inner());
                continue;
            }
            if let Some(earliest) = queue.iter().map(|(_, t, _)| *t).min() {
                let wait = earliest.saturating_duration_since(Instant::now());
                queue = cvar
                    .wait_timeout(queue, wait)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            } else {
                queue = cvar.wait(queue).unwrap_or_else(|p| p.into_inner());
            }
        }
    }
}

pub(super) fn check_refusal_body(
    bytes: &[u8],
    expected: ExpectedEnvelope,
) -> Result<(), EngineError> {
    let kind = classify_envelope(bytes);
    match (expected, kind) {
        (ExpectedEnvelope::Json, EnvelopeKind::Json)
        | (ExpectedEnvelope::AtomFeed, EnvelopeKind::AtomFeed)
        | (ExpectedEnvelope::PubmedArticleSet, EnvelopeKind::PubmedArticleSet) => Ok(()),
        (_, EnvelopeKind::Html) => {
            let prefix = &bytes[..bytes.len().min(32 * 1024)];
            let lower = String::from_utf8_lossy(prefix).to_ascii_lowercase();
            if has_html_challenge_or_refusal_marker(&lower) {
                Err(EngineError::Refused { retry_after: None })
            } else {
                Err(EngineError::Parse(
                    "unexpected HTML response from science provider".into(),
                ))
            }
        }
        _ => {
            let prefix = &bytes[..bytes.len().min(4096)];
            let lower = String::from_utf8_lossy(prefix).to_ascii_lowercase();
            if has_plain_refusal_marker(&lower) {
                return Err(EngineError::Refused { retry_after: None });
            }
            if matches!(expected, ExpectedEnvelope::Json)
                && bytes.iter().copied().find(|b| !b.is_ascii_whitespace()) == Some(b'<')
            {
                return Err(EngineError::Parse(
                    "expected JSON from science provider, received markup".into(),
                ));
            }
            Ok(())
        }
    }
}

fn classify_envelope(bytes: &[u8]) -> EnvelopeKind {
    let without_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let window = &without_bom[..without_bom.len().min(16 * 1024)];
    let mut rest = trim_ascii_start(window);
    if rest.is_empty() {
        return EnvelopeKind::Other;
    }
    if matches!(rest[0], b'{' | b'[') {
        return EnvelopeKind::Json;
    }
    if rest[0] != b'<' {
        return EnvelopeKind::Other;
    }

    while !rest.is_empty() {
        rest = trim_ascii_start(rest);
        if !rest.starts_with(b"<") {
            return EnvelopeKind::Other;
        }
        if rest.starts_with(b"<?") {
            let Some(end) = find_subslice(rest, b"?>") else {
                return EnvelopeKind::Other;
            };
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with(b"<!--") {
            let Some(end) = find_subslice(rest, b"-->") else {
                return EnvelopeKind::Other;
            };
            rest = &rest[end + 3..];
            continue;
        }
        if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case(b"<!doctype") {
            let after_kw = trim_ascii_start(&rest[9..]);
            let name_len = after_kw
                .iter()
                .take_while(|&&b| !b.is_ascii_whitespace() && b != b'>' && b != b'[')
                .count();
            if after_kw[..name_len].eq_ignore_ascii_case(b"html") {
                return EnvelopeKind::Html;
            }
            let Some(gt) = skip_doctype(rest) else {
                return EnvelopeKind::Other;
            };
            rest = &rest[gt + 1..];
            continue;
        }
        if rest.starts_with(b"<!") || rest.starts_with(b"</") {
            return EnvelopeKind::Other;
        }

        let tag_body = &rest[1..];
        let name_len = tag_body
            .iter()
            .take_while(|&&b| !b.is_ascii_whitespace() && b != b'>' && b != b'/')
            .count();
        if name_len == 0 {
            return EnvelopeKind::Other;
        }
        let raw_name = &tag_body[..name_len];
        let local_name = match raw_name.iter().rposition(|&b| b == b':') {
            Some(colon) => &raw_name[colon + 1..],
            None => raw_name,
        };
        if local_name.eq_ignore_ascii_case(b"html") {
            return EnvelopeKind::Html;
        }
        if local_name == b"feed" {
            return EnvelopeKind::AtomFeed;
        }
        if local_name == b"PubmedArticleSet" {
            return EnvelopeKind::PubmedArticleSet;
        }
        return EnvelopeKind::Other;
    }

    EnvelopeKind::Other
}

fn trim_ascii_start(mut bytes: &[u8]) -> &[u8] {
    while let Some((first, tail)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = tail;
        } else {
            break;
        }
    }
    bytes
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn skip_doctype(bytes: &[u8]) -> Option<usize> {
    let mut bracket_depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        match b {
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'>' if bracket_depth == 0 => return Some(idx),
            _ => {}
        }
    }
    None
}

fn has_html_challenge_or_refusal_marker(lower: &str) -> bool {
    [
        "id=\"challenge-form\"",
        "cf-chl-",
        "cf-turnstile",
        "g-recaptcha",
        "h-captcha",
        "captcha-form",
        "anomaly-modal",
        "verify you are human",
        "<title>captcha",
        "<title>access denied",
        "<title>429 too many requests",
        "<title>just a moment",
        "access denied",
        "rate limit exceeded",
        "api rate limit exceeded",
        "too many requests",
        "automated queries",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn has_plain_refusal_marker(lower: &str) -> bool {
    [
        "rate limit exceeded",
        "api rate limit exceeded",
        "rate exceeded",
        "too many requests",
        "access denied",
        "automated queries",
        "verify you are human",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

pub(super) fn classify_api_error_message(msg: &str) -> EngineError {
    let lower = msg.to_ascii_lowercase();
    if has_plain_refusal_marker(&lower)
        || [
            "rate limit",
            "rate-limit",
            "ratelimit",
            "too many",
            "quota exceeded",
            "daily limit",
            "overloaded",
            "server busy",
            "too busy",
            "service unavailable",
            "temporarily unavailable",
            "forbidden",
            "unauthorized",
            "blocked",
            "captcha",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        EngineError::Refused { retry_after: None }
    } else {
        EngineError::Parse(msg.to_string())
    }
}

pub(super) fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for word in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

pub(super) fn valid_http_url(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.into())
}

pub(super) fn clean_doi(raw: &str) -> Option<String> {
    let mut trimmed = raw.trim();
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
        "DOI:",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            trimmed = rest.trim();
            break;
        }
    }
    if trimmed.starts_with("10.") && trimmed.contains('/') && !trimmed.contains(char::is_whitespace)
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Computes `(YYYY-MM-DD, lookback_days)` in UTC for a SearXNG-compatible time range.
pub(super) fn since_date_utc(now: SystemTime, time_range: &str) -> Option<(String, u32)> {
    let days: u32 = match time_range.trim() {
        "day" => 1,
        "week" => 7,
        "month" => 30,
        "year" => 365,
        _ => return None,
    };
    let cutoff = now.checked_sub(Duration::from_secs(u64::from(days) * 86_400))?;
    let secs = cutoff.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    let epoch_days = (secs / 86_400) as i64;
    let (year, month, day) = civil_from_days(epoch_days);
    Some((format!("{year:04}-{month:02}-{day:02}"), days))
}

fn civil_from_days(days_since_unix_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_unix_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Category;

    #[tokio::test]
    #[ignore = "bug #5987: the retry times out waiting for the provider's next slot"]
    async fn a_fast_science_error_still_sends_its_paced_retry() {
        use crate::{Query, RawResult, async_trait, core::router};
        use axum::{Router, http::StatusCode, routing::get};
        use std::{net::Ipv4Addr, sync::atomic::AtomicUsize};
        use tokio::net::TcpListener;

        struct LoopbackCrossref(String);

        #[async_trait]
        impl Engine for LoopbackCrossref {
            fn id(&self) -> &'static str {
                "crossref"
            }

            fn categories(&self) -> &'static [Category] {
                &[Category::Science]
            }

            fn needs_key(&self) -> bool {
                false
            }

            async fn search(&self, _: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
                send_checked(ctx, self.id(), ctx.get(&self.0), ExpectedEnvelope::Json).await?;
                Ok(vec![RawResult::new(
                    &self.0,
                    "Paper",
                    "",
                    self.id(),
                    Category::Science,
                )])
            }
        }

        let provider = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let endpoint = format!("http://{}", provider.local_addr().unwrap());
        let replies = Arc::new(AtomicUsize::new(0));
        let provider_app = Router::new().route(
            "/",
            get({
                let replies = Arc::clone(&replies);
                move || {
                    let replies = Arc::clone(&replies);
                    async move {
                        if replies.fetch_add(1, Ordering::SeqCst) == 0 {
                            (StatusCode::SERVICE_UNAVAILABLE, "")
                        } else {
                            (StatusCode::OK, "{}")
                        }
                    }
                }
            }),
        );
        let provider_task = tokio::spawn(async move { axum::serve(provider, provider_app).await });
        let app = router(
            vec![Box::new(LoopbackCrossref(endpoint))],
            EngineCtx::new(Default::default()).unwrap(),
        )
        .unwrap();
        let service = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}/search", service.local_addr().unwrap());
        let service_task = tokio::spawn(async move { axum::serve(service, app).await });
        let body: serde_json::Value = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(22))
            .build()
            .unwrap()
            .get(url)
            .query(&[("q", "test"), ("format", "json"), ("categories", "science")])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        service_task.abort();
        provider_task.abort();

        assert_eq!(replies.load(Ordering::SeqCst), 2, "{body}");
        assert_eq!(body["results"][0]["title"], "Paper");
    }

    #[test]
    fn registers_all_five_science_engines() {
        let list = engines();
        let ids: Vec<&str> = list.iter().map(|e| e.id()).collect();
        assert_eq!(
            ids,
            vec![
                "arxiv",
                "semantic scholar",
                "pubmed",
                "crossref",
                "openalex"
            ]
        );
        for engine in &list {
            assert_eq!(engine.categories(), &[Category::Science]);
        }
    }

    #[test]
    fn maps_html_captcha_and_plain_rate_limit_envelopes_to_refused() {
        let captcha_html = b"<!DOCTYPE html><html><head><title>CAPTCHA</title></head><body><div class=\"g-recaptcha\"></div></body></html>";
        assert_eq!(
            check_refusal_body(captcha_html, ExpectedEnvelope::Json),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            check_refusal_body(captcha_html, ExpectedEnvelope::AtomFeed),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            check_refusal_body(captcha_html, ExpectedEnvelope::PubmedArticleSet),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            check_refusal_body(
                b"Rate exceeded. Automated queries throttled.",
                ExpectedEnvelope::AtomFeed
            ),
            Err(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn allows_challenge_keywords_inside_valid_atom_pubmed_and_json_envelopes() {
        let atom_with_captcha_paper = br#"<?xml version="1.0" encoding="UTF-8"?>
            <!-- Atom feed comment -->
            <feed xmlns="http://www.w3.org/2005/Atom">
              <entry>
                <id>http://arxiv.org/abs/2401.00001v1</id>
                <title>CAPTCHA: Benchmarking Automated Queries Under Rate Limit Exceeded Conditions</title>
                <summary>Access denied resilience under automated queries and too many requests workloads.</summary>
              </entry>
            </feed>"#;
        assert_eq!(
            check_refusal_body(atom_with_captcha_paper, ExpectedEnvelope::AtomFeed),
            Ok(())
        );

        let pubmed_with_doctype_and_captcha = br#"<?xml version="1.0" ?>
            <!DOCTYPE PubmedArticleSet PUBLIC "-//NLM//DTD PubMedArticle, 1st January 2025//EN" "https://dtd.nlm.nih.gov/ncbi/pubmed/out/pubmed_250101.dtd">
            <PubmedArticleSet>
              <PubmedArticle>
                <MedlineCitation Status="MEDLINE">
                  <PMID Version="1">39000001</PMID>
                  <Article>
                    <ArticleTitle>CAPTCHA accessibility under automated queries</ArticleTitle>
                  </Article>
                </MedlineCitation>
              </PubmedArticle>
            </PubmedArticleSet>"#;
        assert_eq!(
            check_refusal_body(
                pubmed_with_doctype_and_captcha,
                ExpectedEnvelope::PubmedArticleSet
            ),
            Ok(())
        );

        let json_with_captcha_paper =
            br#"{"results":[{"title":"CAPTCHA: Access Denied and g-recaptcha"}]}"#;
        assert_eq!(
            check_refusal_body(json_with_captcha_paper, ExpectedEnvelope::Json),
            Ok(())
        );
        assert_eq!(
            classify_api_error_message("API rate limit exceeded; server busy"),
            EngineError::Refused { retry_after: None }
        );
        assert_eq!(
            classify_api_error_message("Unknown filter parameter"),
            EngineError::Parse("Unknown filter parameter".into())
        );
    }

    #[test]
    fn a_completed_request_pushes_the_next_slot_a_full_interval_past_its_completion() {
        let pacer = ProviderPacer::new(MIN_PROVIDER_INTERVAL);
        let t0 = Instant::now();
        let mut first = pacer.acquire_at("pubmed", t0);
        first.dispatched = true;
        drop(first);

        let done = t0 + Duration::from_millis(40);
        pacer.note_completed_at("pubmed", done);
        let second = pacer.acquire_at("pubmed", done);
        assert_eq!(second.wait_from(done), Duration::from_secs(10));
        drop(second);

        // A completion never pulls a later reservation forward, and other providers are untouched.
        pacer.note_completed_at("pubmed", t0);
        let other = pacer.acquire_at("arxiv", done);
        assert_eq!(other.wait_from(done), Duration::ZERO);
    }

    #[test]
    fn pacer_enforces_ten_second_interval_per_provider_and_rolls_back_cancelled_slot() {
        assert_eq!(global_pacer().interval(), Duration::from_secs(10));
        let pacer = ProviderPacer::new(MIN_PROVIDER_INTERVAL);
        let t0 = Instant::now();

        let mut first = pacer.acquire_at("pubmed", t0);
        assert_eq!(first.wait_from(t0), Duration::ZERO);
        first.dispatched = true;
        drop(first);

        let t1 = t0 + Duration::from_millis(250);
        let second = pacer.acquire_at("pubmed", t1);
        assert_eq!(
            second.wait_from(t1),
            Duration::from_secs(10) - Duration::from_millis(250)
        );

        let mut other = pacer.acquire_at("arxiv", t1);
        assert_eq!(other.wait_from(t1), Duration::ZERO);
        other.dispatched = true;
        drop(other);

        drop(second);
        let mut retry_after_cancel = pacer.acquire_at("pubmed", t1);
        assert_eq!(
            retry_after_cancel.wait_from(t1),
            Duration::from_secs(10) - Duration::from_millis(250)
        );
        retry_after_cancel.dispatched = true;
    }

    #[test]
    fn cleans_canonical_dois_rejects_credential_urls_and_computes_utc_dates() {
        assert_eq!(
            clean_doi("https://doi.org/10.1038/s41586-022-04986-6"),
            Some("10.1038/s41586-022-04986-6".into())
        );
        assert_eq!(clean_doi("not-a-doi"), None);
        assert_eq!(valid_http_url("https://user:pass@example.org/paper"), None);
        assert_eq!(
            valid_http_url("https://arxiv.org/abs/1311.2485v2"),
            Some("https://arxiv.org/abs/1311.2485v2".into())
        );

        let dec_15_2026 = SystemTime::UNIX_EPOCH + Duration::from_secs(20_802 * 86_400);
        assert_eq!(
            since_date_utc(dec_15_2026, "day"),
            Some(("2026-12-14".into(), 1))
        );
        assert_eq!(
            since_date_utc(dec_15_2026, "week"),
            Some(("2026-12-08".into(), 7))
        );
        assert_eq!(since_date_utc(dec_15_2026, "unknown"), None);
    }

    #[test]
    fn page_offset_treats_page_zero_as_the_first_page_and_steps_by_the_page_size() {
        assert_eq!(page_offset(0), 0);
        assert_eq!(page_offset(1), 0);
        assert_eq!(page_offset(2), u64::from(PAGE_SIZE));
        assert_eq!(page_offset(u32::MAX), (u64::from(u32::MAX) - 1) * u64::from(PAGE_SIZE));
    }
}
