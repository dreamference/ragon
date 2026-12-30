//! Native web search. Adapters translate a fixed provider's public search API.
//! They return a refusal to the core without making another request.
pub mod cli;
pub mod core;
pub mod engines;

pub use async_trait::async_trait;
pub use core::EngineCtx;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    General,
    It,
    Science,
    Images,
    News,
    Videos,
    Map,
    Music,
    Files,
    Books,
    Dictionaries,
    Wikimedia,
    Movies,
    Weather,
    #[serde(rename = "social media")]
    SocialMedia,
}

/// A validated search. Pages start at one. Language may be "auto" or "all".
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Query {
    pub q: String,
    pub categories: Vec<Category>,
    pub language: String,
    pub time_range: Option<String>,
    pub pageno: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RawResult {
    pub url: String,
    pub title: String,
    pub content: String,
    pub engine: String,
    pub category: Category,
    pub published: Option<String>,
    pub thumbnail: Option<String>,
    pub img_src: Option<String>,
    pub author: Option<String>,
    pub doi: Option<String>,
}

impl RawResult {
    pub fn new(
        url: impl Into<String>,
        title: impl Into<String>,
        content: impl Into<String>,
        engine: impl Into<String>,
        category: Category,
    ) -> Self {
        Self {
            url: url.into(),
            title: title.into(),
            content: content.into(),
            engine: engine.into(),
            category,
            published: None,
            thumbnail: None,
            img_src: None,
            author: None,
            doi: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineError {
    Refused { retry_after: Option<Duration> },
    Timeout,
    Http(u16),
    Parse(String),
}

#[async_trait]
pub trait Engine: Send + Sync {
    fn id(&self) -> &'static str;
    fn categories(&self) -> &'static [Category];
    fn needs_key(&self) -> bool;
    /// Whether this adapter applies the requested date filter.
    fn supports_time_range(&self, _range: &str) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError>;
}
