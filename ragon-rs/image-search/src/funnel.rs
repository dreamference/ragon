//! The funnel behind `POST /search` (the Linux service's `ImageSearchService`). Each stage degrades
//! rather than gates: no embedder means the first candidates go to ranking, no vision model means
//! the embedder's order stands, and a candidate whose thumbnail or full image cannot be fetched
//! drops out.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::fetch::{FULL_MAX_BYTES, FULL_TIMEOUT, Fetcher, THUMB_MAX_BYTES, THUMB_TIMEOUT};
use crate::phash::{hamming, phash_bytes};
use crate::store::Store;
use crate::upstream::{Candidate, Embedder, Searxng, VisionRanker};
use crate::{CANDIDATE_POOL_SIZE, MAX_RESULT_COUNT, PHASH_HAMMING_MAX, RANK_CANDIDATES, RESULT_COUNT, THUMB_EDGE_PIXELS};

pub const EMPTY_RESPONSE: &str = "No embeddable images were found for this search.";
pub const EMPTY_INSTRUCTIONS: &str = "Tell the user the image search came up empty.";
pub const INSTRUCTIONS_PREFIX: &str = "Write your answer to the user now, and include the following Markdown image lines in \
it VERBATIM -- copying them into the reply is what makes the images visible to the user. Do not merely acknowledge \
them, do not describe them instead, and never answer with just 'Done'.\n\n";
const WORKERS: usize = 8;

/// The tool's answer: markdown embeds and what the model is told to do with them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub response: String,
    pub instructions: String,
}

impl Answer {
    pub fn empty() -> Answer {
        Answer { response: EMPTY_RESPONSE.into(), instructions: EMPTY_INSTRUCTIONS.into() }
    }
}

/// A page title made safe between an embed's brackets: one line, no markdown bracket characters,
/// at most 120 characters, "image" when nothing is left.
pub fn alt_text(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if matches!(c, '\\' | '[' | ']' | '(' | ')' | '<' | '>') || (c as u32) < 0x20 || c as u32 == 0x7f { ' ' } else { c })
        .collect();
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = joined.chars().take(120).collect();
    let cut = cut.trim();
    if cut.is_empty() { "image".into() } else { cut.into() }
}

/// Interleaves per-query results by rank, drops repeated image URLs, keeps at most the pool.
pub fn round_robin(per_query: Vec<Vec<Candidate>>) -> Vec<Candidate> {
    let longest = per_query.iter().map(Vec::len).max().unwrap_or(0);
    let mut merged: Vec<Candidate> = Vec::new();
    for rank in 0..longest {
        for results in &per_query {
            let Some(c) = results.get(rank) else { continue };
            if !merged.iter().any(|m| m.image_url == c.image_url) {
                merged.push(c.clone());
            }
            if merged.len() >= CANDIDATE_POOL_SIZE {
                return merged;
            }
        }
    }
    merged
}

/// A thumbnail-sized JPEG for ranking; the original bytes when it does not decode.
pub fn shrink(payload: &[u8], quality: u8) -> Vec<u8> {
    let Ok(decoded) = image::load_from_memory(payload) else { return payload.to_vec() };
    let small = decoded.thumbnail(THUMB_EDGE_PIXELS, THUMB_EDGE_PIXELS).to_rgb8();
    let mut out = Vec::new();
    match image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality).encode_image(&small) {
        Ok(()) => out,
        Err(_) => payload.to_vec(),
    }
}

/// Runs `f` over `items` on up to [`WORKERS`] threads, results in input order.
fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let mut slots: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
    std::thread::scope(|scope| {
        let (tx, rx) = mpsc::channel();
        for _ in 0..WORKERS.min(items.len()) {
            let tx = tx.clone();
            let (next, f) = (&next, &f);
            scope.spawn(move || loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= items.len() {
                    break;
                }
                let _ = tx.send((i, f(&items[i])));
            });
        }
        drop(tx);
        for (i, r) in rx {
            slots[i] = Some(r);
        }
    });
    slots.into_iter().map(|s| s.expect("every item mapped")).collect()
}

pub struct ImageSearch {
    pub store: Arc<Store>,
    pub searxng: Searxng,
    pub embedder: Option<Box<dyn Embedder>>,
    pub ranker: Option<VisionRanker>,
    pub fetcher: Fetcher,
}

impl ImageSearch {
    /// The whole funnel for up to five queries; `count` is clamped to 1..=10.
    pub fn search(&self, queries: &[String], count: i64) -> Result<Answer, String> {
        let count = count.clamp(1, MAX_RESULT_COUNT) as usize;
        let mut entries = self.gather(queries)?;
        // A known source URL reuses its stored file and skips the network for that candidate, but
        // it is judged like the rest: an image kept for one query is not thereby relevant to the next.
        for cand in &mut entries {
            if let Some(cached) = self.store.lookup_source(&cand.image_url) {
                cand.file_id = Some(cached.file_id);
                if !cached.title.is_empty() {
                    cand.title = cached.title;
                }
            }
        }
        let winners = self.run_funnel(&queries.join("; "), entries, count);
        if winners.is_empty() {
            return Ok(Answer::empty());
        }
        let markdown = winners
            .iter()
            .map(|(id, title)| format!("![{}](/images/{id}.jpg)", alt_text(title)))
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(Answer { instructions: format!("{INSTRUCTIONS_PREFIX}{markdown}"), response: markdown })
    }

    fn gather(&self, queries: &[String]) -> Result<Vec<Candidate>, String> {
        let mut results = Vec::new();
        let mut first_error = None;
        for query in queries {
            match self.searxng.search_images(query) {
                Ok(candidates) => results.push(candidates),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        // A successful query with zero results still makes the search a success.
        if results.is_empty() && let Some(error) = first_error {
            return Err(error);
        }
        Ok(round_robin(results))
    }

    fn run_funnel(&self, query: &str, candidates: Vec<Candidate>, need: usize) -> Vec<(String, String)> {
        let thumbs = self.fetch_thumbnails(candidates);
        if thumbs.is_empty() {
            return Vec::new();
        }
        let rank_pool = RANK_CANDIDATES.max((need + 2).min(CANDIDATE_POOL_SIZE));
        let mut kept = collapse(self.prefilter(query, thumbs, rank_pool));
        kept.truncate(rank_pool);
        // The full downloads start now, while the model ranks; the unneeded are left to finish.
        let pending: Vec<Option<mpsc::Receiver<Option<Vec<u8>>>>> = kept
            .iter()
            .map(|(c, _)| {
                if c.file_id.is_some() {
                    return None;
                }
                let (tx, rx) = mpsc::channel();
                let (fetcher, url) = (self.fetcher.clone(), c.image_url.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(fetcher.fetch(&url, FULL_MAX_BYTES, FULL_TIMEOUT, &[]).ok());
                });
                Some(rx)
            })
            .collect();
        let order = match &self.ranker {
            Some(r) => r.rank(query, &kept.iter().map(|(_, t)| shrink(t, 80)).collect::<Vec<_>>()),
            None => (0..kept.len()).collect(),
        };
        self.persist_winners(&kept, &pending, order, need)
    }

    fn persist_winners(
        &self,
        kept: &[(Candidate, Vec<u8>)],
        pending: &[Option<mpsc::Receiver<Option<Vec<u8>>>>],
        order: Vec<usize>,
        need: usize,
    ) -> Vec<(String, String)> {
        let mut winners = Vec::new();
        for index in order {
            if winners.len() >= need {
                break;
            }
            let Some((cand, thumb)) = kept.get(index) else { continue };
            if let Some(id) = &cand.file_id {
                winners.push((id.clone(), cand.title.clone()));
                continue;
            }
            let Some(Ok(Some(payload))) = pending[index].as_ref().map(mpsc::Receiver::recv) else { continue };
            if let Ok(id) = self.store.persist(&cand.image_url, &payload, &cand.title, phash_bytes(thumb)) {
                winners.push((id, cand.title.clone()));
            }
        }
        winners
    }

    fn fetch_thumbnails(&self, candidates: Vec<Candidate>) -> Vec<(Candidate, Vec<u8>)> {
        let allow: Vec<String> = if self.searxng.host.is_empty() { Vec::new() } else { vec![self.searxng.host.clone()] };
        let fetched = parallel_map(&candidates, |cand| match &cand.file_id {
            Some(id) => std::fs::read(self.store.path(id)).ok().map(|p| shrink(&p, 85)),
            None => self.fetcher.fetch(&cand.thumb_url, THUMB_MAX_BYTES, THUMB_TIMEOUT, &allow).ok(),
        });
        candidates.into_iter().zip(fetched).filter_map(|(c, t)| t.map(|t| (c, t))).collect()
    }

    /// The embedder's best `keep`, or the first `keep` without one (or when it fails).
    fn prefilter(&self, query: &str, thumbs: Vec<(Candidate, Vec<u8>)>, keep: usize) -> Vec<(Candidate, Vec<u8>)> {
        let Some(embedder) = &self.embedder else { return thumbs.into_iter().take(keep).collect() };
        if thumbs.len() <= keep {
            return thumbs;
        }
        let payloads: Vec<Vec<u8>> = thumbs.iter().map(|(_, t)| t.clone()).collect();
        match embedder.score(query, &payloads) {
            Ok(scores) if scores.len() == thumbs.len() => {
                let mut ranked: Vec<(f32, usize)> = scores.into_iter().zip(0..).collect();
                // Stable on ties, as Python's sort is.
                // A NaN score ranks last (and keeps the order total).
                let key = |s: f32| if s.is_nan() { f32::NEG_INFINITY } else { s };
                ranked.sort_by(|a, b| key(b.0).total_cmp(&key(a.0)));
                let mut slots: Vec<Option<(Candidate, Vec<u8>)>> = thumbs.into_iter().map(Some).collect();
                ranked.into_iter().take(keep).filter_map(|(_, i)| slots[i].take()).collect()
            }
            _ => thumbs.into_iter().take(keep).collect(),
        }
    }
}

/// Collapses near duplicates to their first; an undecodable thumbnail is kept, unhashed.
pub fn collapse(thumbs: Vec<(Candidate, Vec<u8>)>) -> Vec<(Candidate, Vec<u8>)> {
    let mut kept = Vec::new();
    let mut hashes: Vec<Option<u64>> = Vec::new();
    for (cand, thumb) in thumbs {
        let hash = phash_bytes(&thumb);
        if let Some(h) = hash {
            if hashes.iter().flatten().any(|k| hamming(*k, h) <= PHASH_HAMMING_MAX) {
                continue;
            }
        }
        kept.push((cand, thumb));
        hashes.push(hash);
    }
    kept
}

/// The count a request asks for, read as the Linux service reads it (`int(count or 4)`).
pub fn requested_count(value: Option<&serde_json::Value>) -> i64 {
    use serde_json::Value;
    match value {
        Some(Value::Bool(true)) => 1,
        Some(Value::Number(n)) => match (n.as_i64(), n.as_f64()) {
            (Some(0), _) => RESULT_COUNT,
            (Some(i), _) => i,
            (None, Some(f)) if f.is_finite() && f.trunc() != 0.0 => f.trunc().clamp(i64::MIN as f64, i64::MAX as f64) as i64,
            _ => RESULT_COUNT,
        },
        Some(Value::String(s)) if !s.is_empty() => s.trim().parse::<i64>().unwrap_or(RESULT_COUNT),
        _ => RESULT_COUNT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cand(url: &str) -> Candidate {
        Candidate { image_url: url.into(), thumb_url: url.into(), title: "t".into(), file_id: None }
    }

    #[test]
    #[ignore = "bug #5968"]
    fn a_full_image_that_does_not_decode_is_not_a_winner() {
        let dir = tempfile::tempdir().unwrap();
        let search = ImageSearch {
            store: Arc::new(Store::open(dir.path()).unwrap()),
            searxng: Searxng::new("not-used"),
            embedder: None,
            ranker: None,
            fetcher: Fetcher::default(),
        };
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4).write_to(&mut encoded, image::ImageFormat::Png).unwrap();
        let good = encoded.into_inner();
        let broken = good[..12].to_vec();
        let bad_url = "https://example.test/broken.png";
        let good_url = "https://example.test/good.png";
        let kept = [(cand(bad_url), good.clone()), (cand(good_url), good.clone())];
        let pending = [broken, good].map(|payload| {
            let (send, receive) = mpsc::channel();
            send.send(Some(payload)).unwrap();
            Some(receive)
        });
        let winners = search.persist_winners(&kept, &pending, vec![0, 1], 1);
        assert_eq!(winners, vec![(crate::store::file_id(good_url), "t".into())]);
        assert!(search.store.lookup_source(bad_url).is_none());
    }

    #[test]
    fn alt_text_keeps_the_embed_closed() {
        assert_eq!(alt_text("a [red](x) <b>\nbike\\"), "a red x b bike");
        assert_eq!(alt_text("  "), "image");
        assert_eq!(alt_text(&"é".repeat(200)).chars().count(), 120);
    }

    #[test]
    fn round_robin_interleaves_dedupes_and_caps() {
        let a = vec![cand("1"), cand("2"), cand("3")];
        let b = vec![cand("2"), cand("4")];
        let urls: Vec<String> = round_robin(vec![a, b]).into_iter().map(|c| c.image_url).collect();
        assert_eq!(urls, ["1", "2", "4", "3"]);
        let many: Vec<Candidate> = (0..40).map(|i| cand(&i.to_string())).collect();
        assert_eq!(round_robin(vec![many]).len(), CANDIDATE_POOL_SIZE);
    }

    #[test]
    fn the_count_is_read_as_python_reads_it() {
        for (value, want) in [
            (json!(2), 2), (json!(0), 4), (json!(null), 4), (json!("3"), 3), (json!(" 7 "), 7),
            (json!("x"), 4), (json!(2.9), 2), (json!(true), 1), (json!(false), 4), (json!([1]), 4), (json!(""), 4),
        ] {
            assert_eq!(requested_count(Some(&value)), want, "{value}");
        }
        assert_eq!(requested_count(None), 4);
    }

    #[test]
    fn collapse_keeps_the_first_of_near_duplicates_and_undecodable_ones() {
        let png = |shade: u32| {
            let texture = |x: u32, y: u32| 20 + ((x * x + 3 * x * y + y * y / 2) % 160);
            let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 32, |x, y| {
                image::Rgb([(texture(x, y) + shade) as u8, (texture(y, x) + shade) as u8, 60])
            }));
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let kept = collapse(vec![(cand("a"), png(0)), (cand("b"), png(1)), (cand("c"), b"junk".to_vec())]);
        let urls: Vec<&str> = kept.iter().map(|(c, _)| c.image_url.as_str()).collect();
        assert_eq!(urls, ["a", "c"]);
    }

    #[test]
    fn a_nan_score_never_beats_a_real_one_in_the_prefilter() {
        struct Scores(Vec<f32>);
        impl Embedder for Scores {
            fn score(&self, _: &str, _: &[Vec<u8>]) -> Result<Vec<f32>, String> {
                Ok(self.0.clone())
            }
        }
        let search = ImageSearch {
            store: Arc::new(Store::open(&std::env::temp_dir().join(format!("funnel-nan-{}", std::process::id()))).unwrap()),
            searxng: Searxng::new("http://127.0.0.1:1"),
            embedder: Some(Box::new(Scores(vec![f32::NAN, 0.5, 0.9]))),
            ranker: None,
            fetcher: Fetcher::default(),
        };
        let thumbs: Vec<(Candidate, Vec<u8>)> = ["a", "b", "c"].iter().map(|u| (cand(u), Vec::new())).collect();
        let kept = search.prefilter("q", thumbs, 2);
        let urls: Vec<&str> = kept.iter().map(|(c, _)| c.image_url.as_str()).collect();
        assert_eq!(urls, ["c", "b"]);
    }

    #[test]
    fn shrink_bounds_the_edge_and_returns_undecodable_bytes_unchanged() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(THUMB_EDGE_PIXELS * 3, THUMB_EDGE_PIXELS).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let out = shrink(&png.into_inner(), 60);
        assert!(out.starts_with(b"\xff\xd8\xff"));
        let small = image::load_from_memory(&out).unwrap();
        assert!(small.width() <= THUMB_EDGE_PIXELS && small.height() <= THUMB_EDGE_PIXELS);
        assert_eq!(shrink(b"not an image", 60), b"not an image".to_vec());
    }

    #[test]
    fn parallel_map_keeps_input_order_and_handles_empty_input() {
        let items: Vec<usize> = (0..50).collect();
        assert_eq!(parallel_map(&items, |i| i * 2), (0..50).map(|i| i * 2).collect::<Vec<_>>());
        assert!(parallel_map(&[] as &[usize], |i| *i).is_empty());
    }
}
