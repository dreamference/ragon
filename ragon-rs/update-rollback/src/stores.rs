//! The stores that a rollback leaves in place, and the formats this version reads (§6 of the spec).
//!
//! The conversations and their indexes carry the format in the name of the file: `state_5.sqlite` is
//! format 5, and a newer version starts a file of its own. Every other database has the number that
//! SQLite keeps for its user, 0 when nobody ever wrote one. The accounts and the forge have no number, so
//! the fingerprint of their tables is compared ([`FORMS`]). A database that is not listed in [`KNOWN`]
//! is reported all the same, so that a version that does not know it refuses. The index of a repository's
//! code is not compared: it is made again from the code.

use crate::files::at;
use crate::{Result, os, schema};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Every store and the newest format that this version reads; it reads the older ones too.
const KNOWN: [(&str, u32); 12] = [
    ("agent_message_board", 1),
    ("documents", 1),
    ("goals", 1),
    ("images/db", 0),
    ("logs", 2),
    ("memories", 1),
    ("memories_v2", 1),
    ("monitor/health-history", 0),
    ("monitor/monitor", 0),
    ("queue", 1),
    ("state", 5),
    ("thread_history", 1),
];

/// The databases of the user of `ragon`, the indexes of their documents, and the history of a node.
const HOME: &str = ".ragon";
const DOCUMENTS: &str = ".ragon/docs";
const MONITOR: &str = ".local/share/dreamference/monitor/node";

/// The accounts have one entry for each table, index and trigger, because parts of the product add theirs
/// when they are first used: the nodes of one version differ. An older version does not know a new one.
const ACCOUNTS: (&str, &str) = ("accounts", ".local/share/dreamference/accounts/accounts.db");
/// Forgejo makes all of its tables at once, so they have one entry together. It is not named `forge`:
/// 0.9.12 reports that name without a form, and refuses an update to a version that lists forms for it.
const FORGE: (&str, &str) = (
    "forge/tables",
    ".local/share/dreamference/forge/data/data/forgejo.db",
);
/// The fingerprints of both that this version reads. Those of older versions stay in the list, because
/// an update finds such a store. tests/test_update_rollback_table_forms.py compares them with the product.
const FORMS: &str = include_str!("table_forms.json");

/// What this version reads, for the manifest of its generation.
pub fn known_stores() -> BTreeMap<String, Vec<String>> {
    let mut known: BTreeMap<String, Vec<String>> =
        serde_json::from_str(FORMS).expect("the list is part of this program");
    known.extend(KNOWN.iter().map(|(name, newest)| {
        let formats = (0..=*newest).map(|format| format.to_string());
        (name.to_string(), formats.collect())
    }));
    known
}

/// The stores below these home folders, and in these folders of image search. Of one that several files
/// hold, the newest number counts: an older file is what a newer version left behind. A store without a
/// number has every form that one of the home folders holds.
pub fn live(homes: &[PathBuf], images: &[PathBuf]) -> Result<BTreeMap<String, Vec<String>>> {
    let mut folders: Vec<(PathBuf, &str)> = Vec::new();
    for home in homes {
        for (folder, prefix) in [(HOME, ""), (DOCUMENTS, "documents"), (MONITOR, "monitor/")] {
            folders.push((home.join(folder), prefix));
        }
    }
    folders.extend(images.iter().map(|folder| (folder.clone(), "images/")));
    let mut found: BTreeMap<String, u32> = BTreeMap::new();
    for (folder, prefix) in folders {
        let items = match fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            items => items.map_err(|error| at(&folder, error))?,
        };
        for item in items {
            let path = item.map_err(|error| at(&folder, error))?.path();
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            let Some((stem, "sqlite" | "db")) = file.rsplit_once('.') else {
                continue;
            };
            let numbered = stem
                .rsplit_once('_')
                .and_then(|(name, number)| Some((name, number.parse().ok()?)))
                .filter(|_| prefix.is_empty());
            let (name, format) = match numbered {
                Some((name, format)) => (name.to_string(), format),
                None if prefix == "documents" => (prefix.into(), user_version(&path)?),
                None => (format!("{prefix}{stem}"), user_version(&path)?),
            };
            let newest = found.entry(name).or_default();
            *newest = format.max(*newest);
        }
    }
    let mut found: BTreeMap<String, Vec<String>> = found
        .into_iter()
        .map(|(name, format)| (name, vec![format.to_string()]))
        .collect();
    for home in homes {
        for (name, form) in by_tables(home)? {
            let forms = found.entry(name).or_default();
            if !forms.contains(&form) {
                forms.push(form);
            }
        }
    }
    Ok(found)
}

/// The fingerprints of the stores that have no number.
fn by_tables(home: &Path) -> Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for (store, file) in [ACCOUNTS, FORGE] {
        let file = home.join(file);
        match fs::symlink_metadata(&file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            data => data.map_err(|error| at(&file, error))?,
        };
        let tables = schema::definitions(&file)?;
        if store == ACCOUNTS.0 {
            found.extend(tables.iter().map(|table| {
                let name = format!("{store}/{}", table.0);
                (name, schema::fingerprint([table]))
            }));
        } else if !tables.is_empty() {
            found.push((store.into(), schema::fingerprint(&tables)));
        }
    }
    Ok(found)
}

/// The number at byte 60 of the file, where SQLite keeps it. An empty file is an empty database. What
/// is still in a write-ahead log is not seen: the one store that changes this number has none.
fn user_version(path: &Path) -> Result<u32> {
    let mut start = Vec::new();
    let file = os::open_foreign(path).map_err(|error| at(path, error))?;
    if !file.metadata().is_ok_and(|data| data.is_file()) {
        return Err(at(path, "is no plain file"));
    }
    file.take(64)
        .read_to_end(&mut start)
        .map_err(|error| at(path, error))?;
    if start.is_empty() {
        return Ok(0);
    }
    match start.get(60..64) {
        Some(number) if start.starts_with(b"SQLite format 3\0") => Ok(u32::from_be_bytes(
            number.try_into().expect("four bytes were asked for"),
        )),
        _ => Err(at(path, "is no database that this version can read")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database(path: &Path, version: u32) {
        let mut bytes = b"SQLite format 3\0".to_vec();
        bytes.resize(60, 0);
        bytes.extend(version.to_be_bytes());
        bytes.resize(4096, 0);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn formats(home: &Path) -> Vec<(String, Vec<String>)> {
        let (homes, images) = ([home.to_path_buf()], [home.join("images")]);
        live(&homes, &images).unwrap().into_iter().collect()
    }

    #[test]
    fn the_format_comes_from_the_name_or_from_the_file() {
        let home = tempfile::tempdir().unwrap();
        // A Mac's folder for temporary files is behind a link.
        let home = &home.path().canonicalize().unwrap();
        assert!(formats(home).is_empty());
        for name in ["state_4", "state_6", "memories_v2_1", "other"] {
            database(&home.join(HOME).join(format!("{name}.sqlite")), 7);
        }
        fs::write(home.join(HOME).join("state_6.sqlite-wal"), "log").unwrap();
        database(&home.join(DOCUMENTS).join("papers_2.db"), 1);
        fs::write(home.join(DOCUMENTS).join("empty.db"), "").unwrap();
        database(&home.join(MONITOR).join("monitor.sqlite"), 0);
        database(&home.join("images/db.sqlite"), 0);
        let is = |name: &str, format: &str| (name.to_string(), vec![format.to_string()]);
        assert_eq!(
            formats(home),
            [
                is("documents", "1"),
                is("images/db", "0"),
                is("memories_v2", "1"),
                is("monitor/monitor", "0"),
                is("other", "7"),
                is("state", "6"),
            ]
        );
        let known = known_stores();
        assert!(known["state"].contains(&"5".into()) && !known["state"].contains(&"6".into()));
        assert!(!known.contains_key("other"));
    }

    #[test]
    fn a_store_that_cannot_be_read_is_an_error() {
        let home = tempfile::tempdir().unwrap();
        let home = &home.path().canonicalize().unwrap();
        let file = home.join(DOCUMENTS).join("papers.db");
        fs::create_dir_all(home.join(DOCUMENTS)).unwrap();
        for bytes in ["torn".to_string(), "x".repeat(4096)] {
            fs::write(&file, bytes).unwrap();
            let why = live(std::slice::from_ref(home), &[]).unwrap_err();
            assert!(why.contains("papers.db"), "{why}");
        }
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        live(std::slice::from_ref(home), &[]).unwrap_err();
    }
}
