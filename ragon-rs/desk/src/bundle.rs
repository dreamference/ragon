//! Unpacks `ragon-desk-<target>.tar.zst` into a staging directory and swaps it in.
//!
//! The archive is untrusted until its digest has been checked, and even then it is unpacked
//! defensively: relative paths with plain components only, no hard links, devices or FIFOs,
//! symbolic links only to a place inside the bundle, no write through a symbolic link, bounded
//! entry count and size.

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

/// The most entries one bundle may hold.
pub const MAX_ENTRIES: u64 = 400_000;
/// The most bytes one bundle may unpack to.
pub const MAX_UNPACKED_BYTES: u64 = 12 * 1024 * 1024 * 1024;

/// What an update keeps from the installed environment: the user's packages (`ragon desk add`),
/// the office install and the memory cap.
pub const PRESERVED: [&str; 3] = ["extra", "office", "memory-cap"];

/// Limits for one unpack (the tests lower them).
#[derive(Clone, Copy)]
pub struct Limits {
    pub entries: u64,
    pub bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            entries: MAX_ENTRIES,
            bytes: MAX_UNPACKED_BYTES,
        }
    }
}

/// The path of an archive entry as plain components, or an error for `..`, an absolute path, a
/// drive prefix or a name with a backslash. `None` for the archive's own root (`./`).
pub fn safe_relative(path: &Path) -> Result<Option<PathBuf>, String> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                if text.contains('\\') || text.contains('\0') {
                    return Err(format!("unsafe name in the bundle: {}", path.display()));
                }
                clean.push(name);
            }
            Component::CurDir => {}
            _ => return Err(format!("unsafe path in the bundle: {}", path.display())),
        }
    }
    Ok((!clean.as_os_str().is_empty()).then_some(clean))
}

/// Checks a symbolic link's target: relative, only leading `..` (no more than the link's own depth
/// below the root), and plain names after them, so no chain of links can lead out of the bundle.
pub fn check_link_target(entry: &Path, target: &Path) -> Result<(), String> {
    let depth = entry.components().count().saturating_sub(1);
    let mut ups = 0usize;
    let mut descended = false;
    for component in target.components() {
        match component {
            Component::ParentDir if !descended => ups += 1,
            Component::Normal(_) => descended = true,
            Component::CurDir => {}
            _ => {
                return Err(format!(
                    "the link {} points outside the bundle ({})",
                    entry.display(),
                    target.display()
                ));
            }
        }
    }
    if ups > depth {
        return Err(format!(
            "the link {} points outside the bundle ({})",
            entry.display(),
            target.display()
        ));
    }
    Ok(())
}

/// Creates each missing directory of `relative`'s parent (or of `relative` itself for a
/// directory) below `root`, one at a time, and refuses to pass through a link or a file.
pub(crate) fn make_parents(root: &Path, relative: &Path, include_self: bool) -> Result<(), String> {
    let mut current = root.to_path_buf();
    let count = relative.components().count();
    for (index, component) in relative.components().enumerate() {
        if !include_self && index + 1 == count {
            break;
        }
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(format!(
                    "the bundle writes through {}, which is not a plain directory",
                    relative.display()
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|error| format!("{}: {error}", current.display()))?;
            }
            Err(error) => return Err(format!("{}: {error}", current.display())),
        }
    }
    Ok(())
}

pub(crate) fn write_regular(destination: &Path, executable: bool, source: &mut impl Read) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(if executable { 0o755 } else { 0o644 })
            .custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    let _ = executable;
    let mut file = options
        .open(destination)
        .map_err(|error| format!("{}: {error}", destination.display()))?;
    io::copy(source, &mut file).map_err(|error| format!("{}: {error}", destination.display()))?;
    Ok(())
}

#[cfg(unix)]
fn make_link(target: &Path, destination: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, destination)
}

#[cfg(windows)]
fn make_link(target: &Path, destination: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, destination)
}

/// Unpacks a zstd-compressed tar into `staging` (an empty or new directory).
pub fn unpack(archive: &Path, staging: &Path, limits: Limits) -> Result<(), String> {
    let file = fs::File::open(archive).map_err(|error| format!("{}: {error}", archive.display()))?;
    let decoder = zstd::stream::read::Decoder::new(file)
        .map_err(|error| format!("{} is not a zstd file: {error}", archive.display()))?;
    let mut tarball = tar::Archive::new(decoder);
    tarball.set_preserve_permissions(false);
    fs::create_dir_all(staging).map_err(|error| format!("{}: {error}", staging.display()))?;
    let (mut entries, mut bytes) = (0u64, 0u64);
    let listing = tarball
        .entries()
        .map_err(|error| format!("{} is not a tar archive: {error}", archive.display()))?;
    for entry in listing {
        let mut entry = entry.map_err(|error| format!("the bundle is damaged: {error}"))?;
        entries += 1;
        if entries > limits.entries {
            return Err("the bundle has too many entries".to_string());
        }
        let raw = entry.path().map_err(|error| format!("the bundle is damaged: {error}"))?.into_owned();
        let Some(relative) = safe_relative(&raw)? else {
            continue;
        };
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            make_parents(staging, &relative, true)?;
        } else if kind.is_file() {
            bytes = bytes.saturating_add(entry.size());
            if bytes > limits.bytes {
                return Err("the bundle unpacks to more than the allowed size".to_string());
            }
            make_parents(staging, &relative, false)?;
            let executable = entry.header().mode().map(|mode| mode & 0o100 != 0).unwrap_or(false);
            write_regular(&staging.join(&relative), executable, &mut entry)?;
        } else if kind.is_symlink() {
            let target = entry
                .link_name()
                .map_err(|error| format!("the bundle is damaged: {error}"))?
                .ok_or_else(|| format!("the link {} has no target", relative.display()))?
                .into_owned();
            check_link_target(&relative, &target)?;
            make_parents(staging, &relative, false)?;
            make_link(&target, &staging.join(&relative))
                .map_err(|error| format!("{}: {error}", relative.display()))?;
        } else {
            return Err(format!(
                "the bundle holds {}, which is a hard link, device or other special file; refusing it",
                relative.display()
            ));
        }
    }
    Ok(())
}

fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Makes sure the unpacked tree is a desk environment and has what conversions open read-only:
/// `bin/`, `extra/` and an empty `.conversion.lock`.
pub fn finish_staging(staging: &Path) -> Result<(), String> {
    if !staging.join("bin").is_dir() {
        return Err("the bundle is not a desk environment (it has no bin/ directory)".to_string());
    }
    fs::create_dir_all(staging.join("extra")).map_err(|error| error.to_string())?;
    let lock = staging.join(".conversion.lock");
    match fs::symlink_metadata(&lock) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err("the bundle's .conversion.lock is not a plain file".to_string()),
        Err(_) => fs::write(&lock, b"").map_err(|error| error.to_string())?,
    }
    Ok(())
}

/// Swaps `staging` in as `target`, keeping [`PRESERVED`] from the old one. The old tree goes to
/// `old` first and is deleted at the end, so a failure puts it back.
pub fn swap_in(staging: &Path, target: &Path, old: &Path) -> Result<(), String> {
    let had_old = fs::symlink_metadata(target).is_ok();
    if had_old {
        remove_any(old).map_err(|error| error.to_string())?;
        fs::rename(target, old).map_err(|error| format!("could not move the old desk tools aside: {error}"))?;
    }
    if let Err(error) = fs::rename(staging, target) {
        if had_old {
            let _ = fs::rename(old, target);
        }
        return Err(format!("could not put the new desk tools in place: {error}"));
    }
    if had_old {
        for name in PRESERVED {
            let kept = old.join(name);
            if fs::symlink_metadata(&kept).is_err() {
                continue;
            }
            let destination = target.join(name);
            remove_any(&destination).map_err(|error| error.to_string())?;
            fs::rename(&kept, &destination).map_err(|error| {
                format!(
                    "could not keep {name} from the old desk tools (they are in {}): {error}",
                    old.display()
                )
            })?;
        }
        remove_any(old).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    //! Builds bundles for the tests, including hostile ones.
    use std::io::Write;
    use std::path::Path;

    pub enum Item<'a> {
        Dir(&'a str),
        File(&'a str, &'a [u8], u32),
        Link(&'a str, &'a str),
        Hard(&'a str, &'a str),
        Fifo(&'a str),
    }

    /// Writes a tar.zst with the names exactly as given (no sanitising by the builder).
    pub fn build(items: &[Item]) -> Vec<u8> {
        let mut tarball = tar::Builder::new(Vec::new());
        for item in items {
            let mut header = tar::Header::new_gnu();
            let (name, data): (&str, &[u8]) = match item {
                Item::Dir(name) => {
                    header.set_entry_type(tar::EntryType::Directory);
                    header.set_mode(0o755);
                    (name, &[])
                }
                Item::File(name, data, mode) => {
                    header.set_entry_type(tar::EntryType::Regular);
                    header.set_mode(*mode);
                    (name, data)
                }
                Item::Link(name, target) => {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_mode(0o777);
                    set_link(&mut header, target);
                    (name, &[])
                }
                Item::Hard(name, target) => {
                    header.set_entry_type(tar::EntryType::Link);
                    set_link(&mut header, target);
                    (name, &[])
                }
                Item::Fifo(name) => {
                    header.set_entry_type(tar::EntryType::Fifo);
                    (name, &[])
                }
            };
            let field = &mut header.as_old_mut().name;
            field.fill(0);
            field[..name.len()].copy_from_slice(name.as_bytes());
            header.set_size(data.len() as u64);
            header.set_cksum();
            tarball.append(&header, data).unwrap();
        }
        let raw = tarball.into_inner().unwrap();
        zstd::encode_all(&raw[..], 3).unwrap()
    }

    fn set_link(header: &mut tar::Header, target: &str) {
        let field = &mut header.as_old_mut().linkname;
        field.fill(0);
        field[..target.len()].copy_from_slice(target.as_bytes());
    }

    /// A small valid desk environment.
    pub fn good_bundle() -> Vec<u8> {
        build(&[
            Item::Dir("bin"),
            Item::File("bin/desk_tool.py", b"print('desk')\n", 0o644),
            Item::File("bin/python3", b"#!/bin/sh\n", 0o755),
            Item::Link("bin/python", "python3"),
            Item::Dir("python"),
            Item::Link("python/current", "../bin"),
            Item::Dir("extra"),
            Item::File(".conversion.lock", b"", 0o644),
        ])
    }

    pub fn write(path: &Path, bytes: &[u8]) {
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(bytes).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn unpack_bytes(bytes: &[u8]) -> (tempfile::TempDir, Result<(), String>) {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a.tar.zst"), bytes);
        let result = unpack(&dir.path().join("a.tar.zst"), &dir.path().join("out"), Limits::default());
        (dir, result)
    }

    #[test]
    fn a_good_bundle_unpacks_with_modes_and_links() {
        let (dir, result) = unpack_bytes(&good_bundle());
        result.unwrap();
        let out = dir.path().join("out");
        assert_eq!(fs::read(out.join("bin/desk_tool.py")).unwrap(), b"print('desk')\n");
        assert_eq!(fs::read_link(out.join("bin/python")).unwrap(), Path::new("python3"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |name: &str| fs::metadata(out.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode("bin/python3") & 0o100, 0o100);
            assert_eq!(mode("bin/desk_tool.py") & 0o100, 0);
        }
        finish_staging(&out).unwrap();
    }

    #[test]
    fn hostile_paths_are_refused_and_write_nothing_outside() {
        for name in ["../escape", "bin/../../escape", "/abs/escape", "bin\\evil"] {
            let (dir, result) = unpack_bytes(&build(&[Item::File(name, b"x", 0o644)]));
            assert!(result.is_err(), "{name} must be refused");
            assert!(!dir.path().join("escape").exists());
            assert!(!Path::new("/abs/escape").exists());
        }
    }

    #[test]
    fn links_out_of_the_bundle_and_writes_through_links_are_refused() {
        for target in ["/etc", "../x", "../../x", "a/../../x", ".."] {
            let (_dir, result) = unpack_bytes(&build(&[Item::Link("link", target)]));
            assert!(result.is_err(), "link to {target} must be refused");
        }
        let (_dir, result) = unpack_bytes(&build(&[Item::Dir("d"), Item::Link("d/up", "../d"), Item::File("d/up/f", b"x", 0o644)]));
        assert!(result.unwrap_err().contains("not a plain directory"));
        let (_dir, result) = unpack_bytes(&build(&[Item::Link("l", "."), Item::File("l/f", b"x", 0o644)]));
        assert!(result.is_err());
        let (_dir, result) = unpack_bytes(&build(&[Item::Link("l", "."), Item::Link("m", "l/..")]));
        assert!(result.is_err());
        // A relative link that stays inside is fine.
        let (_dir, result) = unpack_bytes(&build(&[Item::Dir("a"), Item::Dir("b"), Item::Link("a/x", "../b")]));
        result.unwrap();
    }

    #[test]
    fn hard_links_and_special_files_are_refused() {
        let (_dir, result) = unpack_bytes(&build(&[Item::File("f", b"x", 0o644), Item::Hard("h", "f")]));
        assert!(result.unwrap_err().contains("hard link"));
        let (_dir, result) = unpack_bytes(&build(&[Item::Fifo("p")]));
        assert!(result.is_err());
    }

    #[test]
    fn duplicate_files_and_oversized_bundles_are_refused() {
        let (_dir, result) = unpack_bytes(&build(&[Item::File("f", b"x", 0o644), Item::File("f", b"y", 0o644)]));
        assert!(result.is_err());
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a.tar.zst"), &good_bundle());
        let tiny = Limits { entries: 2, bytes: 1 << 30 };
        assert!(unpack(&dir.path().join("a.tar.zst"), &dir.path().join("o1"), tiny).is_err());
        let small = Limits { entries: 100, bytes: 4 };
        assert!(unpack(&dir.path().join("a.tar.zst"), &dir.path().join("o2"), small).is_err());
    }

    #[test]
    fn a_non_archive_is_refused() {
        let (_dir, result) = unpack_bytes(b"this is not zstd");
        assert!(result.is_err());
    }

    #[test]
    fn a_tree_without_bin_is_not_a_desk_environment() {
        let (dir, result) = unpack_bytes(&build(&[Item::File("readme", b"x", 0o644)]));
        result.unwrap();
        assert!(finish_staging(&dir.path().join("out")).is_err());
    }

    #[test]
    fn the_swap_keeps_extra_office_and_the_memory_cap() {
        let dir = tempfile::tempdir().unwrap();
        let (target, staging, old) = (dir.path().join("desk"), dir.path().join("desk.staging"), dir.path().join("desk.old"));
        fs::create_dir_all(target.join("bin")).unwrap();
        fs::create_dir_all(target.join("extra/pkg")).unwrap();
        fs::create_dir_all(target.join("office")).unwrap();
        fs::write(target.join("office/soffice"), b"o").unwrap();
        fs::write(target.join("memory-cap"), b"2G").unwrap();
        fs::write(target.join("bin/old-only"), b"o").unwrap();
        fs::create_dir_all(staging.join("bin")).unwrap();
        fs::create_dir_all(staging.join("extra")).unwrap();
        fs::write(staging.join("bin/new"), b"n").unwrap();
        swap_in(&staging, &target, &old).unwrap();
        assert!(target.join("bin/new").is_file());
        assert!(!target.join("bin/old-only").exists());
        assert!(target.join("extra/pkg").is_dir());
        assert!(target.join("office/soffice").is_file());
        assert_eq!(fs::read(target.join("memory-cap")).unwrap(), b"2G");
        assert!(!old.exists());
    }
}
