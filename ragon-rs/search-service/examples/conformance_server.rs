//! The shipped search service router over offline fixture engines, for the conformance cases.
//! Prints `listening http://127.0.0.1:<port>` and serves until killed; no engine touches the network.
use clap::Parser;
use ragon_search_service::{
    Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait, cli,
};

struct Fixture {
    id: &'static str,
    categories: &'static [Category],
}

#[async_trait]
impl Engine for Fixture {
    fn id(&self) -> &'static str {
        self.id
    }
    fn categories(&self) -> &'static [Category] {
        self.categories
    }
    fn needs_key(&self) -> bool {
        false
    }
    fn supports_time_range(&self, _range: &str) -> bool {
        self.categories.contains(&Category::News)
    }
    async fn search(&self, q: &Query, _: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let category = q.categories.first().copied().unwrap_or(self.categories[0]);
        let mut result = RawResult::new(
            format!("https://example.org/{}/{}", self.id, q.q.replace(' ', "-")),
            format!("{} result for {}", self.id, q.q),
            format!("offline fixture answer about {}", q.q),
            self.id,
            category,
        );
        if self.categories.contains(&Category::Images) {
            result.img_src = Some(format!("https://example.org/{}.png", self.id));
            result.thumbnail = Some(format!("https://example.org/{}-thumb.png", self.id));
        }
        Ok(vec![result])
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let engines: Vec<Box<dyn Engine>> = vec![
        Box::new(Fixture {
            id: "fixture-general",
            categories: &[Category::General],
        }),
        Box::new(Fixture {
            id: "fixture-news",
            categories: &[Category::News],
        }),
        Box::new(Fixture {
            id: "fixture-social",
            categories: &[Category::SocialMedia],
        }),
        Box::new(Fixture {
            id: "fixture-images",
            categories: &[Category::Images],
        }),
    ];
    cli::serve(
        cli::Args::parse(),
        engines,
        EngineCtx::new(Default::default())?,
    )
    .await
}
