//! Science and academic publication search adapters (I4 `science` group).
//!
//! All adapters call documented official provider APIs and surface upstream
//! rate limits, blocks, and challenge pages as `EngineError::Refused` so the
//! search core backs off without attempting block circumvention.

pub mod arxiv;
pub mod crossref;
pub mod openalex;
pub mod pubmed;
pub mod semantic_scholar;
mod xml;

use crate::{Engine, EngineCtx, EngineError};
use reqwest::{RequestBuilder, Url};
use std::time::{Duration, SystemTime};

pub(super) const PAGE_SIZE: u32 = 10;
pub(super) const MAX_OFFSET: u64 = 10_000;

/// Returns the science adapter group behind the shared `Engine` trait.
pub fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(arxiv::Arxiv),
        Box::new(semantic_scholar::SemanticScholar),
        Box::new(pubmed::PubMed),
        Box::new(crossref::Crossref),
        Box::new(openalex::OpenAlex),
    ]
}

pub(super) fn page_offset(pageno: u32) -> u64 {
    (u64::from(pageno.max(1)) - 1) * u64::from(PAGE_SIZE)
}

pub(super) async fn send_checked(
    ctx: &EngineCtx,
    request: RequestBuilder,
    expect_xml: bool,
) -> Result<Vec<u8>, EngineError> {
    let bytes = ctx.send(request).await?;
    check_refusal_body(&bytes, expect_xml)?;
    Ok(bytes)
}

pub(super) fn check_refusal_body(bytes: &[u8], expect_xml: bool) -> Result<(), EngineError> {
    let first_non_ws = bytes.iter().copied().find(|b| !b.is_ascii_whitespace());
    if !expect_xml && first_non_ws == Some(b'<') {
        let lower = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        if has_challenge_or_refusal_marker(&lower) {
            return Err(EngineError::Refused { retry_after: None });
        }
        return Err(EngineError::Parse(
            "expected JSON from science provider, received markup".into(),
        ));
    }
    if expect_xml {
        let lower = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        let is_html = lower.contains("<!doctype html") || lower.contains("<html");
        if is_html || has_challenge_or_refusal_marker(&lower) {
            return Err(EngineError::Refused { retry_after: None });
        }
    }
    Ok(())
}

fn has_challenge_or_refusal_marker(lower: &str) -> bool {
    [
        "id=\"challenge-form\"",
        "cf-chl-",
        "cf-turnstile",
        "g-recaptcha",
        "h-captcha",
        "<title>captcha",
        "<title>access denied",
        "<title>429 too many requests",
        "rate limit exceeded",
        "api rate limit exceeded",
        "automated queries",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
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
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.into())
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
    fn maps_html_captcha_and_challenge_bodies_to_refused() {
        let captcha_html = b"<!DOCTYPE html><html><head><title>Access Denied</title></head><body><div class=\"g-recaptcha\"></div></body></html>";
        assert_eq!(
            check_refusal_body(captcha_html, false),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            check_refusal_body(captcha_html, true),
            Err(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn cleans_canonical_dois_and_computes_utc_dates() {
        assert_eq!(
            clean_doi("https://doi.org/10.1038/s41586-022-04986-6"),
            Some("10.1038/s41586-022-04986-6".into())
        );
        assert_eq!(clean_doi("not-a-doi"), None);

        // 2026-12-15T00:00:00Z = 20802 days * 86400 = 1_797_292_800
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
}
