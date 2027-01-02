//! The language of the pages `ragon web` serves before sign-in and on the account side: sign-in,
//! Account, the Devices page and the refusal frame, in the 20 languages of the apps.
//!
//! The language is chosen on the server before a page renders: the `ragon_language` cookie when it
//! names a supported code, else the first supported language of `Accept-Language` in q order, else
//! English. Every translatable element of the static pages carries `data-i18n="access.<page>.<name>"`
//! and holds its English text as inner HTML; `static/i18n/en.json` is that text, checked by a test.
//! [`localize`] sets `<html lang dir>` and swaps each marked element's inner HTML, and each
//! `data-i18n-placeholder` / `-title` / `-aria-label` attribute, for the locale's value, keeping the
//! English where a key is missing. Pages built in Rust ask [`text`]. The scripts' strings (keys
//! `access.js.*`) go to the page as a JSON data block, which `script-src 'self'` does not block.

use std::collections::HashMap;
use std::sync::OnceLock;

use axum::http::HeaderMap;
use axum::http::header;

/// The cookie that names the reader's language (the apps' language setting writes it).
pub const COOKIE: &str = "ragon_language";
/// The languages, each with its table.
const TABLES: [(&str, &str); 20] = [
    ("en", include_str!("../static/i18n/en.json")),
    ("zh", include_str!("../static/i18n/zh.json")),
    ("hi", include_str!("../static/i18n/hi.json")),
    ("es", include_str!("../static/i18n/es.json")),
    ("ar", include_str!("../static/i18n/ar.json")),
    ("fr", include_str!("../static/i18n/fr.json")),
    ("bn", include_str!("../static/i18n/bn.json")),
    ("pt", include_str!("../static/i18n/pt.json")),
    ("id", include_str!("../static/i18n/id.json")),
    ("ur", include_str!("../static/i18n/ur.json")),
    ("ru", include_str!("../static/i18n/ru.json")),
    ("de", include_str!("../static/i18n/de.json")),
    ("ja", include_str!("../static/i18n/ja.json")),
    ("pcm", include_str!("../static/i18n/pcm.json")),
    ("mr", include_str!("../static/i18n/mr.json")),
    ("vi", include_str!("../static/i18n/vi.json")),
    ("te", include_str!("../static/i18n/te.json")),
    ("sw", include_str!("../static/i18n/sw.json")),
    ("ha", include_str!("../static/i18n/ha.json")),
    ("tr", include_str!("../static/i18n/tr.json")),
];

type Table = HashMap<String, String>;

fn tables() -> &'static HashMap<&'static str, Table> {
    static ALL: OnceLock<HashMap<&'static str, Table>> = OnceLock::new();
    ALL.get_or_init(|| {
        TABLES
            .iter()
            .map(|(code, source)| (*code, serde_json::from_str::<Table>(source).unwrap_or_default()))
            .collect()
    })
}

fn supported(code: &str) -> Option<&'static str> {
    TABLES.iter().map(|(known, _)| *known).find(|known| *known == code)
}

/// The language code of one `Accept-Language` tag: its primary subtag, lowercased, `_` or `-` split.
fn primary(tag: &str) -> Option<&'static str> {
    let primary = tag.split(['-', '_']).next()?.trim().to_ascii_lowercase();
    supported(&primary)
}

/// The supported code the request asks for: the cookie, then `Accept-Language` by q, else `en`.
pub fn locale(headers: &HeaderMap) -> &'static str {
    let cookie = headers.get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok()).flat_map(|line| line.split(';')).find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name.trim() == COOKIE).then(|| supported(value.trim())).flatten()
    });
    if let Some(code) = cookie {
        return code;
    }
    let Some(accept) = headers.get(header::ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()) else {
        return "en";
    };
    let mut ranked: Vec<(f32, usize, &'static str)> = Vec::new();
    for (index, item) in accept.split(',').enumerate() {
        let mut parts = item.split(';');
        let Some(code) = parts.next().and_then(primary) else { continue };
        let q = parts
            .find_map(|param| param.trim().strip_prefix("q=").map(|value| value.trim().parse::<f32>().unwrap_or(0.0)))
            .unwrap_or(1.0);
        if q > 0.0 {
            ranked.push((q, index, code));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    ranked.first().map_or("en", |entry| entry.2)
}

/// The `lang` attribute for a code: the code, with `zh` as Simplified Chinese.
pub fn lang_attr(code: &str) -> &str {
    if code == "zh" { "zh-Hans" } else { code }
}

/// The `dir` attribute for a code: right to left for Arabic and Urdu.
pub fn dir_attr(code: &str) -> &'static str {
    if matches!(code, "ar" | "ur") { "rtl" } else { "ltr" }
}

fn lookup(key: &str, code: &str) -> Option<&'static str> {
    tables().get(code).and_then(|table| table.get(key)).filter(|value| !value.trim().is_empty()).map(String::as_str)
}

/// The text of a key in a language, else the English, else the key itself.
pub fn text(key: &str, code: &str) -> String {
    lookup(key, code).or_else(|| lookup(key, "en")).unwrap_or(key).to_string()
}

/// [`text`] with each `{name}` replaced by its value (the caller escapes a value that goes into HTML).
pub fn text_with(key: &str, code: &str, values: &[(&str, &str)]) -> String {
    let mut out = text(key, code);
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// A message written in English by a caller, in the reader's language when the English is a value
/// of the table (compared without its trailing newline); otherwise as it came.
pub fn translate_message(english: &str, code: &str) -> String {
    static REVERSE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let reverse = REVERSE.get_or_init(|| {
        let mut map = HashMap::new();
        if let Some(en) = tables().get("en") {
            for (key, value) in en {
                map.entry(value.as_str()).or_insert(key.as_str());
            }
        }
        map
    });
    let trimmed = english.trim_end();
    match reverse.get(trimmed) {
        Some(key) => text(key, code),
        None => english.to_string(),
    }
}

fn escape_attribute(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The value of attribute `name` in a start tag, with where it sits (`name="value"` after a space).
fn attribute<'a>(tag: &'a str, name: &str) -> Option<(std::ops::Range<usize>, &'a str)> {
    let needle = format!(" {name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = start + tag[start..].find('"')?;
    Some((start..end, &tag[start..end]))
}

/// `<html dir lang>` for a code: the first `<html` start tag gets both.
fn set_root(page: &str, code: &str) -> String {
    let Some(start) = page.find("<html") else { return page.to_string() };
    let Some(length) = page[start..].find('>') else { return page.to_string() };
    let end = start + length;
    let mut tag = page[start..end].to_string();
    match attribute(&tag, "lang") {
        Some((range, _)) => tag.replace_range(range, lang_attr(code)),
        None => tag.insert_str("<html".len(), &format!(" lang=\"{}\"", lang_attr(code))),
    }
    tag.insert_str("<html".len(), &format!(" dir=\"{}\"", dir_attr(code)));
    format!("{}{}{}", &page[..start], tag, &page[end..])
}

/// Swaps one start tag's marked attributes for the locale's values.
fn localize_attributes(tag: &str, code: &str) -> String {
    let mut out = tag.to_string();
    for name in ["placeholder", "title", "aria-label"] {
        let Some((_, key)) = attribute(&out, &format!("data-i18n-{name}")).map(|(range, value)| (range, value.to_string())) else { continue };
        let Some(value) = lookup(&key, code) else { continue };
        if let Some((range, _)) = attribute(&out, name) {
            out.replace_range(range, &escape_attribute(value));
        }
    }
    out
}

/// A page in the language of the request: `lang` and `dir` of `<html>`, the inner HTML of every
/// `data-i18n` element and the marked attributes, and the scripts' strings as a JSON data block.
pub fn localize(page: &str, headers: &HeaderMap) -> String {
    localize_to(page, locale(headers))
}

/// [`localize`] for a code.
pub fn localize_to(page: &str, code: &str) -> String {
    let page = set_root(page, code);
    let mut out = String::with_capacity(page.len() + 256);
    let mut rest = page.as_str();
    let mut block_placed = code == "en";
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let is_tag = rest.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic);
        let Some(close) = rest.find('>').filter(|_| is_tag) else {
            // A comment, a doctype or a closing tag: copied up to its `>`.
            let upto = rest.find('>').map_or(rest.len(), |at| at + 1);
            out.push_str(&rest[..upto]);
            rest = &rest[upto..];
            continue;
        };
        let tag = &rest[..=close];
        if !block_placed && tag.starts_with("<script") && ["/signin.js", "/account.js", "/invite.js"].iter().any(|script| tag.contains(&format!("src=\"{script}\""))) {
            out.push_str(&json_block(code));
            block_placed = true;
        }
        out.push_str(&localize_attributes(tag, code));
        rest = &rest[close + 1..];
        let Some((_, key)) = attribute(tag, "data-i18n") else { continue };
        let name: String = tag[1..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        let closing = format!("</{name}>");
        let (Some(end), Some(value)) = (rest.find(&closing), lookup(key, code)) else { continue };
        out.push_str(value);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The JSON data block with a language's `access.js.*` strings, `<` escaped so nothing in a value can
/// end the block. Empty when the language has none of them.
pub fn json_block(code: &str) -> String {
    let Some(table) = tables().get(code) else { return String::new() };
    let strings: std::collections::BTreeMap<&str, &str> = table
        .iter()
        .filter(|(key, value)| key.starts_with("access.js.") && !value.trim().is_empty())
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    block_of(&strings)
}

/// The data block for some strings; empty when there are none.
fn block_of(strings: &std::collections::BTreeMap<&str, &str>) -> String {
    if strings.is_empty() {
        return String::new();
    }
    let json = serde_json::to_string(strings).unwrap_or_else(|_| "{}".to_string()).replace('<', "\\u003c");
    format!("<script type=\"application/json\" id=\"ragon-i18n\">{json}</script>\n")
}

/// What a localized HTML response adds: the page depends on the language headers.
pub fn vary(response: &mut axum::response::Response) {
    response.headers_mut().append(header::VARY, axum::http::HeaderValue::from_static("Accept-Language, Cookie"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const PAGES: [(&str, &str); 9] = [
        ("login", include_str!("../static/login.html")),
        ("public-signin", include_str!("../static/public-signin.html")),
        ("account", include_str!("../static/account.html")),
        ("invite", include_str!("../static/invite.html")),
        ("invite-plain", include_str!("../static/invite-plain.html")),
        ("locked-form", include_str!("../static/locked-form.html")),
        ("locked", include_str!("../static/locked.html")),
        ("login-failed", include_str!("../static/login-failed.html")),
        ("placeholder", include_str!("../static/placeholder.html")),
    ];

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn table(code: &str) -> Table {
        let source = TABLES.iter().find(|(known, _)| *known == code).unwrap().1;
        serde_json::from_str(source).unwrap_or_else(|err| panic!("{code}.json: {err}"))
    }

    /// Every (key, English) a page marks: elements by inner HTML, attributes by their value.
    fn markers(page: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        let mut rest = page;
        while let Some(open) = rest.find('<') {
            rest = &rest[open..];
            let Some(close) = rest.find('>') else { break };
            let tag = &rest[..=close];
            rest = &rest[close + 1..];
            if !tag.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic) {
                continue;
            }
            for name in ["placeholder", "title", "aria-label"] {
                if let (Some((_, key)), Some((_, value))) = (attribute(tag, &format!("data-i18n-{name}")), attribute(tag, name)) {
                    found.push((key.to_string(), value.to_string()));
                }
            }
            if let Some((_, key)) = attribute(tag, "data-i18n") {
                let name: String = tag[1..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
                let end = rest.find(&format!("</{name}>")).expect("a marked element is closed");
                found.push((key.to_string(), rest[..end].to_string()));
            }
        }
        found
    }

    fn tags_of(value: &str) -> Vec<String> {
        let mut tags = Vec::new();
        let mut rest = value;
        while let Some(open) = rest.find('<') {
            let Some(close) = rest[open..].find('>') else { break };
            tags.push(rest[open..=open + close].to_string());
            rest = &rest[open + close + 1..];
        }
        tags.sort();
        tags
    }

    fn placeholders_of(value: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut rest = value;
        while let Some(open) = rest.find('{') {
            let Some(close) = rest[open..].find('}') else { break };
            names.push(rest[open..=open + close].to_string());
            rest = &rest[open + close + 1..];
        }
        names.sort();
        names
    }

    #[test]
    fn the_cookie_beats_accept_language() {
        let map = headers(&[(header::COOKIE, "a=b; ragon_language=ja; c=d"), (header::ACCEPT_LANGUAGE, "de")]);
        assert_eq!(locale(&map), "ja");
        let unknown = headers(&[(header::COOKIE, "ragon_language=xx"), (header::ACCEPT_LANGUAGE, "de")]);
        assert_eq!(locale(&unknown), "de");
    }

    #[test]
    fn accept_language_is_read_in_q_order_by_primary_subtag() {
        let map = headers(&[(header::ACCEPT_LANGUAGE, "xx, fr;q=0.4, es-MX;q=0.8, de;q=0")]);
        assert_eq!(locale(&map), "es");
        assert_eq!(locale(&headers(&[(header::ACCEPT_LANGUAGE, "zh-TW,en;q=0.5")])), "zh");
        assert_eq!(locale(&headers(&[(header::ACCEPT_LANGUAGE, "pt_BR")])), "pt");
        assert_eq!(locale(&headers(&[(header::ACCEPT_LANGUAGE, "tlh, xx-YY")])), "en");
        assert_eq!(locale(&HeaderMap::new()), "en");
    }

    #[test]
    fn html_attributes_follow_the_language() {
        assert_eq!((lang_attr("zh"), dir_attr("zh")), ("zh-Hans", "ltr"));
        assert_eq!((lang_attr("ar"), dir_attr("ar")), ("ar", "rtl"));
        assert_eq!(dir_attr("ur"), "rtl");
        assert_eq!(dir_attr("en"), "ltr");
    }

    #[test]
    fn the_arabic_locked_page_is_right_to_left_with_its_arabic_title() {
        let title = table("ar").get("access.locked.title").cloned().unwrap_or_default();
        assert!(!title.is_empty(), "ar.json lacks access.locked.title");
        let page = localize(crate::assets::LOCKED_HTML, &headers(&[(header::ACCEPT_LANGUAGE, "ar-EG,ar;q=0.9")]));
        assert!(page.contains("<html dir=\"rtl\" lang=\"ar\" data-unpaired=\"1\">"), "{page}");
        assert!(page.contains(&format!("<h1 data-i18n=\"access.locked.title\">{title}</h1>")), "{page}");
        assert!(!page.contains("Sign in to Ragon"));
    }

    #[test]
    fn the_sign_in_page_says_once_in_every_language_that_pairing_was_replaced() {
        for (code, _) in TABLES {
            let cookie = headers(&[(header::COOKIE, &format!("ragon_language={code}"))]);
            let page = crate::assets::locked_page(false, true, true, &cookie);
            let row = table(code);
            assert!(page.contains(row["access.locked.pairingReplaced"].as_str()), "{code}: {page}");
            assert!(page.contains("id=\"signin-form\""), "{code}");
            assert!(!page.contains("/pair") || page.contains("/pair.css"), "{code}");
            assert!(!page.contains("href=\"/pair\""), "{code}");
            let plain = crate::assets::locked_page(false, false, false, &cookie);
            assert!(plain.contains(row["access.locked.noAccount"].as_str()), "{code}");
            assert!(!plain.contains(row["access.locked.pairingReplaced"].as_str()), "{code}");
            assert!(!plain.contains("id=\"signin-form\""), "{code}");
        }
    }

    #[test]
    fn a_marked_attribute_is_replaced_and_escaped() {
        let tag = "<input placeholder=\"My phone\" data-i18n-placeholder=\"access.pair.namePlaceholder\">";
        let ja = table("ja");
        let expected = format!("<input placeholder=\"{}\" data-i18n-placeholder=\"access.pair.namePlaceholder\">", escape_attribute(&ja["access.pair.namePlaceholder"]));
        assert_eq!(localize_attributes(tag, "ja"), expected);
        assert_eq!(localize_attributes(tag, "en"), tag);
        assert_eq!(escape_attribute("a\"<&"), "a&quot;&lt;&amp;");
    }

    #[test]
    fn a_missing_key_keeps_the_english_inner_html() {
        let page = "<html lang=\"en\"><body><p data-i18n=\"access.nope\">Stay <code>x</code></p></body></html>";
        let out = localize_to(page, "de");
        assert!(out.contains("<p data-i18n=\"access.nope\">Stay <code>x</code></p>"));
        assert!(out.starts_with("<html dir=\"ltr\" lang=\"de\">"), "{out}");
        assert_eq!(text("access.nope", "de"), "access.nope");
        assert_eq!(text("access.devices.title", "xx"), "Devices");
    }

    #[test]
    fn the_json_block_escapes_angle_brackets_and_holds_only_script_keys() {
        let block = json_block("de");
        if table("de").keys().any(|key| key.starts_with("access.js.")) {
            assert!(block.starts_with("<script type=\"application/json\" id=\"ragon-i18n\">"));
            assert!(!block.contains("access.pair"));
            let inner = block.split_once('>').unwrap().1.rsplit_once("</script>").unwrap().0;
            assert!(!inner.contains('<'));
            assert!(serde_json::from_str::<HashMap<String, String>>(inner).is_ok());
        }
        let hostile = block_of(&[("access.js.x", "</script><b>")].into_iter().collect());
        let inner = hostile.split_once('>').unwrap().1.rsplit_once("</script>").unwrap().0;
        assert!(!inner.contains('<') && inner.contains("\\u003c/script>"), "{hostile}");
        let parsed: HashMap<String, String> = serde_json::from_str(inner).unwrap();
        assert_eq!(parsed["access.js.x"], "</script><b>");
        assert_eq!(block_of(&Default::default()), "");
    }

    #[test]
    fn the_script_block_goes_before_the_pages_own_script() {
        let page = localize_to(crate::assets::ACCOUNT_HTML, "fr");
        if table("fr").keys().any(|key| key.starts_with("access.js.")) {
            let block = page.find("id=\"ragon-i18n\"").unwrap();
            assert!(block < page.find("<script src=\"/account.js\"").unwrap());
        }
        assert!(!localize_to(crate::assets::ACCOUNT_HTML, "en").contains("ragon-i18n"));
    }

    #[test]
    fn english_pages_serve_unchanged_but_for_the_root_attributes() {
        for (name, page) in PAGES {
            let served = localize_to(page, "en");
            if !page.contains("<html") {
                // A fragment that is placed into a page has no root of its own.
                assert_eq!(served, *page, "{name}");
                continue;
            }
            assert!(served.contains("<html dir=\"ltr\" lang=\"en\""), "{name}");
            assert_eq!(served.replacen("<html dir=\"ltr\" lang=\"en\"", "<html lang=\"en\"", 1), page, "{name}");
        }
    }

    #[test]
    fn the_english_table_is_the_text_of_the_pages_and_of_the_scripts() {
        let en = table("en");
        for (name, page) in PAGES {
            let marked = markers(page);
            assert!(!marked.is_empty(), "{name}");
            for (key, value) in marked {
                assert_eq!(en.get(&key), Some(&value), "{name}: {key}");
            }
        }
        // `t("access.js.key", "English")` in the scripts says what en.json says.
        let call = regex::Regex::new(r#"\bt\("(access\.js\.[A-Za-z]+)", "((?:[^"\\]|\\.)*)""#).unwrap();
        for (name, script) in [("login.js", crate::assets::LOGIN_JS), ("account.js", crate::assets::ACCOUNT_JS), ("invite.js", crate::assets::INVITE_JS)] {
            let calls: Vec<_> = call.captures_iter(script).collect();
            assert!(!calls.is_empty(), "{name}");
            for found in calls {
                assert_eq!(en.get(&found[1]), Some(&found[2].to_string()), "{name}: {}", &found[1]);
            }
        }
        // Every key the Rust sources name exists.
        let named = regex::Regex::new(r#""(access\.[A-Za-z]+\.[A-Za-z0-9]+)""#).unwrap();
        for source in [include_str!("devices.rs"), include_str!("assets.rs"), include_str!("server.rs")] {
            for found in named.captures_iter(source) {
                assert!(en.contains_key(&found[1]), "{} is not in en.json", &found[1]);
            }
        }
    }

    #[test]
    fn every_locale_has_every_key_with_the_same_tags_and_placeholders() {
        let en = table("en");
        for (code, _) in TABLES {
            let row = table(code);
            for (key, value) in &row {
                assert!(en.contains_key(key), "{code}: {key} is not in en.json");
                assert!(!value.trim().is_empty(), "{code}: {key} is empty");
                assert_eq!(tags_of(value), tags_of(&en[key]), "{code}: {key} tags");
                assert_eq!(placeholders_of(value), placeholders_of(&en[key]), "{code}: {key} placeholders");
            }
            assert_eq!(row.len(), en.len(), "{code} lacks {} keys", en.len() - row.len().min(en.len()));
        }
    }

    #[test]
    fn a_message_is_translated_by_its_english_text() {
        let english = "Requests from other sites are refused.\n";
        assert_eq!(translate_message(english, "en"), "Requests from other sites are refused.");
        assert_eq!(translate_message("Something else\n", "de"), "Something else\n");
        let de = table("de");
        if let Some(value) = de.get("access.refusal.otherSites") {
            assert_eq!(&translate_message(english, "de"), value);
        }
    }
}
