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
}
