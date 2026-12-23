mod forges;
use super::*;

enum Search {
    Repositories,
    Code,
    Issues,
}

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        boxed(Search::Repositories),
        boxed(Search::Code),
        boxed(Search::Issues),
        boxed(forges::Forge::GitLab),
        boxed(forges::Forge::Codeberg),
    ]
}

impl Provider for Search {
    fn id(&self) -> &'static str {
        match self {
            Self::Repositories => "github",
            Self::Code => "github-code",
            Self::Issues => "github-issues",
        }
    }
    fn needs_key(&self) -> bool {
        matches!(self, Self::Code)
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let endpoint = match self {
            Self::Repositories => "repositories",
            Self::Code => "code",
            Self::Issues => "issues",
        };
        let query = if matches!(self, Self::Issues) {
            format!("{} is:issue", q.q)
        } else {
            q.q.clone()
        };
        let mut request = ctx
            .get(&format!("https://api.github.com/search/{endpoint}"))
            .header("Accept", "application/vnd.github+json")
            .query(&[
                ("q", query.as_str()),
                ("per_page", "10"),
                ("page", &page(q).to_string()),
            ]);
        // Only code search requires authentication. The node serves a shared
        // result set, so keep the two public endpoints anonymous.
        if matches!(self, Self::Code) {
            let Some(key) = ctx.key("github-code") else {
                return Ok(None);
            };
            request = request.bearer_auth(key);
        }
        Ok(Some(request))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        let response = json(body)?;
        Ok(rows(&response, "items")?
            .iter()
            .filter_map(|row| {
                if matches!(self, Self::Code)
                    && row["repository"]["private"].as_bool() != Some(false)
                {
                    return None;
                }
                let (title, content) = match self {
                    Self::Repositories => (field(row, "full_name"), field(row, "description")),
                    Self::Code => (field(row, "path"), field(&row["repository"], "full_name")),
                    Self::Issues => (field(row, "title"), field(row, "body")),
                };
                Hit::new(field(row, "html_url"), "github.com", title, content)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn code_visibility_must_be_explicitly_public() {
        let body = fixture!("github-code/response.json");
        let mut data = json(body).unwrap();
        for flag in [Value::Bool(true), Value::Null] {
            data["items"][0]["repository"]["private"] = flag;
            assert!(Search::Code.parse(&data.to_string()).unwrap().is_empty());
        }
    }
    #[test]
    fn code_requires_a_key_and_keeps_it_out_of_the_url() {
        let query = test_query("a+b & c", 2);
        let empty = EngineCtx::new(Default::default()).unwrap();
        assert!(Search::Code.request(&query, &empty).unwrap().is_none());
        let keys = [("github-code".to_owned(), "fixture-key".to_owned())]
            .into_iter()
            .collect();
        let ctx = EngineCtx::new(keys).unwrap();
        let req = Search::Code
            .request(&query, &ctx)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(req.url().path(), "/search/code");
        assert!(req.headers().contains_key("authorization"));
        assert!(!req.url().as_str().contains("fixture-key"));
        assert!(
            req.url()
                .query_pairs()
                .any(|(k, v)| k == "q" && v == query.q)
        );
        assert!(
            req.url()
                .query_pairs()
                .any(|(k, v)| k == "page" && v == "2")
        );
        let issue = Search::Issues
            .request(&query, &empty)
            .unwrap()
            .unwrap()
            .build()
            .unwrap();
        assert!(
            issue
                .url()
                .query_pairs()
                .any(|(k, v)| k == "q" && v.ends_with(" is:issue"))
        );
    }
    #[test]
    fn search_scopes_parse_their_own_records() {
        for (engine, body, title, path) in [
            (
                Search::Repositories,
                fixture!("github/response.json"),
                "rust-lang/cargo",
                "/rust-lang/cargo",
            ),
            (
                Search::Code,
                fixture!("github-code/response.json"),
                "Cargo.toml",
                "/blob/",
            ),
            (
                Search::Issues,
                fixture!("github-issues/response.json"),
                "resolver.lockfile-path",
                "/issues/",
            ),
        ] {
            let hits = engine.parse(body).unwrap();
            assert_eq!(hits.len(), 1);
            assert!(hits[0].title.contains(title));
            assert!(hits[0].url.contains(path));
        }
    }
}
