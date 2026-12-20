use super::{decode, language, response, web_url};
use crate::{Category, Engine, EngineCtx, EngineError, Query, RawResult, async_trait};
use reqwest::Url;
use serde::Deserialize;

#[derive(Clone, Copy)]
enum Provider {
    Wikipedia,
    Wikidata,
    Mwmbl,
}

pub(super) fn engines() -> Vec<Box<dyn Engine>> {
    vec![
        Box::new(Provider::Wikipedia),
        Box::new(Provider::Wikidata),
        Box::new(Provider::Mwmbl),
    ]
}

#[async_trait]
impl Engine for Provider {
    fn id(&self) -> &'static str {
        match self {
            Self::Wikipedia => "wikipedia",
            Self::Wikidata => "wikidata",
            Self::Mwmbl => "mwmbl",
        }
    }
    fn categories(&self) -> &'static [Category] {
        &[Category::General]
    }
    fn needs_key(&self) -> bool {
        false
    }
    async fn search(&self, q: &Query, ctx: &EngineCtx) -> Result<Vec<RawResult>, EngineError> {
        let Some(url) = self.url(q)? else {
            return Ok(Vec::new());
        };
        let body = response(ctx, ctx.get(url.as_str())).await?;
        self.parse(&body, language(&q.language))
    }
}

impl Provider {
    fn url(self, q: &Query) -> Result<Option<Url>, EngineError> {
        let page = q.pageno.max(1);
        let lang = language(&q.language);
        let endpoint = match self {
            Self::Wikipedia => format!("https://{lang}.wikipedia.org/w/api.php"),
            Self::Wikidata => "https://www.wikidata.org/w/api.php".into(),
            Self::Mwmbl if page == 1 => "https://api.mwmbl.org/api/v2/search/".into(),
            Self::Mwmbl => return Ok(None),
        };
        let mut url =
            Url::parse(&endpoint).map_err(|_| EngineError::Parse("invalid endpoint".into()))?;
        let offset = (u64::from(page) - 1) * 10;
        {
            let mut params = url.query_pairs_mut();
            match self {
                Self::Wikipedia => {
                    params.extend_pairs([
                        ("action", "query"),
                        ("list", "search"),
                        ("srsearch", &q.q),
                        ("srlimit", "10"),
                        ("srprop", "snippet"),
                        ("format", "json"),
                        ("formatversion", "2"),
                    ]);
                    params.append_pair("sroffset", &offset.to_string());
                }
                Self::Wikidata => {
                    params.extend_pairs([
                        ("action", "wbsearchentities"),
                        ("type", "item"),
                        ("search", &q.q),
                        ("language", lang),
                        ("uselang", lang),
                        ("limit", "10"),
                        ("format", "json"),
                    ]);
                    params.append_pair("continue", &offset.to_string());
                }
                Self::Mwmbl => {
                    params.append_pair("q", &q.q);
                }
            }
        }
        Ok(Some(url))
    }

    fn result(self, url: String, title: String, snippet: String) -> RawResult {
        RawResult::new(url, title, snippet, self.id(), Category::General)
    }

    fn parse(self, body: &[u8], lang: &str) -> Result<Vec<RawResult>, EngineError> {
        match self {
            Self::Wikipedia => {
                let pages = decode::<Pages>(body)?.query.search;
                let base = Url::parse(&format!("https://{lang}.wikipedia.org/wiki/"))
                    .map_err(|_| EngineError::Parse("invalid wiki language".into()))?;
                Ok(pages
                    .into_iter()
                    .filter(|p| !p.title.trim().is_empty())
                    .map(|p| {
                        let mut url = base.clone();
                        url.path_segments_mut()
                            .expect("HTTPS base")
                            .pop_if_empty()
                            .push(&p.title.replace(' ', "_"));
                        self.result(
                            url.into(),
                            p.title,
                            // The API HTML-escapes the snippet: drop the match markup, then decode.
                            p.snippet
                                .replace("<span class=\"searchmatch\">", "")
                                .replace("</span>", "")
                                .replace("&lt;", "<")
                                .replace("&gt;", ">")
                                .replace("&quot;", "\"")
                                .replace("&#039;", "'")
                                .replace("&amp;", "&"),
                        )
                    })
                    .collect())
            }
            Self::Wikidata => {
                let entities = decode::<Entities>(body)?.search;
                Ok(entities
                    .into_iter()
                    .filter(|r| {
                        r.id.strip_prefix('Q')
                            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    })
                    .map(|r| {
                        let url = format!("https://www.wikidata.org/wiki/{}", r.id);
                        self.result(
                            url,
                            r.label.unwrap_or(r.id),
                            r.description.unwrap_or_default(),
                        )
                    })
                    .collect())
            }
            Self::Mwmbl => {
                let hits = decode::<Hits>(body)?.results;
                Ok(hits
                    .into_iter()
                    .filter_map(|r| {
                        let url = web_url(&r.url)?;
                        if r.title.trim().is_empty() {
                            return None;
                        }
                        Some(self.result(url.into(), r.title, r.content.unwrap_or_default()))
                    })
                    .collect())
            }
        }
    }
}

#[derive(Deserialize)]
struct Pages {
    query: PageList,
}
#[derive(Deserialize)]
struct PageList {
    search: Vec<Page>,
}
#[derive(Deserialize)]
struct Page {
    title: String,
    #[serde(default)]
    snippet: String,
}
#[derive(Deserialize)]
struct Entities {
    search: Vec<Entity>,
}
#[derive(Deserialize)]
struct Entity {
    id: String,
    label: Option<String>,
    description: Option<String>,
}
#[derive(Deserialize)]
struct Hits {
    results: Vec<Hit>,
}
#[derive(Deserialize)]
struct Hit {
    url: String,
    title: String,
    content: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn query() -> Query {
        Query {
            q: "basalt & #1".into(),
            language: "de-DE".into(),
            pageno: 2,
            categories: vec![Category::General],
            time_range: None,
        }
    }

    #[test]
    fn wikipedia_snippet_entities_are_decoded_after_the_match_markup_is_removed() {
        let body = br#"{"query":{"search":[{"title":"Rock","snippet":"The <span class=\"searchmatch\">rock</span> &quot;basalt&quot; &amp; Tom&#039;s &lt;b&gt; &amp;amp;"}]}}"#;
        let rows = Provider::Wikipedia.parse(body, "en").unwrap();
        assert_eq!(rows[0].content, "The rock \"basalt\" & Tom's <b> &amp;");
    }

    #[test]
    fn wikipedia_recording() {
        let rows = Provider::Wikipedia
            .parse(
                include_bytes!("../../../tests/fixtures/wikipedia/basalt.json"),
                "en",
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://en.wikipedia.org/wiki/Basalt");
        assert_eq!(rows[0].title, "Basalt");
        assert!(rows[0].content.starts_with("Basalt (UK:"));
        assert!(!rows[0].content.contains('<'));
        let url = Provider::Wikipedia.url(&query()).unwrap().unwrap();
        assert_eq!(url.host_str(), Some("de.wikipedia.org"));
        assert!(url.query_pairs().any(|(k, v)| k == "sroffset" && v == "10"));
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "srsearch" && v == "basalt & #1")
        );
    }

    #[test]
    fn wikidata_recording() {
        let rows = Provider::Wikidata
            .parse(
                include_bytes!("../../../tests/fixtures/wikidata/basalt.json"),
                "en",
            )
            .unwrap();
        assert_eq!(
            rows,
            vec![RawResult::new(
                "https://www.wikidata.org/wiki/Q43338",
                "basalt",
                "mafic igneous rock",
                "wikidata",
                Category::General
            )]
        );
        let mut q = query();
        q.pageno = 7;
        let url = Provider::Wikidata.url(&q).unwrap().unwrap();
        assert!(url.query_pairs().any(|(k, v)| k == "continue" && v == "60"));
        assert!(url.query_pairs().any(|(k, v)| k == "language" && v == "de"));
    }

    #[test]
    fn mwmbl_recording() {
        let rows = Provider::Mwmbl
            .parse(
                include_bytes!("../../../tests/fixtures/mwmbl/basalt.json"),
                "en",
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (&*rows[0].engine, &*rows[0].title, &*rows[0].url),
            ("mwmbl", "Basalt", "https://en.wikipedia.org/wiki/Basalt")
        );
        assert!(rows[0].content.contains("igneous rock"));
        assert!(Provider::Mwmbl.url(&query()).unwrap().is_none());
        assert!(
            Provider::Mwmbl
                .parse(br#"{"results":[]}"#, "en")
                .unwrap()
                .is_empty()
        );
        assert!(Provider::Mwmbl.parse(b"{}", "en").is_err());
    }

    fn pair(url: &Url, key: &str) -> Option<String> {
        url.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }

    #[test]
    fn first_page_and_zero_page_start_at_offset_zero() {
        let mut q = query();
        for page in [0, 1] {
            q.pageno = page;
            let wiki = Provider::Wikipedia.url(&q).unwrap().unwrap();
            assert_eq!(pair(&wiki, "sroffset").as_deref(), Some("0"));
            let data = Provider::Wikidata.url(&q).unwrap().unwrap();
            assert_eq!(pair(&data, "continue").as_deref(), Some("0"));
            let mwmbl = Provider::Mwmbl.url(&q).unwrap().unwrap();
            assert_eq!(mwmbl.host_str(), Some("api.mwmbl.org"));
            assert_eq!(pair(&mwmbl, "q").as_deref(), Some("basalt & #1"));
        }
    }

    #[test]
    fn an_unusable_language_falls_back_to_english_hosts() {
        let mut q = query();
        for lang in ["all", "EN-us", "", "x"] {
            q.language = lang.into();
            let url = Provider::Wikipedia.url(&q).unwrap().unwrap();
            assert_eq!(url.host_str(), Some("en.wikipedia.org"), "{lang:?}");
            let data = Provider::Wikidata.url(&q).unwrap().unwrap();
            assert_eq!(pair(&data, "language").as_deref(), Some("en"));
            assert_eq!(pair(&data, "uselang").as_deref(), Some("en"));
        }
        q.language = "pt_BR".into();
        let url = Provider::Wikipedia.url(&q).unwrap().unwrap();
        assert_eq!(url.host_str(), Some("pt.wikipedia.org"));
    }

    #[test]
    fn wikipedia_rows_drop_blank_titles_and_encode_the_path() {
        let body = br#"{"query":{"search":[
            {"title":"  ","snippet":"x"},
            {"title":"AC/DC tour","snippet":"a <span class=\"searchmatch\">b</span> c"},
            {"title":"Plain"}]}}"#;
        let rows = Provider::Wikipedia.parse(body, "fr").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].url, "https://fr.wikipedia.org/wiki/AC%2FDC_tour");
        assert_eq!(rows[0].content, "a b c");
        assert_eq!(rows[1].url, "https://fr.wikipedia.org/wiki/Plain");
        assert_eq!(rows[1].content, "");
        assert!(Provider::Wikipedia.parse(br#"{"batchcomplete":true}"#, "en").is_err());
        assert!(Provider::Wikipedia.parse(b"not json", "en").is_err());
    }

    #[test]
    fn wikidata_rows_keep_only_item_ids_and_fall_back_to_the_id_as_label() {
        let body = br#"{"search":[
            {"id":"P31","label":"instance of"},
            {"id":"Q","label":"empty"},
            {"id":"q5","label":"lowercase"},
            {"id":"Q12x","label":"suffix"},
            {"id":"Q42"},
            {"id":"Q7","label":"seven","description":"a number"}]}"#;
        let rows = Provider::Wikidata.parse(body, "en").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].url, "https://www.wikidata.org/wiki/Q42");
        assert_eq!(rows[0].title, "Q42");
        assert_eq!(rows[0].content, "");
        assert_eq!(rows[1].title, "seven");
        assert_eq!(rows[1].content, "a number");
        assert!(Provider::Wikidata.parse(b"{}", "en").is_err());
    }

    #[test]
    fn mwmbl_rows_drop_unsafe_urls_and_blank_titles() {
        let body = br#"{"results":[
            {"url":"javascript:alert(1)","title":"js"},
            {"url":"ftp://example.org/a","title":"ftp"},
            {"url":"https://user:pw@example.org/a","title":"creds"},
            {"url":"not a url","title":"junk"},
            {"url":"https://example.org/blank","title":"   "},
            {"url":"http://example.org/ok","title":"ok"}]}"#;
        let rows = Provider::Mwmbl.parse(body, "en").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "http://example.org/ok");
        assert_eq!(rows[0].content, "");
    }
}
