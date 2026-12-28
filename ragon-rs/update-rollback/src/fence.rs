//! The fence for the old paths (§7 of the spec, tracker #1254): no updater from before 0.9.12 can write
//! there, as an administrator either, with one limit on Windows that the tests below show. On Linux and a Mac it
//! is the immutable flag, on Windows a deny rule for
//! everybody at the head of the access list. The updater's lock file stays writable.

use crate::files::{self, at};
use crate::{Layout, Result, os};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Close the old paths, or open them again with `on` false. Repeatable. On an error some are closed: the
/// undo of the set-up opens them.
pub(crate) fn set(layout: &Layout, fence: os::Fence, on: bool) -> Result<()> {
    if on {
        // Inside a closed folder it could not be made any more.
        files::open_lock(&layout.install_lock).map_err(|error| at(&layout.install_lock, error))?;
    }
    each(layout, fence, &mut |path, whole| {
        os::fence(path, fence, whole, on)
    })?;
    layout
        .old
        .iter()
        .filter(|old| old.path.exists())
        .try_for_each(|old| os::sync_volume(&old.path).map_err(|error| at(&old.path, error)))
}

/// Every old path is closed; an error names the ones that are open.
pub(crate) fn verify(layout: &Layout, fence: os::Fence) -> Result<()> {
    let mut open = Vec::new();
    each(layout, fence, &mut |path, whole| {
        if !os::is_fenced(path, fence, whole)? {
            open.push(path.display().to_string());
        }
        Ok(())
    })?;
    match open.len() {
        0 => Ok(()),
        count => Err(format!(
            "{count} installed files or folders can still be changed by an older updater: {}",
            open.join(", ")
        )),
    }
}

/// Whether this account and these file systems allow the fence. Changes nothing.
pub(crate) fn check(layout: &Layout) -> Result<()> {
    if !os::is_administrator() {
        return Err("it needs administrator rights (on Linux and a Mac: sudo)".into());
    }
    layout.old.iter().try_for_each(|old| {
        for path in [Some(old.path.clone()), target(&old.path)]
            .into_iter()
            .flatten()
        {
            if !os::can_fence(&path).map_err(|error| at(&path, error))? {
                return Err(at(
                    &path,
                    "its file system cannot close it to older updaters",
                ));
            }
        }
        Ok(())
    })
}

/// Calls `work` for each old path and what is below it, a folder before its content, so that nothing new
/// appears in one that was read. With `whole` false it only has to stay where it is.
fn each(
    layout: &Layout,
    fence: os::Fence,
    work: &mut dyn FnMut(&Path, bool) -> io::Result<()>,
) -> Result<()> {
    for old in &layout.old {
        // Whoever may remove an entry of a folder can replace it, on Windows also a closed one.
        if fence.parents
            && let Some(parent) = old.path.parent().filter(|parent| parent.is_dir())
        {
            work(parent, false).map_err(|error| at(parent, error))?;
        }
        for path in [Some(old.path.clone()), target(&old.path)]
            .into_iter()
            .flatten()
        {
            below(&path, &layout.install_lock, work)?;
        }
    }
    let lock = &layout.install_lock;
    if fence.parents && lock.exists() {
        work(lock, false).map_err(|error| at(lock, error))?;
    }
    Ok(())
}

/// What an old path that is a link leads to: the engine of a Mac node.
fn target(path: &Path) -> Option<PathBuf> {
    path.is_symlink()
        .then(|| path.canonicalize().ok())
        .flatten()
}

fn below(
    path: &Path,
    lock: &Path,
    work: &mut dyn FnMut(&Path, bool) -> io::Result<()>,
) -> Result<()> {
    if path == lock {
        return Ok(());
    }
    let kind = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        data => data.map_err(|error| at(path, error))?,
    };
    work(path, true).map_err(|error| at(path, error))?;
    if kind.is_dir() {
        for item in fs::read_dir(path).map_err(|error| at(path, error))? {
            below(&item.map_err(|error| at(path, error))?.path(), lock, work)?;
        }
    }
    Ok(())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
#[path = "../tests/administrator/mod.rs"]
mod administrator;

/// With real files. On Linux and a Mac the flag is one that needs no root; everything else is the same code.
#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod tests {
    use super::*;
    use crate::os::TEST_FENCE as FENCE;
    use crate::{Folders, Installed};

    struct Install {
        _root: tempfile::TempDir,
        fence: os::Fence,
        base: PathBuf,
        layout: Layout,
    }

    impl Install {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let base = root.path().canonicalize().unwrap();
            fs::create_dir_all(base.join("Ragon/bin/data")).unwrap();
            fs::write(base.join("Ragon/bin/ragon"), "old").unwrap();
            fs::write(base.join("Ragon/bin/data/list"), "old").unwrap();
            let folders = Folders {
                generations: base.join("generations"),
                state: base.join("state"),
            };
            let installed = Installed {
                client: Some(base.join("Ragon/bin")),
                ..Installed::default()
            };
            let mut layout = Layout::unix(&folders, &installed);
            #[cfg(unix)]
            std::os::unix::fs::symlink("nowhere", base.join("Ragon/bin/link")).unwrap();
            #[cfg(target_os = "macos")]
            {
                fs::create_dir_all(base.join("engines/1")).unwrap();
                fs::write(base.join("engines/1/model"), "old").unwrap();
                std::os::unix::fs::symlink(base.join("engines/1"), base.join("engine")).unwrap();
                layout
                    .old
                    .push(crate::Old::new(base.join("engine"), "engine"));
            }
            layout
                .old
                .push(crate::Old::new(base.join("not installed"), "app"));
            Self {
                _root: root,
                fence: FENCE,
                base,
                layout,
            }
        }

        /// Everything an updater could do to the old paths.
        fn write_all(&self) -> Vec<(&'static str, io::Result<()>)> {
            let bin = self.base.join("Ragon/bin");
            let mut done = vec![
                ("overwrite", fs::write(bin.join("ragon"), "new")),
                ("add", fs::write(bin.join("added"), "new")),
                ("add below", fs::write(bin.join("data/added"), "new")),
                (
                    "rename",
                    fs::rename(bin.join("ragon"), bin.join("ragon.old")),
                ),
                ("remove", fs::remove_file(bin.join("data/list"))),
                (
                    "move the folder",
                    fs::rename(&bin, self.base.join("Ragon/moved")),
                ),
            ];
            if cfg!(target_os = "macos") {
                done.push((
                    "engine",
                    fs::write(self.base.join("engines/1/model"), "new"),
                ));
                done.push((
                    "switch the engine",
                    fs::remove_file(self.base.join("engine")),
                ));
            }
            done
        }
    }

    impl Drop for Install {
        fn drop(&mut self) {
            let _ = set(&self.layout, self.fence, false);
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn no_old_path_can_be_written_until_the_undo_opens_it() {
        if !administrator::can_run(os::is_administrator()) {
            return;
        }
        #[cfg(windows)]
        os::restore_right(false);
        closes_until_the_undo(Install::new());
    }

    /// The real flag, on a disk that keeps it.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs root"]
    fn as_root_no_old_path_can_be_written_until_the_undo_opens_it() {
        let mut install = Install::new();
        install.fence = os::FENCE;
        check(&install.layout).unwrap();
        closes_until_the_undo(install);
    }

    /// Nobody can replace a link in a closed folder; the flag itself does not go onto one.
    #[cfg(target_os = "linux")]
    #[test]
    fn every_old_path_has_the_flag_until_the_undo_takes_it() {
        let install = Install::new();
        let layout = &install.layout;
        let marked = |path: &str| os::is_fenced(&install.base.join(path), FENCE, true).unwrap();
        let every = [
            "Ragon/bin",
            "Ragon/bin/ragon",
            "Ragon/bin/data/list",
            "Ragon/bin/link",
        ];
        for _ in 0..2 {
            set(layout, FENCE, true).unwrap();
            verify(layout, FENCE).unwrap();
            assert!(every.iter().all(|path| marked(path)));
        }
        assert!(!os::is_fenced(&layout.install_lock, FENCE, true).unwrap());
        for _ in 0..2 {
            set(layout, FENCE, false).unwrap();
            verify(layout, FENCE).unwrap_err();
            assert!(!every.iter().any(|path| marked(path)));
        }
        // An old path that is a link itself is in a folder that stays open.
        let link = install.base.join("engine");
        std::os::unix::fs::symlink(install.base.join("Ragon"), &link).unwrap();
        assert!(!os::can_fence(&link).unwrap());
        os::fence(&link, FENCE, true, true).unwrap_err();
        assert!(!os::can_fence(Path::new("/proc")).unwrap());
        // Without the right to it, the real flag is refused, and the set-up asks before it starts.
        if !os::is_administrator() {
            os::fence(&install.base.join("Ragon"), os::FENCE, true, true).unwrap_err();
            let why = check(layout).unwrap_err();
            assert!(why.contains("administrator rights"), "{why}");
        }
    }

    fn closes_until_the_undo(install: Install) {
        let layout = &install.layout;
        let fence = install.fence;
        let why = verify(layout, fence).unwrap_err();
        assert!(
            why.contains("ragon") && why.contains("can still be changed"),
            "{why}"
        );
        for _ in 0..2 {
            set(layout, fence, true).unwrap();
            verify(layout, fence).unwrap();
        }
        for (what, result) in install.write_all() {
            assert!(result.is_err(), "{what}");
        }
        assert_eq!(
            fs::read_to_string(install.base.join("Ragon/bin/ragon")).unwrap(),
            "old"
        );
        #[cfg(windows)]
        fs::rename(install.base.join("Ragon"), install.base.join("away")).unwrap_err();
        // Today's updater, and ours, still take this lock, and nobody can take it away.
        fs::remove_file(&layout.install_lock).unwrap_err();
        drop(files::lock(&layout.install_lock).unwrap());
        for _ in 0..2 {
            set(layout, fence, false).unwrap();
            verify(layout, fence).unwrap_err();
        }
        for (what, result) in install.write_all() {
            assert!(result.is_ok(), "{what}: {result:?}");
        }
    }

    #[test]
    fn one_open_file_is_named() {
        if !administrator::can_run(os::is_administrator()) {
            return;
        }
        let install = Install::new();
        let layout = &install.layout;
        set(layout, FENCE, true).unwrap();
        let file = install.base.join("Ragon/bin/data/list");
        os::fence(&file, FENCE, true, false).unwrap();
        let why = verify(layout, FENCE).unwrap_err();
        assert!(
            why.starts_with("1 installed") && why.contains("list"),
            "{why}"
        );
    }

    /// The limit of the Windows fence: whoever holds the right to restore files, as in an
    /// administrator's session over ssh, can still move a file away and another one in. The check sees it.
    #[cfg(windows)]
    #[test]
    fn a_program_swapped_with_the_right_to_restore_files_is_reported() {
        if !administrator::can_run(os::is_administrator()) {
            return;
        }
        let install = Install::new();
        let program = install.base.join("Ragon/bin/ragon");
        let new = install.base.join("new");
        fs::write(&new, "new").unwrap();
        set(&install.layout, FENCE, true).unwrap();
        if !os::is_administrator() {
            return;
        }
        os::restore_right(true);
        fs::rename(&program, install.base.join("aside")).unwrap();
        fs::rename(&new, &program).unwrap();
        let why = verify(&install.layout, FENCE).unwrap_err();
        assert!(
            why.starts_with("1 installed") && why.contains("ragon"),
            "{why}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_undo_leaves_the_access_lists_as_they_were() {
        if !administrator::can_run(os::is_administrator()) {
            return;
        }
        let install = Install::new();
        let bin = install.base.join("Ragon/bin");
        let paths = [
            install.base.join("Ragon"),
            bin.clone(),
            bin.join("ragon"),
            bin.join("data"),
        ];
        let read = || {
            paths
                .clone()
                .map(|path| os::access(&path, &fs::metadata(&path).unwrap()).unwrap())
        };
        let before = read();
        set(&install.layout, FENCE, true).unwrap();
        assert_ne!(read(), before);
        set(&install.layout, FENCE, false).unwrap();
        assert_eq!(read(), before);
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_disk_of_this_machine_can_be_closed() {
        let install = Install::new();
        assert!(os::can_fence(&install.base).unwrap());
        // An account without the rights is found before the question.
        assert_eq!(check(&install.layout).is_ok(), os::is_administrator());
    }
}
