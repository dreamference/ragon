//! Send snapshots from the node's adopted flat folders, using the service's per-file record.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

const RECORD: &str = ".ragon-model.tsv";
const ORIGIN: &str = ".ragon-model-origin.tsv";
const LIMIT: u64 = 8 << 20;
const MAX_BYTES: u64 = 1 << 44;
pub const HELLO: &str = "RAGON-MODEL-SYNC 2";

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn component(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 200
        && !name.ends_with(['.', ' '])
        && name
            .bytes()
            .all(|b| (32..127).contains(&b) && !b"/\\:*?\"<>|".contains(&b))
        && !matches!(
            stem.as_str(),
            "NUL" | "CON" | "PRN" | "AUX" | "CONOUT$" | "CONIN$"
        )
        && !(stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

fn hash_name(name: &str) -> bool {
    matches!(name.len(), 40 | 64)
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Member {
    pub path: String,
    pub hash: String,
    pub size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub repo: String,
    pub revision: String,
    pub snapshot: String,
    pub files: Vec<Member>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Inventory {
    pub folders: Vec<Snapshot>,
}

impl Inventory {
    pub fn validate(&self, wanted: &[(String, String)]) -> io::Result<()> {
        if self.folders.len() != wanted.len() || wanted.is_empty() {
            return Err(invalid("incomplete set of model folders"));
        }
        let mut repos = BTreeSet::new();
        let mut sizes = BTreeMap::new();
        let mut total = 0u64;
        for folder in &self.folders {
            if !wanted
                .iter()
                .any(|(r, v)| r == &folder.repo && v == &folder.revision)
                || !repos.insert(&folder.repo)
                || folder.repo.split('/').count() != 2
                || !folder.repo.split('/').all(component)
                || !component(&folder.revision)
                || !component(&folder.snapshot)
                || (folder.revision.len() == 40
                    && hash_name(&folder.revision)
                    && folder.snapshot != folder.revision)
                || folder.files.is_empty()
                || (folder.snapshot != folder.revision
                    && !(folder.snapshot.len() == 40 && hash_name(&folder.snapshot)))
            {
                return Err(invalid("unexpected repository or snapshot"));
            }
            let mut files = BTreeSet::new();
            for entry in &folder.files {
                if !entry.path.split('/').all(component)
                    || entry.path.split('/').next().is_some_and(|p| {
                        p.eq_ignore_ascii_case(RECORD) || p.eq_ignore_ascii_case(ORIGIN)
                    })
                    || !files.insert(entry.path.to_ascii_lowercase())
                    || !hash_name(&entry.hash)
                    || sizes
                        .insert(&entry.hash, entry.size)
                        .is_some_and(|s| s != entry.size)
                {
                    return Err(invalid("invalid or duplicate model file"));
                }
                total = total
                    .checked_add(entry.size)
                    .filter(|n| *n <= MAX_BYTES)
                    .ok_or_else(|| invalid("model exceeds size limit"))?;
            }
            for path in &files {
                if path
                    .match_indices('/')
                    .any(|(end, _)| files.contains(&path[..end]))
                {
                    return Err(invalid("a model file is also a directory"));
                }
            }
        }
        Ok(())
    }
}

pub struct Source {
    pub inventory: Inventory,
    blobs: BTreeMap<String, (PathBuf, u64)>,
}

fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid("reparse point in adopted model"));
        }
    }
    if meta.is_symlink() {
        return Err(invalid("link in adopted model"));
    }
    Ok(meta)
}

impl Source {
    /// Only files named by the service at adoption can leave the flat store.
    pub fn adopted(models: &Path, wanted: &[(String, String)]) -> io::Result<Self> {
        let mut folders = Vec::new();
        let mut blobs = BTreeMap::new();
        plain(models)?;
        for (repo, revision) in wanted {
            let (_, flat) = repo
                .split_once('/')
                .filter(|(owner, flat)| component(owner) && component(flat))
                .ok_or_else(|| invalid("invalid registry repository"))?;
            let dir = models.join(flat);
            plain(&dir)?;
            let record = dir.join(RECORD);
            let meta = plain(&record)?;
            if !meta.is_file() || meta.len() > LIMIT {
                return Err(invalid("invalid adopted model record"));
            }
            let text = fs::read_to_string(record)?;
            let mut lines = text.lines();
            if lines.next().and_then(|line| line.split_once('\t')) != Some((repo, revision)) {
                return Err(invalid(
                    "adopted model origin or revision differs from the registry",
                ));
            }
            let mut resolved = None;
            let mut files = Vec::new();
            for line in lines {
                let mut fields = line.split('\t');
                let (Some(name), Some(hash), Some(size), None) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                else {
                    return Err(invalid("invalid adopted file record"));
                };
                let size: u64 = size.parse().map_err(|_| invalid("invalid recorded size"))?;
                let mut path = dir.clone();
                for part in name.split('/') {
                    if !component(part) {
                        return Err(invalid("invalid adopted path"));
                    }
                    path.push(part);
                    plain(&path)?;
                }
                let meta = plain(&path)?;
                if !meta.is_file() || meta.len() != size {
                    return Err(invalid("adopted file differs from its record"));
                }
                if name == ORIGIN {
                    if size > 1024 || !hash_name(hash) || resolved.is_some() {
                        return Err(invalid("invalid adopted origin record"));
                    }
                    let mut data = Vec::new();
                    copy_verified(File::open(&path)?, &mut data, hash, size)?;
                    let text = std::str::from_utf8(&data)
                        .map_err(|_| invalid("invalid origin encoding"))?;
                    let mut origin = text.trim_end_matches('\n').split('\t');
                    if origin.next() != Some(repo) || origin.next() != Some(revision) {
                        return Err(invalid("origin record belongs to a different snapshot"));
                    }
                    let commit = origin
                        .next()
                        .filter(|s| s.len() == 40 && hash_name(s))
                        .ok_or_else(|| invalid("invalid origin commit"))?;
                    if origin.next().is_some() {
                        return Err(invalid("invalid origin fields"));
                    }
                    resolved = Some(commit.to_owned());
                    continue;
                }
                files.push(Member {
                    path: name.into(),
                    hash: hash.into(),
                    size,
                });
                blobs.entry(hash.to_owned()).or_insert((path, size));
            }
            folders.push(Snapshot {
                repo: repo.clone(),
                revision: revision.clone(),
                snapshot: resolved.unwrap_or_else(|| revision.clone()),
                files,
            });
        }
        let inventory = Inventory { folders };
        inventory.validate(wanted)?;
        Ok(Self { inventory, blobs })
    }

    /// The peer asks only for digests that did not survive an earlier transfer.
    pub fn send(&self, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<()> {
        if read_line(input, 128)? != HELLO.as_bytes() {
            return Err(invalid("peer does not support resumable model sync"));
        }
        let manifest = serde_json::to_vec(&self.inventory)?;
        if manifest.len() as u64 >= LIMIT {
            return Err(invalid("model manifest exceeds size limit"));
        }
        output.write_all(&manifest)?;
        output.write_all(b"\n")?;
        output.flush()?;
        let missing: Vec<String> = serde_json::from_slice(&read_line(input, LIMIT)?)?;
        let mut sent = BTreeSet::new();
        for hash in &missing {
            let (path, size) = self
                .blobs
                .get(hash)
                .ok_or_else(|| invalid("peer requested an unknown blob"))?;
            if !sent.insert(hash) {
                return Err(invalid("peer requested a blob twice"));
            }
            copy_verified(File::open(path)?, &mut *output, hash, *size)?;
        }
        output.write_all(b"COMMIT\n")?;
        output.flush()
    }

    pub fn verify(&self) -> io::Result<()> {
        for (hash, (path, size)) in &self.blobs {
            copy_verified(File::open(path)?, io::sink(), hash, *size)?;
        }
        Ok(())
    }

    /// The cache-shaped tar accepted by the original Linux and Windows receivers.
    pub fn archive(&self, output: impl Write) -> io::Result<()> {
        self.write_archive(output, false)
    }

    /// The existing adopter records each snapshot file and its digest, including this
    /// small origin record when a tag resolves to a commit. It stays in the flat store.
    pub fn adoption_archive(&self, output: impl Write) -> io::Result<()> {
        self.write_archive(output, true)
    }

    fn write_archive(&self, output: impl Write, adoption: bool) -> io::Result<()> {
        let mut tar = tar::Builder::new(output);
        for folder in &self.inventory.folders {
            let cache = format!("models--{}", folder.repo.replace('/', "--"));
            let mut seen = BTreeSet::new();
            for entry in &folder.files {
                if seen.insert(&entry.hash) {
                    let (path, size) = &self.blobs[&entry.hash];
                    let mut header = tar::Header::new_gnu();
                    header.set_size(*size);
                    header.set_mode(0o644);
                    tar.append_data(
                        &mut header,
                        format!("{cache}/blobs/{}", entry.hash),
                        File::open(path)?.take(*size),
                    )?;
                }
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                header.set_mode(0o777);
                let name = format!("{cache}/snapshots/{}/{}", folder.snapshot, entry.path);
                let link = format!(
                    "{}blobs/{}",
                    "../".repeat(entry.path.split('/').count() + 1),
                    entry.hash
                );
                tar.append_link(&mut header, name, link)?;
            }
            if folder.revision != folder.snapshot {
                if adoption {
                    let origin = folder.origin();
                    let mut header = tar::Header::new_gnu();
                    header.set_mode(0o644);
                    header.set_size(origin.len() as u64);
                    let path = format!("{cache}/snapshots/{}/{ORIGIN}", folder.snapshot);
                    tar.append_data(&mut header, path, origin.as_bytes())?;
                }
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o644);
                header.set_size(folder.snapshot.len() as u64);
                tar.append_data(
                    &mut header,
                    format!("{cache}/refs/{}", folder.revision),
                    folder.snapshot.as_bytes(),
                )?;
            }
        }
        tar.finish()
    }
}

fn read_line(input: &mut impl BufRead, limit: u64) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    input.take(limit).read_until(b'\n', &mut buf)?;
    if buf.pop() != Some(b'\n') {
        return Err(invalid("incomplete or oversized model transfer header"));
    }
    Ok(buf)
}

fn copy_verified(mut src: impl Read, mut dst: impl Write, hash: &str, size: u64) -> io::Result<()> {
    fn copy<D: Digest>(
        src: &mut impl Read,
        dst: &mut impl Write,
        size: u64,
        hash: &str,
        mut digest: D,
    ) -> io::Result<()> {
        let mut left = size;
        let mut buf = vec![0u8; 256 << 10];
        while left > 0 {
            let limit = left.min(buf.len() as u64) as usize;
            let n = src.read(&mut buf[..limit])?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            digest.update(&buf[..n]);
            dst.write_all(&buf[..n])?;
            left -= n as u64;
        }
        let actual: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if actual != hash {
            return Err(invalid("model blob checksum mismatch"));
        }
        Ok(())
    }
    if hash.len() == 40 {
        let mut digest = sha1::Sha1::new();
        digest.update(format!("blob {size}\0"));
        copy(&mut src, &mut dst, size, hash, digest)
    } else {
        copy(&mut src, &mut dst, size, hash, Sha256::new())
    }
}

/// Holds the checkpoint lock through adoption. Only the job account and the service may write
/// the checkpoint directory. Its parent is provisioned by the installer on Windows.
#[derive(Debug, Serialize)]
pub struct Counts {
    pub received_files: usize,
    pub reused_files: usize,
    pub received_bytes: u64,
    pub reused_bytes: u64,
}

pub struct Received {
    pub counts: Counts,
    pub source: Source,
    _lock: File,
}

impl Received {
    /// Release verified staging bytes only once the destination has confirmed adoption.
    pub fn adopted(self) -> io::Result<()> {
        for (path, _) in self.source.blobs.values() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

pub fn receive(
    input: &mut impl BufRead,
    output: &mut impl Write,
    checkpoint: &Path,
    wanted: &[(String, String)],
    reserve: u64,
    adoption_copies: u64,
) -> io::Result<Received> {
    use std::fs::OpenOptions;
    fs::create_dir_all(checkpoint)?;
    plain(checkpoint)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(checkpoint.join("transfer.lock"))?;
    lock.try_lock().map_err(|e| {
        io::Error::other(format!("another transfer holds the model checkpoint: {e}"))
    })?;
    writeln!(output, "{HELLO}")?;
    output.flush()?;
    let inventory: Inventory = serde_json::from_slice(&read_line(input, LIMIT)?)?;
    inventory.validate(wanted)?;
    let blobs: BTreeMap<_, _> = inventory
        .folders
        .iter()
        .flat_map(|f| &f.files)
        .map(|f| (f.hash.clone(), (checkpoint.join(&f.hash), f.size)))
        .collect();
    for entry in fs::read_dir(checkpoint)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if (hash_name(&name) && !blobs.contains_key(name.as_ref())) || name == "incoming.part" {
            fs::remove_file(entry.path())?;
        }
    }
    let mut missing = Vec::new();
    let mut counts = Counts {
        received_files: 0,
        reused_files: 0,
        received_bytes: 0,
        reused_bytes: 0,
    };
    let flat_bytes: u64 = inventory
        .folders
        .iter()
        .flat_map(|f| &f.files)
        .map(|file| file.size)
        .sum();
    let mut needed = flat_bytes
        .checked_mul(adoption_copies)
        .and_then(|n| n.checked_add(reserve))
        .ok_or_else(|| invalid("model exceeds the disk limit"))?;
    for (hash, (path, size)) in &blobs {
        if path.try_exists()? {
            let meta = plain(path)?;
            if meta.is_file()
                && meta.len() == *size
                && copy_verified(File::open(path)?, io::sink(), hash, *size).is_ok()
            {
                counts.reused_files += 1;
                counts.reused_bytes += size;
                continue;
            }
            fs::remove_file(path)?;
        }
        needed = needed
            .checked_add(*size)
            .ok_or_else(|| invalid("checkpoint exceeds the disk limit"))?;
        counts.received_files += 1;
        counts.received_bytes += size;
        missing.push(hash);
    }
    if fs2::available_space(checkpoint)? < needed {
        return Err(invalid("insufficient space for the model checkpoint"));
    }
    serde_json::to_writer(&mut *output, &missing)?;
    output.write_all(b"\n")?;
    output.flush()?;
    let partial = checkpoint.join("incoming.part");
    for hash in missing {
        let (path, size) = &blobs[hash];
        let mut file = File::create_new(&partial)?;
        let result =
            copy_verified(&mut *input, &mut file, hash, *size).and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = result {
            fs::remove_file(&partial)?;
            return Err(e);
        }
        fs::rename(&partial, path)?;
    }
    if read_line(input, 16)? != b"COMMIT" {
        return Err(invalid("sender did not commit the complete copy"));
    }
    Ok(Received {
        counts,
        source: Source { inventory, blobs },
        _lock: lock,
    })
}

impl Snapshot {
    fn origin(&self) -> String {
        format!("{}\t{}\t{}\n", self.repo, self.revision, self.snapshot)
    }
}

impl Source {
    pub fn adoption_bytes(&self) -> u64 {
        self.archive_bytes()
            + self
                .inventory
                .folders
                .iter()
                .filter(|f| f.revision != f.snapshot)
                .map(|f| f.origin().len() as u64)
                .sum::<u64>()
    }

    pub fn archive_bytes(&self) -> u64 {
        self.inventory
            .folders
            .iter()
            .map(|f| {
                let unique: BTreeMap<_, _> = f.files.iter().map(|m| (&m.hash, m.size)).collect();
                unique.values().sum::<u64>()
                    + if f.snapshot == f.revision {
                        0
                    } else {
                        f.snapshot.len() as u64
                    }
            })
            .sum()
    }
}

mod hub;
#[cfg(windows)]
pub mod windows;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_adopted;
#[cfg(test)]
mod tests_errors;
#[cfg(test)]
mod tests_stream;
#[cfg(test)]
mod tests_commit;
#[cfg(all(test, unix))]
mod tests_hub;
#[cfg(test)]
mod tests_hub_install;
#[cfg(all(test, unix))]
mod tests_hub_cache;
#[cfg(all(test, unix))]
mod tests_hub_edge;
