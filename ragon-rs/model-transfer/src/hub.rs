//! Translate the Hugging Face cache on Unix nodes to and from the portable inventory.
use super::*;
use std::io::BufReader;

fn digest(path: &Path) -> io::Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut BufReader::new(File::open(path)?), &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

fn visit(
    root: &Path,
    snapshot: &Path,
    dir: &Path,
    entries: &mut Vec<Member>,
    blobs: &mut BTreeMap<String, (PathBuf, u64)>,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            visit(root, snapshot, &path, entries, blobs)?;
            continue;
        }
        let name = path
            .strip_prefix(snapshot)
            .map_err(io::Error::other)?
            .to_str()
            .ok_or_else(|| invalid("non-Unicode snapshot path"))?
            .replace(std::path::MAIN_SEPARATOR, "/");
        let (file, hash) = if kind.is_symlink() {
            let target = fs::canonicalize(&path)?;
            if target.parent() != Some(fs::canonicalize(root.join("blobs"))?.as_path()) {
                return Err(invalid("snapshot link leaves the repository's blobs"));
            }
            let name = target
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| hash_name(s))
                .ok_or_else(|| invalid("invalid blob digest"))?
                .to_owned();
            (target, name)
        } else if kind.is_file() {
            (path.clone(), digest(&path)?)
        } else {
            return Err(invalid("unexpected snapshot file type"));
        };
        let size = plain(&file)?.len();
        blobs.entry(hash.clone()).or_insert((file, size));
        entries.push(Member {
            path: name,
            hash,
            size,
        });
    }
    Ok(())
}

impl Source {
    pub fn hub(hub: &Path, wanted: &[(String, String)]) -> io::Result<Self> {
        let mut folders = Vec::new();
        let mut blobs = BTreeMap::new();
        for (repo, revision) in wanted {
            let root = hub.join(format!("models--{}", repo.replace('/', "--")));
            let snapshots = root.join("snapshots");
            let mut snapshot = revision.clone();
            if !snapshots.join(revision).is_dir() {
                let reference = root.join("refs").join(revision);
                let mut text = String::new();
                File::open(reference)?.take(100).read_to_string(&mut text)?;
                snapshot = text.trim().into();
                if snapshot.len() != 40 || !hash_name(&snapshot) {
                    return Err(invalid("invalid snapshot ref"));
                }
            }
            let dir = snapshots.join(&snapshot);
            plain(&dir)?;
            let mut files = Vec::new();
            visit(&root, &dir, &dir, &mut files, &mut blobs)?;
            files.sort_by(|a, b| a.path.cmp(&b.path));
            folders.push(Snapshot {
                repo: repo.clone(),
                revision: revision.clone(),
                snapshot,
                files,
            });
        }
        let inventory = Inventory { folders };
        inventory.validate(wanted)?;
        Ok(Self { inventory, blobs })
    }

    #[cfg(unix)]
    pub fn install_hub(&self, hub: &Path) -> io::Result<()> {
        // Check existing immutable paths before publishing new ones. A conflicting
        // snapshot needs repair by the owner; never replace a file in a serving model.
        for folder in &self.inventory.folders {
            let root = hub.join(format!("models--{}", folder.repo.replace('/', "--")));
            checked_dir(&root)?;
            let blobs = root.join("blobs");
            checked_dir(&blobs)?;
            let snapshots = root.join("snapshots");
            checked_dir(&snapshots)?;
            let dest = snapshots.join(&folder.snapshot);
            let staging = if dest.try_exists()? {
                if !plain(&dest)?.is_dir() {
                    return Err(invalid("invalid snapshot directory"));
                }
                None
            } else {
                Some(
                    tempfile::Builder::new()
                        .prefix(".ragon-incoming-")
                        .tempdir_in(&snapshots)?,
                )
            };
            let tree = staging.as_ref().map_or(dest.as_path(), |tmp| tmp.path());
            let mut checked = BTreeSet::new();
            for entry in &folder.files {
                let blob = blobs.join(&entry.hash);
                if checked.insert(&entry.hash) {
                    match fs::hard_link(&self.blobs[&entry.hash].0, &blob) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            if !plain(&blob)?.is_file() || plain(&blob)?.len() != entry.size {
                                return Err(invalid(
                                    "existing cache blob differs from the verified copy",
                                ));
                            }
                            copy_verified(File::open(blob)?, io::sink(), &entry.hash, entry.size)?;
                        }
                        Err(e) => return Err(e),
                    }
                }
                let mut place = tree.to_owned();
                let mut parts = entry.path.split('/').peekable();
                while let Some(part) = parts.next() {
                    place.push(part);
                    if parts.peek().is_some() {
                        checked_dir(&place)?;
                    }
                }
                let link = format!(
                    "{}blobs/{}",
                    "../".repeat(entry.path.split('/').count() + 1),
                    entry.hash
                );
                match std::os::unix::fs::symlink(&link, &place) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                        let meta = fs::symlink_metadata(&place)?;
                        if meta.is_symlink() && fs::read_link(&place)? == Path::new(&link) {
                            continue;
                        }
                        if !meta.is_file() || meta.len() != entry.size {
                            return Err(invalid("existing snapshot differs"));
                        }
                        copy_verified(File::open(place)?, io::sink(), &entry.hash, entry.size)?;
                    }
                    Err(e) => return Err(e),
                }
            }
            if let Some(staging) = staging {
                fs::rename(staging.path(), &dest)?;
            }
        }
        for folder in &self.inventory.folders {
            if folder.revision != folder.snapshot {
                let refs = hub
                    .join(format!("models--{}", folder.repo.replace('/', "--")))
                    .join("refs");
                checked_dir(&refs)?;
                let mut tmp = tempfile::NamedTempFile::new_in(&refs)?;
                tmp.write_all(folder.snapshot.as_bytes())?;
                tmp.as_file().sync_all()?;
                tmp.persist(refs.join(&folder.revision))?;
            }
        }
        Ok(())
    }
}

#[cfg(unix)]
fn checked_dir(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && plain(path)?.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}
