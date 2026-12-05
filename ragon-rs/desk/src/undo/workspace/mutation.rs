//! Live namespace edits are exclusive moves between the selected tree and private staging.
//! On Linux, a cross-directory rename holds the filesystem rename lock across the Landlock
//! ancestry check and the namespace change. On macOS (and as defense-in-depth on Linux),
//! exclusive cross-directory moves are paired with handle-relative pre/post ancestry
//! verification (`F_GETPATH` on Apple plus strict-ancestor stamps) and pre-discard rollback.
use super::*;

pub(super) fn move_exclusive(
    from: &File,
    old: &OsStr,
    to: &File,
    new: &OsStr,
) -> Result<(), UndoError> {
    #[cfg(any(target_os = "linux", target_vendor = "apple"))]
    {
        at::renameat_with(from, old, to, new, at::RenameFlags::NOREPLACE)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
    {
        let _ = (from, old, to, new);
        Err(UndoError::UnsafeFolder(
            "exclusive undo moves are unavailable".into(),
        ))
    }
}

fn unavailable_stage() -> UndoError {
    UndoError::UnsafeFolder(
        "undo requires private staging on the selected folder's filesystem".into(),
    )
}

// Darwin ACLs can grant write/delete-child independently of the Unix mode bits.
// Require an absent or empty ACL on the stage and its enclosing namespace.
#[cfg(target_vendor = "apple")]
fn require_mode_only(dir: &File) -> Result<(), UndoError> {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn acl_get_fd(fd: libc::c_int) -> *mut libc::c_void;
        fn acl_get_entry(
            acl: *mut libc::c_void,
            index: libc::c_int,
            entry: *mut *mut libc::c_void,
        ) -> libc::c_int;
        fn acl_free(acl: *mut libc::c_void) -> libc::c_int;
    }
    // SAFETY: the File owns the fd. A non-null acl_get_fd result belongs to the caller.
    let acl = unsafe { acl_get_fd(dir.as_raw_fd()) };
    if acl.is_null() && io::Error::last_os_error().raw_os_error() == Some(libc::ENOENT) {
        return Ok(());
    }
    if !acl.is_null() {
        let mut first = std::ptr::null_mut();
        // Darwin returns EINVAL when index zero is past the end of a valid, empty ACL.
        let empty = unsafe { acl_get_entry(acl, 0, &mut first) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::EINVAL);
        unsafe { acl_free(acl) };
        if empty {
            return Ok(());
        }
    }
    Err(unavailable_stage())
}

pub(super) struct PrivateStage {
    display_path: PathBuf,
    parent: File,
    name: String,
    id: Stamp,
    pub(super) dir: File,
}

impl PrivateStage {
    pub(super) fn new(store: &Path, workspace_name: &Path, root: &File) -> Result<Self, UndoError> {
        let mount = mount_id(root)?;
        let store_dir = open_root(store)?;
        let dev = Stamp::for_file(root)?.dev;
        if mount_id(&store_dir)? == mount && Stamp::for_file(&store_dir)?.dev == dev {
            return Self::create_in(store_dir, store, "undo-stage-", root);
        }
        let base = workspace_name.parent().ok_or_else(unavailable_stage)?;
        Self::create_in(open_root(base)?, base, ".ragon-undo-stage-", root)
    }

    fn verify_parent(parent: &File) -> Result<(), UndoError> {
        #[cfg(target_vendor = "apple")]
        require_mode_only(parent)?;
        let st = fstat(parent)?;
        // SAFETY: geteuid has no preconditions.
        if st.st_uid != unsafe { libc::geteuid() } || st.st_mode & 0o022 != 0 {
            return Err(unavailable_stage());
        }
        Ok(())
    }

    fn create_in(parent: File, base: &Path, prefix: &str, root: &File) -> Result<Self, UndoError> {
        Self::verify_parent(&parent)?;
        let mount = mount_id(root)?;
        if mount_id(&parent)? != mount
            || Stamp::for_file(&parent)?.dev != Stamp::for_file(root)?.dev
        {
            return Err(unavailable_stage());
        }
        let seed = {
            use std::hash::{BuildHasher, Hasher};
            let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
            hasher.write_u32(std::process::id());
            hasher.finish()
        };
        for _ in 0..64 {
            let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let name = format!("{prefix}{}-{seed:016x}-{seq}", std::process::id());
            match mkdirat(&parent, name.as_str(), Mode::RWXU) {
                Ok(()) => {}
                Err(rustix::io::Errno::EXIST) => continue,
                Err(
                    rustix::io::Errno::ACCESS | rustix::io::Errno::PERM | rustix::io::Errno::ROFS,
                ) => return Err(unavailable_stage()),
                Err(err) => return Err(err.into()),
            }
            // A failed reopen or identity check gives no authority to alter this name.
            let path = base.join(&name);
            let (dir, id) = (|| {
                let named = stamp(&parent, name.as_ref())?.ok_or_else(changed)?;
                let dir = directory(&parent, name.as_ref())?;
                #[cfg(target_vendor = "apple")]
                require_mode_only(&dir)?;
                let raw = fstat(&dir)?;
                let id = Stamp::from(raw);
                // SAFETY: geteuid has no preconditions.
                if raw.st_uid != unsafe { libc::geteuid() }
                    || named != id
                    || id.mode & 0o7777 != 0o700
                    || id.links != 2
                    || id.dev != Stamp::for_file(&parent)?.dev
                    || mount_id(&dir)? != mount
                {
                    return Err(unavailable_stage());
                }
                if Dir::read_from(&dir)?.any(|entry| {
                    !entry.is_ok_and(|e| matches!(e.file_name().to_bytes(), b"." | b".."))
                }) {
                    return Err(unavailable_stage());
                }
                parent.sync_all()?;
                Ok((dir, id))
            })()
            .map_err(|err: UndoError| {
                UndoError::UnsafeStore(format!(
                    "could not verify new staging directory at {} ({err})",
                    path.display()
                ))
            })?;
            // Never recursively discard a concurrent entry that could not be put back.
            return Ok(Self {
                display_path: path,
                parent,
                name,
                id,
                dir,
            });
        }
        Err(unavailable_stage())
    }

    pub(super) fn finish<T>(&self, result: Result<T, UndoError>) -> Result<T, UndoError> {
        let cleanup = (|| {
            Self::verify_parent(&self.parent)?;
            let name = OsStr::new(&self.name);
            let live = stamp(&self.parent, name)?.ok_or_else(changed)?;
            if !live.same_dir(self.id)
                || live.mode != self.id.mode
                || entry_mount(&self.parent, name)? != mount_id(&self.dir)?
            {
                return Err(UndoError::UnsafeStore(
                    "staging directory identity changed".into(),
                ));
            }
            unlinkat(&self.parent, name, AtFlags::REMOVEDIR)?;
            Ok(())
        })();
        if let Err(err) = cleanup {
            let cause = result
                .err()
                .map(|e| format!(" after {e}"))
                .unwrap_or_default();
            return Err(UndoError::UnsafeStore(format!(
                "incomplete recovery or cleanup{cause}: {err}. Inspect private staging (original path {}).",
                self.display_path.display()
            )));
        }
        result
    }
}

#[cfg(target_os = "linux")]
fn confine(root: &File, stage: &File) -> bool {
    use landlock::{
        AccessFs, CompatLevel, Compatible, PathBeneath, Ruleset, RulesetAttr, RulesetCreatedAttr,
        RulesetStatus,
    };
    let rights = AccessFs::Refer
        | AccessFs::RemoveFile
        | AccessFs::RemoveDir
        | AccessFs::MakeDir
        | AccessFs::MakeReg
        | AccessFs::MakeSym
        | AccessFs::MakeFifo
        | AccessFs::MakeSock
        | AccessFs::MakeChar
        | AccessFs::MakeBlock;
    let result = (|| {
        Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(rights)?
            .create()?
            .add_rule(PathBeneath::new(root, rights))?
            .add_rule(PathBeneath::new(stage, rights))?
            .restrict_self()
    })();
    result.is_ok_and(|s| s.ruleset == RulesetStatus::FullyEnforced)
}

const fn can_confine_move(is_linux: bool, is_apple: bool, confined: bool, nested: bool) -> bool {
    (is_linux && confined) || ((is_linux || is_apple) && !nested)
}

fn write_stage_origin(stage: &File, staged: &str, path_bytes: &[u8]) -> Result<(), UndoError> {
    use std::io::Write as _;
    let origin_name = format!("{staged}.path");
    let mut file = File::from(openat(
        stage,
        origin_name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    if let Err(err) = file.write_all(path_bytes).and_then(|()| file.sync_data()) {
        unlinkat(stage, origin_name.as_str(), AtFlags::empty())?;
        return Err(err.into());
    }
    stage.sync_all()?;
    Ok(())
}

fn remove_stage_origin(stage: &File, staged: &str) -> Result<(), UndoError> {
    let origin_name = format!("{staged}.path");
    unlinkat(stage, origin_name.as_str(), AtFlags::empty())?;
    Ok(())
}

pub(super) struct Mutation {
    pub(super) stage: File,
    confined: bool,
    // Removing one captured name changes ctime and nlink at all surviving aliases.
    aliases: BTreeMap<(u64, u64), Stamp>,
}

impl Mutation {
    pub(super) fn new(private: &PrivateStage, root: &File) -> Result<Self, UndoError> {
        let stage = private.dir.try_clone()?;
        if mount_id(root)? != mount_id(&stage)?
            || Stamp::for_file(root)?.dev != Stamp::for_file(&stage)?.dev
        {
            return Err(unavailable_stage());
        }
        #[cfg(target_os = "linux")]
        let confined = confine(root, &stage);
        #[cfg(not(target_os = "linux"))]
        let confined = false;
        Ok(Self {
            stage,
            confined,
            aliases: BTreeMap::new(),
        })
    }

    pub(super) fn require_parent(&self, rel: &RelPath) -> Result<(), UndoError> {
        let nested = rel.as_bytes().contains(&b'/');
        if !can_confine_move(
            cfg!(target_os = "linux"),
            cfg!(target_vendor = "apple"),
            self.confined,
            nested,
        ) {
            return Err(UndoError::UnsafeFolder(
                "this system cannot confine the required undo move to the selected folder".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn expected(&self, scan: &Scan, path: &RelPath) -> Option<Stamp> {
        scan.seen
            .get(path)
            .map(|s| *self.aliases.get(&(s.dev, s.ino)).unwrap_or(s))
    }

    fn name(&self) -> String {
        format!("entry-{}", NEXT_TEMP.fetch_add(1, Ordering::Relaxed))
    }

    /// Exercise the exact cross-directory operation before the first live cleanup. Keep the
    /// byte name beside any entry which cannot be returned after a concurrent namespace change.
    pub(super) fn probe(&self, private: &PrivateStage, root: &File) -> Result<(), UndoError> {
        let marker = "probe";
        let live = format!(".ragon-{}", private.name);
        let file = File::from(openat(
            &self.stage,
            marker,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let id = Stamp::for_file(&file)?;
        write_stage_origin(&self.stage, marker, live.as_bytes())?;
        if let Err(err) = move_exclusive(&self.stage, marker.as_ref(), root, live.as_ref()) {
            unlinkat(&self.stage, marker, AtFlags::empty())?;
            remove_stage_origin(&self.stage, marker)?;
            return Err(err);
        }
        self.reclaim(root, live.as_ref(), marker, id)?;
        unlinkat(&self.stage, marker, AtFlags::empty())?;
        remove_stage_origin(&self.stage, marker)
    }

    fn reclaim(
        &self,
        parent: &File,
        live: &OsStr,
        staged: &str,
        expected: Stamp,
    ) -> Result<(), UndoError> {
        if !stamp(parent, live)?.is_some_and(|s| s.same_renamed_leaf(expected)) {
            return Err(changed());
        }
        move_exclusive(parent, live, &self.stage, staged.as_ref())?;
        if !stamp(&self.stage, staged.as_ref())?.is_some_and(|s| s.same_renamed_leaf(expected)) {
            // The name changed between inspection and reclamation. Give the arrival back
            // exclusively. If that fails both the entry and its path receipt stay private.
            move_exclusive(&self.stage, staged.as_ref(), parent, live)?;
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn publish(
        &self,
        ws: &Workspace,
        vp: &VerifiedParent,
        staged: &str,
    ) -> Result<(), UndoError> {
        self.require_parent(&vp.rel)?;
        ws.verify_after_move(vp)?;
        let name = leaf(&vp.rel);
        let id = stamp(&self.stage, staged.as_ref())?.ok_or_else(changed)?;
        write_stage_origin(&self.stage, staged, vp.rel.as_bytes())?;
        if let Err(err) = move_exclusive(&self.stage, staged.as_ref(), &vp.dir, name) {
            remove_stage_origin(&self.stage, staged)?;
            return Err(err);
        }
        if let Err(err) = ws.verify_after_move(vp).and_then(|()| {
            if stamp(&vp.dir, name)?.is_some_and(|s| s.same_renamed_leaf(id)) {
                Ok(())
            } else {
                Err(changed())
            }
        }) {
            self.reclaim(&vp.dir, name, staged, id).map_err(|back| {
                UndoError::UnsafeStore(format!(
                    "incomplete recovery of {} ({back}) after {err}",
                    vp.rel.display_lossy()
                ))
            })?;
            remove_stage_origin(&self.stage, staged)?;
            return Err(err);
        }
        remove_stage_origin(&self.stage, staged)
    }

    pub(super) fn install_directory(
        &self,
        ws: &Workspace,
        vp: &VerifiedParent,
    ) -> Result<File, UndoError> {
        self.require_parent(&vp.rel)?;
        let staged = self.name();
        mkdirat(&self.stage, staged.as_str(), Mode::RWXU)?;
        let child = directory(&self.stage, staged.as_ref())?;
        let id = Stamp::for_file(&child)?;
        if let Err(err) = self.publish(ws, vp, &staged) {
            if stamp(&self.stage, staged.as_ref())?.is_some_and(|s| s.same_renamed_leaf(id))
                && stamp(&self.stage, format!("{staged}.path").as_ref())?.is_none()
            {
                unlinkat(&self.stage, staged.as_str(), AtFlags::REMOVEDIR)?;
            }
            return Err(err);
        }
        Ok(child)
    }

    pub(super) fn remove_from_workspace(
        &mut self,
        ws: &Workspace,
        vp: &VerifiedParent,
        rel: &RelPath,
        scan: &mut Scan,
        remove: &BTreeSet<RelPath>,
    ) -> Result<(), UndoError> {
        if rel != &vp.rel {
            return Err(changed());
        }
        self.require_parent(rel)?;
        ws.verify_after_move(vp)?;
        self.remove_with_check(&vp.dir, rel, scan, remove, |()| ws.verify_after_move(vp))
    }

    fn remove_staged(
        &mut self,
        parent: &File,
        rel: &RelPath,
        scan: &mut Scan,
        remove: &BTreeSet<RelPath>,
    ) -> Result<(), UndoError> {
        self.remove_with_check(parent, rel, scan, remove, Ok)
    }

    fn remove_with_check(
        &mut self,
        parent: &File,
        rel: &RelPath,
        scan: &mut Scan,
        remove: &BTreeSet<RelPath>,
        post_move_check: impl FnOnce(()) -> Result<(), UndoError>,
    ) -> Result<(), UndoError> {
        let expected = self.expected(scan, rel).ok_or_else(changed)?;
        verify(parent, leaf(rel), Some(expected))?;
        let staged = self.name();
        // Keep the original byte path with any claimed item left by a crash or a
        // failed rollback, including a concurrent entry absent from the recovery tree.
        write_stage_origin(&self.stage, &staged, rel.as_bytes())?;
        if let Err(err) = move_exclusive(parent, leaf(rel), &self.stage, staged.as_ref()) {
            remove_stage_origin(&self.stage, &staged)?;
            return Err(err);
        }
        // Verify parent containment before `discard` touches permissions or unlinks children,
        // and only discard the entry actually displaced. Concurrent arrivals at its old name
        // survive both rollback and subsequent installation.
        // A detached parent is no longer a recovery destination. A partly discarded
        // directory is no longer the original either. Preserve both item and path receipt.
        post_move_check(())?;
        let claimed = stamp(&self.stage, staged.as_ref())?.ok_or_else(changed)?;
        if !claimed.same_dir(expected) && !claimed.same_renamed_leaf(expected) {
            move_exclusive(&self.stage, staged.as_ref(), parent, leaf(rel)).map_err(|back| {
                UndoError::UnsafeStore(format!(
                    "incomplete recovery of {} ({back})",
                    rel.display_lossy()
                ))
            })?;
            remove_stage_origin(&self.stage, &staged)?;
            return Err(changed());
        }
        self.discard(&staged, rel, expected, scan, remove)?;
        remove_stage_origin(&self.stage, &staged)?;
        scan.seen.remove(rel);
        Ok(())
    }

    fn discard(
        &mut self,
        name: &str,
        rel: &RelPath,
        expected: Stamp,
        scan: &mut Scan,
        remove: &BTreeSet<RelPath>,
    ) -> Result<(), UndoError> {
        let actual = stamp(&self.stage, name.as_ref())?.ok_or_else(changed)?;
        // Rename itself updates ctime. Directory sizes and timestamps also change as
        // children are removed. Compare inode, mode, size, link count and mtime for leaves.
        if !actual.same_dir(expected) && !actual.same_renamed_leaf(expected) {
            return Err(changed());
        }
        if actual.kind() == FileType::Directory {
            let dir = directory(&self.stage, name.as_ref())?;
            let children = Dir::read_from(&dir)?
                .filter_map(|e| match e {
                    Ok(e) if matches!(e.file_name().to_bytes(), b"." | b"..") => None,
                    Ok(e) => Some(rel.child(e.file_name().to_bytes())),
                    Err(e) => Some(Err(e.into())),
                })
                .collect::<Result<Vec<_>, _>>()?;
            if children.iter().any(|c| !remove.contains(c)) {
                return Err(changed());
            }
            let mode = actual.mode & 0o7777;
            let widen = !children.is_empty() && mode & 0o300 != 0o300;
            // Only a directory claimed directly into the private store can be chmod'ed.
            if widen {
                at::fchmod(&dir, Mode::from_raw_mode((mode | 0o300) as _))?;
            }
            let result = children
                .iter()
                .try_for_each(|c| self.remove_staged(&dir, c, scan, remove));
            if widen {
                at::fchmod(&dir, Mode::from_raw_mode(mode as _))?;
            }
            result?;
            unlinkat(&self.stage, name, AtFlags::REMOVEDIR)?;
        } else {
            if !matches!(actual.kind(), FileType::RegularFile | FileType::Symlink) {
                return Err(UndoError::UnsafeFolder(
                    "cannot discard a special entry".into(),
                ));
            }
            let alias = if actual.kind() == FileType::RegularFile && actual.links > 1 {
                Some(File::from(openat(
                    &self.stage,
                    name,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )?))
            } else {
                None
            };
            unlinkat(&self.stage, name, AtFlags::empty())?;
            if let Some(file) = alias {
                let next = Stamp::for_file(&file)?;
                if !next.same_renamed_leaf(Stamp {
                    links: actual.links - 1,
                    ..actual
                }) {
                    return Err(changed());
                }
                self.aliases.insert((next.dev, next.ino), next);
            }
        }
        Ok(())
    }
}

impl Stamp {
    fn same_renamed_leaf(self, expected: Self) -> bool {
        self == Self {
            changed: self.changed,
            nanos: self.nanos,
            ..expected
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use std::os::unix::fs::PermissionsExt;

    fn private_parent() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(fs::canonicalize(std::env::temp_dir()).unwrap())
            .unwrap()
    }

    #[test]
    fn shared_stage_parent_refuses_without_changing_its_entries() {
        let temp = private_parent();
        let root = File::open(temp.path()).unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o770)).unwrap();
        assert!(
            PrivateStage::create_in(
                root,
                temp.path(),
                "stage-",
                &File::open(temp.path()).unwrap()
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        assert_eq!(
            fs::metadata(temp.path()).unwrap().permissions().mode() & 0o7777,
            0o770
        );
    }

    #[test]
    fn stage_cleanup_leaves_a_replacement_directory_and_recovery_receipt_intact() {
        let temp = private_parent();
        let root = File::open(temp.path()).unwrap();
        let private = PrivateStage::new(temp.path(), temp.path(), &root).unwrap();
        write_stage_origin(&private.dir, "entry", b"sub/original").unwrap();
        let moved = temp.path().join("moved");
        fs::rename(&private.display_path, &moved).unwrap();
        fs::create_dir(&private.display_path).unwrap();
        let err = private.finish(Ok(())).unwrap_err().to_string();
        assert!(err.contains("identity changed"));
        assert!(private.display_path.is_dir());
        assert_eq!(fs::read(moved.join("entry.path")).unwrap(), b"sub/original");
    }

    #[test]
    fn nested_live_moves_require_kernel_confinement() {
        assert!(can_confine_move(true, false, true, false));
        assert!(can_confine_move(true, false, true, true));
        assert!(can_confine_move(true, false, false, false));
        assert!(!can_confine_move(true, false, false, true));

        assert!(can_confine_move(false, true, false, false));
        assert!(!can_confine_move(false, true, false, true));

        assert!(!can_confine_move(false, false, false, false));
        assert!(!can_confine_move(false, false, true, true));
    }

    #[test]
    fn cross_device_without_writable_same_fs_parent_refuses_before_staging() {
        use std::os::unix::fs::MetadataExt;

        let store_tmp = private_parent();
        let store_dev = fs::metadata(store_tmp.path()).unwrap().dev();
        let alt = [
            Path::new("/dev/shm"),
            Path::new("/tmp"),
            Path::new("/var/tmp"),
        ]
        .into_iter()
        .find_map(|p| {
            let m = fs::metadata(p).ok()?;
            (m.is_dir() && m.dev() != store_dev)
                .then(|| tempfile::tempdir_in(p).ok())
                .flatten()
        });
        if let Some(other_fs) = alt {
            let root = File::open(other_fs.path()).unwrap();
            // Simulate a mount root whose parent directory lives on `store_dev`.
            let mount_like = store_tmp.path().join("mount-root");
            let err = PrivateStage::new(store_tmp.path(), &mount_like, &root).err();
            assert!(matches!(err, Some(UndoError::UnsafeFolder(_))));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn preflight_checks_the_mount_of_the_named_entry() {
        let temp = private_parent();
        let plain = temp.path().join("plain");
        fs::create_dir(&plain).unwrap();
        let check = |path: &Path, expect_boundary| {
            let ws = Workspace::open(path.parent().unwrap()).unwrap();
            let name = path.file_name().unwrap();
            let entry = stamp(&ws.root, name).unwrap().unwrap();
            assert_eq!(entry.dev, Stamp::for_file(&ws.root).unwrap().dev);
            let mut scan = Scan::default();
            scan.seen
                .insert(RelPath::root_child(name.as_bytes()).unwrap(), entry);
            assert_eq!(ws.preflight_mounts(&scan).is_err(), expect_boundary);
        };
        check(&plain, false);
        // An existing read-only fixture exercises a real same-device bind without mount privileges.
        if let Some(bind) = std::env::var_os("DESK_TEST_SAME_DEVICE_BIND") {
            check(Path::new(&bind), true);
        }
    }

    #[test]
    fn incomplete_removal_keeps_claimed_bytes_and_original_path() {
        let temp = private_parent();
        let store = temp.path().join("store");
        let selected = temp.path().join("selected");
        fs::create_dir(&store).unwrap();
        fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        git_store::ensure_bare_repo(&store).unwrap();
        fs::create_dir(&selected).unwrap();
        fs::write(selected.join("live"), b"keep").unwrap();
        let ws = Workspace::open(&selected).unwrap();
        let mut scan = ws.capture(&store, 1024, SnapshotKind::BeforeUndo).unwrap();
        let private = PrivateStage::new(&store, &selected, &ws.root).unwrap();
        let mut mutation = Mutation {
            stage: private.dir.try_clone().unwrap(),
            confined: false,
            aliases: BTreeMap::new(),
        };
        let rel = RelPath::root_child(b"live").unwrap();
        let result = mutation.remove_with_check(
            &ws.root,
            &rel,
            &mut scan,
            &BTreeSet::from([rel.clone()]),
            |_| Err(changed()),
        );
        let message = private.finish(result).unwrap_err().to_string();
        assert!(message.contains("incomplete recovery"));
        assert!(message.contains(private.display_path.to_str().unwrap()));
        let names = fs::read_dir(&private.display_path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 2);
        let receipt = names
            .iter()
            .find(|p| p.extension().is_some_and(|ext| ext == "path"))
            .unwrap();
        assert_eq!(fs::read(receipt).unwrap(), b"live");
        assert_eq!(fs::read(receipt.with_extension("")).unwrap(), b"keep");
    }

    #[test]
    fn exclusive_install_keeps_an_arrival_at_the_destination() {
        let temp = private_parent();
        let destination = File::open(temp.path()).unwrap();
        let private = PrivateStage::new(temp.path(), temp.path(), &destination).unwrap();
        fs::write(private.display_path.join("prepared"), b"stored").unwrap();
        fs::write(temp.path().join("document"), b"live").unwrap();
        let prepared = Temporary {
            dir: private.dir.try_clone().unwrap(),
            name: "prepared".into(),
            id: stamp(&private.dir, "prepared".as_ref()).unwrap().unwrap(),
        };
        assert!(prepared.install(&destination, "document".as_ref()).is_err());
        assert_eq!(fs::read(temp.path().join("document")).unwrap(), b"live");
        private.finish(Ok(())).unwrap();
    }

    #[test]
    fn unconfined_nested_mutations_refuse_before_publication() {
        let temp = private_parent();
        let store = temp.path().join("store");
        let selected = temp.path().join("selected");
        let nested = selected.join("section");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&store).unwrap();
        fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
        git_store::ensure_bare_repo(&store).unwrap();
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(nested.join("live"), b"original").unwrap();
        fs::write(nested.join("existing"), b"keep-existing").unwrap();

        let ws = Workspace::open(&selected).unwrap();
        let mut scan = ws.capture(&store, 1024, SnapshotKind::BeforeUndo).unwrap();
        let private = PrivateStage::new(&store, &selected, &ws.root).unwrap();

        let rel_live = RelPath::from_bytes(b"section/live").unwrap();
        let rel_newdir = RelPath::from_bytes(b"section/newdir").unwrap();
        let rel_existing = RelPath::from_bytes(b"section/existing").unwrap();
        let rel_fresh = RelPath::from_bytes(b"section/fresh").unwrap();

        let vp_remove = ws.verified_parent(&rel_live, &scan).unwrap();
        let vp_newdir = ws.verified_parent(&rel_newdir, &scan).unwrap();
        let vp_existing = ws.verified_parent(&rel_existing, &scan).unwrap();
        let vp_fresh = ws.verified_parent(&rel_fresh, &scan).unwrap();

        // Simulate a concurrent parent escape after `verified_parent` opened handles,
        // Each unconfined mutation must reject this handle before the namespace operation.
        fs::rename(&nested, outside.join("section")).unwrap();

        let mut mutation = Mutation {
            stage: private.dir.try_clone().unwrap(),
            confined: false,
            aliases: BTreeMap::new(),
        };
        let remove_set = BTreeSet::from([rel_live.clone()]);

        assert!(
            mutation
                .remove_from_workspace(&ws, &vp_remove, &rel_live, &mut scan, &remove_set)
                .is_err()
        );
        assert_eq!(fs::read(outside.join("section/live")).unwrap(), b"original");

        assert!(mutation.install_directory(&ws, &vp_newdir).is_err());
        assert!(!outside.join("section/newdir").exists());

        fs::write(private.display_path.join("prep-existing"), b"clobber").unwrap();
        let temp_existing = Temporary {
            dir: private.dir.try_clone().unwrap(),
            name: "prep-existing".into(),
            id: stamp(&private.dir, "prep-existing".as_ref())
                .unwrap()
                .unwrap(),
        };
        assert!(
            temp_existing
                .install_verified(&mutation, &ws, &vp_existing)
                .is_err()
        );
        assert_eq!(
            fs::read(outside.join("section/existing")).unwrap(),
            b"keep-existing"
        );

        fs::write(private.display_path.join("prep-fresh"), b"fresh").unwrap();
        let temp_fresh = Temporary {
            dir: private.dir.try_clone().unwrap(),
            name: "prep-fresh".into(),
            id: stamp(&private.dir, "prep-fresh".as_ref()).unwrap().unwrap(),
        };
        assert!(
            temp_fresh
                .install_verified(&mutation, &ws, &vp_fresh)
                .is_err()
        );
        assert!(!outside.join("section/fresh").exists());

        private.finish(Ok(())).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kernel_checks_both_parents_of_the_actual_move() {
        let temp = private_parent();
        let selected = temp.path().join("selected");
        let nested = selected.join("section");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&outside).unwrap();
        let root = File::open(&selected).unwrap();
        let parent = File::open(&nested).unwrap();
        let private = PrivateStage::new(temp.path(), &selected, &root).unwrap();
        fs::write(nested.join("live"), b"original").unwrap();
        fs::write(private.display_path.join("ready"), b"restored").unwrap();
        // Keep a checked parent open across a namespace change. The two calls below
        // exercise the same kernel operation used for both cleanup and installation.
        fs::rename(&nested, outside.join("section")).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mutation = Mutation::new(&private, &root).unwrap();
                assert!(mutation.confined);
                assert!(
                    move_exclusive(&parent, "live".as_ref(), &mutation.stage, "saved".as_ref())
                        .is_err()
                );
                assert!(
                    move_exclusive(&mutation.stage, "ready".as_ref(), &parent, "new".as_ref())
                        .is_err()
                );
                move_exclusive(&mutation.stage, "ready".as_ref(), &root, "new".as_ref()).unwrap();
            })
            .join()
            .unwrap()
        });
        assert_eq!(fs::read(outside.join("section/live")).unwrap(), b"original");
        assert!(!outside.join("section/new").exists());
        assert_eq!(fs::read(selected.join("new")).unwrap(), b"restored");
        private.finish(Ok(())).unwrap();
    }
}
