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
            let row = rows.entry(key).or_insert_with(|| Row {
                url: hit.url,
                title: hit.title.chars().take(384).collect(),
                content: hit.content.chars().take(1200).collect(),
                engine: id,
                category: hit.category,
                engines: vec![],
                positions: vec![],
                score: 0.0,
                published: hit.published,
                thumbnail_src: hit.thumbnail.filter(|s| http(s).is_some()),
                img_src,
                author: hit.author,
                doi: hit.doi,
            });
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
}
