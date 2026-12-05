//! Live namespace edits are exclusive moves between the selected tree and private staging.
//! A Linux cross-directory rename holds the filesystem rename lock across the Landlock
//! ancestry check and the namespace change. An open parent alone has no such property.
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

pub(super) struct PrivateStage {
    path: PathBuf,
    dir: File,
}

impl PrivateStage {
    pub(super) fn new(store: &Path) -> Result<Self, UndoError> {
        let temp = tempfile::Builder::new()
            .prefix("undo-stage-")
            .tempdir_in(store)?;
        let dir = File::open(temp.path())?;
        File::open(store)?.sync_all()?;
        // Never recursively discard a concurrent entry that could not be put back.
        Ok(Self {
            path: temp.keep(),
            dir,
        })
    }

    pub(super) fn finish<T>(&self, result: Result<T, UndoError>) -> Result<T, UndoError> {
        if let Err(err) = std::fs::remove_dir(&self.path) {
            return Err(UndoError::UnsafeStore(format!(
                "undo staging retained at {} ({err}); {}",
                self.path.display(),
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

pub(super) struct Mutation {
    path: PathBuf,
    pub(super) stage: File,
    confined: bool,
    // Removing one captured name changes ctime and nlink at all surviving aliases.
    aliases: BTreeMap<(u64, u64), Stamp>,
}

impl Mutation {
    pub(super) fn new(private: &PrivateStage, root: &File) -> Result<Self, UndoError> {
        let stage = private.dir.try_clone()?;
        if Stamp::for_file(root)?.dev != Stamp::for_file(&stage)?.dev {
            return Err(UndoError::UnsafeFolder(
                "undo requires private staging on the selected folder's filesystem".into(),
            ));
        }
        #[cfg(target_os = "linux")]
        let confined = confine(root, &stage);
        #[cfg(not(target_os = "linux"))]
        let confined = false;
        Ok(Self {
            path: private.path.clone(),
            stage,
            confined,
            aliases: BTreeMap::new(),
        })
    }

    pub(super) fn require_parent(&self, rel: &RelPath) -> Result<(), UndoError> {
        if !cfg!(any(target_os = "linux", target_vendor = "apple"))
            || (!self.confined && rel.as_bytes().contains(&b'/'))
        {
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

    pub(super) fn install_directory(&self, parent: &File, name: &OsStr) -> Result<File, UndoError> {
        let staged = self.name();
        mkdirat(&self.stage, staged.as_str(), Mode::RWXU)?;
        let child = directory(&self.stage, staged.as_ref())?;
        if let Err(err) = move_exclusive(&self.stage, staged.as_ref(), parent, name) {
            unlinkat(&self.stage, staged.as_str(), AtFlags::REMOVEDIR)?;
            return Err(err);
        }
        Ok(child)
    }

    pub(super) fn remove(
        &mut self,
        parent: &File,
        rel: &RelPath,
        scan: &mut Scan,
        remove: &BTreeSet<RelPath>,
    ) -> Result<(), UndoError> {
        let expected = self.expected(scan, rel).ok_or_else(changed)?;
        verify(parent, leaf(rel), Some(expected))?;
        let staged = self.name();
        // Keep the original byte path with any claimed item left by a crash or a
        // failed rollback, including a concurrent entry absent from the recovery tree.
        let origin = self.path.join(format!("{staged}.path"));
        git_store::write_private_file_atomic(&origin, rel.as_bytes())?;
        if let Err(err) = move_exclusive(parent, leaf(rel), &self.stage, staged.as_ref()) {
            std::fs::remove_file(origin)?;
            return Err(err);
        }
        // Only discard the entry actually displaced. Concurrent arrivals at its old name
        // survive both rollback and subsequent installation.
        if let Err(err) = self.discard(&staged, rel, expected, scan, remove) {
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
            std::fs::remove_file(origin)?;
            return Err(err);
        }
        std::fs::remove_file(origin)?;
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
                .try_for_each(|c| self.remove(&dir, c, scan, remove));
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
    fn exclusive_install_keeps_an_arrival_at_the_destination() {
        let temp = tempfile::tempdir().unwrap();
        let private = PrivateStage::new(temp.path()).unwrap();
        let destination = File::open(temp.path()).unwrap();
        fs::write(private.path.join("prepared"), b"stored").unwrap();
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
        let private = PrivateStage::new(temp.path()).unwrap();
        fs::write(nested.join("live"), b"original").unwrap();
        fs::write(private.path.join("ready"), b"restored").unwrap();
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
