//! A model copied to the Windows node (`model-receive <key> <bytes>`, the request of the sender's
//! `ragon-admin node sync-model <node> <key>`, DREAMFERENCE_WINDOWS_NODE §4.1 "Model sync").
//!
//! The sender streams the Hugging Face cache folders of the model, its drafter and its engine
//! assets as one tar (`models--<owner>--<name>/{blobs,snapshots}`). The Windows node keeps no hub
//! cache: each repository becomes one flat folder `models\<name>` holding the files of the
//! revision the model registry names, which is what `-EngineArgs` points the engine at.
//!
//! Two halves, two accounts:
//!
//! - [`receive`] runs in the forced command (the job account). It accepts only the cache folders
//!   of the registry's repositories and only their cache shape (a blob is a regular file named by
//!   its hash, a snapshot entry a link to a blob of the same folder or a file of its own, hashed as
//!   it lands, a ref a commit id; `trees` and `.no_exist` are read past), refuses every other entry,
//!   name and type, never writes more than the sender declared, hashes every blob as it lands and
//!   keeps complete payloads by hash under `jobs\model-inbox\partial-<key>`. A paired sender
//!   asks `model-have` for hashes and sends the remaining bytes with the full snapshot layout.
//! - [`prepare`] and [`swap`] run in the service. `prepare` copies each file into
//!   `models\<name>.incoming-<id>` and hashes it again on the way (the staging folder is under
//!   `jobs\`, where other accounts may write), while the engine keeps serving; `swap` puts the
//!   folders in place while the engine is stopped. The forced command waits for the result and
//!   answers the sender as the Linux node does: exit 0 and one JSON line, 1 on a failed copy,
//!   2 on a refusal.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha1::Digest;

/// The folder under the jobs folder where copies wait for the service.
pub const INBOX: &str = "model-inbox";
/// The manifest a finished copy leaves for the service.
pub const MANIFEST: &str = "manifest.tsv";
/// Written last by the receiver: the copy is complete and may be adopted.
pub const READY: &str = "ready";
/// Written by the service: the adoption's outcome, one JSON object.
pub const RESULT: &str = "result.json";
/// The verified payloads, named by content hash.
pub const FILES: &str = "files";
/// The record of what a flat model folder holds, written into it.
pub const RECORD: &str = ".ragon-model.tsv";
/// The manifest's first line.
const MANIFEST_HEAD: &str = "ragon-model-inbox 1";
/// Free space kept beyond the copy (the Linux receiver's DISK_MARGIN).
pub const DISK_MARGIN: u64 = 10 << 30;
const BLOBS: &str = "blobs";
const SNAPSHOTS: &str = "snapshots";
const REFS: &str = "refs";
/// Folders of a hub cache the node has no use for (listings and misses huggingface_hub keeps); a
/// folder no recipe pins is sent whole, so they may come, and are read past.
const SKIPPED: [&str; 2] = ["trees", ".no_exist"];
/// A ref is a commit id: a file of a few bytes.
const MAX_REF: u64 = 256;
const CHUNK: usize = 1 << 20;
const KEEP_PARTIAL: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// One repository the node accepts, at the revision its flat folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub repo: String,
    pub revision: String,
}

impl Wanted {
    /// Its folder in the sender's hub cache: `models--<owner>--<name>`.
    pub fn cache_folder(&self) -> String {
        format!("models--{}", self.repo.replace('/', "--"))
    }

    /// Its folder on the Windows node: the repository's name (`RadixArk/Qwen3.8-27B-NVFP4` ->
    /// `Qwen3.8-27B-NVFP4`).
    pub fn flat_folder(&self) -> String {
        self.repo.rsplit('/').next().unwrap_or_default().to_string()
    }
}

/// Whether one component of a received name may become a file or folder name on Windows: printable
/// ASCII without the characters Windows refuses or reads as a separator, a drive or a stream, not
/// `.` or `..`, not ending in a dot or a space (Windows drops them, so two names would meet), and
/// not a device name (`CON`, `NUL`, `COM1`, ... with any extension).
pub fn safe_component(part: &str) -> bool {
    if part.is_empty() || part.len() > 200 || part == "." || part == ".." || part.ends_with('.') || part.ends_with(' ') {
        return false;
    }
    if !part.chars().all(|c| (c.is_ascii_graphic() || c == ' ') && !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return false;
    }
    let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    !device
}

/// The hash a blob's name promises: a 64-hex name is the SHA-256 of a large (LFS) file, a 40-hex
/// name the git blob SHA-1 of a small one. Any other name is no blob of a hub cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sha256,
    GitSha1,
}

pub fn blob_kind(name: &str) -> Option<Kind> {
    let hex = name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    match name.len() {
        64 if hex => Some(Kind::Sha256),
        40 if hex => Some(Kind::GitSha1),
        _ => None,
    }
}

enum Hasher {
    Sha256(sha2::Sha256),
    GitSha1(sha1::Sha1),
}

impl Hasher {
    fn new(kind: Kind, size: u64) -> Self {
        match kind {
            Kind::Sha256 => Hasher::Sha256(sha2::Sha256::new()),
            Kind::GitSha1 => {
                let mut h = sha1::Sha1::new();
                h.update(format!("blob {size}\0").as_bytes());
                Hasher::GitSha1(h)
            }
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Hasher::Sha256(h) => h.update(bytes),
            Hasher::GitSha1(h) => h.update(bytes),
        }
    }

    fn hex(self) -> String {
        let bytes: Vec<u8> = match self {
            Hasher::Sha256(h) => h.finalize().to_vec(),
            Hasher::GitSha1(h) => h.finalize().to_vec(),
        };
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Copies exactly `size` bytes from `from` to `to`, hashing them as `kind` promises; the error says
/// what was wrong (short, or not the hash `expected`).
fn copy_checked(from: &mut dyn Read, to: &mut dyn Write, size: u64, kind: Kind, expected: &str, what: &str) -> Result<(), String> {
    if copy_hashed(from, to, size, kind, what)? != expected {
        return Err(format!("{what} does not match its checksum"));
    }
    Ok(())
}

/// Copies exactly `size` bytes from `from` to `to` and returns their hash as `kind`.
fn copy_hashed(from: &mut dyn Read, to: &mut dyn Write, size: u64, kind: Kind, what: &str) -> Result<String, String> {
    let mut hasher = Hasher::new(kind, size);
    let mut buf = vec![0u8; CHUNK];
    let mut left = size;
    while left > 0 {
        let want = (left as usize).min(CHUNK);
        let n = from.read(&mut buf[..want]).map_err(|e| format!("the copy was cut short ({e})"))?;
        if n == 0 {
            return Err(format!("the copy was cut short in {what}"));
        }
        hasher.update(&buf[..n]);
        to.write_all(&buf[..n]).map_err(|e| format!("cannot write {what}: {e}"))?;
        left -= n as u64;
    }
    Ok(hasher.hex())
}

/// A short read at a tar header boundary is also an interruption. The tar reader
/// normally accepts EOF there, even if the sender never wrote its end marker.
struct CompleteTar<R>(R);

impl<R: Read> Read for CompleteTar<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf)? {
            0 if !buf.is_empty() => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            n => Ok(n),
        }
    }
}

/// Publish a file under its content hash only after all of its bytes are on disk.
/// A killed writer leaves at most the single scratch file, never an advertised blob.
fn store_file(files: &Path, input: &mut dyn Read, size: u64, expected: Option<&str>, name: &str) -> Result<String, String> {
    let scratch = files.join("incoming");
    let _ = fs::remove_file(&scratch);
    let result = (|| {
        let mut out = File::create_new(&scratch).map_err(|e| format!("cannot stage {name}: {e}"))?;
        let kind = expected.and_then(blob_kind).unwrap_or(Kind::Sha256);
        let hash = copy_hashed(input, &mut out, size, kind, name)?;
        if expected.is_some_and(|want| want != hash) {
            return Err(format!("{name} does not match its checksum"));
        }
        out.sync_all().map_err(|e| format!("cannot stage {name}: {e}"))?;
        drop(out);
        fs::rename(&scratch, files.join(&hash)).map_err(|e| format!("cannot keep {name}: {e}"))?;
        Ok(hash)
    })();
    if result.is_err() {
        let _ = fs::remove_file(scratch);
    }
    result
}

type Inventory = BTreeMap<String, (PathBuf, u64)>;

fn partial_files(dir: &Path) -> Inventory {
    let mut have = Inventory::new();
    if let Ok(files) = fs::read_dir(dir.join(FILES)) {
        for file in files.flatten() {
            let hash = file.file_name().to_string_lossy().into_owned();
            if blob_kind(&hash).is_some() && file.file_type().is_ok_and(|t| t.is_file())
                && let Ok(meta) = file.metadata()
            {
                have.insert(hash, (file.path(), meta.len()));
            }
        }
    }
    have
}

/// Only the service's record of the pinned revision can supply installed files.
fn installed_files(jobs: &Path, wanted: &[Wanted]) -> Inventory {
    let mut have = Inventory::new();
    for w in wanted {
        let folder = jobs.with_file_name("models").join(w.flat_folder());
        let Ok(record) = fs::read_to_string(folder.join(RECORD)) else { continue };
        let mut lines = record.lines();
        if lines.next() != Some(&format!("{}\t{}", w.repo, w.revision)) { continue; }
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            if let [path, hash, size] = fields.as_slice()
                && path.split('/').all(safe_component) && blob_kind(hash).is_some()
                && let Ok(size) = size.parse::<u64>()
            {
                let path = folder.join(path);
                if fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == size) {
                    have.insert(hash.to_string(), (path, size));
                }
            }
        }
    }
    have
}

fn partial_dir(jobs: &Path, model: &str) -> PathBuf {
    jobs.join(INBOX).join(format!("partial-{model}"))
}

/// Inventory for the paired sender. Re-read candidates so a damaged file can be
/// repaired by the next transfer. Adoption still checks the exact bytes it copies.
pub fn model_have(jobs: &Path, model: &str, wanted: &[Wanted]) -> BTreeMap<String, u64> {
    let mut candidates = installed_files(jobs, wanted);
    candidates.extend(partial_files(&partial_dir(jobs, model)));
    candidates.into_iter().filter_map(|(hash, (path, size))| {
        let mut file = File::open(path).ok()?;
        copy_checked(&mut file, &mut io::sink(), size, blob_kind(&hash)?, &hash, "kept file").ok()?;
        (file.read(&mut [0]).ok()? == 0).then_some((hash, size))
    }).collect()
}

/// One file of a flat folder: where it goes, which staged file holds it, the hash it must have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The flat folder (`Wanted::flat_folder`).
    pub folder: String,
    /// Its path in the folder, `/`-separated, every component `safe_component`.
    pub path: String,
    /// The staged file's name under `files\`.
    pub file: String,
    /// The blob's name: the hash the content must have.
    pub hash: String,
    pub size: u64,
}

/// What a copy staged: the folders (flat name, repository, revision) and their files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Manifest {
    pub folders: Vec<(String, String, String)>,
    pub entries: Vec<Entry>,
}

impl Manifest {
    pub fn render(&self) -> String {
        let mut text = format!("{MANIFEST_HEAD}\n");
        for (flat, repo, revision) in &self.folders {
            text.push_str(&format!("F\t{flat}\t{repo}\t{revision}\n"));
        }
        for e in &self.entries {
            text.push_str(&format!("E\t{}\t{}\t{}\t{}\t{}\n", e.folder, e.path, e.file, e.hash, e.size));
        }
        text
    }

    /// Reads a manifest back and checks every name again: the staging folder is not the
    /// service's own, so nothing in it is trusted.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some(MANIFEST_HEAD) {
            return Err("the staged copy has no manifest of this version".into());
        }
        let mut m = Manifest::default();
        for line in lines {
            let fields: Vec<&str> = line.split('\t').collect();
            match fields.as_slice() {
                ["F", flat, repo, revision] if safe_component(flat) && !repo.is_empty() && safe_component(revision) => {
                    m.folders.push((flat.to_string(), repo.to_string(), revision.to_string()));
                }
                ["E", folder, path, file, hash, size] => {
                    let size = size.parse().map_err(|_| "a manifest line with a malformed size".to_string())?;
                    if !m.folders.iter().any(|(f, _, _)| f == folder)
                        || !path.split('/').all(safe_component)
                        || !safe_component(file)
                        || blob_kind(hash).is_none()
                    {
                        return Err(format!("the manifest names {folder}/{path}, which is not a file of the copy"));
                    }
                    m.entries.push(Entry { folder: folder.to_string(), path: path.to_string(), file: file.to_string(), hash: hash.to_string(), size });
                }
                _ => return Err("a malformed manifest line".into()),
            }
        }
        check_paths(&m.entries)?;
        Ok(m)
    }
}

/// Refuses two files whose paths meet on a case-insensitive file system, and a file that is also
/// another one's folder.
fn check_paths(entries: &[Entry]) -> Result<(), String> {
    let mut files = BTreeSet::new();
    for e in entries {
        if !files.insert(format!("{}/{}", e.folder, e.path).to_ascii_lowercase()) {
            return Err(format!("the copy names {}/{} twice (Windows does not tell case apart)", e.folder, e.path));
        }
    }
    for e in entries {
        let full = format!("{}/{}", e.folder, e.path).to_ascii_lowercase();
        let mut at = 0;
        while let Some(i) = full[at..].find('/') {
            at += i;
            if at > e.folder.len() && files.contains(&full[..at]) {
                return Err(format!("{} is both a file and a folder in the copy", &full[..at]));
            }
            at += 1;
        }
    }
    Ok(())
}

/// Receives a copy: reads the tar stream `input`, stages the blobs of the `wanted` folders under
/// `staging` (`files\` and the manifest), and returns the manifest. Refuses the whole copy at the
/// first entry outside the cache shape, past the `declared` bytes or not matching its hash.
/// `READY` is not written here: the caller writes it once the manifest is on disk.
pub fn receive(input: impl Read, staging: &Path, wanted: &[Wanted], declared: u64) -> Result<Manifest, String> {
    receive_with_inventory(input, staging, wanted, declared, &Inventory::new())
}

fn receive_with_inventory(input: impl Read, staging: &Path, wanted: &[Wanted], declared: u64, installed: &Inventory) -> Result<Manifest, String> {
    let mut flats = BTreeSet::new();
    for w in wanted {
        if !safe_component(&w.flat_folder()) || !safe_component(&w.revision) || !flats.insert(w.flat_folder().to_ascii_lowercase()) {
            return Err(format!("this node cannot hold {} at {} as a folder of its own", w.repo, w.revision));
        }
    }
    let by_cache: BTreeMap<String, &Wanted> = wanted.iter().map(|w| (w.cache_folder(), w)).collect();
    let files_dir = staging.join(FILES);
    fs::create_dir_all(&files_dir).map_err(|e| format!("cannot create the staging folder: {e}"))?;
    // (cache folder, blob) -> (staged file, size); links: (cache folder, revision, path, blob).
    let mut blobs: BTreeMap<(String, String), (String, u64)> = BTreeMap::new();
    let mut links: Vec<(String, String, String, String)> = Vec::new();
    // Files kept in a snapshot itself (an asset placed beside the links, such as the drafter's
    // `sparse-head/`): (cache folder, revision, path) -> (staged file, SHA-256, size).
    let mut plain: BTreeMap<(String, String, String), (String, String, u64)> = BTreeMap::new();
    // (cache folder, ref name) -> the commit it names.
    let mut refs: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut carried = 0u64;
    let mut archive = tar::Archive::new(CompleteTar(input));
    let entries = archive.entries().map_err(|e| format!("the copy was cut short or malformed ({e})"))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("the copy was cut short or malformed ({e})"))?;
        let name = String::from_utf8(entry.path_bytes().into_owned()).map_err(|_| "the copy carried a name that is not UTF-8".to_string())?;
        let refused = || format!("the copy carried {name}, which is not a folder of this model");
        let trimmed = name.strip_suffix('/').unwrap_or(&name);
        let parts: Vec<&str> = trimmed.split('/').collect();
        if !parts.iter().all(|p| safe_component(p)) || !by_cache.contains_key(parts[0]) {
            return Err(refused());
        }
        let kind = entry.header().entry_type();
        // PAX carries a large file's size in an extended header; the raw size field can be zero.
        let size = entry.size();
        match (&parts[1..], kind) {
            ([], tar::EntryType::Directory) => {}
            ([BLOBS], tar::EntryType::Directory) => {}
            ([SNAPSHOTS, ..] | [REFS, ..], tar::EntryType::Directory) => {}
            ([skipped, ..], tar::EntryType::Directory | tar::EntryType::Regular | tar::EntryType::Continuous) if SKIPPED.contains(skipped) => {
                carried = carried.saturating_add(size);
                if carried > declared {
                    return Err(format!("the copy carried more than the {declared} bytes it declared"));
                }
            }
            ([REFS, rest @ ..], tar::EntryType::Regular | tar::EntryType::Continuous) if !rest.is_empty() => {
                if size > MAX_REF {
                    return Err(refused());
                }
                carried = carried.saturating_add(size);
                if carried > declared {
                    return Err(format!("the copy carried more than the {declared} bytes it declared"));
                }
                let mut text = String::new();
                entry.read_to_string(&mut text).map_err(|_| refused())?;
                let commit = text.trim();
                if blob_kind(commit) != Some(Kind::GitSha1) {
                    return Err(refused());
                }
                refs.insert((parts[0].to_string(), rest.join("/")), commit.to_string());
            }
            ([SNAPSHOTS, revision, rest @ ..], tar::EntryType::Regular | tar::EntryType::Continuous) if !rest.is_empty() => {
                carried = carried.saturating_add(size);
                if carried > declared {
                    return Err(format!("the copy carried more than the {declared} bytes it declared"));
                }
                let key = (parts[0].to_string(), revision.to_string(), rest.join("/"));
                if plain.contains_key(&key) {
                    return Err(format!("the copy carried {name} twice"));
                }
                let hash = store_file(&files_dir, &mut entry, size, None, &name)?;
                plain.insert(key, (hash.clone(), hash, size));
            }
            ([BLOBS, blob], tar::EntryType::Regular | tar::EntryType::Continuous) => {
                let Some(hash_kind) = blob_kind(blob) else { return Err(refused()) };
                carried = carried.saturating_add(size);
                if carried > declared {
                    return Err(format!("the copy carried more than the {declared} bytes it declared"));
                }
                let key = (parts[0].to_string(), blob.to_string());
                if blobs.contains_key(&key) {
                    return Err(format!("the copy carried {name} twice"));
                }
                let file = store_file(&files_dir, &mut entry, size, Some(blob), &name)?;
                blobs.insert(key, (file, size));
            }
            ([SNAPSHOTS, revision, rest @ ..], tar::EntryType::Symlink) if !rest.is_empty() => {
                // `snapshots/<revision>/<path> -> ../../blobs/<hash>`, one `..` per level below `snapshots`.
                let target = entry
                    .link_name_bytes()
                    .and_then(|t| String::from_utf8(t.into_owned()).ok())
                    .ok_or_else(refused)?;
                let up = rest.len() + 1;
                let target_parts: Vec<&str> = target.split('/').collect();
                let shaped = target_parts.len() == up + 2
                    && target_parts[..up].iter().all(|p| *p == "..")
                    && target_parts[up] == BLOBS
                    && blob_kind(target_parts[up + 1]).is_some();
                if !shaped {
                    return Err(refused());
                }
                links.push((parts[0].to_string(), revision.to_string(), rest.join("/"), target_parts[up + 1].to_string()));
            }
            _ => return Err(refused()),
        }
    }
    let mut manifest = Manifest::default();
    let mut used = BTreeSet::new();
    for w in wanted {
        let cache = w.cache_folder();
        // The snapshot of the revision: named by it (a tag the sender's cache was filled under),
        // or by the commit its ref names (huggingface_hub's own layout).
        let has = |snapshot: &str| {
            links.iter().any(|(c, r, _, _)| *c == cache && r == snapshot) || plain.keys().any(|(c, r, _)| *c == cache && r == snapshot)
        };
        let snapshot = match refs.get(&(cache.clone(), w.revision.clone())) {
            _ if has(&w.revision) => w.revision.clone(),
            Some(commit) if has(commit) => commit.clone(),
            _ => return Err(format!("the copy has no {cache} at {}", w.revision)),
        };
        manifest.folders.push((w.flat_folder(), w.repo.clone(), w.revision.clone()));
        for (_, _, path, blob) in links.iter().filter(|(c, r, _, _)| *c == cache && *r == snapshot) {
            let file = files_dir.join(blob);
            let size = if let Some((_, size)) = blobs.get(&(cache.clone(), blob.clone())) {
                *size
            } else if let Some(meta) = fs::symlink_metadata(&file).ok().filter(|m| m.is_file()) {
                meta.len()
            } else if let Some((path, size)) = installed.get(blob) {
                let mut from = File::open(path).map_err(|e| format!("cannot reuse {path:?}: {e}"))?;
                if free_space(staging).is_some_and(|free| free < size.saturating_add(DISK_MARGIN)) {
                    return Err("not enough space to stage the installed file".to_string());
                }
                store_file(&files_dir, &mut from, *size, Some(blob), path.to_string_lossy().as_ref())?;
                *size
            } else {
                return Err(format!("{cache}/snapshots/{snapshot}/{path} points at a blob the copy does not carry"));
            };
            used.insert(blob.clone());
            manifest.entries.push(Entry { folder: w.flat_folder(), path: path.clone(), file: blob.clone(), hash: blob.clone(), size });
        }
        for ((_, _, path), (file, hash, size)) in plain.iter().filter(|((c, r, _), _)| *c == cache && *r == snapshot) {
            used.insert(file.clone());
            manifest.entries.push(Entry { folder: w.flat_folder(), path: path.clone(), file: file.clone(), hash: hash.clone(), size: *size });
        }
    }
    check_paths(&manifest.entries)?;
    // Files of other revisions (the sender sends a folder no recipe pins whole) are not kept.
    for (hash, (path, _)) in partial_files(staging) {
        if !used.contains(&hash) { let _ = fs::remove_file(path); }
    }
    fs::write(staging.join(MANIFEST), manifest.render()).map_err(|e| format!("cannot write the manifest: {e}"))?;
    Ok(manifest)
}

/// The bytes a copy needs free where it is staged: the staged files and the service's copy of
/// them into `models\`, plus the margin.
pub fn space_needed(declared: u64) -> u64 {
    declared.saturating_mul(2).saturating_add(DISK_MARGIN)
}

/// A copy the service has put beside the model folders, ready to swap in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// (the incoming folder, the folder it becomes).
    pub moves: Vec<(PathBuf, PathBuf)>,
    pub files: usize,
    pub bytes: u64,
}

/// Copies a staged copy into `models\<name>.incoming-<tag>`, hashing every file again as it is
/// written, and writes each folder's record. The engine keeps serving meanwhile.
pub fn prepare(staging: &Path, models: &Path, tag: &str) -> Result<Prepared, String> {
    let text = fs::read_to_string(staging.join(MANIFEST)).map_err(|e| format!("cannot read the manifest: {e}"))?;
    let manifest = Manifest::parse(&text)?;
    fs::create_dir_all(models).map_err(|e| format!("cannot create {}: {e}", models.display()))?;
    let mut prepared = Prepared { moves: Vec::new(), files: 0, bytes: 0 };
    let result = (|| {
        for (flat, repo, revision) in &manifest.folders {
            let incoming = models.join(format!("{flat}.incoming-{tag}"));
            let _ = fs::remove_dir_all(&incoming);
            fs::create_dir(&incoming).map_err(|e| format!("cannot create {}: {e}", incoming.display()))?;
            prepared.moves.push((incoming.clone(), models.join(flat)));
            let mut record = format!("{repo}\t{revision}\n");
            for e in manifest.entries.iter().filter(|e| &e.folder == flat) {
                let to = e.path.split('/').fold(incoming.clone(), |p, part| p.join(part));
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent).map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
                }
                let mut from = File::open(staging.join(FILES).join(&e.file)).map_err(|err| format!("cannot read the staged {}/{}: {err}", e.folder, e.path))?;
                let mut out = File::create_new(&to).map_err(|err| format!("cannot write {}: {err}", to.display()))?;
                let kind = blob_kind(&e.hash).ok_or("a manifest hash of no known kind")?;
                copy_checked(&mut from, &mut out, e.size, kind, &e.hash, &format!("{}/{}", e.folder, e.path))?;
                // A staged file longer than the manifest says was altered after it was received.
                if from.read(&mut [0u8; 1]).map_err(|err| err.to_string())? != 0 {
                    return Err(format!("{}/{} does not match its checksum", e.folder, e.path));
                }
                out.sync_all().map_err(|err| format!("cannot write {}: {err}", to.display()))?;
                record.push_str(&format!("{}\t{}\t{}\n", e.path, e.hash, e.size));
                prepared.files += 1;
                prepared.bytes += e.size;
            }
            fs::write(incoming.join(RECORD), record).map_err(|e| format!("cannot write the folder's record: {e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        for (incoming, _) in &prepared.moves {
            let _ = fs::remove_dir_all(incoming);
        }
        return Err(e);
    }
    Ok(prepared)
}

/// Puts prepared folders in place: each old folder aside, the incoming one in its place, the old
/// one removed. Called with the engine stopped (Windows does not rename a folder with an open file
/// in it); a rename that still fails is retried for `patience`, then everything is put back.
pub fn swap(prepared: &Prepared, tag: &str, patience: std::time::Duration) -> Result<(), String> {
    let rename = |from: &Path, to: &Path| -> io::Result<()> {
        let until = std::time::Instant::now() + patience;
        loop {
            match fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(e) if std::time::Instant::now() >= until => return Err(e),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
            }
        }
    };
    let mut done: Vec<(PathBuf, PathBuf, Option<PathBuf>)> = Vec::new();
    for (incoming, target) in &prepared.moves {
        let old = target.with_file_name(format!("{}.old-{tag}", target.file_name().unwrap_or_default().to_string_lossy()));
        // A replay prepares a fresh incoming folder even if this target was already swapped.
        let aside = if old.exists() {
            if target.exists() {
                let staged = fs::read(incoming.join(RECORD));
                if !matches!((staged, fs::read(target.join(RECORD))), (Ok(a), Ok(b)) if a == b) {
                    undo(&done);
                    return Err(format!("cannot reconcile {} with its saved copy", target.display()));
                }
                if let Err(e) = fs::remove_dir_all(incoming) {
                    undo(&done);
                    return Err(format!("cannot remove the duplicate {}: {e}", incoming.display()));
                }
                done.push((incoming.clone(), target.clone(), Some(old)));
                continue;
            }
            Some(old)
        } else if target.exists() {
            if let Err(e) = rename(target, &old) {
                undo(&done);
                return Err(format!("cannot move {} aside: {e}", target.display()));
            }
            Some(old)
        } else {
            None
        };
        if let Err(e) = rename(incoming, target) {
            if let Some(old) = &aside {
                let _ = fs::rename(old, target);
            }
            undo(&done);
            return Err(format!("cannot put {} in place: {e}", target.display()));
        }
        done.push((incoming.clone(), target.clone(), aside));
    }
    for (_, _, old) in &done {
        if let Some(old) = old {
            let _ = fs::remove_dir_all(old);
        }
    }
    Ok(())
}

fn undo(done: &[(PathBuf, PathBuf, Option<PathBuf>)]) {
    for (incoming, target, old) in done.iter().rev() {
        let _ = fs::rename(target, incoming);
        if let Some(old) = old {
            let _ = fs::rename(old, target);
        }
    }
}

/// The copies waiting in the inbox: folders with `READY` and no `RESULT`, oldest first.
pub fn pending(jobs_dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = fs::read_dir(jobs_dir.join(INBOX)) else { return Vec::new() };
    let mut found: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| !p.join(RESULT).exists() && p.join(READY).is_file())
        .collect();
    found.sort();
    found
}

/// The service's answer for one copy, as the JSON line the forced command prints.
pub fn result_json(model: &str, outcome: &Result<Prepared, String>) -> String {
    let quote = |s: &str| crate::json::Value::str(s).to_json();
    match outcome {
        Ok(p) => format!(
            "{{\"model\":{},\"added\":{},\"bytes\":{},\"folders\":[{}]}}",
            quote(model),
            p.files,
            p.bytes,
            p.moves.iter().map(|(_, t)| quote(&t.file_name().unwrap_or_default().to_string_lossy())).collect::<Vec<_>>().join(",")
        ),
        Err(e) => format!("{{\"model\":{},\"error\":{}}}", quote(model), quote(e)),
    }
}

/// The file in a staging folder that names the model being copied (for the answer).
pub const MODEL: &str = "model";
/// How long the forced command waits for the service to take a copy in.
pub const ADOPT_WAIT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// The largest copy a sender may declare (16 TiB): anything larger is no model.
const MAX_DECLARED: u64 = 1 << 44;

/// What the forced command prints and exits with.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub code: i32,
    /// The JSON line on standard output (exit 0) or the message on standard error.
    pub line: String,
}

/// The forced command's `model-receive <key> <bytes>`: checks the declared size and the free
/// space, receives the stream under the model's writer lock, marks it ready and waits for the
/// service's result. `wanted` is None for a model this node does not know.
pub fn serve_receive(
    jobs_dir: &Path,
    model: &str,
    declared: &str,
    wanted: Option<&[Wanted]>,
    free: Option<u64>,
    input: impl Read,
    make_dir: &dyn Fn(&Path) -> io::Result<()>,
    wait: std::time::Duration,
) -> Answer {
    let refuse = |line: String| Answer { code: 2, line };
    let Some(wanted) = wanted else {
        return refuse(format!("❌ {model:?} is not a model this node knows."));
    };
    let declared = match declared.parse::<u64>() {
        Ok(n) if declared.bytes().all(|b| b.is_ascii_digit()) && n <= MAX_DECLARED => n,
        _ => return refuse(format!("❌ {declared:?} is not a size in bytes.")),
    };
    if let Some(free) = free.filter(|f| *f < space_needed(declared)) {
        return refuse(format!(
            "❌ This node has {} GiB free; the copy needs {} with the margin (the files are staged, then copied into the models folder).",
            free >> 30,
            space_needed(declared).div_ceil(1 << 30)
        ));
    }
    let inbox = jobs_dir.join(INBOX);
    if !safe_component(model) { return refuse("invalid model key".into()); }
    let dir = partial_dir(jobs_dir, model);
    let lock = (|| {
        fs::create_dir_all(&inbox)?;
        let parent = open_directory(&inbox)?;
        let directory = match open_directory(&dir) {
            Ok(existing) => {
                // Keep the existing directory in place while checking its protected ACL.
                match make_dir(&dir) {
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                    result => result?,
                }
                existing
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                make_dir(&dir)?;
                open_directory(&dir)?
            }
            Err(e) => return Err(e),
        };
        // The service's own maintenance pass takes this lock for an instant; a
        // second sender holds it for the whole copy. Wait out the instant only.
        let mut tries = 0;
        let lock = loop {
            match WriterLock::try_acquire(&dir.join("lock"), true) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && tries < 40 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                other => break other?,
            }
        };
        Ok::<_, io::Error>((parent, directory, lock))
    })();
    let _writer = match lock {
        Ok(writer) => writer,
        Err(e) => return refuse(format!("the model inbox is busy or unavailable: {e}")),
    };
    if dir.join(READY).exists() && !dir.join(RESULT).exists() {
        return refuse("the service is still adopting the previous copy".into());
    }
    // Clear READY first so the service never takes an old manifest a second time.
    for marker in [READY, RESULT] {
        if let Err(e) = fs::remove_file(dir.join(marker)) && e.kind() != io::ErrorKind::NotFound {
            return refuse(format!("cannot reset the model inbox: {e}"));
        }
    }
    let installed = installed_files(jobs_dir, wanted);
    let staged = receive_with_inventory(input, &dir, wanted, declared, &installed)
        .and_then(|m| {
            let bytes = m.entries.iter().fold(0u64, |sum, e| sum.saturating_add(e.size));
            if free_space(&dir).is_some_and(|free| free < bytes.saturating_add(DISK_MARGIN)) {
                return Err("not enough space to adopt the complete model".into());
            }
            fs::write(dir.join(MODEL), model).map_err(|e| e.to_string())
        })
        .and_then(|_| fs::write(dir.join(READY), "").map_err(|e| e.to_string()));
    if let Err(e) = staged {
        let kept = partial_files(&dir).len();
        return Answer { code: 1, line: format!("❌ {e}; nothing was added to this node's models; kept {kept} verified files for resume.") };
    }
    let until = std::time::Instant::now() + wait;
    loop {
        if let Ok(text) = fs::read_to_string(dir.join(RESULT)) {
            let failed = crate::json::parse(&text).ok().and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
            return match failed {
                Some(error) => Answer { code: 1, line: format!("❌ {error}; this node's models are as they were.") },
                None => Answer { code: 0, line: text.trim().to_string() },
            };
        }
        if std::time::Instant::now() >= until {
            return Answer {
                code: 1,
                line: format!(
                    "❌ The copy is staged, but the ragon-node service has not taken it in within {} min; it does when it runs (Restart-Service ragon-node).",
                    wait.as_secs() / 60
                ),
            };
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// A prepared copy the engine loop puts in place with the engine stopped, and where it says how
/// that went.
pub struct SwapRequest {
    pub prepared: Prepared,
    pub tag: String,
    pub done: std::sync::mpsc::Sender<Result<(), String>>,
}

/// Takes in one waiting copy: prepares it beside the model folders, has `swap_now` put it in
/// place (the engine loop, which stops the engine for it), frees the staged files and writes
/// the result the forced command waits for.
pub fn adopt(dir: &Path, models: &Path, swap_now: &dyn Fn(SwapRequest) -> Result<(), String>) -> Result<Prepared, String> {
    let tag = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let model: String = fs::read_to_string(dir.join(MODEL))
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(120)
        .collect();
    let outcome = prepare(dir, models, &tag).and_then(|prepared| {
        let (done, answer) = std::sync::mpsc::channel();
        swap_now(SwapRequest { prepared: prepared.clone(), tag: tag.clone(), done })?;
        match answer.recv_timeout(std::time::Duration::from_secs(600)) {
            Ok(result) => result.map(|_| prepared),
            Err(_) => Err("the supervisor did not put the copy in place".to_string()),
        }
    });
    // A swap that never happened leaves its incoming folders: they are not kept.
    if outcome.is_err()
        && let Ok(read) = fs::read_dir(models)
    {
        for entry in read.flatten() {
            if entry.file_name().to_string_lossy().ends_with(&format!(".incoming-{tag}")) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    if outcome.is_ok() || !tag.starts_with("partial-") {
        let _ = fs::remove_dir_all(dir.join(FILES));
    }
    let _ = fs::remove_file(dir.join("result.tmp"));
    if File::create_new(dir.join("result.tmp")).and_then(|mut f| f.write_all(result_json(&model, &outcome).as_bytes())).is_ok() {
        let _ = fs::rename(dir.join("result.tmp"), dir.join(RESULT));
    }
    outcome
}

/// Inspect idle partials under their writer lock. No content or path from a
/// partial manifest is used for housekeeping.
fn maintain_partials(jobs: &Path, logged: &mut BTreeMap<PathBuf, (usize, u64)>, say: &dyn Fn(String)) {
    let Ok(_parent) = open_directory(&jobs.join(INBOX)) else { return };
    let Ok(dirs) = fs::read_dir(jobs.join(INBOX)) else { return };
    for dir in dirs.flatten() {
        let name = dir.file_name();
        let Some(model) = name.to_str().and_then(|n| n.strip_prefix("partial-")).filter(|n| safe_component(n)) else { continue };
        if !dir.file_type().is_ok_and(|t| t.is_dir()) { continue; }
        let dir = dir.path();
        let Ok(_directory) = open_directory(&dir) else { continue };
        let Ok(_lock) = WriterLock::try_acquire(&dir.join("lock"), false) else { continue };
        if dir.join(READY).exists() && !dir.join(RESULT).exists() {
            continue;
        }
        let files = dir.join(FILES);
        if !fs::symlink_metadata(&files).is_ok_and(|m| m.is_dir()) {
            logged.remove(&dir);
            continue;
        }
        if files.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age >= KEEP_PARTIAL) {
            if fs::remove_dir_all(files).is_ok() { say(format!("model copy {model}: expired the partial copy after seven days")); }
            logged.remove(&dir);
            continue;
        }
        let Ok(_files) = open_directory(&files) else { continue };
        let _ = fs::remove_file(files.join("incoming"));
        let held = partial_files(&dir);
        let counts = (held.len(), held.values().map(|(_, size)| size).sum());
        if logged.insert(dir, counts) != Some(counts) {
            say(format!("model copy {model}: kept {} verified files ({} bytes) for resume", counts.0, counts.1));
        }
    }
}

/// The service's adopter: takes in every waiting copy, one at a time, until `stop`; `say` logs.
pub fn adopter_loop(
    jobs_dir: &Path,
    models: &Path,
    stop: &std::sync::atomic::AtomicBool,
    swap_now: &dyn Fn(SwapRequest) -> Result<(), String>,
    say: &dyn Fn(String),
) {
    let mut logged = BTreeMap::new();
    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
        maintain_partials(jobs_dir, &mut logged, say);
        for dir in pending(jobs_dir) {
            say(format!("model copy {}: taking it in", dir.display()));
            match adopt(&dir, models, swap_now) {
                Ok(p) => say(format!("model copy {}: {} files ({} bytes) in place", dir.display(), p.files, p.bytes)),
                Err(e) => say(format!("model copy {}: {e}", dir.display())),
            }
        }
        for _ in 0..20 {
            if stop.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// The free bytes of the volume `path` is on (None when it cannot be told: not Windows).
pub fn free_space(path: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path and one out pointer; the others may be null.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if ok != 0 { Some(free) } else { None }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// The service account's SID (`NT SERVICE\<name>`): `S-1-5-80-` and the SHA-1 of the upper-case
/// name in UTF-16, read as five little-endian numbers.
pub fn service_sid(name: &str) -> String {
    let wide: Vec<u8> = name.to_uppercase().encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let digest = sha1::Sha1::digest(&wide);
    let parts: Vec<String> = digest.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]).to_string()).collect();
    format!("S-1-5-80-{}", parts.join("-"))
}

/// The staging folder's access list: SYSTEM, the administrators, the service and the account
/// receiving the copy, inherited by everything below and nothing inherited from `jobs\`, where
/// the job sandbox's accounts may write.
pub fn staging_sddl(service_sid: &str, receiver_sid: &str) -> String {
    format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{service_sid})(A;OICI;FA;;;{receiver_sid})")
}

struct WriterLock(File);

impl WriterLock {
    fn try_acquire(path: &Path, create: bool) -> io::Result<Self> {
        let file = File::options().create(create).truncate(false).write(true).open(path)?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(Self(file))
    }
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        // Release the open-file-description flock before close so a concurrent fork before exec cannot hold it open.
        let _ = self.0.unlock();
    }
}

/// Keep the directory in place while using paths beneath it. In particular a
/// Windows junction in the writable jobs tree must never redirect maintenance.
fn open_directory(dir: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::*;
        options.access_mode(FILE_READ_ATTRIBUTES).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(dir)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("a model inbox directory is a reparse point"));
        }
    }
    if !meta.is_dir() || fs::symlink_metadata(dir)?.is_symlink() {
        return Err(io::Error::other("expected a model inbox directory"));
    }
    Ok(file)
}

#[cfg(windows)]
fn check_directory_access(path: &[u16], expected: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR) -> io::Result<()> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, GetFileSecurityW, PSECURITY_DESCRIPTOR};
    use windows_sys::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1};
    const INFO: u32 = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    fn normalized(sd: PSECURITY_DESCRIPTOR) -> io::Result<Vec<u16>> {
        let mut text = std::ptr::null_mut();
        let mut length = 0;
        // SAFETY: sd is a valid descriptor for this call. Copy the output before releasing it.
        unsafe {
            if ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, INFO, &mut text, &mut length) == 0 {
                return Err(io::Error::last_os_error());
            }
            let value = std::slice::from_raw_parts(text, length as usize).to_vec();
            LocalFree(text as _);
            Ok(value)
        }
    }
    // SAFETY: path is NUL-terminated. The first call sizes the aligned output buffer.
    unsafe {
        let mut size = 0;
        GetFileSecurityW(path.as_ptr(), INFO, std::ptr::null_mut(), 0, &mut size);
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let actual = buffer.as_mut_ptr().cast();
        if GetFileSecurityW(path.as_ptr(), INFO, actual, size, &mut size) == 0 {
            return Err(io::Error::last_os_error());
        }
        if normalized(actual)? != normalized(expected)? {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the existing model inbox has another owner or access list"));
        }
    }
    Ok(())
}

/// Creates the staging folder with [`staging_sddl`] (Windows); elsewhere a plain folder.
pub fn make_private_dir(dir: &Path, service: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
        let receiver = crate::windows_service::current_user_sid()?;
        let sddl = format!("O:{receiver}{}", staging_sddl(&service_sid(service), &receiver));
        let wsddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let wdir: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: NUL-terminated strings; the descriptor is freed with LocalFree after use.
        unsafe {
            let mut sd = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(wsddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
            let ok = CreateDirectoryW(wdir.as_ptr(), &attributes);
            let error = io::Error::last_os_error();
            let result = if ok != 0 { Ok(()) } else if error.kind() == io::ErrorKind::AlreadyExists {
                check_directory_access(&wdir, sd)
            } else { Err(error) };
            LocalFree(sd as _);
            result?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = service;
        fs::create_dir(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("ragon-model-inbox-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sha256(bytes: &[u8]) -> String {
        let mut h = Hasher::new(Kind::Sha256, bytes.len() as u64);
        h.update(bytes);
        h.hex()
    }

    fn git_sha1(bytes: &[u8]) -> String {
        let mut h = Hasher::new(Kind::GitSha1, bytes.len() as u64);
        h.update(bytes);
        h.hex()
    }

    fn wanted() -> Vec<Wanted> {
        vec![
            Wanted { repo: "Org/Model-A".into(), revision: "0123456789abcdef0123456789abcdef01234567".into() },
            Wanted { repo: "dreamference/head".into(), revision: "models-2026-11-01".into() },
        ]
    }

    /// A tar of a hub cache: (path, bytes) regular files and (path, target) links.
    struct Tar(tar::Builder<Vec<u8>>);

    impl Tar {
        fn new() -> Self {
            let mut b = tar::Builder::new(Vec::new());
            b.mode(tar::HeaderMode::Deterministic);
            Tar(b)
        }
        fn file(mut self, path: &str, bytes: &[u8]) -> Self {
            let mut h = tar::Header::new_gnu();
            h.set_size(bytes.len() as u64);
            h.set_entry_type(tar::EntryType::Regular);
            h.set_mode(0o644);
            self.0.append_data(&mut h, path, bytes).unwrap();
            self
        }
        fn link(mut self, path: &str, target: &str) -> Self {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            h.set_mode(0o777);
            self.0.append_link(&mut h, path, target).unwrap();
            self
        }
        /// A regular file or folder whose name goes into the header as it is: the builder
        /// refuses `..` and absolute names, which a hostile sender writes anyway.
        fn raw(mut self, path: &str, bytes: &[u8], kind: tar::EntryType) -> Self {
            let mut h = tar::Header::new_old();
            h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_size(bytes.len() as u64);
            h.set_entry_type(kind);
            h.set_mode(0o644);
            h.set_cksum();
            self.0.append(&h, bytes).unwrap();
            self
        }
        fn dir(mut self, path: &str) -> Self {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Directory);
            h.set_size(0);
            h.set_mode(0o755);
            self.0.append_data(&mut h, path, &[][..]).unwrap();
            self
        }
        fn bytes(self) -> Vec<u8> {
            self.0.into_inner().unwrap()
        }
    }

    const WEIGHTS: &[u8] = b"weights of model A, long enough to be a file";
    const CONFIG: &[u8] = b"{\"model\": \"a\"}";
    const HEAD: &[u8] = b"the sparse head";
    const OLD_HEAD: &[u8] = b"an older sparse head";

    /// The stream the Linux sender makes for the two folders: the pinned one's snapshot then its
    /// blobs, and the unpinned one whole, with a second, older snapshot.
    fn cache_stream() -> Vec<u8> {
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let a = "models--Org--Model-A";
        let h = "models--dreamference--head";
        Tar::new()
            .dir(&format!("{a}/snapshots/{rev}"))
            .link(&format!("{a}/snapshots/{rev}/model.safetensors"), &format!("../../blobs/{}", sha256(WEIGHTS)))
            .link(&format!("{a}/snapshots/{rev}/config.json"), &format!("../../blobs/{}", git_sha1(CONFIG)))
            .link(&format!("{a}/snapshots/{rev}/sub/dir/config.json"), &format!("../../../../blobs/{}", git_sha1(CONFIG)))
            .file(&format!("{a}/blobs/{}", sha256(WEIGHTS)), WEIGHTS)
            .file(&format!("{a}/blobs/{}", git_sha1(CONFIG)), CONFIG)
            .dir(h)
            .dir(&format!("{h}/blobs"))
            .file(&format!("{h}/blobs/{}", sha256(HEAD)), HEAD)
            .file(&format!("{h}/blobs/{}", sha256(OLD_HEAD)), OLD_HEAD)
            .link(&format!("{h}/snapshots/models-2026-11-01/model.safetensors"), &format!("../../blobs/{}", sha256(HEAD)))
            .link(&format!("{h}/snapshots/models-2026-10-27/model.safetensors"), &format!("../../blobs/{}", sha256(OLD_HEAD)))
            .bytes()
    }

    fn total() -> u64 {
        (WEIGHTS.len() + CONFIG.len() + HEAD.len() + OLD_HEAD.len()) as u64
    }

    #[test]
    fn names_windows_cannot_hold_are_refused() {
        for good in ["model.safetensors", "config.json", "a b", "x-1_2.3", "COM10", "console"] {
            assert!(safe_component(good), "{good}");
        }
        for bad in ["", ".", "..", "a.", "a ", "a\\b", "c:", "a:stream", "x*", "CON", "con.txt", "Nul", "COM1", "lpt9.log", "a\u{7f}", "é", "a\tb", "AUX .json"] {
            assert!(!safe_component(bad), "{bad:?}");
        }
    }

    #[test]
    fn blob_names_promise_their_hash() {
        assert_eq!(blob_kind(&sha256(b"x")), Some(Kind::Sha256));
        assert_eq!(blob_kind(&git_sha1(b"x")), Some(Kind::GitSha1));
        assert_eq!(blob_kind("README"), None);
        assert_eq!(blob_kind(&sha256(b"x").to_uppercase()), None);
        // git's own hash of the empty blob.
        assert_eq!(git_sha1(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    }

    #[test]
    fn a_cache_copy_becomes_flat_folders_of_the_named_revisions() {
        let dir = temp("flat");
        let staging = dir.join("jobs").join(INBOX).join("1");
        let manifest = receive(&cache_stream()[..], &staging, &wanted(), total()).unwrap();
        assert_eq!(manifest.folders.len(), 2);
        let mut paths: Vec<String> = manifest.entries.iter().map(|e| format!("{}/{}", e.folder, e.path)).collect();
        paths.sort();
        assert_eq!(paths, ["Model-A/config.json", "Model-A/model.safetensors", "Model-A/sub/dir/config.json", "head/model.safetensors"]);
        // The older snapshot's blob was not kept.
        assert_eq!(fs::read_dir(staging.join(FILES)).unwrap().count(), 3);
        let models = dir.join("models");
        let prepared = prepare(&staging, &models, "t1").unwrap();
        assert_eq!((prepared.files, prepared.bytes), (4, (WEIGHTS.len() + 2 * CONFIG.len() + HEAD.len()) as u64));
        swap(&prepared, "t1", std::time::Duration::ZERO).unwrap();
        assert_eq!(fs::read(models.join("Model-A").join("model.safetensors")).unwrap(), WEIGHTS);
        assert_eq!(fs::read(models.join("Model-A").join("sub").join("dir").join("config.json")).unwrap(), CONFIG);
        assert_eq!(fs::read(models.join("head").join("model.safetensors")).unwrap(), HEAD);
        let record = fs::read_to_string(models.join("head").join(RECORD)).unwrap();
        assert!(record.starts_with("dreamference/head\tmodels-2026-11-01\n"), "{record}");
        assert!(record.contains(&sha256(HEAD)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The caches the Linux nodes hold (12-15): the drafter's pinned snapshot carries the sparse
    /// head as a file of its own (`sparse-head/model.safetensors`, placed 11-10), a folder
    /// huggingface_hub filled names its snapshot by the commit a ref points to, and `trees`
    /// and `.no_exist` come along with a folder sent whole.
    #[test]
    fn the_shapes_real_caches_have_arrive_too() {
        let commit = "89abcdef0123456789abcdef0123456789abcdef";
        let a = "models--Org--Model-A";
        let h = "models--dreamference--head";
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let stream = Tar::new()
            .link(&format!("{a}/snapshots/{rev}/model.safetensors"), &format!("../../blobs/{}", sha256(WEIGHTS)))
            .file(&format!("{a}/snapshots/{rev}/sparse-head/model.safetensors"), HEAD)
            .file(&format!("{a}/blobs/{}", sha256(WEIGHTS)), WEIGHTS)
            .dir(&format!("{h}/refs"))
            .file(&format!("{h}/refs/models-2026-11-01"), format!("{commit}\n").as_bytes())
            .file(&format!("{h}/trees/{commit}.json"), b"[]")
            .dir(&format!("{h}/.no_exist/{commit}"))
            .file(&format!("{h}/.no_exist/{commit}/tokenizer.json"), b"")
            .file(&format!("{h}/blobs/{}", sha256(HEAD)), HEAD)
            .link(&format!("{h}/snapshots/{commit}/model.safetensors"), &format!("../../blobs/{}", sha256(HEAD)))
            .file(&format!("{h}/snapshots/models-2026-10-27/model.safetensors"), OLD_HEAD)
            .bytes();
        let declared = (WEIGHTS.len() + 2 * HEAD.len() + OLD_HEAD.len() + 2 + commit.len() + 1) as u64;
        let dir = temp("real");
        let staging = dir.join("s");
        assert!(receive(&stream[..], &staging, &wanted(), declared - 1).unwrap_err().contains("more than the"));
        let _ = fs::remove_dir_all(&staging);
        let manifest = receive(&stream[..], &staging, &wanted(), declared).unwrap();
        let mut paths: Vec<String> = manifest.entries.iter().map(|e| format!("{}/{}", e.folder, e.path)).collect();
        paths.sort();
        assert_eq!(paths, ["Model-A/model.safetensors", "Model-A/sparse-head/model.safetensors", "head/model.safetensors"]);
        // Both snapshots use the same head payload. Only that and the weights are staged.
        let staged = partial_files(&staging);
        assert_eq!(staged.keys().cloned().collect::<BTreeSet<_>>(), BTreeSet::from([sha256(HEAD), sha256(WEIGHTS)]));
        let models = dir.join("models");
        let prepared = prepare(&staging, &models, "t").unwrap();
        swap(&prepared, "t", std::time::Duration::ZERO).unwrap();
        assert_eq!(fs::read(models.join("Model-A").join("sparse-head").join("model.safetensors")).unwrap(), HEAD);
        assert_eq!(fs::read(models.join("head").join("model.safetensors")).unwrap(), HEAD);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A sender's real stream, saved to a file: `RAGON_MODEL_TAR=<file>`, `RAGON_MODEL_WANTED=
    /// <repo>@<revision>,...`. Run by hand against a Linux node's cache before a box proof.
    #[test]
    #[ignore]
    fn a_real_senders_stream_is_taken() {
        let tar = PathBuf::from(std::env::var("RAGON_MODEL_TAR").expect("RAGON_MODEL_TAR"));
        let wanted: Vec<Wanted> = std::env::var("RAGON_MODEL_WANTED")
            .expect("RAGON_MODEL_WANTED")
            .split(',')
            .map(|w| {
                let (repo, revision) = w.split_once('@').expect("repo@revision");
                Wanted { repo: repo.into(), revision: revision.into() }
            })
            .collect();
        let dir = temp("real-stream");
        let manifest = receive(File::open(&tar).unwrap(), &dir.join("s"), &wanted, 1 << 44).unwrap();
        for e in &manifest.entries {
            println!("{}/{} {} {}", e.folder, e.path, e.size, e.hash);
        }
        let prepared = prepare(&dir.join("s"), &dir.join("models"), "t").unwrap();
        println!("prepared {} files, {} bytes", prepared.files, prepared.bytes);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_copy_replaces_the_folder_and_leaves_nothing_beside_it() {
        let dir = temp("again");
        let models = dir.join("models");
        for tag in ["1", "2"] {
            let staging = dir.join("jobs").join(INBOX).join(tag);
            receive(&cache_stream()[..], &staging, &wanted(), total()).unwrap();
            let prepared = prepare(&staging, &models, tag).unwrap();
            swap(&prepared, tag, std::time::Duration::ZERO).unwrap();
        }
        let mut names: Vec<String> = fs::read_dir(&models).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["Model-A", "head"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_names_arrive_whole() {
        // GNU tar writes names past 100 bytes as a long-name entry before the header.
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let deep = format!("models--Org--Model-A/snapshots/{rev}/{}/model-00001-of-00004.safetensors", "nested-folder-name".repeat(4));
        assert!(deep.len() > 100);
        let up = "../".repeat(deep.split('/').count() - 2);
        let stream = Tar::new()
            .file(&format!("models--Org--Model-A/blobs/{}", sha256(WEIGHTS)), WEIGHTS)
            .link(&deep, &format!("{up}blobs/{}", sha256(WEIGHTS)))
            .bytes();
        let dir = temp("long");
        let one = vec![wanted()[0].clone()];
        let m = receive(&stream[..], &dir.join("s"), &one, WEIGHTS.len() as u64).unwrap();
        assert!(m.entries[0].path.ends_with("model-00001-of-00004.safetensors"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn refusal(stream: Vec<u8>, declared: u64) -> String {
        let dir = temp("refuse");
        let r = receive(&stream[..], &dir.join("s"), &wanted(), declared).unwrap_err();
        let _ = fs::remove_dir_all(&dir);
        r
    }

    #[test]
    fn everything_outside_the_cache_shape_is_refused() {
        let a = "models--Org--Model-A";
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let w = sha256(WEIGHTS);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("another folder", Tar::new().file(&format!("models--Evil--X/blobs/{w}"), WEIGHTS).bytes()),
            ("a parent step", Tar::new().raw(&format!("{a}/../x/blobs/{w}"), WEIGHTS, tar::EntryType::Regular).bytes()),
            ("an absolute name", Tar::new().raw("/etc", b"", tar::EntryType::Directory).bytes()),
            ("an absolute name in the folder", Tar::new().raw(&format!("/{a}/blobs/{w}"), WEIGHTS, tar::EntryType::Regular).bytes()),
            ("a drive letter", Tar::new().raw("C:", b"", tar::EntryType::Directory).bytes()),
            // Raw: on Windows the builder takes a backslash for a separator and would write a
            // well-formed name, so the case would test nothing there.
            ("a backslash", Tar::new().raw(&format!("{a}\\blobs\\{w}"), WEIGHTS, tar::EntryType::Regular).bytes()),
            ("a device name", Tar::new().file(&format!("{a}/blobs/NUL"), WEIGHTS).bytes()),
            ("a blob not named by a hash", Tar::new().file(&format!("{a}/blobs/readme"), WEIGHTS).bytes()),
            ("a blob below blobs", Tar::new().file(&format!("{a}/blobs/x/{w}"), WEIGHTS).bytes()),
            ("a file named as a snapshot", Tar::new().file(&format!("{a}/snapshots/{rev}"), WEIGHTS).bytes()),
            ("a ref that is no commit", Tar::new().file(&format!("{a}/refs/main"), b"../../etc").bytes()),
            ("a ref too long to be one", Tar::new().file(&format!("{a}/refs/main"), &[b'0'; 300]).bytes()),
            ("a link in refs", Tar::new().link(&format!("{a}/refs/main"), &format!("../blobs/{w}")).bytes()),
            ("a link in trees", Tar::new().link(&format!("{a}/trees/x"), &format!("../blobs/{w}")).bytes()),
            ("a file at the top", Tar::new().file(&format!("{a}/{w}"), WEIGHTS).bytes()),
            ("a link out of the folder", Tar::new().link(&format!("{a}/snapshots/{rev}/m"), "../../../models--Evil--X/blobs/x").bytes()),
            ("a link to a non-blob", Tar::new().link(&format!("{a}/snapshots/{rev}/m"), "../../blobs/readme").bytes()),
            ("a link with the wrong depth", Tar::new().link(&format!("{a}/snapshots/{rev}/d/m"), &format!("../../blobs/{w}")).bytes()),
            ("an absolute link", Tar::new().link(&format!("{a}/snapshots/{rev}/m"), &format!("/blobs/{w}")).bytes()),
            ("a link in blobs", Tar::new().link(&format!("{a}/blobs/{w}"), &format!("../blobs/{w}")).bytes()),
        ];
        for (what, stream) in cases {
            let r = refusal(stream, 1 << 20);
            assert!(r.contains("not a folder of this model") || r.contains("malformed"), "{what}: {r}");
        }
        // A hard link, a fifo: no other entry type is taken.
        for kind in [tar::EntryType::Link, tar::EntryType::Fifo, tar::EntryType::Char] {
            let mut b = tar::Builder::new(Vec::new());
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(kind);
            h.set_size(0);
            b.append_link(&mut h, format!("{a}/blobs/{w}"), format!("{a}/blobs/{w}")).unwrap();
            let r = refusal(b.into_inner().unwrap(), 1 << 20);
            assert!(r.contains("not a folder of this model"), "{kind:?}: {r}");
        }
    }

    #[test]
    fn a_copy_is_refused_past_its_declared_size_a_wrong_hash_or_a_missing_revision() {
        assert!(refusal(cache_stream(), total() - 1).contains("more than the"));
        let a = "models--Org--Model-A";
        let lying = Tar::new().file(&format!("{a}/blobs/{}", sha256(b"other")), WEIGHTS).bytes();
        assert!(refusal(lying, 1 << 20).contains("does not match its checksum"));
        let lying_small = Tar::new().file(&format!("{a}/blobs/{}", git_sha1(b"other")), CONFIG).bytes();
        assert!(refusal(lying_small, 1 << 20).contains("does not match its checksum"));
        // Only the head's older revision: the folder the registry names is missing.
        let h = "models--dreamference--head";
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let only_old = Tar::new()
            .file(&format!("{a}/blobs/{}", sha256(WEIGHTS)), WEIGHTS)
            .link(&format!("{a}/snapshots/{rev}/model.safetensors"), &format!("../../blobs/{}", sha256(WEIGHTS)))
            .file(&format!("{h}/blobs/{}", sha256(OLD_HEAD)), OLD_HEAD)
            .link(&format!("{h}/snapshots/models-2026-10-27/model.safetensors"), &format!("../../blobs/{}", sha256(OLD_HEAD)))
            .bytes();
        assert!(refusal(only_old, 1 << 20).contains("has no models--dreamference--head at models-2026-11-01"));
        // A link to a blob that never came.
        let dangling = Tar::new()
            .link(&format!("{a}/snapshots/{rev}/model.safetensors"), &format!("../../blobs/{}", sha256(WEIGHTS)))
            .bytes();
        let one = vec![wanted()[0].clone()];
        let dir = temp("dangling");
        assert!(receive(&dangling[..], &dir.join("s"), &one, 1 << 20).unwrap_err().contains("does not carry"));
        // Cut short in the middle of a blob.
        let mut cut = cache_stream();
        cut.truncate(2048);
        assert!(receive(&cut[..], &dir.join("t"), &wanted(), total()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_that_meet_on_windows_are_refused() {
        let a = "models--Org--Model-A";
        let rev = "0123456789abcdef0123456789abcdef01234567";
        let w = sha256(WEIGHTS);
        let one = vec![wanted()[0].clone()];
        let dir = temp("case");
        let twice = Tar::new()
            .file(&format!("{a}/blobs/{w}"), WEIGHTS)
            .link(&format!("{a}/snapshots/{rev}/Model.safetensors"), &format!("../../blobs/{w}"))
            .link(&format!("{a}/snapshots/{rev}/model.safetensors"), &format!("../../blobs/{w}"))
            .bytes();
        assert!(receive(&twice[..], &dir.join("s"), &one, 1 << 20).unwrap_err().contains("twice"));
        let file_and_folder = Tar::new()
            .file(&format!("{a}/blobs/{w}"), WEIGHTS)
            .link(&format!("{a}/snapshots/{rev}/x"), &format!("../../blobs/{w}"))
            .link(&format!("{a}/snapshots/{rev}/X/y"), &format!("../../../blobs/{w}"))
            .bytes();
        assert!(receive(&file_and_folder[..], &dir.join("t"), &one, 1 << 20).unwrap_err().contains("both a file and a folder"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_staged_file_altered_after_it_arrived_is_not_adopted() {
        let dir = temp("altered");
        let staging = dir.join("s");
        let manifest = receive(&cache_stream()[..], &staging, &wanted(), total()).unwrap();
        let weights = manifest.entries.iter().find(|e| e.path == "model.safetensors" && e.folder == "Model-A").unwrap();
        let path = staging.join(FILES).join(&weights.file);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(&path, &bytes).unwrap();
        let models = dir.join("models");
        assert!(prepare(&staging, &models, "x").unwrap_err().contains("does not match its checksum"));
        // Appended to: the same bytes first, then more.
        bytes[0] ^= 1;
        bytes.extend_from_slice(b"more");
        fs::write(&path, &bytes).unwrap();
        assert!(prepare(&staging, &models, "y").unwrap_err().contains("does not match its checksum"));
        assert_eq!(fs::read_dir(&models).unwrap().count(), 0, "nothing incoming is left behind");
        // A manifest edited to name a path outside the folder.
        let text = fs::read_to_string(staging.join(MANIFEST)).unwrap().replacen("\tmodel.safetensors\t", "\t../x\t", 1);
        assert!(Manifest::parse(&text).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_swap_that_cannot_finish_puts_the_old_folders_back() {
        let dir = temp("undo");
        let models = dir.join("models");
        fs::create_dir_all(models.join("Model-A")).unwrap();
        fs::write(models.join("Model-A").join("old"), b"old").unwrap();
        let staging = dir.join("s");
        receive(&cache_stream()[..], &staging, &wanted(), total()).unwrap();
        let mut prepared = prepare(&staging, &models, "u").unwrap();
        // The second folder's incoming copy vanished: its rename fails.
        fs::remove_dir_all(&prepared.moves[1].0).unwrap();
        prepared.moves[1].0 = models.join("gone");
        assert!(swap(&prepared, "u", std::time::Duration::ZERO).is_err());
        assert_eq!(fs::read(models.join("Model-A").join("old")).unwrap(), b"old");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replayed_adoption_recovers_a_partly_committed_generation() {
        for first_in_place in [true, false] {
            let dir = temp("replay-swap");
            let tag = "replay";
            let staging = dir.join(tag);
            let models = dir.join("models");
            receive(&cache_stream()[..], &staging, &wanted(), total()).unwrap();
            let prepared = prepare(&staging, &models, tag).unwrap();
            for (_, target) in &prepared.moves {
                fs::create_dir(target).unwrap();
                fs::write(target.join("old"), b"previous generation").unwrap();
            }

            let (incoming, target) = &prepared.moves[0];
            let aside = target.with_file_name(format!(
                "{}.old-{tag}",
                target.file_name().unwrap().to_string_lossy()
            ));
            fs::rename(target, &aside).unwrap();
            if first_in_place {
                fs::rename(incoming, target).unwrap();
            }

            adopt(&staging, &models, &|request| {
                let result = swap(&request.prepared, &request.tag, std::time::Duration::ZERO);
                request.done.send(result).unwrap();
                Ok(())
            })
            .unwrap();
            assert_eq!(fs::read(models.join("Model-A/model.safetensors")).unwrap(), WEIGHTS);
            assert_eq!(fs::read(models.join("head/model.safetensors")).unwrap(), HEAD);
            assert_eq!(fs::read_dir(&models).unwrap().count(), 2);
            fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn the_inbox_lists_ready_copies_without_a_result() {
        let dir = temp("inbox");
        let inbox = dir.join(INBOX);
        for (name, ready, result) in [("a", true, false), ("b", true, true), ("c", false, false)] {
            fs::create_dir_all(inbox.join(name)).unwrap();
            if ready {
                fs::write(inbox.join(name).join(READY), "").unwrap();
            }
            if result {
                fs::write(inbox.join(name).join(RESULT), "{}").unwrap();
            }
        }
        assert_eq!(pending(&dir), vec![inbox.join("a")]);
        let ok = Prepared { moves: vec![(PathBuf::from("x.incoming"), PathBuf::from("Model-A"))], files: 3, bytes: 9 };
        assert_eq!(result_json("k", &Ok(ok)), "{\"model\":\"k\",\"added\":3,\"bytes\":9,\"folders\":[\"Model-A\"]}");
        assert_eq!(result_json("k", &Err("no \"room\"".into())), "{\"model\":\"k\",\"error\":\"no \\\"room\\\"\"}");
        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn the_service_sid_is_windows_own() {
        // `sc showsid TrustedInstaller`.
        assert_eq!(service_sid("TrustedInstaller"), "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");
        assert!(staging_sddl("S-1-5-80-1", "S-1-5-21-2").starts_with("D:P("), "protected: nothing inherited from jobs");
    }

    fn answer(dir: &Path, stream: &[u8], declared: &str, free: Option<u64>, wait: std::time::Duration) -> Answer {
        let w = wanted();
        serve_receive(dir, "the-key", declared, Some(&w), free, stream, &|p| fs::create_dir(p), wait)
    }

    #[test]
    fn interrupted_copy_resumes_and_rechecks_retained_and_installed_files() {
        let root = temp("resume");
        let jobs = root.join("jobs");
        let models = root.join("models");
        let w = wanted();
        let rev = &w[0].revision;
        let a = w[0].cache_folder();
        let h = w[1].cache_folder();
        let hash = sha256(WEIGHTS);
        let other = sha256(HEAD);
        let partial = partial_dir(&jobs, "the-key");
        let seen = |stream: &[u8], size: u64| answer(&jobs, stream, &size.to_string(), None, std::time::Duration::ZERO);
        let full = Tar::new().file(&format!("{a}/blobs/{hash}"), WEIGHTS)
            .file(&format!("{h}/blobs/{other}"), HEAD).bytes();
        assert!(model_have(&jobs, "the-key", &w).is_empty());
        // Cut inside the second payload, and once exactly at its header.
        for end in [1539, 1024] {
            assert_eq!(seen(&full[..end], total()).code, 1);
            assert!(!partial.join(READY).exists());
            assert_eq!(fs::read_dir(partial.join(FILES)).unwrap().count(), 1);
            assert_eq!(model_have(&jobs, "the-key", &w), BTreeMap::from([(hash.clone(), WEIGHTS.len() as u64)]));
        }
        let layout = || Tar::new()
            .link(&format!("{a}/snapshots/{rev}/model.bin"), &format!("../../blobs/{hash}"))
            .link(&format!("{h}/snapshots/{}/head.bin", w[1].revision), &format!("../../blobs/{other}"));
        let rest = layout().file(&format!("{h}/blobs/{other}"), HEAD).bytes();
        let adopt_now = || adopt(&partial, &models, &|r| { let _ = r.done.send(swap(&r.prepared, &r.tag, std::time::Duration::ZERO)); Ok(()) });
        assert!(seen(&rest, HEAD.len() as u64).line.contains("staged"));
        fs::write(partial.join(FILES).join(&hash), vec![0; WEIGHTS.len()]).unwrap();
        assert!(adopt_now().unwrap_err().contains("checksum"));
        assert!(!model_have(&jobs, "the-key", &w).contains_key(&hash));
        let repair = layout().file(&format!("{a}/blobs/{hash}"), WEIGHTS).bytes();
        assert!(seen(&repair, WEIGHTS.len() as u64).line.contains("staged"));
        adopt_now().unwrap();
        assert!(!partial.join(FILES).exists());
        assert_eq!(fs::read(models.join(w[0].flat_folder()).join("model.bin")).unwrap(), WEIGHTS);
        assert_eq!(model_have(&jobs, "the-key", &w).len(), 2);
        let mut newer = w.clone();
        newer[0].revision.push('a');
        assert!(!model_have(&jobs, "the-key", &newer).contains_key(&hash));
        // With both objects installed, a layout-only transfer has zero payload bytes.
        assert!(seen(&layout().bytes(), 0).line.contains("staged"));
        adopt_now().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pax_payload_sizes_are_used_for_hashing_and_the_declared_budget() {
        // The layout Python's tarfile emits for a shard above the octal size field's limit.
        // A short payload with the same PAX size override exercises the wire format exactly.
        let mut tar = Tar::new();
        let hash = sha256(WEIGHTS);
        let size = WEIGHTS.len().to_string();
        tar.0.append_pax_extensions([("size", size.as_bytes())]).unwrap();
        let mut header = tar::Header::new_ustar();
        header.set_path(format!("models--Org--Model-A/blobs/{hash}")).unwrap();
        header.set_mode(0o644);
        header.set_size(0);
        header.set_cksum();
        tar.0.append(&header, WEIGHTS).unwrap();
        let w = &wanted()[..1];
        let stream = tar.link(&format!("{}/snapshots/{}/weights", w[0].cache_folder(), w[0].revision),
                              &format!("../../blobs/{hash}")).bytes();
        let dir = temp("pax-size");
        assert!(receive(&stream[..], &dir, w, WEIGHTS.len() as u64 - 1).unwrap_err().contains("more than the"));
        let manifest = receive(&stream[..], &dir, w, WEIGHTS.len() as u64).unwrap();
        assert_eq!(manifest.entries[0].size, WEIGHTS.len() as u64);
        assert_eq!(fs::read(dir.join(FILES).join(&hash)).unwrap(), WEIGHTS);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn idle_partials_are_logged_and_expire_under_the_writer_lock() {
        let root = temp("expire");
        let jobs = root.join("jobs");
        let dir = partial_dir(&jobs, "the-key");
        let full = cache_stream();
        let data = full.windows(WEIGHTS.len()).position(|window| window == WEIGHTS).unwrap();
        let cut = &full[..data + 512];
        assert_eq!(answer(&jobs, cut, &total().to_string(), None, std::time::Duration::ZERO).code, 1);
        let mut logged = BTreeMap::new();
        let messages = std::cell::RefCell::new(Vec::new());
        let say = |line| messages.borrow_mut().push(line);
        maintain_partials(&jobs, &mut logged, &say);
        assert!(messages.borrow()[0].contains("kept 1 verified files"));
        maintain_partials(&jobs, &mut logged, &say);
        assert_eq!(messages.borrow().len(), 1);
        let files = dir.join(FILES);
        // File handles to directories on Windows require BACKUP_SEMANTICS and write attributes.
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};
            options.access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        options.open(&files).unwrap().set_modified(std::time::SystemTime::now() - KEEP_PARTIAL).unwrap();
        let writer = WriterLock::try_acquire(&dir.join("lock"), false).unwrap();
        maintain_partials(&jobs, &mut logged, &say);
        assert!(files.exists());
        drop(writer);
        maintain_partials(&jobs, &mut logged, &say);
        assert!(!files.exists());
        assert!(messages.borrow().last().unwrap().contains("expired"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_forced_command_waits_for_the_service_and_answers_as_the_linux_node() {
        let dir = temp("serve");
        let jobs = dir.join("jobs");
        let models = dir.join("models");
        let stop = std::sync::atomic::AtomicBool::new(false);
        let swapped = std::sync::Mutex::new(Vec::new());
        let answered = std::thread::scope(|scope| {
            scope.spawn(|| {
                adopter_loop(&jobs, &models, &stop, &|req: SwapRequest| {
                    swapped.lock().unwrap().push(req.tag.clone());
                    let _ = req.done.send(swap(&req.prepared, &req.tag, std::time::Duration::ZERO));
                    Ok(())
                }, &|_| {});
            });
            let a = answer(&jobs, &cache_stream(), &total().to_string(), Some(u64::MAX), std::time::Duration::from_secs(30));
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            a
        });
        assert_eq!(answered.code, 0, "{}", answered.line);
        assert!(answered.line.starts_with("{\"model\":\"the-key\",\"added\":4,"), "{}", answered.line);
        assert_eq!(swapped.lock().unwrap().len(), 1);
        assert_eq!(fs::read(models.join("head").join("model.safetensors")).unwrap(), HEAD);
        assert!(!partial_dir(&jobs, "the-key").join(FILES).exists(), "verified payloads released after adoption");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_forced_command_refuses_before_reading_and_fails_without_the_service() {
        let dir = temp("serve-refuse");
        let jobs = dir.join("jobs");
        let w = wanted();
        let unknown = serve_receive(&jobs, "x", "10", None, None, &b""[..], &|p| fs::create_dir(p), std::time::Duration::ZERO);
        assert_eq!(unknown.code, 2);
        assert!(unknown.line.contains("not a model this node knows"));
        for bad in ["", "-1", "1e9", "99999999999999999999", " 5"] {
            assert_eq!(serve_receive(&jobs, "k", bad, Some(&w), None, &b""[..], &|p| fs::create_dir(p), std::time::Duration::ZERO).code, 2, "{bad:?}");
        }
        let full = answer(&jobs, &cache_stream(), &total().to_string(), Some(space_needed(total()) - 1), std::time::Duration::ZERO);
        assert_eq!(full.code, 2);
        assert!(full.line.contains("GiB free"), "{}", full.line);
        // A malformed copy keeps only completed payloads, and is never ready.
        let bad = answer(&jobs, &cache_stream(), &(total() - 1).to_string(), None, std::time::Duration::ZERO);
        assert_eq!(bad.code, 1);
        assert!(bad.line.contains("nothing was added"), "{}", bad.line);
        assert!(pending(&jobs).is_empty());
        // No service: the copy stays staged and ready, and the sender hears why.
        let waiting = answer(&jobs, &cache_stream(), &total().to_string(), None, std::time::Duration::ZERO);
        assert_eq!(waiting.code, 1);
        assert!(waiting.line.contains("has not taken it in"), "{}", waiting.line);
        assert_eq!(pending(&jobs).len(), 1);
        // The service then fails to put it in place: the result says so, nothing incoming stays.
        let models = dir.join("models");
        let failed = adopt(&pending(&jobs)[0], &models, &|_req: SwapRequest| Err("engine loop gone".to_string()));
        assert!(failed.is_err());
        assert_eq!(fs::read_dir(&models).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_writer_lock_is_exclusive_until_dropped_and_not_created_unless_asked() {
        let dir = temp("writerlock");
        let path = dir.join("lock");
        assert!(WriterLock::try_acquire(&path, false).is_err(), "create=false must not make the file");
        assert!(!path.exists());
        let first = WriterLock::try_acquire(&path, true).unwrap();
        assert!(WriterLock::try_acquire(&path, false).is_err(), "a second holder is refused while the first lives");
        drop(first);
        let again = WriterLock::try_acquire(&path, false).unwrap();
        drop(again);
        let _ = fs::remove_dir_all(&dir);
    }
}
