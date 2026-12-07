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
        let records = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let list: Vec<Record> = serde_json::from_str(&text).map_err(|e| format!("store file: {e}"))?;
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
    pub fn put(&mut self, record: Record) -> Result<(), String> {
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
        write_private(path, text.as_bytes())
    }
}

/// Writes through a temporary file and a rename; the file is private to its owner.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}
