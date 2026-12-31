//! Whether two names in a patch mean one file, so that no step of `apply_patch` deletes what another
//! one, or the step itself, has just written (patch 0066, tracker #1999). The filesystem may be a
//! sandbox helper's or another machine's, so everything is asked of it.

use std::future::Future;
use std::io;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Context;
use codex_exec_server::CopyOptions;
use codex_exec_server::CreateDirectoryOptions;
use codex_exec_server::ExecutorFileSystem;
use codex_exec_server::FileSystemSandboxContext;
use codex_exec_server::GetMetadataOptions;
use codex_exec_server::LOCAL_FS;
use codex_exec_server::ReadFileOptions;
use codex_exec_server::RemoveOptions;
use codex_exec_server::WriteFileOptions;
use codex_utils_path_uri::PathConvention;
use codex_utils_path_uri::PathUri;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SameFile {
    No,
    Yes,
    /// The target is the source's own name in other letters, on a disk that ignores case.
    NewCase,
}

/// What one step of a patch does.
#[derive(Clone, Debug)]
pub enum Step {
    Add(PathUri),
    Edit(PathUri),
    Delete(PathUri),
    Move(PathUri, PathUri),
}

/// `PathUri` takes Windows names in other letters for equal, whatever the disk says.
fn written_alike(one: &PathUri, other: &PathUri) -> bool {
    one.to_string() == other.to_string()
}

/// Apply a text patch with the first UTF-8 BOM treated as file metadata.
pub fn preserve_patch_bom<'a, E>(
    original: &str,
    first_pattern: impl FnOnce() -> Option<&'a String>,
    apply: impl Fn(&str) -> Result<String, E>,
) -> Result<String, E> {
    const BOM: char = '\u{feff}';
    let Some(visible) = original.strip_prefix(BOM) else {
        return apply(original);
    };
    let patch = first_pattern().map(String::as_str);
    // Existing patches may spell the first line including its BOM. Keep using
    // the original representation when that line is explicitly requested.
    let explicitly_matches_first = patch
        .filter(|line| line.starts_with(BOM))
        .zip(original.lines().next())
        .is_some_and(|(pattern, line)| pattern.trim_end() == line.trim_end());
    let keep_bom = |mut patched: String, includes_metadata: bool| {
        if !includes_metadata || !patched.starts_with(BOM) {
            patched.insert(0, BOM);
        }
        patched
    };
    if explicitly_matches_first {
        return apply(original).map(|result| keep_bom(result, true));
    }
    match apply(visible) {
        Ok(result) => Ok(keep_bom(result, false)),
        Err(error) if patch.is_some_and(|line| line.starts_with(BOM)) => apply(original)
            .map(|result| keep_bom(result, true))
            .map_err(|_| error),
        Err(error) => Err(error),
    }
}

/// A name as a disk that ignores letter case compares it.
fn fold(name: &str) -> String {
    let upper = name.nfd().collect::<String>().to_uppercase();
    upper.to_lowercase().nfd().collect()
}

/// A name for a short-lived file, of one length however long the names around it are.
fn own_name() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    format!(".ragon-{}-{count}", std::process::id())
}

/// The path with links, and letter case where the disk ignores it, resolved; `None`: no such file.
async fn real_path(
    path: &PathUri,
    fs: &dyn ExecutorFileSystem,
    sandbox: Option<&FileSystemSandboxContext>,
) -> io::Result<Option<PathUri>> {
    match fs.canonicalize(path, sandbox).await {
        Ok(real) => Ok(Some(real)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Codex shows only this text, and tries again without the sandbox when it has these words
/// (`sandboxing/src/denial.rs`): each refusal that the sandbox can cause starts with them.
fn write_failed(path: &PathUri, why: impl std::fmt::Display) -> anyhow::Error {
    let path = path.inferred_native_path_string();
    anyhow::anyhow!("Failed to write file {path}: {why}")
}

/// The same for a write that failed: with its cause, which also says when a file is damaged and where
/// its old text is (`ragon-rs/whole-write`).
pub fn failed_write(path: &PathUri, error: io::Error) -> anyhow::Error {
    let shown = write_failed(path, &error).to_string();
    anyhow::Error::from(error).context(shown)
}

/// Compares the two ends of a move before anything is written; an error refuses the move.
pub async fn compare(
    source: &PathUri,
    target: &PathUri,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
) -> anyhow::Result<SameFile> {
    if written_alike(source, target) {
        return Ok(SameFile::Yes);
    }
    let unknown = |path: &PathUri, error: io::Error| {
        let path = path.inferred_native_path_string();
        write_failed(target, format!("cannot tell which file {path} is: {error}"))
    };
    let real_source = real_path(source, fs, sandbox)
        .await
        .map_err(|error| unknown(source, error))?;
    let real_target = real_path(target, fs, sandbox)
        .await
        .map_err(|error| unknown(target, error))?;
    match (&real_source, &real_target) {
        (Some(one), Some(other)) if written_alike(one, other) => {}
        _ => return Ok(SameFile::No),
    }
    let mut links = false;
    for path in [source, target] {
        links |= fs
            .get_metadata(path, GetMetadataOptions { follow_symlinks }, sandbox)
            .await
            .map_err(|error| unknown(path, error))?
            .is_symlink;
    }
    let names = [source, target].map(|path| path.basename().unwrap_or_default());
    let new_case = !links && names[0] != names[1] && fold(&names[0]) == fold(&names[1]);
    Ok(if new_case {
        SameFile::NewCase
    } else {
        SameFile::Yes
    })
}

/// Before the first write of a patch: refuses it when one of its steps would replace or delete what
/// another one wrote or still needs.
pub async fn ensure_nothing_lost(
    steps: &[Step],
    fs: &dyn ExecutorFileSystem,
    sandbox: Option<&FileSystemSandboxContext>,
) -> anyhow::Result<()> {
    if steps.len() < 2 || steps.iter().all(|step| matches!(step, Step::Edit(_))) {
        return Ok(());
    }
    let disk = Disk { fs, sandbox };
    let mut ends = Vec::new();
    for step in steps {
        let (path, target) = match step {
            Step::Add(path) | Step::Edit(path) | Step::Delete(path) => (path, path),
            Step::Move(path, target) => (path, target),
        };
        let removes = matches!(step, Step::Delete(_)) || !written_alike(path, target);
        let mut ends_at = disk
            .file(target, written_alike(path, target) && removes)
            .await;
        ends_at.deletable_as = match step {
            Step::Add(path) if !ends_at.exists => Some(path.clone()),
            Step::Edit(path) => Some(path.clone()),
            _ => None,
        };
        ends.push((disk.file(path, removes).await, ends_at));
    }
    // The files that hold what an earlier step wrote, and those an earlier step took away.
    let (mut written, mut gone): (Vec<&File>, Vec<&File>) = (Vec::new(), Vec::new());
    // The names an earlier step took away: what is written there later is a file of its own.
    let mut renewed: Vec<&File> = Vec::new();
    for (index, (step, (source, target))) in steps.iter().zip(&ends).enumerate() {
        let moves = matches!(step, Step::Move(..)) && !disk.same(source, target).await?;
        let mut lost = !matches!(step, Step::Edit(_))
            && (moves || !matches!(step, Step::Move(..)))
            && disk.among(target, &written).await?;
        if let Step::Delete(path) = step {
            let others: Vec<&File> = written
                .iter()
                .copied()
                .filter(|file| {
                    !file
                        .deletable_as
                        .as_ref()
                        .is_some_and(|name| written_alike(name, path))
                })
                .collect();
            lost = disk.among(target, &others).await?;
        }
        if moves && target.exists && !disk.among(target, &gone).await? {
            let needed: Vec<&File> = ends[index + 1..].iter().map(|(source, _)| source).collect();
            lost |= disk.among(target, &needed).await?;
        }
        let name = match step {
            Step::Add(path) | Step::Edit(path) | Step::Delete(path) | Step::Move(_, path) => path,
        };
        anyhow::ensure!(
            !lost,
            "Nothing was changed: more than one step of this patch uses the file {}, and content would be lost. \
             Send the steps as separate patches.",
            name.inferred_native_path_string()
        );
        let own_link = moves && disk.linked(source, target).await?;
        let replaces = (moves && !own_link) || matches!(step, Step::Add(_));
        if replaces && target.exists && !disk.among(target, &renewed).await? {
            let later = steps.iter().zip(&ends).skip(index + 1);
            let needed = later
                .filter(|(step, _)| matches!(step, Step::Edit(_) | Step::Move(..)))
                .map(|(_, (source, _))| source);
            for other in written.iter().copied().chain(needed) {
                let lost =
                    !disk.among(other, &renewed).await? && disk.linked(target, other).await?;
                anyhow::ensure!(
                    !lost,
                    "Nothing was changed: {name} and {} are two names of one file (hard links), and content would \
                     be lost. To make {name} a file of its own, delete it in a step before the one that writes it.",
                    other.path.inferred_native_path_string(),
                    name = name.inferred_native_path_string(),
                );
            }
        }
        if (moves && !own_link) || matches!(step, Step::Delete(_)) {
            renewed.push(source);
        }
        if moves || matches!(step, Step::Delete(_)) {
            written = disk.without(written, source).await?;
            gone.push(source);
        }
        if !matches!(step, Step::Delete(_)) {
            gone = disk.without(gone, target).await?;
            written.push(target);
        }
    }
    Ok(())
}

/// A name in a patch, resolved as far as the disk knows it.
struct File {
    path: PathUri,
    exists: bool,
    /// A new or edited file may be deleted later by this same name: the patch says so itself.
    deletable_as: Option<PathUri>,
}

struct Disk<'a> {
    fs: &'a dyn ExecutorFileSystem,
    sandbox: Option<&'a FileSystemSandboxContext>,
}

impl Disk<'_> {
    /// The file `path` means; for a step that `removes` a link, the link. Where the disk cannot say,
    /// the name as written has to do: this check must not stop plain edits.
    async fn file(&self, path: &PathUri, removes: bool) -> File {
        let real = real_path(path, self.fs, self.sandbox).await;
        let exists = !matches!(real, Ok(None));
        if let Ok(Some(real)) = real {
            let options = GetMetadataOptions {
                follow_symlinks: true,
            };
            let link = removes
                && self
                    .fs
                    .get_metadata(path, options, self.sandbox)
                    .await
                    .is_ok_and(|found| found.is_symlink);
            if !link {
                return File {
                    path: real,
                    exists,
                    deletable_as: None,
                };
            }
        }
        // The nearest folder that is there, and the rest of the name as written.
        let mut rest = Vec::new();
        let mut folder = path.clone();
        while let (Some(name), Some(parent)) = (folder.basename(), folder.parent()) {
            rest.push(name);
            if let Ok(Some(real)) = real_path(&parent, self.fs, self.sandbox).await {
                let joined = rest.iter().rev().try_fold(real, |at, name| at.join(name));
                return File {
                    path: joined.unwrap_or_else(|_| path.clone()),
                    exists,
                    deletable_as: None,
                };
            }
            folder = parent;
        }
        File {
            path: path.clone(),
            exists,
            deletable_as: None,
        }
    }

    async fn same(&self, one: &File, other: &File) -> anyhow::Result<bool> {
        let [a, b] = [one, other].map(|file| file.path.inferred_native_path_string());
        if a == b {
            return Ok(true);
        }
        if fold(&a) != fold(&b) {
            return Ok(false);
        }
        // The names differ in letter case, in how an accented letter is spelled, or in both.
        let cased = |name: &str| name.to_uppercase().to_lowercase();
        let case = !a.nfc().eq(b.nfc());
        let spelling = !case || cased(&a) != cased(&b);
        Ok((!case || self.ignores_case(&one.path).await)
            && (!spelling || self.ignores_spelling(one, other).await?))
    }

    /// Whether two names are hard links of one file, or lead to it over two mounts: what is written
    /// under one of them is in the other as well (tracker #6250).
    async fn linked(&self, one: &File, other: &File) -> anyhow::Result<bool> {
        if !one.exists || !other.exists || self.same(one, other).await? {
            return Ok(false);
        }
        let options = GetMetadataOptions {
            follow_symlinks: true,
        };
        let (Ok(found), Ok(found_other)) = (
            self.fs.get_metadata(&one.path, options, self.sandbox).await,
            self.fs
                .get_metadata(&other.path, options, self.sandbox)
                .await,
        ) else {
            return Ok(false);
        };
        if !found.is_file || found != found_other {
            return Ok(false);
        }
        // Only this machine tells the device and the inode (on Windows the file index), so they count
        // when the files are here.
        let here = [
            LOCAL_FS.get_metadata(&one.path, options, None).await,
            LOCAL_FS.get_metadata(&other.path, options, None).await,
        ];
        if here
            .iter()
            .all(|here| here.as_ref().is_ok_and(|here| *here == found))
            && let (Ok(one), Ok(other)) = (one.path.to_abs_path(), other.path.to_abs_path())
            && let Ok(linked) = same_file::is_same_file(one.as_path(), other.as_path())
        {
            return Ok(linked);
        }
        // Elsewhere two files of one age, to the millisecond, and one content are taken for one.
        let read = ReadFileOptions {
            follow_symlinks: true,
        };
        let content = self.fs.read_file(&one.path, read, self.sandbox).await;
        let other = self.fs.read_file(&other.path, read, self.sandbox).await;
        Ok(matches!((content, other), (Ok(content), Ok(other)) if content == other))
    }

    async fn among(&self, file: &File, files: &[&File]) -> anyhow::Result<bool> {
        for other in files {
            if self.same(file, other).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn without<'f>(
        &self,
        files: Vec<&'f File>,
        gone: &File,
    ) -> anyhow::Result<Vec<&'f File>> {
        let mut left = Vec::new();
        for file in files {
            if !self.same(file, gone).await? {
                left.push(file);
            }
        }
        Ok(left)
    }

    /// Whether the disk takes two spellings of an accented letter for one name. About names that
    /// are not there yet it can only be asked with a file, which is gone again before the first step.
    async fn ignores_spelling(&self, one: &File, other: &File) -> anyhow::Result<bool> {
        if one.exists || other.exists {
            let one = real_path(&one.path, self.fs, self.sandbox).await;
            let other = real_path(&other.path, self.fs, self.sandbox).await;
            return Ok(
                matches!((one, other), (Ok(Some(one)), Ok(Some(other))) if written_alike(&one, &other)),
            );
        }
        let mut folder = one.path.parent().context("a file has a folder")?;
        while let (Ok(None), Some(parent)) = (
            real_path(&folder, self.fs, self.sandbox).await,
            folder.parent(),
        ) {
            folder = parent;
        }
        let name = own_name();
        let probe = folder.join(&format!("{name}\u{e9}"))?;
        let respelled = folder.join(&format!("{name}e\u{301}"))?;
        let write = WriteFileOptions {
            follow_symlinks: false,
        };
        let written = self
            .fs
            .write_file(&probe, Vec::new(), write, self.sandbox)
            .await;
        let found = real_path(&respelled, self.fs, self.sandbox).await;
        let remove = RemoveOptions {
            recursive: false,
            force: true,
            follow_symlinks: false,
        };
        let removed = self.fs.remove(&probe, remove, self.sandbox).await;
        written
            .and(removed)
            .and(found)
            .map(|found| found.is_some())
            .map_err(|error| {
                let why = format!("cannot tell whether it and another new file are one: {error}");
                write_failed(&one.path, why)
            })
    }

    /// Whether the disk takes the nearest name that is there for the same in other letters.
    async fn ignores_case(&self, path: &PathUri) -> bool {
        let mut at = path.clone();
        while let (Some(name), Some(parent)) = (at.basename(), at.parent()) {
            let lower = name.to_lowercase();
            let other = if lower == name {
                name.to_uppercase()
            } else {
                lower
            };
            if other != name
                && let Ok(Some(real)) = real_path(&at, self.fs, self.sandbox).await
                && let Ok(other) = parent.join(&other)
            {
                return real_path(&other, self.fs, self.sandbox)
                    .await
                    .is_ok_and(|found| found.is_some_and(|found| written_alike(&found, &real)));
            }
            at = parent;
        }
        false
    }
}

/// After the target of a move is written: whether the source, under another name that the real path
/// does not show (a hard link, a second mount), is that same file.
pub async fn wrote_into_source(
    source: &PathUri,
    old: &str,
    new: &str,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
) -> anyhow::Result<bool> {
    let kept = || format!("Kept the original {}", source.inferred_native_path_string());
    let now = fs
        .read_file_text(source, ReadFileOptions { follow_symlinks }, sandbox)
        .await
        .with_context(kept)?;
    if now == old {
        return Ok(false);
    }
    anyhow::ensure!(now == new, "{}: it was changed meanwhile", kept());
    Ok(true)
}

/// After the source of a move is removed: when the target went with it (two mounts of one file, which
/// an unchanged content did not show), it is written again.
pub async fn ensure_kept(
    target: &PathUri,
    content: &str,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
) -> anyhow::Result<()> {
    if let Ok(None) = real_path(target, fs, sandbox).await {
        let write = WriteFileOptions { follow_symlinks };
        fs.write_file(target, content.as_bytes().to_vec(), write, sandbox)
            .await
            .with_context(|| {
                format!(
                    "Failed to write file {}",
                    target.inferred_native_path_string()
                )
            })?;
    }
    Ok(())
}

/// Before a file is deleted: refuses when its content could not be recorded, as no diff could bring
/// it back. Deleting a link takes no content away.
pub async fn ensure_recorded(
    path: &PathUri,
    recorded: bool,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
) -> anyhow::Result<()> {
    let options = GetMetadataOptions { follow_symlinks };
    let lost = !recorded
        && fs
            .get_metadata(path, options, sandbox)
            .await
            .is_ok_and(|found| found.is_file && !found.is_symlink);
    anyhow::ensure!(
        !lost,
        "{} cannot be read as text, so it was not deleted",
        path.inferred_native_path_string()
    );
    Ok(())
}

/// Writes `new` over the file `target` with the content `old`, which survives a failed write.
pub async fn replace(
    target: &PathUri,
    old: &str,
    new: &str,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
    exact: &mut bool,
) -> anyhow::Result<()> {
    let real = real_path(target, fs, sandbox)
        .await
        .map_err(|error| write_failed(target, error))?
        .ok_or_else(|| write_failed(target, "it is gone"))?;
    let kept = Kept::new(&real, old, fs, follow_symlinks, sandbox).await?;
    let write = WriteFileOptions { follow_symlinks };
    let written = fs
        .write_file(target, new.as_bytes().to_vec(), write, sandbox)
        .await;
    kept.settle(written, target, exact).await
}

/// Writes the new file of a move with the permissions of its source (tracker #6367). The file is put
/// together in a copy of the source beside `target` and goes there in one copy, so `target` never
/// holds the old text. `false`: nothing was done there, and the caller writes an ordinary new file.
/// An error: part of a file may be left at `target`.
///
/// Where links are refused nothing is done: a copy cannot refuse them.
pub async fn write_with_mode(
    source: &PathUri,
    target: &PathUri,
    old: &str,
    new: &str,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
) -> anyhow::Result<bool> {
    if !follow_symlinks || target.infer_path_convention() != Some(PathConvention::Posix) {
        return Ok(false);
    }
    let options = GetMetadataOptions { follow_symlinks };
    let regular = fs
        .get_metadata(source, options, sandbox)
        .await
        .is_ok_and(|found| found.is_file && !found.is_symlink);
    let Some(folder) = target.parent().filter(|_| regular) else {
        return Ok(false);
    };
    let create = CreateDirectoryOptions {
        recursive: true,
        follow_symlinks,
    };
    if fs.create_directory(&folder, create, sandbox).await.is_err() {
        return Ok(false);
    }
    let discard = RemoveOptions {
        recursive: false,
        force: true,
        follow_symlinks,
    };
    // A copy takes no other text than the source's: a changed one is written into a private copy.
    // A read-only source takes none at all, and the new file is then an ordinary one.
    let mut draft = None;
    if new != old {
        let path = folder.join(&own_name())?;
        if !matches!(real_path(&path, fs, sandbox).await, Ok(None)) {
            return Ok(false);
        }
        let write = WriteFileOptions { follow_symlinks };
        let made = async {
            fs.copy(source, &path, COPY, sandbox).await?;
            fs.write_file(&path, new.as_bytes().to_vec(), write, sandbox)
                .await
        }
        .await;
        if made.is_err() {
            let _ = in_time(fs.remove(&path, discard, sandbox)).await;
            return Ok(false);
        }
        draft = Some(path);
    }
    let published = fs
        .copy(draft.as_ref().unwrap_or(source), target, COPY, sandbox)
        .await;
    if let Some(path) = &draft {
        let _ = in_time(fs.remove(path, discard, sandbox)).await;
    }
    if published.is_ok() {
        return Ok(true);
    }
    // Part of the copy goes again. A link is left: the ordinary write goes through it.
    match in_time(fs.get_metadata(target, options, sandbox)).await {
        Ok(found) if found.is_file && !found.is_symlink => {
            in_time(fs.remove(target, discard, sandbox))
                .await
                .map_err(|error| failed_write(target, error))?;
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(failed_write(target, error)),
    }
    Ok(false)
}

/// The filesystem has no rename: the file goes over a copy, which also carries its mode.
pub async fn rename_case(
    source: &PathUri,
    target: &PathUri,
    old: &str,
    new: &str,
    fs: &dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&FileSystemSandboxContext>,
    exact: &mut bool,
) -> anyhow::Result<()> {
    let kept = Kept::new(source, old, fs, follow_symlinks, sandbox).await?;
    if let Err(error) = kept.remove(source).await {
        return kept.settle(Err(error), target, exact).await;
    }
    let renamed = async {
        fs.copy(&kept.copy, target, COPY, sandbox).await?;
        if new != old {
            let write = WriteFileOptions { follow_symlinks };
            fs.write_file(target, new.as_bytes().to_vec(), write, sandbox)
                .await?;
        }
        Ok(())
    }
    .await;
    if renamed.is_err() {
        // The old name comes back only when the new one is gone. The copy holds the content.
        let _ = in_time(kept.remove(target)).await;
    }
    kept.settle(renamed, target, exact).await
}

const COPY: CopyOptions = CopyOptions { recursive: false };

/// For each call after a failure: a lost remote connection must not hold up the answer (#2436).
const AFTER_FAILURE: Duration = Duration::from_secs(5);

async fn in_time<T>(call: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    tokio::time::timeout(AFTER_FAILURE, call)
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

/// A file about to be changed, and the copy beside it that holds its content until that is done.
struct Kept<'a> {
    file: &'a PathUri,
    copy: PathUri,
    content: &'a str,
    fs: &'a dyn ExecutorFileSystem,
    follow_symlinks: bool,
    sandbox: Option<&'a FileSystemSandboxContext>,
}

impl<'a> Kept<'a> {
    async fn new(
        file: &'a PathUri,
        content: &'a str,
        fs: &'a dyn ExecutorFileSystem,
        follow_symlinks: bool,
        sandbox: Option<&'a FileSystemSandboxContext>,
    ) -> anyhow::Result<Self> {
        let folder = file.parent().context("a file has a folder")?;
        let copy = folder.join(&own_name())?;
        let failed = |error: &dyn std::fmt::Display| {
            write_failed(
                file,
                format!("cannot keep a copy while it is changed: {error}"),
            )
        };
        match real_path(&copy, fs, sandbox).await {
            Ok(None) => {}
            Ok(Some(_)) => return Err(failed(&"the copy exists already")),
            Err(error) => return Err(failed(&error)),
        }
        let copied = fs.copy(file, &copy, COPY, sandbox).await;
        let kept = Self {
            file,
            copy,
            content,
            fs,
            follow_symlinks,
            sandbox,
        };
        if let Err(error) = copied {
            let _ = in_time(kept.remove(&kept.copy)).await;
            return Err(failed(&error));
        }
        Ok(kept)
    }

    async fn remove(&self, path: &PathUri) -> io::Result<()> {
        let options = RemoveOptions {
            recursive: false,
            force: false,
            follow_symlinks: self.follow_symlinks,
        };
        self.fs.remove(path, options, self.sandbox).await
    }

    /// `None`: no answer in time, so nobody can say what the file holds.
    async fn is_whole(&self) -> Option<bool> {
        let options = ReadFileOptions {
            follow_symlinks: self.follow_symlinks,
        };
        let now = self.fs.read_file_text(self.file, options, self.sandbox);
        let now = tokio::time::timeout(AFTER_FAILURE, now).await.ok()?;
        Some(now.is_ok_and(|now| now == self.content))
    }

    /// The end of the change: the copy goes, after a failure once the file is as it was.
    async fn settle(
        self,
        done: io::Result<()>,
        path: &PathUri,
        exact: &mut bool,
    ) -> anyhow::Result<()> {
        let copy = self.copy.inferred_native_path_string();
        if let Err(error) = done {
            let mut whole = self.is_whole().await;
            if whole == Some(false) {
                let back = self.fs.copy(&self.copy, self.file, COPY, self.sandbox);
                let _ = in_time(back).await;
                whole = self.is_whole().await;
            }
            if whole != Some(true) {
                *exact = false;
                return Err(write_failed(
                    path,
                    format!("{error}; the content it had is in {copy}"),
                ));
            }
            let left = match in_time(self.remove(&self.copy)).await {
                Ok(()) => String::new(),
                Err(_) => format!("; a copy of it is left in {copy}"),
            };
            let file = self.file.inferred_native_path_string();
            return Err(write_failed(
                path,
                format!("{error}; {file} is as it was{left}"),
            ));
        }
        let removed = self.remove(&self.copy).await;
        *exact &= removed.is_ok();
        removed.with_context(|| format!("Failed to remove the copy {copy}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_exec_server::CreateDirectoryOptions;
    use codex_exec_server::ExecutorFileSystemFuture;
    use codex_exec_server::FileMetadata;
    use codex_exec_server::FileSystemReadStream;
    use codex_exec_server::ReadDirectoryEntry;
    use codex_exec_server::WalkOptions;
    use codex_exec_server::WalkOutcome;

    #[tokio::test]
    async fn two_names_are_one_file_only_when_the_disk_says_so() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["note.txt", "other.txt"] {
            std::fs::write(dir.path().join(name), "same").unwrap();
        }
        let folder = PathUri::from_host_native_path(dir.path()).unwrap();
        let ignores_case = dir.path().join("NOTE.txt").exists();
        let respelled = if ignores_case {
            SameFile::NewCase
        } else {
            SameFile::No
        };
        for (target, expected) in [
            ("note.txt", SameFile::Yes),
            ("./a/../note.txt", SameFile::Yes),
            ("other.txt", SameFile::No),
            ("missing.txt", SameFile::No),
            ("missing/note.txt", SameFile::No),
            ("NOTE.txt", respelled),
        ] {
            let (source, target) = (
                folder.join("note.txt").unwrap(),
                folder.join(target).unwrap(),
            );
            let found = compare(&source, &target, LOCAL_FS.as_ref(), true, None)
                .await
                .unwrap();
            assert_eq!(found, expected, "{target}");
        }
    }

    /// `missing` names a file in two spellings that no disk has yet.
    #[tokio::test]
    async fn a_patch_is_refused_when_one_step_takes_the_file_of_another() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        let ignores_case = dir.path().join("A").exists();
        let folder = PathUri::from_host_native_path(dir.path()).unwrap();
        let at = |name: &str| folder.join(name).unwrap();
        let go = |from: &str, to: &str| Step::Move(at(from), at(to));
        for (steps, refused) in [
            (vec![go("a", "b"), go("b", "a")], true),
            (vec![go("a", "b"), go("b", "c")], true),
            (vec![go("b", "c"), go("a", "b")], false),
            (vec![go("a", "c"), go("b", "c")], true),
            (
                vec![go("a", "new/missing"), go("b", "new/Missing")],
                ignores_case,
            ),
            (vec![go("a", "c"), go("c", "b")], false),
            (vec![go("a", "./a"), Step::Edit(at("b"))], false),
            (vec![Step::Edit(at("b")), go("a", "b")], true),
            (vec![Step::Delete(at("b")), go("a", "b")], false),
            (vec![Step::Delete(at("b")), Step::Add(at("b"))], false),
            (vec![Step::Add(at("b")), Step::Delete(at("b"))], true),
            (vec![Step::Add(at("c")), Step::Delete(at("c"))], false),
            (vec![Step::Edit(at("b")), Step::Delete(at("b"))], false),
            (
                vec![go("a", "c"), Step::Edit(at("c")), Step::Delete(at("c"))],
                true,
            ),
            (
                vec![Step::Add(at("B")), Step::Delete(at("b"))],
                ignores_case,
            ),
            (vec![Step::Add(at("c")), go("a", "c")], true),
            (vec![Step::Add(at("c")), go("c", "d")], false),
            (vec![Step::Edit(at("a")), Step::Delete(at("b"))], false),
        ] {
            let result = ensure_nothing_lost(&steps, LOCAL_FS.as_ref(), None).await;
            assert_eq!(result.is_err(), refused, "{steps:?}: {result:?}");
        }
    }

    /// `left.txt` and `right.txt` are hard links of `note`: what is written to one of the names is in all three.
    #[tokio::test]
    async fn two_moves_to_hard_linked_targets_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b", "note"] {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        for link in ["left.txt", "right.txt"] {
            std::fs::hard_link(dir.path().join("note"), dir.path().join(link)).unwrap();
        }
        let folder = PathUri::from_host_native_path(dir.path()).unwrap();
        let at = |name: &str| folder.join(name).unwrap();
        let go = |from: &str, to: &str| Step::Move(at(from), at(to));
        let elsewhere = LostAfterRefusal {
            elsewhere: true,
            ..Default::default()
        };
        for (steps, refused) in [
            (vec![go("a", "left.txt"), go("b", "right.txt")], true),
            (vec![Step::Add(at("left.txt")), go("b", "right.txt")], true),
            (
                vec![Step::Edit(at("left.txt")), Step::Add(at("right.txt"))],
                true,
            ),
            (vec![go("a", "left.txt"), Step::Edit(at("right.txt"))], true),
            (vec![go("a", "left.txt"), go("right.txt", "c")], true),
            // A name that is deleted first is a file of its own when it is written again.
            (
                vec![
                    go("a", "left.txt"),
                    Step::Delete(at("right.txt")),
                    go("b", "right.txt"),
                ],
                false,
            ),
            (
                vec![go("a", "left.txt"), Step::Delete(at("right.txt"))],
                false,
            ),
            (
                vec![Step::Edit(at("note")), Step::Delete(at("left.txt"))],
                false,
            ),
            (
                vec![Step::Edit(at("left.txt")), Step::Edit(at("right.txt"))],
                false,
            ),
            (vec![Step::Edit(at("note")), go("note", "left.txt")], false),
            (vec![go("a", "left.txt"), Step::Edit(at("b"))], false),
        ] {
            for fs in [LOCAL_FS.as_ref(), &elsewhere] {
                let result = ensure_nothing_lost(&steps, fs, None).await;
                assert_eq!(result.is_err(), refused, "{steps:?}: {result:?}");
                if let Err(error) = result {
                    let error = error.to_string();
                    assert!(
                        error.contains("left.txt") && error.contains("right.txt"),
                        "{error}"
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn deleting_a_link_is_not_deleting_its_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "text").unwrap();
        std::os::unix::fs::symlink("note.txt", dir.path().join("link.txt")).unwrap();
        let folder = PathUri::from_host_native_path(dir.path()).unwrap();
        let [note, link] = ["note.txt", "link.txt"].map(|name| folder.join(name).unwrap());
        let edit_then = |step| [Step::Edit(note.clone()), step];
        let fs = LOCAL_FS.as_ref();

        assert!(
            ensure_nothing_lost(&edit_then(Step::Delete(link.clone())), fs, None)
                .await
                .is_ok()
        );
        assert!(
            ensure_nothing_lost(&edit_then(Step::Add(link)), fs, None)
                .await
                .is_err()
        );
    }

    /// A remote machine that refuses a write and then loses its connection: no later read answers.
    #[derive(Default)]
    struct LostAfterRefusal {
        lost: std::sync::atomic::AtomicBool,
        /// Its files are not those this machine has under the same names.
        elsewhere: bool,
    }

    impl ExecutorFileSystem for LostAfterRefusal {
        fn canonicalize<'a>(
            &'a self,
            path: &'a PathUri,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, PathUri> {
            LOCAL_FS.canonicalize(path, sandbox)
        }

        fn read_file<'a>(
            &'a self,
            path: &'a PathUri,
            options: ReadFileOptions,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, Vec<u8>> {
            if self.lost.load(Ordering::SeqCst) {
                return Box::pin(std::future::pending());
            }
            LOCAL_FS.read_file(path, options, sandbox)
        }

        fn write_file<'a>(
            &'a self,
            _path: &'a PathUri,
            _contents: Vec<u8>,
            _options: WriteFileOptions,
            _sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, ()> {
            self.lost.store(true, Ordering::SeqCst);
            Box::pin(async { Err(io::ErrorKind::PermissionDenied.into()) })
        }

        fn get_metadata<'a>(
            &'a self,
            path: &'a PathUri,
            options: GetMetadataOptions,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, FileMetadata> {
            Box::pin(async move {
                let mut found = LOCAL_FS.get_metadata(path, options, sandbox).await?;
                found.created_at_ms += i64::from(self.elsewhere);
                Ok(found)
            })
        }

        fn remove<'a>(
            &'a self,
            path: &'a PathUri,
            options: RemoveOptions,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, ()> {
            LOCAL_FS.remove(path, options, sandbox)
        }

        fn create_directory<'a>(
            &'a self,
            path: &'a PathUri,
            options: CreateDirectoryOptions,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, ()> {
            LOCAL_FS.create_directory(path, options, sandbox)
        }

        fn copy<'a>(
            &'a self,
            source: &'a PathUri,
            target: &'a PathUri,
            options: CopyOptions,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, ()> {
            LOCAL_FS.copy(source, target, options, sandbox)
        }

        fn read_file_stream<'a>(
            &'a self,
            path: &'a PathUri,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, FileSystemReadStream> {
            LOCAL_FS.read_file_stream(path, sandbox)
        }

        fn read_directory<'a>(
            &'a self,
            path: &'a PathUri,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, Vec<ReadDirectoryEntry>> {
            LOCAL_FS.read_directory(path, sandbox)
        }

        fn walk<'a>(
            &'a self,
            path: &'a PathUri,
            options: WalkOptions,
            sandbox: Option<&'a FileSystemSandboxContext>,
        ) -> ExecutorFileSystemFuture<'a, WalkOutcome> {
            LOCAL_FS.walk(path, options, sandbox)
        }
    }

    #[tokio::test]
    async fn a_lost_machine_does_not_hold_up_a_refused_move_and_the_copy_stays() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.txt"), "old\n").unwrap();
        let folder = PathUri::from_host_native_path(dir.path()).unwrap();
        let target = folder.join("b.txt").unwrap();
        let fs = LostAfterRefusal::default();
        let mut exact = true;
        let limit = std::time::Duration::from_secs(20);
        let replaced = replace(&target, "old\n", "new\n", &fs, true, None, &mut exact);
        let error = tokio::time::timeout(limit, replaced)
            .await
            .expect("no answer while the machine is gone")
            .unwrap_err()
            .to_string();
        assert!(!exact);
        let copy = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".ragon-")
            })
            .expect("the copy was removed");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), "old\n");
        let name = copy.file_name().unwrap().to_string_lossy();
        assert!(error.contains(name.as_ref()), "{error}");
    }
}
