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
    fn built(engine: Catalog, term: &str, pageno: u32) -> Option<reqwest::Request> {
        let ctx = EngineCtx::new(Default::default()).unwrap();
        engine
            .request(&test_query(term, pageno), &ctx)
            .unwrap()
            .map(|r| r.build().unwrap())
    }
    fn pair(request: &reqwest::Request, key: &str) -> Option<String> {
        request
            .url()
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }
    #[test]
    fn community_paging_is_one_based_for_docker_zero_based_for_hacker_news_and_first_page_only_for_hugging_face()
     {
        let docker = built(Catalog::Docker, "nginx", 3).unwrap();
        assert_eq!(pair(&docker, "page").as_deref(), Some("3"));
        let news = built(Catalog::HackerNews, "rust", 3).unwrap();
        assert_eq!(pair(&news, "page").as_deref(), Some("2"));
        let news_first = built(Catalog::HackerNews, "rust", 0).unwrap();
        assert_eq!(pair(&news_first, "page").as_deref(), Some("0"));
        for engine in [Catalog::Models, Catalog::Datasets, Catalog::Spaces] {
            assert!(built(engine, "bert", 2).is_none());
        }
        let models = built(Catalog::Models, "bert", 1).unwrap();
        assert_eq!(models.url().path(), "/api/models");
        assert_eq!(pair(&models, "search").as_deref(), Some("bert"));
        assert_eq!(
            built(Catalog::Datasets, "x", 1).unwrap().url().path(),
            "/api/datasets"
        );
        assert_eq!(
            built(Catalog::Spaces, "x", 1).unwrap().url().path(),
            "/api/spaces"
        );
    }
    #[test]
    fn community_rows_with_unsafe_ids_are_dropped_and_official_images_lose_the_library_prefix() {
        let docker = Catalog::Docker
            .parse(
                r#"{"results":[
                {"repo_name":"library/redis","is_official":true,"short_description":"a"},
                {"repo_name":"acme/tool","is_official":false,"short_description":"b"},
                {"repo_name":"../evil","short_description":"c"},
                {"repo_name":"a b","short_description":"d"}]}"#,
            )
            .unwrap();
        let urls: Vec<_> = docker.iter().map(|h| h.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://hub.docker.com/_/redis",
                "https://hub.docker.com/r/acme/tool"
            ]
        );
        let news = Catalog::HackerNews
            .parse(
                r#"{"hits":[{"objectID":"12","title":"ok"},{"objectID":"1x","title":"bad"},
                {"objectID":"","title":"empty"},{"objectID":"13","title":"  "}]}"#,
            )
            .unwrap();
        assert_eq!(news.len(), 1);
        assert_eq!(news[0].url, "https://news.ycombinator.com/item?id=12");
        let models = Catalog::Models
            .parse(r#"[{"id":"a/b","pipeline_tag":"fill-mask"},{"id":"a/../b"},{"id":""}]"#)
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].content, "fill-mask");
        assert!(matches!(
            Catalog::Models.parse(r#"{"id":"a"}"#),
            Err(EngineError::Parse(_))
        ));
        assert!(matches!(
            Catalog::Docker.parse(r#"{"results":{}}"#),
            Err(EngineError::Parse(_))
        ));
    }
    #[test]
    fn community_datasets_show_at_most_six_tags_and_spaces_show_the_sdk() {
        let sets = Catalog::Datasets
            .parse(r#"[{"id":"o/d","tags":["a","b","c","d","e","f","g",1]}]"#)
            .unwrap();
        assert_eq!(sets[0].content, "a, b, c, d, e, f");
        let spaces = Catalog::Spaces
            .parse(r#"[{"id":"o/s","sdk":"gradio","tags":["x"]}]"#)
            .unwrap();
        assert_eq!(spaces[0].url, "https://huggingface.co/spaces/o/s");
        assert_eq!(spaces[0].content, "gradio");
    }
}
