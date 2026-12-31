//! Downloads per agent target (`BU18`, §§4.6, 7.1, 7.4).
//!
//! A download is handled where the response arrives, per target: the tab's `Fetch` interception
//! pauses the response of a navigation, and this module decides whether it is a download, whether
//! the policy lets it through, and where its body may be saved. The browser's own download
//! setting is never changed in the user's browser (the clean browser, which Ragon owns, is told
//! to refuse every download of its own). Allowed bytes land only in `~/Downloads/Ragon/`, a
//! `0700` directory opened without following symlinks, as `0600` regular files created
//! exclusively. A denied download is cancelled before a byte is read, so nothing stays on disk.

use crate::config::{Access, BrowserConfig};
use crate::origins::{ValidatedUrl, validate_navigation_url};
use crate::policy::{CategoryPolicy, MutationPolicy};
use rustix::fs::AtFlags;
use rustix::fs::{
    Dir, FileType, Mode, OFlags, RenameFlags, fchmod, fstat, linkat, mkdirat, openat, renameat_with, statat,
    unlinkat,
};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most bytes one download may save.
pub const MAX_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024;

/// Collision suffixes tried before giving up on a name.
const MAX_COLLISIONS: u32 = 999;

/// Longest saved file name, in bytes.
const MAX_NAME_BYTES: usize = 120;

/// Refusal when no gate can answer for a download.
pub const DOWNLOAD_NEEDS_APPROVAL: &str = "download refused: needs approval; nothing was saved";

/// Refusal when the policy forbids downloads.
pub const DOWNLOAD_BLOCKED_BY_POLICY: &str = "download refused: blocked by browser policy";

/// What the gate shows and what the saver uses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadInfo {
    pub url: String,
    /// Already sanitised: no separators, no control characters, no leading dot.
    pub filename: String,
    pub mime: Option<String>,
    pub size: Option<u64>,
}

impl DownloadInfo {
    pub fn from_response(url: &str, headers: &[(String, String)]) -> Self {
        let header = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        let raw_name = headers
            .iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case("content-disposition"))
            .find_map(|(_, value)| filename_from_disposition(value))
            .or_else(|| url_filename(url))
            .unwrap_or_default();
        Self {
            url: url.to_owned(),
            filename: sanitize_filename(&raw_name),
            mime: header("content-type")
                .map(|value| {
                    value
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase()
                })
                .filter(|value| !value.is_empty()),
            size: header("content-length").and_then(|value| value.trim().parse().ok()),
        }
    }
}

/// What the policy decides about one download before anyone is asked.
#[derive(Debug, Eq, PartialEq)]
pub enum DownloadVerdict {
    /// An explicit `origins."<o>".downloads = "allow"` rule.
    Allow,
    /// Ask the user.
    Ask(crate::config::OriginPolicy),
    Deny(&'static str),
}

/// Resolve the precedence for a download from `origin`: `/airgapped on`, then the managed and
/// user `policy.toml` `download` key (a `deny` in either wins, §7.4), then
/// `origins."<o>".downloads` with the managed requirements winning over the user's config, then
/// the default, `ask`.
pub fn evaluate(
    codex_home: &Path,
    requirements_file: &Path,
    airgapped: bool,
    target: &ValidatedUrl,
) -> DownloadVerdict {
    if airgapped && !target.allowed_when_airgapped() {
        return DownloadVerdict::Deny(
            "download refused: airgapped mode is on, so nothing is fetched from another site",
        );
    }
    let Ok(config) = BrowserConfig::load(codex_home, requirements_file) else {
        return DownloadVerdict::Deny("download refused: could not read browser configuration");
    };
    if !config.enabled() {
        return DownloadVerdict::Deny("download refused: browser use is disabled");
    }
    if MutationPolicy::load(codex_home, requirements_file).download() == CategoryPolicy::Deny {
        return DownloadVerdict::Deny(DOWNLOAD_BLOCKED_BY_POLICY);
    }
    let policy = config.origin_policy(target.frame_origin());
    match policy.downloads {
        Some(Access::Deny) => DownloadVerdict::Deny(DOWNLOAD_BLOCKED_BY_POLICY),
        Some(Access::Allow) => DownloadVerdict::Allow,
        None => DownloadVerdict::Ask(policy),
    }
}

/// Whether a navigation response is one the browser would save instead of showing.
pub fn is_download_response(status: u64, headers: &[(String, String)]) -> bool {
    if (300..400).contains(&status) || status == 204 || status == 205 || status >= 400 {
        return false;
    }
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_ascii_lowercase())
    };
    // Every `Content-Disposition` header counts, not only the first: one saving header is
    // enough. A type other than `inline` that carries a file name is saved too (RFC 6266 §4.2).
    for (_, value) in headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("content-disposition"))
    {
        let lowered = value.trim().to_ascii_lowercase();
        let parts = split_params(&lowered);
        let kind = parts.first().map_or("", |kind| kind.trim());
        if kind == "attachment" {
            return true;
        }
        let names_a_file = parts.iter().skip(1).any(|part| {
            part.split_once('=')
                .is_some_and(|(key, _)| matches!(key.trim(), "filename" | "filename*"))
        });
        if kind != "inline" && names_a_file {
            return true;
        }
    }
    let Some(content_type) = header("content-type") else {
        return false;
    };
    let mime = content_type.split(';').next().unwrap_or_default().trim();
    if mime == "binary/octet-stream" {
        return true;
    }
    let Some(("application", subtype)) = mime.split_once('/') else {
        return false;
    };
    !(matches!(
        subtype,
        "json"
            | "xml"
            | "xhtml+xml"
            | "javascript"
            | "x-javascript"
            | "ecmascript"
            | "ld+json"
            | "pdf"
            | "wasm"
            | "x-www-form-urlencoded"
            | "rss+xml"
            | "atom+xml"
    ) || subtype.ends_with("+json")
        || subtype.ends_with("+xml"))
}

/// The `filename` of a `Content-Disposition` value, `filename*` first.
pub fn filename_from_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in split_params(value).into_iter().skip(1) {
        let Some((key, raw)) = part.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let raw = raw.trim();
        if key == "filename*" {
            let rest = raw.split_once("''").map_or(raw, |(_, rest)| rest);
            extended = Some(percent_decode(rest.trim_matches('"')));
        } else if key == "filename" {
            plain = Some(raw.trim_matches('"').to_owned());
        }
    }
    extended.or(plain).filter(|name| !name.is_empty())
}

fn split_params(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (index, ch) in value.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

fn url_filename(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let last = parsed.path_segments()?.next_back()?;
    (!last.is_empty()).then(|| percent_decode(last))
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = raw.get(index + 1..index + 3)
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

const RISKY_EXTENSIONS: &[&str] = &[
    "exe", "bat", "cmd", "com", "scr", "msi", "ps1", "vbs", "js", "jse", "wsf", "jar", "sh",
    "command", "app", "dmg", "pkg", "lnk", "desktop", "appimage", "run", "bin", "dll", "reg",
    "hta", "cpl", "html", "htm", "xhtml", "svg", "mhtml", "py", "pl", "rb", "bash", "zsh", "deb",
    "rpm", "webloc", "url", "workflow", "scpt", "pyw", "mjs", "cjs", "php", "pif", "chm", "iso",
    "appx", "msix", "apk", "terminal", "action", "tool", "ksh", "csh", "fish", "xpi", "crx",
    "vbe", "wsh", "ps1xml", "psm1", "jnlp", "gadget", "mht", "swf", "settingcontent-ms",
    "library-ms", "scf", "slk", "pyc", "lua", "ps2",
];

/// A file name that is safe to create inside the download directory: the last path component
/// only, no control or reserved characters, no leading dots, no `..`, bounded length, and a
/// `.download` suffix on an executable type so a saved file never runs by name.
pub fn sanitize_filename(raw: &str) -> String {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let mut name = cleaned.trim().trim_start_matches('.').to_owned();
    while name.contains("..") {
        name = name.replace("..", ".");
    }
    let name = name.trim_end_matches(['.', ' ']).to_owned();
    let mut name = truncate_name(&name, MAX_NAME_BYTES);
    if name.is_empty() {
        name = "download".to_owned();
    }
    let risky = name
        .rsplit_once('.')
        .is_some_and(|(_, ext)| RISKY_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()));
    if risky {
        name.push_str(".download");
    }
    name
}

fn truncate_name(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if ext.len() <= 16 => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    let budget = max.saturating_sub(ext.len());
    let mut end = budget.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ext}", &stem[..end])
}

fn private_dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// A directory component that must belong to this account or root and that others cannot
/// write to (a sticky directory such as `/tmp` is fine: nobody else can swap our entries).
fn trusted(fd: OwnedFd) -> io::Result<OwnedFd> {
    let stat = fstat(&fd)?;
    // SAFETY: geteuid has no arguments or preconditions.
    let me = unsafe { libc::geteuid() };
    let mode = stat.st_mode as u32;
    if (stat.st_uid != 0 && stat.st_uid != me) || (mode & 0o002 != 0 && mode & 0o1000 == 0) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the download path must be owned by this account and not writable by others",
        ));
    }
    Ok(fd)
}

/// Open `home` from the root down, component by component, never through a symlink, each
/// directory trusted.
fn open_home(home: &Path) -> io::Result<OwnedFd> {
    use std::path::Component;
    let home = std::path::absolute(home)?;
    let mut dir = trusted(openat(
        rustix::fs::CWD,
        "/",
        private_dir_flags(),
        Mode::empty(),
    )?)?;
    for component in home.components() {
        let name = match component {
            Component::RootDir | Component::CurDir => continue,
            Component::Normal(name) => name,
            _ => return Err(symlink_refused("the home directory")),
        };
        dir = match openat(&dir, name, private_dir_flags(), Mode::empty()) {
            Ok(child) => trusted(child)?,
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(symlink_refused("the home directory")),
            Err(err) => return Err(err.into()),
        };
    }
    Ok(dir)
}

fn symlink_refused(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{what} must not be a symlink"),
    )
}

/// Open `name` below `parent` without following a symlink, creating it `mode` when missing.
fn open_component(parent: &OwnedFd, name: &str, mode: u32) -> io::Result<OwnedFd> {
    match openat(parent, name, private_dir_flags(), Mode::empty()) {
        Ok(fd) => Ok(fd),
        Err(Errno::NOENT) => {
            match mkdirat(parent, name, Mode::from_bits_truncate(mode as _)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(err) => return Err(err.into()),
            }
            openat(parent, name, private_dir_flags(), Mode::empty()).map_err(|err| match err {
                Errno::LOOP | Errno::NOTDIR => symlink_refused(name),
                other => other.into(),
            })
        }
        Err(Errno::LOOP | Errno::NOTDIR) => Err(symlink_refused(name)),
        Err(err) => Err(err.into()),
    }
}

/// Open or create `home/Downloads/Ragon`, component by component and never through a symlink:
/// every directory down from the root, `home` and `Downloads` included, must be owned by this
/// account or root and not writable by others; `Ragon` is ours, created `0700`.
fn open_ragon_dir(home: &Path) -> io::Result<OwnedFd> {
    let home_fd = open_home(home)?;
    let downloads = trusted(open_component(&home_fd, "Downloads", 0o755)?)?;
    let ragon = open_component(&downloads, "Ragon", 0o700)?;
    let stat = fstat(&ragon)?;
    // SAFETY: geteuid has no arguments or preconditions.
    if stat.st_uid != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Downloads/Ragon must be owned by the current account",
        ));
    }
    fchmod(&ragon, Mode::from_bits_truncate(0o700))?;
    Ok(ragon)
}

/// A staging file unwritten for this long is one an ended process left: a download gives up after
/// two minutes.
const STALE_STAGE: Duration = Duration::from_secs(60 * 60);

fn is_stage_name(name: &str) -> bool {
    name.strip_prefix(".ragon-download-")
        .and_then(|rest| rest.strip_suffix(".partial"))
        .is_some_and(|hex| hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Remove the staging files that no `Drop` removed, because the process was killed or the machine
/// stopped. A file that cannot be read or removed stays for the next download.
fn sweep_stale_stages(dir: &OwnedFd) {
    let Ok(entries) = Dir::read_from(dir) else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(STALE_STAGE)
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    let Some(cutoff) = cutoff.and_then(|since| i64::try_from(since.as_secs()).ok()) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if !is_stage_name(name) {
            continue;
        }
        let Ok(stat) = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        // The type of `st_mtime` differs between targets.
        #[allow(clippy::unnecessary_cast)]
        let modified = stat.st_mtime as i64;
        if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && modified < cutoff {
            let _ = unlinkat(dir, name, AtFlags::empty());
        }
    }
}

fn candidate(name: &str, attempt: u32) -> String {
    if attempt == 0 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({attempt}).{ext}"),
        _ => format!("{name} ({attempt})"),
    }
}

/// A private staging file in `home/Downloads/Ragon`. Only a finished download gets its
/// final name, without replacing an existing entry or following a symlink.
pub struct DownloadSink {
    dir: OwnedFd,
    name: String,
    stage: String,
    file: File,
    path: PathBuf,
    written: usize,
}

impl DownloadSink {
    pub fn create(home: &Path, filename: &str) -> io::Result<Self> {
        let dir = open_ragon_dir(home)?;
        sweep_stale_stages(&dir);
        let name = sanitize_filename(filename);
        let suffix = u128::from_ne_bytes(crate::websocket::random_bytes()?);
        let stage = format!(".ragon-download-{suffix:032x}.partial");
        let path = std::path::absolute(home)?
            .join("Downloads")
            .join("Ragon")
            .join(&stage);
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = openat(&dir, stage.as_str(), flags, Mode::from_bits_truncate(0o600))?;
        Ok(Self {
            dir,
            name,
            stage,
            file: File::from(fd),
            path,
            written: 0,
        })
    }

    /// Append `bytes`; past [`MAX_DOWNLOAD_BYTES`] it fails and the caller discards the file.
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.written.saturating_add(bytes.len()) > MAX_DOWNLOAD_BYTES {
            return Err(io::Error::other("the download is too large"));
        }
        self.file.write_all(bytes)?;
        self.written += bytes.len();
        Ok(())
    }

    /// Flush to disk, then publish under the first available name.
    pub fn finish(self) -> io::Result<PathBuf> {
        self.finish_with(
            |dir, from, to| renameat_with(dir, from, dir, to, RenameFlags::NOREPLACE),
            |dir, from, to| linkat(dir, from, dir, to, AtFlags::empty()),
        )
    }

    /// [`Self::finish`] with the two ways of naming a file passed in, for the filesystems
    /// that refuse them.
    fn finish_with(
        self,
        rename_new: impl Fn(&OwnedFd, &str, &str) -> Result<(), Errno>,
        link: impl Fn(&OwnedFd, &str, &str) -> Result<(), Errno>,
    ) -> io::Result<PathBuf> {
        self.file.sync_all()?;
        for attempt in 0..=MAX_COLLISIONS {
            let name = candidate(&self.name, attempt);
            match rename_new(&self.dir, &self.stage, &name) {
                Ok(()) => return Ok(self.path.with_file_name(name)),
                Err(Errno::EXIST) => continue,
                // NFS, SMB and exFAT can lack rename flags. (`NOTSUP` and `OPNOTSUPP` are one
                // number on Linux and two on macOS.)
                Err(err) if [Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS].contains(&err) => {}
                Err(err) => return Err(err.into()),
            }
            // A hard link never replaces either; `drop` then removes the staging name.
            match link(&self.dir, &self.stage, &name) {
                Ok(()) => return Ok(self.path.with_file_name(name)),
                Err(Errno::EXIST) => continue,
                // With no hard links either, a name could only be taken with an empty file, which
                // stays there if the process ends before the move.
                Err(err) if [Errno::PERM, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS].contains(&err) => {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Downloads/Ragon is on a filesystem that cannot name a finished download without replacing a file",
                    ));
                }
                Err(err) => return Err(err.into()),
            }
        }
        Err(io::Error::other("too many files with this name"))
    }

    /// Remove the partial file after an error, a cancel, a timeout or the size cap.
    pub fn discard(self) {}
}

impl Drop for DownloadSink {
    fn drop(&mut self) {
        let _ = unlinkat(&self.dir, self.stage.as_str(), AtFlags::empty());
    }
}

/// Save `bytes` as a new `0600` file in `home/Downloads/Ragon`, never replacing a file and never
/// following a symlink. Returns the absolute path.
pub fn save_download(home: &Path, filename: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let mut sink = DownloadSink::create(home, filename)?;
    match sink.write(bytes) {
        Ok(()) => sink.finish(),
        Err(err) => {
            sink.discard();
            Err(err)
        }
    }
}

/// The user's home directory, where `Downloads/Ragon` lives.
pub fn user_home() -> Option<PathBuf> {
    ragon_airgapped::home_dir()
}

/// Origin of a download's address, or `None` when it is not a web address.
pub fn download_target(url: &str) -> Option<ValidatedUrl> {
    validate_navigation_url(url).ok()
}

/// A temporary directory whose path has no symlinks. On macOS `tempdir()` lives under
/// `/var`, a link to `/private/var`, which `open_home`'s `O_NOFOLLOW` walk from `/` rejects;
/// the production home never has one, so the tests start from the resolved path (as
/// `clean.rs` does).
#[cfg(test)]
pub(crate) fn canonical_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decode_refuses_a_sign() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("a%+Fb"), "a%+Fb");
    }
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn every_content_disposition_header_counts_and_odd_types_with_a_file_name_save() {
        let saves = |pairs: &[(&str, &str)]| is_download_response(200, &headers(pairs));
        // A second header, an unknown disposition type with a file name, `binary/octet-stream`.
        assert!(saves(&[
            ("Content-Disposition", "inline"),
            ("content-disposition", "attachment; filename=a.bin"),
        ]));
        assert!(saves(&[(
            "Content-Disposition",
            "form-data; filename=\"a.txt\""
        )]));
        assert!(saves(&[(
            "Content-Disposition",
            "download; filename*=UTF-8''a.txt"
        )]));
        assert!(saves(&[("Content-Type", "binary/octet-stream")]));
        assert!(!saves(&[(
            "Content-Disposition",
            "inline; filename=a.html"
        )]));
        assert!(!saves(&[("Content-Disposition", "form-data")]));
        assert!(!saves(&[("Content-Type", "text/html")]));
        // The file name comes from the first header that has one.
        let info = DownloadInfo::from_response(
            "https://a.example/x",
            &headers(&[
                ("Content-Disposition", "attachment"),
                ("Content-Disposition", "attachment; filename=second.txt"),
            ]),
        );
        assert_eq!(info.filename, "second.txt");
    }

    #[test]
    fn page_like_and_script_types_get_a_download_suffix() {
        for name in [
            "a.html",
            "a.HTM",
            "a.xhtml",
            "a.svg",
            "a.mhtml",
            "a.py",
            "a.pl",
            "a.rb",
            "a.bash",
            "a.zsh",
            "a.deb",
            "a.rpm",
            "a.webloc",
            "a.url",
            "a.workflow",
            "a.scpt",
        ] {
            assert!(sanitize_filename(name).ends_with(".download"), "{name}");
        }
        assert_eq!(sanitize_filename("a.txt"), "a.txt");
    }

    #[test]
    fn the_path_is_walked_without_following_or_trusting_links() {
        let dir = super::canonical_tempdir();
        let home = dir.path().join("h");
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        // `Downloads` a symlink into somewhere else: refused, nothing created there.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, home.join("Downloads")).unwrap();
        let err = save_download(&home, "a.txt", b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        assert!(!elsewhere.join("Ragon").exists());
        // A dangling `Downloads` symlink is refused too, not created through.
        std::fs::remove_file(home.join("Downloads")).unwrap();
        symlink(dir.path().join("missing"), home.join("Downloads")).unwrap();
        let err = save_download(&home, "a.txt", b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{err}");
        assert!(!dir.path().join("missing").exists());
        // A world-writable `Downloads` is not trusted.
        std::fs::remove_file(home.join("Downloads")).unwrap();
        std::fs::create_dir(home.join("Downloads")).unwrap();
        std::fs::set_permissions(
            home.join("Downloads"),
            std::fs::Permissions::from_mode(0o777),
        )
        .unwrap();
        assert!(save_download(&home, "a.txt", b"x").is_err());
        // A symlinked `home` is refused.
        let link_home = dir.path().join("linked");
        symlink(&home, &link_home).unwrap();
        assert!(save_download(&link_home, "a.txt", b"x").is_err());
        // A trusted tree works.
        std::fs::set_permissions(
            home.join("Downloads"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let saved = save_download(&home, "a.txt", b"x").unwrap();
        assert_eq!(std::fs::read(saved).unwrap(), b"x");
    }

    #[test]
    fn an_unfinished_sink_leaves_nothing_under_the_final_name() {
        let home = super::canonical_tempdir();
        let final_path = home.path().join("Downloads/Ragon/report.txt");
        let mut interrupted = DownloadSink::create(home.path(), "report.txt").unwrap();
        interrupted.write(b"partial").unwrap();
        assert!(
            !final_path.exists(),
            "an unfinished download has its final name"
        );

        let saved = save_download(home.path(), "report.txt", b"complete").unwrap();
        assert_eq!(saved, final_path);
        assert_eq!(std::fs::read(saved).unwrap(), b"complete");
    }

    fn saved_where_names_are_refused(
        rename_errno: Errno,
        link_errno: Option<Errno>,
    ) -> (tempfile::TempDir, io::Result<PathBuf>) {
        let home = super::canonical_tempdir();
        save_download(home.path(), "report.txt", b"kept").unwrap();
        let mut sink = DownloadSink::create(home.path(), "report.txt").unwrap();
        sink.write(b"complete").unwrap();
        let saved = sink.finish_with(
            |_, _, _| Err(rename_errno),
            |dir, from, to| match link_errno {
                Some(errno) => Err(errno),
                None => linkat(dir, from, dir, to, AtFlags::empty()),
            },
        );
        (home, saved)
    }

    fn assert_published_beside(home: &Path, saved: io::Result<PathBuf>) {
        let folder = home.join("Downloads/Ragon");
        let saved = saved.expect("the finished download is kept");
        assert_eq!(saved, folder.join("report (1).txt"));
        assert_eq!(std::fs::read(&saved).unwrap(), b"complete");
        assert_eq!(std::fs::read(folder.join("report.txt")).unwrap(), b"kept");
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 2, "no staging file is left");
    }

    #[test]
    fn a_download_is_kept_where_rename_flags_are_refused() {
        for errno in [Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS] {
            let (home, saved) = saved_where_names_are_refused(errno, None);
            assert_published_beside(home.path(), saved);
        }
    }

    // Taking the name with an empty file first would leave that file there if the process ended
    // before the move, so such a folder gets an error instead.
    #[test]
    fn a_download_is_refused_where_no_name_can_be_published() {
        for errno in [Errno::PERM, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS] {
            let (home, saved) = saved_where_names_are_refused(Errno::INVAL, Some(errno));
            let err = saved.expect_err("no name can be published without a replace");
            assert_eq!(err.kind(), io::ErrorKind::Unsupported, "{err}");
            let folder = home.path().join("Downloads/Ragon");
            assert_eq!(std::fs::read(folder.join("report.txt")).unwrap(), b"kept");
            assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1, "nothing is left behind");
        }
    }

    #[test]
    fn a_new_download_sweeps_the_partial_files_an_ended_process_left() {
        let home = super::canonical_tempdir();
        let folder = home.path().join("Downloads/Ragon");
        // A process that is killed runs no `Drop`.
        let interrupted = || {
            let mut sink = DownloadSink::create(home.path(), "big.dat").unwrap();
            sink.write(b"partial").unwrap();
            let stage = sink.path.clone();
            std::mem::forget(sink);
            stage
        };
        let hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
        let backdate = |path: &Path| {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(hours_ago).unwrap();
        };
        let stale = interrupted();
        let recent = interrupted();
        backdate(&stale);
        // Old files that only look alike are the user's.
        let other = folder.join(".ragon-download-notes.partial");
        std::fs::write(&other, b"mine").unwrap();
        backdate(&other);

        let saved = save_download(home.path(), "a.txt", b"ok").unwrap();

        assert!(!stale.exists(), "a partial file left long ago is still there");
        assert!(recent.exists(), "a partial file that may be in flight was removed");
        assert!(other.exists());
        assert!(saved.exists());
    }

    #[test]
    fn a_sink_streams_chunks_and_discard_removes_the_partial_file() {
        let dir = super::canonical_tempdir();
        let home = dir.path().join("h");
        std::fs::create_dir(&home).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut sink = DownloadSink::create(&home, "big.dat").unwrap();
        sink.write(b"abc").unwrap();
        sink.write(b"def").unwrap();
        let path = sink.finish().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abcdef");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut sink = DownloadSink::create(&home, "big.dat").unwrap();
        sink.write(b"partial").unwrap();
        sink.discard();
        assert!(!home.join("Downloads/Ragon/big (1).dat").exists());
        assert!(home.join("Downloads/Ragon/big.dat").exists());
    }

    #[test]
    fn filenames_are_sanitised() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("..\\..\\boot.ini"), "boot.ini");
        assert_eq!(sanitize_filename(".bashrc"), "bashrc");
        assert_eq!(sanitize_filename(".."), "download");
        assert_eq!(sanitize_filename(""), "download");
        assert_eq!(sanitize_filename("a\0b\x07c.txt"), "abc.txt");
        assert_eq!(sanitize_filename("re..port.pdf"), "re.port.pdf");
        assert_eq!(
            sanitize_filename("invoice.pdf.exe"),
            "invoice.pdf.exe.download"
        );
        assert_eq!(sanitize_filename("run.SH"), "run.SH.download");
        assert_eq!(sanitize_filename("notes.txt"), "notes.txt");
        assert_eq!(sanitize_filename("what?*.txt"), "what.txt");
        let long = format!("{}.tar", "é".repeat(200));
        let out = sanitize_filename(&long);
        assert!(out.len() <= MAX_NAME_BYTES && out.ends_with(".tar"));
    }

    #[test]
    fn disposition_and_urls_name_the_file() {
        assert_eq!(
            filename_from_disposition("attachment; filename=\"a;b.zip\"").as_deref(),
            Some("a;b.zip")
        );
        assert_eq!(
            filename_from_disposition(
                "attachment; filename=\"x.zip\"; filename*=UTF-8''r%C3%A9.zip"
            )
            .as_deref(),
            Some("ré.zip")
        );
        let info = DownloadInfo::from_response(
            "https://example.com/files/data%20set.csv?x=1",
            &headers(&[
                ("Content-Type", "text/csv; charset=utf-8"),
                ("Content-Length", "12"),
            ]),
        );
        assert_eq!(info.filename, "data set.csv");
        assert_eq!(info.mime.as_deref(), Some("text/csv"));
        assert_eq!(info.size, Some(12));
        let hostile = DownloadInfo::from_response(
            "https://example.com/x",
            &headers(&[(
                "Content-Disposition",
                "attachment; filename=\"../../.ssh/authorized_keys\"",
            )]),
        );
        assert_eq!(hostile.filename, "authorized_keys");
    }

    #[test]
    fn downloads_are_recognised_by_disposition_and_type() {
        assert!(is_download_response(
            200,
            &headers(&[("content-disposition", "Attachment; filename=a.txt")])
        ));
        assert!(is_download_response(
            200,
            &headers(&[("content-type", "application/zip")])
        ));
        assert!(is_download_response(
            200,
            &headers(&[("content-type", "application/octet-stream")])
        ));
        assert!(!is_download_response(
            200,
            &headers(&[("content-type", "text/html")])
        ));
        assert!(!is_download_response(
            200,
            &headers(&[("content-type", "application/json")])
        ));
        assert!(!is_download_response(
            200,
            &headers(&[("content-type", "application/pdf")])
        ));
        assert!(!is_download_response(
            200,
            &headers(&[("content-type", "application/vnd.api+json")])
        ));
        assert!(!is_download_response(
            302,
            &headers(&[("content-disposition", "attachment")])
        ));
        assert!(!is_download_response(200, &headers(&[])));
    }

    fn config_home(
        policy: Option<&str>,
        managed_policy: Option<&str>,
        config: &str,
        requirements: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir) {
        let home = super::canonical_tempdir();
        let managed = super::canonical_tempdir();
        std::fs::write(home.path().join("config.toml"), config).unwrap();
        std::fs::write(managed.path().join("requirements.toml"), requirements).unwrap();
        if let Some(text) = policy {
            std::fs::create_dir_all(home.path().join("browser")).unwrap();
            std::fs::write(home.path().join("browser/policy.toml"), text).unwrap();
        }
        if let Some(text) = managed_policy {
            std::fs::write(managed.path().join("browser-policy.toml"), text).unwrap();
        }
        (home, managed)
    }

    fn verdict(
        dirs: &(tempfile::TempDir, tempfile::TempDir),
        airgapped: bool,
        url: &str,
    ) -> DownloadVerdict {
        evaluate(
            dirs.0.path(),
            &dirs.1.path().join("requirements.toml"),
            airgapped,
            &validate_navigation_url(url).unwrap(),
        )
    }

    const ALLOW_EXAMPLE: &str =
        "[browser_use.origins.\"https://example.com\"]\ndownloads = \"allow\"\n";
    const DENY_EXAMPLE: &str =
        "[browser_use.origins.\"https://example.com\"]\ndownloads = \"deny\"\n";

    #[test]
    fn download_policy_precedence() {
        let url = "https://example.com/a.zip";
        // The default asks.
        let none = config_home(None, None, "", "");
        assert!(matches!(
            verdict(&none, false, url),
            DownloadVerdict::Ask(_)
        ));
        // An explicit user origin rule allows; a default rule can never allow.
        let allow = config_home(None, None, ALLOW_EXAMPLE, "");
        assert_eq!(verdict(&allow, false, url), DownloadVerdict::Allow);
        let default_allow = config_home(
            None,
            None,
            "[browser_use.default_origin_policy]\ndownloads = \"allow\"\n",
            "",
        );
        assert!(matches!(
            verdict(&default_allow, false, url),
            DownloadVerdict::Ask(_)
        ));
        // The managed requirements beat the user's config in both directions.
        let managed_deny = config_home(None, None, ALLOW_EXAMPLE, DENY_EXAMPLE);
        assert!(matches!(
            verdict(&managed_deny, false, url),
            DownloadVerdict::Deny(_)
        ));
        let managed_allow = config_home(None, None, DENY_EXAMPLE, ALLOW_EXAMPLE);
        assert_eq!(verdict(&managed_allow, false, url), DownloadVerdict::Allow);
        // `policy.toml` deny beats an origin allow, from the user or the managed copy.
        let policy_deny = config_home(Some("download='deny'"), None, ALLOW_EXAMPLE, "");
        assert!(matches!(
            verdict(&policy_deny, false, url),
            DownloadVerdict::Deny(_)
        ));
        let managed_policy_deny = config_home(None, Some("download='deny'"), ALLOW_EXAMPLE, "");
        assert!(matches!(
            verdict(&managed_policy_deny, false, url),
            DownloadVerdict::Deny(_)
        ));
        // `policy.toml` cannot allow: `allow` is floored to ask.
        let policy_allow = config_home(Some("download='allow'"), None, "", "");
        assert!(matches!(
            verdict(&policy_allow, false, url),
            DownloadVerdict::Ask(_)
        ));
        // An unreadable policy denies.
        let junk = config_home(Some("= broken"), None, ALLOW_EXAMPLE, "");
        assert!(matches!(
            verdict(&junk, false, url),
            DownloadVerdict::Deny(_)
        ));
    }

    #[test]
    fn airgapped_denies_remote_downloads_without_asking_even_when_allowed() {
        let dirs = config_home(None, None, ALLOW_EXAMPLE, "");
        assert!(matches!(
            verdict(&dirs, true, "https://example.com/a.zip"),
            DownloadVerdict::Deny(_)
        ));
        assert!(matches!(
            verdict(&dirs, true, "http://192.168.1.5/a.zip"),
            DownloadVerdict::Deny(_)
        ));
        assert!(matches!(
            verdict(&dirs, true, "http://127.0.0.1:8080/a.zip"),
            DownloadVerdict::Ask(_)
        ));
    }

    #[test]
    fn saving_is_confined_private_and_exclusive() {
        let home = super::canonical_tempdir();
        let first = save_download(home.path(), "../../escape.txt", b"one").unwrap();
        assert_eq!(first, home.path().join("Downloads/Ragon/escape.txt"));
        let second = save_download(home.path(), "escape.txt", b"two").unwrap();
        assert_eq!(second, home.path().join("Downloads/Ragon/escape (1).txt"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert!(!home.path().join("escape.txt").exists());
        let dir_mode = std::fs::metadata(home.path().join("Downloads/Ragon"))
            .unwrap()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700);
        let file_mode = std::fs::metadata(&first).unwrap().mode();
        assert_eq!(file_mode & 0o777, 0o600);
    }

    #[test]
    fn saving_never_follows_a_symlink() {
        let home = super::canonical_tempdir();
        let elsewhere = super::canonical_tempdir();
        std::fs::create_dir(home.path().join("Downloads")).unwrap();
        symlink(elsewhere.path(), home.path().join("Downloads/Ragon")).unwrap();
        let err = save_download(home.path(), "a.txt", b"x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            std::fs::read_dir(elsewhere.path())
                .unwrap()
                .next()
                .is_none()
        );

        // A planted link with the file's own name is never written through either.
        let home = super::canonical_tempdir();
        let target = super::canonical_tempdir();
        std::fs::create_dir_all(home.path().join("Downloads/Ragon")).unwrap();
        std::fs::set_permissions(
            home.path().join("Downloads/Ragon"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        symlink(
            target.path().join("victim"),
            home.path().join("Downloads/Ragon/a.txt"),
        )
        .unwrap();
        let saved = save_download(home.path(), "a.txt", b"x").unwrap();
        assert_eq!(saved, home.path().join("Downloads/Ragon/a (1).txt"));
        assert!(!target.path().join("victim").exists());
    }

    #[test]
    fn a_sink_refuses_bytes_past_the_cap_and_keeps_what_was_written() {
        let home = super::canonical_tempdir();
        let mut sink = DownloadSink::create(home.path(), "cap.bin").unwrap();
        sink.write(b"ok").unwrap();
        sink.written = MAX_DOWNLOAD_BYTES - 1;
        // Exactly the cap is accepted; one byte more is refused before it reaches the file.
        sink.write(b"x").unwrap();
        let err = sink.write(b"y").unwrap_err();
        assert!(err.to_string().contains("too large"), "{err}");
        let path = sink.path.clone();
        sink.discard();
        assert!(!path.exists());
    }

    #[test]
    fn collisions_run_out_with_an_error_and_never_replace_a_file() {
        let home = super::canonical_tempdir();
        let first = save_download(home.path(), "dup.txt", b"first").unwrap();
        for _ in 0..MAX_COLLISIONS {
            save_download(home.path(), "dup.txt", b"more").unwrap();
        }
        let err = save_download(home.path(), "dup.txt", b"last").unwrap_err();
        assert!(err.to_string().contains("too many files"), "{err}");
        assert_eq!(std::fs::read(first).unwrap(), b"first");
        let last = home
            .path()
            .join(format!("Downloads/Ragon/dup ({MAX_COLLISIONS}).txt"));
        assert_eq!(std::fs::read(last).unwrap(), b"more");
    }

    #[test]
    fn candidate_names_keep_the_extension_and_handle_dotless_names() {
        assert_eq!(candidate("a.tar.gz", 0), "a.tar.gz");
        assert_eq!(candidate("a.tar.gz", 2), "a.tar (2).gz");
        assert_eq!(candidate("README", 3), "README (3)");
        assert_eq!(candidate(".hidden", 1), ".hidden (1)");
    }

    #[test]
    fn windows_style_names_lose_reserved_characters_and_trailing_dots() {
        assert_eq!(sanitize_filename("C:\\Users\\x\\a<b>.txt"), "ab.txt");
        assert_eq!(sanitize_filename("report.pdf. . "), "report.pdf");
        assert_eq!(
            sanitize_filename("  \"quoted\"|name.txt  "),
            "quotedname.txt"
        );
        assert_eq!(sanitize_filename("???"), "download");
        assert_eq!(sanitize_filename("setup.EXE."), "setup.EXE.download");
    }

    #[test]
    fn long_names_truncate_on_a_char_boundary_and_a_long_extension_is_cut_too() {
        let wide = format!("{}.txt", "€".repeat(100));
        let out = sanitize_filename(&wide);
        assert!(
            out.len() <= MAX_NAME_BYTES && out.ends_with(".txt"),
            "{out}"
        );
        assert!(out.starts_with('€'));
        let long_ext = format!("a.{}", "z".repeat(300));
        let out = sanitize_filename(&long_ext);
        assert_eq!(out.len(), MAX_NAME_BYTES);
        assert!(out.starts_with("a.z"));
    }

    #[test]
    fn disposition_parsing_covers_odd_forms() {
        assert_eq!(filename_from_disposition("attachment"), None);
        assert_eq!(filename_from_disposition("attachment; filename=\"\""), None);
        assert_eq!(
            filename_from_disposition("attachment; FileName=plain.bin").as_deref(),
            Some("plain.bin")
        );
        // An extended value with no charset quotes is still decoded.
        assert_eq!(
            filename_from_disposition("attachment; filename*=caf%C3%A9.txt").as_deref(),
            Some("café.txt")
        );
        // Invalid UTF-8 after decoding is replaced, never a panic.
        let bad = filename_from_disposition("attachment; filename*=UTF-8''a%FFb").unwrap();
        assert!(bad.contains('\u{fffd}'));
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }

    #[test]
    fn rt17_extensions_an_os_runs_by_name_are_neutralised() {
        let mut missed = Vec::new();
        for ext in [
            "pyw", "mjs", "cjs", "php", "pif", "chm", "iso", "appx", "msix", "apk", "terminal",
            "action", "tool", "ksh", "csh", "fish", "xpi", "crx", "vbe", "wsh", "ps1xml", "psm1",
            "jnlp", "gadget", "mht", "swf", "settingcontent-ms", "library-ms", "scf", "slk", "pyc",
            "pl", "lua", "ps2",
        ] {
            if !sanitize_filename(&format!("invoice.{ext}")).ends_with(".download") {
                missed.push(ext);
            }
        }
        assert!(missed.is_empty(), "not neutralised: {missed:?}");
        assert_eq!(sanitize_filename("report.pdf"), "report.pdf");
    }
}
