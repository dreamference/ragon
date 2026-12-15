use super::*;

enum Catalog {
    Docker,
    Models,
    Datasets,
    Spaces,
    HackerNews,
}
pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        boxed(Catalog::Docker),
        boxed(Catalog::Models),
        boxed(Catalog::Datasets),
        boxed(Catalog::Spaces),
        boxed(Catalog::HackerNews),
    ]
}
impl Provider for Catalog {
    fn id(&self) -> &'static str {
        match self {
            Self::Docker => "docker hub",
            Self::Models => "huggingface",
            Self::Datasets => "huggingface datasets",
            Self::Spaces => "huggingface spaces",
            Self::HackerNews => "hackernews",
        }
    }
    fn categories(&self) -> &'static [Category] {
        match self {
            Self::HackerNews => &[Category::SocialMedia, Category::It],
            _ => &[Category::It],
        }
    }
    fn request(&self, q: &Query, ctx: &EngineCtx) -> Result<Option<RequestBuilder>, EngineError> {
        let term = q.q.as_str();
        let p = page(q);
        Ok(Some(match self {
            Self::Docker => ctx
                .get("https://hub.docker.com/v2/search/repositories/")
                .query(&[
                    ("query", term),
                    ("page_size", "10"),
                    ("page", &p.to_string()),
                ]),
            Self::HackerNews => ctx.get("https://hn.algolia.com/api/v1/search").query(&[
                ("query", term),
                ("tags", "story"),
                ("hitsPerPage", "10"),
                ("page", &(p - 1).to_string()),
            ]),
            Self::Models | Self::Datasets | Self::Spaces => {
                if p != 1 {
                    return Ok(None);
                }
                let endpoint = match self {
                    Self::Models => "https://huggingface.co/api/models",
                    Self::Datasets => "https://huggingface.co/api/datasets",
                    _ => "https://huggingface.co/api/spaces",
                };
                ctx.get(endpoint)
                    .query(&[("search", term), ("limit", "10")])
            }
        }))
    }
    fn parse(&self, body: &str) -> Result<Vec<Hit>, EngineError> {
        let data = json(body)?;
        Ok(match self {
            Self::Docker => rows(&data, "results")?
                .iter()
                .filter_map(|row| {
                    let name = field(row, "repo_name");
                    if !safe_id(name) {
                        return None;
                    }
                    let (prefix, name) = if row["is_official"] == true {
                        ("_", name.trim_start_matches("library/"))
                    } else {
                        ("r", name)
                    };
                    Hit::new(
                        &format!("https://hub.docker.com/{prefix}/{name}"),
                        "hub.docker.com",
                        name,
                        field(row, "short_description"),
                    )
                })
                .collect(),
            Self::HackerNews => rows(&data, "hits")?
                .iter()
                .filter_map(|row| {
                    let id = field(row, "objectID");
                    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    Hit::new(
                        &format!("https://news.ycombinator.com/item?id={id}"),
                        "news.ycombinator.com",
                        field(row, "title"),
                        field(row, "url"),
                    )
                })
                .collect(),
            Self::Models | Self::Datasets | Self::Spaces => list(&data)?
                .iter()
                .filter_map(|row| {
                    let id = field(row, "id");
                    if !safe_id(id) {
                        return None;
                    }
                    let tags = row["tags"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .take(6)
                        .collect::<Vec<_>>()
                        .join(", ");
                    let (prefix, snippet) = match self {
                        Self::Models => ("", field(row, "pipeline_tag")),
                        Self::Spaces => ("spaces/", field(row, "sdk")),
                        _ => ("datasets/", tags.as_str()),
                    };
                    Hit::new(
                        &format!("https://huggingface.co/{prefix}{id}"),
                        "huggingface.co",
                        id,
                        snippet,
                    )
                })
                .collect(),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hacker_news_is_available_for_the_social_media_query() {
        let engine = boxed(Catalog::HackerNews);
        assert!(engine.categories().contains(&Category::SocialMedia));
        assert!(engine.categories().contains(&Category::It));
    }
    #[test]
    fn official_image_model_dataset_space_and_story_urls() {
        for (engine, body, url) in [
            (
                Catalog::Docker,
                fixture!("docker-hub/response.json"),
                "https://hub.docker.com/_/alpine",
            ),
            (
                Catalog::Models,
                fixture!("huggingface-models/response.json"),
                "https://huggingface.co/google-bert/bert-base-uncased",
            ),
            (
                Catalog::Datasets,
                fixture!("huggingface-datasets/response.json"),
                "https://huggingface.co/datasets/HuggingFaceFW/fineweb",
            ),
            (
                Catalog::Spaces,
                fixture!("huggingface-spaces/response.json"),
                "https://huggingface.co/spaces/example-group/gradio_hello_world",
            ),
            (
                Catalog::HackerNews,
                fixture!("hackernews/response.json"),
                "https://news.ycombinator.com/item?id=9551937",
            ),
        ] {
            let hits = engine.parse(body).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].url, url);
        }
    }
}
