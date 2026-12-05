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

pub(super) struct PrivateStage {
    display_path: PathBuf,
    parent: File,
    name: String,
    id: Stamp,
    pub(super) dir: File,
}

impl PrivateStage {
    /// Prefer staging inside the private undo store (`~/.ragon/desk/undo/<id>/`). When the
    /// selected folder lives on another mount (`st_dev` differs), stage in an `O_NOFOLLOW`,
    /// `0700`, owner-verified sibling directory inside the selected folder's parent so
    /// staging remains on the same filesystem while staying outside the Desk folder.
    pub(super) fn new(
        store: &Path,
        workspace_name: &Path,
        root: &File,
    ) -> Result<Self, UndoError> {
        let root_dev = Stamp::for_file(root)?.dev;
        let store_dir = open_root(store)?;
        if Stamp::for_file(&store_dir)?.dev == root_dev {
            return Self::create_in(store_dir, store, "undo-stage-", root_dev);
        }
        let parent_path = workspace_name.parent().ok_or_else(unavailable_stage)?;
        let parent_dir = open_root(parent_path).map_err(|_| unavailable_stage())?;
        if Stamp::for_file(&parent_dir)?.dev != root_dev {
            return Err(unavailable_stage());
        }
        Self::create_in(parent_dir, parent_path, ".ragon-undo-stage-", root_dev)
    }

    fn create_in(
        parent: File,
        base: &Path,
        prefix: &str,
        root_dev: u64,
    ) -> Result<Self, UndoError> {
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
                    rustix::io::Errno::ACCESS
                    | rustix::io::Errno::PERM
                    | rustix::io::Errno::ROFS,
                ) => return Err(unavailable_stage()),
                Err(err) => return Err(err.into()),
            }
            let dir = match directory(&parent, name.as_ref()) {
                Ok(dir) => dir,
                Err(err) => {
                    let _ = unlinkat(&parent, name.as_str(), AtFlags::REMOVEDIR);
                    return Err(err);
                }
            };
            let verified = (|| -> Result<Stamp, UndoError> {
                at::fchmod(&dir, Mode::RWXU)?;
                let raw = fstat(&dir)?;
                // SAFETY: `geteuid` has no preconditions and reads process credentials only.
                let euid = unsafe { libc::geteuid() };
                if raw.st_uid != euid {
                    return Err(UndoError::UnsafeStore(
                        "private undo stage has unexpected owner".into(),
                    ));
                }
                let st: Stamp = raw.into();
                if st.dev != root_dev || (st.mode & 0o777) != 0o700 {
                    return Err(UndoError::UnsafeStore(
                        "private undo stage has unexpected device or permissions".into(),
                    ));
                }
                if !stamp(&parent, name.as_ref())?.is_some_and(|live| live.same_dir(st)) {
                    return Err(changed());
                }
                Ok(st)
            })();
            let id = match verified {
                Ok(id) => id,
                Err(err) => {
                    let _ = unlinkat(&parent, name.as_str(), AtFlags::REMOVEDIR);
                    return Err(err);
                }
            };
            parent.sync_all()?;
            // Never recursively discard a concurrent entry that could not be put back.
            return Ok(Self {
                display_path: base.join(&name),
                parent,
                name,
                id,
                dir,
            });
        }
        Err(unavailable_stage())
    }

    pub(super) fn finish<T>(&self, result: Result<T, UndoError>) -> Result<T, UndoError> {
        let removed = match stamp(&self.parent, self.name.as_ref()) {
            Ok(Some(live)) if live.same_dir(self.id) => {
                unlinkat(&self.parent, self.name.as_str(), AtFlags::REMOVEDIR)
                    .map_err(io::Error::from)
            }
            Ok(_) => Err(io::Error::other("staging directory identity changed")),
            Err(UndoError::Io(err)) => Err(err),
            Err(other) => Err(io::Error::other(other.to_string())),
        };
        if let Err(err) = removed {
            return Err(UndoError::UnsafeStore(format!(
                "undo staging retained at {} ({err}); {}",
                self.display_path.display(),
                result.err().map_or_else(String::new, |e| e.to_string())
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
    if is_linux {
        confined || !nested
    } else {
        is_apple
    }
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
        let _ = unlinkat(stage, origin_name.as_str(), AtFlags::empty());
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
        if Stamp::for_file(root)?.dev != Stamp::for_file(&stage)?.dev {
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

    pub(super) fn install_directory(
        &self,
        ws: &Workspace,
        vp: &VerifiedParent,
        name: &OsStr,
    ) -> Result<File, UndoError> {
        let staged = self.name();
        mkdirat(&self.stage, staged.as_str(), Mode::RWXU)?;
        let child = match directory(&self.stage, staged.as_ref()) {
            Ok(child) => child,
            Err(err) => {
                let _ = unlinkat(&self.stage, staged.as_str(), AtFlags::REMOVEDIR);
                return Err(err);
            }
        };
        let child_id = Stamp::for_file(&child)?;
        if let Err(err) = move_exclusive(&self.stage, staged.as_ref(), &vp.dir, name) {
            unlinkat(&self.stage, staged.as_str(), AtFlags::REMOVEDIR)?;
            return Err(err);
        }
        if let Err(err) = ws.verify_after_move(vp) {
            if stamp(&vp.dir, name)?.is_some_and(|s| s.same_dir(child_id))
                && move_exclusive(&vp.dir, name, &self.stage, staged.as_ref()).is_ok()
            {
                let _ = unlinkat(&self.stage, staged.as_str(), AtFlags::REMOVEDIR);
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
        let outcome = post_move_check(()).and_then(|()| {
            self.discard(&staged, rel, expected, scan, remove)
        });
        if let Err(err) = outcome {
            if stamp(&self.stage, staged.as_ref())?.is_some() {
                move_exclusive(&self.stage, staged.as_ref(), parent, leaf(rel)).map_err(
                    |back| {
                        UndoError::UnsafeStore(format!(
                            "could not return {staged} to {} ({back}) after {err}",
                            rel.display_lossy()
                        ))
                    },
                )?;
            }
            remove_stage_origin(&self.stage, &staged)?;
            return Err(err);
        }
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

    #[test]
    fn platform_parent_confinement_matrix_allows_apple_nested_and_requires_linux_landlock() {
        assert!(can_confine_move(true, false, true, false));
        assert!(can_confine_move(true, false, true, true));
        assert!(can_confine_move(true, false, false, false));
        assert!(!can_confine_move(true, false, false, true));

        assert!(can_confine_move(false, true, false, false));
        assert!(can_confine_move(false, true, false, true));

        assert!(!can_confine_move(false, false, false, false));
        assert!(!can_confine_move(false, false, true, true));
    }

    #[test]
    fn cross_device_without_writable_same_fs_parent_refuses_before_staging() {
        use std::os::unix::fs::MetadataExt;

        let store_tmp = tempfile::tempdir().unwrap();
        let store_dev = fs::metadata(store_tmp.path()).unwrap().dev();
        let alt = [Path::new("/dev/shm"), Path::new("/tmp"), Path::new("/var/tmp")]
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

    #[test]
    fn exclusive_install_keeps_an_arrival_at_the_destination() {
        let temp = tempfile::tempdir().unwrap();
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
    fn interval_containment_rolls_back_moved_parent_without_landlock() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("store");
        let selected = temp.path().join("selected");
        let nested = selected.join("section");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&store).unwrap();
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
        // exercising the non-Landlock (`confined: false`, e.g. macOS) rollback path.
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

        assert!(
            mutation
                .install_directory(&ws, &vp_newdir, "newdir".as_ref())
                .is_err()
        );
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
                .install_verified(&ws, &vp_existing, "existing".as_ref())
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
                .install_verified(&ws, &vp_fresh, "fresh".as_ref())
                .is_err()
        );
        assert!(!outside.join("section/fresh").exists());

        private.finish(Ok(())).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn kernel_checks_both_parents_of_the_actual_move() {
        let temp = tempfile::tempdir().unwrap();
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
