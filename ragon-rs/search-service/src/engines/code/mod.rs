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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn challenges_are_refused_by_title_or_widget() {
        let refused = |body: &str| {
            matches!(
                reject_challenge(body),
                Err(EngineError::Refused { retry_after: None })
            )
        };
        for title in [
            "Just a moment...",
            "  Client Challenge ",
            "Access Denied",
            "Captcha | Provider",
            "Robot Check",
        ] {
            let page = format!("<html><head><title>{title}</title></head><body>x</body></html>");
            assert!(refused(&page), "{title}");
            assert!(refused(&format!("\u{feff}\r\n  {page}")), "{title} after a BOM");
        }
        for widget in [
            "<div class=\"g-recaptcha\"></div>",
            "<div class='h-captcha'></div>",
            "<form id=\"challenge-form\"></form>",
            "<div class=\"cf-turnstile\"></div>",
            "<iframe src=\"https://x.example/captcha/frame\"></iframe>",
        ] {
            assert!(refused(&format!("<html><body>{widget}</body></html>")), "{widget}");
        }
    }

    #[test]
    fn ordinary_documents_and_non_markup_bodies_pass() {
        assert!(reject_challenge("").is_ok());
        assert!(reject_challenge("{\"items\": []}").is_ok());
        assert!(reject_challenge("[]").is_ok());
        // A JSON body that mentions a marker is not markup.
        assert!(reject_challenge("{\"title\":\"Access Denied\"}").is_ok());
        // Only a whole title (or marker followed by `...` or ` |`) counts.
        for title in ["Access denied handling in Rust", "A captcha-free web", "Repo"] {
            let page = format!("<html><head><title>{title}</title></head><body><p>ok</p></body></html>");
            assert!(reject_challenge(&page).is_ok(), "{title}");
        }
        assert!(reject_challenge("<html><body><p>no title</p></body></html>").is_ok());
    }

    #[test]
    fn a_hit_must_be_a_plain_https_link_on_the_provider_host() {
        let ok = |url: &str| Hit::new(url, "example.org", "Title", "text");
        let hit = ok("https://example.org/a/b?q=1").unwrap();
        assert_eq!(hit.url, "https://example.org/a/b?q=1");
        for bad in [
            "http://example.org/a",
            "https://example.com/a",
            "https://sub.example.org/a",
            "https://example.org:8443/a",
            "https://user@example.org/a",
            "https://user:pw@example.org/a",
            "https://example.org.evil.test/a",
            "https://evil.test/@example.org",
            "javascript:alert(1)",
            "not a url",
            "",
        ] {
            assert!(ok(bad).is_none(), "{bad}");
        }
        assert!(Hit::new("https://example.org/", "example.org", "  \t", "x").is_none());
    }

    #[test]
    fn hit_text_is_trimmed_and_content_is_capped_by_characters() {
        let long = format!("  {}  ", "é".repeat(600));
        let hit = Hit::new("https://example.org/", "example.org", "  Title \n", &long).unwrap();
        assert_eq!(hit.title, "Title");
        assert_eq!(hit.content.chars().count(), 500);
        assert!(hit.content.chars().all(|c| c == 'é'));
        let short = Hit::new("https://example.org/", "example.org", "T", "  hi  ").unwrap();
        assert_eq!(short.content, "hi");
    }

    #[test]
    fn identifiers_become_safe_path_segments() {
        for good in ["a", "a/b", "org/repo.name", "pkg-1_2", "a.b/c.d", "..a", "a.."] {
            assert!(safe_id(good), "{good}");
        }
        for bad in [
            "", "/", "/a", "a/", "a//b", ".", "..", "a/..", "../a", "a/./b", "a b", "a%2fb",
            "a?x", "a#x", "a\\b", "a:b", "é", "a\nb",
        ] {
            assert!(!safe_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn json_helpers_report_shape_errors_without_echoing_the_body() {
        let value = json("{\"items\":[1,2],\"name\":\"x\",\"n\":3}").unwrap();
        assert_eq!(rows(&value, "items").unwrap().len(), 2);
        assert!(matches!(rows(&value, "name"), Err(EngineError::Parse(_))));
        assert!(matches!(rows(&value, "absent"), Err(EngineError::Parse(_))));
        assert_eq!(field(&value, "name"), "x");
        assert_eq!(field(&value, "n"), "");
        assert_eq!(field(&value, "absent"), "");
        assert_eq!(list(&json!([1])).unwrap().len(), 1);
        assert!(list(&json!({"a": 1})).is_err());
        match json("secret-token not json") {
            Err(EngineError::Parse(message)) => assert!(!message.contains("secret")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn pages_start_at_one() {
        assert_eq!(page(&test_query("x", 0)), 1);
        assert_eq!(page(&test_query("x", 1)), 1);
        assert_eq!(page(&test_query("x", 7)), 7);
    }
}
