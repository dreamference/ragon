//! General providers. Request limits and refusal backoff belong to the search core.
use crate::{Engine, EngineCtx, EngineError};
use reqwest::RequestBuilder;
use serde::de::DeserializeOwned;

mod definitions;
mod google;
mod keyed;
mod open;

#[cfg(test)]
mod refusal_replay;

pub fn engines() -> Vec<Box<dyn Engine>> {
    let mut engines = open::engines();
    engines.extend(keyed::engines());
    engines.push(Box::new(google::Google));
    engines.push(Box::new(definitions::Definitions));
    engines
}

// The API endpoints normally return JSON. A challenge can be HTML with status 200 or 202.
async fn response(ctx: &EngineCtx, request: RequestBuilder) -> Result<Vec<u8>, EngineError> {
    let bytes = ctx.send(request).await?;
    check_challenge(&bytes)?;
    Ok(bytes)
}

fn check_challenge(bytes: &[u8]) -> Result<(), EngineError> {
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<') {
        let html = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        if [
            "id=\"challenge-form\"",
            "<title>access denied",
            "cf-chl-",
            "g-recaptcha",
            "h-captcha",
            "<title>captcha",
        ]
        .iter()
        .any(|marker| html.contains(marker))
        {
            return Err(EngineError::Refused { retry_after: None });
        }
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, EngineError> {
    serde_json::from_slice(body)
        .map_err(|_| EngineError::Parse("invalid general search response".into()))
}

fn language(value: &str) -> &str {
    let code = value.split(['-', '_']).next().unwrap_or("");
    if (2..=3).contains(&code.len())
        && code != "all"
        && code.bytes().all(|c| c.is_ascii_lowercase())
    {
        code
    } else {
        "en"
    }
}

fn web_url(value: &str) -> Option<reqwest::Url> {
    let url = reqwest::Url::parse(value).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn challenge_body_suspends_engine() {
        let body = include_bytes!("../../../tests/fixtures/duckduckgo-web/challenge.html");
        assert_eq!(
            check_challenge(body),
            Err(EngineError::Refused { retry_after: None })
        );
        assert_eq!(
            check_challenge(br#"{"title":"What is a CAPTCHA?"}"#),
            Ok(())
        );
    }

    #[test]
    fn every_challenge_marker_is_caught_in_any_case_after_leading_white_space() {
        for marker in [
            r#"<form id="challenge-form">"#,
            "<title>Access Denied</title>",
            r#"<div class="cf-chl-widget">"#,
            r#"<div class="G-Recaptcha">"#,
            r#"<div class="h-captcha">"#,
            "<title>CAPTCHA required</title>",
        ] {
            let body = format!("  \r\n<html>{marker}</html>");
            assert_eq!(
                check_challenge(body.as_bytes()),
                Err(EngineError::Refused { retry_after: None }),
                "{marker}"
            );
        }
    }

    #[test]
    fn an_ordinary_page_or_a_marker_outside_html_is_not_a_challenge() {
        assert_eq!(
            check_challenge(b"<html><title>Results</title></html>"),
            Ok(())
        );
        assert_eq!(check_challenge(b""), Ok(()));
        assert_eq!(check_challenge(b"   "), Ok(()));
        assert_eq!(
            check_challenge(br#"{"note":"<title>captcha"}"#),
            Ok(()),
            "a JSON body is never scanned"
        );
        assert_eq!(check_challenge(b"plain text g-recaptcha"), Ok(()));
    }

    #[test]
    fn a_body_that_is_not_utf8_is_still_scanned_without_panicking() {
        let mut body = b"<html>".to_vec();
        body.extend_from_slice(&[0xff, 0xfe]);
        body.extend_from_slice(b"<div class=\"h-captcha\">");
        assert_eq!(
            check_challenge(&body),
            Err(EngineError::Refused { retry_after: None })
        );
    }

    #[test]
    fn the_provider_language_is_the_primary_subtag_in_lower_case_else_english() {
        assert_eq!(language("de"), "de");
        assert_eq!(language("zh-CN"), "zh");
        assert_eq!(language("pt_BR"), "pt");
        assert_eq!(language("fil"), "fil");
        for fallback in ["", "all", "auto", "d", "deutsch", "EN", "en1", "-us"] {
            assert_eq!(language(fallback), "en", "{fallback:?}");
        }
    }

    #[test]
    fn only_http_and_https_urls_with_a_host_and_no_credentials_are_web_urls() {
        assert!(web_url("https://example.org/a?b=c#d").is_some());
        assert!(web_url("http://127.0.0.1:8080/").is_some());
        for bad in [
            "",
            "example.org",
            "ftp://example.org/",
            "javascript:alert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "https://u@example.org/",
            "https://u:p@example.org/",
        ] {
            assert!(web_url(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_decode_failure_never_echoes_the_body() {
        let error = decode::<Vec<u32>>(b"secret-api-key").unwrap_err();
        assert_eq!(
            error,
            EngineError::Parse("invalid general search response".into())
        );
    }
}
