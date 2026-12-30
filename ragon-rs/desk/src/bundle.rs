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
/// the office install, the memory cap and the undo snapshots (`undo/`).
pub const PRESERVED: [&str; 4] = ["extra", "office", "memory-cap", "undo"];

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
    // Checked on the raw text, before `components()` splits on the platform's separators (on
    // Windows `bin\evil` would otherwise pass as two plain names).
    let raw = path.to_string_lossy();
    if raw.contains(['\\', '\0', ':']) {
        return Err(format!("unsafe name in the bundle: {}", path.display()));
    }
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
    let raw = target.to_string_lossy();
    if raw.is_empty() || raw.contains(['\\', '\0', ':']) {
        return Err(format!(
            "the link {} has an unsafe target ({})",
            entry.display(),
            target.display()
        ));
    }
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

/// Creates `path` (and missing parents) with mode `0700` on Unix, so a staging folder that is
/// renamed to `~/.ragon/desk` keeps the private mode the undo store sets.
pub(crate) fn create_private_dir_all(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// A reader that fails once more than `remaining` bytes have been read through it.
struct CappedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Read for CappedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Read at most one byte past the cap so an overrun is seen, never silently cut.
        let room = usize::try_from(self.remaining.saturating_add(1)).unwrap_or(usize::MAX).min(buf.len());
        let count = self.inner.read(&mut buf[..room])?;
        if count as u64 > self.remaining {
            return Err(io::Error::other("the bundle unpacks to more than the allowed size"));
        }
        self.remaining -= count as u64;
        Ok(count)
    }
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
    // Everything the decoder yields counts, headers and long-name records included, so a hostile
    // metadata record cannot make the tar reader allocate without bound before an entry shows up.
    let cap = limits.bytes.saturating_add(limits.entries.saturating_mul(2048)).saturating_add(1 << 20);
    let mut tarball = tar::Archive::new(CappedReader { inner: decoder, remaining: cap });
    tarball.set_preserve_permissions(false);
    create_private_dir_all(staging).map_err(|error| format!("{}: {error}", staging.display()))?;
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
    match fs::symlink_metadata(staging.join("bin")) {
        Ok(meta) if meta.is_dir() => {}
        _ => return Err("the bundle is not a desk environment (it has no bin/ directory)".to_string()),
    }
    // A slot that survives updates must not be a link: `extra/` is created through it and the
    // swap would carry it over.
    for name in PRESERVED {
        match fs::symlink_metadata(staging.join(name)) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("the bundle's {name} is a link; refusing it"));
            }
            Ok(meta) if name == "extra" && !meta.is_dir() => {
                return Err("the bundle's extra is not a directory".to_string());
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{name}: {error}")),
        }
    }
    make_parents(staging, Path::new("extra"), true)?;
    let lock = staging.join(".conversion.lock");
    match fs::symlink_metadata(&lock) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return Err("the bundle's .conversion.lock is not a plain file".to_string()),
        Err(_) => fs::write(&lock, b"").map_err(|error| error.to_string())?,
    }
    Ok(())
}

/// Recovers what an interrupted swap left behind, before the backup path is reused.
fn recover_swap(target: &Path, old: &Path) -> io::Result<()> {
    match fs::symlink_metadata(old) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(io::Error::other("the Desk backup is not a directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(io::Error::other("the Desk installation is not a directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return fs::rename(old, target),
        Err(error) => return Err(error),
    }

    for name in PRESERVED {
        let saved = old.join(name);
        match fs::symlink_metadata(&saved) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        let destination = target.join(name);
        match fs::symlink_metadata(&destination) {
            // Every staged bundle gets an extra/ directory even if it has no packages.
            Ok(meta) if name == "extra" && meta.is_dir() => fs::remove_dir(&destination)?,
            Ok(_) => return Err(io::Error::other(format!("{name} exists in both Desk installations"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(saved, destination)?;
    }
    remove_any(old)
}

/// Swaps `staging` in as `target`, keeping [`PRESERVED`] from the old one. The old tree goes to
/// `old` first and is deleted at the end, so a failure puts it back.
pub fn swap_in(staging: &Path, target: &Path, old: &Path) -> Result<(), String> {
    recover_swap(target, old)
        .map_err(|error| format!("could not recover the previous Desk setup at {}: {error}", old.display()))?;
    let had_old = fs::symlink_metadata(target).is_ok();
    if had_old {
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
            Item::Dir("python"),
            Item::Dir("extra"),
            Item::File(".conversion.lock", b"", 0o644),
        ])
    }

    /// [`good_bundle`] plus symbolic links (Unix only: Windows needs a privilege to create them).
    #[cfg(unix)]
    pub fn good_bundle_with_links() -> Vec<u8> {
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
    fn a_good_bundle_unpacks_with_modes() {
        let (dir, result) = unpack_bytes(&good_bundle());
        result.unwrap();
        let out = dir.path().join("out");
        assert_eq!(fs::read(out.join("bin/desk_tool.py")).unwrap(), b"print('desk')\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |name: &str| fs::metadata(out.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode("bin/python3") & 0o100, 0o100);
            assert_eq!(mode("bin/desk_tool.py") & 0o100, 0);
        }
        finish_staging(&out).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_bundle_with_links_unpacks_them() {
        let (dir, result) = unpack_bytes(&good_bundle_with_links());
        result.unwrap();
        let out = dir.path().join("out");
        assert_eq!(fs::read_link(out.join("bin/python")).unwrap(), Path::new("python3"));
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
        #[cfg(unix)]
        {
            let (_dir, result) = unpack_bytes(&build(&[Item::Dir("d"), Item::Link("d/up", "../d"), Item::File("d/up/f", b"x", 0o644)]));
            assert!(result.unwrap_err().contains("not a plain directory"));
            let (_dir, result) = unpack_bytes(&build(&[Item::Link("l", "."), Item::File("l/f", b"x", 0o644)]));
            assert!(result.is_err());
        }
        let (_dir, result) = unpack_bytes(&build(&[Item::Link("l", "."), Item::Link("m", "l/..")]));
        assert!(result.is_err());
        // A relative link that stays inside is fine.
        #[cfg(unix)]
        {
            let (_dir, result) = unpack_bytes(&build(&[Item::Dir("a"), Item::Dir("b"), Item::Link("a/x", "../b")]));
            result.unwrap();
        }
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
    fn raw_backslashes_colons_and_nul_are_refused_before_components_split_them() {
        for name in ["bin\\evil", "C:evil", "bin/a:b", "a\\..\\b"] {
            assert!(safe_relative(Path::new(name)).is_err(), "{name}");
        }
        assert!(safe_relative(Path::new("bin/ok.py")).is_ok());
        for target in ["", "a\\b", "C:x", "a:b"] {
            assert!(check_link_target(Path::new("l"), Path::new(target)).is_err(), "{target:?}");
        }
    }

    #[test]
    fn a_stream_that_grows_past_the_cap_fails_instead_of_truncating() {
        let big = vec![7u8; 64 * 1024];
        let archive = build(&[Item::File("f", &big, 0o644)]);
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("a.tar.zst"), &archive);
        // A tiny cap on the whole decoded stream (headers included) is an error, not a short file.
        let limits = Limits { entries: 0, bytes: 1024 };
        let error = unpack(&dir.path().join("a.tar.zst"), &dir.path().join("o"), limits).unwrap_err();
        assert!(error.contains("too many entries") || error.contains("allowed size") || error.contains("damaged"), "{error}");
        let mut capped = CappedReader { inner: &big[..], remaining: 100 };
        let mut sink = Vec::new();
        assert!(io::copy(&mut capped, &mut sink).is_err());
        let mut within = CappedReader { inner: &big[..], remaining: big.len() as u64 };
        assert_eq!(io::copy(&mut within, &mut sink).unwrap(), big.len() as u64);
    }

    #[cfg(unix)]
    #[test]
    fn staging_is_private_and_a_linked_preserved_slot_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, result) = unpack_bytes(&good_bundle());
        result.unwrap();
        let out = dir.path().join("out");
        assert_eq!(fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o700);
        for slot in PRESERVED {
            let (dir, result) = unpack_bytes(&build(&[Item::Dir("bin"), Item::Link(slot, "bin")]));
            result.unwrap();
            let error = finish_staging(&dir.path().join("out")).unwrap_err();
            assert!(error.contains("is a link"), "{slot}: {error}");
        }
        let (dir, result) = unpack_bytes(&build(&[Item::Link("bin", "."), Item::Dir("x")]));
        result.unwrap();
        assert!(finish_staging(&dir.path().join("out")).is_err());
    }

    #[test]
    fn swap_preserves_undo_when_an_interrupted_install_is_retried() {
        for target_installed in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("desk");
            let staging = dir.path().join("desk.staging");
            let old = dir.path().join("desk.old");

            fs::create_dir_all(old.join("undo/folder1")).unwrap();
            fs::write(old.join("undo/folder1/snapshot"), b"previous snapshot").unwrap();
            fs::create_dir_all(old.join("extra")).unwrap();
            fs::write(old.join("extra/package"), b"user package").unwrap();
            if target_installed {
                fs::create_dir_all(target.join("bin")).unwrap();
                finish_staging(&target).unwrap();
            }
            fs::create_dir_all(staging.join("bin")).unwrap();
            finish_staging(&staging).unwrap();
            fs::write(staging.join("bin/new"), b"new tools").unwrap();

            swap_in(&staging, &target, &old).unwrap();

            assert_eq!(fs::read(target.join("undo/folder1/snapshot")).ok().as_deref(),
                Some(b"previous snapshot".as_slice()), "retry lost the previous Undo snapshot");
            assert_eq!(fs::read(target.join("extra/package")).unwrap(), b"user package");
            assert_eq!(fs::read(target.join("bin/new")).unwrap(), b"new tools");
            assert!(!old.exists());
        }
    }

    #[test]
    fn the_swap_keeps_undo_snapshots_and_the_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let (target, staging, old) = (dir.path().join("desk"), dir.path().join("desk.staging"), dir.path().join("desk.old"));
        fs::create_dir_all(target.join("bin")).unwrap();
        fs::create_dir_all(target.join("undo/folder1/snap")).unwrap();
        fs::write(target.join("undo/folder1/snap/file"), b"keep me").unwrap();
        create_private_dir_all(&staging).unwrap();
        fs::create_dir_all(staging.join("bin")).unwrap();
        swap_in(&staging, &target, &old).unwrap();
        assert_eq!(fs::read(target.join("undo/folder1/snap/file")).unwrap(), b"keep me");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o700);
        }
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
