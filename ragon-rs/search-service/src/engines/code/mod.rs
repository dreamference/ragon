//! Search public code hosts, package registries and developer documentation.
mod community;
mod documentation;
mod hosted;
mod packages;
mod questions;
mod registries;

use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult};
use reqwest::{RequestBuilder, Url};
use serde_json::Value;

pub fn engines() -> Vec<Box<dyn Engine>> {
    let mut engines = hosted::engines();
    engines.extend(registries::engines());
    engines.extend(documentation::engines());
    engines.extend(questions::engines());
    engines.extend(packages::engines());
    engines.extend(community::engines());
    engines
}

// Providers with a cursor-only API return just the first page. There is no
// request-local cursor in I4, and replaying the first page duplicates results.
trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn categories(&self) -> &'static [Category] {
        &[Category::It]
    }
    fn needs_key(&self) -> bool {
        false
    }
    fn request(
        &self,
        query: &Query,
        ctx: &EngineCtx,
    ) -> Result<Option<RequestBuilder>, EngineError>;
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError>;
    fn missing_is_empty(&self) -> bool {
        false
    }
}

struct CodeEngine<T>(T);

fn boxed<T: Provider + 'static>(provider: T) -> Box<dyn Engine> {
    Box::new(CodeEngine(provider))
}

#[async_trait::async_trait]
impl<T: Provider> Engine for CodeEngine<T> {
    fn id(&self) -> &'static str {
        self.0.id()
    }
    fn categories(&self) -> &'static [Category] {
        self.0.categories()
    }
    fn needs_key(&self) -> bool {
        self.0.needs_key()
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(request) = self.0.request(q, ctx)? else {
            return Ok(Vec::new());
        };
        let body = match ctx.text(request).await {
            Err(EngineError::Http(404)) if self.0.missing_is_empty() => return Ok(Vec::new()),
            result => result?,
        };
        reject_challenge(&body)?;
        let supported = self.categories();
        let category = q
            .categories
            .iter()
            .copied()
            .find(|c| supported.contains(c))
            .unwrap_or(supported[0]);
        Ok(self
            .0
            .parse(&body)?
            .into_iter()
            .map(|hit| RawResult::new(hit.url, hit.title, hit.content, self.0.id(), category))
            .collect())
    }
}

// A provider can return an interstitial with a successful HTTP status.
fn reject_challenge(body: &str) -> Result<(), EngineError> {
    if !body
        .trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n'])
        .starts_with('<')
    {
        return Ok(());
    }
    let document = scraper::Html::parse_document(body);
    let selector = scraper::Selector::parse("title").unwrap();
    let challenged = document.select(&selector).any(|title| {
        let text = title.text().collect::<String>().trim().to_ascii_lowercase();
        [
            "client challenge",
            "just a moment",
            "access denied",
            "captcha",
            "verify you are human",
            "security checkpoint",
            "robot check",
        ]
        .iter()
        .any(|marker| {
            text == *marker
                || text.starts_with(&format!("{marker}..."))
                || text.starts_with(&format!("{marker} |"))
        })
    });
    let widgets = scraper::Selector::parse(
        ".g-recaptcha, .h-captcha, #challenge-form, .cf-turnstile, iframe[src*='captcha']",
    )
    .unwrap();
    if challenged || document.select(&widgets).next().is_some() {
        return Err(EngineError::Refused { retry_after: None });
    }
    Ok(())
}

struct Hit {
    url: String,
    title: String,
    content: String,
}

impl Hit {
    fn new(url: &str, host: &str, title: &str, content: &str) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        if url.scheme() != "https"
            || url.host_str() != Some(host)
            || url.port().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
            || title.trim().is_empty()
        {
            return None;
        }
        Some(Self {
            url: url.into(),
            title: title.trim().to_owned(),
            content: content.trim().chars().take(500).collect(),
        })
    }
}

fn json(body: &str) -> Result<Value, EngineError> {
    serde_json::from_str(body).map_err(|_| EngineError::Parse("invalid JSON response".into()))
}

fn rows<'a>(value: &'a Value, field: &str) -> Result<&'a [Value], EngineError> {
    value[field]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| EngineError::Parse(format!("missing {field} array")))
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn page(q: &Query) -> u32 {
    q.pageno.max(1)
}

#[cfg(test)]
macro_rules! fixture {
    ($path:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/",
            $path
        ))
    };
}
#[cfg(test)]
use fixture;

#[cfg(test)]
fn test_query(term: &str, pageno: u32) -> Query {
    Query {
        q: term.into(),
        categories: vec![Category::It],
        language: "en-US".into(),
        time_range: None,
        pageno,
    }
}

fn list(value: &Value) -> Result<&[Value], EngineError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| EngineError::Parse("expected an array".into()))
}

// These identifiers become path segments in fixed-origin provider links.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}
