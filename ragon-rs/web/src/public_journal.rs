//! The revocation journal (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-30, PW-31): a file that holds,
//! for every internet session the node holds a refresh token for, that token until the primary has
//! confirmed its revocation, so a restart or a crash revokes the tokens of the sessions it ended
//! (sessions are in memory only: every restart ends them all).
//!
//! `revocations.jsonl` in the node's `web-public` state directory, mode 0600 in a 0700 directory.
//! One JSON object per line: `{"op":"add","key":..,"account":..,"refresh":..}` or
//! `{"op":"done","key":..}`; the key is the SHA-256 of the refresh token. The file holds secrets
//! the way the session store does in memory; it is never logged, never printed and never read by
//! any other component (`Debug` shows no content).
//!
//! Fail closed:
//! - a session whose refresh token cannot be made durable is not opened ([`Journal::add`] returns
//!   false and the service ends the session and revokes the token at once);
//! - the file is bounded ([`MAX_ENTRIES`]); a full journal refuses new sessions;
//! - an entry leaves the journal only when the primary confirmed the revocation; one that fails
//!   stays and is tried again at the next start and by the timer;
//! - a line that does not parse (a torn last line after a crash) is skipped, and the file is
//!   rewritten whole, atomically, at every open.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;
use serde_json::json;

use crate::auth::sha256_hex;
use crate::public_log::create_private_dir;

pub const FILE_NAME: &str = "revocations.jsonl";
/// Entries the journal holds: four times the session store's ceiling (the store's own queue bound).
pub const MAX_ENTRIES: usize = 40_000;
/// The most bytes read from the journal file on open (a full journal is far below this).
const MAX_FILE_BYTES: u64 = 32 << 20;

/// The key of a refresh token.
pub fn key_of_refresh(refresh: &str) -> String {
    sha256_hex(refresh)
}

/// A refresh token whose revocation is owed.
#[derive(Clone, PartialEq, Eq)]
pub struct Owed {
    pub account: String,
    pub refresh: String,
}

impl fmt::Debug for Owed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Owed(..)")
    }
}

pub trait Journal: Send + Sync + 'static {
    /// Records the token durably before the session is handed out. False: not recorded.
    fn add(&self, account: &str, refresh: &str) -> bool;
    /// The primary confirmed the revocation.
    fn done(&self, refresh: &str);
    /// Every token still owed, for the start-up recovery.
    fn owed(&self) -> Vec<Owed>;
}

struct State {
    file: File,
    live: BTreeMap<String, Owed>,
    lines: usize,
}

pub struct FileJournal {
    path: PathBuf,
    state: Mutex<State>,
}

impl fmt::Debug for FileJournal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileJournal(..)")
    }
}

fn private_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

fn parse_lines(text: &str) -> (BTreeMap<String, Owed>, usize) {
    let mut live = BTreeMap::new();
    let mut n = 0;
    for line in text.lines() {
        n += 1;
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let key = v.get("key").and_then(Value::as_str).unwrap_or_default();
        match v.get("op").and_then(Value::as_str) {
            Some("add") => {
                let (Some(account), Some(refresh)) = (v.get("account").and_then(Value::as_str), v.get("refresh").and_then(Value::as_str)) else { continue };
                if key == key_of_refresh(refresh) {
                    live.insert(key.to_string(), Owed { account: account.to_string(), refresh: refresh.to_string() });
                }
            }
            Some("done") => {
                live.remove(key);
            }
            _ => {}
        }
    }
    (live, n)
}

fn add_line(key: &str, o: &Owed) -> String {
    json!({ "op": "add", "key": key, "account": o.account, "refresh": o.refresh }).to_string()
}

impl FileJournal {
    /// Opens the journal in `dir` (created 0700), reads what is owed and rewrites the file with
    /// only that.
    pub fn open(dir: &Path) -> std::io::Result<FileJournal> {
        create_private_dir(dir)?;
        let path = dir.join(FILE_NAME);
        // One no-follow, bounded read of the file itself: a link swapped in after a name check is
        // refused, an oversized file is an error (never replaced by an empty one).
        let text = match crate::public_cert::read_input(&path, false, MAX_FILE_BYTES) {
            Ok((bytes, _)) => String::from_utf8(bytes).map_err(|_| std::io::Error::other("the revocation journal is not UTF-8"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            // A file that is there and cannot be read must not be replaced by an empty one.
            Err(e) => return Err(e),
        };
        let (live, _) = parse_lines(&text);
        let file = Self::rewrite(&path, &live)?;
        let lines = live.len();
        Ok(FileJournal { path, state: Mutex::new(State { file, live, lines }) })
    }

    /// The journal as one fresh file (written beside and renamed over), and it opened for appends.
    fn rewrite(path: &Path, live: &BTreeMap<String, Owed>) -> std::io::Result<File> {
        let staging = path.with_extension("tmp");
        let _ = std::fs::remove_file(&staging);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&staging)?;
        for (k, v) in live {
            writeln!(f, "{}", add_line(k, v))?;
        }
        f.sync_all()?;
        std::fs::rename(&staging, path)?;
        private_options().open(path)
    }
}

impl Journal for FileJournal {
    fn add(&self, account: &str, refresh: &str) -> bool {
        let key = key_of_refresh(refresh);
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.live.len() >= MAX_ENTRIES && !s.live.contains_key(&key) {
            return false;
        }
        let owed = Owed { account: account.to_string(), refresh: refresh.to_string() };
        if writeln!(s.file, "{}", add_line(&key, &owed)).is_err() || s.file.sync_data().is_err() {
            return false;
        }
        s.live.insert(key, owed);
        s.lines += 1;
        true
    }

    fn done(&self, refresh: &str) {
        let key = key_of_refresh(refresh);
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.live.remove(&key).is_none() {
            return;
        }
        // If this line is lost the token is revoked a second time at the next start: harmless.
        if writeln!(s.file, "{}", json!({ "op": "done", "key": key })).is_ok() {
            s.lines += 1;
        }
        if s.lines > 2 * s.live.len() + 1024 {
            if let Ok(f) = Self::rewrite(&self.path, &s.live) {
                s.file = f;
                s.lines = s.live.len();
            }
        }
    }

    fn owed(&self) -> Vec<Owed> {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).live.values().cloned().collect()
    }
}

/// The journal of tests and of a node without a state directory it can write: records in memory,
/// so a test can read what was owed; `fail` makes `add` refuse, to test the fail-closed path.
#[derive(Default)]
pub struct MemJournal {
    pub live: Mutex<BTreeMap<String, Owed>>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl Journal for MemJournal {
    fn add(&self, account: &str, refresh: &str) -> bool {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        self.live.lock().unwrap_or_else(|p| p.into_inner()).insert(key_of_refresh(refresh), Owed { account: account.to_string(), refresh: refresh.to_string() });
        true
    }
    fn done(&self, refresh: &str) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).remove(&key_of_refresh(refresh));
    }
    fn owed(&self) -> Vec<Owed> {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ragon-public-journal-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_token_is_owed_until_it_is_done_and_survives_a_reopen() {
        let d = dir("reopen");
        let j = FileJournal::open(&d).unwrap();
        assert!(j.add("amy", "r1"));
        assert!(j.add("bob", "r2"));
        j.done("r1");
        drop(j);
        let j = FileJournal::open(&d).unwrap();
        let owed = j.owed();
        assert_eq!(owed, vec![Owed { account: "bob".into(), refresh: "r2".into() }]);
        j.done("r2");
        drop(j);
        assert!(FileJournal::open(&d).unwrap().owed().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_file_and_directory_are_private() {
        let d = dir("mode");
        let j = FileJournal::open(&d).unwrap();
        assert!(j.add("amy", "r1"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.join(FILE_NAME)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        }
        assert_eq!(format!("{j:?}"), "FileJournal(..)");
        assert_eq!(format!("{:?}", j.owed()[0]), "Owed(..)");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_torn_or_forged_line_is_skipped_and_the_rest_kept() {
        let d = dir("torn");
        std::fs::create_dir_all(&d).unwrap();
        let good = add_line(&key_of_refresh("r1"), &Owed { account: "amy".into(), refresh: "r1".into() });
        let forged = json!({ "op": "add", "key": "00", "account": "x", "refresh": "r9" }).to_string();
        std::fs::write(d.join(FILE_NAME), format!("{good}\nnot json\n{forged}\n{{\"op\":\"add\",\"ke")).unwrap();
        let j = FileJournal::open(&d).unwrap();
        assert_eq!(j.owed().len(), 1, "forged key and torn line dropped");
        // Rewritten whole: only the good line remains.
        assert_eq!(std::fs::read_to_string(d.join(FILE_NAME)).unwrap().lines().count(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_full_journal_refuses_a_new_token_and_a_broken_one_fails_closed() {
        let d = dir("full");
        let j = FileJournal::open(&d).unwrap();
        {
            let mut s = j.state.lock().unwrap();
            for i in 0..MAX_ENTRIES {
                s.live.insert(format!("k{i}"), Owed { account: "a".into(), refresh: format!("r{i}") });
            }
        }
        assert!(!j.add("amy", "new"), "full");
        let _ = std::fs::remove_dir_all(&d);
        // A file that is a directory is refused at open, not replaced.
        let d = dir("dirfile");
        std::fs::create_dir_all(d.join(FILE_NAME)).unwrap();
        assert!(FileJournal::open(&d).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_file_is_compacted_when_done_lines_pile_up() {
        let d = dir("compact");
        let j = FileJournal::open(&d).unwrap();
        for i in 0..1100 {
            assert!(j.add("amy", &format!("r{i}")));
            j.done(&format!("r{i}"));
        }
        assert!(j.add("amy", "keep"));
        let lines = std::fs::read_to_string(d.join(FILE_NAME)).unwrap().lines().count();
        assert!(lines < 1100, "compacted, {lines} lines");
        drop(j);
        assert_eq!(FileJournal::open(&d).unwrap().owed().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_linked_or_oversized_journal_is_refused_and_left_alone() {
        let d = dir("hostile");
        std::fs::create_dir_all(&d).unwrap();
        // An oversized file is an error and is not replaced by an empty journal.
        std::fs::write(d.join(FILE_NAME), vec![b'x'; (MAX_FILE_BYTES + 1) as usize]).unwrap();
        assert!(FileJournal::open(&d).is_err());
        assert_eq!(std::fs::metadata(d.join(FILE_NAME)).unwrap().len(), MAX_FILE_BYTES + 1);
        std::fs::remove_file(d.join(FILE_NAME)).unwrap();
        // A link where the journal should be is refused at the open and its target is untouched.
        #[cfg(unix)]
        {
            std::fs::write(d.join("target"), b"{}\n").unwrap();
            std::os::unix::fs::symlink(d.join("target"), d.join(FILE_NAME)).unwrap();
            assert!(FileJournal::open(&d).is_err());
            assert_eq!(std::fs::read(d.join("target")).unwrap(), b"{}\n");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
