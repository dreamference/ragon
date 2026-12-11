//! The claim store. It holds the four fields of PW-15 and nothing else: the name, the box's public
//! address, the node's public key and the time of the last update. No account, e-mail, node id,
//! request address or traffic. A test reads the file and checks the field names.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub name: String,
    pub address: String,
    pub public_key: String,
    /// The signed time of the last update, in seconds since the epoch.
    pub updated: u64,
}

pub struct Store {
    path: Option<PathBuf>,
    records: BTreeMap<String, Record>,
}

impl Store {
    pub fn in_memory() -> Store {
        Store { path: None, records: BTreeMap::new() }
    }

    /// Opens (or starts) the store file. A file that does not parse is an error, never silently emptied.
    pub fn open(path: PathBuf) -> Result<Store, String> {
        let records = match read_private(&path, STORE_BYTES) {
            Ok(text) => {
                let mut list: Vec<Record> = serde_json::from_str(&text).map_err(|e| format!("store file: {e}"))?;
                for record in &mut list { record.public_key.make_ascii_lowercase(); }
                list.into_iter().map(|r| (r.name.clone(), r)).collect()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(format!("store file: {e}")),
        };
        Ok(Store { path: Some(path), records })
    }

    pub fn get(&self, name: &str) -> Option<&Record> {
        self.records.get(name)
    }

    pub fn all(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn count_key(&self, public_key: &str) -> usize {
        self.records.values().filter(|r| r.public_key == public_key).count()
    }

    /// Inserts or replaces a record and persists. On a write error the table is left as it was.
    pub fn put(&mut self, mut record: Record) -> Result<(), String> {
        record.public_key.make_ascii_lowercase();
        let old = self.records.insert(record.name.clone(), record.clone());
        if let Err(e) = self.persist() {
            match old {
                Some(o) => self.records.insert(o.name.clone(), o),
                None => self.records.remove(&record.name),
            };
            return Err(e);
        }
        Ok(())
    }

    pub fn remove(&mut self, name: &str) -> Result<Option<Record>, String> {
        let old = self.records.remove(name);
        if let Err(e) = self.persist() {
            if let Some(o) = old {
                self.records.insert(o.name.clone(), o);
            }
            return Err(e);
        }
        Ok(old)
    }

    fn persist(&self) -> Result<(), String> {
        let Some(path) = &self.path else { return Ok(()) };
        let list: Vec<&Record> = self.records.values().collect();
        let text = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
        if text.len() as u64 > STORE_BYTES { return Err("name store is full".into()); }
        write_private(path, text.as_bytes())
    }
}

const STORE_BYTES: u64 = 8 * 1024 * 1024;

pub(crate) fn private_options() -> std::fs::OpenOptions {
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(unix)] {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)] {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    opts
}

pub(crate) fn regular(file: &std::fs::File) -> std::io::Result<()> {
    let info = file.metadata()?;
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        if info.file_attributes() & 0x400 != 0 { return Err(std::io::Error::other("reparse point")); }
    }
    if !info.is_file() { return Err(std::io::Error::other("expected a regular file")); }
    Ok(())
}

pub(crate) fn read_private(path: &std::path::Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let file = private_options().read(true).open(path)?;
    regular(&file)?;
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit { return Err(std::io::Error::other("file is too large")); }
    Ok(text)
}

pub(crate) fn publish(path: &std::path::Path, bytes: &[u8], exclusive: bool) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if exclusive { tmp.persist_noclobber(path)?; } else { tmp.persist(path)?; }
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    Ok(())
}

pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    publish(path, bytes, false).map_err(|e| e.to_string())
}
