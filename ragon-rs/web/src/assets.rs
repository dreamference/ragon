//! What `ragon web` serves from its own binary: the Ragon UI build (embedded by `build.rs`
//! from `RAGON_WEB_UI_DIST`), the browser's bridge script, and the few pages shown before signing in.

include!(concat!(env!("OUT_DIR"), "/ui_assets.rs"));

pub const BRIDGE_JS: &str = include_str!("../static/bridge.js");
pub const PAIR_CSS: &str = include_str!(concat!(env!("OUT_DIR"), "/pair.css"));
pub const APP_ICON: &[u8] = include_bytes!("../static/ragon-app-icon.png");
pub const PAIR_JS: &str = include_str!("../static/pair.js");
pub const DEVICES_JS: &str = include_str!("../static/devices.js");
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

/// The sign-in, device-approval and application-consent page with task-specific title and heading.
pub fn login_html(title: &str, heading: &str, app_session: bool, verified_client: Option<(&str, &str)>) -> String {
    let mut attrs = String::from("<html lang=\"en\"");
    if app_session {
        attrs.push_str(" data-app-session=\"1\"");
    }
    if let Some((app, host)) = verified_client {
        attrs.push_str(&format!(" data-authorize-app=\"{}\"", escape(app)));
        if !host.is_empty() {
            attrs.push_str(&format!(" data-authorize-host=\"{}\"", escape(host)));
        }
    }
    attrs.push('>');
    LOGIN_HTML
        .replacen("<html lang=\"en\">", &attrs, 1)
        .replacen("<title>Sign in - Ragon</title>", &format!("<title>{} - Ragon</title>", escape(title)), 1)
        .replacen("<h1 id=\"page-title\">Sign in</h1>", &format!("<h1 id=\"page-title\">{}</h1>", escape(heading)), 1)
}

/// The pairing page, with a message above the form when there is one.
pub fn pair_html(message: Option<&str>) -> String {
    pair_html_with(message, None)
}

/// The pairing page with the code field filled in, as the Devices page's QR code links to it.
pub fn pair_html_with(message: Option<&str>, code: Option<&str>) -> String {
    let (heading, message_html) = match message {
        Some(text) => {
            let title = if text.starts_with("That pairing code has expired") {
                "Pairing code expired"
            } else {
                "Pairing code not accepted"
            };
            (
                Some(title),
                format!("<p id=\"message\" class=\"error\" role=\"status\">{}</p>", escape(text)),
            )
        }
        None => (None, "<p id=\"message\" class=\"error\" role=\"status\" hidden></p>".to_string()),
    };
    let mut page = PAIR_HTML
        .replace("<!--MESSAGE-->", &message_html)
        .replace("<!--CODE-->", &escape(code.unwrap_or_default()));
    if let Some(title) = heading {
        page = page
            .replacen("<title>Pair this device - Ragon</title>", &format!("<title>{title} - Ragon</title>"), 1)
            .replacen("<title>Pair device</title>", &format!("<title>{title} - Ragon</title>"), 1)
            .replacen("<h1>Pair this device</h1>", &format!("<h1>{title}</h1>"), 1)
            .replacen("<h1>Pair this device with Ragon</h1>", &format!("<h1>{title}</h1>"), 1);
    }
    page
}

pub(crate) fn refusal_page(title: &str, message: &str, links: &[(&str, &str)]) -> String {
    let mut body = format!("<h1>{}</h1>\n<p class=\"error\">{}</p>", escape(title), escape(message.trim_end()));
    if !links.is_empty() {
        let items: Vec<String> = links
            .iter()
            .map(|(href, label)| format!("<a href=\"{}\">{}</a>", escape(href), escape(label)))
            .collect();
        body.push_str(&format!("\n<p>{}</p>", items.join(" · ")));
    }
    crate::devices::page(title, &body)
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
    fn the_pair_page_escapes_its_message() {
        assert!(pair_html(Some("<b>")).contains("&lt;b&gt;"));
        assert!(!pair_html(None).contains("<!--MESSAGE-->"));
        assert!(!pair_html(None).contains("<!--CODE-->"));
        assert!(pair_html_with(None, Some("01234567")).contains("value=\"01234567\""));
        assert!(pair_html(None).contains("<script src=\"/pair.js\"></script>"));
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
