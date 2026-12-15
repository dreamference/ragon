//! General providers. Request limits and refusal backoff belong to the search core.
use crate::{Engine, EngineCtx, EngineError};
use reqwest::RequestBuilder;
use serde::de::DeserializeOwned;

mod open;

pub fn engines() -> Vec<Box<dyn Engine>> {
    open::engines()
}

// The API endpoints normally return JSON. A challenge can be HTML with status 200 or 202.
async fn response(ctx: &EngineCtx, request: RequestBuilder) -> Result<Vec<u8>, EngineError> {
    let bytes = ctx.send(request).await?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<') {
        let html = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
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
    Ok(bytes)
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
