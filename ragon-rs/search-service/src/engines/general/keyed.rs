//! Brave Web Search and Yep Search API. Both authenticate using request headers.
use super::{decode, language, response, web_url};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::RequestBuilder;
use serde::Deserialize;

#[derive(Clone, Copy)]
enum Provider {
    Brave,
    Yep,
}

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![Box::new(Provider::Brave), Box::new(Provider::Yep)]
}

#[async_trait]
impl Engine for Provider {
    fn id(&self) -> &'static str {
        match self {
            Self::Brave => "brave",
            Self::Yep => "yep",
        }
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::General]
    }
    fn needs_key(&self) -> bool {
        true
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(request) = self.request(q, ctx)? else {
            return Ok(Vec::new());
        };
        self.parse(&response(ctx, request).await?)
    }
}

impl Provider {
    fn request(self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let page = q.pageno.max(1);
        let key = ctx
            .key(self.id())
            .ok_or(EngineError::Refused { retry_after: None })?;
        let mut req = match self {
            Self::Yep if page > 1 => return Ok(None),
            Self::Yep => ctx
                .get("https://platform.yep.com/api/v1/search")
                .bearer_auth(key)
                .query(&[("query", q.q.as_str()), ("limit", "10")]),
            Self::Brave if page > 10 => return Ok(None),
            Self::Brave => {
                let mut req = ctx
                    .get("https://api.search.brave.com/res/v1/web/search")
                    .header("X-Subscription-Token", key)
                    .query(&[
                        ("q", q.q.as_str()),
                        ("count", "10"),
                        ("text_decorations", "false"),
                        ("result_filter", "web"),
                    ])
                    .query(&[("offset", page - 1)]);
                let freshness = match q.time_range.as_deref() {
                    Some("day") => Some("pd"),
                    Some("week") => Some("pw"),
                    Some("month") => Some("pm"),
                    Some("year") => Some("py"),
                    _ => None,
                };
                if let Some(value) = freshness {
                    req = req.query(&[("freshness", value)])
                }
                req
            }
        };
        if !matches!(q.language.as_str(), "" | "all" | "auto") {
            let code = language(&q.language);
            if code.len() == 2 {
                let param = match self {
                    Self::Brave => "search_lang",
                    Self::Yep => "lang",
                };
                req = req.query(&[(param, code)]);
            }
        }
        Ok(Some(req))
    }

    fn parse(self, body: &[u8]) -> Result<Vec<RawResult>, EngineError> {
        let fields = match self {
            Self::Brave => {
                let data = decode::<BraveResponse>(body)?;
                match data.web {
                    Some(web) => web.results,
                    None if data.kind.as_deref() == Some("search") => Vec::new(),
                    None => return Err(EngineError::Parse("missing web results".into())),
                }
            }
            Self::Yep => decode::<YepResponse>(body)?
                .results
                .into_iter()
                .map(|r| r.fields)
                .collect(),
        };
        Ok(fields
            .into_iter()
            .filter_map(|row| {
                let url = web_url(row.url.as_deref()?)?;
                let title = row.title.filter(|s| !s.trim().is_empty())?;
                Some(RawResult::new(
                    url.as_str(),
                    title,
                    row.description.unwrap_or_default(),
                    self.id(),
                    Category::General,
                ))
            })
            .collect())
    }
}

#[derive(Deserialize)]
struct Fields {
    url: Option<String>,
    title: Option<String>,
    description: Option<String>,
}
#[derive(Deserialize)]
struct BraveResponse {
    #[serde(rename = "type")]
    kind: Option<String>,
    web: Option<Web>,
}
#[derive(Deserialize)]
struct Web {
    results: Vec<Fields>,
}
#[derive(Deserialize)]
struct YepResponse {
    results: Vec<YepHit>,
}
#[derive(Deserialize)]
struct YepHit {
    fields: Fields,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn brave_api() {
        let engine = Provider::Brave;
        let rows=engine.parse(br#"{"web":{"results":[{"title":"Frameworks","url":"https://example.org/frameworks","description":"Example snippet"}]}}"#).unwrap();
        assert_eq!(
            rows,
            vec![RawResult::new(
                "https://example.org/frameworks",
                "Frameworks",
                "Example snippet",
                "brave",
                Category::General
            )]
        );
        assert!(
            engine
                .parse(include_bytes!(
                    "../../../tests/fixtures/brave/missing-key.json"
                ))
                .is_err()
        );
        let (ctx, mut q) = input();
        q.pageno = 2;
        let request = engine.request(&q, &ctx).unwrap().unwrap().build().unwrap();
        assert!(request.headers().contains_key("X-Subscription-Token"));
        let pairs = request.url().query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(pairs["offset"], "1");
        assert_eq!(pairs["freshness"], "pw");
        assert_eq!(pairs["search_lang"], "de");
        assert_eq!(pairs["q"], q.q);
        assert!(engine.needs_key());
    }

    #[test]
    fn yep_api() {
        let engine = Provider::Yep;
        let rows=engine.parse(br#"{"results":[{"rank":1,"fields":{"url":"https://example.org/rock","title":"Basalt","description":"A rock"}},{"rank":2,"fields":{"url":null,"title":null}}]}"#).unwrap();
        assert_eq!(
            rows,
            vec![RawResult::new(
                "https://example.org/rock",
                "Basalt",
                "A rock",
                "yep",
                Category::General
            )]
        );
        assert!(
            engine
                .parse(include_bytes!(
                    "../../../tests/fixtures/yep/missing-key.json"
                ))
                .is_err()
        );
        let (ctx, mut q) = input();
        let request = engine.request(&q, &ctx).unwrap().unwrap().build().unwrap();
        assert!(request.headers().contains_key("Authorization"));
        assert_eq!(request.url().host_str(), Some("platform.yep.com"));
        assert!(
            request
                .url()
                .query_pairs()
                .any(|(k, v)| k == "query" && v == q.q)
        );
        q.pageno = 2;
        assert!(engine.request(&q, &ctx).unwrap().is_none());
        let empty = EngineCtx::new(BTreeMap::new()).unwrap();
        assert!(matches!(
            engine.request(&q, &empty),
            Err(EngineError::Refused { .. })
        ));
        assert!(engine.needs_key());
    }

    fn input() -> (EngineCtx, Query) {
        let keys = BTreeMap::from([
            ("brave".into(), "test".into()),
            ("yep".into(), "test".into()),
        ]);
        (
            EngineCtx::new(keys).unwrap(),
            Query {
                q: "basalt & #1".into(),
                language: "de-DE".into(),
                time_range: Some("week".into()),
                pageno: 1,
                categories: vec![Category::General],
            },
        )
    }
}
