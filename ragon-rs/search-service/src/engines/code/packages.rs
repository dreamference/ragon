use super::*;
use scraper::{Html, Selector};

enum Package {
    LibRs,
    Packagist,
    Hex,
}
pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        boxed(Package::LibRs),
        boxed(Package::Packagist),
        boxed(Package::Hex),
    ]
}
impl Provider for Package {
    fn id(&self) -> &'static str {
        match self {
            Self::LibRs => "lib.rs",
            Self::Packagist => "packagist",
            Self::Hex => "hex",
        }
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let term = q.q.as_str();
        let p = page(q).to_string();
        Ok(Some(match self {
            Self::LibRs if page(q) == 1 => ctx.get("https://lib.rs/search").query(&[("q", term)]),
            Self::LibRs => return Ok(None),
            Self::Packagist => ctx.get("https://packagist.org/search.json").query(&[
                ("q", term),
                ("per_page", "10"),
                ("page", &p),
            ]),
            Self::Hex => ctx.get("https://hex.pm/api/packages").query(&[
                ("search", term),
                ("sort", "downloads"),
                ("page", &p),
            ]),
        }))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        match self {
            Self::LibRs => {
                let doc = Html::parse_document(body);
                let main = Selector::parse("main#results").unwrap();
                let links = Selector::parse("ol li a[href^='/crates/']").unwrap();
                let name = Selector::parse("h4").unwrap();
                let desc = Selector::parse(".desc").unwrap();
                let results = doc
                    .select(&main)
                    .next()
                    .ok_or_else(|| EngineError::Parse("missing Lib.rs results".into()))?;
                Ok(results
                    .select(&links)
                    .filter_map(|item| {
                        let path = item.attr("href")?;
                        let title = item.select(&name).next()?.text().collect::<String>();
                        let content = item
                            .select(&desc)
                            .next()
                            .map(|el| el.text().collect::<String>())
                            .unwrap_or_default();
                        Hit::new(&format!("https://lib.rs{path}"), "lib.rs", &title, &content)
                    })
                    .take(10)
                    .collect())
            }
            Self::Packagist => Ok(rows(&json(body)?, "results")?
                .iter()
                .filter_map(|r| {
                    Hit::new(
                        field(r, "url"),
                        "packagist.org",
                        field(r, "name"),
                        field(r, "description"),
                    )
                })
                .collect()),
            Self::Hex => Ok(list(&json(body)?)?
                .iter()
                .filter_map(|r| {
                    Hit::new(
                        field(r, "html_url"),
                        "hex.pm",
                        field(r, "name"),
                        field(&r["meta"], "description"),
                    )
                })
                .collect()),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_search_results_use_the_project_url() {
        for (engine, body, url) in [
            (
                Package::LibRs,
                fixture!("lib.rs/response.html"),
                "https://lib.rs/crates/serde_json",
            ),
            (
                Package::Packagist,
                fixture!("packagist/response.json"),
                "https://packagist.org/packages/symfony/console",
            ),
            (
                Package::Hex,
                fixture!("hex/response.json"),
                "https://hex.pm/packages/phoenix",
            ),
        ] {
            let hits = engine.parse(body).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].url, url);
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
        (
            format!("{}{}", req.url().host_str().unwrap(), req.url().path()),
            q,
        )
    }
    fn has(q: &[(String, String)], k: &str, v: &str) -> bool {
        q.iter().any(|(a, b)| a == k && b == v)
    }
    #[test]
    fn lib_rs_only_serves_the_first_page() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        assert!(
            Package::LibRs
                .request(&test_query("serde", 2), &ctx)
                .unwrap()
                .is_none()
        );
        let (url, q) = pairs(
            Package::LibRs
                .request(&test_query("serde", 1), &ctx)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(url, "lib.rs/search");
        assert!(has(&q, "q", "serde"));
    }
    #[test]
    fn registry_requests_carry_term_page_and_sort_and_clamp_page_zero() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        let (url, q) = pairs(
            Package::Packagist
                .request(&test_query("a b&c", 3), &ctx)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(url, "packagist.org/search.json");
        assert!(has(&q, "q", "a b&c") && has(&q, "page", "3") && has(&q, "per_page", "10"));
        let (url, q) = pairs(
            Package::Hex
                .request(&test_query("phx", 0), &ctx)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(url, "hex.pm/api/packages");
        assert!(has(&q, "search", "phx") && has(&q, "sort", "downloads") && has(&q, "page", "1"));
    }
    #[test]
    fn malformed_package_bodies_are_parse_errors_not_empty_results() {
        assert!(matches!(
            Package::LibRs.parse("<html><body>none</body></html>"),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Package::Packagist.parse(r#"{"total":0}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Package::Hex.parse(r#"{"error":"x"}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(
            Package::Packagist
                .parse(r#"{"results":[]}"#)
                .unwrap()
                .is_empty()
        );
        assert!(Package::Hex.parse("[]").unwrap().is_empty());
    }
    #[test]
    fn lib_rs_layout_change_is_a_parse_error_and_rows_are_filtered() {
        assert!(matches!(
            Package::LibRs.parse("<html><body><ol><li><a href=\"/crates/x\"><h4>x</h4></a></li></ol></body></html>"),
            Err(EngineError::Parse(_))
        ));
        let mut items = String::new();
        items.push_str(r#"<li><a href="/other/x"><h4>x</h4></a></li>"#);
        items.push_str(r#"<li><a href="/crates/notitle"><span>n</span></a></li>"#);
        for i in 0..12 {
            items.push_str(&format!(r#"<li><a href="/crates/c{i}"><h4>c{i}</h4></a></li>"#));
        }
        let html = format!(r#"<main id="results"><ol>{items}</ol></main>"#);
        let hits = Package::LibRs.parse(&html).unwrap();
        assert_eq!(hits.len(), 10);
        assert_eq!(hits[0].url, "https://lib.rs/crates/c0");
        assert!(hits[0].content.is_empty());
    }
    #[test]
    fn packagist_and_hex_reject_wrong_shapes_and_foreign_links() {
        assert!(matches!(Package::Packagist.parse("{}"), Err(EngineError::Parse(_))));
        assert!(matches!(Package::Hex.parse("{}"), Err(EngineError::Parse(_))));
        assert!(matches!(Package::Hex.parse("nope"), Err(EngineError::Parse(_))));
        let body = r#"{"results":[
            {"url":"https://evil.example/p","name":"a/b","description":"d"},
            {"url":"https://packagist.org/packages/a/b","name":"","description":"d"},
            {"url":"https://packagist.org/packages/c/d","name":"c/d"}]}"#;
        let hits = Package::Packagist.parse(body).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "c/d");
        // A Hex row without meta still yields a hit with empty content.
        let hex = r#"[{"html_url":"https://hex.pm/packages/x","name":"x"},{"html_url":"https://hex.pm.evil/packages/y","name":"y"}]"#;
        let hits = Package::Hex.parse(hex).unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].content.is_empty());
    }
    #[test]
    fn lib_rs_has_no_second_page_and_others_page_through() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        assert!(Package::LibRs.request(&test_query("serde", 2), &ctx).unwrap().is_none());
        let (_, p) = pairs(Package::LibRs.request(&test_query("serde", 0), &ctx).unwrap().unwrap());
        assert!(has(&p, "q", "serde"));
        let (path, p) = pairs(Package::Packagist.request(&test_query("a b", 3), &ctx).unwrap().unwrap());
        assert_eq!(path, "packagist.org/search.json");
        assert!(has(&p, "q", "a b") && has(&p, "page", "3") && has(&p, "per_page", "10"));
        let (path, p) = pairs(Package::Hex.request(&test_query("plug", 2), &ctx).unwrap().unwrap());
        assert_eq!(path, "hex.pm/api/packages");
        assert!(has(&p, "search", "plug") && has(&p, "page", "2") && has(&p, "sort", "downloads"));
    }
}
