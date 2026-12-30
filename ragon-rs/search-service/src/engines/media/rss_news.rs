//! Public RSS 2.0 news search adapters: Google News and Bing News.

use super::{
    clean_html_text, decode_utf8, http_url, language_code, normalize_date, send_checked,
    unescape_entities,
};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use std::borrow::Cow;

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![Box::new(GoogleNews::new()), Box::new(BingNews::new())]
}

pub struct GoogleNews {
    endpoint: Cow<'static, str>,
}
pub struct BingNews {
    endpoint: Cow<'static, str>,
}

#[async_trait]
impl Engine for GoogleNews {
    fn supports_time_range(&self, _range: &str) -> bool {
        true
    }
    fn id(&self) -> &'static str {
        "google news"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::News]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(req) = self.request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl GoogleNews {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://news.google.com/rss/search"),
        }
    }

    #[cfg(test)]
    fn with_endpoint(url: String) -> Self {
        Self {
            endpoint: Cow::Owned(url),
        }
    }

    fn request(&self, q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 1 {
            return None;
        }
        let search_expr = match q.time_range.as_deref() {
            Some("day") => format!("{term} when:1d"),
            Some("week") => format!("{term} when:7d"),
            Some("month") => format!("{term} when:30d"),
            Some("year") => format!("{term} when:1y"),
            _ => term.to_string(),
        };
        let (lang, region) = google_locale(&q.language);
        let hl = format!("{lang}-{region}");
        let ceid = format!("{region}:{lang}");
        Some(
            ctx.get(self.endpoint.as_ref()).query(&[
                ("q", search_expr.as_str()),
                ("hl", hl.as_str()),
                ("gl", region.as_str()),
                ("ceid", ceid.as_str()),
            ]),
        )
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let xml = decode_rss(bytes, "google news")?;
        let mut out = Vec::new();
        for item_xml in rss_items(&xml) {
            let Some(link_raw) = rss_tag(item_xml, "link") else {
                continue;
            };
            let Some(url) = http_url(&link_raw) else {
                continue;
            };
            let source = rss_tag(item_xml, "source")
                .map(|s| clean_html_text(&s, 120))
                .filter(|s| !s.is_empty());
            let mut title = rss_tag(item_xml, "title")
                .map(|t| clean_html_text(&t, 240))
                .unwrap_or_default();
            if let Some(src) = source.as_deref()
                && let Some(stripped) = title.strip_suffix(&format!(" - {src}"))
                && !stripped.trim().is_empty()
            {
                title = stripped.trim().to_string();
            }
            if title.is_empty() {
                continue;
            }
            let content = rss_tag(item_xml, "description")
                .map(|d| clean_html_text(&d, 400))
                .unwrap_or_default();
            let published = rss_tag(item_xml, "pubDate").and_then(|d| normalize_date(&d));

            let mut item = RawResult::new(url, title, content, "google news", Category::News);
            item.author = source;
            item.published = published;
            out.push(item);
        }
        Ok(out)
    }
}

fn google_locale(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    let lang = language_code(trimmed).unwrap_or("en").to_string();
    if let Some((_, reg)) = trimmed.split_once(['-', '_'])
        && reg.len() == 2
        && reg.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return (lang, reg.to_ascii_uppercase());
    }
    let default_region = match lang.as_str() {
        "en" => "US",
        "de" => "DE",
        "fr" => "FR",
        "it" => "IT",
        "es" => "ES",
        "pt" => "PT",
        "nl" => "NL",
        "pl" => "PL",
        "uk" => "UA",
        "ja" => "JP",
        "ko" => "KR",
        "sv" => "SE",
        _ => "US",
    };
    (lang, default_region.to_string())
}

#[async_trait]
impl Engine for BingNews {
    fn supports_time_range(&self, range: &str) -> bool {
        matches!(range, "day" | "week" | "month")
    }
    fn id(&self) -> &'static str {
        "bing news"
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::News]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(req) = self.request(q, ctx) else {
            return Ok(Vec::new());
        };
        Self::parse(&send_checked(ctx, req).await?)
    }
}

impl BingNews {
    pub const fn new() -> Self {
        Self {
            endpoint: Cow::Borrowed("https://www.bing.com/news/search"),
        }
    }

    #[cfg(test)]
    fn with_endpoint(url: String) -> Self {
        Self {
            endpoint: Cow::Owned(url),
        }
    }

    fn request(&self, q: &Query, ctx: &EngineCtx) -> Option<RequestBuilder> {
        let term = q.q.trim();
        let page = q.pageno.max(1);
        if term.is_empty() || page > 1 {
            return None;
        }
        let mut req = ctx
            .get(self.endpoint.as_ref())
            .query(&[("q", term), ("format", "rss")]);
        if let Some(lang) = language_code(&q.language) {
            req = req.query(&[("setlang", lang)]);
        }
        let qft = match q.time_range.as_deref() {
            Some("day") => Some("interval=\"7\""),
            Some("week") => Some("interval=\"8\""),
            Some("month") => Some("interval=\"9\""),
            _ => None,
        };
        if let Some(interval) = qft {
            req = req.query(&[("qft", interval)]);
        }
        Some(req)
    }

    fn parse(bytes: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let xml = decode_rss(bytes, "bing news")?;
        let mut out = Vec::new();
        for item_xml in rss_items(&xml) {
            let Some(link_raw) = rss_tag(item_xml, "link") else {
                continue;
            };
            let Some(url) = unwrap_bing_redirect(&link_raw) else {
                continue;
            };
            let title = rss_tag(item_xml, "title")
                .map(|t| clean_html_text(&t, 240))
                .unwrap_or_default();
            if title.is_empty() {
                continue;
            }
            let content = rss_tag(item_xml, "description")
                .map(|d| clean_html_text(&d, 400))
                .unwrap_or_default();
            let author = rss_tag(item_xml, "News:Source")
                .or_else(|| rss_tag(item_xml, "source"))
                .map(|s| clean_html_text(&percent_decode(&s), 120))
                .filter(|s| !s.is_empty());
            let thumbnail = rss_tag(item_xml, "News:Image").and_then(|u| http_url(&u));
            let published = rss_tag(item_xml, "pubDate").and_then(|d| normalize_date(&d));

            let mut item = RawResult::new(url, title, content, "bing news", Category::News);
            item.author = author;
            item.thumbnail = thumbnail;
            item.published = published;
            out.push(item);
        }
        Ok(out)
    }
}

fn unwrap_bing_redirect(raw_link: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(raw_link.trim()).ok()?;
    if parsed
        .host_str()
        .is_some_and(|h| h == "bing.com" || h.ends_with(".bing.com"))
        && parsed.path().contains("apiclick.aspx")
    {
        for (k, v) in parsed.query_pairs() {
            if k == "url"
                && let Some(clean) = http_url(&v)
            {
                return Some(clean);
            }
        }
    }
    http_url(raw_link)
}

fn percent_decode(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_rss(bytes: &[u8], label: &str) -> Result<String, EngineError> {
    let text = decode_utf8(bytes, label)?;
    let bound = text.floor_char_boundary(4096);
    let lower = text[..bound].to_ascii_lowercase();
    if !lower.contains("<rss") && !lower.contains("<channel") && !lower.contains("<feed") {
        return Err(EngineError::Parse(format!("expected {label} RSS XML")));
    }
    Ok(text)
}

fn rss_items(xml: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut rest = xml;
    while let Some(start) = find_open_tag(rest, "item") {
        let after_open = &rest[start..];
        let Some(gt) = after_open.find('>') else {
            break;
        };
        let body_start = &after_open[gt + 1..];
        let Some(end) = body_start.find("</item>") else {
            break;
        };
        items.push(&body_start[..end]);
        rest = &body_start[end + "</item>".len()..];
    }
    items
}

fn find_open_tag(haystack: &str, tag: &str) -> Option<usize> {
    let needle = format!("<{tag}");
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(&needle) {
        let abs = offset + pos;
        let next = haystack.as_bytes().get(abs + needle.len()).copied();
        if matches!(next, Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\r') | Some(b'\n')) {
            return Some(abs);
        }
        offset = abs + needle.len();
    }
    None
}

fn rss_tag(block: &str, tag: &str) -> Option<String> {
    let start = find_open_tag(block, tag)?;
    let after_open = &block[start..];
    let gt = after_open.find('>')?;
    if after_open[..gt].ends_with('/') {
        return Some(String::new());
    }
    let body = &after_open[gt + 1..];
    let close = format!("</{tag}>");
    let end = body.find(&close)?;
    let raw = body[..end].trim();
    if let Some(cdata) = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        Some(cdata.to_string())
    } else {
        Some(unescape_entities(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const GOOGLE_NEWS_XML: &[u8] =
        include_bytes!("../../../tests/fixtures/google-news/astronomy.xml");
    const BING_NEWS_XML: &[u8] =
        include_bytes!("../../../tests/fixtures/bing-news/astronomy.xml");

    fn query(q: &str, pageno: u32) -> Query {
        Query {
            q: q.to_string(),
            categories: vec![Category::News],
            language: "pt-BR".to_string(),
            time_range: Some("week".into()),
            pageno,
        }
    }

    #[test]
    fn parses_google_news_rss_with_iso_dates_and_cleaned_html_descriptions() {
        let hits = GoogleNews::parse(GOOGLE_NEWS_XML).expect("valid google news rss");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].engine, "google news");
        assert_eq!(hits[0].category, Category::News);
        assert_eq!(
            hits[0].title,
            "Astronomers discover 2 supermassive black holes are locked in a record-breaking cosmic embrace"
        );
        assert_eq!(hits[0].author.as_deref(), Some("Space"));
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2026-12-15T11:00:00Z")
        );
        assert!(!hits[0].content.contains("<a "));
        assert!(!hits[0].content.contains("&nbsp;"));

        let engine = GoogleNews::new();
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let req = engine
            .request(&query("astronomy", 1), &ctx)
            .unwrap()
            .build()
            .unwrap();
        let qs = req.url().query().unwrap_or_default();
        assert!(qs.contains("when%3A7d"));
        assert!(qs.contains("hl=pt-BR"));
        assert!(qs.contains("gl=BR"));
        assert!(engine.request(&query("astronomy", 2), &ctx).is_none());
    }

    #[test]
    fn an_escaped_less_than_sign_in_a_title_does_not_truncate_it() {
        let xml = b"<rss><channel><item><title>S&amp;P 500 falls &lt; 5,000 as rates rise - Wire</title>\
<link>https://example.org/a</link><source url=\"https://example.org\">Wire</source></item></channel></rss>";
        let hits = GoogleNews::parse(xml).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "S&P 500 falls < 5,000 as rates rise");
    }

    #[test]
    fn parses_bing_news_rss_unwrapping_apiclick_target_and_percent_encoded_source() {
        let hits = BingNews::parse(BING_NEWS_XML).expect("valid bing news rss");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].engine, "bing news");
        assert_eq!(
            hits[0].url,
            "https://www.nationalacademies.org/read/26141/chapter/5"
        );
        assert_eq!(
            hits[0].author.as_deref(),
            Some("National Academies of Sciences, Engineering, and Medicine")
        );
        assert_eq!(
            hits[0].published.as_deref(),
            Some("2020-04-26T17:00:00Z")
        );
        assert_eq!(
            hits[1].url,
            "https://theconversation.com/astronomys-10-year-wish-list-big-money-bigger-telescopes-and-the-biggest-questions-in-science-179243"
        );

        assert!(BingNews::parse(b"<html><body>unexpected html</body></html>").is_err());
    }

    #[test]
    fn rss_decoder_handles_multibyte_utf8_across_4096_byte_header_boundary() {
        // Construct a feed whose byte index 4096 lands inside a 3-byte UTF-8 character ('あ').
        let prefix = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><rss version=\"2.0\"><channel><description>";
        assert_eq!(prefix.len() % 3, 1); // 79 bytes; adding 3-byte chars places byte 4096 mid-character (4096 % 3 == 1, 79 + 3*1339 = 4096 -> boundary? 79+3*1338 = 4093, next char is 4093..4096; add 'x' -> 80 bytes, 80 + 3*1338 = 4094, next char spans 4094..4097 so byte 4096 is inside 'あ'!).
        let filler = format!("x{}", "あ".repeat(1400));
        let xml = format!(
            "{prefix}{filler}</description><item><title>宇宙 &amp; 観測 & カッシーニ探査機</title><link>https://example.org/news/1</link><pubDate>Tue, 15 Dec 2026 11:00:00 GMT</pubDate></item></channel></rss>"
        );
        assert!(!xml.is_char_boundary(4096));
        let hits = GoogleNews::parse(xml.as_bytes()).expect("multibyte RSS parses without panic");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "宇宙 & 観測 & カッシーニ探査機");
    }
}

#[cfg(test)]
mod request_and_helper_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn q(term: &str, lang: &str, range: Option<&str>, pageno: u32) -> Query {
        Query {
            q: term.to_string(),
            categories: vec![Category::News],
            language: lang.to_string(),
            time_range: range.map(str::to_string),
            pageno,
        }
    }

    fn pairs(req: Option<RequestBuilder>) -> Vec<(String, String)> {
        req.expect("request built")
            .build()
            .unwrap()
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    fn get<'a>(p: &'a [(String, String)], k: &str) -> Option<&'a str> {
        p.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn google_news_request_skips_empty_and_later_pages_and_maps_time_ranges() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let g = GoogleNews::new();
        assert!(g.request(&q("   ", "en", None, 1), &ctx).is_none());
        assert!(g.request(&q("mars", "en", None, 2), &ctx).is_none());
        for (range, suffix) in [("day", " when:1d"), ("week", " when:7d"), ("month", " when:30d"), ("year", " when:1y")] {
            let p = pairs(g.request(&q(" mars ", "en", Some(range), 1), &ctx));
            assert_eq!(get(&p, "q"), Some(format!("mars{suffix}").as_str()));
        }
        let p = pairs(g.request(&q("mars", "en", Some("decade"), 0), &ctx));
        assert_eq!(get(&p, "q"), Some("mars"));
    }

    #[test]
    fn google_news_request_derives_hl_gl_ceid_from_language() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let g = GoogleNews::new();
        let p = pairs(g.request(&q("x", "pt-br", None, 1), &ctx));
        assert_eq!(get(&p, "hl"), Some("pt-BR"));
        assert_eq!(get(&p, "gl"), Some("BR"));
        assert_eq!(get(&p, "ceid"), Some("BR:pt"));
        let p = pairs(g.request(&q("x", "all", None, 1), &ctx));
        assert_eq!(get(&p, "hl"), Some("en-US"));
        assert_eq!(get(&p, "ceid"), Some("US:en"));
    }

    #[test]
    fn google_locale_falls_back_to_language_default_region() {
        assert_eq!(google_locale("de"), ("de".into(), "DE".into()));
        assert_eq!(google_locale("uk"), ("uk".into(), "UA".into()));
        assert_eq!(google_locale("ja"), ("ja".into(), "JP".into()));
        assert_eq!(google_locale("sw"), ("sw".into(), "US".into()));
        assert_eq!(google_locale("en_gb"), ("en".into(), "GB".into()));
        // A region that is not two letters is ignored.
        assert_eq!(google_locale("fr-123"), ("fr".into(), "FR".into()));
        assert_eq!(google_locale("fr-F1"), ("fr".into(), "FR".into()));
        assert_eq!(google_locale(""), ("en".into(), "US".into()));
    }

    #[test]
    fn bing_news_request_sets_setlang_and_interval_only_when_known() {
        let ctx = EngineCtx::new(BTreeMap::new()).unwrap();
        let b = BingNews::new();
        assert!(b.request(&q("", "en", None, 1), &ctx).is_none());
        assert!(b.request(&q("mars", "en", None, 3), &ctx).is_none());
        for (range, interval) in [("day", "interval=\"7\""), ("week", "interval=\"8\""), ("month", "interval=\"9\"")] {
            let p = pairs(b.request(&q("mars", "de-DE", Some(range), 1), &ctx));
            assert_eq!(get(&p, "qft"), Some(interval));
            assert_eq!(get(&p, "setlang"), Some("de"));
            assert_eq!(get(&p, "format"), Some("rss"));
        }
        // Bing has no year window; "auto" language sends no setlang.
        let p = pairs(b.request(&q("mars", "auto", Some("year"), 1), &ctx));
        assert_eq!(get(&p, "qft"), None);
        assert_eq!(get(&p, "setlang"), None);
    }

    #[test]
    fn unwrap_bing_redirect_extracts_target_only_from_bing_apiclick() {
        assert_eq!(
            unwrap_bing_redirect("https://www.bing.com/news/apiclick.aspx?ref=x&url=https%3a%2f%2fexample.org%2fa%3fb%3d1"),
            Some("https://example.org/a?b=1".to_string())
        );
        // Target that is not http(s) is not used; the redirect URL itself is then kept.
        let r = unwrap_bing_redirect("https://bing.com/apiclick.aspx?url=javascript%3Aalert(1)").unwrap();
        assert!(r.starts_with("https://bing.com/apiclick.aspx"));
        // A look-alike host is never unwrapped.
        let r = unwrap_bing_redirect("https://notbing.com/apiclick.aspx?url=https%3A%2F%2Fevil.example%2F").unwrap();
        assert!(r.starts_with("https://notbing.com/"));
        // Plain link passes through; garbage and non-http schemes are dropped.
        assert_eq!(unwrap_bing_redirect(" https://example.org/x "), Some("https://example.org/x".into()));
        assert_eq!(unwrap_bing_redirect("not a url"), None);
        assert_eq!(unwrap_bing_redirect("ftp://example.org/x"), None);
    }

    #[test]
    fn percent_decode_handles_utf8_invalid_and_truncated_escapes() {
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("caf%C3%A9"), "café");
        assert_eq!(percent_decode("a%2fb%2Fc"), "a/b/c");
        assert_eq!(percent_decode("100%zz"), "100%zz");
        assert_eq!(percent_decode("%4"), "%4");
        // Invalid UTF-8 becomes the replacement character instead of panicking.
        assert_eq!(percent_decode("x%FFy"), "x\u{FFFD}y");
    }

    #[test]
    fn decode_rss_accepts_rss_channel_feed_and_rejects_other_documents() {
        assert!(decode_rss(b"<RSS version=\"2.0\"></RSS>", "t").is_ok());
        assert!(decode_rss(b"<channel></channel>", "t").is_ok());
        assert!(decode_rss(b"<feed xmlns=\"http://www.w3.org/2005/Atom\"></feed>", "t").is_ok());
        let err = decode_rss(b"{\"error\":\"rate limited\"}", "bing news").unwrap_err();
        assert!(matches!(&err, EngineError::Parse(m) if m.contains("bing news")));
        // The marker is only looked for in the first 4096 bytes.
        let late = format!("{}<rss>", " ".repeat(5000));
        assert!(decode_rss(late.as_bytes(), "t").is_err());
    }

    #[test]
    fn rss_items_and_tags_ignore_lookalike_tags_and_handle_cdata_and_selfclosing() {
        let xml = "<rss><itemx>no</itemx><item a=\"1\"><title><![CDATA[A & <b>]]></title><link>l1</link></item>\
<item><title>B &amp; C</title><source /><x/></item><item><title>unterminated";
        let items = rss_items(xml);
        assert_eq!(items.len(), 2);
        assert_eq!(rss_tag(items[0], "title").as_deref(), Some("A & <b>"));
        assert_eq!(rss_tag(items[1], "title").as_deref(), Some("B & C"));
        assert_eq!(rss_tag(items[1], "source").as_deref(), Some(""));
        assert_eq!(rss_tag(items[1], "link"), None);
        // Without the space the tag is not recognised as open (documents current behaviour).
        assert_eq!(rss_tag(items[1], "x"), None);
        // <linkage> must not match <link>.
        assert_eq!(rss_tag("<linkage>z</linkage>", "link"), None);
    }

    #[test]
    fn google_news_parse_keeps_title_when_stripping_source_suffix_would_empty_it() {
        let xml = "<rss><channel><item><title>Reuters</title><link>https://example.org/1</link><source>Reuters</source></item>\
<item><title>Story - Reuters</title><link>https://example.org/2</link><source>Reuters</source></item>\
<item><title>No link</title></item>\
<item><title>Bad scheme</title><link>javascript:alert(1)</link></item>\
<item><title></title><link>https://example.org/3</link></item></channel></rss>";
        let hits = GoogleNews::parse(xml.as_bytes()).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Reuters");
        assert_eq!(hits[1].title, "Story");
        assert_eq!(hits[1].author.as_deref(), Some("Reuters"));
    }
}

#[allow(unexpected_cfgs)]
#[cfg(all(test, engine_media))]
mod integrated_rss_router_tests {
    use super::*;
    use crate::core::router;
    use axum::{http::StatusCode, routing::get};
    use serde_json::Value;
    use std::{collections::BTreeMap, net::Ipv4Addr};

    #[tokio::test]
    async fn rss_news_adapters_serve_recorded_feeds_through_core_router() {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();

        let app = router(
            vec![
                Box::new(GoogleNews::with_endpoint(format!("http://{addr}/gnews"))),
                Box::new(BingNews::with_endpoint(format!("http://{addr}/bnews"))),
            ],
            EngineCtx::new(BTreeMap::new()).unwrap(),
        )
        .unwrap()
        .route(
            "/gnews",
            get(|| async {
                (
                    StatusCode::OK,
                    include_str!("../../../tests/fixtures/google-news/astronomy.xml"),
                )
            }),
        )
        .route(
            "/bnews",
            get(|| async {
                (
                    StatusCode::OK,
                    include_str!("../../../tests/fixtures/bing-news/astronomy.xml"),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let reply: Value = client
            .get(format!("http://{addr}/search"))
            .query(&[
                ("q", "astronomy"),
                ("categories", "news"),
                ("engines", "google news,bing news"),
                ("format", "json"),
            ])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let results = reply["results"].as_array().unwrap();
        assert_eq!(results.len(), 4);
        assert!(results.iter().all(|r| r["publishedDate"].as_str().is_some()));
        server.abort();
    }

    #[test]
    fn google_locale_prefers_explicit_region_then_language_default() {
        assert_eq!(google_locale("pt-BR"), ("pt".into(), "BR".into()));
        assert_eq!(google_locale(" de_at "), ("de".into(), "AT".into()));
        assert_eq!(google_locale("en"), ("en".into(), "US".into()));
        assert_eq!(google_locale("ja"), ("ja".into(), "JP".into()));
        assert_eq!(google_locale("uk"), ("uk".into(), "UA".into()));
        // A non-alphabetic or wrong-length region falls back to the default.
        assert_eq!(google_locale("fr-123"), ("fr".into(), "FR".into()));
        assert_eq!(google_locale("es-1A"), ("es".into(), "ES".into()));
    }

    #[test]
    fn bing_redirect_unwraps_only_bing_hosts_with_http_targets() {
        assert_eq!(
            unwrap_bing_redirect(
                "https://www.bing.com/news/apiclick.aspx?ref=x&url=https%3A%2F%2Fexample.org%2Fa%3Fb%3D1"
            )
            .as_deref(),
            Some("https://example.org/a?b=1")
        );
        // A non-http target is not unwrapped; the (bing) link itself is kept.
        let kept = unwrap_bing_redirect(
            "https://www.bing.com/news/apiclick.aspx?url=javascript%3Aalert(1)",
        )
        .unwrap();
        assert!(kept.starts_with("https://www.bing.com/"), "{kept}");
        // A lookalike host is never unwrapped.
        let other = unwrap_bing_redirect(
            "https://notbing.com/apiclick.aspx?url=https%3A%2F%2Fevil.example%2F",
        )
        .unwrap();
        assert!(other.starts_with("https://notbing.com/"), "{other}");
        // A bing path without apiclick is a plain link.
        let plain = unwrap_bing_redirect("https://www.bing.com/news/x?url=https%3A%2F%2Fa.b%2F")
            .unwrap();
        assert!(plain.starts_with("https://www.bing.com/news/x"), "{plain}");
        assert_eq!(unwrap_bing_redirect("not a url"), None);
        assert_eq!(unwrap_bing_redirect("ftp://example.org/x"), None);
    }

    #[test]
    fn percent_decode_handles_utf8_invalid_and_truncated_escapes() {
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("a%20b%2Fc"), "a b/c");
        assert_eq!(percent_decode("%C3%A9"), "é");
        assert_eq!(percent_decode("%zz1"), "%zz1");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("%41"), "A");
        assert!(percent_decode("%FF").contains('\u{FFFD}'));
    }
}
