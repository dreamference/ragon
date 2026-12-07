//! The cross-origin carry-over gate's memory (`BU21`, §7.1, §8.2 pages 13-14).
//!
//! In the user's own browser the agent can read a signed-in page on one origin and then act on
//! another, which moves what it read across the boundary. This module keeps, per thread, the
//! bounded set of origins whose page content the thread has read, and answers which of them
//! differ from the origin an action is aimed at. The prompt itself is asked by
//! [`crate::origins::OriginGate::check_carry_over`]; nothing here asks or reads a page.

use crate::origins::ValidatedUrl;
use std::collections::{HashMap, HashSet, VecDeque};
use url::Url;

/// The most origins remembered per thread. Past this the thread is marked saturated and every
/// carry-over check for it refuses: an origin read is never silently forgotten (§7.1).
pub const MAX_READ_ORIGINS_PER_THREAD: usize = 512;
/// The most threads remembered; past this the least recently used is dropped, but its key is
/// kept as saturated so that thread's later actions refuse instead of passing unasked.
pub const MAX_CARRY_THREADS: usize = 256;
/// The most dropped thread keys remembered; past this every thread unknown to the table refuses.
const MAX_FORGOTTEN_THREADS: usize = 4096;

/// The key for a call that names no thread.
const NO_THREAD: &str = "";

/// What each thread has read.
#[derive(Debug, Default)]
pub struct ReadOrigins {
    threads: HashMap<String, VecDeque<String>>,
    recency: VecDeque<String>,
    /// Threads whose set reached the bound, or that were dropped for room.
    saturated: HashSet<String>,
    /// Every thread without an entry refuses: even the dropped-key list was full.
    table_saturated: bool,
    /// Count loopback and LAN origins as internet origins too. Only for fixtures that stand a
    /// whole web on one host; it adds prompts, never removes one.
    include_local: bool,
}

impl ReadOrigins {
    pub fn set_include_local(&mut self, include: bool) {
        self.include_local = include;
    }

    /// The origin of `target` when it takes part in carry-over, else `None`: an internet origin
    /// (or any web origin when `include_local`), never `file:`, `about:blank`, loopback or LAN.
    pub fn counted_origin<'a>(&self, target: &'a ValidatedUrl) -> Option<&'a str> {
        match target {
            ValidatedUrl::Internet { origin, .. } => Some(origin),
            ValidatedUrl::Loopback { origin, .. } | ValidatedUrl::Lan { origin, .. }
                if self.include_local =>
            {
                Some(origin)
            }
            _ => None,
        }
    }

    /// Note that `thread` has read the page at `target`.
    pub fn record(&mut self, thread: Option<&str>, target: &ValidatedUrl) {
        let Some(origin) = self.counted_origin(target).map(str::to_owned) else {
            return;
        };
        let key = thread.unwrap_or(NO_THREAD).to_owned();
        self.recency.retain(|t| *t != key);
        self.recency.push_back(key.clone());
        while self.recency.len() > MAX_CARRY_THREADS {
            if let Some(old) = self.recency.pop_front() {
                self.threads.remove(&old);
                if self.saturated.len() >= MAX_FORGOTTEN_THREADS {
                    self.table_saturated = true;
                } else {
                    self.saturated.insert(old);
                }
            }
        }
        let origins = self.threads.entry(key.clone()).or_default();
        if origins.contains(&origin) {
            return;
        }
        if origins.len() >= MAX_READ_ORIGINS_PER_THREAD {
            self.saturated.insert(key);
            return;
        }
        origins.push_back(origin);
    }

    /// `true` when what `thread` has read may be incomplete (its set is full, or it was dropped
    /// for room), so the carry-over gate cannot name every origin and must refuse.
    pub fn is_saturated(&self, thread: Option<&str>) -> bool {
        let key = thread.unwrap_or(NO_THREAD);
        self.saturated.contains(key) || (self.table_saturated && !self.threads.contains_key(key))
    }

    /// The origins `thread` has read that differ from `target_origin`, sorted, so the prompts
    /// come in the same order every time and carry no page text.
    pub fn sources(&self, thread: Option<&str>, target_origin: &str) -> Vec<String> {
        let mut sources: Vec<String> = self
            .threads
            .get(thread.unwrap_or(NO_THREAD))
            .map(|origins| {
                origins
                    .iter()
                    .filter(|origin| origin.as_str() != target_origin)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        sources.sort();
        sources
    }
}

/// `true` when `url` carries a non-empty query string (a bare `?` carries nothing).
pub fn has_query(url: &str) -> bool {
    Url::parse(url.trim())
        .ok()
        .and_then(|parsed| parsed.query().map(|query| !query.is_empty()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::origins::validate_navigation_url;

    fn url(raw: &str) -> ValidatedUrl {
        validate_navigation_url(raw).unwrap()
    }

    #[test]
    fn only_internet_origins_are_remembered_unless_local_is_included() {
        let mut reads = ReadOrigins::default();
        for raw in [
            "https://mail.test/inbox",
            "http://127.0.0.1:8000/",
            "http://192.168.1.2/",
            "file:///tmp/a.html",
            "about:blank",
        ] {
            reads.record(Some("t1"), &url(raw));
        }
        assert_eq!(
            reads.sources(Some("t1"), "https://shop.test"),
            vec!["https://mail.test".to_owned()]
        );
        reads.set_include_local(true);
        reads.record(Some("t1"), &url("http://127.0.0.1:8000/"));
        assert_eq!(reads.sources(Some("t1"), "https://shop.test").len(), 2);
    }

    #[test]
    fn sources_exclude_the_target_are_sorted_and_stay_per_thread() {
        let mut reads = ReadOrigins::default();
        reads.record(Some("t1"), &url("https://zeta.test/"));
        reads.record(Some("t1"), &url("https://alpha.test/x"));
        reads.record(Some("t1"), &url("https://alpha.test/y"));
        reads.record(Some("t2"), &url("https://other.test/"));
        assert_eq!(
            reads.sources(Some("t1"), "https://zeta.test"),
            vec!["https://alpha.test".to_owned()]
        );
        assert_eq!(
            reads.sources(Some("t1"), "https://new.test"),
            vec![
                "https://alpha.test".to_owned(),
                "https://zeta.test".to_owned()
            ]
        );
        assert_eq!(
            reads.sources(Some("t2"), "https://new.test"),
            vec!["https://other.test".to_owned()]
        );
        assert!(reads.sources(Some("t3"), "https://new.test").is_empty());
    }

    #[test]
    fn a_thread_that_fills_its_set_is_saturated_and_never_forgets_an_origin() {
        let mut reads = ReadOrigins::default();
        reads.record(Some("t"), &url("https://mail.test/inbox"));
        for index in 0..(MAX_READ_ORIGINS_PER_THREAD + 5) {
            reads.record(Some("t"), &url(&format!("https://site{index:03}.test/")));
        }
        assert!(reads.is_saturated(Some("t")));
        assert!(!reads.is_saturated(Some("other")));
        let sources = reads.sources(Some("t"), "https://x.test");
        assert_eq!(sources.len(), MAX_READ_ORIGINS_PER_THREAD);
        // The first origin read is still remembered; nothing was dropped to make room.
        assert!(sources.contains(&"https://mail.test".to_owned()));
    }

    #[test]
    fn a_thread_below_the_bound_is_not_saturated() {
        let mut reads = ReadOrigins::default();
        for index in 0..MAX_READ_ORIGINS_PER_THREAD {
            reads.record(Some("t"), &url(&format!("https://site{index:03}.test/")));
        }
        assert!(!reads.is_saturated(Some("t")));
        // Reading an origin already held adds nothing and saturates nothing.
        reads.record(Some("t"), &url("https://site000.test/again"));
        assert!(!reads.is_saturated(Some("t")));
    }

    #[test]
    fn a_dropped_thread_stays_saturated_so_it_cannot_act_unasked() {
        let mut reads = ReadOrigins::default();
        for index in 0..(MAX_CARRY_THREADS + 3) {
            reads.record(Some(&format!("t{index}")), &url("https://a.test/"));
        }
        assert!(reads.is_saturated(Some("t0")));
        assert!(reads.is_saturated(Some("t2")));
        assert!(!reads.is_saturated(Some("t3")));
        assert!(!reads.is_saturated(Some("never-seen")));
        // Returning after being dropped does not clear it.
        reads.record(Some("t0"), &url("https://a.test/"));
        assert!(reads.is_saturated(Some("t0")));
    }

    #[test]
    fn when_even_the_dropped_list_is_full_unknown_threads_refuse() {
        let mut reads = ReadOrigins::default();
        for index in 0..(MAX_CARRY_THREADS + MAX_FORGOTTEN_THREADS + 2) {
            reads.record(Some(&format!("t{index}")), &url("https://a.test/"));
        }
        assert!(reads.is_saturated(Some("never-seen")));
        let last = format!("t{}", MAX_CARRY_THREADS + MAX_FORGOTTEN_THREADS + 1);
        assert!(!reads.is_saturated(Some(&last)));
    }

    #[test]
    fn a_query_is_a_non_empty_query() {
        assert!(has_query("https://a.test/p?x=1"));
        assert!(has_query("https://a.test/?q"));
        assert!(!has_query("https://a.test/p"));
        assert!(!has_query("https://a.test/p?"));
        assert!(!has_query("https://a.test/p#frag?x=1"));
        assert!(!has_query("not a url"));
    }
}
