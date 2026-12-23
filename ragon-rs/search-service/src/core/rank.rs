use crate::{Category, RawResult};
use reqwest::Url;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(crate) struct Row {
    url: String,
    title: String,
    content: String,
    engine: &'static str,
    category: Category,
    engines: Vec<&'static str>,
    positions: Vec<usize>,
    score: f64,
    #[serde(rename = "publishedDate")]
    published: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thumbnail_src: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    img_src: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doi: Option<String>,
}

fn http(s: &str) -> Option<Url> {
    if s.len() > 8192 {
        return None;
    }
    let u = Url::parse(s).ok()?;
    (matches!(u.scheme(), "http" | "https")
        && u.has_host()
        && u.username().is_empty()
        && u.password().is_none())
    .then_some(u)
}

fn canonical(u: &Url) -> String {
    let host = u.host_str().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(host);
    let mut id = host.to_owned();
    if let Some(port) = u.port() {
        id.push_str(&format!(":{port}"));
    }
    id.push_str(u.path().trim_end_matches('/'));
    let keep: Vec<_> = u
        .query()
        .unwrap_or_default()
        .split('&')
        .filter(|pair| {
            let name = pair
                .split('=')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            !pair.is_empty()
                && !name.starts_with("utm_")
                && !matches!(name.as_str(), "fbclid" | "gclid" | "msockid")
        })
        .collect();
    if !keep.is_empty() {
        id.push('?');
        id.push_str(&keep.join("&"));
    }
    id
}

pub(crate) fn rank(groups: Vec<(&'static str, Vec<RawResult>)>) -> Vec<Row> {
    let mut rows = BTreeMap::new();
    for (id, hits) in groups {
        for (i, hit) in hits.into_iter().take(50).enumerate() {
            let Some(url) = http(&hit.url) else { continue };
            if hit.title.trim().is_empty() {
                continue;
            }
            let img_src = hit.img_src.filter(|s| http(s).is_some());
            if hit.category == Category::Images && img_src.is_none() {
                continue;
            }
            let key = (canonical(&url), img_src.clone().unwrap_or_default());
            let thumbnail = hit.thumbnail.filter(|s| http(s).is_some());
            let row = rows.entry(key).or_insert_with(|| Row {
                url: hit.url,
                title: hit.title.chars().take(384).collect(),
                content: String::new(),
                engine: id,
                category: hit.category,
                engines: vec![],
                positions: vec![],
                score: 0.0,
                published: None,
                thumbnail_src: None,
                img_src,
                author: None,
                doi: None,
            });
            // The first engine to report a page need not have the best description.
            if row.content.is_empty() {
                row.content = hit.content.chars().take(1200).collect();
            }
            row.published = row.published.take().or(hit.published);
            row.thumbnail_src = row.thumbnail_src.take().or(thumbnail);
            row.author = row.author.take().or(hit.author);
            row.doi = row.doi.take().or(hit.doi);
            if !row.engines.contains(&id) {
                row.engines.push(id);
                row.positions.push(i + 1);
                let weight = match id {
                    "mwmbl" => 0.6,
                    "gmx" | "searchch" => 0.5,
                    _ => 1.0,
                };
                row.score += weight / (i + 1) as f64;
            }
        }
    }
    let mut results: Vec<_> = rows.into_values().collect();
    results.sort_by(|a, b| b.score.total_cmp(&a.score));
    results.truncate(80);
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_results_keep_distinct_votes_and_positions() {
        let hit = |url| RawResult::new(url, "A result", "", "", Category::General);
        let rows = rank(vec![
            (
                "one",
                vec![hit("https://example.org/a"), hit("https://example.org/a")],
            ),
            (
                "two",
                vec![
                    hit("https://example.org/b"),
                    hit("https://example.org/a?utm_source=news#top"),
                ],
            ),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].url, "https://example.org/a");
        assert_eq!(rows[0].engines, ["one", "two"]);
        assert_eq!(rows[0].positions, [1, 2]);
        assert!(rows[0].score > rows[1].score);
    }

    fn hit(url: &str, title: &str) -> RawResult {
        RawResult::new(url, title, "", "", Category::General)
    }

    fn urls(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.url.as_str()).collect()
    }

    #[test]
    fn a_later_engine_fills_the_fields_the_first_one_left_empty() {
        let bare = hit("https://a.test/p", "A");
        let mut full = hit("https://a.test/p?utm_source=x", "A");
        full.content = "A description".into();
        full.published = Some("2024-05-01".into());
        full.author = Some("Someone".into());
        full.doi = Some("10.1/x".into());
        full.thumbnail = Some("https://i.test/t.png".into());
        let rows = rank(vec![("aaa", vec![bare]), ("bbb", vec![full])]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].engines, ["aaa", "bbb"]);
        assert_eq!(rows[0].content, "A description");
        assert_eq!(rows[0].published.as_deref(), Some("2024-05-01"));
        assert_eq!(rows[0].author.as_deref(), Some("Someone"));
        assert_eq!(rows[0].doi.as_deref(), Some("10.1/x"));
        assert_eq!(rows[0].thumbnail_src.as_deref(), Some("https://i.test/t.png"));
    }

    #[test]
    fn only_plain_http_urls_with_a_host_and_no_credentials_are_kept() {
        let rows = rank(vec![(
            "one",
            vec![
                hit("javascript:alert(1)", "x"),
                hit("ftp://example.org/f", "x"),
                hit("https://user:pw@example.org/a", "x"),
                hit("https://user@example.org/a", "x"),
                hit("not a url", "x"),
                hit(
                    &format!("https://example.org/{}", "a".repeat(8192)),
                    "too long",
                ),
                hit("http://example.org/ok", "x"),
            ],
        )]);
        assert_eq!(urls(&rows), ["http://example.org/ok"]);
    }

    #[test]
    fn a_blank_title_drops_the_hit_but_keeps_its_position_slot() {
        let rows = rank(vec![(
            "one",
            vec![
                hit("https://a.test/1", " \t"),
                hit("https://a.test/2", "Two"),
            ],
        )]);
        assert_eq!(urls(&rows), ["https://a.test/2"]);
        assert_eq!(rows[0].positions, [2]);
    }

    #[test]
    fn tracking_parameters_www_and_a_trailing_slash_do_not_split_a_result() {
        let rows = rank(vec![
            (
                "one",
                vec![hit(
                    "https://www.Example.org/a/?utm_medium=x&id=7&fbclid=1",
                    "A",
                )],
            ),
            ("two", vec![hit("https://example.org/a?id=7&GCLID=9", "A")]),
            ("three", vec![hit("https://example.org/a?id=8", "A")]),
        ]);
        assert_eq!(rows.len(), 2, "id=7 and id=8 stay distinct");
        let seven = rows
            .iter()
            .find(|r| r.engines.len() == 2)
            .expect("merged row");
        assert_eq!(seven.engines, ["one", "two"]);
    }

    #[test]
    fn a_non_default_port_is_part_of_the_identity() {
        let rows = rank(vec![(
            "one",
            vec![
                hit("https://example.org:8443/a", "A"),
                hit("https://example.org/a", "A"),
            ],
        )]);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn an_image_hit_needs_a_valid_image_url_and_two_images_of_one_page_stay_apart() {
        let image = |page: &str, src: &str| {
            let mut r = RawResult::new(page, "Pic", "", "", Category::Images);
            r.img_src = Some(src.into());
            r
        };
        let rows = rank(vec![(
            "one",
            vec![
                image("https://a.test/p", "javascript:x"),
                image("https://a.test/p", "https://i.test/1.png"),
                image("https://a.test/p", "https://i.test/2.png"),
                RawResult::new("https://a.test/p", "No source", "", "", Category::Images),
            ],
        )]);
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn a_bad_thumbnail_is_dropped_but_the_result_stays() {
        let mut r = hit("https://a.test/p", "A");
        r.thumbnail = Some("data:image/png;base64,AAAA".into());
        let rows = rank(vec![("one", vec![r])]);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].thumbnail_src.is_none());
    }

    #[test]
    fn scores_weight_the_slow_engines_down_and_only_the_first_fifty_hits_count() {
        let rows = rank(vec![
            ("mwmbl", vec![hit("https://a.test/1", "A")]),
            ("gmx", vec![hit("https://a.test/2", "B")]),
            ("full", vec![hit("https://a.test/3", "C")]),
        ]);
        assert_eq!(
            urls(&rows),
            ["https://a.test/3", "https://a.test/1", "https://a.test/2"]
        );
        assert!((rows[0].score - 1.0).abs() < 1e-9);
        assert!((rows[1].score - 0.6).abs() < 1e-9);
        assert!((rows[2].score - 0.5).abs() < 1e-9);
        let many: Vec<_> = (0..60)
            .map(|i| hit(&format!("https://a.test/{i}"), "T"))
            .collect();
        assert_eq!(rank(vec![("one", many)]).len(), 50);
    }

    #[test]
    fn long_text_is_cut_by_characters_not_bytes() {
        let mut r = hit("https://a.test/p", &"é".repeat(500));
        r.content = "世".repeat(2000);
        let rows = rank(vec![("one", vec![r])]);
        assert_eq!(rows[0].title.chars().count(), 384);
        assert_eq!(rows[0].content.chars().count(), 1200);
    }

    #[test]
    fn at_most_eighty_rows_come_back() {
        let groups = (0..3)
            .map(|g| {
                let id: &'static str = ["a", "b", "c"][g];
                (
                    id,
                    (0..50)
                        .map(|i| hit(&format!("https://{id}.test/{i}"), "T"))
                        .collect(),
                )
            })
            .collect();
        assert_eq!(rank(groups).len(), 80);
    }
}
