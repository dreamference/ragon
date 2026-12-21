//! Images and news search adapters (`rel11-w-search-media`, interface I4).
//!
//! Clean-room adapters built strictly from provider API specifications and
//! single-request recorded responses. No block circumvention is performed:
//! HTTP refusals and HTTP 200/202 challenge bodies return [`EngineError::Refused`].

use crate::{Engine, EngineCtx, EngineError};
use reqwest::RequestBuilder;
use serde::de::DeserializeOwned;
use std::time::UNIX_EPOCH;

mod api_news;
mod keyed_images;
mod open_images;
mod rss_news;
mod web_images;

pub fn engines() -> Vec<Box<dyn Engine>> {
    let mut all = open_images::engines();
    all.extend(keyed_images::engines());
    all.extend(web_images::engines());
    all.extend(rss_news::engines());
    all.extend(api_news::engines());
    all
}

pub(super) async fn send_checked(
    ctx: &EngineCtx,
    request: RequestBuilder,
) -> Result<Vec<u8>, EngineError> {
    let bytes = ctx.send(request).await?;
    check_not_challenged(&bytes)?;
    Ok(bytes)
}

pub(super) fn check_not_challenged(bytes: &[u8]) -> Result<(), EngineError> {
    let trimmed = trim_ascii_start(bytes);
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed[0] == b'<' {
        let prefix = &trimmed[..trimmed.len().min(32_768)];
        let lower = String::from_utf8_lossy(prefix).to_ascii_lowercase();
        if !lower.contains("<rss") && !lower.contains("<feed") {
            const HTML_CHALLENGES: &[&str] = &[
                "id=\"anubis_challenge\"",
                "id=\"anubis_version\"",
                "id=\"challenge-form\"",
                "cf-chl-",
                "_cf_chl_opt",
                "cf-turnstile",
                "captcha-delivery.com",
                "g-recaptcha",
                "h-captcha",
                "anomaly-modal",
                "<title>access denied",
                "<title>attention required",
                "<title>captcha",
                "<title>just a moment",
                "<title>making sure you're not a bot",
            ];
            if HTML_CHALLENGES.iter().any(|marker| lower.contains(marker)) {
                return Err(EngineError::Refused { retry_after: None });
            }
        }
        return Ok(());
    }
    if trimmed[0] == b'{' {
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(trimmed)
            && map.contains_key("challenge")
            && !map.contains_key("results")
            && !map.contains_key("items")
            && !map.contains_key("query")
        {
            return Err(EngineError::Refused { retry_after: None });
        }
        return Ok(());
    }
    if trimmed.len() < 512 {
        let lower = String::from_utf8_lossy(trimmed).to_ascii_lowercase();
        if lower.contains("if this error persists")
            || lower.contains("too many requests")
            || lower.starts_with("access denied")
        {
            return Err(EngineError::Refused { retry_after: None });
        }
    }
    Ok(())
}

fn trim_ascii_start(mut bytes: &[u8]) -> &[u8] {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        bytes = &bytes[3..];
    }
    while let Some((first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

pub(super) fn decode_json<T: DeserializeOwned>(
    bytes: &[u8],
    label: &str,
) -> Result<T, EngineError> {
    check_not_challenged(bytes)?;
    serde_json::from_slice(bytes).map_err(|_| EngineError::Parse(format!("invalid {label} JSON")))
}

pub(super) fn decode_utf8(bytes: &[u8], label: &str) -> Result<String, EngineError> {
    check_not_challenged(bytes)?;
    String::from_utf8(bytes.to_vec())
        .map_err(|_| EngineError::Parse(format!("invalid {label} UTF-8")))
}

pub(super) fn http_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.into())
}

#[allow(dead_code)]
pub(super) fn language_code(value: &str) -> Option<&str> {
    let code = value.trim().split(['-', '_']).next().unwrap_or("");
    ((2..=3).contains(&code.len())
        && !matches!(code, "auto" | "all")
        && code.bytes().all(|b| b.is_ascii_lowercase()))
    .then_some(code)
}

pub(super) fn unescape_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        let scan_bytes = &after_amp.as_bytes()[..after_amp.len().min(14)];
        if let Some(semi) = scan_bytes.iter().position(|&b| b == b';') {
            let entity = &after_amp[..semi];
            if let Some(decoded) = decode_single_entity(entity) {
                out.push_str(&decoded);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        // `from_str_radix` and `parse` take a leading `+`, which is not a reference.
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let code = u32::from_str_radix(hex, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        if !dec.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let code = dec.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    let named = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" | "#39" => "'",
        "nbsp" => " ",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "rsquo" => "’",
        "lsquo" => "‘",
        "rdquo" => "”",
        "ldquo" => "“",
        _ => return None,
    };
    Some(named.to_string())
}

pub(super) fn clean_html_text(raw: &str, max_chars: usize) -> String {
    let mut stripped = String::with_capacity(raw.len());
    let mut in_tag = false;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            // A `<` that cannot start a tag ("5 < 6") is text, not the start of a tag that
            // swallows the rest of the string.
            '<' if !in_tag
                && chars
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) =>
            {
                in_tag = true;
                stripped.push(' ');
            }
            '>' if in_tag => {
                in_tag = false;
            }
            _ if !in_tag => stripped.push(ch),
            _ => {}
        }
    }
    let unescaped = unescape_entities(&stripped);
    let mut collapsed = String::with_capacity(unescaped.len());
    for word in unescaped.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        collapsed.chars().take(max_chars).collect()
    }
}

pub(super) fn normalize_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 10 {
        let bytes = trimmed.as_bytes();
        let is_ymd = bytes[0..4].iter().all(u8::is_ascii_digit)
            && matches!(bytes[4], b'-' | b':')
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[7] == bytes[4]
            && bytes[8..10].iter().all(u8::is_ascii_digit);
        if is_ymd {
            let month: u32 = trimmed[5..7].parse().ok()?;
            let day: u32 = trimmed[8..10].parse().ok()?;
            if (1..=12).contains(&month) && (1..=31).contains(&day) {
                let date_part = format!("{}-{:02}-{:02}", &trimmed[0..4], month, day);
                let tail = trimmed[10..].trim_end();
                if tail.is_empty() {
                    return Some(date_part);
                }
                let sep_stripped = tail.strip_prefix('T').or_else(|| tail.strip_prefix(' '));
                if let Some(time_part) = sep_stripped
                    && time_part.len() >= 8
                    && time_part.as_bytes()[0..2].iter().all(u8::is_ascii_digit)
                    && time_part.as_bytes()[2] == b':'
                {
                    return Some(format!("{date_part}T{time_part}"));
                }
                return Some(date_part);
            }
        }
    }
    if let Ok(sys_time) = httpdate::parse_http_date(trimmed)
        && let Ok(dur) = sys_time.duration_since(UNIX_EPOCH)
    {
        return unix_to_iso8601(dur.as_secs() as i64);
    }
    parse_rfc2822_offset_date(trimmed)
}

fn parse_rfc2822_offset_date(trimmed: &str) -> Option<String> {
    // Handle RFC 2822 dates ending in +0000 / -0500 / UTC where httpdate expects "GMT".
    let (prefix, tz) = trimmed.rsplit_once(' ')?;
    let offset_secs: i64 = if matches!(tz, "GMT" | "UTC" | "UT" | "Z") {
        0
    } else if tz.len() == 5
        && matches!(tz.as_bytes()[0], b'+' | b'-')
        && tz.as_bytes()[1..5].iter().all(u8::is_ascii_digit)
    {
        let sign = if tz.as_bytes()[0] == b'-' { -1 } else { 1 };
        let hh: i64 = tz[1..3].parse().ok()?;
        let mm: i64 = tz[3..5].parse().ok()?;
        if hh > 23 || mm > 59 {
            return None;
        }
        sign * (hh * 3600 + mm * 60)
    } else {
        return None;
    };
    let gmt_candidate = format!("{prefix} GMT");
    let sys_time = httpdate::parse_http_date(&gmt_candidate).ok()?;
    let epoch = sys_time.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    unix_to_iso8601(epoch - offset_secs)
}

pub(super) fn unix_to_iso8601(secs: i64) -> Option<String> {
    if secs < 0 {
        return None;
    }
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    if !(1970..=9999).contains(&year) {
        return None;
    }
    let h = sod / 3600;
    let min = (sod % 3600) / 60;
    let s = sod % 60;
    Some(format!("{year:04}-{m:02}-{d:02}T{h:02}:{min:02}:{s:02}Z"))
}

#[cfg(test)]
pub(super) fn block_on_ready<F: std::future::Future>(future: F) -> F::Output {
    use std::{
        pin::pin,
        sync::Arc,
        task::{Context, Poll, Wake, Waker},
    };
    struct NoopWake;
    impl Wake for NoopWake {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    let mut pinned = pin!(future);
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("offline unit test future unexpectedly yielded Pending"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entity_with_a_sign_is_not_a_reference() {
        assert_eq!(decode_single_entity("#x41").as_deref(), Some("A"));
        assert_eq!(decode_single_entity("#65").as_deref(), Some("A"));
        for bad in ["#x+41", "#X+41", "#+65"] {
            assert_eq!(decode_single_entity(bad), None, "{bad}");
        }
    }

    #[test]
    fn normalizes_iso_exif_rfc2822_and_unix_dates() {
        assert_eq!(
            normalize_date("2026-12-15T14:38:13Z").as_deref(),
            Some("2026-12-15T14:38:13Z")
        );
        assert_eq!(
            normalize_date("2013:10:27 23:26:53").as_deref(),
            Some("2013-10-27T23:26:53")
        );
        assert_eq!(
            normalize_date("Tue, 15 Dec 2026 11:00:00 GMT").as_deref(),
            Some("2026-12-15T11:00:00Z")
        );
        assert_eq!(
            normalize_date("Sun, 26 Apr 2020 19:00:00 +0200").as_deref(),
            Some("2020-04-26T17:00:00Z")
        );
        assert_eq!(
            unix_to_iso8601(0).as_deref(),
            Some("1970-01-01T00:00:00Z")
        );
        assert!(normalize_date("not a date").is_none());
    }

    #[test]
    fn strips_tags_and_decodes_named_and_numeric_entities() {
        let raw = "<p>Saturn &amp; <b>Rings</b>&#160;&#x2014; &quot;Cassini&#39;s view&quot;</p>";
        assert_eq!(
            clean_html_text(raw, 200),
            "Saturn & Rings — \"Cassini's view\""
        );
    }

    #[test]
    fn a_less_than_sign_that_starts_no_tag_stays_text() {
        assert_eq!(
            clean_html_text("Fed holds rates as yields fall < 4% and a > b", 200),
            "Fed holds rates as yields fall < 4% and a > b"
        );
        assert_eq!(clean_html_text("x <b>y</b> < z", 200), "x y < z");
    }

    #[test]
    fn unescapes_entities_across_multibyte_utf8_boundaries() {
        // Byte 14 after `&` lands inside a 3-byte Japanese character and a 4-byte emoji.
        let cjk = "土星 & カッシーニ探査機の観測画像 &amp; リング";
        assert_eq!(
            clean_html_text(cjk, 200),
            "土星 & カッシーニ探査機の観測画像 & リング"
        );
        let emoji = " Ring &🪐🪐🪐🪐 &quot;Saturn&quot; ";
        assert_eq!(clean_html_text(emoji, 200), "Ring &🪐🪐🪐🪐 \"Saturn\"");
        for pad in 0..16 {
            let prefix = "x".repeat(pad);
            let s = format!("&{prefix}ééééé &amp; àöü");
            let expected = format!("&{prefix}ééééé & àöü");
            assert_eq!(unescape_entities(&s), expected);
        }
        assert!(normalize_date("Sun, 26 Apr 2020 19:00:00 +€a").is_none());
    }

    #[test]
    fn classifies_html_json_and_text_challenges_as_refused() {
        let anubis = br#"<!DOCTYPE html><html><head><script id="anubis_challenge">{}</script></head></html>"#;
        assert_eq!(
            check_not_challenged(anubis),
            Err(EngineError::Refused { retry_after: None })
        );

        let ddg_json = br#"{"challenge":{"cc":"sre","ct":"token"}}"#;
        assert_eq!(
            check_not_challenged(ddg_json),
            Err(EngineError::Refused { retry_after: None })
        );

        let ddg_text = b"If this error persists, please let us know.";
        assert_eq!(
            check_not_challenged(ddg_text),
            Err(EngineError::Refused { retry_after: None })
        );

        let rss = br#"<?xml version="1.0"?><rss version="2.0"><channel><title>captcha news</title></channel></rss>"#;
        assert_eq!(check_not_challenged(rss), Ok(()));
    }

    #[test]
    fn validates_http_and_https_urls_only() {
        assert_eq!(
            http_url("https://commons.wikimedia.org/wiki/File:Saturn.jpg").as_deref(),
            Some("https://commons.wikimedia.org/wiki/File:Saturn.jpg")
        );
        assert!(http_url("data:image/png;base64,AAAA").is_none());
        assert!(http_url("javascript:alert(1)").is_none());
        assert!(http_url("https://user:pass@example.com/a.jpg").is_none());
        assert_eq!(language_code("pt-BR"), Some("pt"));
        assert_eq!(language_code("auto"), None);
    }

    #[test]
    fn registers_only_live_recorded_working_engines_and_omits_deferred_ones() {
        let list = engines();
        let summary: Vec<(&str, &[crate::Category], bool)> = list
            .iter()
            .map(|e| (e.id(), e.categories(), e.needs_key()))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("wikicommons.images", &[crate::Category::Images][..], false),
                ("openverse", &[crate::Category::Images][..], false),
                ("bing images", &[crate::Category::Images][..], false),
                ("google news", &[crate::Category::News][..], false),
                ("bing news", &[crate::Category::News][..], false),
            ]
        );
    }

    const REFUSED: Result<(), EngineError> = Err(EngineError::Refused { retry_after: None });

    #[test]
    fn a_challenge_is_found_behind_a_byte_order_mark_and_leading_whitespace() {
        let mut page = vec![0xEF, 0xBB, 0xBF, b' ', b'\n', b'\t'];
        page.extend_from_slice(br#"<html><div class="cf-turnstile"></div></html>"#);
        assert_eq!(check_not_challenged(&page), REFUSED);
        assert_eq!(check_not_challenged(b" \r\n "), Ok(()));
        assert_eq!(check_not_challenged(b""), Ok(()));
    }

    #[test]
    fn a_feed_or_a_late_marker_is_not_taken_for_a_challenge() {
        let feed = br#"<feed xmlns="http://www.w3.org/2005/Atom"><title>g-recaptcha</title></feed>"#;
        assert_eq!(check_not_challenged(feed), Ok(()));
        let mut late = b"<html><body>".to_vec();
        late.extend(std::iter::repeat_n(b' ', 40_000));
        late.extend_from_slice(b"<div class=\"g-recaptcha\"></div></body></html>");
        assert_eq!(check_not_challenged(&late), Ok(()));
        let early = br#"<html><title>Just a moment...</title></html>"#;
        assert_eq!(check_not_challenged(early), REFUSED);
    }

    #[test]
    fn a_json_answer_with_results_or_a_long_text_is_not_a_challenge() {
        let real = br#"{"challenge":"none","results":[]}"#;
        assert_eq!(check_not_challenged(real), Ok(()));
        assert_eq!(check_not_challenged(br#"{"query":"x","challenge":1}"#), Ok(()));
        assert_eq!(check_not_challenged(b"{not json"), Ok(()));
        let mut long = b"too many requests ".to_vec();
        long.extend(std::iter::repeat_n(b'x', 600));
        assert_eq!(check_not_challenged(&long), Ok(()));
        assert_eq!(check_not_challenged(b"Access denied for this client"), REFUSED);
        assert_eq!(check_not_challenged(b"429 Too Many Requests"), REFUSED);
    }

    #[test]
    fn decoders_name_the_label_and_refuse_a_challenge_before_parsing() {
        let ok: Result<Vec<u32>, _> = decode_json(b"[1,2]", "demo");
        assert_eq!(ok, Ok(vec![1, 2]));
        let bad: Result<Vec<u32>, _> = decode_json(b"[1,", "demo");
        assert_eq!(bad, Err(EngineError::Parse("invalid demo JSON".into())));
        let refused: Result<serde_json::Value, _> =
            decode_json(br#"{"challenge":{"ct":"t"}}"#, "demo");
        assert_eq!(refused, Err(EngineError::Refused { retry_after: None }));
        assert_eq!(decode_utf8("caf\u{e9}".as_bytes(), "demo").as_deref(), Ok("caf\u{e9}"));
        assert_eq!(
            decode_utf8(&[b'a', 0xFF, 0xFE], "demo"),
            Err(EngineError::Parse("invalid demo UTF-8".into()))
        );
        assert_eq!(
            decode_utf8(b"<div id=\"challenge-form\"></div>", "demo"),
            Err(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn rfc2822_offsets_move_the_instant_and_bad_zones_are_rejected() {
        assert_eq!(
            parse_rfc2822_offset_date("Sun, 26 Apr 2020 19:00:00 -0530").as_deref(),
            Some("2020-04-27T00:30:00Z")
        );
        assert_eq!(
            parse_rfc2822_offset_date("Sun, 26 Apr 2020 19:00:00 UTC").as_deref(),
            Some("2020-04-26T19:00:00Z")
        );
        assert_eq!(
            parse_rfc2822_offset_date("Sun, 26 Apr 2020 19:00:00 Z").as_deref(),
            Some("2020-04-26T19:00:00Z")
        );
        for bad in [
            "Sun, 26 Apr 2020 19:00:00 +2400",
            "Sun, 26 Apr 2020 19:00:00 +0060",
            "Sun, 26 Apr 2020 19:00:00 EST",
            "Sun, 26 Apr 2020 19:00:00 +02",
            "Mon, 26 Apr 2020 19:00:00 +0200",
            "nospace",
        ] {
            assert_eq!(parse_rfc2822_offset_date(bad), None, "{bad}");
        }
        assert_eq!(unix_to_iso8601(-1), None);
        assert_eq!(unix_to_iso8601(0).as_deref(), Some("1970-01-01T00:00:00Z"));
    }
}
