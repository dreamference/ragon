//! What `ragon uninstall --node` may take out of a Linux node's folders: `ragon-admin`'s venv, and what
//! `ragon-admin docs setup` and `code setup` put in the install folder.
//!
//! install.sh makes the venv in the folder that `RAGON_VENV` names, which may hold other files, or be a venv
//! that a person made. So the folder's name proves nothing (tracker #2540): it is a venv with `ragon-admin`'s
//! package in it, as pip installed it from the release's wheel, or it stays whole. Of a proven one these go:
//! - the files pip lists (`RECORD`) for `ragon-admin` and for the packages it needs, unless a person asked pip for
//!   them (`REQUESTED`) or for a package that needs them;
//! - what `python3 -m venv` made, unless another package stays, which needs it.
//!
//! The rest stays and is named. No link is followed: a link that is ours is removed, its target is not read.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

/// `ragon-admin`'s package.
const OURS: &str = "dreamference";
/// What `python3 -m venv` installs through pip.
const TOOLS: [&str; 2] = ["pip", "setuptools"];
const CONFIG: &str = "pyvenv.cfg";
const ADMIN: &str = "bin/ragon-admin";
const INFO: &str = ".dist-info";
/// What `python3 -m venv` makes beside pip's packages (`.gitignore` since Python 3.13), and install.sh's own mark.
const MADE: [&str; 9] = [
    CONFIG, ".gitignore", "lib64", "bin/activate", "bin/activate.csh", "bin/activate.fish", "bin/Activate.ps1",
    "bin/python", "bin/python3",
];
const UNFINISHED: &str = "first-install-unfinished";
/// As many failures as one report names; the rest are counted.
const NAMED: usize = 5;

/// The folders of the docs and code set-ups below the install folder, with the names that the set-ups use there
/// (`docs_index_setup.py`, `code_index_setup.py`; tests/test_node_uninstall.py compares them).
pub const TREES: [(&str, &[&str]); 4] = [
    ("indexers", &["package.json", "package-lock.json", "node_modules", "node", "scip-dotnet", "go", "java", "dotnet", "maven", "gradle"]),
    ("lib/ragon-docs", &["libpdfium.so", "libonnxruntime.so", "liblept.so.5", "libtesseract.so.5"]),
    ("models/snowflake-arctic-embed-m-v2.0-int8", &["model.onnx", "tokenizer.json"]),
    ("models/rapidocr-3.9.2", &[
        "PP-OCRv6_det_small.onnx", "PP-OCRv6_rec_small.onnx", "ch_ppocr_mobile_v2.0_cls_mobile.onnx",
        "ch_PP-OCRv5_det_mobile.onnx", "eslav_PP-OCRv5_rec_mobile.onnx", "korean_PP-OCRv5_rec_mobile.onnx",
        "arabic_PP-OCRv5_rec_mobile.onnx", "tessdata/osd.traineddata",
    ]),
];
/// Those of [`TREES`] that are folders, which the set-ups replace whole; under another name a folder is a person's.
const REPLACED: [&str; 2] = ["node_modules", "scip-dotnet"];

/// What goes and what stays of one folder.
#[derive(Default)]
pub struct Survey {
    folder: PathBuf,
    /// Files and links, in the order in which they go; what proves whose the folder is goes last.
    files: Vec<PathBuf>,
    /// The folders those are in, deepest first: each goes once it is empty.
    folders: Vec<PathBuf>,
    /// Whole folders of a set-up's.
    trees: Vec<PathBuf>,
    /// What is not Ragon's.
    pub kept: Vec<PathBuf>,
    unread: Vec<String>,
}

/// Why a folder that a variable names is not entered: what it leads to may be anybody's.
pub fn redirected(folder: &Path) -> Option<&'static str> {
    if !folder.is_absolute() {
        return Some("it is not a full path");
    }
    folder.is_symlink().then_some("it is a link")
}

/// Whether something is mounted at `folder`, a full path without links: another file system, or a bind mount of
/// the same one, which only Linux's list shows.
fn is_mount_point(folder: &Path) -> bool {
    let device = |path: &Path| std::fs::symlink_metadata(path).map(|meta| meta.dev()).ok();
    if folder.parent().is_none_or(|parent| device(parent) != device(folder)) {
        return true;
    }
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    mount_points(&mounts).any(|at| at == folder)
}

/// Linux escapes certain characters in column five of mountinfo.
fn mount_points(mounts: &str) -> impl Iterator<Item = PathBuf> + '_ {
    mounts.lines().filter_map(|line| line.split(' ').nth(4)).map(|at| {
        let at = [("\\040", " "), ("\\011", "\t"), ("\\012", "\n"), ("\\134", "\\")].iter().fold(at.to_string(), |at, (code, text)| at.replace(code, text));
        PathBuf::from(at)
    })
}

/// `folder` without links, or why nothing in it goes.
fn fit(folder: &Path, home: &Path) -> Result<PathBuf, String> {
    if let Some(why) = redirected(folder) {
        return Err(why.into());
    }
    let real = folder.canonicalize().map_err(|error| error.to_string())?;
    if !real.is_dir() {
        return Err("it is not a folder".into());
    }
    let home = crate::node_update::resolved(home)
        .map_err(|error| format!("whether it holds the home folder is not known: {}: {error}", home.display()))?;
    if home.starts_with(&real) {
        return Err("it is the home folder, or one above it".into());
    }
    if is_mount_point(&real) {
        return Err("it is a mount point".into());
    }
    Ok(real)
}

fn is_absent(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

/// A package as pip installed it.
struct Package {
    name: String,
    needs: Vec<String>,
    /// A person, or the installer, named it to pip; it is not there only because another needs it.
    asked: bool,
    /// Installed from a folder, a checkout, and not from a wheel.
    checkout: bool,
    files: Vec<PathBuf>,
}

/// A package's name as pip compares it.
fn plain(name: &str) -> String {
    name.split(['-', '_', '.']).filter(|part| !part.is_empty()).map(str::to_ascii_lowercase).collect::<Vec<_>>().join("-")
}

/// The path in a line of a `RECORD`, which is CSV.
fn listed(line: &str) -> String {
    let Some(quoted) = line.strip_prefix('"') else {
        return line.split(',').next().unwrap_or_default().to_string();
    };
    let mut path = String::new();
    let mut rest = quoted.chars();
    while let Some(one) = rest.next() {
        if one == '"' && rest.next() != Some('"') {
            break;
        }
        path.push(one);
    }
    path
}

/// The file that a `RECORD` in `site` names, when it is in `venv`: the lines have `..` in them, for `bin`.
fn inside(venv: &Path, site: &Path, line: &str) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in site.join(listed(line)).components() {
        match part {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            part => path.push(part),
        }
    }
    (path != venv && path.starts_with(venv)).then_some(path)
}

fn package(venv: &Path, site: &Path, info: &Path) -> Option<Package> {
    let text = |name: &str| std::fs::read(info.join(name)).ok().map(|text| String::from_utf8_lossy(&text).into_owned());
    let metadata = text("METADATA")?;
    let headers: Vec<&str> = metadata.lines().take_while(|line| !line.is_empty()).collect();
    let word = |text: &str| plain(text.trim_start().split(|one: char| !one.is_ascii_alphanumeric() && !"-_.".contains(one)).next().unwrap_or_default());
    Some(Package {
        name: headers.iter().find_map(|line| line.strip_prefix("Name:")).map(word)?,
        // With the optional ones: what is kept for another package is never too much.
        needs: headers.iter().filter_map(|line| line.strip_prefix("Requires-Dist:")).map(word).collect(),
        asked: info.join("REQUESTED").exists(),
        checkout: text("direct_url.json").is_some_and(|text| text.contains("\"dir_info\"")),
        files: text("RECORD")?.lines().filter_map(|line| inside(venv, site, line)).collect(),
    })
}

/// The folders below `folder`, themselves no links, whose name `wanted` takes.
fn folders(folder: &Path, wanted: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()) && entry.file_name().to_str().is_some_and(&wanted)).map(|entry| entry.path()).collect()
}

/// `roots` and every package that they need, themselves or through another.
fn needed<'a>(packages: &'a [Package], roots: impl Iterator<Item = &'a str>) -> BTreeSet<&'a str> {
    let by_name: BTreeMap<&str, &Package> = packages.iter().map(|package| (package.name.as_str(), package)).collect();
    let mut found = BTreeSet::new();
    let mut next: Vec<&str> = roots.collect();
    while let Some(name) = next.pop() {
        if let Some(package) = by_name.get(name)
            && found.insert(name)
        {
            next.extend(package.needs.iter().map(String::as_str));
        }
    }
    found
}

/// The source of a `__pycache__` file, which Python compiled when it first ran.
fn source(path: &Path) -> Option<PathBuf> {
    let cache = path.parent().filter(|cache| cache.ends_with("__pycache__"))?;
    let name = path.file_name()?.to_str()?;
    name.contains(".pyc").then(|| cache.with_file_name(format!("{}.py", name.split('.').next().unwrap_or_default())))
}

/// Whether the installer linked Admin but has not finished the node setup.
#[cfg(target_os = "linux")]
pub fn unfinished_node_install(home: &Path) -> bool {
    let Ok(admin) = std::fs::read_link(home.join(".local/bin/ragon-admin")) else {
        return false;
    };
    if !admin.is_absolute() || !admin.ends_with(ADMIN) {
        return false;
    }
    let Some(folder) = admin.ancestors().nth(2) else {
        return false;
    };
    std::fs::symlink_metadata(&admin).is_ok_and(|meta| meta.is_file())
        && std::fs::symlink_metadata(folder.join(UNFINISHED)).is_ok_and(|meta| meta.is_file())
        && survey(folder, home).is_ok()
}

/// What goes of `ragon-admin`'s venv in `folder`, or why all of it stays.
pub fn survey(folder: &Path, home: &Path) -> Result<Survey, String> {
    if folder.is_absolute() && is_absent(folder) {
        return Ok(Survey::default());
    }
    let venv = fit(folder, home)?;
    let config = venv.join(CONFIG);
    if config.is_symlink() || !std::fs::read_to_string(&config).is_ok_and(|text| text.lines().any(|line| line.starts_with("home"))) {
        return Err("it is not a venv: it has no pyvenv.cfg of one".into());
    }
    let sites: Vec<PathBuf> = folders(&venv, |name| name == "lib")
        .iter()
        .flat_map(|lib| folders(lib, |name| name.starts_with("python3")))
        .flat_map(|python| folders(&python, |name| name == "site-packages"))
        .collect();
    let packages: Vec<Package> =
        sites.iter().flat_map(|site| folders(site, |name| name.ends_with(INFO)).into_iter().filter_map(|info| package(&venv, site, &info))).collect();
    match packages.iter().find(|package| package.name == OURS) {
        None => return Err("nothing shows that install.sh put ragon-admin in it: pip lists no such package there".into()),
        Some(own) if own.checkout => return Err("its ragon-admin is a checkout's, not the installer's".into()),
        Some(_) => {}
    }
    let asked = packages.iter().filter(|package| package.asked && package.name != OURS && !TOOLS.contains(&package.name.as_str()));
    let others = needed(&packages, asked.map(|package| package.name.as_str()));
    let mut ours = needed(&packages, std::iter::once(OURS));
    ours.retain(|name| *name == OURS || !others.contains(name));
    let shared = packages.iter().any(|package| !ours.contains(package.name.as_str()) && !TOOLS.contains(&package.name.as_str()));

    let mut goes: BTreeSet<PathBuf> = [ADMIN, UNFINISHED].map(|name| venv.join(name)).into();
    let mut within: BTreeSet<PathBuf> = BTreeSet::new();
    for package in &packages {
        if ours.contains(package.name.as_str()) || !shared && TOOLS.contains(&package.name.as_str()) {
            goes.extend(package.files.iter().cloned());
        }
    }
    if !shared {
        goes.extend(MADE.map(|name| venv.join(name)));
        for python in sites.iter().filter_map(|site| site.parent()?.file_name()) {
            goes.insert(venv.join("bin").join(python));
            within.insert(venv.join("include").join(python));
        }
        within.extend(sites);
        within.insert(venv.join("include"));
    }
    let above: Vec<PathBuf> = goes.iter().chain(&within).flat_map(|path| path.ancestors().skip(1)).filter(|path| path.starts_with(&venv)).map(Path::to_path_buf).collect();
    within.extend(above);

    let mut found = Survey { folder: venv.clone(), ..Survey::default() };
    walk(&venv, &goes, &within, &mut found);
    found.files.sort_by_cached_key(|path| match path {
        // Without it no later run asks a half-removed ragon-admin for anything.
        path if *path == venv.join(ADMIN) => 0,
        path if *path == config => PROOF + 2,
        path => match info(path) {
            Some(name) => PROOF + usize::from(name.starts_with("dreamference-")),
            None => 1,
        },
    });
    Ok(found)
}

/// The name of the `.dist-info` folder that a file is in.
fn info(path: &Path) -> Option<&str> {
    path.parent()?.file_name()?.to_str().filter(|name| name.ends_with(INFO))
}

/// From here on the files are what [`survey`] judges by, so they stay while another one does.
const PROOF: usize = 2;

fn walk(folder: &Path, goes: &BTreeSet<PathBuf>, within: &BTreeSet<PathBuf>, found: &mut Survey) {
    let entries = match std::fs::read_dir(folder).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
        Ok(entries) => entries,
        Err(error) => return found.unread.push(format!("{}: {error}", folder.display())),
    };
    let mut paths: Vec<PathBuf> = entries.iter().map(std::fs::DirEntry::path).collect();
    paths.sort();
    for path in paths {
        let is_folder = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
        if is_folder && (within.contains(&path) || path.ends_with("__pycache__")) {
            walk(&path, goes, within, found);
        } else if !is_folder && (goes.contains(&path) || source(&path).is_some_and(|source| goes.contains(&source))) {
            found.files.push(path);
        } else {
            found.kept.push(path);
        }
    }
    found.folders.push(folder.to_path_buf());
}

/// What goes of a docs or code set-up's folder, one of [`TREES`], or why all of it stays.
pub fn tree(folder: &Path, names: &[&str], home: &Path) -> Result<Survey, String> {
    if is_absent(folder) {
        return Ok(Survey::default());
    }
    let folder = fit(folder, home)?;
    // Every npm project has these names.
    let project = folder.join("package.json");
    if names.contains(&"package.json") && !is_absent(&project) && !std::fs::read_to_string(&project).is_ok_and(|text| text.contains("ragon-code")) {
        return Err("its package.json is not Ragon's".into());
    }
    let mut found = Survey { folder: folder.clone(), ..Survey::default() };
    set_up(&folder, "", names, &mut found);
    Ok(found)
}

/// The entries of a set-up's folder; `below` is its path in the set-up's names.
fn set_up(folder: &Path, below: &str, names: &[&str], found: &mut Survey) {
    let entries = match std::fs::read_dir(folder).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
        Ok(entries) => entries,
        Err(error) => return found.unread.push(format!("{}: {error}", folder.display())),
    };
    let mut paths: Vec<PathBuf> = entries.iter().map(std::fs::DirEntry::path).collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // What a set-up writes first, and the note of what a library was installed from.
        let hidden = name.strip_prefix('.').and_then(|name| name.strip_suffix(".new").or_else(|| name.strip_suffix(".pin")));
        let known = format!("{below}{}", hidden.or_else(|| name.strip_suffix(".new")).unwrap_or(&name));
        let is_folder = std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir());
        let inner = format!("{below}{name}/");
        if is_folder && names.iter().any(|name| name.starts_with(&inner)) {
            set_up(&path, &inner, names, found);
        } else if is_folder && REPLACED.contains(&known.as_str()) && names.contains(&known.as_str()) {
            found.trees.push(path);
        } else if !is_folder && (names.contains(&known.as_str()) || name.starts_with(".ragon-docs-")) {
            found.files.push(path);
        } else {
            found.kept.push(path);
        }
    }
    found.folders.push(folder.to_path_buf());
}

impl Survey {
    /// Removes what goes; what could not be removed is added to `left`.
    pub fn remove(self, left: &mut Vec<String>) {
        let mounts = if cfg!(target_os = "linux") && !self.trees.is_empty() {
            std::fs::read_to_string("/proc/self/mountinfo")
        } else {
            Ok(String::new())
        };
        self.remove_with_mounts(left, mounts);
    }

    fn remove_with_mounts(self, left: &mut Vec<String>, mounts: std::io::Result<String>) {
        let mut failed = self.unread;
        let gone = |done: std::io::Result<()>, path: &Path, failed: &mut Vec<String>| match done {
            Err(error) if error.kind() != ErrorKind::NotFound => failed.push(format!("{}: {error}", path.display())),
            _ => {}
        };
        for path in &self.trees {
            match &mounts {
                Ok(mounts) if mount_points(mounts).any(|at| at.starts_with(path)) => {
                    failed.push(format!("{}: it contains a mount point", path.display()));
                }
                Ok(_) => gone(std::fs::remove_dir_all(path), path, &mut failed),
                Err(error) => failed.push(format!("{}: cannot check mount points: {error}", path.display())),
            }
        }
        for path in &self.files {
            let proof = path.ends_with(CONFIG) || info(path).is_some();
            if proof && !failed.is_empty() {
                break;
            }
            gone(std::fs::remove_file(path), path, &mut failed);
        }
        for folder in &self.folders {
            // Only once it is empty: what else is in it stays.
            let _ = std::fs::remove_dir(folder);
        }
        if failed.is_empty() && self.kept.is_empty() && !self.folder.as_os_str().is_empty() && !is_absent(&self.folder) {
            failed.push(format!("{}: it could not be removed", self.folder.display()));
        }
        let more = failed.len().saturating_sub(NAMED);
        left.extend(failed.into_iter().take(NAMED));
        if more > 0 {
            left.push(format!("{}: {more} more", self.folder.display()));
        }
    }
}

#[cfg(test)]
#[path = "uninstall_venv_tests.rs"]
mod tests;
