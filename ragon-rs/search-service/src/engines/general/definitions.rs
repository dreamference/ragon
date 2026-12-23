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

    fn link(url: &str, text: &str, result: &str) -> Link {
        Link {
            url: url.into(),
            text: text.into(),
            result: result.into(),
        }
    }

    fn one(link: Link) -> Vec<RawResult> {
        let mut rows = Vec::new();
        push_link(&mut rows, link);
        rows
    }

    #[test]
    fn the_anchor_label_is_the_title_only_when_the_plain_text_starts_with_it() {
        let rows = one(link(
            "https://a.test/x",
            "Basalt - a rock",
            r#"<a href="https://a.test/x">Basalt</a> - a rock"#,
        ));
        assert_eq!(
            (rows[0].title.as_str(), rows[0].content.as_str()),
            ("Basalt", "Basalt - a rock")
        );
        for result in [
            "",
            "no anchor",
            r#"<a href="x">Granite</a> - a rock"#,
            r#"<a href="x"></a>Basalt - a rock"#,
            r#"<a href="x"><b>Basalt</b></a>"#,
            r#"<a href="x">Basalt"#,
            r#"<a href="x" Basalt</a>"#,
        ] {
            let rows = one(link("https://a.test/x", "Basalt - a rock", result));
            assert_eq!(rows[0].title, "Basalt - a rock", "{result:?}");
        }
    }

    #[test]
    fn a_link_with_no_text_or_a_bad_url_gives_no_row() {
        assert!(one(link("https://a.test/x", "", "")).is_empty());
        assert!(one(link("", "text", "")).is_empty());
        assert!(one(link("javascript:x", "text", "")).is_empty());
        assert!(one(link("https://u:p@a.test/", "text", "")).is_empty());
    }

    #[test]
    fn an_empty_heading_falls_back_to_the_query_and_an_empty_text_or_url_drops_that_entry() {
        let body = br#"{"Heading":"","AbstractText":"About","AbstractURL":"https://a.test/a","Definition":"","DefinitionURL":"https://a.test/d","Results":[],"RelatedTopics":[]}"#;
        let rows = parse(body, "my query").unwrap();
        assert_eq!((rows.len(), rows[0].title.as_str()), (1, "my query"));
        let no_url = br#"{"Heading":"H","AbstractText":"About","AbstractURL":"","Definition":"","DefinitionURL":"","Results":[],"RelatedTopics":[]}"#;
        assert!(parse(no_url, "q").unwrap().is_empty());
    }

    #[test]
    fn rows_come_abstract_then_definition_then_results_then_related_in_order_with_groups_flattened()
    {
        let body = br#"{"Heading":"H","AbstractText":"abs","AbstractURL":"https://a.test/1",
            "Definition":"def","DefinitionURL":"https://a.test/2",
            "Results":[{"FirstURL":"https://a.test/3","Text":"res","Result":""}],
            "RelatedTopics":[
              {"FirstURL":"https://a.test/4","Text":"leaf","Result":""},
              {"Name":"Group","Topics":[{"FirstURL":"https://a.test/5","Text":"g1","Result":""},{"FirstURL":"https://a.test/6","Text":"g2"}]},
              {"Name":"Empty","Topics":[]}]}"#;
        let rows = parse(body, "q").unwrap();
        let urls: Vec<_> = rows.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://a.test/1",
                "https://a.test/2",
                "https://a.test/3",
                "https://a.test/4",
                "https://a.test/5",
                "https://a.test/6"
            ]
        );
        assert_eq!(
            rows[5].title, "g2",
            "a link without a Result field uses its text"
        );
    }

    #[test]
    fn a_reply_missing_a_field_or_that_is_not_json_is_a_parse_error_without_the_body() {
        for body in [&br#"{"Heading":"H"}"#[..], b"", b"<html>", br#"[]"#] {
            assert_eq!(
                parse(body, "q").unwrap_err(),
                EngineError::Parse("invalid general search response".into())
            );
        }
    }

    #[test]
    fn a_group_entry_with_a_bad_member_makes_the_whole_reply_unparsable() {
        let body = br#"{"Heading":"","AbstractText":"","AbstractURL":"","Definition":"","DefinitionURL":"","Results":[],
            "RelatedTopics":[{"Name":"G","Topics":[{"Text":"no url"}]}]}"#;
        assert!(parse(body, "q").is_err());
    }
}
