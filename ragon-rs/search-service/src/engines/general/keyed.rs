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
    fn supports_time_range(&self, _range: &str) -> bool {
        matches!(self, Self::Brave)
    }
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

    fn pairs(request: RequestBuilder) -> BTreeMap<String, String> {
        request
            .build()
            .unwrap()
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    #[test]
    fn both_providers_are_registered_by_name_and_need_a_key() {
        let all = engines();
        assert_eq!(
            all.iter().map(|e| e.id()).collect::<Vec<_>>(),
            ["brave", "yep"]
        );
        assert!(
            all.iter()
                .all(|e| e.needs_key() && e.categories() == [Category::General])
        );
    }

    #[test]
    fn brave_pages_are_zero_based_offsets_and_the_tenth_page_is_the_last() {
        let (ctx, mut q) = input();
        for (page, offset) in [(0, "0"), (1, "0"), (2, "1"), (10, "9")] {
            q.pageno = page;
            let p = pairs(Provider::Brave.request(&q, &ctx).unwrap().unwrap());
            assert_eq!(p["offset"], offset, "page {page}");
            assert_eq!(
                (
                    p["count"].as_str(),
                    p["result_filter"].as_str(),
                    p["text_decorations"].as_str()
                ),
                ("10", "web", "false")
            );
        }
        q.pageno = 11;
        assert!(Provider::Brave.request(&q, &ctx).unwrap().is_none());
    }

    #[test]
    fn brave_freshness_follows_the_time_range_and_the_key_is_only_in_the_header() {
        let (ctx, mut q) = input();
        for (word, code) in [
            ("day", "pd"),
            ("week", "pw"),
            ("month", "pm"),
            ("year", "py"),
        ] {
            q.time_range = Some(word.into());
            assert_eq!(
                pairs(Provider::Brave.request(&q, &ctx).unwrap().unwrap())["freshness"],
                code
            );
        }
        q.time_range = Some("hour".into());
        assert!(
            !pairs(Provider::Brave.request(&q, &ctx).unwrap().unwrap()).contains_key("freshness")
        );
        let built = Provider::Brave
            .request(&q, &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert!(!built.url().as_str().contains("test"), "no key in the URL");
        assert_eq!(built.url().host_str(), Some("api.search.brave.com"));
    }

    #[test]
    fn the_language_parameter_is_a_two_letter_code_or_absent() {
        let (ctx, mut q) = input();
        let lang = |q: &Query, provider: Provider, name: &str| {
            pairs(provider.request(q, &ctx).unwrap().unwrap())
                .get(name)
                .cloned()
        };
        for (given, expected) in [
            ("de-DE", Some("de")),
            ("fr", Some("fr")),
            ("pt_BR", Some("pt")),
            ("fil", None),
            ("deu-DE", None),
            ("all", None),
            ("auto", None),
            ("", None),
        ] {
            q.language = given.into();
            assert_eq!(
                lang(&q, Provider::Brave, "search_lang").as_deref(),
                expected,
                "brave {given:?}"
            );
            assert_eq!(
                lang(&q, Provider::Yep, "lang").as_deref(),
                expected,
                "yep {given:?}"
            );
        }
        q.language = "!!".into();
        assert_eq!(
            lang(&q, Provider::Yep, "lang").as_deref(),
            Some("en"),
            "an unusable code falls back to English"
        );
    }

    #[test]
    fn yep_sends_a_bearer_token_a_limit_and_ignores_the_time_range() {
        let (ctx, q) = input();
        let built = Provider::Yep
            .request(&q, &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(built.headers()["Authorization"], "Bearer test");
        let p = built
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            (p["limit"].as_str(), p["query"].as_str()),
            ("10", "basalt & #1")
        );
        assert!(!p.contains_key("freshness") && !p.contains_key("offset"));
    }

    #[test]
    fn a_missing_key_is_a_refusal_for_both_providers() {
        let (_, q) = input();
        let empty = EngineCtx::new(BTreeMap::new()).unwrap();
        for provider in [Provider::Brave, Provider::Yep] {
            assert!(matches!(
                provider.request(&q, &empty),
                Err(EngineError::Refused { retry_after: None })
            ));
        }
        let only_yep = EngineCtx::new(BTreeMap::from([("yep".into(), "k".into())])).unwrap();
        assert!(
            Provider::Brave.request(&q, &only_yep).is_err(),
            "each provider reads its own key"
        );
    }

    #[test]
    fn a_brave_reply_without_web_results_is_empty_only_when_it_says_it_is_a_search() {
        assert!(
            Provider::Brave
                .parse(br#"{"type":"search"}"#)
                .unwrap()
                .is_empty()
        );
        assert!(
            Provider::Brave
                .parse(br#"{"type":"search","web":{"results":[]}}"#)
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            Provider::Brave.parse(br#"{}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Provider::Brave.parse(br#"{"type":"error"}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Provider::Brave.parse(b"<html>"),
            Err(EngineError::Parse(_))
        ));
    }

    #[test]
    fn rows_with_a_bad_link_a_blank_title_or_a_missing_field_are_dropped_and_the_order_kept() {
        let rows = |provider: Provider, fields: &str| {
            let body = match provider {
                Provider::Brave => format!(r#"{{"web":{{"results":[{fields}]}}}}"#),
                Provider::Yep => format!(
                    r#"{{"results":[{}]}}"#,
                    fields.replace("{", r#"{"fields":{"#).replace("}", "}}")
                ),
            };
            provider.parse(body.as_bytes()).unwrap()
        };
        let fields = r#"{"url":"javascript:x","title":"A"},{"url":"https://a.test/blank","title":" "},{"url":"https://a.test/notitle"},{"title":"No url"},{"url":"https://u:p@a.test/","title":"C"},{"url":"https://a.test/1","title":"One"},{"url":"https://a.test/2","title":"Two","description":"d"}"#;
        for provider in [Provider::Brave, Provider::Yep] {
            let rows = rows(provider, fields);
            assert_eq!(
                rows.iter()
                    .map(|r| (r.url.as_str(), r.content.as_str()))
                    .collect::<Vec<_>>(),
                [("https://a.test/1", ""), ("https://a.test/2", "d")]
            );
            assert!(rows.iter().all(|r| r.engine == provider.id()));
        }
    }

    #[test]
    fn a_yep_reply_whose_row_has_no_fields_object_is_a_parse_error() {
        assert!(matches!(
            Provider::Yep.parse(br#"{"results":[{"rank":1}]}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(
            Provider::Yep
                .parse(br#"{"results":[]}"#)
                .unwrap()
                .is_empty()
        );
    }
}
