//! The Devices page (specs/DREAMFERENCE_RAGON_ASK.md §4.3, "Settings → Devices"): paired
//! devices with a Revoke button, and a pairing code with a QR code a phone scans to open the
//! pairing page on this server, prefilled.
//!
//! Only this machine's own session may use it: a session comes from `ragon web open`, whose link is
//! for loopback, so a paired device cannot mint more devices or revoke others. What the QR code
//! carries is the pairing link (qr.rs): the server's address and a code that works once, for ten
//! minutes. Served by the server itself; owner forms submit through external `/devices.js`
//! (same-origin fetch under `Referrer-Policy: no-referrer` and the shared CSP), with a CLI
//! `<noscript>` fallback.

use crate::access_i18n::text;
use crate::access_i18n::text_with;
use crate::auth::Device;
use crate::qr;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub(crate) fn page(title: &str, body: &str) -> String {
    page_in("en", title, body)
}

/// The page frame in a language: `lang` and `dir` of `<html>`; `title` and `body` are already in it.
pub(crate) fn page_in(language: &str, title: &str, body: &str) -> String {
    page_with_script_in(language, title, body, None)
}

pub(crate) fn page_with_script_in(language: &str, title: &str, body: &str, script: Option<&str>) -> String {
    let script_tag = match script {
        Some(src) => {
            let block = if language == "en" { String::new() } else { crate::access_i18n::json_block(language) };
            format!("{block}<script src=\"{}\"></script>\n", escape(src))
        }
        None => String::new(),
    };
    let html_open = if language == "en" {
        "<html lang=\"en\">".to_string()
    } else {
        format!(
            "<html lang=\"{}\" dir=\"{}\">",
            crate::access_i18n::lang_attr(language),
            crate::access_i18n::dir_attr(language)
        )
    };
    format!(
        "<!doctype html>\n{html_open}\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>{}</title>\n<link rel=\"stylesheet\" href=\"/pair.css\">\n<link rel=\"icon\" href=\"/ragon-app-icon.png\" type=\"image/png\">\n</head>\n<body>\n<main class=\"node-page\">\n{body}\n</main>\n{script_tag}</body>\n</html>\n",
        escape(title)
    )
}

/// How long ago a time was, for people.
pub fn ago(seconds: u64, now: u64) -> String {
    ago_in("en", seconds, now)
}

/// [`ago`] in a language.
pub fn ago_in(language: &str, seconds: u64, now: u64) -> String {
    let elapsed = now.saturating_sub(seconds);
    let count = |key: &str, n: u64| text_with(key, language, &[("n", &n.to_string())]);
    match elapsed {
        0..=59 => text("access.devices.justNow", language),
        60..=3599 => count("access.devices.minAgo", elapsed / 60),
        3600..=86_399 => count("access.devices.hAgo", elapsed / 3600),
        _ => count("access.devices.daysAgo", elapsed / 86_400),
    }
}

/// A pairing code just issued, and where devices reach this server.
pub struct Pairing<'a> {
    pub code: &'a str,
    pub port: u16,
    pub lan_names: &'a [String],
}

fn pairing_section(pairing: &Pairing, language: &str) -> String {
    let code = pairing.code;
    let spaced = format!("{} {}", &code[..code.len().min(4)], &code[code.len().min(4)..]);
    let names = qr::ordered(pairing.lan_names);
    let Some((first, others)) = names.split_first() else {
        return format!("<section><h2>{}</h2><p class=\"code\">{}</p></section>", text("access.devices.pairingCode", language), escape(&spaced));
    };
    let label = |name: &str| {
        if qr::is_tailscale(name) {
            text_with("access.devices.tailscaleName", language, &[("name", &escape(name))])
        } else {
            escape(name)
        }
    };
    let link = qr::pairing_link(first, pairing.port, code);
    let image = qr::svg(&link).unwrap_or_default();
    let mut html = format!(
        "<section><h2>{}</h2>\
<div class=\"qr\">{image}</div>\
<p class=\"code\">{}</p>\
<p>{}</p>\
<p>{}</p>",
        text("access.devices.scanHeading", language),
        escape(&spaced),
        text_with(
            "access.devices.openOnIt",
            language,
            &[("link", &format!("<span class=\"link\">{}</span>", escape(&link.replace(&format!("?code={code}"), ""))))]
        ),
        text_with("access.devices.codeFor", language, &[("name", &label(first))])
    );
    if !others.is_empty() {
        html.push_str(&format!("<details><summary>{}</summary>", text("access.devices.otherNetwork", language)));
        for name in others {
            let link = qr::pairing_link(name, pairing.port, code);
            html.push_str(&format!(
                "<p>{}</p><div class=\"qr\">{}</div>",
                label(name),
                qr::svg(&link).unwrap_or_default()
            ));
        }
        html.push_str("</details>");
    }
    html.push_str("</section>");
    html
}

/// The page for this machine's own session.
pub fn owner_page(devices: &[Device], lan_names: &[String], pairing: Option<&Pairing>, notice: Option<&str>, now: u64) -> String {
    owner_page_in("en", devices, lan_names, pairing, notice, now)
}

/// [`owner_page`] in a language.
pub fn owner_page_in(language: &str, devices: &[Device], lan_names: &[String], pairing: Option<&Pairing>, notice: Option<&str>, now: u64) -> String {
    owner_page_with_phone_in(language, devices, lan_names, pairing, notice, now, &Phone::Hidden)
}

/// What the "Phone on the overlay" section shows (REMOTE_ACCESS §4.2).
pub enum Phone<'a> {
    /// This node is not a remote-access peer: the section is not shown.
    Hidden,
    /// Remote access is set up: the steps and a button that mints a one-use setup key.
    Offer,
    /// A key was minted: the QR code and the values it carries.
    Bundle(&'a PhoneBundle),
    /// The key could not be minted; the reason, for the owner.
    Failed(&'a str),
}

/// What `ragon-admin remote code --bundle-file` wrote, the parts a phone needs.
pub struct PhoneBundle {
    pub management_url: String,
    pub setup_key: String,
    pub overlay_name: String,
    /// The node CA (PEM) when the control plane uses it; None when its certificate is public.
    pub ca: Option<String>,
}

impl PhoneBundle {
    /// Reads the bundle's JSON; None when a value the page needs is missing.
    pub fn parse(text: &str) -> Option<PhoneBundle> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        let field = |name: &str| value.get(name).and_then(|v| v.as_str()).map(str::to_string).filter(|v| !v.is_empty());
        Some(PhoneBundle {
            management_url: field("management_url")?,
            setup_key: field("setup_key")?,
            overlay_name: field("overlay_name")?,
            ca: field("ca"),
        })
    }

    /// The text the QR code carries: the management URL and the setup key, one per line.
    fn qr_text(&self) -> String {
        format!("{}\n{}", self.management_url, self.setup_key)
    }
}

fn phone_section(phone: &Phone, language: &str) -> String {
    let steps = |overlay: &str| {
        format!(
            "<ol>\n<li>{}</li>\n<li>{}</li>\n<li>{}</li>\n<li>{}</li>\n</ol>\n",
            text("access.devices.phoneStep1", language),
            text("access.devices.phoneStep2", language),
            text("access.devices.phoneStep3", language),
            text_with("access.devices.phoneStep4", language, &[("overlay", &escape(overlay))])
        )
    };
    let section = |inner: &str| format!("<section><h2>{}</h2>\n{inner}</section>\n", text("access.devices.phoneHeading", language));
    match phone {
        Phone::Hidden => String::new(),
        Phone::Offer => section(&format!(
            "<p>{}</p>\n{}\
<form method=\"post\" action=\"/devices/phone\"><button type=\"submit\">{}</button></form>",
            text("access.devices.phoneOffer", language),
            steps(&text("access.devices.overlayName", language)),
            text("access.devices.showPhoneQr", language)
        )),
        Phone::Failed(reason) => section(&format!("<p class=\"error\">{}</p>", escape(reason))),
        Phone::Bundle(bundle) => {
            let qr = qr::svg(&bundle.qr_text()).unwrap_or_default();
            let ca = match &bundle.ca {
                Some(ca) => format!(
                    "<details><summary>{}</summary><p>{}</p><pre>{}</pre></details>\n",
                    text("access.devices.caSummary", language),
                    text("access.devices.caInstall", language),
                    escape(ca)
                ),
                None => format!("<p>{}</p>\n", text("access.devices.noCa", language)),
            };
            section(&format!(
                "<div class=\"qr\">{qr}</div>\n<p class=\"link\">{}</p>\n{ca}{}",
                text_with(
                    "access.devices.bundle",
                    language,
                    &[("url", &escape(&bundle.management_url)), ("key", &escape(&bundle.setup_key))]
                ),
                steps(&bundle.overlay_name)
            ))
        }
    }
}

/// The page for this machine's own session, with the phone section.
pub fn owner_page_with_phone(
    devices: &[Device],
    lan_names: &[String],
    pairing: Option<&Pairing>,
    notice: Option<&str>,
    now: u64,
    phone: &Phone,
) -> String {
    owner_page_with_phone_in("en", devices, lan_names, pairing, notice, now, phone)
}

/// [`owner_page_with_phone`] in a language.
pub fn owner_page_with_phone_in(
    language: &str,
    devices: &[Device],
    lan_names: &[String],
    pairing: Option<&Pairing>,
    notice: Option<&str>,
    now: u64,
    phone: &Phone,
) -> String {
    let noscript = crate::access_i18n::translate_message(
        "JavaScript is required to submit forms on this page under Ragon's same-origin policy. From a terminal on this machine, use <code>ragon web pair</code>, <code>ragon web devices --scope &lt;device&gt; watch|control</code>, <code>ragon web revoke &lt;device&gt;</code>, or <code>ragon-admin remote code</code>.",
        language,
    );
    let mut body = format!(
        "<h1>{}</h1>\n<p><a href=\"/\">{}</a></p>\n<noscript><p class=\"muted\">{noscript}</p></noscript>\n",
        text("access.devices.title", language),
        text("access.devices.back", language)
    );
    match notice {
        Some(notice) => body.push_str(&format!(
            "<p id=\"devices-message\" class=\"error\" role=\"status\">{}</p>\n",
            escape(&crate::access_i18n::translate_message(notice, language))
        )),
        None => body.push_str("<p id=\"devices-message\" class=\"error\" role=\"status\" hidden></p>\n"),
    }
    if lan_names.is_empty() {
        body.push_str(&format!(
            "<section><h2>{}</h2><p>{}</p></section>\n",
            text("access.devices.pairHeading", language),
            text("access.devices.loopbackOnly", language)
        ));
    } else if let Some(pairing) = pairing {
        body.push_str(&pairing_section(pairing, language));
    } else {
        body.push_str(&format!(
            "<section><h2>{}</h2>\
<p>{}</p>\
<form method=\"post\" action=\"/devices/pair\"><button type=\"submit\">{}</button></form></section>\n",
            text("access.devices.pairHeading", language),
            text("access.devices.pairOffer", language),
            text("access.devices.showCode", language)
        ));
    }
    body.push_str(&phone_section(phone, language));
    body.push_str(&format!("<section><h2>{}</h2>\n", text("access.devices.pairedHeading", language)));
    if devices.is_empty() {
        body.push_str(&format!("<p>{}</p>", text("access.devices.none", language)));
    } else {
        body.push_str("<ul>");
        for device in devices {
            // Every pairing may control other devices' threads (SYNC §5.1); one can be narrowed to
            // watching, and widened again.
            let (kind, scope, other, label) = match device.scope {
                crate::auth::Scope::Control => (device.kind, "access.devices.canControl", "watch", "access.devices.watchOnly"),
                crate::auth::Scope::Watch => (device.kind, "access.devices.watchesOnly", "control", "access.devices.allowControl"),
            };
            let kind = if kind == crate::auth::DeviceKind::Sync { text("access.devices.syncAgent", language) } else { String::new() };
            let line = text_with(
                "access.devices.deviceLine",
                language,
                &[
                    ("kind", &escape(&kind)),
                    ("scope", &escape(&text(scope, language))),
                    ("paired", &escape(&ago_in(language, device.created, now))),
                    ("used", &escape(&ago_in(language, device.last_used, now))),
                ],
            );
            let label = text(label, language);
            body.push_str(&format!(
                "<li><span>{}<small>{line}</small></span>\
<form method=\"post\" action=\"/devices/scope\"><input type=\"hidden\" name=\"device\" value=\"{}\"><input type=\"hidden\" name=\"scope\" value=\"{other}\"><button type=\"submit\">{label}</button></form>\
<form method=\"post\" action=\"/devices/revoke\"><input type=\"hidden\" name=\"device\" value=\"{}\"><button class=\"danger-button\" type=\"submit\">{}</button></form></li>",
                escape(&device.name),
                escape(&device.id),
                escape(&device.id),
                text("access.devices.revoke", language)
            ));
        }
        body.push_str("</ul>");
    }
    body.push_str("</section>");
    page_with_script_in(language, &text("access.devices.title", language), &body, Some("/devices.js"))
}

/// What a paired device sees instead: pairing is done from the Ragon machine itself.
pub fn device_page() -> String {
    device_page_in("en")
}

/// [`device_page`] in a language.
pub fn device_page_in(language: &str) -> String {
    let title = text("access.devices.title", language);
    page_in(
        language,
        &title,
        &format!(
            "<h1>{title}</h1>\n<p class=\"error\">{}</p>\n<p><a href=\"/\">{}</a> · <a href=\"/pair\">{}</a></p>",
            text("access.devices.pairElsewhere", language),
            text("access.devices.back", language),
            crate::access_i18n::translate_message("Pair this device", language)
        ),
    )
}

/// Whether a code is the pairing kind, the only kind the pairing page may show back.
pub fn is_pairing_code(code: &str) -> bool {
    code.len() == 8 && code.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str) -> Device {
        Device {
            id: "ab12cd34".to_string(),
            name: name.to_string(),
            token_sha256: "secret-hash".to_string(),
            created: 0,
            last_used: 0,
            kind: crate::auth::DeviceKind::Browser,
            scope: crate::auth::Scope::Control,
        }
    }

    #[test]
    fn the_page_escapes_names_and_never_shows_a_token_hash() {
        let page = owner_page(&[device("<script>")], &["192.168.50.105".to_string()], None, None, 100);
        assert!(page.contains("&lt;script&gt;") && !page.contains("<script>"));
        assert!(!page.contains("secret-hash"));
        assert!(page.contains("action=\"/devices/pair\"") && page.contains("action=\"/devices/revoke\""));
        assert!(page.contains("<script src=\"/devices.js\"></script>") && page.contains("<noscript>"));
        assert!(!device_page().contains("<script") && !super::page("Status", "<p>ok</p>").contains("<script"));
    }

    #[test]
    fn a_loopback_server_offers_no_code() {
        let page = owner_page(&[], &[], None, None, 0);
        assert!(page.contains("loopback only") && !page.contains("/devices/pair"));
    }

    #[test]
    fn a_pairing_shows_the_lan_address_first_and_the_others_folded() {
        let names = vec!["172.17.0.1".to_string(), "100.101.102.103".to_string(), "192.168.50.105".to_string()];
        let pairing = Pairing { code: "01234567", port: 3100, lan_names: &names };
        let page = owner_page(&[], &names, Some(&pairing), None, 0);
        assert!(page.contains("0123 4567"));
        let first = page.find("<svg").unwrap();
        let folded = page.find("<details>").unwrap();
        assert!(first < folded);
        assert!(page.contains("This code is for 192.168.50.105."));
        assert!(page.contains("100.101.102.103 (Tailscale)"));
        assert_eq!(page.matches("<svg").count(), 3);
    }

    #[test]
    fn the_phone_section_needs_every_value_and_escapes_them() {
        assert!(PhoneBundle::parse("{\"management_url\":\"https://x\"}").is_none());
        let bundle = PhoneBundle::parse(
            "{\"management_url\":\"https://x\",\"setup_key\":\"<k>\",\"overlay_name\":\"ragon-a.b\"}",
        )
        .unwrap();
        assert!(bundle.ca.is_none());
        let html = phone_section(&Phone::Bundle(&bundle), "en");
        assert!(html.contains("<svg") && html.contains("&lt;k&gt;") && !html.contains("<k>"));
        assert!(html.contains("public") && html.contains("<code>ragon-a.b</code>"));
        assert!(phone_section(&Phone::Hidden, "en").is_empty());
    }

    #[test]
    fn only_eight_digits_count_as_a_pairing_code() {
        assert!(is_pairing_code("01234567"));
        for code in ["0123456", "012345678", "0123456a", "\"><b>", ""] {
            assert!(!is_pairing_code(code), "{code}");
        }
    }
}
