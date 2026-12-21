use super::*;

pub(super) enum Forge {
    GitLab,
    Codeberg,
}
impl Provider for Forge {
    fn id(&self) -> &'static str {
        match self {
            Self::GitLab => "gitlab",
            Self::Codeberg => "codeberg",
        }
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let term = q.q.as_str();
        let page = page(q).to_string();
        Ok(Some(match self {
            Self::GitLab => ctx.get("https://gitlab.com/api/v4/projects").query(&[
                ("search", term),
                ("visibility", "public"),
                ("simple", "true"),
                ("per_page", "10"),
                ("page", &page),
            ]),
            Self::Codeberg => ctx.get("https://codeberg.org/api/v1/repos/search").query(&[
                ("q", term),
                ("limit", "10"),
                ("page", &page),
            ]),
        }))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        // Codeberg has also served a plain-text rate-limit notice.
        if matches!(self, Self::Codeberg)
            && body.starts_with("Search and filtering is seeing a high influx of requests")
        {
            return Err(EngineError::Refused { retry_after: None });
        }
        let value = json(body)?;
        let (items, host, url_key, title_key) = match self {
            Self::GitLab => (
                list(&value)?,
                "gitlab.com",
                "web_url",
                "path_with_namespace",
            ),
            Self::Codeberg => (
                rows(&value, "data")?,
                "codeberg.org",
                "html_url",
                "full_name",
            ),
        };
        Ok(items
            .iter()
            .filter_map(|row| {
                Hit::new(
                    field(row, url_key),
                    host,
                    field(row, title_key),
                    field(row, "description"),
                )
            })
            .collect())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_projects_and_forgejo_repository_schema() {
        let gitlab = Forge::GitLab
            .parse(fixture!("gitlab/response.json"))
            .unwrap();
        assert_eq!(
            gitlab[0].url,
            "https://gitlab.com/example-group/gitlab-shell"
        );
        // Documented Forgejo SearchResults schema; live provider returned 429.
        let schema = r#"{"data":[{"html_url":"https://codeberg.org/example-group/demo","full_name":"example-group/demo","description":"Example project"}],"ok":true}"#;
        assert_eq!(
            Forge::Codeberg.parse(schema).unwrap()[0].title,
            "example-group/demo"
        );
        assert!(matches!(
            Forge::Codeberg.parse(fixture!("codeberg/refused.txt")),
            Err(EngineError::Refused { .. })
        ));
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
    fn forge_requests_target_the_public_api_with_term_and_page() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        let (url, q) = pairs(
            Forge::GitLab
                .request(&test_query("a&b", 4), &ctx)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(url, "gitlab.com/api/v4/projects");
        assert!(
            has(&q, "search", "a&b") && has(&q, "page", "4") && has(&q, "visibility", "public")
        );
        let (url, q) = pairs(
            Forge::Codeberg
                .request(&test_query("a&b", 0), &ctx)
                .unwrap()
                .unwrap(),
        );
        assert_eq!(url, "codeberg.org/api/v1/repos/search");
        assert!(has(&q, "q", "a&b") && has(&q, "page", "1") && has(&q, "limit", "10"));
    }
    #[test]
    fn forge_bodies_with_the_wrong_shape_are_parse_errors() {
        assert!(matches!(
            Forge::GitLab.parse(r#"{"data":[]}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Forge::Codeberg.parse("[]"),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(Forge::Codeberg.parse("not json"), Err(_)));
        // The plain-text notice only means a refusal for Codeberg, and only as a prefix.
        let notice = "Search and filtering is seeing a high influx of requests";
        assert!(!matches!(
            Forge::GitLab.parse(notice),
            Err(EngineError::Refused { .. })
        ));
        assert!(!matches!(
            Forge::Codeberg.parse(&format!("x {notice}")),
            Err(EngineError::Refused { .. })
        ));
        // Rows missing their URL are dropped.
        let body = r#"{"data":[{"full_name":"a/b"},{"html_url":"https://codeberg.org/a/c","full_name":"a/c"}]}"#;
        assert_eq!(Forge::Codeberg.parse(body).unwrap().len(), 1);
    }
    #[test]
    fn forge_rows_on_another_host_or_without_title_are_dropped() {
        let gitlab = r#"[
            {"web_url":"https://evil.example/g/p","path_with_namespace":"g/p"},
            {"web_url":"https://gitlab.com/g/q","path_with_namespace":""},
            {"web_url":"https://gitlab.com/g/r","path_with_namespace":"g/r","description":null}]"#;
        let hits = Forge::GitLab.parse(gitlab).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "g/r");
        // GitLab answers an array, Codeberg an object with a data array.
        assert!(matches!(Forge::GitLab.parse(r#"{"data":[]}"#), Err(EngineError::Parse(_))));
        assert!(matches!(Forge::Codeberg.parse("[]"), Err(EngineError::Parse(_))));
        assert!(matches!(Forge::Codeberg.parse("<html>"), Err(EngineError::Parse(_))));
    }
    #[test]
    fn only_codeberg_treats_the_rate_limit_notice_as_a_refusal() {
        let notice = "Search and filtering is seeing a high influx of requests, try later";
        assert!(matches!(
            Forge::Codeberg.parse(notice),
            Err(EngineError::Refused { retry_after: None })
        ));
        // GitLab never sends it: the same text is just an unparsable body.
        assert!(matches!(Forge::GitLab.parse(notice), Err(EngineError::Parse(_))));
    }
}
