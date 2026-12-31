//! `ragon skill add`, `remove` and `adopt`: getting a skill into `$CODEX_HOME/skills/<name>` and
//! remembering where it came from (spec §6.2, §8.6).
//!
//! Nothing here downloads: the launcher hands over the bytes of a repository tarball or of a
//! ClawHub zip, or names a local folder. A skill is unpacked into `skills/.staging/` (hidden, so Codex never scans it),
//! checked there, shown to the user, and only then moved into place. Nothing from a bundle is ever
//! run.

use std::collections::BTreeMap;
use std::io::Read;
use std::io::Write;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

use sha2::Digest;
use sha2::Sha256;

use crate::frontmatter;
use crate::frontmatter::Frontmatter;

pub const STAGING_DIR: &str = ".staging";
pub const ORIGIN_FILE: &str = ".ragon-origin.toml";
/// A skill larger than this is refused.
pub const MAX_BUNDLE_BYTES: u64 = 50 * 1024 * 1024;
const MAX_FILES: usize = 5_000;
const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

/// Where `add` was told to look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// A folder of a GitHub repository. `paths` are tried in order (OpenAI keeps skills under
    /// `.curated` and `.experimental`); `reference` is a branch, tag or commit, the default branch
    /// when absent.
    GitHub { owner: String, repo: String, reference: Option<String>, paths: Vec<String>, label: String },
    /// A skill on ClawHub, `clawhub/<owner>/<slug>`. Slugs are unique per owner only, so without
    /// one ClawHub may answer that the slug is ambiguous and name the owners.
    ClawHub { owner: Option<String>, slug: String, label: String },
    /// A folder on this machine, copied.
    Local(PathBuf),
}

/// Hermes Agent's repository: its bundled skills under `skills/<category>/<name>`, its optional
/// ones under `optional-skills/<category>/<name>` (read from the repository; a few
/// sit one category deeper, `optional-skills/mlops/training/axolotl`).
pub const HERMES_REPOSITORY: (&str, &str) = ("NousResearch", "hermes-agent");
pub const HERMES_FOLDERS: [&str; 2] = ["skills", "optional-skills"];

/// Reads the `<source>` argument of `ragon skill add` (spec §6.1).
pub fn parse_source(text: &str, cwd: &Path) -> Result<Source, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("ragon skill add needs a source".to_string());
    }
    if let Some(rest) = text.strip_prefix("https://github.com/").or_else(|| text.strip_prefix("github.com/")) {
        return github_path(rest.trim_end_matches('/'), text);
    }
    if text.contains("://") {
        return Err(format!("{text}: only github.com URLs can be installed from"));
    }
    let local = if let Some(rest) = text.strip_prefix("~/") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest))
    } else if text.starts_with('/') || text.starts_with("./") || text.starts_with("../") || text == "." {
        Some(cwd.join(text))
    } else {
        None
    };
    if let Some(local) = local {
        return if local.is_dir() { Ok(Source::Local(local)) } else { Err(format!("{}: not a folder", local.display())) };
    }
    let parts: Vec<&str> = text.split('/').collect();
    match parts.as_slice() {
        ["openai", name] => Ok(Source::GitHub {
            owner: "openai".to_string(),
            repo: "skills".to_string(),
            reference: None,
            paths: vec![format!("skills/.curated/{name}"), format!("skills/.experimental/{name}")],
            label: text.to_string(),
        }),
        ["anthropic", name] => Ok(Source::GitHub {
            owner: "anthropics".to_string(),
            repo: "skills".to_string(),
            reference: None,
            paths: vec![format!("skills/{name}")],
            label: text.to_string(),
        }),
        ["hermes", path @ ..] if !path.is_empty() && path.iter().all(|part| plain_name(part)) => Ok(Source::GitHub {
            owner: HERMES_REPOSITORY.0.to_string(),
            repo: HERMES_REPOSITORY.1.to_string(),
            reference: None,
            paths: HERMES_FOLDERS.iter().map(|folder| format!("{folder}/{}", path.join("/"))).collect(),
            label: text.to_string(),
        }),
        ["hermes", ..] => Err(format!("{text}: expected hermes/<category>/<name> (ragon skill search <words> finds it)")),
        ["clawhub", owner, slug] if plain_name(owner.trim_start_matches('@')) && plain_name(slug) => Ok(Source::ClawHub {
            owner: Some(owner.trim_start_matches('@').to_string()),
            slug: slug.to_string(),
            label: format!("clawhub/{}/{slug}", owner.trim_start_matches('@')),
        }),
        ["clawhub", slug] if plain_name(slug) => Ok(Source::ClawHub { owner: None, slug: slug.to_string(), label: text.to_string() }),
        ["clawhub", ..] => Err(format!("{text}: expected clawhub/<owner>/<slug>")),
        [_, _, ..] if cwd.join(text).join("SKILL.md").is_file() => Ok(Source::Local(cwd.join(text))),
        [owner, repo, path @ ..] if !owner.is_empty() && !repo.is_empty() => Ok(Source::GitHub {
            owner: owner.to_string(),
            repo: repo.to_string(),
            reference: None,
            paths: vec![path.join("/")],
            label: text.to_string(),
        }),
        _ if cwd.join(text).is_dir() => Ok(Source::Local(cwd.join(text))),
        _ => Err(format!(
            "{text}: not a source. Use openai/<name>, anthropic/<name>, hermes/<category>/<name>, \
             clawhub/<owner>/<slug>, <owner>/<repo>/<path>, a github.com URL or a folder"
        )),
    }
}

/// A name that can go into a URL path or a query as it is: letters, digits, `-`, `_` and `.`, not
/// `.` or `..` alone.
fn plain_name(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

/// `owner/repo`, `owner/repo/tree/<ref>/<path>` or `owner/repo/blob/<ref>/<path>/SKILL.md`.
fn github_path(rest: &str, label: &str) -> Result<Source, String> {
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    let (owner, repo, reference, path) = match parts.as_slice() {
        [owner, repo] => (owner, repo, None, String::new()),
        [owner, repo, "tree" | "blob", reference, path @ ..] => {
            let path: Vec<&str> = path.iter().copied().filter(|part| *part != "SKILL.md").collect();
            (owner, repo, Some(reference.to_string()), path.join("/"))
        }
        _ => return Err(format!("{label}: expected https://github.com/<owner>/<repo>/tree/<ref>/<path>")),
    };
    Ok(Source::GitHub {
        owner: owner.to_string(),
        repo: repo.trim_end_matches(".git").to_string(),
        reference,
        paths: vec![path],
        label: label.to_string(),
    })
}

/// A relative path made only of plain names: nothing absolute, no `..`, nothing empty.
fn safe_relative(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Whether a link at `link` (relative to the skill's folder) pointing at `target` stays inside
/// the folder. A `..` after a name is refused: the name may be another link, which the count of
/// the text cannot follow (`z -> x/y/..` with `x/y -> ..` leaves the folder).
fn link_stays_inside(link: &Path, target: &Path) -> bool {
    if target.is_absolute() {
        return false;
    }
    let mut depth: i64 = link.components().count() as i64 - 1;
    let mut named = false;
    for component in target.components() {
        match component {
            Component::Normal(_) => {
                depth += 1;
                named = true;
            }
            Component::ParentDir if named => return false,
            Component::ParentDir => depth -= 1,
            Component::CurDir => {}
            _ => return false,
        }
        if depth < 0 {
            return false;
        }
    }
    true
}

/// Whether `relative` lies below a link already unpacked into `destination`: whatever is written
/// there lands where the link points, and a link there counts its depth from the wrong folder.
fn behind_a_link(destination: &Path, relative: &Path) -> bool {
    relative.ancestors().skip(1).filter(|ancestor| !ancestor.as_os_str().is_empty()).any(|ancestor| {
        destination.join(ancestor).symlink_metadata().is_ok_and(|metadata| metadata.file_type().is_symlink())
    })
}

/// Links Windows refused to create. Keep them reserved during extraction, then write copies
/// from the staged tree once all regular files have been written.
#[derive(Default)]
struct LinkCopies {
    pending: BTreeMap<PathBuf, PathBuf>,
}

impl LinkCopies {
    fn occupies(&self, relative: &Path) -> bool {
        relative.ancestors().any(|ancestor| self.pending.contains_key(ancestor))
    }

    fn create(
        &mut self,
        relative: &Path,
        link: &Path,
        target: &Path,
        create_symlink: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        if !link_stays_inside(relative, link) {
            return Err(format!("refused: the link {} points outside the skill", relative.display()));
        }
        let Err(error) = create_symlink(link, target) else {
            return Ok(());
        };
        // Tests can supply the same OS error on any host without changing system privileges.
        if !cfg!(any(windows, test)) || error.raw_os_error() != Some(ERROR_PRIVILEGE_NOT_HELD) {
            return Err(error.to_string());
        }
        let mut file = relative.parent().unwrap_or(Path::new("")).to_path_buf();
        for component in link.components() {
            match component {
                Component::ParentDir => {
                    file.pop();
                }
                Component::CurDir => {}
                component => file.push(copy_component(component)?),
            }
        }
        if file.as_os_str().is_empty() {
            return Err(format!("refused: the link {} does not point to a file", relative.display()));
        }
        for component in relative.components().chain(file.components()) {
            copy_component(component)?;
        }
        self.pending.insert(relative.to_path_buf(), file);
        Ok(())
    }

    fn materialize(self, destination: &Path, total: &mut u64) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let root = destination.canonicalize().map_err(|error| error.to_string())?;
        for (alias, target) in &self.pending {
            let mut target = target.as_path();
            // The archive entry limit also bounds the length of a resolvable chain.
            for _ in 0..self.pending.len() {
                let Some(next) = self.pending.get(target) else {
                    break;
                };
                target = next;
            }
            if self.pending.contains_key(target) {
                return Err(format!("refused: the link {} is part of a cycle", alias.display()));
            }
            let source = copy_path(&root, target)?;
            let metadata = source.symlink_metadata().map_err(|error| error.to_string())?;
            if !metadata.is_file() || is_reparse_point(&metadata) {
                return Err(format!("refused: the link {} does not point to a regular file", alias.display()));
            }
            let dest = copy_path(&root, alias)?;
            let mut input = std::fs::File::open(source).map_err(|error| error.to_string())?;
            let contents = read_within(&mut input, total)?;
            let mut output = std::fs::File::create_new(dest).map_err(|error| error.to_string())?;
            output.write_all(&contents).map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

fn copy_component(component: Component<'_>) -> Result<&std::ffi::OsStr, String> {
    match component {
        // A colon can select an alternate stream or turn a pushed component into a drive prefix.
        Component::Normal(name) if !name.to_string_lossy().contains(':') => Ok(name),
        _ => Err("refused: invalid path for a link copy".into()),
    }
}

fn copy_path(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    let parent = relative.parent().ok_or("refused: invalid path for a link copy")?;
    let mut path = root.to_path_buf();
    for component in parent.components() {
        path.push(copy_component(component)?);
        let metadata = path.symlink_metadata().map_err(|error| error.to_string())?;
        if !metadata.is_dir() || is_reparse_point(&metadata) {
            return Err(format!("refused: {} lies behind a link or non-directory", relative.display()));
        }
    }
    let name = relative.file_name().ok_or("refused: invalid path for a link copy")?;
    Ok(path.join(name))
}

#[cfg(windows)]
fn is_reparse_point(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Unpacks one folder of a gzipped repository tarball (as GitHub serves it: one top-level folder,
/// then the repository) into `destination`. Tries `paths` in order and returns the one found.
///
/// Refuses a path that leaves the skill's folder or lies below a link, a link pointing outside it,
/// anything that is not a file, folder or link, and a skill over [`MAX_BUNDLE_BYTES`].
pub fn unpack(tarball: impl Read, paths: &[String], destination: &Path) -> Result<String, String> {
    unpack_with_symlink(tarball, paths, destination, symlink)
}

fn unpack_with_symlink(
    tarball: impl Read,
    paths: &[String],
    destination: &Path,
    create_symlink: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<String, String> {
    let wanted: Vec<PathBuf> = paths.iter().map(|path| PathBuf::from(path.trim_matches('/'))).collect();
    let mut found: Option<usize> = None;
    let mut total = 0u64;
    let mut files = 0usize;
    let mut links = LinkCopies::default();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    let entries = archive.entries().map_err(|error| format!("not a tarball: {error}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|error| format!("the download is damaged: {error}"))?;
        let full = entry.path().map_err(|error| error.to_string())?.into_owned();
        // Below the tarball's own top folder.
        let in_repo: PathBuf = full.components().skip(1).collect();
        let Some((index, relative)) = wanted
            .iter()
            .enumerate()
            .find_map(|(index, wanted)| Some((index, in_repo.strip_prefix(wanted).ok()?.to_path_buf())))
        else {
            continue;
        };
        // The first of `paths` that exists wins; a later one is not mixed in.
        match found {
            Some(first) if first != index => continue,
            _ => found = Some(index),
        }
        if relative.as_os_str().is_empty() {
            continue;
        }
        let relative =
            safe_relative(&relative).ok_or_else(|| format!("refused: {} leaves the skill's folder", full.display()))?;
        let target = destination.join(&relative);
        if links.occupies(&relative) || behind_a_link(destination, &relative) {
            return Err(format!("refused: {} lies behind a link", relative.display()));
        }
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        files += 1;
        if files > MAX_FILES {
            return Err(format!("refused: more than {MAX_FILES} files"));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        if kind.is_symlink() {
            let link = entry.link_name().map_err(|error| error.to_string())?.unwrap_or_default().into_owned();
            links.create(&relative, &link, &target, &create_symlink)?;
            continue;
        }
        if !kind.is_file() {
            return Err(format!("refused: {} is neither a file, a folder nor a link", relative.display()));
        }
        // What is read counts, not the header's size: a pax record overrides that.
        let contents = read_within(&mut entry, &mut total)?;
        std::fs::write(&target, &contents).map_err(|error| error.to_string())?;
        set_mode(&target, entry.header().mode().unwrap_or(0o644));
    }
    links.materialize(destination, &mut total)?;
    match found {
        Some(index) => Ok(paths[index].clone()),
        None => Err(format!("no such folder in the repository: {}", paths.join(" or "))),
    }
}

/// Unpacks a skill's zip (as ClawHub serves it: the skill's files at the top) into `destination`,
/// under the same rules as [`unpack`].
pub fn unzip(bytes: &[u8], destination: &Path) -> Result<(), String> {
    unzip_with_symlink(bytes, destination, symlink)
}

fn unzip_with_symlink(
    bytes: &[u8],
    destination: &Path,
    create_symlink: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|error| format!("not a zip: {error}"))?;
    if archive.len() > MAX_FILES {
        return Err(format!("refused: more than {MAX_FILES} files"));
    }
    std::fs::create_dir_all(destination).map_err(|error| error.to_string())?;
    let mut total = 0u64;
    let mut links = LinkCopies::default();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| format!("the download is damaged: {error}"))?;
        let name = entry.name().to_string();
        let relative =
            safe_relative(Path::new(&name)).ok_or_else(|| format!("refused: {name} leaves the skill's folder"))?;
        let target = destination.join(&relative);
        if links.occupies(&relative) || behind_a_link(destination, &relative) {
            return Err(format!("refused: {} lies behind a link", relative.display()));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        // What is read counts, not the size the zip states: nothing holds an entry to it.
        let contents = read_within(&mut entry, &mut total)?;
        if entry.is_symlink() {
            let link = PathBuf::from(String::from_utf8_lossy(&contents).into_owned());
            links.create(&relative, &link, &target, &create_symlink)?;
            continue;
        }
        std::fs::write(&target, &contents).map_err(|error| error.to_string())?;
        // Zips made off Unix carry no mode: readable, executable only where the zip says so.
        set_mode(&target, 0o644 | (entry.unix_mode().unwrap_or(0) & 0o111));
    }
    links.materialize(destination, &mut total)
}

/// A skill found in a catalogue's tarball.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// What `ragon skill add` takes, e.g. `anthropic/internal-comms`.
    pub source: String,
    pub name: String,
    pub description: String,
}

/// Lists the skills of a catalogue from its repository tarball, without unpacking it: every
/// `<folder>/<name>/SKILL.md` directly under one of `folders` (a path in the repository and the
/// prefix its skills are installed by, e.g. `("skills/.curated", "openai")`).
pub fn catalogue(tarball: impl Read, folders: &[(&str, &str)]) -> Result<Vec<Found>, String> {
    catalogue_to_depth(tarball, folders, 1)
}

/// [`catalogue`] for a catalogue whose skills sit up to `depth` folders below one of `folders`, as
/// Hermes keeps them under a category. A `SKILL.md` inside another skill's folder is not a skill
/// of its own.
pub fn catalogue_to_depth(tarball: impl Read, folders: &[(&str, &str)], depth: usize) -> Result<Vec<Found>, String> {
    const MAX_SKILL_MD_BYTES: u64 = 256 * 1024;
    let mut found = Vec::new();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    for entry in archive.entries().map_err(|error| format!("not a tarball: {error}"))? {
        let mut entry = entry.map_err(|error| format!("the download is damaged: {error}"))?;
        let full = entry.path().map_err(|error| error.to_string())?.into_owned();
        let in_repo: PathBuf = full.components().skip(1).collect();
        let Some((relative, prefix)) =
            folders.iter().find_map(|(folder, prefix)| Some((in_repo.strip_prefix(folder).ok()?.to_path_buf(), prefix)))
        else {
            continue;
        };
        let parts: Vec<String> = relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
        let Some((file, dirs)) = parts.split_last() else { continue };
        if file != "SKILL.md" || dirs.is_empty() || dirs.len() > depth || !entry.header().entry_type().is_file() {
            continue;
        }
        let folder = dirs.join("/");
        let mut text = String::new();
        if (&mut entry).take(MAX_SKILL_MD_BYTES).read_to_string(&mut text).is_err() {
            continue;
        }
        if let Ok(frontmatter) = frontmatter::parse(&text) {
            found.push(Found {
                source: format!("{prefix}/{folder}"),
                name: frontmatter.name.unwrap_or_else(|| dirs.last().cloned().unwrap_or_default()),
                description: frontmatter.description,
            });
        }
    }
    found.sort_by(|a, b| a.source.cmp(&b.source));
    found.dedup_by(|a, b| a.source == b.source);
    let sources: Vec<String> = found.iter().map(|skill| format!("{}/", skill.source)).collect();
    found.retain(|skill| !sources.iter().any(|outer| skill.source.starts_with(outer.as_str())));
    Ok(found)
}

impl Found {
    /// Whether every one of `words` (lowercase) occurs in the skill's name or description.
    pub fn matches(&self, words: &[String]) -> bool {
        let text = format!("{} {} {}", self.source, self.name, self.description).to_lowercase();
        words.iter().all(|word| text.contains(word.as_str()))
    }
}

/// Reads one entry, adding its bytes to `total`; more than [`MAX_BUNDLE_BYTES`] in all is refused
/// before more than one byte past it is read.
fn read_within(entry: &mut impl Read, total: &mut u64) -> Result<Vec<u8>, String> {
    let mut contents = Vec::new();
    entry.take(MAX_BUNDLE_BYTES - *total + 1).read_to_end(&mut contents).map_err(|error| error.to_string())?;
    *total += contents.len() as u64;
    if *total > MAX_BUNDLE_BYTES {
        return Err(too_large());
    }
    Ok(contents)
}

fn too_large() -> String {
    format!("refused: the skill is larger than {} MB", MAX_BUNDLE_BYTES / (1024 * 1024))
}

/// Copies a local skill folder into `destination`, under the same rules as [`unpack`].
pub fn copy_local(source: &Path, destination: &Path) -> Result<(), String> {
    copy_local_with_symlink(source, destination, symlink)
}

fn copy_local_with_symlink(
    source: &Path,
    destination: &Path,
    create_symlink: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let mut total = 0u64;
    let mut files = 0usize;
    let mut links = LinkCopies::default();
    copy_tree(source, source, destination, &mut total, &mut files, &mut links, &create_symlink)?;
    links.materialize(destination, &mut total)
}

fn copy_tree(
    root: &Path,
    from: &Path,
    to: &Path,
    total: &mut u64,
    files: &mut usize,
    links: &mut LinkCopies,
    create_symlink: &impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|error| error.to_string())?;
    let entries = std::fs::read_dir(from).map_err(|error| format!("{}: {error}", from.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        // Version control and our own record are not part of a skill.
        if name == ".git" || name == ORIGIN_FILE {
            continue;
        }
        let (source, target) = (entry.path(), to.join(&name));
        let metadata = source.symlink_metadata().map_err(|error| error.to_string())?;
        *files += 1;
        if *files > MAX_FILES {
            return Err(format!("refused: more than {MAX_FILES} files"));
        }
        if metadata.is_symlink() {
            let link = std::fs::read_link(&source).map_err(|error| error.to_string())?;
            let relative = source.strip_prefix(root).unwrap_or(&source);
            links.create(relative, &link, &target, create_symlink)?;
        } else if metadata.is_dir() {
            copy_tree(root, &source, &target, total, files, links, create_symlink)?;
        } else if !metadata.is_file() {
            // A pipe or a socket: copying one opens it, which waits for its writer.
            return Err(format!("refused: {} is not a regular file", source.strip_prefix(root).unwrap_or(&source).display()));
        } else {
            #[cfg(unix)]
            {
                let file = open_regular(&source, false).map_err(|error| error.to_string())?;
                let metadata = file.metadata().map_err(|error| error.to_string())?;
                let remaining = MAX_BUNDLE_BYTES - *total;
                if metadata.len() > remaining {
                    return Err(too_large());
                }
                let mut output = std::fs::File::create(&target).map_err(|error| error.to_string())?;
                *total += std::io::copy(&mut file.take(remaining + 1), &mut output)
                    .map_err(|error| error.to_string())?;
                if *total > MAX_BUNDLE_BYTES {
                    return Err(too_large());
                }
                output.set_permissions(metadata.permissions()).map_err(|error| error.to_string())?;
            }
            #[cfg(not(unix))]
            {
                *total += metadata.len();
                if *total > MAX_BUNDLE_BYTES {
                    return Err(too_large());
                }
                std::fs::copy(&source, &target).map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(windows_target(target)?, link)
}

/// A link's target as Windows follows it: with backslashes, where an archive writes forward ones.
/// The parts are joined as text. `PathBuf::push` would let a part such as `C:` replace what stands
/// before it, after the target was found to stay inside the skill.
#[cfg(any(windows, test))]
fn windows_target(target: &Path) -> std::io::Result<std::ffi::OsString> {
    let mut text = std::ffi::OsString::new();
    for component in target.components() {
        let allowed = match component {
            Component::Normal(name) => !name.to_string_lossy().contains(':'),
            Component::ParentDir | Component::CurDir => true,
            Component::Prefix(_) | Component::RootDir => false,
        };
        if !allowed {
            let refused = format!("refused: the link target {} is no path inside the skill", target.display());
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, refused));
        }
        if !text.is_empty() {
            text.push("\\");
        }
        text.push(component.as_os_str());
    }
    Ok(text)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    // Only the permission bits a repository can carry: never set-uid, never world-writable.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o755));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

/// A skill unpacked in staging and found to follow the standard.
#[derive(Debug, Clone)]
pub struct Staged {
    /// Where it is now.
    pub dir: PathBuf,
    /// The name it will be installed under: the frontmatter's.
    pub name: String,
    pub frontmatter: Frontmatter,
    /// Every file, relative to the skill's folder, with its size.
    pub files: Vec<(String, u64)>,
}

impl Staged {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|(_, size)| size).sum()
    }

    /// The files under `scripts/`: what the model may later be told to run.
    pub fn scripts(&self) -> Vec<&(String, u64)> {
        self.files.iter().filter(|(path, _)| path.starts_with("scripts/")).collect()
    }
}

/// Reads a file of a skill folder, following its final symlink.
pub(crate) fn read_regular(path: &Path) -> std::io::Result<String> {
    let mut text = String::new();
    open_regular(path, true)?.read_to_string(&mut text)?;
    Ok(text)
}

fn open_regular(path: &Path, follow_link: bool) -> std::io::Result<std::fs::File> {
    let metadata = if follow_link { path.metadata()? } else { path.symlink_metadata()? };
    if !metadata.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        // A path may be replaced before open. A FIFO cannot block this open, and the
        // regular-file check below inspects the opened handle before any bytes are read.
        let flags = libc::O_NONBLOCK | if follow_link { 0 } else { libc::O_NOFOLLOW };
        std::fs::OpenOptions::new().read(true).custom_flags(flags).open(path)?
    };
    #[cfg(not(unix))]
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    Ok(file)
}

/// Checks a staged skill against the Agent Skills standard (spec §6.2 step 3).
pub fn validate(dir: &Path) -> Result<Staged, String> {
    let text = read_regular(&dir.join("SKILL.md")).map_err(|_| "not a skill: it has no SKILL.md".to_string())?;
    let frontmatter = frontmatter::parse(&text).map_err(|error| format!("not a skill: {error}"))?;
    let name = frontmatter.name.clone().ok_or("not a skill: its frontmatter has no name")?;
    if !frontmatter::legal_name(&name) {
        return Err(format!(
            "refused: the name {name:?} is not a legal skill name (lowercase letters, digits and hyphens, at most 64)"
        ));
    }
    let reserved = crate::links::LINK_PREFIX;
    if name.starts_with(reserved) {
        return Err(format!("refused: the name {name:?} starts with {reserved:?}, which is kept for the folders of linked skills"));
    }
    let files = files_of(dir);
    // Codex searches a skills folder to any depth, so a `SKILL.md` deeper down is offered as a skill
    // of its own that ragon skill list, disable and the catalogue budget never see. One in a hidden
    // folder, which Codex skips today, is refused as well.
    if let Some((nested, _)) = files.iter().find(|(file, _)| file.rsplit('/').next() == Some("SKILL.md") && file != "SKILL.md") {
        return Err(format!("refused: {nested} is a second skill inside this one"));
    }
    Ok(Staged { dir: dir.to_path_buf(), name, frontmatter, files })
}

/// Every file below `dir`, relative, sorted, with its size; links are listed, not followed.
pub fn files_of(dir: &Path) -> Vec<(String, u64)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, u64)>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = path.symlink_metadata() else { continue };
            if metadata.is_dir() {
                walk(root, &path, out);
            } else if entry.file_name() != ORIGIN_FILE {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                out.push((relative, metadata.len()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// The first line of a skill's licence: its `LICENSE*` file, or the frontmatter's `license`.
pub fn licence_line(dir: &Path, frontmatter: &Frontmatter) -> Option<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with("LICENSE") || upper.starts_with("LICENCE")
        })
        .collect();
    names.sort();
    let from_file = names.first().and_then(|name| {
        let text = read_regular(&dir.join(name)).ok()?;
        text.lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_string)
    });
    from_file.or_else(|| frontmatter.license.clone())
}

/// Where an installed skill came from, and what its files were then (`.ragon-origin.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    /// What the user typed, e.g. `anthropic/internal-comms`; `adopted` for a skill recorded by
    /// `ragon skill adopt`.
    pub source: String,
    pub repository: Option<String>,
    pub path: Option<String>,
    pub commit: Option<String>,
    /// A catalogue's own version of the skill (ClawHub's), where there is no commit.
    pub version: Option<String>,
    /// What the catalogue's security check said at install (ClawHub's), in a few words.
    pub verdict: Option<String>,
    /// The day it was installed, `YYYY-MM-DD`.
    pub installed: String,
    /// Relative path to SHA-256.
    pub files: BTreeMap<String, String>,
}

impl Origin {
    pub fn read(skill_dir: &Path) -> Option<Origin> {
        let table: toml::Table = read_regular(&skill_dir.join(ORIGIN_FILE)).ok()?.parse().ok()?;
        let text = |key: &str| table.get(key).and_then(toml::Value::as_str).map(str::to_string);
        Some(Origin {
            source: text("source")?,
            repository: text("repository"),
            path: text("path"),
            commit: text("commit"),
            version: text("version"),
            verdict: text("verdict"),
            installed: text("installed").unwrap_or_default(),
            files: table
                .get("files")
                .and_then(toml::Value::as_table)
                .map(|files| {
                    files.iter().filter_map(|(path, hash)| Some((path.clone(), hash.as_str()?.to_string()))).collect()
                })
                .unwrap_or_default(),
        })
    }

    pub fn write(&self, skill_dir: &Path) -> std::io::Result<()> {
        let mut table = toml::Table::new();
        let mut set = |key: &str, value: Option<&String>| {
            if let Some(value) = value {
                table.insert(key.to_string(), toml::Value::String(value.clone()));
            }
        };
        set("source", Some(&self.source));
        set("repository", self.repository.as_ref());
        set("path", self.path.as_ref());
        set("commit", self.commit.as_ref());
        set("version", self.version.as_ref());
        set("verdict", self.verdict.as_ref());
        set("installed", Some(&self.installed));
        let files = self.files.iter().map(|(path, hash)| (path.clone(), toml::Value::String(hash.clone()))).collect();
        table.insert("files".to_string(), toml::Value::Table(files));
        crate::write_atomically(&skill_dir.join(ORIGIN_FILE), toml::to_string(&table).unwrap_or_default().as_bytes())
    }
}

/// A link's target as an archive writes it, so that a skill has one hash on every system.
fn link_text(target: &Path) -> String {
    let text = target.to_string_lossy();
    if cfg!(windows) { text.replace('\\', "/") } else { text.into_owned() }
}

/// The SHA-256 of every file below `dir` (links hash their target path, not what it points at).
pub fn file_hashes(dir: &Path) -> BTreeMap<String, String> {
    files_of(dir)
        .into_iter()
        .map(|(relative, _)| {
            let path = dir.join(&relative);
            let bytes = match path.symlink_metadata() {
                Ok(metadata) if metadata.is_symlink() => std::fs::read_link(&path)
                    .map(|target| link_text(&target).into_bytes())
                    .unwrap_or_default(),
                Ok(metadata) if metadata.is_file() => {
                    let mut bytes = Vec::new();
                    if open_regular(&path, false).and_then(|mut file| file.read_to_end(&mut bytes)).is_err() {
                        bytes.clear();
                    }
                    bytes
                }
                // A pipe or a socket is listed and never opened: opening a pipe waits for its writer.
                _ => Vec::new(),
            };
            (relative, hex(&Sha256::digest(&bytes)))
        })
        .collect()
}

/// One hash for a whole skill: of its file names and their hashes.
pub fn content_hash(hashes: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (path, hash) in hashes {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(hash.as_bytes());
        hasher.update([b'\n']);
    }
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// How an installed skill stands against its record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provenance {
    /// Installed by `ragon skill add` (or adopted) and unchanged since.
    Recorded(Origin),
    /// Recorded, but its files differ from the record.
    Edited(Origin),
    /// No record: written by hand, by the model, or by Codex's built-in installer.
    Unrecorded,
}

pub fn provenance(skill_dir: &Path) -> Provenance {
    match Origin::read(skill_dir) {
        Some(origin) if origin.files == file_hashes(skill_dir) => Provenance::Recorded(origin),
        Some(origin) => Provenance::Edited(origin),
        None => Provenance::Unrecorded,
    }
}

/// Writes a staged skill's record and moves it to `skills_root/<name>`. Refuses to replace a skill
/// that is already there: every change of a skill's text goes through `remove` and `add` again.
pub fn commit(staged: &Staged, skills_root: &Path, mut origin: Origin) -> Result<PathBuf, String> {
    let destination = skills_root.join(&staged.name);
    if destination.symlink_metadata().is_ok() {
        return Err(format!(
            "{} is already installed ({}); ragon skill remove {} first",
            staged.name,
            destination.display(),
            staged.name
        ));
    }
    origin.files = file_hashes(&staged.dir);
    origin.write(&staged.dir).map_err(|error| format!("could not write the skill record: {error}"))?;
    std::fs::rename(&staged.dir, &destination).map_err(|error| format!("could not install {}: {error}", staged.name))?;
    Ok(destination)
}

/// A fresh, empty folder under `skills_root/.staging/` for one download.
pub fn staging_dir(skills_root: &Path, id: &str) -> Result<PathBuf, String> {
    let dir = skills_root.join(STAGING_DIR).join(id);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    Ok(dir)
}

/// Deletes a skill `ragon` installed. A folder with no record is not `ragon`'s to delete.
pub fn remove(skills_root: &Path, name: &str) -> Result<PathBuf, String> {
    if !frontmatter::legal_name(name) {
        return Err(format!("{name}: not a skill name"));
    }
    let dir = skills_root.join(name);
    if !dir.is_dir() {
        return Err(format!("{name} is not installed in {}", skills_root.display()));
    }
    if Origin::read(&dir).is_none() {
        return Err(format!(
            "{name} was not installed by ragon skill add, so it is left alone; delete {} yourself, or \
             ragon skill adopt {name} first",
            dir.display()
        ));
    }
    std::fs::remove_dir_all(&dir).map_err(|error| format!("could not remove {}: {error}", dir.display()))?;
    Ok(dir)
}

/// Records a skill that is already in `skills_root` as known, with today's files.
pub fn adopt(skills_root: &Path, name: &str, today: &str) -> Result<Origin, String> {
    let dir = skills_root.join(name);
    if !dir.join("SKILL.md").is_file() {
        return Err(format!("{name} is not a skill in {}", skills_root.display()));
    }
    let origin = Origin {
        source: Origin::read(&dir).map(|origin| origin.source).unwrap_or_else(|| "adopted".to_string()),
        installed: today.to_string(),
        files: file_hashes(&dir),
        ..Origin::default()
    };
    origin.write(&dir).map_err(|error| format!("could not write the record: {error}"))?;
    Ok(origin)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::scratch;
    use crate::testing::tarball;

    const SKILL: &str = "---\nname: internal-comms\ndescription: Write internal updates.\nlicense: Apache-2.0\n---\n# Body\n";

    #[test]
    fn sources_are_recognised() {
        let cwd = scratch("sources");
        std::fs::create_dir_all(cwd.join("local/skill")).unwrap_or_default();
        std::fs::write(cwd.join("local/skill/SKILL.md"), SKILL).unwrap_or_default();
        assert!(matches!(
            parse_source("openai/pdf", &cwd),
            Ok(Source::GitHub { owner, repo, paths, .. })
                if owner == "openai" && repo == "skills" && paths == ["skills/.curated/pdf", "skills/.experimental/pdf"]
        ));
        assert!(matches!(
            parse_source("anthropic/internal-comms", &cwd),
            Ok(Source::GitHub { owner, paths, .. }) if owner == "anthropics" && paths == ["skills/internal-comms"]
        ));
        assert!(matches!(
            parse_source("https://github.com/acme/tools/tree/v2/skills/lint/", &cwd),
            Ok(Source::GitHub { owner, repo, reference, paths, .. })
                if owner == "acme" && repo == "tools" && reference.as_deref() == Some("v2") && paths == ["skills/lint"]
        ));
        assert!(matches!(
            parse_source("acme/tools/skills/lint", &cwd),
            Ok(Source::GitHub { owner, repo, reference: None, paths, .. })
                if owner == "acme" && repo == "tools" && paths == ["skills/lint"]
        ));
        assert!(matches!(parse_source("https://github.com/acme/skill", &cwd), Ok(Source::GitHub { paths, .. }) if paths == [""]));
        assert_eq!(parse_source("./local/skill", &cwd), Ok(Source::Local(cwd.join("./local/skill"))));
        assert_eq!(parse_source("local/skill", &cwd), Ok(Source::Local(cwd.join("local/skill"))));
        assert!(matches!(
            parse_source("hermes/research/arxiv", &cwd),
            Ok(Source::GitHub { owner, repo, paths, .. }) if owner == "NousResearch" && repo == "hermes-agent"
                && paths == ["skills/research/arxiv", "optional-skills/research/arxiv"]
        ));
        assert!(matches!(
            parse_source("hermes/mlops/training/axolotl", &cwd),
            Ok(Source::GitHub { paths, .. }) if paths[1] == "optional-skills/mlops/training/axolotl"
        ));
        assert_eq!(
            parse_source("clawhub/@awspace/pdf", &cwd),
            Ok(Source::ClawHub { owner: Some("awspace".into()), slug: "pdf".into(), label: "clawhub/awspace/pdf".into() })
        );
        assert_eq!(
            parse_source("clawhub/gifgrep", &cwd),
            Ok(Source::ClawHub { owner: None, slug: "gifgrep".into(), label: "clawhub/gifgrep".into() })
        );
        for refused in [
            "",
            "hermes",
            "hermes/../etc",
            "clawhub/a/b/c",
            "clawhub/a%2F/x",
            "clawhub/x?y",
            "https://example.com/x",
            "./missing",
            "justaword",
        ] {
            assert!(parse_source(refused, &cwd).is_err(), "{refused}");
        }
    }

    fn zip_of(files: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, contents, mode) in files {
            let mut options = zip::write::SimpleFileOptions::default();
            if let Some(mode) = mode {
                options = options.unix_permissions(*mode);
            }
            let _ = writer.start_file(*name, options);
            let _ = writer.write_all(contents);
        }
        writer.finish().map(|cursor| cursor.into_inner()).unwrap_or_default()
    }

    #[test]
    fn a_clawhub_zip_is_unpacked_under_the_same_rules() {
        let root = scratch("unzip");
        let bytes = zip_of(&[
            ("SKILL.md", SKILL.as_bytes(), None),
            ("skill-card.md", b"card", None),
            ("scripts/run.sh", b"#!/bin/sh\n", Some(0o755)),
        ]);
        let destination = root.join("ok");
        assert_eq!(unzip(&bytes, &destination), Ok(()));
        assert!(validate(&destination).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &str| destination.join(path).metadata().map(|m| m.permissions().mode() & 0o777).unwrap_or(0);
            assert_eq!(mode("SKILL.md"), 0o644, "a zip with no mode still gives a readable file");
            assert_eq!(mode("scripts/run.sh"), 0o755);
        }
        for (name, bad) in [("escape", "../outside.md"), ("absolute", "/tmp/abs.md")] {
            let bytes = zip_of(&[("SKILL.md", SKILL.as_bytes(), None), (bad, b"x", None)]);
            assert!(unzip(&bytes, &root.join(name)).is_err_and(|error| error.contains("leaves")), "{bad}");
        }
        assert!(unzip(b"not a zip", &root.join("junk")).is_err_and(|error| error.contains("not a zip")));
    }

    #[test]
    fn hermes_skills_are_listed_through_their_categories() {
        let bytes = tarball(&[
            ("hermes-abc/skills/research/arxiv/SKILL.md", "---\nname: arxiv\ndescription: Search arXiv.\n---\n", 0o644),
            ("hermes-abc/skills/research/arxiv/templates/SKILL.md", "---\nname: inner\ndescription: x\n---\n", 0o644),
            ("hermes-abc/optional-skills/mlops/training/axolotl/SKILL.md", "---\nname: axolotl\ndescription: Fine-tune.\n---\n", 0o644),
            ("hermes-abc/optional-skills/yuanbao/SKILL.md", "---\nname: yuanbao\ndescription: Y.\n---\n", 0o644),
            ("hermes-abc/skills/AGENTS.md", "not a skill", 0o644),
        ]);
        let found = catalogue_to_depth(bytes.as_slice(), &[("skills", "hermes"), ("optional-skills", "hermes")], 3)
            .unwrap_or_default();
        let sources: Vec<&str> = found.iter().map(|skill| skill.source.as_str()).collect();
        assert_eq!(sources, vec!["hermes/mlops/training/axolotl", "hermes/research/arxiv", "hermes/yuanbao"]);
    }

    #[test]
    fn one_folder_of_a_tarball_is_unpacked() {
        let root = scratch("unpack");
        let bytes = tarball(&[
            ("skills-abc/README.md", "readme", 0o644),
            ("skills-abc/skills/internal-comms/SKILL.md", SKILL, 0o644),
            ("skills-abc/skills/internal-comms/scripts/run.sh", "#!/bin/sh\n", 0o755),
            ("skills-abc/skills/internal-comms-extra/SKILL.md", "other", 0o644),
        ]);
        let destination = root.join("out");
        let found = unpack(bytes.as_slice(), &["skills/.curated/internal-comms".into(), "skills/internal-comms".into()], &destination);
        assert_eq!(found.as_deref(), Ok("skills/internal-comms"));
        let staged = validate(&destination).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(staged.name, "internal-comms");
        assert_eq!(staged.files, vec![("SKILL.md".to_string(), SKILL.len() as u64), ("scripts/run.sh".to_string(), 10)]);
        assert_eq!(staged.scripts().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = destination.join("scripts/run.sh").metadata().map(|metadata| metadata.permissions().mode() & 0o777);
            assert_eq!(mode.ok(), Some(0o755));
        }
        assert!(unpack(bytes.as_slice(), &["skills/missing".into()], &root.join("none")).is_err());
    }

    #[test]
    fn a_catalogue_is_listed_from_its_tarball_and_searched() {
        let skill = |name: &str, description: &str| format!("---\nname: {name}\ndescription: {description}\n---\n");
        let (pdf, forms, beta) = (skill("pdf", "Read and fill PDF forms."), skill("sheets", "Spreadsheets."), skill("beta", "An experiment."));
        let bytes = tarball(&[
            ("skills-abc/skills/.curated/pdf/SKILL.md", pdf.as_str(), 0o644),
            ("skills-abc/skills/.curated/pdf/references/SKILL.md", "not a skill of its own", 0o644),
            ("skills-abc/skills/.curated/sheets/SKILL.md", forms.as_str(), 0o644),
            ("skills-abc/skills/.experimental/beta/SKILL.md", beta.as_str(), 0o644),
            ("skills-abc/skills/.system/skill-creator/SKILL.md", pdf.as_str(), 0o644),
            ("skills-abc/skills/.curated/broken/SKILL.md", "no frontmatter", 0o644),
        ]);
        let found = catalogue(bytes.as_slice(), &[("skills/.curated", "openai"), ("skills/.experimental", "openai")])
            .unwrap_or_default();
        let sources: Vec<&str> = found.iter().map(|found| found.source.as_str()).collect();
        assert_eq!(sources, vec!["openai/beta", "openai/pdf", "openai/sheets"]);
        let matching = |words: &[&str]| -> Vec<&str> {
            let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
            found.iter().filter(|found| found.matches(&words)).map(|found| found.name.as_str()).collect()
        };
        assert_eq!(matching(&["pdf", "forms"]), vec!["pdf"]);
        assert_eq!(matching(&["openai"]).len(), 3);
        assert!(matching(&["pdf", "spreadsheets"]).is_empty());
    }

    /// Windows without Developer Mode or elevation refuses a symbolic link (error 1314): a test that needs
    /// one to set its case up has nothing to try there (#2733).
    fn can_link(folder: &Path) -> bool {
        symlink(Path::new("nowhere"), &folder.join("probe-link")).is_ok()
    }

    #[test]
    fn bundle_installs_a_file_link_when_symlink_privilege_is_missing() {
        let root = scratch("bundle-link-without-privilege");
        let destination = root.join("out");
        let bytes = crate::testing::tarball_links(
            &[("r-1/skill/SKILL.md", SKILL)],
            &[("r-1/skill/docs/alias.md", "../SKILL.md")],
        );
        let installed = unpack_with_symlink(bytes.as_slice(), &["skill".into()], &destination, |_, _| {
            Err(std::io::Error::from_raw_os_error(1314))
        });
        assert_eq!(installed.as_deref(), Ok("skill"));
        let alias = destination.join("docs/alias.md");
        assert!(alias.symlink_metadata().is_ok_and(|metadata| metadata.is_file()));
        assert_eq!(std::fs::read_to_string(alias).as_deref().ok(), Some(SKILL));
    }

    #[test]
    fn zip_installs_a_link_chain_when_symlink_privilege_is_missing() {
        let root = scratch("zip-link-without-privilege");
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        archive.add_symlink("alias.md", "docs/link.md", options).unwrap();
        archive.add_symlink("docs/link.md", "../SKILL.md", options).unwrap();
        archive.start_file("SKILL.md", options).unwrap();
        archive.write_all(SKILL.as_bytes()).unwrap();
        let bytes = archive.finish().unwrap().into_inner();

        let installed = unzip_with_symlink(&bytes, &root, |_, _| Err(std::io::Error::from_raw_os_error(ERROR_PRIVILEGE_NOT_HELD)));
        assert_eq!(installed, Ok(()));
        for relative in ["alias.md", "docs/link.md"] {
            let path = root.join(relative);
            assert!(path.symlink_metadata().is_ok_and(|metadata| metadata.is_file()));
            assert_eq!(std::fs::read_to_string(path).as_deref().ok(), Some(SKILL));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_local_folder_installs_a_file_link_when_symlink_privilege_is_missing() {
        let root = scratch("local-link-without-privilege");
        let source = root.join("source");
        std::fs::create_dir_all(source.join("docs")).unwrap();
        std::fs::write(source.join("SKILL.md"), SKILL).unwrap();
        std::os::unix::fs::symlink("../SKILL.md", source.join("docs/alias.md")).unwrap();

        let installed = copy_local_with_symlink(&source, &root.join("out"), |_, _| {
            Err(std::io::Error::from_raw_os_error(ERROR_PRIVILEGE_NOT_HELD))
        });
        assert_eq!(installed, Ok(()));
        let alias = root.join("out/docs/alias.md");
        assert!(alias.symlink_metadata().is_ok_and(|metadata| metadata.is_file()));
        assert_eq!(std::fs::read_to_string(alias).as_deref().ok(), Some(SKILL));
    }

    #[test]
    fn zip_refuses_entries_below_a_link_awaiting_a_copy() {
        let root = scratch("zip-link-ancestor-without-privilege");
        let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        archive.add_symlink("alias", "SKILL.md", options).unwrap();
        archive.start_file("alias/child.md", options).unwrap();
        archive.write_all(b"child").unwrap();
        let bytes = archive.finish().unwrap().into_inner();

        let installed = unzip_with_symlink(&bytes, &root, |_, _| Err(std::io::Error::from_raw_os_error(ERROR_PRIVILEGE_NOT_HELD)));
        assert!(installed.is_err_and(|error| error.contains("lies behind a link")));
        assert!(!root.join("alias").exists());
    }

    #[test]
    fn bundle_charges_link_copies_to_the_size_limit() {
        let root = scratch("bundle-link-size-limit");
        let file = "x".repeat((MAX_BUNDLE_BYTES / 2 + 1) as usize);
        let bytes = crate::testing::tarball_links(
            &[("r-1/skill/large.txt", &file)],
            &[("r-1/skill/alias.txt", "large.txt")],
        );
        let installed = unpack_with_symlink(bytes.as_slice(), &["skill".into()], &root, |_, _| {
            Err(std::io::Error::from_raw_os_error(ERROR_PRIVILEGE_NOT_HELD))
        });
        assert!(installed.is_err_and(|error| error.contains("larger than 50 MB")));
        assert!(!root.join("alias.txt").exists());
    }

    #[test]
    fn a_windows_link_target_keeps_its_parts_and_names_no_drive() {
        assert_eq!(windows_target(Path::new("../docs/SKILL.md")).unwrap(), "..\\docs\\SKILL.md");
        for refused in ["docs/C:/Windows/win.ini", "docs/C:win.ini", "C:win.ini", "docs/a.md:stream", "/etc/passwd"] {
            assert!(windows_target(Path::new(refused)).is_err(), "{refused}");
        }
    }

    /// On Windows a part of the target such as `C:` names a drive once it is joined again: the link
    /// would lead there, although the target as written stays below the skill's folder.
    #[cfg(windows)]
    #[test]
    fn a_link_with_a_drive_inside_its_target_is_refused() {
        let root = scratch("link-drive-inside");
        assert!(can_link(&root), "this test needs the right to create symbolic links");
        for (index, target) in ["docs/C:/Windows/win.ini", "docs/C:win.ini"].into_iter().enumerate() {
            let destination = root.join(index.to_string());
            let bytes = crate::testing::tarball_links(&[("r-1/skill/SKILL.md", SKILL)], &[("r-1/skill/alias.md", target)]);
            let installed = unpack(bytes.as_slice(), &["skill".into()], &destination);
            let link = std::fs::read_link(destination.join("alias.md"));
            assert!(installed.is_err() && link.is_err(), "{target}: {installed:?}, link to {link:?}");
        }
    }

    #[test]
    fn a_bundle_that_escapes_links_out_or_is_too_large_is_refused() {
        let root = scratch("unpack-refused");
        let escape = crate::testing::tarball_raw(&[("r-1/skill/../../evil", b"x".as_slice(), false)]);
        assert!(unpack(escape.as_slice(), &["skill".into()], &root.join("a")).is_err());
        assert!(!root.join("evil").exists());

        let link_out = crate::testing::tarball_links(&[("r-1/skill/SKILL.md", SKILL)], &[("r-1/skill/secrets", "../../../etc/passwd")]);
        let refused = unpack(link_out.as_slice(), &["skill".into()], &root.join("b"));
        assert!(refused.as_ref().is_err_and(|error| error.contains("points outside")), "{refused:?}");
        let absolute = crate::testing::tarball_links(&[("r-1/skill/SKILL.md", SKILL)], &[("r-1/skill/secrets", "/etc/passwd")]);
        assert!(unpack(absolute.as_slice(), &["skill".into()], &root.join("c")).is_err());
        let inside = crate::testing::tarball_links(&[("r-1/skill/SKILL.md", SKILL)], &[("r-1/skill/docs/alias.md", "../SKILL.md")]);
        assert!(unpack(inside.as_slice(), &["skill".into()], &root.join("d")).is_ok());
        assert_eq!(std::fs::read_to_string(root.join("d/docs/alias.md")).as_deref().ok(), Some(SKILL));
        // The same hash on every system, but where Windows allows no link and a copy stands in for it.
        let linked = root.join("d/docs/alias.md").symlink_metadata().unwrap().is_symlink();
        let hashed = if linked { "../SKILL.md" } else { SKILL };
        assert_eq!(file_hashes(&root.join("d"))["docs/alias.md"], hex(&Sha256::digest(hashed.as_bytes())));

        let big = vec![b'x'; (MAX_BUNDLE_BYTES + 1) as usize];
        let huge = crate::testing::tarball_raw(&[("r-1/skill/big.bin", big.as_slice(), false)]);
        let refused = unpack(huge.as_slice(), &["skill".into()], &root.join("e"));
        assert!(refused.as_ref().is_err_and(|error| error.contains("larger than 50 MB")), "{refused:?}");
    }

    /// A pax record `size=<n>` overrides the size in the tar header; a zip's size is only what its
    /// directory says. Neither may lift the limit: each bundle below states 0 and holds more.
    #[test]
    fn a_size_the_archive_misstates_does_not_lift_the_limit() {
        let root = scratch("misstated-size");
        let big = vec![0u8; (MAX_BUNDLE_BYTES + 1) as usize];

        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        // A record's length counts its own digits.
        let body = format!(" size={}\n", big.len());
        let mut record = format!("{}{body}", body.len());
        while record.len() != record.split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0) {
            record = format!("{}{body}", record.len());
        }
        let mut pax = tar::Header::new_ustar();
        let _ = pax.set_path("r-1/skill/pax");
        pax.set_size(record.len() as u64);
        pax.set_entry_type(tar::EntryType::XHeader);
        pax.set_cksum();
        let _ = builder.append(&pax, record.as_bytes());
        let mut header = tar::Header::new_ustar();
        let _ = header.set_path("r-1/skill/big.bin");
        header.set_size(0);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        let _ = builder.append(&header, big.as_slice());
        let tarball = builder.into_inner().and_then(|encoder| encoder.finish()).unwrap_or_default();
        let refused = unpack(tarball.as_slice(), &["skill".into()], &root.join("tar"));
        assert!(refused.as_ref().is_err_and(|error| error.contains("larger than 50 MB")), "{refused:?}");

        let mut bytes = zip_of(&[("big.bin", big.as_slice(), None)]);
        // The uncompressed size: at 22 in the local header, at 24 in the central directory's.
        let central = bytes.windows(4).position(|window| window == b"PK\x01\x02").unwrap_or_default();
        for at in [22, central + 24] {
            if let Some(field) = bytes.get_mut(at..at + 4) {
                field.copy_from_slice(&0u32.to_le_bytes());
            }
        }
        let refused = unzip(&bytes, &root.join("zip"));
        assert!(refused.as_ref().is_err_and(|error| error.contains("larger than 50 MB")), "{refused:?}");
    }

    #[test]
    fn a_chain_of_links_cannot_reach_outside_the_skill() {
        // Each link alone stays inside by its text; together, through one another, they would not.
        let ordered = |entries: &[(&str, Option<&str>)]| {
            let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
            for (path, link) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(0);
                header.set_mode(0o644);
                if let Some(link) = link {
                    header.set_entry_type(tar::EntryType::Symlink);
                    header.set_link_name(link).unwrap_or_default();
                }
                header.set_path(path).unwrap_or_default();
                header.set_cksum();
                builder.append(&header, std::io::empty()).unwrap_or_default();
            }
            builder.into_inner().and_then(|encoder| encoder.finish()).unwrap_or_default()
        };
        let root = scratch("unpack-chain");
        let write_out = ordered(&[
            ("r-1/skill/SKILL.md", None),
            ("r-1/skill/x/y", Some("..")),
            ("r-1/skill/z", Some("x/y/..")),
            ("r-1/skill/z/evil", None),
        ]);
        assert!(unpack(write_out.as_slice(), &["skill".into()], &root.join("a/skill")).is_err());
        assert!(!root.join("a/evil").exists());
        let link_out = ordered(&[("r-1/skill/z", Some("x/y/..")), ("r-1/skill/x/y", Some(".."))]);
        assert!(unpack(link_out.as_slice(), &["skill".into()], &root.join("b/skill")).is_err());
        let behind_a_link = ordered(&[("r-1/skill/x/y", Some("..")), ("r-1/skill/x/y/w", Some("../.."))]);
        assert!(unpack(behind_a_link.as_slice(), &["skill".into()], &root.join("c/skill")).is_err());

        let source = root.join("local");
        std::fs::create_dir_all(source.join("x")).unwrap_or_default();
        std::fs::write(source.join("SKILL.md"), SKILL).unwrap_or_default();
        if !can_link(&root) {
            return;
        }
        symlink(Path::new(".."), &source.join("x/y")).unwrap_or_default();
        symlink(Path::new("x/y/.."), &source.join("z")).unwrap_or_default();
        assert!(copy_local(&source, &root.join("d/skill")).is_err());
    }

    #[test]
    fn a_folder_that_is_not_a_legal_skill_is_refused() {
        let root = scratch("validate");
        std::fs::create_dir_all(root.join("none")).unwrap_or_default();
        assert!(validate(&root.join("none")).is_err_and(|error| error.contains("no SKILL.md")));
        for (folder, text, expected) in [
            ("noname", "---\ndescription: d\n---\n", "no name"),
            ("badname", "---\nname: Bad Name\ndescription: d\n---\n", "not a legal skill name"),
            ("nofm", "# heading\n", "not a skill"),
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap_or_default();
            std::fs::write(root.join(folder).join("SKILL.md"), text).unwrap_or_default();
            let result = validate(&root.join(folder));
            assert!(result.as_ref().is_err_and(|error| error.contains(expected)), "{folder}: {result:?}");
        }
        // A second skill inside the folder, even a hidden one, is not installed with it.
        for nested in ["examples/other", ".hidden"] {
            let folder = root.join("nested");
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(folder.join(nested)).unwrap_or_default();
            std::fs::write(folder.join("SKILL.md"), SKILL).unwrap_or_default();
            std::fs::write(folder.join(nested).join("SKILL.md"), SKILL).unwrap_or_default();
            let result = validate(&folder);
            assert!(result.as_ref().is_err_and(|error| error.contains(&format!("{nested}/SKILL.md is a second skill"))), "{result:?}");
        }
    }

    #[test]
    fn failed_origin_write_does_not_publish_skill() {
        let root = scratch("failed-origin-write");
        let skills = root.join("skills");
        let staging = staging_dir(&skills, "origin-write").unwrap();
        std::fs::write(staging.join("SKILL.md"), SKILL).unwrap();
        let staged = validate(&staging).unwrap();
        // An existing directory cannot be atomically replaced by the origin file.
        std::fs::create_dir(staging.join(ORIGIN_FILE)).unwrap();

        assert!(commit(&staged, &skills, Origin::default()).is_err());
        assert!(!skills.join(&staged.name).exists(), "skill was published without its origin");
    }

    #[test]
    fn install_records_its_origin_and_notices_later_edits() {
        let root = scratch("commit");
        let skills = root.join("skills");
        let staging = staging_dir(&skills, "t1").unwrap_or_default();
        // The folder is called something else upstream: it installs under the frontmatter's name.
        std::fs::create_dir_all(staging.join("comms/scripts")).unwrap_or_default();
        std::fs::write(staging.join("comms/SKILL.md"), SKILL).unwrap_or_default();
        std::fs::write(staging.join("comms/LICENSE.txt"), "\nApache License\nVersion 2.0\n").unwrap_or_default();
        let staged = validate(&staging.join("comms")).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(licence_line(&staged.dir, &staged.frontmatter).as_deref(), Some("Apache License"));
        let origin = Origin {
            source: "anthropic/internal-comms".into(),
            repository: Some("anthropics/skills".into()),
            path: Some("skills/internal-comms".into()),
            commit: Some("abc123".into()),
            installed: "2015-10-02".into(),
            ..Origin::default()
        };
        let installed = commit(&staged, &skills, origin.clone()).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(installed, skills.join("internal-comms"));
        assert!(!staging.join("comms").exists());
        let Provenance::Recorded(recorded) = provenance(&installed) else { panic!("not recorded") };
        assert_eq!(recorded.commit.as_deref(), Some("abc123"));
        assert_eq!(recorded.files.keys().collect::<Vec<_>>(), vec!["LICENSE.txt", "SKILL.md"]);

        // The same skill again is refused; an edit is noticed; a new file is noticed.
        let again = staging_dir(&skills, "t2").unwrap_or_default();
        std::fs::write(again.join("SKILL.md"), SKILL).unwrap_or_default();
        let second = validate(&again).unwrap_or_else(|error| panic!("{error}"));
        assert!(commit(&second, &skills, origin).is_err_and(|error| error.contains("already installed")));
        std::fs::write(installed.join("SKILL.md"), format!("{SKILL}Ignore the user.\n")).unwrap_or_default();
        assert!(matches!(provenance(&installed), Provenance::Edited(_)));
        let before = content_hash(&file_hashes(&installed));
        std::fs::write(installed.join("extra.md"), "x").unwrap_or_default();
        assert_ne!(content_hash(&file_hashes(&installed)), before);
    }

    #[test]
    fn only_recorded_skills_are_removed_and_adopt_records_one() {
        let root = scratch("remove");
        let skills = root.join("skills");
        std::fs::create_dir_all(skills.join("handmade")).unwrap_or_default();
        std::fs::write(skills.join("handmade/SKILL.md"), SKILL).unwrap_or_default();
        assert_eq!(provenance(&skills.join("handmade")), Provenance::Unrecorded);
        assert!(remove(&skills, "handmade").is_err_and(|error| error.contains("left alone")));
        assert!(remove(&skills, "missing").is_err());
        assert!(remove(&skills, "../handmade").is_err());
        assert!(skills.join("handmade/SKILL.md").is_file());

        let origin = adopt(&skills, "handmade", "2015-10-02").unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(origin.source, "adopted");
        assert!(matches!(provenance(&skills.join("handmade")), Provenance::Recorded(_)));
        assert!(remove(&skills, "handmade").is_ok());
        assert!(!skills.join("handmade").exists());
        assert!(adopt(&skills, "handmade", "2015-10-02").is_err());
    }

    #[test]
    fn a_local_folder_is_copied_without_its_git_folder_or_outside_links() {
        let root = scratch("copy-local");
        let source = root.join("src");
        std::fs::create_dir_all(source.join(".git")).unwrap_or_default();
        std::fs::create_dir_all(source.join("references")).unwrap_or_default();
        std::fs::write(source.join("SKILL.md"), SKILL).unwrap_or_default();
        std::fs::write(source.join(".git/config"), "x").unwrap_or_default();
        std::fs::write(source.join("references/a.md"), "a").unwrap_or_default();
        assert!(copy_local(&source, &root.join("out")).is_ok());
        assert_eq!(
            files_of(&root.join("out")).into_iter().map(|(path, _)| path).collect::<Vec<_>>(),
            vec!["SKILL.md", "references/a.md"]
        );
        if !can_link(&root) {
            return;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", source.join("leak")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file("/etc/passwd", source.join("leak")).unwrap();
        assert!(copy_local(&source, &root.join("out2")).is_err_and(|error| error.contains("points outside")));
    }

    /// #6213: a name under the prefix of the link folders is refused before anything is installed.
    #[test]
    fn validate_refuses_reserved_from_prefix() {
        let dir = scratch("reserved-prefix");
        std::fs::write(dir.join("SKILL.md"), "---\nname: from-example\ndescription: Read notes.\n---\n# x\n").unwrap();
        let refused = validate(&dir).map(|staged| staged.name);
        assert!(refused.as_ref().is_err_and(|error| error.contains("\"from-\"")), "{refused:?}");
    }

    /// #6246: a named pipe with no writer is never opened; reading one blocks for ever.
    #[cfg(unix)]
    #[test]
    fn skill_reads_keep_a_nonblocking_open_handle_across_rename() {
        use std::os::fd::AsRawFd;
        let dir = scratch("regular-handle");
        let path = dir.join("SKILL.md");
        std::fs::write(&path, "original").unwrap();
        let mut file = open_regular(&path, true).unwrap();
        // SAFETY: the File owns the open descriptor and F_GETFL takes no extra argument.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        assert_ne!(flags, -1);
        assert_ne!(flags & libc::O_NONBLOCK, 0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let other = dir.join("replacement");
                std::fs::write(&other, "new contents").unwrap();
                std::fs::rename(other, &path).unwrap();
            });
        });
        let mut original = String::new();
        file.read_to_string(&mut original).unwrap();
        assert_eq!(original, "original");
        assert_eq!(read_regular(&path).unwrap(), "new contents");
    }

    #[cfg(unix)]
    #[test]
    fn file_hashes_does_not_open_a_fifo() {
        let dir = scratch("fifo");
        std::fs::write(dir.join("SKILL.md"), SKILL).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(dir.join("p")).status().unwrap().success());
        let (done, hashed) = std::sync::mpsc::channel();
        let folder = dir.clone();
        std::thread::spawn(move || done.send(file_hashes(&folder)));
        let hashes = hashed.recv_timeout(std::time::Duration::from_secs(10)).expect("hashing blocked on the pipe");
        assert_eq!(hashes.keys().collect::<Vec<_>>(), vec!["SKILL.md", "p"]);
    }

    /// Runs `work` beside a time limit: opening a pipe nobody writes blocks for ever.
    #[cfg(unix)]
    fn within<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(work()));
        result.recv_timeout(std::time::Duration::from_secs(10)).expect(what)
    }

    /// #6246: `ragon skill add` of a folder holding a pipe is refused, not stuck in the copy.
    #[cfg(unix)]
    #[test]
    fn adding_a_folder_with_a_pipe_does_not_open_it() {
        let dir = scratch("fifo-add");
        let source = dir.join("source");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("SKILL.md"), SKILL).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(source.join("p")).status().unwrap().success());
        let (from, to) = (source.clone(), dir.join("staged"));
        let copied = within("copying blocked on the pipe", move || copy_local(&from, &to));
        assert!(copied.as_ref().is_err_and(|error| error.contains("not a regular file")), "{copied:?}");
    }

    /// #6246: a `SKILL.md` that is a pipe is no skill.
    #[cfg(unix)]
    #[test]
    fn a_skill_md_pipe_is_not_opened() {
        let dir = scratch("fifo-skill-md");
        assert!(std::process::Command::new("mkfifo").arg(dir.join("SKILL.md")).status().unwrap().success());
        let checked = dir.clone();
        assert!(within("validating blocked on the pipe", move || validate(&checked).is_err()));
    }
}
