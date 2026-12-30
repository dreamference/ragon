//! `ragon desk add <package-or-wheel>`: puts one Python wheel into `<desk>/extra/`.
//!
//! The bundle's `python/` has no pip (P1.1 strips it) and its pinned site-packages are never
//! touched, so the wheel is unpacked here: every file is checked against the wheel's `RECORD`
//! (SHA-256) before it is moved into place, and the desk dispatcher puts `extra/` on the path of
//! the code it runs. At `/airgapped on` only a wheel file on this machine is accepted. Otherwise a
//! plain package name is resolved to a pure-Python wheel on the package index, checked against the
//! index's SHA-256 and installed the same way. Dependencies are not resolved: each wheel is added by
//! name, and the ones a wheel asks for are listed.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::bundle::{make_parents, safe_relative, write_regular};
use crate::env::{Env, NOT_INSTALLED_AIRGAPPED};
use crate::fetch::{self, Fetched};
use crate::setup::{MAX_SMALL_BYTES, SetupLock};

const MAX_WHEEL_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_FILES: usize = 100_000;

/// The unpack limits of one wheel (the tests lower them). They count the bytes actually
/// decompressed, never the sizes the archive's directory claims.
#[derive(Clone, Copy)]
struct WheelLimits {
    file: u64,
    total: u64,
}

const WHEEL_LIMITS: WheelLimits = WheelLimits {
    file: MAX_FILE_BYTES,
    total: MAX_TOTAL_BYTES,
};
const INDEX_BYTES: u64 = 16 * 1024 * 1024;

/// The usage line of `ragon desk add`.
pub const USAGE: &str = "Usage: ragon desk add <package name | path to a .whl file>";

/// `ragon desk add`; returns the exit code.
pub fn run_add(env: &Env, args: &[String]) -> i32 {
    let [spec] = args else {
        eprintln!("{USAGE}");
        return 2;
    };
    if spec.starts_with('-') || spec.is_empty() {
        eprintln!("{USAGE}");
        return 2;
    }
    let root = env.desk_root();
    if !crate::setup::is_installed(&root) {
        eprintln!(
            "❌ {}",
            if env.airgapped {
                NOT_INSTALLED_AIRGAPPED.to_string()
            } else {
                "the desk tools are not installed; run `ragon desk setup` first".to_string()
            }
        );
        return 2;
    }
    match add(env, &root, spec) {
        Ok(summary) => {
            println!("✅ {summary}");
            0
        }
        Err(Failure::Usage(message)) => {
            eprintln!("❌ {message}");
            2
        }
        Err(Failure::Error(message)) => {
            eprintln!("❌ {message}");
            1
        }
    }
}

enum Failure {
    /// A refusal that is the caller's to fix (exit 2).
    Usage(String),
    Error(String),
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure::Error(message)
    }
}

fn add(env: &Env, root: &Path, spec: &str) -> Result<String, Failure> {
    let extra = root.join("extra");
    let _lock = SetupLock::take(&env.codex_home)?;
    fs::create_dir_all(&extra).map_err(|error| error.to_string())?;
    if wheel_stem(spec).is_some() {
        let path = PathBuf::from(spec);
        if !path.is_file() {
            return Err(Failure::Usage(format!("{spec} is not a file")));
        }
        return Ok(install_wheel(&path, &extra, None)?);
    }
    let (name, version) = parse_requirement(spec)
        .ok_or_else(|| Failure::Usage(format!("{spec} is not a package name (a name, or name==version) or a .whl file")))?;
    if env.airgapped {
        return Err(Failure::Usage(format!(
            "/airgapped is on, so {name} is not downloaded. Download its wheel elsewhere and run `ragon desk add ./<file>.whl`."
        )));
    }
    let download = extra.join(".add-download");
    let _ = fs::remove_dir_all(&download);
    fs::create_dir_all(&download).map_err(|error| error.to_string())?;
    let result = (|| {
        let wheel = fetch_from_index(env, &name, version.as_deref(), &download)?;
        install_wheel(&wheel, &extra, Some(&name))
    })();
    let _ = fs::remove_dir_all(&download);
    Ok(result?)
}

/// `name` or `name==version`, or `None` for anything else (extras, URLs, ranges, paths, options).
pub fn parse_requirement(spec: &str) -> Option<(String, Option<String>)> {
    let (name, version) = match spec.split_once("==") {
        Some((name, version)) => (name, Some(version)),
        None => (spec, None),
    };
    let name_ok = name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let version_ok = version.is_none_or(|v| {
        !v.is_empty() && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '!'))
    });
    (name_ok && version_ok).then(|| (name.to_string(), version.map(str::to_string)))
}

/// PEP 503 normalisation, and the wheel filename's escaping of `-` to `_`, as one comparison key.
fn normalize(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        let c = if matches!(c, '-' | '_' | '.') { '-' } else { c };
        if !(c == '-' && out.ends_with('-')) {
            out.push(c);
        }
    }
    out
}

#[derive(Deserialize)]
struct IndexPage {
    urls: Vec<IndexFile>,
}

#[derive(Deserialize)]
struct IndexFile {
    filename: String,
    url: String,
    packagetype: String,
    #[serde(default)]
    yanked: bool,
    digests: IndexDigests,
}

#[derive(Deserialize)]
struct IndexDigests {
    sha256: Option<String>,
}

/// Whether a wheel's filename tags say it runs on any Python 3 on any platform.
fn is_pure_python(filename: &str) -> bool {
    let stem = filename.trim_end_matches(".whl");
    let tags: Vec<&str> = stem.rsplitn(4, '-').collect();
    tags.len() == 4 && tags[0] == "any" && tags[1] == "none" && tags[2].split('.').any(|tag| tag.starts_with("py3") || tag == "py2.py3")
}

/// Downloads the wheel of `name` (pure Python only) into `into`, checked against the index's SHA-256.
fn fetch_from_index(env: &Env, name: &str, version: Option<&str>, into: &Path) -> Result<PathBuf, String> {
    let url = match version {
        Some(version) => format!("{}/{name}/{version}/json", env.index_base),
        None => format!("{}/{name}/json", env.index_base),
    };
    let page = fetch::fetch_bytes(env.fetcher.as_ref(), &url, INDEX_BYTES)?
        .ok_or_else(|| format!("the package index has no {name}"))?;
    let page: IndexPage = serde_json::from_slice(&page).map_err(|error| format!("the package index answered with something unreadable: {error}"))?;
    let file = page
        .urls
        .iter()
        .filter(|file| file.packagetype == "bdist_wheel" && !file.yanked && is_pure_python(&file.filename))
        .find(|file| file.digests.sha256.as_deref().is_some_and(fetch::is_sha256))
        .ok_or_else(|| format!("{name} has no pure-Python wheel with a checksum on the index; build or download a wheel and run `ragon desk add ./<file>.whl`"))?;
    let digest = file.digests.sha256.clone().unwrap_or_default().to_ascii_lowercase();
    let leaf = Path::new(&file.filename)
        .file_name()
        .map(|leaf| leaf.to_string_lossy().into_owned())
        .filter(|leaf| leaf == &file.filename && !leaf.contains(['/', '\\']))
        .ok_or("the package index named an unsafe file")?;
    // A download address in the page may be plain `http` to this machine only when the index
    // itself is on this machine over `http` (a mirror or a test), never from an `https` index.
    if !fetch::follow_allowed(&env.index_base, &file.url) {
        return Err("the package index named a download address that is not allowed (https only)".to_string());
    }
    let path = into.join(&leaf);
    let mut out = fs::File::create(&path).map_err(|error| error.to_string())?;
    match env.fetcher.fetch(&file.url, &mut out, MAX_WHEEL_BYTES)? {
        Fetched::Missing => Err(format!("the index lists {leaf} but the file is gone")),
        Fetched::Done { sha256, .. } if sha256 == digest => Ok(path),
        Fetched::Done { .. } => Err(format!("{leaf} does not match the index's checksum; nothing was installed")),
    }
}

/// One `RECORD` line: the digest as lowercase hex, or `None` for the unhashed `RECORD` itself.
type Record = std::collections::HashMap<String, Option<String>>;

fn parse_record(text: &str) -> Result<Record, String> {
    let mut record = Record::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let fields = split_csv(line);
        let [path, hash, ..] = fields.as_slice() else {
            return Err("the wheel's RECORD is malformed".to_string());
        };
        let digest = if hash.is_empty() {
            None
        } else {
            let (algorithm, encoded) = hash.split_once('=').ok_or("the wheel's RECORD is malformed")?;
            if algorithm != "sha256" {
                return Err(format!("the wheel's RECORD uses {algorithm}; only sha256 is accepted"));
            }
            Some(b64_to_hex(encoded).ok_or("the wheel's RECORD has an unreadable digest")?)
        };
        if record.insert(path.clone(), digest).is_some() {
            return Err("the wheel's RECORD lists a file twice".to_string());
        }
    }
    Ok(record)
}

fn split_csv(line: &str) -> Vec<String> {
    let (mut fields, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => fields.push(std::mem::take(&mut field)),
            _ => field.push(c),
        }
    }
    fields.push(field);
    fields
}

/// URL-safe base64 without padding (as `RECORD` writes it) to lowercase hex.
fn b64_to_hex(text: &str) -> Option<String> {
    let (mut bits, mut count, mut bytes) = (0u32, 0u32, Vec::new());
    for c in text.trim_end_matches('=').chars() {
        let value = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '-' | '+' => 62,
            '_' | '/' => 63,
            _ => return None,
        };
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Reads `Key: value` headers (the first value of each key).
fn header(text: &str, key: &str) -> Option<String> {
    text.lines()
        .take_while(|line| !line.trim().is_empty())
        .find_map(|line| line.strip_prefix(key)?.strip_prefix(':').map(|value| value.trim().to_string()))
}

fn wheel_stem(name: &str) -> Option<&str> {
    let (stem, extension) = name.rsplit_once('.')?;
    extension.eq_ignore_ascii_case("whl").then_some(stem)
}

/// Verifies and installs one wheel into `extra`; returns what to tell the user.
pub fn install_wheel(wheel: &Path, extra: &Path, expected_name: Option<&str>) -> Result<String, String> {
    install_wheel_limited(wheel, extra, expected_name, WHEEL_LIMITS)
}

fn install_wheel_limited(wheel: &Path, extra: &Path, expected_name: Option<&str>, limits: WheelLimits) -> Result<String, String> {
    let name = wheel.file_name().ok_or("that is not a wheel file name")?.to_string_lossy();
    let stem = wheel_stem(&name).ok_or("that is not a wheel file name")?;
    let parts: Vec<&str> = stem.split('-').collect();
    if !(parts.len() == 5 || parts.len() == 6) {
        return Err(format!("{stem}.whl is not a wheel file name (name-version-python-abi-platform.whl)"));
    }
    let (dist, version, platform) = (parts[0], parts[1], parts[parts.len() - 1]);
    if dist.is_empty() || !dist.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
        return Err(format!("{stem}.whl has an unsafe distribution name"));
    }
    if let Some(expected) = expected_name
        && normalize(expected) != normalize(dist)
    {
        return Err(format!("the index served {dist} for {expected}; nothing was installed"));
    }
    if platform != "any" {
        eprintln!("⚠️ {stem}.whl is built for {platform}; it only works on a matching machine.");
    }
    let mut archive = zip::ZipArchive::new(fs::File::open(wheel).map_err(|error| format!("{}: {error}", wheel.display()))?)
        .map_err(|error| format!("{} is not a wheel: {error}", wheel.display()))?;
    if archive.len() > MAX_FILES {
        return Err("the wheel has too many files".to_string());
    }
    let distribution = normalize(dist);
    let matching_roots: BTreeSet<&str> = archive.file_names().filter_map(|path| {
        let (root, _) = path.split_once('/')?;
        let base = root.strip_suffix(".dist-info")?;
        let (candidate, candidate_version) = base.rsplit_once('-')?;
        (candidate_version.eq_ignore_ascii_case(version) && normalize(candidate) == distribution).then_some(base)
    }).collect();
    let metadata_base = match matching_roots.iter().copied().collect::<Vec<_>>().as_slice() {
        [base] => *base,
        [] => return Err(format!("the wheel has no {dist}-{version}.dist-info/WHEEL")),
        _ => return Err("the wheel has more than one matching metadata directory".to_string()),
    };
    let dist_info = format!("{metadata_base}.dist-info");
    let data_prefix = format!("{metadata_base}.data/");
    let read_text = |archive: &mut zip::ZipArchive<fs::File>, name: &str| -> Result<String, String> {
        let mut file = archive.by_name(name).map_err(|_| format!("the wheel has no {name}"))?;
        let mut text = String::new();
        file.by_ref().take(MAX_SMALL_BYTES + 1).read_to_string(&mut text).map_err(|error| format!("{name}: {error}"))?;
        if text.len() as u64 > MAX_SMALL_BYTES {
            return Err(format!("{name} is larger than the allowed {MAX_SMALL_BYTES} bytes"));
        }
        Ok(text)
    };
    let wheel_meta = read_text(&mut archive, &format!("{dist_info}/WHEEL"))?;
    let metadata = read_text(&mut archive, &format!("{dist_info}/METADATA"))?;
    let record = parse_record(&read_text(&mut archive, &format!("{dist_info}/RECORD"))?)?;
    match header(&wheel_meta, "Wheel-Version") {
        Some(found) if found.starts_with("1.") => {}
        _ => return Err("the wheel's WHEEL file does not say Wheel-Version 1.x".to_string()),
    }
    if header(&metadata, "Name").is_none_or(|name| normalize(&name) != normalize(dist)) {
        return Err("the wheel's METADATA names another distribution than its file name".to_string());
    }

    // Unpack to a staging folder, checking every file against RECORD as it is written.
    let staging = extra.join(".add-staging");
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
    let staged = unpack_wheel(&mut archive, &staging, &WheelNames { dist_info: &dist_info, data_prefix: &data_prefix }, &record, limits);
    let staged = match staged {
        Ok(staged) => staged,
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    let placed = place(&staging, extra, &staged.files, dist);
    let _ = fs::remove_dir_all(&staging);
    placed?;
    let mut summary = format!("Added {dist} {version} to the desk tools ({} files).", staged.files.len());
    if staged.skipped > 0 {
        summary.push_str(&format!(" {} script/header/data files were not installed.", staged.skipped));
    }
    let wanted: BTreeSet<String> = metadata
        .lines()
        .take_while(|line| !line.trim().is_empty())
        .filter_map(|line| line.strip_prefix("Requires-Dist:"))
        .map(str::trim)
        .filter(|requirement| !requirement.contains("extra =="))
        .map(|requirement| requirement.split([';', ' ', '(', '<', '>', '=', '!', '~']).next().unwrap_or("").to_string())
        .filter(|name| !name.is_empty())
        .collect();
    if !wanted.is_empty() {
        summary.push_str(&format!(
            "\n⚠️ Its dependencies are not installed by this command: {}. Add each with `ragon desk add`.",
            wanted.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(summary)
}

struct Staged {
    files: Vec<PathBuf>,
    skipped: usize,
}

/// The two folder names that belong to this wheel.
struct WheelNames<'a> {
    dist_info: &'a str,
    data_prefix: &'a str,
}

/// Where a wheel path lands in `extra/`: `<dist>-<version>.data/purelib|platlib/<inner>` is the
/// root, the other `.data` folders (scripts, headers, data) are not installed (`None`).
fn install_path(path: &str, data_prefix: &str) -> Result<Option<PathBuf>, String> {
    match path.strip_prefix(data_prefix) {
        Some(rest) => match rest.split_once('/') {
            Some(("purelib" | "platlib", inner)) => Ok(Some(safe_relative(Path::new(inner))?.ok_or("empty path in the wheel")?)),
            _ => Ok(None),
        },
        None => Ok(safe_relative(Path::new(path))?),
    }
}

fn unpack_wheel(
    archive: &mut zip::ZipArchive<fs::File>,
    staging: &Path,
    names: &WheelNames,
    record: &Record,
    limits: WheelLimits,
) -> Result<Staged, String> {
    let (dist_info, data_prefix) = (names.dist_info, names.data_prefix);
    let unhashed = [format!("{dist_info}/RECORD"), format!("{dist_info}/RECORD.jws"), format!("{dist_info}/RECORD.p7s")];
    let mut seen = HashSet::new();
    let (mut files, mut skipped, mut total) = (Vec::new(), 0usize, 0u64);
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|error| format!("the wheel is damaged: {error}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if let Some(mode) = entry.unix_mode()
            && mode & 0o170000 != 0o100000
        {
            return Err(format!("the wheel holds {name}, which is not a plain file; refusing it"));
        }
        safe_relative(Path::new(&name))?.ok_or("the wheel has an empty file name")?;
        if name.starts_with('/') || name.contains("//") {
            return Err(format!("unsafe path in the wheel: {name}"));
        }
        // Another package's metadata or data folder has no business in this wheel.
        let top = name.split('/').next().unwrap_or("");
        if (top.ends_with(".dist-info") && top != dist_info) || (top.ends_with(".data") && format!("{top}/") != data_prefix) {
            return Err(format!("{name} belongs to another package's folder; refusing the wheel"));
        }
        // Only the wheel's own RECORD (and its signatures) may go unhashed.
        let listed = match record.get(&name) {
            Some(Some(digest)) => Some(digest.clone()),
            Some(None) | None if unhashed.contains(&name) => None,
            Some(None) => return Err(format!("{name} has no checksum in the wheel's RECORD; refusing it")),
            None => return Err(format!("{name} is in the wheel but not in its RECORD; refusing it")),
        };
        seen.insert(name.clone());
        // Where it goes: `<dist>.data/purelib|platlib/...` is the root; scripts, headers and data
        // are not installed (the desk has no command line to put them on).
        let Some(destination) = install_path(&name, data_prefix)? else {
            skipped += 1;
            continue;
        };
        let executable = entry.unix_mode().is_some_and(|mode| mode & 0o100 != 0);
        make_parents(staging, &destination, false)?;
        let mut hashing = HashingReader {
            inner: entry.by_ref(),
            hasher: Sha256::new(),
            count: 0,
            budget: limits.file.min(limits.total.saturating_sub(total)),
        };
        write_regular(&staging.join(&destination), executable, &mut hashing)?;
        total = total.saturating_add(hashing.count);
        if let Some(expected) = listed {
            let actual: String = hashing.hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
            if actual != expected {
                return Err(format!("{name} does not match its checksum in the wheel's RECORD; nothing was installed"));
            }
        }
        files.push(destination);
    }
    if let Some(missing) = record.keys().find(|path| !seen.contains(*path) && !path.ends_with('/')) {
        return Err(format!("the wheel's RECORD lists {missing}, which is not in the wheel; refusing it"));
    }
    Ok(Staged { files, skipped })
}

/// Hashes what it reads and fails (never truncates) once more than `budget` bytes came out.
struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
    count: u64,
    budget: u64,
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let room = usize::try_from(self.budget.saturating_sub(self.count).saturating_add(1)).unwrap_or(usize::MAX);
        let limit = buffer.len().min(room);
        let count = self.inner.read(&mut buffer[..limit])?;
        self.count += count as u64;
        if self.count > self.budget {
            return Err(std::io::Error::other("the wheel unpacks to more than the allowed size"));
        }
        self.hasher.update(&buffer[..count]);
        Ok(count)
    }
}

/// The files an earlier install of `dist` left in `extra` (from its RECORD), and its dist-info folder.
fn earlier_install(extra: &Path, dist: &str) -> Vec<(PathBuf, HashSet<PathBuf>)> {
    let Ok(listing) = fs::read_dir(extra) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in listing.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(base) = name.strip_suffix(".dist-info") else { continue };
        let Some((old_dist, _version)) = base.split_once('-') else { continue };
        let old_data = format!("{base}.data/");
        if normalize(old_dist) != normalize(dist) {
            continue;
        }
        let mut owned = HashSet::new();
        if let Ok(text) = fs::read_to_string(entry.path().join("RECORD")) {
            for line in text.lines() {
                if let Some(path) = split_csv(line).first()
                    && let Ok(Some(relative)) = install_path(path, &old_data)
                {
                    owned.insert(relative);
                }
            }
        }
        found.push((entry.path(), owned));
    }
    found
}

/// Moves the staged files into `extra`, replacing an earlier install of the same distribution and
/// refusing to overwrite anything else.
fn is_owned_target(extra: &Path, relative: &Path, owned: &HashSet<&PathBuf>) -> bool {
    if owned.contains(&relative.to_path_buf()) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(target_meta) = fs::symlink_metadata(extra.join(relative)) {
            let id = (target_meta.dev(), target_meta.ino());
            return owned.iter().any(|path| {
                fs::symlink_metadata(extra.join(path))
                    .is_ok_and(|meta| (meta.dev(), meta.ino()) == id)
            });
        }
        false
    }
    #[cfg(not(unix))]
    {
        let wanted = relative.to_string_lossy();
        owned.iter().any(|path| {
            path.to_string_lossy().eq_ignore_ascii_case(&wanted)
                && fs::symlink_metadata(extra.join(path)).is_ok()
        })
    }
}

fn place(staging: &Path, extra: &Path, files: &[PathBuf], dist: &str) -> Result<(), String> {
    let earlier = earlier_install(extra, dist);
    let owned: HashSet<&PathBuf> = earlier.iter().flat_map(|(_, files)| files.iter()).collect();
    // Every ancestor of every target is checked before anything is removed or moved: a plain
    // file (of another package) where a folder is needed would otherwise fail halfway.
    for file in files {
        let mut ancestor = PathBuf::new();
        let parts: Vec<_> = file.components().collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            ancestor.push(part);
            match fs::symlink_metadata(extra.join(&ancestor)) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) if is_owned_target(extra, &ancestor, &owned) => {}
                Ok(_) => {
                    return Err(format!(
                        "{} is not a folder in the desk packages and belongs to something else; nothing was installed",
                        ancestor.display()
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(format!("{}: {error}", ancestor.display())),
            }
        }
    }
    for file in files {
        let target = extra.join(file);
        if fs::symlink_metadata(&target).is_ok() && !is_owned_target(extra, file, &owned) {
            return Err(format!("{} already exists in the desk packages and belongs to something else; nothing was installed", file.display()));
        }
    }
    for (info, files) in &earlier {
        for file in files {
            let target = extra.join(file);
            if fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_file() || meta.is_symlink()) {
                let _ = fs::remove_file(&target);
            }
        }
        let _ = fs::remove_dir_all(info);
        for file in files {
            let mut parent = file.parent();
            while let Some(dir) = parent.filter(|dir| !dir.as_os_str().is_empty()) {
                if fs::remove_dir(extra.join(dir)).is_err() {
                    break;
                }
                parent = dir.parent();
            }
        }
    }
    for file in files {
        make_parents(extra, file, false)?;
        let target = extra.join(file);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(format!("{} appeared while installing; stopped", file.display()));
        }
        fs::rename(staging.join(file), &target).map_err(|error| format!("{}: {error}", file.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::testing::{env, env_without_network};
    use crate::fetch::testserver::serve_with;
    use std::collections::HashMap;
    use std::io::Write;

    fn b64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let value = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | (*b as u32) << (16 - 8 * i));
            for i in 0..=chunk.len() {
                out.push(ALPHABET[((value >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }

    /// Builds a wheel; `tamper` changes a file's bytes after RECORD was computed.
    fn wheel_bytes(dist: &str, version: &str, files: &[(&str, &[u8])], tamper: Option<&str>, extra_unlisted: &[&str]) -> Vec<u8> {
        let info = format!("{dist}-{version}.dist-info");
        let mut all: Vec<(String, Vec<u8>)> = files.iter().map(|(n, d)| (n.to_string(), d.to_vec())).collect();
        all.push((format!("{info}/METADATA"), format!("Metadata-Version: 2.1\nName: {dist}\nVersion: {version}\nRequires-Dist: requests (>=2)\nRequires-Dist: rich ; extra == 'x'\n").into_bytes()));
        all.push((format!("{info}/WHEEL"), b"Wheel-Version: 1.0\nGenerator: t\nRoot-Is-Purelib: true\nTag: py3-none-any\n".to_vec()));
        let mut record = String::new();
        for (name, data) in &all {
            record.push_str(&format!("{name},sha256={},{}\n", b64(&Sha256::digest(data)), data.len()));
        }
        record.push_str(&format!("{info}/RECORD,,\n"));
        all.push((format!("{info}/RECORD"), record.into_bytes()));
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in &all {
            writer.start_file(name.as_str(), options).unwrap();
            let data = if tamper == Some(name.as_str()) { b"tampered".to_vec() } else { data.clone() };
            writer.write_all(&data).unwrap();
        }
        for name in extra_unlisted {
            writer.start_file(*name, options).unwrap();
            writer.write_all(b"x").unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn setup_home() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let desk = home.path().join("desk");
        fs::create_dir_all(desk.join("bin")).unwrap();
        fs::create_dir_all(desk.join("python/lib/python3.12/site-packages/pinned")).unwrap();
        fs::write(desk.join("python/lib/python3.12/site-packages/pinned/__init__.py"), b"pinned").unwrap();
        fs::create_dir_all(desk.join("python/bin")).unwrap();
        fs::write(desk.join(crate::setup::BUNDLED_PYTHON), b"x").unwrap();
        fs::write(desk.join("bin/desk_tool.py"), b"x").unwrap();
        (home, desk)
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|text| text.to_string()).collect()
    }

    #[test]
    fn a_local_wheel_installs_into_extra_at_airgapped_on_and_pinned_files_stay() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("foo-1.0-py3-none-any.whl");
        fs::write(&wheel, wheel_bytes("foo", "1.0", &[("foo/__init__.py", b"X = 1\n"), ("foo/sub/mod.py", b"Y = 2\n")], None, &[])).unwrap();
        let env = env_without_network(home.path(), true);
        assert_eq!(run_add(&env, &strings(&[wheel.to_str().unwrap()])), 0);
        assert_eq!(fs::read(desk.join("extra/foo/__init__.py")).unwrap(), b"X = 1\n");
        assert!(desk.join("extra/foo/sub/mod.py").is_file());
        assert!(desk.join("extra/foo-1.0.dist-info/RECORD").is_file());
        assert_eq!(fs::read(desk.join("python/lib/python3.12/site-packages/pinned/__init__.py")).unwrap(), b"pinned");
        assert!(!desk.join("extra/.add-staging").exists());
    }

    #[test]
    fn extra_survives_a_setup_unpack() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("foo-1.0-py3-none-any.whl");
        fs::write(&wheel, wheel_bytes("foo", "1.0", &[("foo/__init__.py", b"1")], None, &[])).unwrap();
        let env = env_without_network(home.path(), true);
        assert_eq!(run_add(&env, &strings(&[wheel.to_str().unwrap()])), 0);
        let bundle = tempfile::tempdir().unwrap();
        let bytes = crate::bundle::testing::good_bundle();
        let name = "ragon-desk-x86_64-unknown-linux-gnu.tar.zst";
        fs::write(bundle.path().join(name), &bytes).unwrap();
        fs::write(bundle.path().join("ragon-x86_64-unknown-linux-gnu.sha256sums"), crate::env::testing::sums_line(&bytes, name)).unwrap();
        assert_eq!(crate::setup::run_setup(&env, &strings(&["--from", bundle.path().to_str().unwrap()]), &crate::office::NotYetAvailable), 0);
        assert!(desk.join("extra/foo/__init__.py").is_file());
        assert!(desk.join("extra/foo-1.0.dist-info/RECORD").is_file());
    }

    #[test]
    fn a_tampered_wheel_a_file_outside_record_and_a_path_escape_install_nothing() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("bad-1.0-py3-none-any.whl", wheel_bytes("bad", "1.0", &[("bad/__init__.py", b"1")], Some("bad/__init__.py"), &[])),
            ("unl-1.0-py3-none-any.whl", wheel_bytes("unl", "1.0", &[("unl/__init__.py", b"1")], None, &["unl/extra.py"])),
            ("esc-1.0-py3-none-any.whl", wheel_bytes("esc", "1.0", &[("../escape.py", b"1")], None, &[])),
            ("abs-1.0-py3-none-any.whl", wheel_bytes("abs", "1.0", &[("/abs-escape.py", b"1")], None, &[])),
        ];
        for (name, bytes) in cases {
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            assert_eq!(run_add(&env, &strings(&[path.to_str().unwrap()])), 1, "{name}");
        }
        assert!(!desk.join("extra/bad").exists());
        assert!(!desk.join("escape.py").exists() && !desk.join("extra/escape.py").exists());
        assert!(!Path::new("/abs-escape.py").exists());
        let leftovers: Vec<_> = fs::read_dir(desk.join("extra")).unwrap().flatten().collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn a_wheel_never_overwrites_another_packages_files_but_replaces_its_own_old_version() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        let write = |name: &str, bytes: Vec<u8>| {
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            path
        };
        let v1 = write("foo-1.0-py3-none-any.whl", wheel_bytes("foo", "1.0", &[("foo/__init__.py", b"1"), ("foo/old.py", b"old")], None, &[]));
        let v2 = write("foo-2.0-py3-none-any.whl", wheel_bytes("foo", "2.0", &[("foo/__init__.py", b"2")], None, &[]));
        assert_eq!(run_add(&env, &strings(&[v1.to_str().unwrap()])), 0);
        assert_eq!(run_add(&env, &strings(&[v2.to_str().unwrap()])), 0);
        assert_eq!(fs::read(desk.join("extra/foo/__init__.py")).unwrap(), b"2");
        assert!(!desk.join("extra/foo/old.py").exists());
        assert!(!desk.join("extra/foo-1.0.dist-info").exists());
        assert!(desk.join("extra/foo-2.0.dist-info").is_dir());
        let clash = write("bar-1.0-py3-none-any.whl", wheel_bytes("bar", "1.0", &[("foo/__init__.py", b"mine")], None, &[]));
        assert_eq!(run_add(&env, &strings(&[clash.to_str().unwrap()])), 1);
        assert_eq!(fs::read(desk.join("extra/foo/__init__.py")).unwrap(), b"2");
        assert!(!desk.join("extra/bar-1.0.dist-info").exists());
    }

    #[test]
    fn data_dirs_map_purelib_and_skip_scripts() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dd-1.0-py3-none-any.whl");
        fs::write(&path, wheel_bytes("dd", "1.0", &[("dd-1.0.data/purelib/dd/__init__.py", b"1"), ("dd-1.0.data/scripts/run", b"#!x")], None, &[])).unwrap();
        assert_eq!(run_add(&env_without_network(home.path(), true), &strings(&[path.to_str().unwrap()])), 0);
        assert!(desk.join("extra/dd/__init__.py").is_file());
        assert!(!desk.join("extra/run").exists());
    }

    /// A wheel with exactly these entries, no RECORD built for it (the test writes its own).
    fn raw_wheel(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn add_wheel(env: &Env, dir: &Path, name: &str, bytes: Vec<u8>) -> i32 {
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        run_add(env, &strings(&[path.to_str().unwrap()]))
    }

    #[test]
    fn local_wheel_filename_and_metadata_casing_are_consistent() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        let name = "Example_Pkg-1.0-py3-none-any";
        let files = [("example_pkg-1.0.data/purelib/example_pkg.py", &b"fixture"[..])];
        let wheel = wheel_bytes("example_pkg", "1.0", &files, None, &[]);
        for suffix in ["WHL", "whl"] {
            assert_eq!(add_wheel(&env, dir.path(), &format!("{name}.{suffix}"), wheel.clone()), 0);
        }
        assert_eq!(fs::read(desk.join("extra/example_pkg.py")).unwrap(), b"fixture");
        let ambiguous = wheel_bytes(
            "example_pkg",
            "1.0",
            &[("Example_Pkg-1.0.dist-info/WHEEL", b"Wheel-Version: 1.0")],
            None,
            &[],
        );
        assert_eq!(add_wheel(&env, dir.path(), &format!("{name}.whl"), ambiguous), 1);
        assert_eq!(add_wheel(&env, dir.path(), &format!("{name}.whl"), wheel_bytes("another", "1.0", &[], None, &[])), 1);
    }

    #[test]
    fn a_wheel_cannot_carry_another_packages_metadata_or_unhashed_files() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        let hostile: Vec<(&str, Vec<u8>)> = vec![
            ("a-1.0-py3-none-any.whl", wheel_bytes("a", "1.0", &[("a/__init__.py", b"1")], None, &["victim-2.0.dist-info/RECORD"])),
            ("b-1.0-py3-none-any.whl", wheel_bytes("b", "1.0", &[("victim-2.0.dist-info/RECORD", b"x,,\n")], None, &[])),
            ("c-1.0-py3-none-any.whl", wheel_bytes("c", "1.0", &[("other-1.0.data/purelib/c.py", b"1")], None, &[])),
            ("d-1.0-py3-none-any.whl", wheel_bytes("d", "1.0", &[("victim-2.0.dist-info/RECORD.jws", b"1")], None, &[])),
            ("e-1.0-py3-none-any.whl", wheel_bytes("e", "1.0", &[("e\\evil.py", b"1")], None, &[])),
        ];
        for (name, bytes) in hostile {
            assert_eq!(add_wheel(&env, dir.path(), name, bytes), 1, "{name}");
        }
        // A file listed with an empty digest in RECORD is not exempt from the check.
        let info = "f-1.0.dist-info";
        let record = format!("f/__init__.py,,\n{info}/METADATA,,\n{info}/WHEEL,,\n{info}/RECORD,,\n");
        let bytes = raw_wheel(&[
            ("f/__init__.py", b"1"),
            ("f-1.0.dist-info/METADATA", b"Metadata-Version: 2.1\nName: f\nVersion: 1.0\n"),
            ("f-1.0.dist-info/WHEEL", b"Wheel-Version: 1.0\n"),
            ("f-1.0.dist-info/RECORD", record.as_bytes()),
        ]);
        assert_eq!(add_wheel(&env, dir.path(), "f-1.0-py3-none-any.whl", bytes), 1);
        let leftovers: Vec<_> = fs::read_dir(desk.join("extra")).unwrap().flatten().collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// Sets every central-directory "uncompressed size" of a stored-entries zip to 1.
    fn lie_about_sizes(mut bytes: Vec<u8>) -> Vec<u8> {
        let mut at = 0;
        while let Some(found) = bytes[at..].windows(4).position(|window| window == b"PK\x01\x02") {
            let start = at + found;
            bytes[start + 24..start + 28].copy_from_slice(&1u32.to_le_bytes());
            at = start + 4;
        }
        bytes
    }

    #[test]
    fn the_decompressed_bytes_are_counted_not_the_sizes_the_wheel_claims() {
        let (_home, _desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let big = vec![b'x'; 4000];
        let honest = wheel_bytes("big", "1.0", &[("big/data.bin", &big)], None, &[]);
        let path = dir.path().join("big-1.0-py3-none-any.whl");
        let limits = WheelLimits { file: 1000, total: 1_000_000 };
        for (label, bytes) in [("honest", honest.clone()), ("lied", lie_about_sizes(honest.clone()))] {
            fs::write(&path, bytes).unwrap();
            let extra = tempfile::tempdir().unwrap();
            let error = install_wheel_limited(&path, extra.path(), None, limits).unwrap_err();
            assert!(error.contains("allowed size"), "{label}: {error}");
            let leftovers: Vec<_> = fs::read_dir(extra.path()).unwrap().flatten().collect();
            assert!(leftovers.is_empty(), "{label}: {leftovers:?}");
        }
        // The whole wheel counts too, over many small files.
        let parts: Vec<(String, Vec<u8>)> = (0..4).map(|n| (format!("many/f{n}.bin"), vec![b'y'; 600])).collect();
        let list: Vec<(&str, &[u8])> = parts.iter().map(|(n, d)| (n.as_str(), d.as_slice())).collect();
        fs::write(&path, wheel_bytes("big", "1.0", &list, None, &[])).unwrap();
        let extra = tempfile::tempdir().unwrap();
        let limits = WheelLimits { file: 1000, total: 1500 };
        assert!(install_wheel_limited(&path, extra.path(), None, limits).unwrap_err().contains("allowed size"));
        // The same wheel is fine within its limits, and an honest 4000-byte file passes a big cap.
        let extra = tempfile::tempdir().unwrap();
        install_wheel_limited(&path, extra.path(), None, WHEEL_LIMITS).unwrap();
        assert!(extra.path().join("many/f3.bin").is_file());
    }

    #[test]
    fn a_plain_http_download_address_from_an_https_index_is_refused() {
        struct Stub(std::sync::Mutex<Vec<String>>);
        impl fetch::Fetcher for Stub {
            fn fetch(&self, url: &str, out: &mut (dyn Write + Send), _limit: u64) -> Result<Fetched, String> {
                self.0.lock().unwrap().push(url.to_string());
                let digest = "a".repeat(64);
                let page = format!(
                    r#"{{"urls":[{{"filename":"foo-1.0-py3-none-any.whl","url":"http://127.0.0.1:9/foo.whl","packagetype":"bdist_wheel","digests":{{"sha256":"{digest}"}}}}]}}"#
                );
                out.write_all(page.as_bytes()).map_err(|error| error.to_string())?;
                Ok(Fetched::Done { sha256: digest, bytes: 0 })
            }
        }
        let (home, _desk) = setup_home();
        let mut env = env_without_network(home.path(), false);
        env.fetcher = Box::new(Stub(Default::default()));
        env.index_base = "https://index.example/pypi".to_string();
        assert_eq!(run_add(&env, &strings(&["foo"])), 1);
        let into = tempfile::tempdir().unwrap();
        let error = fetch_from_index(&env, "foo", None, into.path()).unwrap_err();
        assert!(error.contains("not allowed"), "{error}");
        // From a loopback http index the same address is accepted.
        env.index_base = "http://127.0.0.1:9/pypi".to_string();
        fetch_from_index(&env, "foo", None, into.path()).unwrap();
    }

    #[test]
    fn a_data_purelib_wheel_upgrades_and_reinstalls_cleanly() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        let v1 = wheel_bytes("dd", "1.0", &[("dd-1.0.data/purelib/dd/__init__.py", b"1"), ("dd-1.0.data/purelib/dd/old.py", b"o")], None, &[]);
        let v2 = wheel_bytes("dd", "2.0", &[("dd-2.0.data/purelib/dd/__init__.py", b"2")], None, &[]);
        assert_eq!(add_wheel(&env, dir.path(), "dd-1.0-py3-none-any.whl", v1.clone()), 0);
        assert_eq!(add_wheel(&env, dir.path(), "dd-1.0-py3-none-any.whl", v1), 0, "re-adding the same wheel");
        assert_eq!(add_wheel(&env, dir.path(), "dd-2.0-py3-none-any.whl", v2), 0, "upgrading");
        assert_eq!(fs::read(desk.join("extra/dd/__init__.py")).unwrap(), b"2");
        assert!(!desk.join("extra/dd/old.py").exists());
        assert!(!desk.join("extra/dd-1.0.dist-info").exists());
    }

    #[test]
    fn a_file_where_a_folder_is_needed_stops_before_anything_is_removed() {
        let (home, desk) = setup_home();
        let dir = tempfile::tempdir().unwrap();
        let env = env_without_network(home.path(), true);
        assert_eq!(add_wheel(&env, dir.path(), "a-1.0-py3-none-any.whl", wheel_bytes("a", "1.0", &[("x.py", b"mine")], None, &[])), 0);
        assert_eq!(add_wheel(&env, dir.path(), "b-1.0-py3-none-any.whl", wheel_bytes("b", "1.0", &[("b/mod.py", b"b1")], None, &[])), 0);
        let upgrade = wheel_bytes("b", "2.0", &[("b/mod.py", b"b2"), ("x.py/inner.py", b"boom")], None, &[]);
        assert_eq!(add_wheel(&env, dir.path(), "b-2.0-py3-none-any.whl", upgrade), 1);
        assert_eq!(fs::read(desk.join("extra/x.py")).unwrap(), b"mine");
        assert_eq!(fs::read(desk.join("extra/b/mod.py")).unwrap(), b"b1", "the old b was not touched");
        assert!(desk.join("extra/b-1.0.dist-info/RECORD").is_file());
        assert!(!desk.join("extra/b-2.0.dist-info").exists());
        assert!(!desk.join("extra/.add-staging").exists());
    }

    #[test]
    fn package_names_are_refused_at_airgapped_on_without_the_network() {
        let (home, desk) = setup_home();
        let env = env_without_network(home.path(), true);
        assert_eq!(run_add(&env, &strings(&["pandas"])), 2);
        assert_eq!(run_add(&env, &strings(&["pandas==2.0"])), 2);
        assert_eq!(run_add(&env, &strings(&["./missing.whl"])), 2);
        assert_eq!(run_add(&env, &strings(&["--index-url=https://x", "pandas"])), 2);
        assert_eq!(run_add(&env, &strings(&["pandas[extra]"])), 2);
        assert_eq!(run_add(&env, &strings(&["https://example.com/x.zip"])), 2);
        assert_eq!(run_add(&env, &[]), 2);
        assert!(fs::read_dir(desk.join("extra")).map(|mut d| d.next().is_none()).unwrap_or(true));
    }

    #[test]
    fn add_needs_the_desk_tools() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(run_add(&env_without_network(home.path(), true), &strings(&["x-1-py3-none-any.whl"])), 2);
    }

    #[test]
    fn at_airgapped_off_a_name_resolves_to_a_checked_pure_wheel() {
        let (home, desk) = setup_home();
        let wheel = wheel_bytes("foo", "1.0", &[("foo/__init__.py", b"1")], None, &[]);
        let page = |base: &str, digest: &str, filename: &str| {
            format!(
                r#"{{"urls":[{{"filename":"foo-1.0.tar.gz","url":"{base}/files/sdist","packagetype":"sdist","digests":{{"sha256":"{digest}"}}}},{{"filename":"{filename}","url":"{base}/files/{filename}","packagetype":"bdist_wheel","digests":{{"sha256":"{digest}"}}}}]}}"#
            )
        };
        let digest = fetch::sha256_hex(&wheel);
        let server = serve_with(|base| {
            let mut pages = HashMap::new();
            pages.insert("/files/foo-1.0-py3-none-any.whl".to_string(), wheel.clone());
            pages.insert("/pypi/foo/json".to_string(), page(base, &digest, "foo-1.0-py3-none-any.whl").into_bytes());
            pages.insert("/pypi/foo/1.0/json".to_string(), page(base, &digest, "foo-1.0-py3-none-any.whl").into_bytes());
            pages.insert("/pypi/evil/json".to_string(), page(base, &"0".repeat(64), "evil-1.0-py3-none-any.whl").into_bytes());
            pages.insert("/files/evil-1.0-py3-none-any.whl".to_string(), wheel.clone());
            pages.insert("/pypi/native/json".to_string(), page(base, &digest, "native-1.0-cp312-cp312-manylinux_2_28_x86_64.whl").into_bytes());
            pages
        });
        let env = env(home.path(), false, &server.base);
        assert_eq!(run_add(&env, &strings(&["foo"])), 0);
        assert!(desk.join("extra/foo/__init__.py").is_file());
        assert_eq!(run_add(&env, &strings(&["foo==1.0"])), 0);
        // Digest mismatch, a platform wheel and an unknown name install nothing.
        assert_eq!(run_add(&env, &strings(&["evil"])), 1);
        assert_eq!(run_add(&env, &strings(&["native"])), 1);
        assert_eq!(run_add(&env, &strings(&["nothere"])), 1);
        assert!(!desk.join("extra/evil").exists());
        assert!(!desk.join("extra/.add-download").exists());
    }

    #[test]
    fn wheel_upgrade_allows_case_renamed_owned_files_and_refuses_other_packages() {
        let dir = tempfile::tempdir().unwrap();
        let extra = dir.path().join("extra");
        fs::create_dir_all(&extra).unwrap();

        let whl_v1 = dir.path().join("pkg_a-1.0.0-py3-none-any.whl");
        fs::write(&whl_v1, wheel_bytes("pkg_a", "1.0.0", &[("shared/Helper.py", b"v = 1\n")], None, &[])).unwrap();
        install_wheel(&whl_v1, &extra, Some("pkg_a")).unwrap();

        if extra.join("shared/helper.py").exists() {
            let other = dir.path().join("pkg_b-1.0.0-py3-none-any.whl");
            fs::write(&other, wheel_bytes("pkg_b", "1.0.0", &[("shared/helper.py", b"v = 9\n")], None, &[])).unwrap();
            assert!(install_wheel(&other, &extra, Some("pkg_b")).is_err());
            assert_eq!(fs::read(extra.join("shared/Helper.py")).unwrap(), b"v = 1\n");
        }

        let whl_v2 = dir.path().join("pkg_a-2.0.0-py3-none-any.whl");
        fs::write(&whl_v2, wheel_bytes("pkg_a", "2.0.0", &[("shared/helper.py", b"v = 2\n")], None, &[])).unwrap();
        install_wheel(&whl_v2, &extra, Some("pkg_a")).unwrap();
        assert_eq!(fs::read(extra.join("shared/helper.py")).unwrap(), b"v = 2\n");
    }

    #[test]
    fn requirements_parse_strictly() {
        assert_eq!(parse_requirement("numpy"), Some(("numpy".into(), None)));
        assert_eq!(parse_requirement("a.b-c_d==1.0.post1"), Some(("a.b-c_d".into(), Some("1.0.post1".into()))));
        for bad in ["", "-x", "x y", "x>=1", "x[y]", "x==", "../x", "x/y", "x;y", "http://x"] {
            assert_eq!(parse_requirement(bad), None, "{bad}");
        }
        assert_eq!(b64_to_hex("AQID").as_deref(), Some("010203"));
        assert_eq!(b64(&[1, 2, 3, 250]), "AQID-g");
        assert_eq!(b64_to_hex("AQID-g").as_deref(), Some("010203fa"));
    }

    #[test]
    fn names_compare_by_pep_503_and_only_any_platform_python_3_wheels_are_pure() {
        assert_eq!(normalize("Foo_Bar.baz"), "foo-bar-baz");
        assert_eq!(normalize("a--b__c..d-_."), "a-b-c-d-");
        assert_eq!(normalize("Ünï"), "ünï");
        assert_eq!(normalize(""), "");
        assert!(is_pure_python("pkg-1.0-py3-none-any.whl"));
        assert!(is_pure_python("pkg-1.0-py2.py3-none-any.whl"));
        assert!(is_pure_python("pkg-1.0-cp3.py312-none-any.whl"));
        assert!(!is_pure_python("pkg-1.0-py3-none-manylinux1_x86_64.whl"));
        assert!(!is_pure_python("pkg-1.0-cp312-cp312-any.whl"));
        assert!(!is_pure_python("pkg-1.0-py3-abi3-any.whl"));
        assert!(!is_pure_python("pkg-1.0-py2-none-any.whl"));
        assert!(!is_pure_python("pkg.whl"));
        assert!(!is_pure_python("none-any.whl"));
    }

    #[test]
    fn headers_stop_at_the_first_blank_line_and_return_the_first_value() {
        let text = "Name: a\nVersion:  1.0 \nName: b\n\nName: body\nSummary: x\n";
        assert_eq!(header(text, "Name").as_deref(), Some("a"));
        assert_eq!(header(text, "Version").as_deref(), Some("1.0"));
        assert_eq!(header(text, "Summary"), None);
        assert_eq!(header(text, "Nam"), None, "a key is whole, followed by a colon");
        assert_eq!(header("", "Name"), None);
    }

    #[test]
    fn record_lines_split_on_quoted_commas_and_are_checked_strictly() {
        assert_eq!(split_csv("a,b,c"), ["a", "b", "c"]);
        assert_eq!(split_csv(r#""a,b",x,"say ""hi""""#), ["a,b", "x", r#"say "hi""#]);
        assert_eq!(split_csv("p,,"), ["p", "", ""]);
        assert_eq!(split_csv(""), [""]);

        let ok = parse_record("a.py,sha256=AQID,3\n\n  \nd/RECORD,,\n").unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok["a.py"].as_deref(), Some("010203"));
        assert_eq!(ok["d/RECORD"], None);
        let quoted = parse_record("\"a,b.py\",sha256=AQID,3\n").unwrap();
        assert!(quoted.contains_key("a,b.py"));

        let err = |text: &str| parse_record(text).unwrap_err();
        assert!(err("only-a-path\n").contains("malformed"));
        assert!(err("a.py,nohashsign,3\n").contains("malformed"));
        assert!(err("a.py,md5=AQID,3\n").contains("md5") && err("a.py,md5=AQID,3\n").contains("only sha256"));
        assert!(err("a.py,sha256=A*B,3\n").contains("unreadable digest"));
        assert!(err("a.py,sha256=AQID,3\na.py,sha256=AQID,3\n").contains("twice"));
    }
}
