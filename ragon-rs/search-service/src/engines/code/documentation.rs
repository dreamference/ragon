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
    fn pairs(req: reqwest::RequestBuilder) -> (String, Vec<(String, String)>) {
        let req = req.build().unwrap();
        let q = req
            .url()
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        (req.url().path().to_owned(), q)
    }
    fn has(q: &[(String, String)], k: &str, v: &str) -> bool {
        q.iter().any(|(a, b)| a == k && b == v)
    }
    #[test]
    fn locale_falls_back_to_english_and_learn_skips_by_page() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        for lang in ["", "auto", "all"] {
            let mut q = test_query("array", 1);
            q.language = lang.into();
            let (_, p) = pairs(Reference::Mdn.request(&q, &ctx).unwrap().unwrap());
            assert!(has(&p, "locale", "en-US"), "{lang:?}");
        }
        let mut q = test_query("array", 3);
        q.language = "de".into();
        let (path, p) = pairs(Reference::Learn.request(&q, &ctx).unwrap().unwrap());
        assert_eq!(path, "/api/search");
        assert!(has(&p, "locale", "de"));
        assert!(has(&p, "$skip", "20"));
        assert!(has(&p, "$top", "10"));
        // Page 0 is clamped to page 1, so the skip never underflows.
        let (_, p) = pairs(Reference::Learn.request(&test_query("x", 0), &ctx).unwrap().unwrap());
        assert!(has(&p, "$skip", "0"));
        let (_, p) = pairs(Reference::SourceHut.request(&test_query("x", 0), &ctx).unwrap().unwrap());
        assert!(has(&p, "page", "1"));
    }
    #[test]
    fn mdn_rows_with_a_foreign_or_relative_path_are_dropped() {
        let body = r#"{"documents":[
            {"mdn_url":"https://evil.example/en-US/docs/A","title":"A","summary":"s"},
            {"mdn_url":"en-US/docs/B","title":"B","summary":"s"},
            {"mdn_url":"/en-US/docs/C","title":"  ","summary":"s"},
            {"mdn_url":"/en-US/docs/D","title":"D","summary":"s"}]}"#;
        let hits = Reference::Mdn.parse(body).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].url, "https://developer.mozilla.org/en-US/docs/D");
        assert!(matches!(
            Reference::Mdn.parse(r#"{"documents":"x"}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Reference::Learn.parse("not json"),
            Err(EngineError::Parse(_))
        ));
    }
    #[test]
    fn learn_rows_must_stay_on_the_learn_host() {
        let body = r#"{"results":[
            {"url":"https://learn.microsoft.com:8443/en-us/a","title":"A"},
            {"url":"http://learn.microsoft.com/en-us/b","title":"B"},
            {"url":"https://learn.microsoft.com.evil.example/c","title":"C"},
            {"url":"https://learn.microsoft.com/en-us/d","title":"D","description":"  d  "}]}"#;
        let hits = Reference::Learn.parse(body).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].content, "d");
    }
    #[test]
    fn sourcehut_needs_the_search_list_and_only_user_projects() {
        // Without the form-adjacent list (a layout change or a block page).
        assert!(matches!(
            Reference::SourceHut.parse("<html><body><p>nope</p></body></html>"),
            Err(EngineError::Parse(_))
        ));
        // A sidebar list that is not next to the form is not a result list.
        let sidebar = r#"<form></form><div></div><div class="event-list"><div class="event"><h4><a href="/~a">a</a><a href="/~a/p">p</a></h4></div></div>"#;
        assert!(matches!(
            Reference::SourceHut.parse(sidebar),
            Err(EngineError::Parse(_))
        ));
        let mut entries = String::new();
        entries.push_str(r#"<div class="event"><h4><a href="/~a">a</a><a href="/projects/x">x</a></h4><p>skip</p></div>"#);
        for i in 0..12 {
            entries.push_str(&format!(r#"<div class="event"><h4><a href="/~u">u</a><a href="/~u/p{i}">p{i}</a></h4></div>"#));
        }
        let html = format!(r#"<form></form><div class="event-list">{entries}</div>"#);
        let hits = Reference::SourceHut.parse(&html).unwrap();
        assert_eq!(hits.len(), 10);
        assert_eq!(hits[0].url, "https://sr.ht/~u/p0");
        assert!(hits[0].content.is_empty());
    }
}
