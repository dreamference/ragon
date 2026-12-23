//! Emptying the listed caches when the disk is full (spec W3). The watchdog is privileged and the
//! folders belong to an ordinary account, so nothing is reached by a path that the account could
//! swap: every step opens the next name inside the folder it already holds and never follows a link.
//!
//! A file goes only if the installation's account (or the system account, which containers write as)
//! owns it, it has one name and it is on the same volume. Everything else stays where it is.

use crate::manifest::CACHES;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reclaimed {
    pub files: u64,
    pub bytes: u64,
    /// Something stayed: not verified as the cache's own, or not reached within the limits.
    pub left: bool,
}

/// Files at most in one step, so that a repair ends.
pub const MAX_FILES: u64 = 500_000;
/// Folders inside folders at most: each one holds an open file.
pub const MAX_DEPTH: usize = 32;

/// Whether this platform can delete without following a swapped folder.
pub const SUPPORTED: bool = cfg!(unix);

/// Whether a listed cache is there, verified, and has something in it.
pub fn possible(home: &Path, account: u32) -> bool {
    CACHES
        .iter()
        .any(|cache| imp::has_entries(home, cache, account))
}

/// Empties the listed caches and keeps their folders.
pub fn run(home: &Path, account: u32) -> Reclaimed {
    let mut done = Reclaimed::default();
    for cache in CACHES {
        imp::empty(home, cache, account, &mut done);
    }
    done
}

#[cfg(unix)]
mod imp {
    use super::{MAX_DEPTH, MAX_FILES, Reclaimed};
    use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, fstat, openat, statat, unlinkat};
    use std::ffi::{CStr, CString};
    use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
    use std::path::Path;

    /// Who may own what is deleted, and on which volume it has to be.
    struct Bounds {
        account: u32,
        home: Stat,
    }

    impl Bounds {
        fn own(&self, stat: &Stat) -> bool {
            (stat.st_uid == self.account || stat.st_uid == 0) && stat.st_dev == self.home.st_dev
        }
    }

    const FOLDER: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    /// The cache's folder, opened name by name from the home, all of it on the home's volume.
    fn open(home: &Path, cache: &str, account: u32) -> Option<(OwnedFd, Bounds)> {
        let mut folder = rustix::fs::open(home, FOLDER, Mode::empty()).ok()?;
        let bounds = Bounds {
            account,
            home: fstat(&folder).ok()?,
        };
        if bounds.home.st_uid != account {
            return None;
        }
        for name in cache.split('/') {
            folder = openat(&folder, name, FOLDER, Mode::empty()).ok()?;
            if !bounds.own(&fstat(&folder).ok()?) {
                return None;
            }
        }
        Some((folder, bounds))
    }

    /// The names in a folder, without `.` and `..`, at most `limit` of them.
    fn names(folder: BorrowedFd<'_>, limit: usize) -> Vec<CString> {
        let Ok(entries) = Dir::read_from(folder) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_owned())
            .filter(|name| !matches!(name.to_bytes(), b"." | b".."))
            .take(limit)
            .collect()
    }

    pub fn has_entries(home: &Path, cache: &str, account: u32) -> bool {
        open(home, cache, account).is_some_and(|(folder, _)| !names(folder.as_fd(), 1).is_empty())
    }

    pub fn empty(home: &Path, cache: &str, account: u32, done: &mut Reclaimed) {
        if let Some((folder, bounds)) = open(home, cache, account) {
            clear(folder.as_fd(), &bounds, 0, done);
        }
    }

    /// A round of names at a time, so that a huge folder does not fill the watchdog's memory.
    const ROUND: usize = 1024;

    fn clear(folder: BorrowedFd<'_>, bounds: &Bounds, depth: usize, done: &mut Reclaimed) {
        loop {
            let names = names(folder, ROUND);
            let mut removed = false;
            let mut left = false;
            for name in &names {
                if done.files >= MAX_FILES || !remove(folder, name, bounds, depth, done) {
                    left = true;
                } else {
                    removed = true;
                }
            }
            done.left |= left;
            if !removed || names.len() < ROUND {
                return;
            }
        }
    }

    fn remove(
        folder: BorrowedFd<'_>,
        name: &CStr,
        bounds: &Bounds,
        depth: usize,
        done: &mut Reclaimed,
    ) -> bool {
        let Ok(stat) = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
            return false;
        };
        if !bounds.own(&stat) {
            return false;
        }
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile if u64::from(stat.st_nlink) == 1 => {
                if unlinkat(folder, name, AtFlags::empty()).is_err() {
                    return false;
                }
                done.files += 1;
                done.bytes += u64::try_from(stat.st_blocks).unwrap_or(0) * 512;
                true
            }
            FileType::Directory if depth < MAX_DEPTH => {
                let Ok(inner) = openat(folder, name, FOLDER, Mode::empty()) else {
                    return false;
                };
                // Looked at again through the open folder: the name may lead elsewhere by now.
                if !fstat(&inner).is_ok_and(|stat| bounds.own(&stat)) {
                    return false;
                }
                clear(inner.as_fd(), bounds, depth + 1, done);
                unlinkat(folder, name, AtFlags::REMOVEDIR).is_ok()
            }
            _ => false,
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use super::Reclaimed;
    use std::path::Path;

    pub fn has_entries(_home: &Path, _cache: &str, _account: u32) -> bool {
        false
    }

    pub fn empty(_home: &Path, _cache: &str, _account: u32, _done: &mut Reclaimed) {}
}
