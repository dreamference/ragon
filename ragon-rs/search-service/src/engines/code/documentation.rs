use super::*;
use scraper::{Html, Selector};

enum Reference {
    Mdn,
    Learn,
    SourceHut,
}
pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        boxed(Reference::Mdn),
        boxed(Reference::Learn),
        boxed(Reference::SourceHut),
    ]
}
impl Provider for Reference {
    fn id(&self) -> &'static str {
        match self {
            Self::Mdn => "mdn",
            Self::Learn => "microsoft learn",
            Self::SourceHut => "sourcehut",
        }
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let term = q.q.as_str();
        let locale = if matches!(q.language.as_str(), "" | "auto" | "all") {
            "en-US"
        } else {
            q.language.as_str()
        };
        let page = page(q);
        Ok(Some(match self {
            Self::Mdn => ctx
                .get("https://developer.mozilla.org/api/v1/search")
                .query(&[("q", term), ("locale", locale), ("page", &page.to_string())]),
            Self::Learn => ctx.get("https://learn.microsoft.com/api/search").query(&[
                ("search", term),
                ("locale", locale),
                ("$top", "10"),
                ("$skip", &((u64::from(page) - 1) * 10).to_string()),
            ]),
            Self::SourceHut => ctx
                .get("https://sr.ht/projects")
                .query(&[("search", term), ("page", &page.to_string())]),
        }))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        if matches!(self, Self::SourceHut) {
            let doc = Html::parse_document(body);
            // The adjacent event list belongs to the search form. Featured
            // projects in the sidebar have their own unrelated event list.
            let results = Selector::parse("form + .event-list").unwrap();
            let entries = Selector::parse(".event").unwrap();
            let links = Selector::parse("h4 a:nth-of-type(2)").unwrap();
            let paragraphs = Selector::parse("p").unwrap();
            let list = doc
                .select(&results)
                .next()
                .ok_or_else(|| EngineError::Parse("missing SourceHut project list".into()))?;
            return Ok(list
                .select(&entries)
                .filter_map(|entry| {
                    let el = entry.select(&links).next()?;
                    let path = el.attr("href")?;
                    if !path.starts_with("/~") {
                        return None;
                    }
                    let content = entry
                        .select(&paragraphs)
                        .next()
                        .map(|p| p.text().collect::<String>())
                        .unwrap_or_default();
                    Hit::new(
                        &format!("https://sr.ht{path}"),
                        "sr.ht",
                        &el.text().collect::<String>(),
                        &content,
                    )
                })
                .take(10)
                .collect());
        }
        let data = json(body)?;
        Ok(match self {
            Self::Mdn => rows(&data, "documents")?
                .iter()
                .filter_map(|row| {
                    let path = field(row, "mdn_url");
                    if !path.starts_with('/') {
                        return None;
                    }
                    Hit::new(
                        &format!("https://developer.mozilla.org{path}"),
                        "developer.mozilla.org",
                        field(row, "title"),
                        field(row, "summary"),
                    )
                })
                .collect(),
            Self::Learn => rows(&data, "results")?
                .iter()
                .filter_map(|row| {
                    Hit::new(
                        field(row, "url"),
                        "learn.microsoft.com",
                        field(row, "title"),
                        field(row, "description"),
                    )
                })
                .collect(),
            Self::SourceHut => unreachable!(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn documents_and_project_listings() {
        for (engine, body, title, path) in [
            (
                Reference::Mdn,
                fixture!("mdn/response.json"),
                "Uint8Array",
                "/en-US/docs/",
            ),
            (
                Reference::Learn,
                fixture!("microsoft-learn/response.json"),
                "C#",
                "/en-us/dotnet/",
            ),
            (
                Reference::SourceHut,
                fixture!("sourcehut/response.html"),
                "scooters-build",
                "/~example-group/scooters-build/",
            ),
        ] {
            let hits = engine.parse(body).unwrap();
            assert_eq!(hits.len(), 1);
            assert!(hits[0].url.contains(path));
            assert!(hits[0].title.contains(title));
            assert!(!hits[0].content.is_empty());
        }
    }

    fn built(engine: &Reference, q: &Query) -> Option<reqwest::Url> {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        engine
            .request(q, &ctx)
            .unwrap()
            .map(|r| r.build().unwrap().url().clone())
    }
    fn pairs(url: &reqwest::Url) -> Vec<(String, String)> {
        url.query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }
    #[test]
    fn requests_map_language_and_page_onto_each_provider() {
        let mut q = test_query("uint8", 0);
        q.language = "auto".into();
        let mdn = pairs(&built(&Reference::Mdn, &q).unwrap());
        assert!(mdn.contains(&("locale".into(), "en-US".into())));
        assert!(mdn.contains(&("page".into(), "1".into())));
        q.language = "de".into();
        q.pageno = 3;
        let mdn = pairs(&built(&Reference::Mdn, &q).unwrap());
        assert!(mdn.contains(&("locale".into(), "de".into())));
        assert!(mdn.contains(&("page".into(), "3".into())));
        let learn = pairs(&built(&Reference::Learn, &q).unwrap());
        assert!(learn.contains(&("$skip".into(), "20".into())));
        assert!(learn.contains(&("$top".into(), "10".into())));
        let first = pairs(&built(&Reference::Learn, &test_query("x", 0)).unwrap());
        assert!(first.contains(&("$skip".into(), "0".into())));
        let hut = built(&Reference::SourceHut, &q).unwrap();
        assert_eq!(hut.host_str(), Some("sr.ht"));
        assert!(pairs(&hut).contains(&("page".into(), "3".into())));
    }
    #[test]
    fn unsafe_or_missing_result_shapes_are_dropped_or_reported() {
        // An MDN row whose path is not site-relative must not become a link.
        let mdn = r#"{"documents":[{"mdn_url":"https://evil.example/x","title":"t","summary":"s"},{"mdn_url":"/en-US/docs/A","title":"A","summary":"s"}]}"#;
        let hits = Reference::Mdn.parse(mdn).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://developer.mozilla.org/en-US/docs/A");
        assert!(matches!(
            Reference::Mdn.parse(r#"{"other":[]}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Reference::Learn.parse("not json"),
            Err(EngineError::Parse(_))
        ));
        // A page without the search form's event list is a parse error.
        assert!(matches!(
            Reference::SourceHut.parse("<html><body><p>nothing</p></body></html>"),
            Err(EngineError::Parse(_))
        ));
        // Entries linking outside a user's namespace are skipped.
        let html = r#"<form></form><div class="event-list"><div class="event"><h4><a href="/x">u</a><a href="/other/p">bad</a></h4><p>d</p></div><div class="event"><h4><a href="/~u">u</a><a href="/~u/p">good</a></h4><p>d2</p></div></div>"#;
        let hits = Reference::SourceHut.parse(html).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://sr.ht/~u/p");
    }
}
