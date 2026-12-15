//! DuckDuckGo's Instant Answer API returns definitions, abstracts and related topics.
use super::{decode, response, web_url};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use serde::Deserialize;

pub(super) struct Definitions;
const ID: &str = "ddg definitions";

#[async_trait]
impl Engine for Definitions {
    fn id(&self) -> &'static str {
        ID
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::General]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        if q.pageno > 1 {
            return Ok(Vec::new());
        }
        let request = ctx.get("https://api.duckduckgo.com/").query(&[
            ("q", q.q.as_str()),
            ("format", "json"),
            ("no_html", "1"),
            ("no_redirect", "1"),
        ]);
        parse(&response(ctx, request).await?, &q.q)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    heading: String,
    abstract_text: String,
    #[serde(rename = "AbstractURL")]
    abstract_url: String,
    definition: String,
    #[serde(rename = "DefinitionURL")]
    definition_url: String,
    results: Vec<Link>,
    related_topics: Vec<Topic>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Topic {
    Leaf(Link),
    Group {
        #[serde(rename = "Topics")]
        topics: Vec<Link>,
    },
}

#[derive(Deserialize)]
struct Link {
    #[serde(rename = "FirstURL")]
    url: String,
    #[serde(rename = "Text")]
    text: String,
    #[serde(rename = "Result", default)]
    result: String,
}

fn push(rows: &mut Vec<RawResult>, url: &str, title: &str, content: &str) {
    if title.is_empty() || content.is_empty() {
        return;
    }
    if let Some(url) = web_url(url) {
        rows.push(RawResult::new(
            url.as_str(),
            title,
            content,
            ID,
            Category::General,
        ));
    }
}

fn push_link(rows: &mut Vec<RawResult>, link: Link) {
    // The JSON includes a plain-text copy. Only use the label of the anchor when it
    // also appears verbatim at the beginning of that plain text.
    let title = link
        .result
        .strip_prefix("<a ")
        .and_then(|s| s.split_once('>'))
        .and_then(|(_, s)| s.split_once("</a>"))
        .map(|(label, _)| label)
        .filter(|s| !s.is_empty() && !s.contains('<') && link.text.starts_with(s))
        .unwrap_or(&link.text);
    push(rows, &link.url, title, &link.text);
}

fn parse(body: &[u8], query: &str) -> Result<Vec<RawResult>, EngineError> {
    let a = decode::<Answer>(body)?;
    let title = if a.heading.is_empty() {
        query
    } else {
        &a.heading
    };
    let mut rows = Vec::new();
    push(&mut rows, &a.abstract_url, title, &a.abstract_text);
    push(&mut rows, &a.definition_url, title, &a.definition);
    for link in a.results {
        push_link(&mut rows, link)
    }
    for entry in a.related_topics {
        match entry {
            Topic::Leaf(link) => push_link(&mut rows, link),
            Topic::Group { topics } => {
                for link in topics {
                    push_link(&mut rows, link)
                }
            }
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_and_grouped_instant_answers() {
        let rows = parse(
            include_bytes!("../../../tests/fixtures/ddg-definitions/basalt.json"),
            "basalt",
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].engine, ID);
        assert_eq!(rows[0].url, "https://duckduckgo.com/Basalt");
        assert_eq!(rows[0].title, "Basalt");
        assert!(rows[0].content.contains("igneous rock"));
        assert_eq!(rows[1].title, "Basalt, Idaho");
        assert!(rows[1].url.starts_with("https://duckduckgo.com/"));
    }
    #[test]
    fn returns_definition_and_abstract_when_available() {
        let body=br#"{"Heading":"Rock","AbstractText":"An aggregate","AbstractURL":"https://example.org/a","Definition":"A mineral aggregate","DefinitionURL":"https://example.org/b","Results":[],"RelatedTopics":[]}"#;
        let rows = parse(body, "rock").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].title, "Rock");
        assert_eq!(rows[1].content, "A mineral aggregate");
    }
}
