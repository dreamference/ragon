//! What `ragon web` serves from its own binary: the Ragon UI build (embedded by `build.rs`
//! from `RAGON_WEB_UI_DIST`), the browser's bridge script, and the few pages shown before signing in.

use axum::http::HeaderMap;

use crate::access_i18n::locale;
use crate::access_i18n::localize;
use crate::access_i18n::localize_to;
use crate::access_i18n::translate_message;

include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

pub const BRIDGE_JS: &str = include_str!("../static/bridge.js");
pub const PAIR_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/pair.css"));
pub const LOCKED_HTML: &str = include_str!("../static/locked.html");
pub const ACCOUNT_HTML: &str = include_str!("../static/account.html");
pub const ACCOUNT_JS: &str = include_str!("../static/account.js");
pub const LOGIN_FAILED_HTML: &str = include_str!("../static/login-failed.html");
pub const LOGIN_HTML: &str = include_str!("../static/login.html");
pub const LOGIN_JS: &str = include_str!("../static/login.js");
const PAIR_HTML: &str = include_str!("../static/pair.html");
const PLACEHOLDER_HTML: &str = include_str!("../static/placeholder.html");

/// The tag that gives the page `window.electronBridge`, placed before the UI's own scripts.
pub const BRIDGE_TAG: &str = r#"<script src="/bridge.js"></script>"#;

pub fn ui_asset(path: &str) -> Option<&'static [u8]> {
    UI_ASSETS.iter().find(|(name, _)| *name == path).map(|(_, bytes)| *bytes)
}

/// The UI's `index.html` with the bridge script first in `<head>`, or the placeholder when this
/// binary was built without the UI.
pub fn index_html() -> String {
    match ui_asset("index.html") {
        Some(bytes) => with_bridge(&String::from_utf8_lossy(bytes)),
        None => PLACEHOLDER_HTML.to_string(),
    }
}

/// [`index_html`] for a request: the placeholder page is in the reader's language.
pub fn index_page(headers: &HeaderMap) -> String {
    match ui_asset("index.html") {
        Some(_) => index_html(),
        None => localize(PLACEHOLDER_HTML, headers),
    }
}

/// Puts the bridge tag right after `<head>`, so it runs before any module script.
pub fn with_bridge(page: &str) -> String {
    let lower = page.to_ascii_lowercase();
    match lower.find("<head") {
        Some(start) => {
            let end = lower[start..].find('>').map_or(page.len(), |offset| start + offset + 1);
            format!("{}\n    {BRIDGE_TAG}{}", &page[..end], &page[end..])
        }
        None => format!("{BRIDGE_TAG}\n{page}"),
    }
}

/// The sign-in page (`locked.html`), including `/bridge.js` only when served on the configured
/// HTTPS front where a Telegram Mini App may launch unpaired (CHAT_REPOS §12.1 G2).
pub fn locked_html(front: bool) -> String {
    if front {
        with_bridge(LOCKED_HTML)
    } else {
        LOCKED_HTML.to_string()
    }
}

/// [`locked_html`] in the reader's language.
pub fn locked_page(front: bool, headers: &HeaderMap) -> String {
    localize(&locked_html(front), headers)
}

/// The pairing page, with a message above the form when there is one.
pub fn pair_html(message: Option<&str>) -> String {
    pair_html_with(message, None)
}

/// The pairing page with the code field filled in, as the Devices page's QR code links to it.
pub fn pair_html_with(message: Option<&str>, code: Option<&str>) -> String {
    pair_page(message, code, &HeaderMap::new())
}

/// The pairing page in the reader's language. A message written in English that the table holds is
/// shown translated.
pub fn pair_page(message: Option<&str>, code: Option<&str>, headers: &HeaderMap) -> String {
    let language = locale(headers);
    let message = message
        .map(|text| format!("<p class=\"error\">{}</p>", escape(&translate_message(text, language))))
        .unwrap_or_default();
    localize_to(PAIR_HTML, language).replace("<!--MESSAGE-->", &message).replace("<!--CODE-->", &escape(code.unwrap_or_default()))
}

/// The login-failed, sign-in, account and placeholder pages, localized.
pub fn localized(page: &str, headers: &HeaderMap) -> String {
    localize(page, headers)
}

/// The refusal frame in a language; `title` is already in it, `message` and the link labels are
/// English the table may hold.
pub(crate) fn refusal_page_in(title: &str, message: &str, language: &str, links: &[(&str, &str)]) -> String {
    let message = translate_message(message, language);
    let mut body = format!("<h1>{}</h1>\n<p class=\"error\">{}</p>", escape(title), escape(message.trim_end()));
    if !links.is_empty() {
        let items: Vec<String> = links
            .iter()
            .map(|(href, label)| format!("<a href=\"{}\">{}</a>", escape(href), escape(&translate_message(label, language))))
            .collect();
        body.push_str(&format!("\n<p>{}</p>", items.join(" · ")));
    }
    crate::devices::page_in(language, title, &body)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).as_deref() {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_pages_serve_the_shared_desktop_controls_and_themes() {
        let design = include_str!("../static/design.css");
        assert!(PAIR_CSS.contains(design));
        for page in [LOCKED_HTML, ACCOUNT_HTML, LOGIN_HTML, LOGIN_FAILED_HTML, PAIR_HTML, PLACEHOLDER_HTML] {
            assert!(page.contains(r#"rel="stylesheet" href="/pair.css""#));
        }
    }

    #[test]
    fn the_bridge_goes_first_in_head() {
        let page = "<!doctype html>\n<html><HEAD lang=x>\n<script type=\"module\" src=\"./assets/a.js\"></script></head></html>";
        let served = with_bridge(page);
        let bridge = served.find(BRIDGE_TAG).unwrap();
        assert!(bridge < served.find("./assets/a.js").unwrap());
        assert!(served.starts_with("<!doctype html>\n<html><HEAD lang=x>"));
    }

    #[test]
    fn the_pair_page_escapes_its_message() {
        assert!(pair_html(Some("<b>")).contains("&lt;b&gt;"));
        assert!(!pair_html(None).contains("<!--MESSAGE-->"));
        assert!(!pair_html(None).contains("<!--CODE-->"));
        assert!(pair_html_with(None, Some("01234567")).contains("value=\"01234567\""));
    }

    #[test]
    fn the_pair_page_escapes_a_quote_in_its_message_and_its_code() {
        assert!(pair_html(Some("say \"hi\"")).contains("say &quot;hi&quot;"));
        let page = pair_html_with(None, Some("\"><b>x"));
        assert!(page.contains("&quot;&gt;&lt;b&gt;x"), "{page}");
        assert!(!page.contains("<b>x"), "{page}");
    }

    #[test]
    fn a_page_without_a_head_gets_the_bridge_first() {
        let page = "<p>no head</p>";
        assert_eq!(with_bridge(page), format!("{BRIDGE_TAG}\n{page}"));
    }

    #[test]
    fn locked_html_includes_the_bridge_only_on_the_front() {
        assert!(!locked_html(false).contains(BRIDGE_TAG));
        assert!(locked_html(true).contains(BRIDGE_TAG));
    }
}
