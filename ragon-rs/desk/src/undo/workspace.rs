//! All workspace I/O is relative to an open directory, with single-component, no-follow lookups.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{
    self as at, AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, mkdirat, openat, readlinkat,
    statat, symlinkat, unlinkat,
};
use serde::{Deserialize, Serialize};

mod mutation;
#[cfg(test)]
use mutation::move_exclusive;
use mutation::{Mutation, PrivateStage};

use super::git_store::{self, RelPath, TreeEntry};
use super::{OversizedFile, SnapshotKind, SnapshotRecord, UndoError};

impl From<rustix::io::Errno> for UndoError {
    fn from(err: rustix::io::Errno) -> Self {
        Self::Io(io::Error::from(err))
    }
}

fn changed() -> UndoError {
    UndoError::UnsafeFolder(
        "Desk folder changed during the operation. Retry with a fresh snapshot.".into(),
    )
}

fn mount_error() -> UndoError {
    UndoError::UnsafeFolder("cannot verify a single mount for the Desk operation".into())
}

#[cfg(target_os = "linux")]
fn linux_mount(dir: &File, name: &OsStr, flags: AtFlags) -> Result<u64, UndoError> {
    let mask = at::StatxFlags::MNT_ID;
    let st = at::statx(dir, name, flags, mask)?;
    (st.stx_mask & mask.bits() != 0)
        .then_some(st.stx_mnt_id)
        .ok_or_else(mount_error)
}

fn mount_id(file: &File) -> Result<u64, UndoError> {
    #[cfg(target_os = "linux")]
    return linux_mount(file, OsStr::new(""), AtFlags::EMPTY_PATH);
    #[cfg(target_vendor = "apple")]
    {
        let fsid = at::fstatfs(file)?.f_fsid;
        // SAFETY: Darwin's fsid_t contains exactly two initialized 32-bit integers.
        Ok(unsafe { std::mem::transmute::<libc::fsid_t, u64>(fsid) })
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = file;
        Err(mount_error())
    }
}

fn entry_mount(dir: &File, name: &OsStr) -> Result<u64, UndoError> {
    #[cfg(target_os = "linux")]
    return linux_mount(dir, name, AtFlags::SYMLINK_NOFOLLOW);
    #[cfg(target_vendor = "apple")]
    {
        // O_SYMLINK opens the link itself. O_EVTONLY avoids data access.
        // Both come from libc: rustix 1.1.4 (the launcher's lockfile) has no symlink open flag.
        let flags = OFlags::from_bits_retain((libc::O_EVTONLY | libc::O_SYMLINK) as _)
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC;
        mount_id(&File::from(openat(dir, name, flags, Mode::empty())?))
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = (dir, name);
        Err(mount_error())
    }
}

fn directory(parent: &File, name: &OsStr) -> Result<File, UndoError> {
    Ok(openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn open_root(path: &Path) -> Result<File, UndoError> {
    let mut dir = File::open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir => (),
            Component::Normal(name) => dir = directory(&dir, name)?,
            _ => return Err(changed()),
        }
    }
    Ok(dir)
}

#[derive(Debug, Clone)]
pub(super) struct Workspace {
    name: PathBuf,
    root: Arc<File>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Stamp {
    dev: u64,
    ino: u64,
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

impl From<Stat> for Stamp {
    fn from(s: Stat) -> Self {
        Self {
            dev: s.st_dev as u64,
            ino: s.st_ino as u64,
            mode: s.st_mode as u32,
            links: s.st_nlink as u64,
            size: s.st_size as u64,
            changed: s.st_ctime as i64,
            nanos: s.st_ctime_nsec as i64,
            modified: s.st_mtime as i64,
            modified_nanos: s.st_mtime_nsec as i64,
        }
    }
}

impl Stamp {
    fn kind(self) -> FileType {
        FileType::from_raw_mode(self.mode as _)
    }

    fn same_dir(self, other: Self) -> bool {
        self.kind() == FileType::Directory
            && other.kind() == FileType::Directory
            && self.dev == other.dev
            && self.ino == other.ino
    }

    pub(super) fn for_file(file: &File) -> Result<Self, UndoError> {
        Ok(fstat(file)?.into())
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
}

impl Scan {
    /// Whether restoring `record` would add or remove an empty folder. One that differs only by a
    /// file too large to store does not count: no restore can change it.
    pub(super) fn folders_differ(&self, record: &SnapshotRecord) -> Result<bool, UndoError> {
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
                && !record.oversized.iter().any(|o| super::path_has_dir_prefix(&o.path, dir))
        }))
    }
}

fn stamp(dir: &File, name: &OsStr) -> Result<Option<Stamp>, UndoError> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(s) => Ok(Some(s.into())),
        Err(rustix::io::Errno::NOENT) => Ok(None),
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
            pinned_dirs: (kind == SnapshotKind::BeforeUndo).then(Vec::new),
            ..Scan::default()
        };
        Self::visit(store, &self.root, None, max, &mut scan)?;
        self.verify_root()?;
        scan.empty_dirs.sort();
        scan.oversized.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(scan)
    }

    fn visit(
        store: &Path,
        dir: &File,
        prefix: Option<&RelPath>,
        max: u64,
        scan: &mut Scan,
    ) -> Result<(), UndoError> {
        let start = Stamp::for_file(dir)?;
        let mount = mount_id(dir)?;
        let mut empty = true;
        for entry in Dir::read_from(dir)? {
            let entry = entry?;
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            empty = false;
            if git_store::is_git_reserved_name(bytes) {
                if let Some(p) = prefix {
                    scan.protected_dirs.extend(p.ancestors());
                    scan.protected_dirs.insert(p.clone());
                }
                continue;
            }
            let name = OsStr::from_bytes(bytes);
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
            let (mode, oid) = match current.kind() {
                FileType::Directory => {
                    let child = directory(dir, name)?;
                    if mount_id(&child)? != mount || !current.same_dir(Stamp::for_file(&child)?) {
                        return Err(changed());
                    }
                    Self::visit(store, &child, Some(&rel), max, scan)?;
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
                    let file: File = openat(
                        dir,
                        name,
                        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                        Mode::empty(),
                    )?
                    .into();
                    if mount_id(&file)? != mount || Stamp::for_file(&file)? != current {
                        return Err(changed());
                    }
                    let oid = git_store::hash_blob(store, file.take(current.size))?;
                    (
                        if current.mode & 0o100 != 0 {
                            "100755"
                        } else {
                            "100644"
                        },
                        oid,
                    )
                }
                FileType::Symlink => {
                    let target = readlinkat(dir, name, Vec::new())?;
                    (
                        "120000",
                        git_store::hash_blob(store, io::Cursor::new(target.into_bytes()))?,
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
            let child = directory(&dir, leaf(&ancestor))?;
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
        if ancestors.is_empty() {
            let dir = self.root.try_clone()?;
            #[cfg(target_vendor = "apple")]
            verify_apple_containment(&self.root, &dir)?;
            return Ok(VerifiedParent {
                dir,
                rel: rel.clone(),
                strict_ancestors: Vec::new(),
            });
        }
        let mut strict_ancestors = Vec::with_capacity(ancestors.len());
        strict_ancestors.push(Stamp::for_file(&self.root)?);
        let mut dir = self.root.try_clone()?;
        for (idx, ancestor) in ancestors.iter().enumerate() {
            let child = directory(&dir, leaf(ancestor))?;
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
            dir = child;
        }
        #[cfg(target_vendor = "apple")]
        verify_apple_containment(&self.root, &dir)?;
        Ok(VerifiedParent {
            dir,
            rel: rel.clone(),
            strict_ancestors,
        })
    }

    /// Verify that `vp.dir` remained attached inside `self.root` across the preceding move.
    /// Strict ancestors above `vp.dir` are untouched by a move on `vp.dir`, so moving `vp.dir`
    /// out of (or out and back into) its parent changes at least the deepest strict ancestor stamp.
    pub(super) fn verify_after_move(&self, vp: &VerifiedParent) -> Result<(), UndoError> {
        self.verify_root()?;
        let ancestors = vp.rel.ancestors();
        if !ancestors.is_empty() {
            if Stamp::for_file(&self.root)? != vp.strict_ancestors[0] {
                return Err(changed());
            }
            let mut dir = self.root.try_clone()?;
            for (idx, ancestor) in ancestors.iter().enumerate() {
                let child = directory(&dir, leaf(ancestor))?;
                let child_stamp = Stamp::for_file(&child)?;
                if idx + 1 < ancestors.len() {
                    if child_stamp != vp.strict_ancestors[idx + 1] {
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
            dir = directory(&dir, leaf(&ancestor))?;
            let id = Stamp::for_file(&dir)?;
            if mount_id(&dir)? != mount || id.dev != dev {
                return Err(mount_error());
            }
            scan.seen.insert(ancestor, id);
            pins.push(dir.try_clone()?);
        }
        verify(&dir, leaf(rel), None)?;
        let private = PrivateStage::new(store, &self.name, &self.root)?;
        let result = (|| {
            let (temp, file) = Temporary::prepare_draft(&private.dir, write)?;
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let mutation = Mutation::new(&private, &self.root)?;
                        mutation.require_parent(rel)?;
                        let vp = self.verified_parent(rel, &scan)?;
                        verify(&vp.dir, leaf(rel), None)?;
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
            let mut found = false;
            for entry in Dir::read_from(&dir)? {
                if entry?.file_name().to_bytes() == part {
                    found = true;
                    break;
                }
            }
            if !found {
                return Ok(None);
            }
            let name = OsStr::from_bytes(part);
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
            verify(&parent, leaf(rel), Some(*expected))?;
            if expected.dev != root_dev
                || mount_id(&parent)? != mount
                || entry_mount(&parent, leaf(rel))? != mount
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
    ) -> Result<(Vec<String>, bool), UndoError> {
        let files = git_store::read_snapshot_tree(store, target.id)?;
        let mut dirs = BTreeSet::new();
        for rel in files.keys() {
            dirs.extend(rel.ancestors());
        }
        for empty in &target.empty_dirs {
            let rel = RelPath::from_bytes(empty.as_bytes())?;
            dirs.extend(rel.ancestors());
            dirs.insert(rel);
        }
        let omitted: BTreeSet<_> = target
            .oversized
            .iter()
            .map(|o| RelPath::from_bytes(o.path.as_bytes()))
            .collect::<Result<_, _>>()?;
        for rel in &omitted {
            dirs.extend(rel.ancestors());
        }
        let mut kept = Vec::new();
        for o in &scan.oversized {
            let rel = RelPath::from_bytes(o.path.as_bytes())?;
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
                FileType::Directory => dirs.contains(rel) || scan.protected_dirs.contains(rel),
                FileType::RegularFile => {
                    s.size > max || omitted.contains(rel) || files.contains_key(rel)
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
                    verify(&parent, leaf(rel), Some(expected))?;
                } else if let Some(actual) = stamp(&parent, leaf(rel))? {
                    let mut matched = false;
                    for (sib_rel, sib_stamp) in &scan.seen {
                        if (*sib_stamp == actual || sib_stamp.same_dir(actual))
                            && sib_rel.ancestors() == ancestors
                        {
                            matched = true;
                            if sib_stamp.kind() == FileType::RegularFile && sib_stamp.size > max {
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
        // A cross-parent directory move may require write access to change "..".
        // Refuse the whole plan before removing any unrelated document.
        for rel in &remove {
            if scan.seen[rel].kind() == FileType::Directory {
                let parent = self.parent(rel, &scan)?;
                let dir = directory(&parent, leaf(rel))?;
                if let Err(err) = at::accessat(&dir, ".", at::Access::WRITE_OK, AtFlags::EACCESS) {
                    return Err(UndoError::UnsafeFolder(format!(
                        "cannot safely move directory {} into private undo storage ({err})",
                        rel.display_lossy()
                    )));
                }
            }
        }
        let roots: Vec<_> = remove
            .iter()
            .filter(|rel| !rel.ancestors().iter().any(|a| remove.contains(a)))
            .cloned()
            .collect();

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
                    for rel in roots {
                        let vp = self.verified_parent(&rel, &scan)?;
                        mutation.remove_from_workspace(self, &vp, &rel, &mut scan, &remove)?;
                    }
                    for rel in dirs {
                        let vp = self.verified_parent(&rel, &scan)?;
                        verify(&vp.dir, leaf(&rel), scan.seen.get(&rel).copied())?;
                        if !scan.seen.contains_key(&rel) {
                            let child = mutation.install_directory(self, &vp)?;
                            scan.seen.insert(rel, Stamp::for_file(&child)?);
                            if let Some(pins) = &mut scan.pinned_dirs {
                                pins.push(child);
                            }
                        }
                    }
                    for (rel, entry) in files {
                        let dir = self.parent(&rel, &scan)?;
                        let expected = mutation.expected(&scan, &rel);
                        verify(&dir, leaf(&rel), expected)?;
                        if scan.entries.get(&rel) == Some(&entry) {
                            continue;
                        }
                        let temp = Temporary::create(
                            &mutation.stage,
                            leaf(&rel),
                            store,
                            &entry,
                            expected,
                            max,
                        )?;
                        // Finish reading and setting permissions in private storage before publishing.
                        if expected.is_some() {
                            let vp = self.verified_parent(&rel, &scan)?;
                            verify(&vp.dir, leaf(&rel), expected)?;
                            mutation.remove_from_workspace(self, &vp, &rel, &mut scan, &remove)?;
                        }
                        let vp = self.verified_parent(&rel, &scan)?;
                        verify(&vp.dir, leaf(&rel), None)?;
                        temp.install_verified(&mutation, self, &vp)?;
                    }
                    Ok::<_, UndoError>(true)
                })
                .join()
        })
        .unwrap_or_else(|_| Err(changed()));
        let changed = private.finish(result)?;
        self.verify_root()?;
        Ok((kept, changed))
    }
}

pub(super) struct VerifiedParent {
    pub(super) dir: File,
    rel: RelPath,
    strict_ancestors: Vec<Stamp>,
}

#[cfg(target_vendor = "apple")]
fn verify_apple_containment(root: &File, parent: &File) -> Result<(), UndoError> {
    let root_path = at::getpath(root)?;
    let parent_path = at::getpath(parent)?;
    let r = root_path.as_bytes();
    let p = parent_path.as_bytes();
    if p == r || (p.starts_with(r) && p.get(r.len()) == Some(&b'/')) {
        Ok(())
    } else {
        Err(changed())
    }
}

fn leaf(rel: &RelPath) -> &OsStr {
    OsStr::from_bytes(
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
}

impl Temporary {
    fn prepare_draft(
        dir: &File,
        write: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> Result<(Self, File), UndoError> {
        let create =
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        let mut writer = File::from(openat(dir, "input", create, mode)?);
        let input = File::from(openat(
            dir,
            "input",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        unlinkat(dir, "input", AtFlags::empty())?;
        write(&mut writer)?;
        drop(writer);

        // A callback can clone its descriptor. Publish a different inode so even a retained
        // writer can only modify the unlinked private input, wherever the draft is later moved.
        let prepared = Stamp::for_file(&input)?;
        let name = "draft";
        let mut file = File::from(openat(dir, name, create, mode)?);
        let temp = Self {
            dir: dir.try_clone()?,
            name: name.into(),
            id: Stamp::for_file(&file)?,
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
            if !length.is_some_and(|n| n > 0 && n <= libc::PATH_MAX as usize) {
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
                Some(bytes) => {
                    symlinkat(OsStr::from_bytes(bytes), dir, name.as_str()).map(|()| None)
                }
                None => openat(
                    dir,
                    name.as_str(),
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::CLOEXEC
                        | OFlags::NOFOLLOW,
                    Mode::RUSR | Mode::WUSR,
                )
                .map(|fd| Some(File::from(fd))),
            };
            let file = match created {
                Ok(f) => f,
                Err(rustix::io::Errno::EXIST) => continue,
                Err(e) => return Err(e.into()),
            };
            let id = match &file {
                Some(f) => Stamp::for_file(f)?,
                None => stamp(dir, name.as_ref())?.ok_or_else(changed)?,
            };
            let temp = Self {
                dir: dir.try_clone()?,
                name,
                id,
            };
            if let Some(file) = file {
                git_store::stream_blob(store, &entry.oid, file.try_clone()?, max)?;
                // A new inode cannot inherit the destination's ACL safely. Restore at most
                // the owner's old access, with private defaults for absent destinations.
                let access = dest
                    .filter(|s| s.kind() == FileType::RegularFile)
                    .map_or(0o600, |s| s.mode & 0o600);
                let exec = if entry.mode == "100755" { 0o100 } else { 0 };
                at::fchmod(&file, Mode::from_raw_mode((access | exec) as _))?;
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
        mutation.publish(ws, vp, &self.name)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if matches!(
            stamp(&self.dir, format!("{}.path", self.name).as_ref()),
            Ok(None)
        ) && self.still_owned()
        {
            let _ = unlinkat(&self.dir, self.name.as_str(), AtFlags::empty());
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
