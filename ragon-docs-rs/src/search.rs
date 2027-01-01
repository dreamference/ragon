//! Hybrid search (spec §7.4): BM25 over two FTS5 tables plus exact dense similarity, merged by
//! weighted reciprocal-rank fusion.
//!
//! - Keyword: the query's words (English stop words dropped) against `chunks_fts`
//!   (`porter unicode61`), title weighted 2; its Chinese and Japanese runs as 3-character grams
//!   against `chunks_cjk` (`trigram`); the two rankings fused by plain RRF (§15.5).
//! - Meaning: the query embedded with `query: ` and compared by dot product with every chunk's
//!   unit vector (exact; 5 ms for 50k chunks of 768-d, §15.6).
//! - Fusion: RRF with k = 60, BM25 at `docs_bm25_weight` (0.25) of the dense ranking's weight.
//!
//! Every collection is searched (§14.2) unless the caller names one; lists from several
//! collections are merged by score before the fusion, so a collection's size does not decide its
//! share. Adjacent chunks of one document are merged in the results.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::collections::Collection;
use crate::embed::{from_blob, Embed, QUERY_PREFIX};
use crate::store::{self, is_cjk};

/// RRF's k.
pub const RRF_K: f64 = 60.0;
/// How deep each ranking is read.
pub const DEPTH: usize = 100;
/// Chunks one result may join (about 1,500 tokens).
pub const MERGE_MAX: usize = 3;
/// Results by default (§7.4).
pub const DEFAULT_K: usize = 8;

const STOP: &str = "a an the of to in on for and or is are was were be been being by with as at from that this these \
those it its what which who whom whose when where why how did does do done can could would should will shall may \
might must about into than then there their they them he she his her we our you your i me my not no yes if but so \
such any all some each per via vs also only more most less least very much many one two";

/// A query's words in any script (English stop words and one-letter words dropped), and its
/// Chinese and Japanese runs apart.
pub fn query_terms(query: &str) -> (Vec<String>, Vec<String>) {
    let stop: HashSet<&str> = STOP.split_whitespace().collect();
    let mut runs = Vec::new();
    let mut run = String::new();
    let mut rest = String::new();
    for c in query.chars() {
        if is_cjk(c) {
            run.push(c);
            rest.push(' ');
        } else {
            if !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
            rest.push(c);
        }
    }
    if !run.is_empty() {
        runs.push(run);
    }
    let lower = rest.to_lowercase();
    let mut words = Vec::new();
    for word in lower.split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() > 1 && !stop.contains(word) && !words.iter().any(|w| w == word) {
            words.push(word.to_string());
        }
    }
    (words, runs)
}

/// The trigrams of the CJK runs.
fn grams(runs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for run in runs {
        let chars: Vec<char> = run.chars().collect();
        for window in chars.windows(3) {
            let gram: String = window.iter().collect();
            if !out.contains(&gram) {
                out.push(gram);
            }
        }
    }
    out.sort();
    out
}

/// Plain or weighted RRF over rankings of keys, best first.
pub fn rrf<K: Clone + Eq + std::hash::Hash>(rankings: &[(&[K], f64)], top: usize) -> Vec<(K, f64)> {
    let mut score: HashMap<K, f64> = HashMap::new();
    let mut order: Vec<K> = Vec::new();
    for (ranking, weight) in rankings {
        for (rank, key) in ranking.iter().enumerate() {
            let entry = score.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                0.0
            });
            *entry += weight / (RRF_K + rank as f64 + 1.0);
        }
    }
    let mut out: Vec<(K, f64)> = order
        .into_iter()
        .map(|k| {
            let s = score[&k];
            (k, s)
        })
        .collect();
    out.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    out.truncate(top);
    out
}

/// Optional filters (§7.4).
#[derive(Debug, Clone, Default)]
pub struct Filters {
    pub collection: Option<String>,
    /// A glob over the document's path in its collection.
    pub path_glob: Option<String>,
    /// A file kind (`pdf`, `markdown`, …) or extension.
    pub kind: Option<String>,
    /// Documents modified at or after this time, Unix seconds.
    pub modified_after: Option<i64>,
}

/// A chunk, named across collections.
type Key = (usize, i64);

/// One result.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub collection: String,
    /// `collection:document`, what `read` takes.
    pub doc_id: String,
    pub path: String,
    pub rel: String,
    pub loc: String,
    /// The heading path of the passage's section, the subject of its message, the columns of
    /// its rows (empty when the document has none).
    pub heading: String,
    pub page: Option<u32>,
    pub line_first: Option<u32>,
    pub line_last: Option<u32>,
    pub score: f64,
    pub snippet: String,
    pub text: String,
    #[serde(skip)]
    pub chunk_ids: Vec<i64>,
}

/// What a search returns.
#[derive(Debug, Default, Serialize)]
pub struct Answer {
    pub hits: Vec<Hit>,
    /// Why the answer may be incomplete: no vectors yet, an index being built, a missing model.
    pub notes: Vec<String>,
}

/// A collection opened for searching, with its vectors loaded on first use.
pub struct Opened {
    pub collection: Collection,
    pub conn: Connection,
    vectors: Option<Vec<(i64, Vec<f32>)>>,
    stamp: (u64, i64, u64),
}

/// Size, time of change and (on unix) file number: another file in the same place differs.
fn stamp(path: &std::path::Path) -> (u64, i64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path)
            .map(|m| {
                let ns = m.mtime_nsec() + m.mtime() * 1_000_000_000;
                (m.size(), ns, m.ino())
            })
            .unwrap_or((0, 0, 0))
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path)
            .map(|m| {
                let ns = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as i64);
                (m.len(), ns, 0)
            })
            .unwrap_or((0, 0, 0))
    }
}

/// The collections to search, kept open between queries (the MCP server keeps one).
pub struct Searcher {
    opened: Vec<Opened>,
    /// Adjacent chunks of one document become one result (on by default; the evaluation turns it
    /// off to count chunks as Phase 0 did).
    pub merge_adjacent: bool,
    /// The collections whose database the last [`Searcher::refresh`] could not open, and why.
    unreadable: Vec<(String, String)>,
}

impl Default for Searcher {
    fn default() -> Self {
        Searcher {
            opened: Vec::new(),
            merge_adjacent: true,
            unreadable: Vec::new(),
        }
    }
}

impl Searcher {
    /// Opens the databases of `collections` that exist; a database rewritten since it was opened
    /// is reopened.
    pub fn refresh(&mut self, collections: &[Collection]) -> Result<()> {
        let mut kept = Vec::new();
        self.unreadable.clear();
        for collection in collections {
            let path = crate::config::db_path(&collection.name);
            if store::index_is_missing(&path)? {
                continue;
            }
            let now = stamp(&path);
            if let Some(index) = self
                .opened
                .iter()
                .position(|o| o.collection.name == collection.name && o.stamp == now)
            {
                let mut opened = self.opened.swap_remove(index);
                opened.collection = collection.clone();
                kept.push(opened);
                continue;
            }
            match store::open_ro(&path) {
                Ok(Some(conn)) => {
                    store::end_read(&conn); // kept: `search` holds it only while it reads
                    kept.push(Opened {
                        collection: collection.clone(),
                        conn,
                        vectors: None,
                        stamp: now,
                    })
                }
                Ok(None) => {}
                // One collection that cannot be read does not stop the search of the others.
                Err(e) => self
                    .unreadable
                    .push((collection.name.clone(), format!("{e:#}"))),
            }
        }
        self.opened = kept;
        Ok(())
    }

    pub fn opened(&self) -> &[Opened] {
        &self.opened
    }

    /// Searches every opened collection (or the one the filters name).
    pub fn search(
        &mut self,
        query: &str,
        k: usize,
        filters: &Filters,
        embedder: Option<&dyn Embed>,
        bm25_weight: f64,
    ) -> Result<Answer> {
        let mut answer = Answer::default();
        answer.notes.extend(
            self.unreadable
                .iter()
                .filter(|(name, _)| filters.collection.as_ref().is_none_or(|c| c == name))
                .map(|(_, why)| why.clone()),
        );
        let chosen = self.opened.iter_mut().enumerate().filter(|(_, opened)| {
            filters
                .collection
                .as_ref()
                .is_none_or(|c| *c == opened.collection.name)
        });
        let (words, runs) = query_terms(query);
        let words_query = words
            .iter()
            .map(|w| format!("\"{w}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        let grams_query = grams(&runs)
            .iter()
            .map(|g| format!("\"{}\"", g.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut chosen = chosen.peekable();
        // Keep the model call outside every database transaction.
        let query_vector = if chosen.peek().is_some() {
            embedder
                .map(|e| e.embed(&format!("{QUERY_PREFIX}{query}")))
                .transpose()?
        } else {
            None
        };
        let mut searched = false;
        let mut lexical = Vec::new();
        let mut trigram = Vec::new();
        let mut dense = Vec::new();
        let mut rows = HashMap::new();
        let mut missing = 0i64;
        for (i, opened) in chosen {
            let path = crate::config::db_path(&opened.collection.name);
            if let Err(e) = store::begin_read(&opened.conn, &path) {
                answer.notes.push(format!("{e:#}"));
                continue;
            }

            // Rank and read candidates from the same snapshot. Nothing from this collection
            // stays locked while another collection is opened or while their ranks are fused.
            let result = (|| -> Result<()> {
                let conn = &opened.conn;
                let allowed = allowed_docs(conn, filters)?;
                let keep = |doc| allowed.as_ref().is_none_or(|set| set.contains(&doc));
                let eligible = allowed.as_ref().map(serde_json::to_string).transpose()?;
                let keywords = |table, query: &str| -> Result<Vec<_>> {
                    if query.is_empty() {
                        return Ok(Vec::new());
                    }
                    Ok(bm25(conn, table, query, eligible.as_deref())?
                        .into_iter()
                        .map(|(id, score)| ((i, id), score))
                        .collect())
                };
                let words = keywords("chunks_fts", &words_query)?;
                let grams = keywords("chunks_cjk", &grams_query)?;
                let mut vectors = Vec::new();
                if let Some(q) = &query_vector {
                    if opened.vectors.is_none() {
                        opened.vectors = Some(load_vectors(conn, q.len())?);
                    }
                    let docs = chunk_docs_if(conn, allowed.is_some())?;
                    for (id, v) in opened.vectors.as_ref().unwrap() {
                        if docs.get(id).is_some_and(|doc| !keep(*doc)) {
                            continue;
                        }
                        let score: f32 = v.iter().zip(q).map(|(a, b)| a * b).sum();
                        vectors.push(((i, *id), score));
                    }
                    vectors
                        .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                    vectors.truncate(DEPTH);
                    missing += conn.query_row(
                        "SELECT count(*) FROM chunks WHERE vector IS NULL",
                        [],
                        |r| r.get::<_, i64>(0),
                    )?;
                }
                let ids: HashSet<_> = words
                    .iter()
                    .chain(&grams)
                    .map(|&((_, id), _)| id)
                    .chain(vectors.iter().map(|&((_, id), _)| id))
                    .collect();
                for id in ids {
                    if let Some(row) = candidate(conn, id)? {
                        rows.insert((i, id), row);
                    }
                }
                lexical.extend(words);
                trigram.extend(grams);
                dense.extend(vectors);
                Ok(())
            })();
            store::end_read(&opened.conn);
            result?;
            searched = true;
        }

        if !searched {
            if answer.notes.is_empty() {
                answer.notes.push(match &filters.collection {
                    Some(name) => format!("no indexed collection named `{name}`"),
                    None => "no collection has been indexed yet".to_string(),
                });
            }
            return Ok(answer);
        }
        lexical.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        trigram.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let lexical: Vec<Key> = lexical.into_iter().take(DEPTH).map(|(k, _)| k).collect();
        let trigram: Vec<Key> = trigram.into_iter().take(DEPTH).map(|(k, _)| k).collect();
        let keyword: Vec<Key> = match (lexical.is_empty(), trigram.is_empty()) {
            (_, true) => lexical,
            (true, false) => trigram,
            (false, false) => rrf(&[(&lexical[..], 1.0), (&trigram[..], 1.0)], DEPTH)
                .into_iter()
                .map(|(k, _)| k)
                .collect(),
        };

        if query_vector.is_none() {
            answer.notes.push("search by meaning is unavailable (the embedding model is not installed); keyword search only".to_string());
        } else if missing > 0 {
            answer.notes.push(format!(
                "{missing} chunks are not embedded yet: they are found by keyword only"
            ));
        }
        dense.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let dense: Vec<Key> = dense.into_iter().take(DEPTH).map(|(k, _)| k).collect();

        let fused = rrf(&[(&dense[..], 1.0), (&keyword[..], bm25_weight)], DEPTH);
        answer.hits = self.hits(&fused, k, &words, rows);
        Ok(answer)
    }

    /// Turns fused keys into results, adjacent chunks of one document merged.
    fn hits(
        &self,
        fused: &[(Key, f64)],
        k: usize,
        words: &[String],
        mut rows: HashMap<Key, Candidate>,
    ) -> Vec<Hit> {
        let mut out: Vec<(Hit, i64, i64, usize)> = Vec::new(); // hit, doc, ord range end, collection
        for &((i, id), score) in fused {
            // Merging looks only at what ranks before the k-th result.
            if out.len() >= k {
                break;
            }
            let opened = &self.opened[i];
            let Some(Candidate {
                doc,
                ord,
                loc,
                page,
                line_first,
                line_last,
                text,
                rel,
                heading,
            }) = rows.remove(&(i, id))
            else {
                continue;
            };
            // Adjacent to a result already taken: joined to it.
            let merge = self.merge_adjacent;
            if let Some(entry) = out.iter_mut().find(|(h, d, last, c)| {
                merge
                    && h.chunk_ids.len() < MERGE_MAX
                    && *c == i
                    && *d == doc
                    && (ord == *last + 1 || ord + 1 == first_ord(h, *last))
                    && crate::chunk::same_message(&h.loc, &loc)
            }) {
                let (hit, _, last, _) = entry;
                if ord == *last + 1 {
                    hit.text = join_overlapping(&hit.text, &text);
                    hit.loc = span(&hit.loc, &loc);
                    hit.line_last = line_last.or(hit.line_last);
                    *last = ord;
                } else {
                    hit.text = join_overlapping(&text, &hit.text);
                    hit.loc = span(&loc, &hit.loc);
                    hit.line_first = line_first.or(hit.line_first);
                    hit.page = page.or(hit.page);
                }
                hit.chunk_ids.push(id);
                continue;
            }
            if out.len() >= k {
                continue;
            }
            let root = &opened.collection.root;
            let hit = Hit {
                collection: opened.collection.name.clone(),
                doc_id: format!("{}:{doc}", opened.collection.name),
                path: root.join(&rel).to_string_lossy().into_owned(),
                rel,
                loc,
                heading,
                page,
                line_first,
                line_last,
                score,
                snippet: snippet(&text, words),
                text,
                chunk_ids: vec![id],
            };
            out.push((hit, doc, ord, i));
        }
        out.into_iter().map(|(h, ..)| h).collect()
    }
}

struct Candidate {
    doc: i64,
    ord: i64,
    loc: String,
    page: Option<u32>,
    line_first: Option<u32>,
    line_last: Option<u32>,
    text: String,
    rel: String,
    heading: String,
}

fn candidate(conn: &Connection, id: i64) -> Result<Option<Candidate>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.doc_id, c.ord, c.loc, c.page_first, c.line_first, c.line_last, c.text, d.path, c.heading
         FROM chunks c JOIN documents d ON d.id = c.doc_id
         WHERE c.id = ? AND d.status IN ('ok', 'refreshing')",
    )?;
    Ok(stmt
        .query_row([id], |r| {
            Ok(Candidate {
                doc: r.get(0)?,
                ord: r.get(1)?,
                loc: r.get(2)?,
                page: r.get(3)?,
                line_first: r.get(4)?,
                line_last: r.get(5)?,
                text: r.get(6)?,
                rel: r.get(7)?,
                heading: r.get(8)?,
            })
        })
        .optional()?)
}

/// The ord of a hit's first chunk, given its last and how many chunks it holds.
fn first_ord(hit: &Hit, last: i64) -> i64 {
    last - hit.chunk_ids.len() as i64 + 1
}

/// `a .. b` from two locators, collapsing the inner ends (one range when both are ranges).
fn span(first: &str, second: &str) -> String {
    let start = first.split(" .. ").next().unwrap_or(first);
    let end = second.rsplit(" .. ").next().unwrap_or(second);
    crate::chunk::join_locs(start, end)
}

/// Joins two consecutive chunks, dropping the overlap the second repeats.
pub fn join_overlapping(first: &str, second: &str) -> String {
    let lines: Vec<&str> = second.lines().collect();
    for take in (1..=lines.len().min(60)).rev() {
        let prefix = lines[..take].join("\n");
        if prefix.len() > 20 && first.ends_with(&prefix) {
            return format!("{first}\n{}", lines[take..].join("\n"));
        }
    }
    format!("{first}\n{second}")
}

fn bm25(
    conn: &Connection,
    table: &str,
    query: &str,
    eligible: Option<&str>,
) -> Result<Vec<(i64, f64)>> {
    // Bind the set as one value so large collections do not hit SQLite's parameter limit.
    let filter = if eligible.is_some() {
        " AND c.doc_id IN (SELECT value FROM json_each(?3))"
    } else {
        ""
    };
    let sql = format!(
        "SELECT f.rowid, bm25({table}, 2.0, 1.0, 1.0) AS s FROM {table} f
         JOIN chunks c ON c.id = f.rowid JOIN documents d ON d.id = c.doc_id
         WHERE d.status IN ('ok', 'refreshing') AND {table} MATCH ?1{filter} ORDER BY s LIMIT ?2"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = match eligible {
        Some(ids) => stmt.query(rusqlite::params![query, DEPTH as i64, ids])?,
        None => stmt.query(rusqlite::params![query, DEPTH as i64])?,
    };
    let mut ranked = Vec::new();
    while let Some(row) = rows.next()? {
        ranked.push((row.get(0)?, row.get(1)?));
    }
    Ok(ranked)
}

fn load_vectors(conn: &Connection, dim: usize) -> Result<Vec<(i64, Vec<f32>)>> {
    let mut stmt = conn.prepare("SELECT c.id, c.vector FROM chunks c JOIN documents d ON d.id = c.doc_id WHERE c.vector IS NOT NULL AND d.status IN ('ok', 'refreshing')")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
    Ok(rows
        .filter_map(|r| r.ok())
        .map(|(id, b)| (id, from_blob(&b)))
        .filter(|(_, v)| v.len() == dim)
        .collect())
}

fn chunk_docs_if(conn: &Connection, wanted: bool) -> Result<HashMap<i64, i64>> {
    if !wanted {
        return Ok(HashMap::new());
    }
    let mut stmt = conn.prepare("SELECT id, doc_id FROM chunks")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// The documents the filters allow, or None when there are no filters.
fn allowed_docs(conn: &Connection, filters: &Filters) -> Result<Option<HashSet<i64>>> {
    if filters.path_glob.is_none() && filters.kind.is_none() && filters.modified_after.is_none() {
        return Ok(None);
    }
    let glob = match &filters.path_glob {
        Some(pattern) => Some(globset::Glob::new(pattern)?.compile_matcher()),
        None => None,
    };
    let kind = filters
        .kind
        .as_ref()
        .map(|k| k.trim_start_matches('.').to_lowercase());
    let mut stmt = conn.prepare(
        "SELECT id, path, kind, mtime_ns FROM documents WHERE status IN ('ok', 'refreshing')",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut set = HashSet::new();
    for row in rows.flatten() {
        let (id, path, doc_kind, mtime_ns) = row;
        if glob.as_ref().is_some_and(|g| !g.is_match(&path)) {
            continue;
        }
        if let Some(kind) = &kind {
            let by_ext =
                crate::discover::Kind::of(&format!("x.{kind}")).map(|k| k.as_str().to_string());
            if doc_kind != *kind && by_ext.as_deref() != Some(doc_kind.as_str()) {
                continue;
            }
        }
        if filters
            .modified_after
            .is_some_and(|t| mtime_ns / 1_000_000_000 < t)
        {
            continue;
        }
        set.insert(id);
    }
    Ok(Some(set))
}

/// About 300 characters of `text` around the first query word it contains, whitespace collapsed.
pub fn snippet(text: &str, words: &[String]) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = flat.to_lowercase();
    let at = words
        .iter()
        .filter_map(|w| lower.find(w.as_str()))
        .min()
        .unwrap_or(0);
    // `lower` may differ in byte length from `flat` for a few scripts; fall back to the start.
    let at = if flat.is_char_boundary(at) && lower.len() == flat.len() {
        at
    } else {
        0
    };
    let start = flat[..at]
        .char_indices()
        .rev()
        .nth(120)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let mut out: String = flat[start..].chars().take(300).collect();
    if start + out.len() < flat.len() {
        out.push('…');
    }
    if start > 0 {
        out.insert(0, '…');
    }
    out
}

/// Opens the collections to search: every enabled one in `docs.toml`.
pub fn collections() -> Result<Vec<Collection>> {
    Ok(crate::collections::DocsToml::load()?
        .enabled()
        .cloned()
        .collect())
}

/// The absolute path of a document of a collection.
pub fn document_path(collection: &Collection, rel: &str) -> PathBuf {
    collection.root.join(rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terms_split_words_and_cjk_runs() {
        let (words, runs) = query_terms("What is the notice period in the Acme 合同期限 contract?");
        assert_eq!(words, ["notice", "period", "acme", "contract"]);
        assert_eq!(runs, ["合同期限"]);
        assert_eq!(grams(&runs), ["合同期", "同期限"]);
        let (words, _) = query_terms("Как работает фотосинтез");
        assert_eq!(words, ["как", "работает", "фотосинтез"]);
    }

    #[test]
    fn weighted_fusion_keeps_the_dense_order_unless_keywords_agree() {
        let dense = [1, 2, 3, 4];
        let keyword = [4, 9];
        let fused: Vec<i32> = rrf(&[(&dense[..], 1.0), (&keyword[..], 0.25)], 10)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        // A keyword-only hit stays below every dense hit at a quarter weight…
        assert_eq!(fused.last(), Some(&9));
        let equal: Vec<i32> = rrf(&[(&dense[..], 1.0), (&keyword[..], 1.0)], 10)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        // …and with equal weights it passes the dense tail.
        assert!(
            equal.iter().position(|k| *k == 9) < equal.iter().position(|k| *k == 3),
            "{equal:?}"
        );
    }

    #[test]
    fn filtered_keyword_hit_below_cutoff() -> Result<()> {
        use crate::chunk::Chunk;

        let dir = tempfile::tempdir()?;
        let db = dir.path().join("manuals.db");
        let mut conn = store::open_rw(&db)?;
        // This scratch database needs no durable writes while seeding the fixture.
        conn.pragma_update(None, "synchronous", "OFF")?;
        let wanted = "wanted/notes.txt";
        for id in 1..=1001i64 {
            let eligible = id == 1001;
            let path = if eligible {
                wanted.to_string()
            } else {
                format!("other/quartz-{id}.txt")
            };
            let (title, text) = if eligible {
                ("Notes", "Background observations. ".repeat(20) + "quartz")
            } else {
                ("Quartz", "quartz quartz quartz quartz".to_string())
            };
            conn.execute(
                "INSERT INTO documents(id, path, kind, size, mtime_ns, status, title)
                 VALUES (?1, ?2, 'text', 100, 1, 'ok', ?3)",
                rusqlite::params![id, path, title],
            )?;
            store::replace_chunks(
                &mut conn,
                id,
                title,
                &[Chunk {
                    loc: "lines 1-1".into(),
                    page_first: None,
                    page_last: None,
                    line_first: Some(1),
                    line_last: Some(1),
                    heading: String::new(),
                    text,
                }],
            )?;
        }
        let mut searcher = Searcher {
            opened: vec![Opened {
                collection: Collection::new("manuals", dir.path().into()),
                conn: store::open_ro(&db)?.expect("indexed collection"),
                vectors: None,
                stamp: stamp(&db),
            }],
            ..Searcher::default()
        };
        let filtered = searcher.search(
            "quartz",
            5,
            &Filters {
                path_glob: Some("wanted/**".into()),
                ..Filters::default()
            },
            None,
            1.0,
        )?;
        let paths: Vec<_> = filtered.hits.iter().map(|hit| hit.rel.as_str()).collect();
        assert_eq!(
            paths,
            [wanted],
            "keyword search omitted its only eligible hit"
        );
        Ok(())
    }

    #[test]
    fn pinned_model_ranks_the_relevant_page_first() -> Result<()> {
        use crate::embed::{ModelTokenizer, OnnxEmbedder};
        use crate::extract::{Event, Extracted, Unit};
        use std::io::Write;

        let (Some(model), Some(lib)) = (
            std::env::var_os("RAGON_DOCS_MODEL_DIR").map(PathBuf::from),
            std::env::var_os("RAGON_DOCS_LIB_DIR").map(PathBuf::from),
        ) else {
            eprintln!("skipped: set RAGON_DOCS_MODEL_DIR and RAGON_DOCS_LIB_DIR");
            return Ok(());
        };
        let embedder = OnnxEmbedder::load(&model, &lib, 2)?;
        let tokenizer = ModelTokenizer::load(&model)?;
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("manuals.db");
        let events = dir.path().join("extract.jsonl");
        let mut output = std::fs::File::create(&events)?;
        let conn = store::open_rw(&db)?;
        for (page, path, text) in [
            (
                1,
                "manual-a.pdf",
                "Prune rose bushes in late winter. Cut dead stems above an outward-facing bud.",
            ),
            (
                2,
                "manual-b.pdf",
                "To change a flat tyre, loosen the lug nuts, jack up the vehicle and fit the spare wheel.",
            ),
        ] {
            conn.execute(
                "INSERT INTO documents(id, path, kind, size, mtime_ns, status, title) VALUES (?1, ?2, 'pdf', 100, 1, 'pending', '')",
                rusqlite::params![page, path],
            )?;
            serde_json::to_writer(
                &mut output,
                &Event::Done {
                    id: i64::from(page),
                    result: Extracted {
                        pages: Some(page),
                        units: vec![Unit {
                            loc: format!("p.{page}"),
                            page: Some(page),
                            line_first: None,
                            line_last: None,
                            heading: String::new(),
                            group: None,
                            text: text.into(),
                        }],
                        ..Extracted::default()
                    },
                },
            )?;
            writeln!(output)?;
        }
        drop(conn);
        drop(output);
        assert_eq!(
            crate::index::index_worker(
                "manuals",
                &db,
                &events,
                &embedder,
                &tokenizer,
                &mut Vec::new()
            )?,
            (2, 2)
        );
        let mut searcher = Searcher {
            opened: vec![Opened {
                collection: Collection::new("manuals", dir.path().into()),
                conn: store::open_ro(&db)?.expect("indexed collection"),
                vectors: None,
                stamp: stamp(&db),
            }],
            ..Searcher::default()
        };
        let query = "Replacing punctured tires";
        let filters = Filters::default();
        let weight = crate::config::Settings::default().bm25_weight;
        assert!(searcher
            .search(query, 1, &filters, None, weight)?
            .hits
            .is_empty());
        let answer = searcher.search(query, 1, &filters, Some(&embedder), weight)?;
        let hit = answer.hits.first().expect("expected a semantic match");
        assert_eq!((hit.rel.as_str(), hit.page), ("manual-b.pdf", Some(2)));
        Ok(())
    }

    #[test]
    fn overlap_is_dropped_when_chunks_are_joined() {
        let a = "one\ntwo\nthe shared tail line here";
        let b = "the shared tail line here\nthree";
        assert_eq!(
            join_overlapping(a, b),
            "one\ntwo\nthe shared tail line here\nthree"
        );
        assert_eq!(span("p.1", "p.2"), "p.1 .. p.2");
        assert_eq!(span("p.1 .. p.2", "p.2 .. p.3"), "p.1 .. p.3");
        assert_eq!(span("lines 1-40", "lines 35-80"), "lines 1-80");
    }

    #[test]
    fn a_snippet_is_centred_on_a_query_word() {
        let text = format!(
            "{} the notice period is ninety days {}",
            "x ".repeat(200),
            "y ".repeat(200)
        );
        let s = snippet(&text, &["notice".to_string()]);
        assert!(s.contains("notice period is ninety days"), "{s}");
        assert!(s.chars().count() <= 302);
    }

    #[test]
    fn filtered_keyword_hit_below_the_ranking_cutoff() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = store::open_rw(&dir.path().join("docs.db")).unwrap();
        let tx = conn.transaction().unwrap();
        let distractors = DEPTH * 10;
        for i in 0..=distractors {
            let (path, title, body) = if i < distractors {
                (
                    format!("discard/{i}.txt"),
                    "quartz 石英矿",
                    "quartz quartz quartz 石英矿 石英矿 石英矿".to_string(),
                )
            } else {
                (
                    "wanted/report.txt".to_string(),
                    "Report",
                    format!("quartz 石英矿 {}", "unrelated material ".repeat(100)),
                )
            };
            let id = (i + 1) as i64;
            tx.execute(
                "INSERT INTO documents(id, path, title, kind, size, mtime_ns, status)
                 VALUES (?, ?, ?, 'text', 1, 0, 'ok')",
                rusqlite::params![id, path, title],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO chunks(id, doc_id, ord, loc, heading, text)
                 VALUES (?1, ?1, 0, 'lines 1-1', '', ?2)",
                rusqlite::params![id, body],
            )
            .unwrap();
            for table in ["chunks_fts", "chunks_cjk"] {
                tx.execute(
                    &format!(
                        "INSERT INTO {table}(rowid, title, heading, text) VALUES (?, ?, '', ?)"
                    ),
                    rusqlite::params![id, title, body],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
        let mut searcher = Searcher {
            opened: vec![Opened {
                collection: Collection::new("documents", dir.path().to_path_buf()),
                conn,
                vectors: None,
                stamp: (0, 0, 0),
            }],
            ..Searcher::default()
        };
        let filters = Filters {
            path_glob: Some("wanted/**".into()),
            ..Filters::default()
        };
        for query in ["quartz", "石英矿"] {
            let answer = searcher.search(query, 3, &filters, None, 0.25).unwrap();
            assert_eq!(answer.hits.len(), 1, "{query}");
            assert_eq!(answer.hits[0].rel, "wanted/report.txt");
        }
    }

    #[test]
    fn document_filters_match_globs_extensions_kinds_and_modification_times() {
        let dir = tempfile::tempdir().unwrap();
        let conn = store::open_rw(&dir.path().join("c.db")).unwrap();
        conn.execute(
            "INSERT INTO documents(id, path, kind, size, mtime_ns, status, title) VALUES
             (1, 'contracts/acme.pdf', 'pdf', 10, 2000000000000, 'ok', 'Acme'),
             (2, 'notes/todo.md', 'markdown', 10, 500000000000, 'ok', 'Todo'),
             (3, 'contracts/bad.pdf', 'pdf', 10, 3000000000000, 'failed: x', 'Bad')",
            [],
        )
        .unwrap();

        assert!(allowed_docs(&conn, &Filters::default()).unwrap().is_none());

        let by_glob = allowed_docs(
            &conn,
            &Filters {
                path_glob: Some("contracts/**".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(by_glob, HashSet::from([1]));

        let by_ext = allowed_docs(
            &conn,
            &Filters {
                kind: Some(".md".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(by_ext, HashSet::from([2]));

        let by_time = allowed_docs(
            &conn,
            &Filters {
                modified_after: Some(1000),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(by_time, HashSet::from([1]));
    }
}
