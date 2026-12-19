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

    fn query(page: u32) -> Query {
        Query {
            q: "demo".into(),
            categories: vec![],
            language: "en-US".into(),
            time_range: None,
            pageno: page,
        }
    }
    #[test]
    fn forge_requests_target_each_api_with_a_clamped_page() {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        for (forge, host, page_expected) in [
            (Forge::GitLab, "gitlab.com", "1"),
            (Forge::Codeberg, "codeberg.org", "1"),
        ] {
            let url = forge
                .request(&query(0), &ctx)
                .unwrap()
                .unwrap()
                .build()
                .unwrap()
                .url()
                .clone();
            assert_eq!(url.host_str(), Some(host));
            assert!(
                url.query_pairs()
                    .any(|(k, v)| k == "page" && v == page_expected)
            );
            assert!(url.query_pairs().any(|(_, v)| v == "demo"));
        }
    }
    #[test]
    fn forge_parse_rejects_wrong_shapes_and_skips_rows_without_a_url() {
        assert!(matches!(
            Forge::GitLab.parse(r#"{"data":[]}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Forge::Codeberg.parse("[]"),
            Err(EngineError::Parse(_))
        ));
        let rows = r#"[{"path_with_namespace":"a/b","description":"x"}]"#;
        assert!(Forge::GitLab.parse(rows).unwrap().is_empty());
    }
}
