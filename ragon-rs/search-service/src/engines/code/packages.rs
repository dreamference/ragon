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
}
