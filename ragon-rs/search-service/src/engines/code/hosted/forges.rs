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
}
