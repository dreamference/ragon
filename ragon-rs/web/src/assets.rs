//! What `ragon web` serves from its own binary: the Ragon UI build (embedded by `build.rs`
//! from `RAGON_WEB_UI_DIST`), the browser's bridge script, and the few pages shown before signing in.

use axum::http::HeaderMap;

use crate::access_i18n::locale;
use crate::access_i18n::localize;
use crate::access_i18n::localize_to;
use crate::access_i18n::translate_message;

include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

pub const BRIDGE_JS: &str = concat!(include_str!("../static/device-session.js"), "\n", include_str!("../static/bridge.js"));
pub const PAIR_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/pair.css"));
pub const APP_ICON: &[u8] = include_bytes!("../static/ragon-app-icon.png");
pub const LOCKED_HTML: &str = include_str!("../static/locked.html");
pub const ACCOUNT_HTML: &str = include_str!("../static/account.html");
pub const ACCOUNT_JS: &str = concat!(include_str!("../static/device-session.js"), "\n", include_str!("../static/account.js"));
pub const LOGIN_FAILED_HTML: &str = include_str!("../static/login-failed.html");
pub const LOGIN_HTML: &str = include_str!("../static/login.html");
/// The page behind an invite or reset link, and its script.
pub const INVITE_HTML: &str = include_str!("../static/invite.html");
/// What another machine gets over plain HTTP in its place.
pub const INVITE_PLAIN_HTML: &str = include_str!("../static/invite-plain.html");
pub const INVITE_JS: &str = include_str!("../static/invite.js");
pub const LOGIN_JS: &str = concat!(include_str!("../static/device-session.js"), "\n", include_str!("../static/login.js"));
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

/// [`locked_html`] in the reader's language: the account sign-in form when this node serves an
/// account (else a line saying how to create one), and, for a browser paired before sign-in
/// replaced pairing, the line saying so.
pub fn locked_page(front: bool, offered: bool, paired_before: bool, headers: &HeaderMap) -> String {
    let mut page = locked_html(front);
    if offered {
        page = page
            .replace("data-unpaired=\"1\"", "data-unpaired=\"1\" data-app-session=\"1\" data-browser-signin=\"1\"")
            .replace("<!-- password sign-in -->", include_str!("../static/locked-form.html"));
    } else {
        page = page.replace("<!-- password sign-in -->", NO_ACCOUNT_LINE);
    }
    if paired_before {
        page = page.replace("<!-- pairing replaced -->", PAIRING_REPLACED_LINE);
    }
    localize(&page, headers)
}

/// What the sign-in page says to a browser that was paired before (once: the cookie is cleared).
const PAIRING_REPLACED_LINE: &str =
    "<p class=\"notice\" role=\"status\" data-i18n=\"access.locked.pairingReplaced\">Pairing was replaced by sign-in. Use your Ragon username and password.</p>";

/// What the sign-in page says on a node that serves no account yet.
const NO_ACCOUNT_LINE: &str =
    "<p data-i18n=\"access.locked.noAccount\">This node has no Ragon account yet. Run <code>ragon login</code> on the Ragon machine to create one, then sign in here.</p>";

/// The sign-in, device-approval and application-consent page with task-specific title and heading.
pub fn login_html(title: &str, heading: &str, app_session: bool, verified_client: Option<(&str, &str)>) -> String {
    login_page_in(title, heading, app_session, verified_client, "en")
}

/// [`login_html`] in the reader's language.
pub fn login_page(
    title: &str,
    heading: &str,
    app_session: bool,
    verified_client: Option<(&str, &str)>,
    headers: &HeaderMap,
) -> String {
    login_page_in(title, heading, app_session, verified_client, locale(headers))
}

fn replace_element_text(page: &str, open_prefix: &str, close_tag: &str, new_inner: &str) -> String {
    let Some(start) = page.find(open_prefix) else { return page.to_string() };
    let Some(gt) = page[start..].find('>') else { return page.to_string() };
    let inner_start = start + gt + 1;
    let Some(end_rel) = page[inner_start..].find(close_tag) else { return page.to_string() };
    format!("{}{}{}", &page[..inner_start], new_inner, &page[inner_start + end_rel..])
}

fn login_page_in(
    title: &str,
    heading: &str,
    app_session: bool,
    verified_client: Option<(&str, &str)>,
    language: &str,
) -> String {
    let mut attrs = String::new();
    if app_session {
        attrs.push_str(" data-app-session=\"1\"");
    }
    if let Some((app, host)) = verified_client {
        attrs.push_str(&format!(" data-authorize-app=\"{}\"", escape(app)));
        if !host.is_empty() {
            attrs.push_str(&format!(" data-authorize-host=\"{}\"", escape(host)));
        }
    }
    let base = if language == "en" {
        LOGIN_HTML.replacen("<html lang=\"en\">", &format!("<html lang=\"en\"{attrs}>"), 1)
    } else {
        let loc = localize_to(LOGIN_HTML, language);
        if let Some(end) = loc.find('>') {
            format!("{}{attrs}{}", &loc[..end], &loc[end..])
        } else {
            loc
        }
    };
    let loc_title = if title == "Sign in" && language != "en" {
        None
    } else {
        Some(format!("{} - Ragon", escape(&translate_message(title, language))))
    };
    let loc_heading = if heading == "Sign in" && language != "en" {
        None
    } else {
        Some(escape(&translate_message(heading, language)))
    };
    let mut out = base;
    if let Some(t) = loc_title {
        out = replace_element_text(&out, "<title", "</title>", &t);
    }
    if let Some(h) = loc_heading {
        out = replace_element_text(&out, "<h1 id=\"page-title\"", "</h1>", &h);
    }
    out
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
        for page in [LOCKED_HTML, ACCOUNT_HTML, LOGIN_HTML, INVITE_HTML, INVITE_PLAIN_HTML, LOGIN_FAILED_HTML, PLACEHOLDER_HTML] {
            assert!(page.contains(r#"rel="stylesheet" href="/pair.css""#));
            assert!(page.contains(r#"rel="icon" href="/ragon-app-icon.png""#));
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
