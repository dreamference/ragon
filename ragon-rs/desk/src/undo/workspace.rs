//! All workspace I/O is relative to an open directory, with single-component, no-follow lookups.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

mod mutation;
#[cfg_attr(unix, path = "workspace/os_unix.rs")]
#[cfg_attr(windows, path = "workspace/os_windows.rs")]
pub(super) mod os;
use mutation::{Mutation, PrivateStage};
#[cfg(test)]
use os::move_exclusive;
use os::{FileType, directory, entry_mount, mount_id, open_root};

use super::git_store::{self, RelPath, TreeEntry};
use super::{OversizedFile, SnapshotKind, SnapshotRecord, UndoError};

fn changed() -> UndoError {
    UndoError::UnsafeFolder(
        "Desk folder changed during the operation. Retry with a fresh snapshot.".into(),
    )
}

fn mount_error() -> UndoError {
    UndoError::UnsafeFolder("cannot verify a single mount for the Desk operation".into())
}

fn unavailable_stage() -> UndoError {
    UndoError::UnsafeFolder(
        "undo requires private staging on the selected folder's filesystem".into(),
    )
}

#[derive(Debug, Clone)]
pub(super) struct Workspace {
    name: PathBuf,
    root: Arc<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Stamp {
    dev: u64,
    ino: os::Ino,
    mode: u32,
    links: u64,
    size: u64,
    changed: i64,
    nanos: i64,
    #[serde(default)]
    modified: i64,
    #[serde(default)]
    modified_nanos: i64,
}

impl Stamp {
    fn kind(self) -> FileType {
        FileType::from_raw_mode(self.mode as _)
    }

    /// Whether a folder above an open one is still what it was. Where a move cannot be excluded its
    /// times tell of one. On Windows the pin of the folder excludes it, and NTFS may write the times late.
    fn same_ancestor(self, other: Self) -> bool {
        if cfg!(windows) {
            self.same_dir(other)
        } else {
            self == other
        }
    }

    fn same_dir(self, other: Self) -> bool {
        self.kind() == FileType::Directory
            && other.kind() == FileType::Directory
            && self.dev == other.dev
            && self.ino == other.ino
    }

    pub(super) fn for_file(file: &File) -> Result<Self, UndoError> {
        Ok(os::stat(file)?)
    }

    pub(super) fn single_regular(self) -> bool {
        self.kind() == FileType::RegularFile && self.links == 1
    }
}

#[derive(Default)]
pub(super) struct Scan {
    // During restore, keep the captured directory inodes alive so that a later lookup
    // cannot mistake a recycled device/inode number for the captured directory.
    pinned_dirs: Option<Vec<File>>,
    seen: BTreeMap<RelPath, Stamp>,
    protected_dirs: BTreeSet<RelPath>,
    pub(super) entries: BTreeMap<RelPath, TreeEntry>,
    pub(super) empty_dirs: Vec<String>,
    pub(super) oversized: Vec<OversizedFile>,
    pub(super) unkept: Vec<String>,
    /// The folders and links with named streams, which no snapshot holds (Windows).
    pub(super) streamed: BTreeSet<RelPath>,
}

/// What [`Workspace::restore`] left in the folder, and whether it changed anything.
pub(super) struct Restored {
    pub(super) oversized: Vec<String>,
    pub(super) streamed: Vec<String>,
    pub(super) unset_attributes: Vec<String>,
    pub(super) changed: bool,
}

/// The folders that `record`, whose files are `files`, needs.
fn record_dirs(
    record: &SnapshotRecord,
    files: &BTreeMap<RelPath, TreeEntry>,
) -> Result<BTreeSet<RelPath>, UndoError> {
    let mut dirs = BTreeSet::new();
    for rel in files.keys() {
        dirs.extend(rel.ancestors());
    }
    for empty in &record.empty_dirs {
        let rel = RelPath::from_bytes(empty.as_bytes())?;
        dirs.extend(rel.ancestors());
        dirs.insert(rel);
    }
    for o in &record.oversized {
        dirs.extend(RelPath::from_bytes(o.path.as_bytes())?.ancestors());
    }
    Ok(dirs)
}

impl Scan {
    /// The folders and links that `record` does not have and that stay because of their streams.
    pub(super) fn left_for_streams(
        &self,
        record: &SnapshotRecord,
        files: &BTreeMap<RelPath, TreeEntry>,
    ) -> Result<BTreeSet<RelPath>, UndoError> {
        let dirs = record_dirs(record, files)?;
        let surplus = |rel: &&RelPath| !dirs.contains(*rel) && !files.contains_key(*rel);
        Ok(self.streamed.iter().filter(surplus).cloned().collect())
    }

    /// Whether restoring `record` would change the folder, `left` staying where it is.
    pub(super) fn differs(
        &self,
        record: &SnapshotRecord,
        files: &BTreeMap<RelPath, TreeEntry>,
        left: &BTreeSet<RelPath>,
    ) -> Result<bool, UndoError> {
        let present = self.entries.iter().filter(|(rel, _)| !left.contains(*rel));
        let changed = if record.lacks_attributes() {
            present.map(|(rel, e)| (rel, &e.mode, &e.oid)).ne(files.iter().map(|(rel, e)| (rel, &e.mode, &e.oid)))
        } else {
            present.ne(files.iter())
        };
        Ok(changed || self.folders_differ(record, left)?)
    }

    /// Whether restoring `record` would add or remove an empty folder. One that differs only by a
    /// file too large to store, or that is in `left`, does not count: no restore can change it.
    fn folders_differ(
        &self,
        record: &SnapshotRecord,
        left: &BTreeSet<RelPath>,
    ) -> Result<bool, UndoError> {
        for dir in &record.empty_dirs {
            let rel = RelPath::from_bytes(dir.as_bytes())?;
            let there = self.protected_dirs.contains(&rel)
                || self.seen.get(&rel).is_some_and(|s| s.kind() == FileType::Directory);
            if !there {
                return Ok(true);
            }
        }
        Ok(self.empty_dirs.iter().any(|dir| {
            !record.empty_dirs.contains(dir)
                && !left.iter().any(|rel| rel.as_bytes() == dir.as_bytes())
                && !record.oversized.iter().any(|o| super::path_has_dir_prefix(&o.path, dir))
        }))
    }
}

fn stamp(dir: &File, name: &OsStr) -> Result<Option<Stamp>, UndoError> {
    match os::stat_at(dir, name) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn verify(dir: &File, name: &OsStr, expected: Option<Stamp>) -> Result<(), UndoError> {
    let actual = stamp(dir, name)?;
    if actual == expected || actual.zip(expected).is_some_and(|(a, b)| a.same_dir(b)) {
        Ok(())
    } else {
        Err(changed())
    }
}

fn metadata_name(rel: &RelPath) -> Result<String, UndoError> {
    std::str::from_utf8(rel.as_bytes())
        .map(str::to_owned)
        .map_err(|_| {
            UndoError::InvalidPath("cannot record a non-UTF-8 omission or empty directory".into())
        })
}

impl Workspace {
    pub(super) fn open(name: &Path) -> Result<Self, UndoError> {
        Ok(Self {
            name: name.into(),
            root: Arc::new(open_root(name)?),
        })
    }

    fn verify_root(&self) -> Result<(), UndoError> {
        let named = open_root(&self.name)?;
        if Stamp::for_file(&self.root)?.same_dir(Stamp::for_file(&named)?)
            && mount_id(&self.root)? == mount_id(&named)?
        {
            Ok(())
        } else {
            Err(changed())
        }
    }

    pub(super) fn capture(
        &self,
        store: &Path,
        max: u64,
        kind: SnapshotKind,
    ) -> Result<Scan, UndoError> {
        self.verify_root()?;
        let mut scan = Scan {
            // Windows moves no directory that has an open one in it, and NTFS and ReFS give a number
            // only once.
            pinned_dirs: (cfg!(unix) && kind == SnapshotKind::BeforeUndo).then(Vec::new),
            ..Scan::default()
        };
        Self::visit(store, &self.root, None, true, max, &mut scan)?;
        self.verify_root()?;
        scan.empty_dirs.sort();
        scan.oversized.sort_by(|a, b| a.path.cmp(&b.path));
        scan.unkept.sort();
        Ok(scan)
    }

    fn visit(
        store: &Path,
        dir: &File,
        prefix: Option<&RelPath>,
        folder_rights: bool,
        max: u64,
        scan: &mut Scan,
    ) -> Result<(), UndoError> {
        let start = Stamp::for_file(dir)?;
        let mount = mount_id(dir)?;
        let mut empty = true;
        for bytes in &os::names(dir)? {
            empty = false;
            if git_store::is_git_reserved_name(bytes) {
                if let Some(p) = prefix {
                    scan.protected_dirs.extend(p.ancestors());
                    scan.protected_dirs.insert(p.clone());
                }
                continue;
            }
            let name = &*os::name(bytes);
            let rel = match prefix {
                Some(p) => p.child(bytes)?,
                None => RelPath::root_child(bytes)?,
            };
            let current = stamp(dir, name)?.ok_or_else(changed)?;
            if matches!(
                current.kind(),
                FileType::Directory | FileType::RegularFile | FileType::Symlink
            ) && (current.dev != start.dev || entry_mount(dir, name)? != mount)
            {
                return Err(mount_error());
            }
            scan.seen.insert(rel.clone(), current);
            let (mode, oid, streams) = match current.kind() {
                FileType::Directory => {
                    let child = directory(dir, name)?;
                    if mount_id(&child)? != mount || !current.same_dir(Stamp::for_file(&child)?) {
                        return Err(changed());
                    }
                    if !os::streams(&child)?.is_empty() {
                        scan.unkept.push(rel.display_lossy());
                        scan.streamed.insert(rel.clone());
                    }
                    let rights = folder_rights && os::has_folder_rights(dir, &child)?;
                    Self::visit(store, &child, Some(&rel), rights, max, scan)?;
                    if let Some(pins) = &mut scan.pinned_dirs {
                        pins.push(child);
                    }
                    verify(dir, name, Some(current))?;
                    continue;
                }
                FileType::RegularFile if current.size > max => {
                    scan.oversized.push(OversizedFile {
                        path: metadata_name(&rel)?,
                        bytes: current.size,
                    });
                    scan.protected_dirs.extend(rel.ancestors());
                    continue;
                }
                FileType::RegularFile => {
                    let file = os::open_file(dir, name)?;
                    if mount_id(&file)? != mount || Stamp::for_file(&file)? != current {
                        return Err(changed());
                    }
                    let (named, unread) = os::file_streams(&file, max)?;
                    if unread {
                        scan.unkept.push(rel.display_lossy());
                    }
                    let bytes = named.iter().fold(current.size, |sum, (_, size)| sum.saturating_add(*size));
                    if bytes > max {
                        scan.oversized.push(OversizedFile { path: metadata_name(&rel)?, bytes });
                        scan.unkept.push(rel.display_lossy());
                        scan.protected_dirs.extend(rel.ancestors());
                        continue;
                    }
                    let mode = os::stored_mode(current, dir, &file, folder_rights)?;
                    let mut streams = BTreeMap::new();
                    for (name, size) in &named {
                        let stream = os::open_stream(&file, name, *size)?.take(*size);
                        streams.insert(name.clone(), git_store::hash_blob(store, stream)?);
                    }
                    let oid = git_store::hash_blob(store, file.try_clone()?.take(current.size))?;
                    if os::file_streams(&file, max)?.0 != named {
                        return Err(changed());
                    }
                    (mode, oid, streams)
                }
                FileType::Symlink => {
                    let target = os::read_link(dir, name)?;
                    if !os::streams_at(dir, name)?.is_empty() {
                        scan.unkept.push(rel.display_lossy());
                        scan.streamed.insert(rel.clone());
                    }
                    (
                        "120000",
                        git_store::hash_blob(store, io::Cursor::new(target))?,
                        BTreeMap::new(),
                    )
                }
                _ => continue,
            };
            verify(dir, name, Some(current))?;
            scan.entries.insert(
                rel,
                TreeEntry {
                    mode: mode.into(),
                    oid,
                    streams,
                },
            );
        }
        if empty && let Some(p) = prefix {
            scan.empty_dirs.push(metadata_name(p)?);
        }
        if Stamp::for_file(dir)? != start {
            return Err(changed());
        }
        Ok(())
    }

    /// Reopen the parent through the selected root, verifying each component against the scan.
    fn parent(&self, rel: &RelPath, scan: &Scan) -> Result<File, UndoError> {
        self.verify_root()?;
        let mut dir = self.root.try_clone()?;
        for ancestor in rel.ancestors() {
            let child = directory(&dir, &leaf(&ancestor))?;
            if mount_id(&child)? != mount_id(&self.root)?
                || !scan
                    .seen
                    .get(&ancestor)
                    .is_some_and(|s| Stamp::for_file(&child).is_ok_and(|c| s.same_dir(c)))
            {
                return Err(changed());
            }
            dir = child;
        }
        Ok(dir)
    }

    /// Reopen the parent and snapshot strict in-tree ancestors immediately before a single
    /// cross-directory move so `verify_after_move` can detect any concurrent parent relocation.
    pub(super) fn verified_parent(
        &self,
        rel: &RelPath,
        scan: &Scan,
    ) -> Result<VerifiedParent, UndoError> {
        self.verify_root()?;
        let ancestors = rel.ancestors();
        #[cfg(unix)]
        let root = self.root.try_clone()?;
        // From here to the drop of the answer no folder from the selected one down to the parent can
        // be moved, renamed or replaced: each is opened in the pinned one above it.
        #[cfg(windows)]
        let root = {
            let root = os::pin_root(&self.name)?;
            if !Stamp::for_file(&root)?.same_dir(Stamp::for_file(&self.root)?) {
                return Err(changed());
            }
            root
        };
        if ancestors.is_empty() {
            #[cfg(target_vendor = "apple")]
            verify_apple_containment(&self.root, &root)?;
            return Ok(VerifiedParent {
                dir: root,
                rel: rel.clone(),
                strict_ancestors: Vec::new(),
                #[cfg(windows)]
                _pins: Vec::new(),
            });
        }
        #[cfg(windows)]
        let mut pins = Vec::with_capacity(ancestors.len());
        let mut strict_ancestors = Vec::with_capacity(ancestors.len());
        strict_ancestors.push(Stamp::for_file(&self.root)?);
        let mut dir = root;
        for (idx, ancestor) in ancestors.iter().enumerate() {
            #[cfg(unix)]
            let child = directory(&dir, &leaf(ancestor))?;
            #[cfg(windows)]
            let child = os::pin_directory(&dir, &leaf(ancestor))?;
            let child_stamp = Stamp::for_file(&child)?;
            if mount_id(&child)? != mount_id(&self.root)?
                || !scan
                    .seen
                    .get(ancestor)
                    .is_some_and(|s| s.same_dir(child_stamp))
            {
                return Err(changed());
            }
            if idx + 1 < ancestors.len() {
                strict_ancestors.push(child_stamp);
            }
            #[cfg(unix)]
            {
                dir = child;
            }
            #[cfg(windows)]
            pins.push(std::mem::replace(&mut dir, child));
        }
        #[cfg(target_vendor = "apple")]
        verify_apple_containment(&self.root, &dir)?;
        Ok(VerifiedParent {
            dir,
            rel: rel.clone(),
            strict_ancestors,
            #[cfg(windows)]
            _pins: pins,
        })
    }

    /// Verify that `vp.dir` remained attached inside `self.root` across the preceding move.
    /// Strict ancestors above `vp.dir` are untouched by a move on `vp.dir`, so moving `vp.dir`
    /// out of (or out and back into) its parent changes at least the deepest strict ancestor stamp.
    pub(super) fn verify_after_move(&self, vp: &VerifiedParent) -> Result<(), UndoError> {
        self.verify_root()?;
        let ancestors = vp.rel.ancestors();
        if !ancestors.is_empty() {
            if !Stamp::for_file(&self.root)?.same_ancestor(vp.strict_ancestors[0]) {
                return Err(changed());
            }
            let mut dir = self.root.try_clone()?;
            for (idx, ancestor) in ancestors.iter().enumerate() {
                let child = directory(&dir, &leaf(ancestor))?;
                let child_stamp = Stamp::for_file(&child)?;
                if idx + 1 < ancestors.len() {
                    if !child_stamp.same_ancestor(vp.strict_ancestors[idx + 1]) {
                        return Err(changed());
                    }
                } else if !child_stamp.same_dir(Stamp::for_file(&vp.dir)?) {
                    return Err(changed());
                }
                dir = child;
            }
        }
        #[cfg(target_vendor = "apple")]
        verify_apple_containment(&self.root, &vp.dir)?;
        Ok(())
    }

    pub(super) fn create_draft(
        &self,
        store: &Path,
        rel: &RelPath,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> Result<Stamp, UndoError> {
        self.verify_root()?;
        let mount = mount_id(&self.root)?;
        let dev = Stamp::for_file(&self.root)?.dev;
        let mut scan = Scan::default();
        let mut dir = self.root.try_clone()?;
        let mut pins = Vec::new();
        for ancestor in rel.ancestors() {
            dir = directory(&dir, &leaf(&ancestor))?;
            let id = Stamp::for_file(&dir)?;
            if mount_id(&dir)? != mount || id.dev != dev {
                return Err(mount_error());
            }
            scan.seen.insert(ancestor, id);
            pins.push(dir.try_clone()?);
        }
        verify(&dir, &leaf(rel), None)?;
        let private = PrivateStage::new(store, &self.name, &self.root)?;
        let result = (|| {
            let (temp, file) = Temporary::prepare_draft(&private.dir, write)?;
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mutation = Mutation::new(&private, &self.root)?;
                        mutation.require_parent(rel)?;
                        let vp = self.verified_parent(rel, &scan)?;
                        verify(&vp.dir, &leaf(rel), None)?;
                        mutation.probe(&private, &self.root)?;
                        let vp = self.verified_parent(rel, &scan)?;
                        temp.install_verified(&mutation, self, &vp)?;
                        let installed = Stamp::for_file(&file)?;
                        if self.draft_stamp(rel)? != Some(installed) {
                            return Err(changed());
                        }
                        Ok(installed)
                    })
                    .join()
            })
            .unwrap_or_else(|_| Err(changed()))
        })();
        private.finish(result)
    }

    /// A positive receipt requires the actual spelling at every directory entry. Aliases ask.
    pub(super) fn draft_stamp(&self, rel: &RelPath) -> Result<Option<Stamp>, UndoError> {
        self.verify_root()?;
        let mut dir = self.root.try_clone()?;
        let mut parts = rel.as_bytes().split(|b| *b == b'/').peekable();
        while let Some(part) = parts.next() {
            if !os::names(&dir)?.iter().any(|name| name == part) {
                return Ok(None);
            }
            let name = &*os::name(part);
            if parts.peek().is_none() {
                return Ok(stamp(&dir, name)?.filter(|s| s.single_regular()));
            }
            dir = directory(&dir, name)?;
        }
        Ok(None)
    }

    fn preflight_mounts(&self, scan: &Scan) -> Result<(), UndoError> {
        let mount = mount_id(&self.root)?;
        let root_dev = Stamp::for_file(&self.root)?.dev;
        for (rel, expected) in &scan.seen {
            let parent = self.parent(rel, scan)?;
            verify(&parent, &leaf(rel), Some(*expected))?;
            if expected.dev != root_dev
                || mount_id(&parent)? != mount
                || entry_mount(&parent, &leaf(rel))? != mount
            {
                return Err(mount_error());
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn check_nested_move_confinement(&self, store: &Path) -> Result<(), UndoError> {
        let private = PrivateStage::new(store, &self.name, &self.root)?;
        let result = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let rel = RelPath::from_bytes(b"nested/document")?;
                    Mutation::new(&private, &self.root)?.require_parent(&rel)
                })
                .join()
                .unwrap()
        });
        private.finish(result)
    }

    pub(super) fn restore(
        &self,
        store: &Path,
        target: &SnapshotRecord,
        mut scan: Scan,
        max: u64,
    ) -> Result<Restored, UndoError> {
        let files = git_store::read_snapshot(store, target)?;
        // A snapshot from before the attributes were stored says nothing about them: a file that
        // differs in nothing else is left as it is.
        if target.lacks_attributes() {
            scan.entries.values_mut().for_each(|entry| entry.streams.clear());
        }
        let dirs = record_dirs(target, &files)?;
        let omitted: BTreeSet<_> = target
            .oversized
            .iter()
            .map(|o| RelPath::from_bytes(o.path.as_bytes()))
            .collect::<Result<_, _>>()?;
        let mut kept = Vec::new();
        let mut unstored = BTreeSet::new();
        for o in &scan.oversized {
            let rel = RelPath::from_bytes(o.path.as_bytes())?;
            unstored.insert(rel.clone());
            if dirs.contains(&rel) || files.contains_key(&rel) {
                return Err(UndoError::UnsafeFolder(format!(
                    "cannot replace unstored file {}",
                    o.path
                )));
            }
            if !omitted.contains(&rel) {
                kept.push(o.path.clone());
            }
        }
        // A folder or link whose streams are not stored stays, with the folders above it. What has to
        // go to make room for another entry stops the undo instead.
        let left = scan.left_for_streams(target, &files)?;
        for rel in &scan.streamed {
            let is_dir = scan.seen[rel].kind() == FileType::Directory;
            let replaced = files.get(rel).is_some_and(|entry| scan.entries.get(rel) != Some(entry));
            if replaced || (!is_dir && dirs.contains(rel)) {
                return Err(UndoError::UnsafeFolder(format!(
                    "cannot replace {}: its named streams are not stored for Undo",
                    rel.display_lossy()
                )));
            }
        }
        for rel in &left {
            scan.protected_dirs.extend(rel.ancestors());
        }
        // A preserved item prevents replacing any ancestor directory with a leaf.
        for rel in files.keys() {
            if dirs.contains(rel) || scan.protected_dirs.contains(rel) {
                return Err(UndoError::UnsafeFolder(format!(
                    "cannot replace directory containing protected entries: {}",
                    rel.display_lossy()
                )));
            }
        }

        // Children sort after their parent. Remove leaves first; never recurse into a name
        // discovered after the recovery snapshot.
        let mut remove = BTreeSet::new();
        for (rel, s) in &scan.seen {
            let keep = match s.kind() {
                _ if left.contains(rel) => true,
                FileType::Directory => dirs.contains(rel) || scan.protected_dirs.contains(rel),
                FileType::RegularFile => {
                    unstored.contains(rel) || omitted.contains(rel) || files.contains_key(rel)
                }
                FileType::Symlink => files.contains_key(rel),
                _ => {
                    return Err(UndoError::UnsafeFolder(format!(
                        "undo cannot recover special entry {}",
                        rel.display_lossy()
                    )));
                }
            };
            if !keep {
                remove.insert(rel.clone());
            }
        }

        // A byte-exact miss can still resolve on a case- or normalization-insensitive volume.
        // Check each reachable destination against the captured identity before any cleanup:
        // allow a folded match only when every captured sibling with that identity will be
        // removed first, refusing unstored oversized or preserved collisions and concurrent edits.
        for rel in dirs.iter().chain(files.keys()) {
            let ancestors = rel.ancestors();
            if ancestors.iter().all(|p| {
                scan.seen
                    .get(p)
                    .is_some_and(|s| s.kind() == FileType::Directory)
            }) {
                let parent = self.parent(rel, &scan)?;
                if let Some(expected) = scan.seen.get(rel).copied() {
                    verify(&parent, &leaf(rel), Some(expected))?;
                } else if let Some(actual) = stamp(&parent, &leaf(rel))? {
                    let mut matched = false;
                    for (sib_rel, sib_stamp) in &scan.seen {
                        if (*sib_stamp == actual || sib_stamp.same_dir(actual))
                            && sib_rel.ancestors() == ancestors
                        {
                            matched = true;
                            if unstored.contains(sib_rel) {
                                return Err(UndoError::UnsafeFolder(format!(
                                    "cannot replace unstored file {}",
                                    sib_rel.display_lossy()
                                )));
                            }
                            if !remove.contains(sib_rel) {
                                return Err(UndoError::UnsafeFolder(format!(
                                    "cannot replace preserved entry {}",
                                    sib_rel.display_lossy()
                                )));
                            }
                        }
                    }
                    if !matched {
                        return Err(changed());
                    }
                }
            }
        }
        // Recheck every captured name, including children claimed with a surplus directory.
        self.preflight_mounts(&scan)?;
        // Refuse the whole plan before removing any unrelated document.
        let replaced = files.iter().filter_map(|(rel, entry)| {
            (scan.entries.get(rel) != Some(entry) && scan.seen.contains_key(rel)).then_some(rel)
        });
        for rel in remove.iter().chain(replaced) {
            let kind = scan.seen[rel].kind();
            if os::asks_before_move(kind) {
                let parent = self.parent(rel, &scan)?;
                if let Err(err) = os::check_movable(&parent, &leaf(rel)) {
                    let what = if kind == FileType::Directory {
                        "directory "
                    } else {
                        ""
                    };
                    return Err(UndoError::UnsafeFolder(format!(
                        "cannot safely move {what}{} into private undo storage ({err})",
                        rel.display_lossy()
                    )));
                }
            }
        }
        // A folder that held a file with only its folder's rights had no others itself.
        #[cfg(windows)]
        let shared_dirs: BTreeSet<RelPath> = files
            .iter()
            .filter(|(_, entry)| entry.mode == "100755")
            .flat_map(|(rel, _)| rel.ancestors())
            .collect();
        let roots: Vec<_> = remove
            .iter()
            .filter(|rel| !rel.ancestors().iter().any(|a| remove.contains(a)))
            .cloned()
            .collect();

        let mut unset_attributes = Vec::new();
        // Restrict only this scoped worker. The caller still needs access to its store.
        let private = PrivateStage::new(store, &self.name, &self.root)?;
        let result = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let mut mutation = Mutation::new(&private, &self.root)?;
                    let mut planned = roots
                        .iter()
                        .chain(dirs.iter().filter(|r| {
                            !scan
                                .seen
                                .get(r)
                                .is_some_and(|s| s.kind() == FileType::Directory)
                        }))
                        .chain(
                            files
                                .iter()
                                .filter(|(r, e)| scan.entries.get(r) != Some(e))
                                .map(|(r, _)| r),
                        )
                        .peekable();
                    if planned.peek().is_none() {
                        return Ok(false);
                    }
                    for rel in planned {
                        mutation.require_parent(rel)?;
                    }
                    mutation.probe(&private, &self.root)?;
                    // An account may not be allowed to make a link. Find out before the first change.
                    #[cfg(windows)]
                    for (rel, entry) in &files {
                        if entry.mode == "120000" && scan.entries.get(rel) != Some(entry) {
                            Temporary::create(&mutation.stage, &leaf(rel), store, entry, None, max)
                                .map_err(|err| {
                                    UndoError::UnsafeFolder(format!(
                                        "cannot make the link {} again ({err})",
                                        rel.display_lossy()
                                    ))
                                })?;
                        }
                    }
                    for rel in roots {
                        let vp = self.verified_parent(&rel, &scan)?;
                        mutation.remove_from_workspace(self, &vp, &rel, &mut scan, &remove)?;
                    }
                    for rel in dirs {
                        let vp = self.verified_parent(&rel, &scan)?;
                        verify(&vp.dir, &leaf(&rel), scan.seen.get(&rel).copied())?;
                        if !scan.seen.contains_key(&rel) {
                            let child = mutation.install_directory(self, &vp)?;
                            #[cfg(windows)]
                            if shared_dirs.contains(&rel) {
                                let made = Stamp::for_file(&child)?;
                                os::take_folder_rights(&vp.dir, &leaf(&rel), made)?;
                            }
                            scan.seen.insert(rel, Stamp::for_file(&child)?);
                            if let Some(pins) = &mut scan.pinned_dirs {
                                pins.push(child);
                            }
                        }
                    }
                    for (rel, entry) in files {
                        let dir = self.parent(&rel, &scan)?;
                        let expected = mutation.expected(&scan, &rel);
                        verify(&dir, &leaf(&rel), expected)?;
                        if scan.entries.get(&rel) == Some(&entry) {
                            continue;
                        }
                        let temp = Temporary::create(
                            &mutation.stage,
                            &leaf(&rel),
                            store,
                            &entry,
                            expected,
                            max,
                        )?;
                        // Finish reading and setting permissions in private storage before publishing.
                        if expected.is_some() {
                            let vp = self.verified_parent(&rel, &scan)?;
                            verify(&vp.dir, &leaf(&rel), expected)?;
                            mutation.remove_from_workspace(self, &vp, &rel, &mut scan, &remove)?;
                        }
                        let vp = self.verified_parent(&rel, &scan)?;
                        verify(&vp.dir, &leaf(&rel), None)?;
                        let unset = temp.unset_attribute;
                        temp.install_verified(&mutation, self, &vp)?;
                        if unset {
                            unset_attributes.push(rel.display_lossy());
                        }
                    }
                    Ok::<_, UndoError>(true)
                })
                .join()
        })
        .unwrap_or_else(|_| Err(changed()));
        let changed = private.finish(result)?;
        self.verify_root()?;
        Ok(Restored {
            oversized: kept,
            streamed: left.iter().map(RelPath::display_lossy).collect(),
            unset_attributes,
            changed,
        })
    }
}

pub(super) struct VerifiedParent {
    pub(super) dir: File,
    rel: RelPath,
    strict_ancestors: Vec<Stamp>,
    #[cfg(windows)]
    _pins: Vec<File>,
}

#[cfg(target_vendor = "apple")]
fn verify_apple_containment(root: &File, parent: &File) -> Result<(), UndoError> {
    let root_path = rustix::fs::getpath(root).map_err(io::Error::from)?;
    let parent_path = rustix::fs::getpath(parent).map_err(io::Error::from)?;
    let r = root_path.as_bytes();
    let p = parent_path.as_bytes();
    if p == r || (p.starts_with(r) && p.get(r.len()) == Some(&b'/')) {
        Ok(())
    } else {
        Err(changed())
    }
}

fn leaf(rel: &RelPath) -> Cow<'_, OsStr> {
    os::name(
        rel.as_bytes()
            .rsplit(|b| *b == b'/')
            .next()
            .unwrap_or(rel.as_bytes()),
    )
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// A temp is unlinked only if the name still identifies the inode we created.
struct Temporary {
    dir: File,
    name: String,
    id: Stamp,
    /// Whether the file gets the rights of the folder it is published in.
    folder_rights: bool,
    /// Whether the system refused one of the file's stored extended attributes.
    unset_attribute: bool,
}

impl Temporary {
    fn prepare_draft(
        dir: &File,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> Result<(Self, File), UndoError> {
        let mut writer = os::create_file(dir, "input".as_ref())?;
        let input = os::open_file(dir, "input".as_ref())?;
        os::unlink(dir, "input".as_ref())?;
        write(&mut writer)?;
        drop(writer);

        // A callback can clone its descriptor. Publish a different inode so even a retained
        // writer can only modify the unlinked private input, wherever the draft is later moved.
        let prepared = Stamp::for_file(&input)?;
        let name = "draft";
        let mut file = os::create_file(dir, name.as_ref())?;
        os::set_private(&file)?;
        let temp = Self {
            dir: dir.try_clone()?,
            name: name.into(),
            id: Stamp::for_file(&file)?,
            folder_rights: false,
            unset_attribute: false,
        };
        let copied = io::copy(&mut (&input).take(prepared.size), &mut file)?;
        if copied != prepared.size || Stamp::for_file(&input)? != prepared {
            return Err(changed());
        }
        file.sync_all()?;
        Ok((temp, file))
    }

    fn create(
        dir: &File,
        destination: &OsStr,
        store: &Path,
        entry: &TreeEntry,
        dest: Option<Stamp>,
        max: u64,
    ) -> Result<Self, UndoError> {
        let link = if entry.mode == "120000" {
            let size = git_store::run_git_checked(store, &["cat-file", "-s", &entry.oid], &[])?;
            let length = std::str::from_utf8(&size)
                .ok()
                .and_then(|s| s.trim().parse::<usize>().ok());
            if !length.is_some_and(|n| n > 0 && n <= os::MAX_LINK) {
                return Err(UndoError::InvalidPath(
                    "invalid stored symbolic link length".into(),
                ));
            }
            Some(git_store::run_git_checked(
                store,
                &["cat-file", "blob", &entry.oid],
                &[],
            )?)
        } else {
            None
        };
        for _ in 0..64 {
            let name = format!(
                ".ragon-undo-tmp-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            if OsStr::new(&name) == destination {
                continue;
            }
            let created = match &link {
                Some(bytes) => os::make_link(dir, name.as_ref(), bytes).map(|()| None),
                None => os::create_file(dir, name.as_ref()).map(Some),
            };
            let file = match created {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            };
            let id = match &file {
                Some(f) => Stamp::for_file(f)?,
                None => stamp(dir, name.as_ref())?.ok_or_else(changed)?,
            };
            // Written to only where a file has extended attributes to put back.
            #[cfg_attr(windows, allow(unused_mut))]
            let mut temp = Self {
                dir: dir.try_clone()?,
                name,
                id,
                folder_rights: entry.mode == "100755",
                unset_attribute: false,
            };
            if let Some(file) = file {
                if !temp.folder_rights {
                    os::set_private(&file)?;
                }
                git_store::stream_blob(store, &entry.oid, file.try_clone()?, max)?;
                // An attribute the system refuses (macOS guards some) does not cost the file: the
                // user is told. It goes on before the rights, which may forbid writing.
                #[cfg(unix)]
                for (name, oid) in &entry.streams {
                    let value = git_store::read_blob(store, oid, max)?;
                    temp.unset_attribute |= os::set_attribute(&file, name, &value).is_err();
                }
                #[cfg(windows)]
                for (name, oid) in &entry.streams {
                    os::create_stream(&file, name)
                        .map_err(UndoError::from)
                        .and_then(|stream| git_store::stream_blob(store, oid, stream, max))
                        .map_err(|err| {
                            UndoError::UnsafeFolder(format!(
                                "cannot put back a named stream of {}, so the file was not restored ({err})",
                                destination.to_string_lossy()
                            ))
                        })?;
                }
                // A new inode cannot inherit the destination's ACL safely. Restore at most
                // the owner's old access, with private defaults for absent destinations.
                let access = dest
                    .filter(|s| s.kind() == FileType::RegularFile)
                    .map_or(0o600, |s| s.mode & 0o600);
                let exec = if entry.mode == "100755" { 0o100 } else { 0 };
                os::set_mode(&file, access | exec)?;
            }
            return Ok(temp);
        }
        Err(UndoError::UnsafeFolder(
            "cannot allocate private undo temporary".into(),
        ))
    }

    fn still_owned(&self) -> bool {
        stamp(&self.dir, self.name.as_ref())
            .ok()
            .flatten()
            .is_some_and(|s| s.dev == self.id.dev && s.ino == self.id.ino)
    }

    #[cfg(test)]
    fn install(self, parent: &File, name: &OsStr) -> Result<(), UndoError> {
        if !self.still_owned() {
            return Err(changed());
        }
        move_exclusive(&self.dir, self.name.as_ref(), parent, name)?;
        Ok(())
    }

    fn install_verified(
        self,
        mutation: &Mutation,
        ws: &Workspace,
        vp: &VerifiedParent,
    ) -> Result<(), UndoError> {
        if !self.still_owned() {
            return Err(changed());
        }
        mutation.publish(ws, vp, &self.name)?;
        if self.folder_rights {
            os::take_folder_rights(&vp.dir, &leaf(&vp.rel), self.id)?;
        }
        Ok(())
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if matches!(
            stamp(&self.dir, format!("{}.path", self.name).as_ref()),
            Ok(None)
        ) && self.still_owned()
        {
            let _ = os::unlink(&self.dir, self.name.as_ref());
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_vendor = "apple")))]
mod mount_tests {
    use super::*;

    /// A final symlink is never followed: a dangling one still has a mount id (its own), and a
    /// link to another directory reports the link's filesystem, not the target's.
    #[test]
    fn entry_mount_does_not_follow_a_final_symlink() {
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("no-such-target", root.path().join("dangling")).unwrap();
        std::os::unix::fs::symlink("/", root.path().join("to-root")).unwrap();
        let dir = File::open(root.path()).unwrap();
        let here = mount_id(&dir).unwrap();
        assert_eq!(entry_mount(&dir, OsStr::new("dangling")).unwrap(), here);
        assert_eq!(entry_mount(&dir, OsStr::new("to-root")).unwrap(), here);
    }
}
