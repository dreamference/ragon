//! A write grant of the Linux sandbox that names one file (tracker #2588). Codex protects `.git`,
//! `.agents` and `.codex` below every writable root; below a file no mount can be made, and the helper
//! died before the command started. Compiled into Codex's `linux-sandbox` as `bwrap::granted_file` by
//! patch 0078.

use std::collections::BTreeMap;
use std::fs::File;
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;

use super::CodexErr;
use super::Result;
use super::WritableRoot;
use super::path_to_string;

/// Opens every root that is a plain file, once: what is checked here is what `bind` mounts. Such a
/// root has nothing below it to protect. Any other root, and one that cannot be told, keeps its
/// protections, with which bubblewrap refuses what is not a folder.
pub(super) fn open_all(roots: &mut [WritableRoot]) -> BTreeMap<PathBuf, File> {
    let mut files = BTreeMap::new();
    for writable_root in roots {
        let root = writable_root.root.as_path();
        // O_PATH: a grant to write needs no right to read.
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(root);
        let Ok(file) = opened else { continue };
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            continue;
        }
        files.insert(root.to_path_buf(), file);
        writable_root.read_only_subpaths.clear();
        writable_root.protected_metadata_names.clear();
    }
    files
}

/// Mounts a writable root: the opened file itself, or a folder by its name.
pub(super) fn bind(args: &mut Vec<String>, file: Option<&File>, mount_root: &Path) -> Result<()> {
    let destination = path_to_string(mount_root);
    let Some(file) = file else {
        args.extend(["--bind".to_string(), destination.clone(), destination]);
        return Ok(());
    };
    let descriptor = file.as_raw_fd();
    if std::fs::read_link(format!("/proc/self/fd/{descriptor}"))? != mount_root {
        return Err(CodexErr::Fatal(format!(
            "the writable file {destination} was replaced while its sandbox was prepared"
        )));
    }
    args.extend(["--bind-fd".to_string(), descriptor.to_string(), destination]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::bind;
    use super::open_all;
    use codex_protocol::protocol::FileSystemSandboxEntry;
    use pretty_assertions::assert_eq;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn write_grant(path: &Path) -> FileSystemSandboxPolicy {
        let root = FileSystemPath::Special {
            value: FileSystemSpecialPath::Root,
        };
        let granted = AbsolutePathBuf::from_absolute_path(path).expect("absolute path");
        FileSystemSandboxPolicy::restricted(vec![
            FileSystemSandboxEntry::new(root, FileSystemAccessMode::Read),
            FileSystemSandboxEntry::new(granted.into(), FileSystemAccessMode::Write),
        ])
    }

    fn roots(path: &Path) -> Vec<WritableRoot> {
        write_grant(path).get_writable_roots_with_cwd(Path::new("/"))
    }

    /// A folder of its own with the granted file in `work`, and its resolved path.
    fn granted_file() -> (TempDir, PathBuf) {
        let temp = TempDir::new().expect("temp dir");
        let work = temp.path().canonicalize().expect("resolved").join("work");
        fs::create_dir(&work).expect("folder");
        fs::write(work.join("note.txt"), "granted").expect("file");
        (temp, work.join("note.txt"))
    }

    #[test]
    fn the_file_that_was_checked_is_the_one_that_is_bound() {
        let (_temp, file) = granted_file();
        let checked = fs::metadata(&file).expect("metadata").ino();
        let built =
            create_filesystem_args(&write_grant(&file), Path::new("/"), BwrapOptions::default())
                .expect("arguments");
        fs::write(file.with_extension("new"), "another").expect("other file");
        fs::rename(file.with_extension("new"), &file).expect("replace");

        let name = path_to_string(&file);
        let at = built.args.iter().position(|arg| arg == &name);
        let at = at.expect("the grant is mounted");
        assert_eq!(built.args[at - 2], "--bind-fd");
        let held = built
            .preserved_files
            .iter()
            .find(|held| held.as_raw_fd().to_string() == built.args[at - 1])
            .expect("the descriptor is kept for bubblewrap");
        assert_eq!(held.metadata().expect("metadata").ino(), checked);
        // Mounted once, never by its name, and with nothing below it.
        let named = built.args.iter().filter(|arg| arg.starts_with(&name));
        assert_eq!(named.count(), 1);
    }

    #[test]
    fn a_file_replaced_while_the_sandbox_is_prepared_is_refused() {
        type Change = fn(&Path);
        let changes: [(&str, Change); 3] = [
            ("another file", |file| {
                fs::write(file.with_extension("new"), "another").expect("other file");
                fs::rename(file.with_extension("new"), file).expect("replace");
            }),
            ("a folder", |file| {
                fs::remove_file(file).expect("remove");
                fs::create_dir(file).expect("folder");
            }),
            ("a link on the way", |file| {
                let work = file.parent().expect("parent");
                fs::rename(work, work.with_extension("aside")).expect("move");
                let elsewhere = work.with_extension("elsewhere");
                fs::create_dir(&elsewhere).expect("folder");
                fs::write(elsewhere.join("note.txt"), "another").expect("other file");
                symlink(&elsewhere, work).expect("link");
            }),
        ];
        for (name, change) in changes {
            let (_temp, file) = granted_file();
            let files = open_all(&mut roots(&file));
            change(&file);
            let target = canonical_target_if_symlinked_path(&file);
            let mut args = Vec::new();
            let bound = bind(
                &mut args,
                files.get(&file),
                target.as_deref().unwrap_or(&file),
            );
            assert!(bound.is_err(), "{name}: {args:?}");
            assert_eq!(args, Vec::<String>::new(), "{name}");
        }
    }

    #[test]
    fn only_a_plain_file_loses_its_protections() {
        let (_temp, file) = granted_file();
        let folder = file.parent().expect("parent").to_path_buf();
        let (pipe, socket) = (folder.join("pipe"), folder.join("socket"));
        let name = std::ffi::CString::new(pipe.as_os_str().as_bytes()).expect("name");
        // SAFETY: a NUL-terminated name.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let _listener = std::os::unix::net::UnixListener::bind(&socket).expect("socket");
        for path in [&folder, &pipe, &socket, &folder.join("missing")] {
            let (before, mut after) = (roots(path), roots(path));
            assert!(!before[0].protected_metadata_names.is_empty(), "{path:?}");
            assert!(open_all(&mut after).is_empty(), "{path:?}");
            assert_eq!(after, before, "{path:?}");
        }
        let mut plain = roots(&file);
        assert_eq!(open_all(&mut plain).len(), 1);
        assert_eq!(plain[0].read_only_subpaths, Vec::new());
        assert_eq!(plain[0].protected_metadata_names, Vec::<String>::new());
    }

    /// A bubblewrap without `--bind-fd` mounts by name; the inner stage then compares the two.
    #[test]
    fn an_older_bubblewrap_gets_the_file_with_a_check() {
        let argv = |parts: &[&str]| parts.iter().map(ToString::to_string).collect::<Vec<_>>();
        let inner = ["--apply-seccomp-then-exec", "--", "true"];
        let mut given = argv(&["bwrap", "--bind-fd", "7", "/work/note.txt", "--", "helper"]);
        given.extend(argv(&inner));
        crate::launcher::translate_legacy_bwrap_fd_mounts(&mut given).expect("translated");
        let mut wanted = argv(&["bwrap", "--bind", "/proc/self/fd/7", "/work/note.txt"]);
        wanted.extend(argv(&["--", "helper"]));
        wanted.extend(argv(&["--verify-fd-mount", "7:/work/note.txt"]));
        wanted.extend(argv(&inner));
        assert_eq!(given, wanted);
    }
}
