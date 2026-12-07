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
    if !root.join("bin").is_dir() {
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
    if spec.to_ascii_lowercase().ends_with(".whl") {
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

/// Verifies and installs one wheel into `extra`; returns what to tell the user.
pub fn install_wheel(wheel: &Path, extra: &Path, expected_name: Option<&str>) -> Result<String, String> {
    let stem = wheel
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .and_then(|name| name.strip_suffix(".whl").map(str::to_string))
        .ok_or("that is not a wheel file name")?;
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
    let dist_info = format!("{dist}-{version}.dist-info");
    let data_prefix = format!("{dist}-{version}.data/");
    let read_text = |archive: &mut zip::ZipArchive<fs::File>, name: &str| -> Result<String, String> {
        let mut file = archive.by_name(name).map_err(|_| format!("the wheel has no {name}"))?;
        let mut text = String::new();
        file.by_ref().take(MAX_SMALL_BYTES).read_to_string(&mut text).map_err(|error| format!("{name}: {error}"))?;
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
    let staged = unpack_wheel(&mut archive, &staging, &data_prefix, &record);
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

fn unpack_wheel(
    archive: &mut zip::ZipArchive<fs::File>,
    staging: &Path,
    data_prefix: &str,
    record: &Record,
) -> Result<Staged, String> {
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
        let relative = safe_relative(Path::new(&name))?.ok_or("the wheel has an empty file name")?;
        if name.starts_with('/') || name.contains("//") {
            return Err(format!("unsafe path in the wheel: {name}"));
        }
        let is_record = name.ends_with(".dist-info/RECORD");
        let listed = match record.get(&name) {
            Some(digest) => digest.clone(),
            None if is_record => None,
            None if name.ends_with(".dist-info/RECORD.jws") || name.ends_with(".dist-info/RECORD.p7s") => None,
            None => return Err(format!("{name} is in the wheel but not in its RECORD; refusing it")),
        };
        seen.insert(name.clone());
        total = total.saturating_add(entry.size());
        if entry.size() > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
            return Err("the wheel unpacks to more than the allowed size".to_string());
        }
        // Where it goes: `<dist>.data/purelib|platlib/...` is the root; scripts, headers and data
        // are not installed (the desk has no command line to put them on).
        let destination = match name.strip_prefix(data_prefix) {
            Some(rest) => match rest.split_once('/') {
                Some(("purelib" | "platlib", inner)) => safe_relative(Path::new(inner))?.ok_or("empty path in the wheel")?,
                _ => {
                    skipped += 1;
                    continue;
                }
            },
            None => relative,
        };
        let executable = entry.unix_mode().is_some_and(|mode| mode & 0o100 != 0);
        make_parents(staging, &destination, false)?;
        let mut hashing = HashingReader {
            inner: entry.by_ref().take(MAX_FILE_BYTES),
            hasher: Sha256::new(),
        };
        write_regular(&staging.join(&destination), executable, &mut hashing)?;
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

struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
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
        if normalize(old_dist) != normalize(dist) {
            continue;
        }
        let mut owned = HashSet::new();
        if let Ok(text) = fs::read_to_string(entry.path().join("RECORD")) {
            for line in text.lines() {
                if let Some(path) = split_csv(line).first()
                    && let Ok(Some(relative)) = safe_relative(Path::new(path))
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
fn place(staging: &Path, extra: &Path, files: &[PathBuf], dist: &str) -> Result<(), String> {
    let earlier = earlier_install(extra, dist);
    let owned: HashSet<&PathBuf> = earlier.iter().flat_map(|(_, files)| files.iter()).collect();
    for file in files {
        let target = extra.join(file);
        if fs::symlink_metadata(&target).is_ok() && !owned.contains(file) {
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
}
