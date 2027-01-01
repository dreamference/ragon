//! Origin access policy, URL reachability defaults, approval lifetimes (`once`, `turn`,
//! `thread`, `always`, `deny`), turn-boundary revocation, and `SavedOriginsStore`
//! persistence (`$CODEX_HOME/browser/sites.toml`) (`BU16`, §§4.4, 4.6, 7.1, 7.2, 7.4, 9.2).

use crate::config::{Access, ApprovalLifetime, BrowserConfig, OriginPolicy, canonical_origin};
use crate::elicit::{
    ApprovalPrompt, CallScope, ChoiceSet, DENIED_BY_USER_MESSAGE, DenyReason, Grant,
    NEEDS_APPROVAL_MESSAGE, Outcome,
};
use crate::mcp::{Call, ToolOutput};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::policy::{MutationPolicy, NewSiteSetting};
use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use url::{Host, Origin, Url};

#[cfg(unix)]
use crate::turn::TurnLifecycle;

const MAX_TRACKED_THREADS: usize = 64;
const MAX_RETIRED_TURNS: usize = 1024;
const MAX_DECISIONS_PER_SCOPE: usize = 256;
const MAX_SITES_FILE_BYTES: u64 = 1024 * 1024;

/// Normalize and validate an origin string (`scheme://host[:port]`), preserving a single
/// trailing dot on domain names so `https://example.com.` never aliases `https://example.com`.
pub fn normalize_origin(value: &str) -> Option<String> {
    canonical_origin(value)
}

/// Classification of a validated navigation destination (§4.6, §7.1, §9.2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ValidatedUrl {
    AboutBlank,
    File { url: String },
    Loopback { url: String, origin: String },
    Lan { url: String, origin: String },
    Internet { url: String, origin: String },
}

impl ValidatedUrl {
    pub fn as_str(&self) -> &str {
        match self {
            Self::AboutBlank => "about:blank",
            Self::File { url }
            | Self::Loopback { url, .. }
            | Self::Lan { url, .. }
            | Self::Internet { url, .. } => url,
        }
    }

    pub fn frame_origin(&self) -> &str {
        match self {
            Self::AboutBlank => "about:blank",
            Self::File { .. } => "file://",
            Self::Loopback { origin, .. }
            | Self::Lan { origin, .. }
            | Self::Internet { origin, .. } => origin,
        }
    }

    pub fn policy_origin(&self) -> Option<&str> {
        match self {
            Self::AboutBlank | Self::File { .. } => None,
            Self::Loopback { origin, .. }
            | Self::Lan { origin, .. }
            | Self::Internet { origin, .. } => Some(origin),
        }
    }

    /// Why a target that is not [`Self::allowed_when_airgapped`] is refused.
    pub(crate) fn airgapped_message(&self) -> String {
        format!(
            "airgapped mode is on: only loopback, file:, and about:blank are allowed (refused {})",
            self.frame_origin()
        )
    }

    pub fn allowed_when_airgapped(&self) -> bool {
        matches!(
            self,
            Self::AboutBlank | Self::File { .. } | Self::Loopback { .. }
        )
    }
}

/// Validate a target URL against §7.1 scheme and internal-page rules and classify its reach.
///
/// Only `http:`, `https:`, `file:`, and exact `about:blank` are accepted. All other
/// schemes (`javascript:`, `data:`, `blob:`, `chrome:`, `chrome-extension:`, `devtools:`,
/// `edge:`, `brave:`, `view-source:`, `about:settings`, etc.) and URLs containing userinfo
/// credentials or control characters are refused.
pub fn validate_navigation_url(raw: &str) -> io::Result<ValidatedUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid URL: empty or contains control characters",
        ));
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return Ok(ValidatedUrl::AboutBlank);
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid URL: expected http, https, file, or about:blank",
        )
    })?;
    match parsed.scheme() {
        // `file://host/share` names another computer: the system, not the browser, would connect.
        "file" if parsed.host_str().is_some_and(|host| host != "localhost") => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "refused file URL with a remote host",
        )),
        "file" => Ok(ValidatedUrl::File { url: parsed.into() }),
        "http" | "https" => {
            if !parsed.username().is_empty() || parsed.password().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refused URL containing embedded credentials",
                ));
            }
            let host = parsed.host().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "URL is missing a host")
            })?;
            let serialized_origin = match parsed.origin() {
                Origin::Tuple(_, _, _) => parsed.origin().ascii_serialization(),
                Origin::Opaque(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "URL does not have a web origin",
                    ));
                }
            };
            let canonical = canonical_origin(&serialized_origin)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid URL origin"))?;
            let normalized_url: String = parsed.clone().into();
            if is_loopback_host(&host) {
                Ok(ValidatedUrl::Loopback {
                    url: normalized_url,
                    origin: canonical,
                })
            } else if is_private_lan_host(&host) {
                Ok(ValidatedUrl::Lan {
                    url: normalized_url,
                    origin: canonical,
                })
            } else {
                Ok(ValidatedUrl::Internet {
                    url: normalized_url,
                    origin: canonical,
                })
            }
        }
        scheme => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refused URL scheme `{scheme}:`: only http, https, file, and about:blank are allowed"
            ),
        )),
    }
}

/// Hosts whose contents can hold credentials or reach an internal service: reading them is
/// never silent, even when the read default is on (D1).
fn is_never_silent_target(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return true;
    };
    match parsed.host() {
        None => true,
        Some(Host::Domain(domain)) => {
            let d = domain.trim_end_matches('.').to_ascii_lowercase();
            !d.contains('.') || d.ends_with(".internal") || d.ends_with(".local")
        }
        Some(Host::Ipv4(ip)) => is_never_silent_ipv4(ip),
        Some(Host::Ipv6(ip)) => match ip.to_ipv4_mapped() {
            Some(v4) => is_never_silent_ipv4(v4),
            None => {
                let segs = ip.segments();
                ip.is_unspecified()
                    || (segs[0] == 0xfd00 && segs[1] == 0x0ec2)
                    || (segs[0] & 0xffc0) == 0xfe80
            }
        },
    }
}

fn is_never_silent_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 0
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 100 && (64..=127).contains(&o[1]))
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || o == [168, 63, 129, 16]
}

fn is_loopback_host(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => {
            let d = domain.strip_suffix('.').unwrap_or(domain);
            d.eq_ignore_ascii_case("localhost") || d.to_ascii_lowercase().ends_with(".localhost")
        }
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => is_ipv6_loopback(*ip),
    }
}

fn is_ipv6_loopback(ip: Ipv6Addr) -> bool {
    ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
}

fn is_private_lan_host(host: &Host<&str>) -> bool {
    // Only literal RFC 1918, RFC 3927 / RFC 4291 link-local (excluding cloud metadata),
    // and RFC 4193 unique-local (excluding EC2 IPv6 metadata) addresses qualify without DNS.
    match host {
        Host::Domain(_) => false,
        Host::Ipv4(ip) => is_private_lan_ipv4(*ip),
        Host::Ipv6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => is_private_lan_ipv4(v4),
            None => is_private_lan_ipv6(*ip),
        },
    }
}

fn is_private_lan_ipv4(ip: Ipv4Addr) -> bool {
    if is_rfc1918(ip) {
        return true;
    }
    let octets = ip.octets();
    // RFC 3927 link-local 169.254.0.0/16 is LAN, except cloud metadata endpoints
    // (169.254.169.0/24 IMDS and 169.254.170.0/24 container credentials).
    octets[0] == 169 && octets[1] == 254 && octets[2] != 169 && octets[2] != 170
}

fn is_private_lan_ipv6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
    // Exclude AWS EC2 IPv6 instance metadata service (fd00:ec2::254).
    if segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
        return false;
    }
    // RFC 4193 unique-local (fc00::/7) or RFC 4291 link-local (fe80::/10).
    (segs[0] & 0xfe00) == 0xfc00 || (segs[0] & 0xffc0) == 0xfe80
}

fn is_rfc1918(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168)
}

/// Resolve the live `/airgapped` level via the single `ragon_airgapped` reader (§9.2).
/// `on` when there is no home folder, so the user's setting cannot be looked up.
pub fn resolve_airgap_level(thread_id: Option<&str>) -> ragon_airgapped::Level {
    if ragon_airgapped::user_config_file().is_none() {
        return ragon_airgapped::Level::On;
    }
    let env_thread = std::env::var("CODEX_THREAD_ID").unwrap_or_default();
    let env_session = std::env::var("CODEX_SESSION_ID").unwrap_or_default();
    let mut ids = Vec::with_capacity(3);
    if let Some(tid) = thread_id.filter(|s| !s.is_empty()) {
        ids.push(tid);
    }
    if !env_thread.is_empty() {
        ids.push(env_thread.as_str());
    }
    if !env_session.is_empty() {
        ids.push(env_session.as_str());
    }
    ragon_airgapped::resolve(&ids).level
}

/// Lifetime of an elicited user origin decision (§4.6, §7.1, P2.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OriginLifetime {
    /// Single navigation or redirect hop to that canonical origin; never cached.
    Once,
    /// Cached only for the exact `(thread_id, turn_id)` until `turn_ended` or turn rollover.
    Turn,
    /// Cached for `thread_id` (capped to `Turn` when requirements sets `access_approval_lifetime = "turn"`).
    Thread,
    /// Persisted via `SavedOriginsStore` when requirements permits persistent approval.
    Always,
    /// Cached block/deny (`"decision": "deny"`) for `thread_id`.
    Deny,
}

/// Precedence tier or grant source that authorized an origin navigation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllowSource {
    AboutBlank,
    ManagedOrigin,
    ManagedDefault,
    UserOrigin,
    SessionTurn,
    SessionThread,
    SavedAlways,
    UserDefault,
    LocalReachDefault,
    /// An internet origin nothing has decided: reading is allowed unasked (BR-3).
    NewSiteReadDefault,
    Elicited(OriginLifetime),
}

/// Precedence tier or failure reason that refused an origin navigation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OriginDenyReason {
    Airgapped,
    BrowserDisabled,
    ConfigError,
    ManagedOrigin,
    ManagedDefault,
    UserOrigin,
    UserDefault,
    SessionDenied,
    SavedDenied,
    Elicited(DenyReason),
    PersistenceFailed,
    InvalidOrigin,
}

/// Full structured decision returned by [`OriginGate`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OriginVerdict {
    Allow(AllowSource),
    Deny {
        reason: OriginDenyReason,
        message: String,
    },
}

impl OriginVerdict {
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow(_))
    }

    pub fn into_tool_result(self) -> Result<(), ToolOutput> {
        match self {
            Self::Allow(_) => Ok(()),
            Self::Deny { message, .. } => Err(ToolOutput::error(message)),
        }
    }
}

/// Seam for persistent `"always"` origin approvals under `$CODEX_HOME/browser/` (§7.4, `BU15`/`BU16`).
///
/// Implementations must refuse writes whenever `!policy.persistent_approval_permitted`.
pub trait SavedOriginsStore: Send + Sync {
    /// Read a persisted origin access decision for `origin`, if any.
    fn load_origin(&self, origin: &str) -> io::Result<Option<Access>>;

    /// Persist an `"always"` origin decision when `policy.persistent_approval_permitted` is `true`.
    fn save_origin(&self, origin: &str, access: Access, policy: &OriginPolicy) -> io::Result<()>;
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SitesDocument {
    #[serde(default, deserialize_with = "deserialize_saved_origins")]
    origins: BTreeMap<String, SavedOriginRule>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedOriginRule {
    #[serde(skip_serializing_if = "Option::is_none")]
    access: Option<Access>,
    #[serde(skip_serializing_if = "Option::is_none")]
    downloads: Option<Access>,
}

fn deserialize_saved_origins<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, SavedOriginRule>, D::Error>
where
    D: Deserializer<'de>,
{
    let mut origins = BTreeMap::new();
    for (key, rule) in BTreeMap::<String, SavedOriginRule>::deserialize(deserializer)? {
        let canonical =
            canonical_origin(&key).ok_or_else(|| de::Error::custom("expected an origin"))?;
        if origins.insert(canonical, rule).is_some() {
            return Err(de::Error::custom("duplicate canonical origin"));
        }
    }
    Ok(origins)
}

fn parse_sites_toml(source: &str) -> io::Result<SitesDocument> {
    toml::from_str(source).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid saved browser origin policy",
        )
    })
}

fn check_persistence_permitted(policy: &OriginPolicy) -> io::Result<()> {
    if !policy.persistent_approval_permitted {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "persistent origin approvals are forbidden by browser requirements",
        ));
    }
    Ok(())
}

/// In-memory [`SavedOriginsStore`] for isolated tests and non-disk callers.
#[derive(Default)]
pub struct MemorySavedOriginsStore {
    origins: Mutex<BTreeMap<String, Access>>,
}

impl MemorySavedOriginsStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SavedOriginsStore for MemorySavedOriginsStore {
    fn load_origin(&self, origin: &str) -> io::Result<Option<Access>> {
        let canonical = canonical_origin(origin)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid origin"))?;
        Ok(self.origins.lock().unwrap().get(&canonical).copied())
    }

    fn save_origin(&self, origin: &str, access: Access, policy: &OriginPolicy) -> io::Result<()> {
        check_persistence_permitted(policy)?;
        let canonical = canonical_origin(origin)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid origin"))?;
        self.origins.lock().unwrap().insert(canonical, access);
        Ok(())
    }
}

/// File-backed [`SavedOriginsStore`] writing `$CODEX_HOME/browser/sites.toml` (`0700` directory,
/// atomic `0600` file replacement, never writable when requirements forbid persistent approval).
pub struct FileSavedOriginsStore {
    codex_home: PathBuf,
    write_lock: Mutex<()>,
}

impl FileSavedOriginsStore {
    pub fn new(codex_home: PathBuf) -> Self {
        Self {
            codex_home,
            write_lock: Mutex::new(()),
        }
    }

    pub fn sites_path(&self) -> PathBuf {
        self.codex_home.join("browser").join("sites.toml")
    }
}

impl SavedOriginsStore for FileSavedOriginsStore {
    fn load_origin(&self, origin: &str) -> io::Result<Option<Access>> {
        let canonical = canonical_origin(origin)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid origin"))?;
        let Some(doc) = self.read_document()? else {
            return Ok(None);
        };
        Ok(doc.origins.get(&canonical).and_then(|rule| rule.access))
    }

    fn save_origin(&self, origin: &str, access: Access, policy: &OriginPolicy) -> io::Result<()> {
        check_persistence_permitted(policy)?;
        let canonical = canonical_origin(origin)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid origin"))?;
        let _guard = self.write_lock.lock().unwrap();
        self.write_origin(&canonical, access)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl FileSavedOriginsStore {
    fn read_document(&self) -> io::Result<Option<SitesDocument>> {
        use rustix::fs::{Mode as FileMode, OFlags, open, openat};
        use rustix::io::Errno;
        use std::fs::File;
        use std::os::unix::fs::MetadataExt;

        const DIR_FLAGS: OFlags = OFlags::RDONLY
            .union(OFlags::DIRECTORY)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC);
        const FILE_FLAGS: OFlags = OFlags::RDONLY
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC)
            .union(OFlags::NONBLOCK);

        let home = match open(&self.codex_home, DIR_FLAGS, FileMode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(untrusted_sites_path()),
            Err(err) => return Err(err.into()),
        };
        let uid = current_euid();
        if home.metadata()?.uid() != uid {
            return Err(untrusted_sites_path());
        }

        let browser_dir = match openat(&home, "browser", DIR_FLAGS, FileMode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(untrusted_sites_path()),
            Err(err) => return Err(err.into()),
        };
        let dir_meta = browser_dir.metadata()?;
        if dir_meta.uid() != uid || dir_meta.mode() & 0o022 != 0 {
            return Err(untrusted_sites_path());
        }

        read_sites_from_browser_dir(&browser_dir, FILE_FLAGS, uid)
    }

    fn write_origin(&self, canonical_origin: &str, access: Access) -> io::Result<()> {
        use rustix::fs::{
            AtFlags, FileType, Mode as FileMode, OFlags, mkdirat, open, openat, renameat, statat,
            unlinkat,
        };
        use rustix::io::Errno;
        use std::fs::{DirBuilder, File, Permissions};
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

        const DIR_FLAGS: OFlags = OFlags::RDONLY
            .union(OFlags::DIRECTORY)
            .union(OFlags::NOFOLLOW)
            .union(OFlags::CLOEXEC);
        const FILE_FLAGS: OFlags = OFlags::NOFOLLOW
            .union(OFlags::CLOEXEC)
            .union(OFlags::NONBLOCK);
        const PRIVATE_DIR: FileMode = FileMode::from_bits_truncate(0o700);
        const PRIVATE_FILE: FileMode = FileMode::from_bits_truncate(0o600);
        const TEMP_NAME: &str = "sites.toml.ragon-tmp";

        if !self.codex_home.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.codex_home)?;
        }
        let home = match open(&self.codex_home, DIR_FLAGS, FileMode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(untrusted_sites_path()),
            Err(err) => return Err(err.into()),
        };
        let uid = current_euid();
        if home.metadata()?.uid() != uid {
            return Err(untrusted_sites_path());
        }

        let created_browser = match mkdirat(&home, "browser", PRIVATE_DIR) {
            Ok(()) => true,
            Err(Errno::EXIST) => false,
            Err(err) => return Err(err.into()),
        };
        let browser_dir = match openat(&home, "browser", DIR_FLAGS, FileMode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(untrusted_sites_path()),
            Err(err) => return Err(err.into()),
        };
        if created_browser {
            browser_dir.set_permissions(Permissions::from_mode(0o700))?;
        }
        let dir_meta = browser_dir.metadata()?;
        if dir_meta.uid() != uid || dir_meta.mode() & 0o022 != 0 {
            return Err(untrusted_sites_path());
        }

        let lock_file = match openat(
            &browser_dir,
            "sites.lock",
            FILE_FLAGS | OFlags::RDWR | OFlags::CREATE,
            PRIVATE_FILE,
        ) {
            Ok(fd) => File::from(fd),
            Err(Errno::LOOP) => return Err(untrusted_sites_path()),
            Err(err) => return Err(err.into()),
        };
        let lock_meta = lock_file.metadata()?;
        if !lock_meta.is_file() || lock_meta.uid() != uid || lock_meta.mode() & 0o022 != 0 {
            return Err(untrusted_sites_path());
        }
        lock_file.set_permissions(Permissions::from_mode(0o600))?;
        lock_file.lock()?;

        let write_result = (|| -> io::Result<()> {
            match statat(&browser_dir, "sites.toml", AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => {
                    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
                        || stat.st_uid != uid
                    {
                        return Err(untrusted_sites_path());
                    }
                }
                Err(Errno::NOENT) => {}
                Err(err) => return Err(err.into()),
            }

            let mut doc =
                read_sites_from_browser_dir(&browser_dir, FILE_FLAGS | OFlags::RDONLY, uid)?
                    .unwrap_or_default();
            doc.origins
                .entry(canonical_origin.to_owned())
                .or_default()
                .access = Some(access);
            let encoded = toml::to_string_pretty(&doc)
                .map_err(|err| io::Error::other(format!("failed to encode sites.toml: {err}")))?;

            match unlinkat(&browser_dir, TEMP_NAME, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(err) => return Err(err.into()),
            }
            let mut temp = File::from(openat(
                &browser_dir,
                TEMP_NAME,
                FILE_FLAGS | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
                PRIVATE_FILE,
            )?);
            temp.set_permissions(Permissions::from_mode(0o600))?;
            temp.write_all(encoded.as_bytes())?;
            temp.sync_all()?;
            renameat(&browser_dir, TEMP_NAME, &browser_dir, "sites.toml")?;
            browser_dir.sync_all()?;
            Ok(())
        })();

        let _ = lock_file.unlock();
        write_result
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_sites_from_browser_dir(
    browser_dir: &std::fs::File,
    flags: rustix::fs::OFlags,
    uid: u32,
) -> io::Result<Option<SitesDocument>> {
    use rustix::fs::{Mode as FileMode, openat};
    use rustix::io::Errno;
    use std::fs::File;
    use std::os::unix::fs::MetadataExt;

    let file = match openat(browser_dir, "sites.toml", flags, FileMode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => return Err(untrusted_sites_path()),
        Err(err) => return Err(err.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(untrusted_sites_path());
    }
    if meta.len() > MAX_SITES_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "sites.toml exceeds maximum allowed size",
        ));
    }
    let mut source = String::new();
    file.take(MAX_SITES_FILE_BYTES + 1)
        .read_to_string(&mut source)?;
    if source.len() as u64 > MAX_SITES_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "sites.toml exceeds maximum allowed size",
        ));
    }
    parse_sites_toml(&source).map(Some)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn current_euid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

/// What the user is told when the saved sites cannot be read. On Linux and macOS a home folder that
/// is a link stays refused, as in the clean profile; the message says so and names the way out.
fn unreadable_sites_message(codex_home: &Path) -> String {
    const MESSAGE: &str = "could not read saved browser origin policy";
    // Only the wording depends on this look at the folder, never the refusal.
    let linked = cfg!(any(target_os = "linux", target_os = "macos"))
        && std::fs::symlink_metadata(codex_home).is_ok_and(|meta| meta.file_type().is_symlink());
    match std::fs::canonicalize(codex_home) {
        Ok(real) if linked => format!(
            "{MESSAGE}: {} is a link, and the browser tools need the real folder; set CODEX_HOME to {} and start Ragon again",
            codex_home.display(),
            real.display()
        ),
        _ => MESSAGE.to_owned(),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn untrusted_sites_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "saved browser origin path must be owned by the current user with restricted permissions and no symlinks",
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl FileSavedOriginsStore {
    fn read_document(&self) -> io::Result<Option<SitesDocument>> {
        let path = self.sites_path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "sites.toml must be a regular file",
            ));
        }
        if meta.len() > MAX_SITES_FILE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "sites.toml exceeds maximum allowed size",
            ));
        }
        let source = std::fs::read_to_string(&path)?;
        parse_sites_toml(&source).map(Some)
    }

    fn write_origin(&self, canonical_origin: &str, access: Access) -> io::Result<()> {
        let dir = self.codex_home.join("browser");
        std::fs::create_dir_all(&dir)?;
        if std::fs::symlink_metadata(&dir)?.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "browser directory must not be a symlink",
            ));
        }
        let mut doc = self.read_document()?.unwrap_or_default();
        doc.origins
            .entry(canonical_origin.to_owned())
            .or_default()
            .access = Some(access);
        let encoded = toml::to_string_pretty(&doc)
            .map_err(|err| io::Error::other(format!("failed to encode sites.toml: {err}")))?;
        let tmp = dir.join("sites.toml.ragon-tmp");
        std::fs::write(&tmp, encoded.as_bytes())?;
        std::fs::rename(&tmp, dir.join("sites.toml"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SessionHit {
    TurnAllow,
    ThreadAllow,
    Blocked,
}

struct ThreadOriginState {
    current_turn_id: Option<String>,
    retired_turns: VecDeque<String>,
    turn_allows: BTreeSet<String>,
    /// Maps canonical origin -> `turn_id` when granted, so dynamically tightening
    /// `access_approval_lifetime = "turn"` caps existing thread grants to that turn.
    thread_allows: BTreeMap<String, Option<String>>,
    thread_blocks: BTreeSet<String>,
}

impl ThreadOriginState {
    fn new() -> Self {
        Self {
            current_turn_id: None,
            retired_turns: VecDeque::new(),
            turn_allows: BTreeSet::new(),
            thread_allows: BTreeMap::new(),
            thread_blocks: BTreeSet::new(),
        }
    }

    fn retire(&mut self, turn_id: &str) {
        if !self.retired_turns.iter().any(|entry| entry == turn_id) {
            if self.retired_turns.len() == MAX_RETIRED_TURNS {
                self.retired_turns.pop_front();
            }
            self.retired_turns.push_back(turn_id.to_owned());
        }
    }
}

#[derive(Default)]
struct OriginSessionState {
    threads: BTreeMap<String, ThreadOriginState>,
    thread_order: VecDeque<String>,
    ended_turns: VecDeque<String>,
    #[cfg(unix)]
    watched_turns: VecDeque<String>,
}

impl OriginSessionState {
    fn observe_call(&mut self, scope: &CallScope) {
        let (Some(thread_id), Some(turn_id)) = (scope.thread_id.as_deref(), scope.turn_id.as_deref())
        else {
            return;
        };
        if self.is_turn_retired_or_ended(Some(thread_id), turn_id) {
            return;
        }
        let state = self.thread_mut(thread_id);
        match state.current_turn_id.as_deref() {
            Some(current) if current == turn_id => {}
            Some(previous) => {
                let superseded = previous.to_owned();
                state.turn_allows.clear();
                state.retire(&superseded);
                state.current_turn_id = Some(turn_id.to_owned());
            }
            None => {
                state.turn_allows.clear();
                state.current_turn_id = Some(turn_id.to_owned());
            }
        }
    }

    fn expire_watched_turn(&mut self, turn_id: &str) {
        if turn_id.is_empty() {
            return;
        }
        #[cfg(unix)]
        self.watched_turns.retain(|id| id != turn_id);
        for state in self.threads.values_mut() {
            if state.current_turn_id.as_deref() == Some(turn_id) {
                state.turn_allows.clear();
                state.current_turn_id = None;
            }
            // Clear any thread grant's turn token matching `turn_id` so a `Turn` cap cannot reuse it.
            for granted_turn in state.thread_allows.values_mut() {
                if granted_turn.as_deref() == Some(turn_id) {
                    *granted_turn = None;
                }
            }
        }
    }

    fn end_turn(&mut self, turn_id: &str) {
        if turn_id.is_empty() {
            return;
        }
        self.push_ended_turn(turn_id);
        for state in self.threads.values_mut() {
            if state.current_turn_id.as_deref() == Some(turn_id) {
                state.turn_allows.clear();
                state.current_turn_id = None;
                state.retire(turn_id);
            }
        }
    }

    fn is_turn_ended(&self, thread_id: Option<&str>, turn_id: &str) -> bool {
        if self.is_turn_retired_or_ended(thread_id, turn_id) {
            return true;
        }
        thread_id
            .and_then(|tid| self.threads.get(tid))
            .and_then(|state| state.current_turn_id.as_deref())
            .is_some_and(|current| current != turn_id)
    }

    fn lookup(
        &self,
        scope: &CallScope,
        origin: &str,
        lifetime_cap: ApprovalLifetime,
        turn_live: bool,
    ) -> Option<SessionHit> {
        let thread_id = scope.thread_id.as_deref()?;
        let state = self.threads.get(thread_id)?;
        if state.thread_blocks.contains(origin) {
            return Some(SessionHit::Blocked);
        }
        let turn_active = turn_live
            && scope
                .turn_id
                .as_deref()
                .is_none_or(|tid| !self.is_turn_ended(Some(thread_id), tid));
        if !turn_active {
            return None;
        }
        if let Some(granted_turn) = state.thread_allows.get(origin) {
            match lifetime_cap {
                ApprovalLifetime::Thread => return Some(SessionHit::ThreadAllow),
                ApprovalLifetime::Turn => {
                    let turn_id = scope.turn_id.as_deref()?;
                    if granted_turn.as_deref() == Some(turn_id)
                        && state.current_turn_id.as_deref() == Some(turn_id)
                    {
                        return Some(SessionHit::TurnAllow);
                    }
                }
            }
        }
        let turn_id = scope.turn_id.as_deref()?;
        if state.current_turn_id.as_deref() == Some(turn_id) && state.turn_allows.contains(origin) {
            Some(SessionHit::TurnAllow)
        } else {
            None
        }
    }

    fn record_turn_allow(&mut self, scope: &CallScope, origin: &str) -> Result<(), DenyReason> {
        let (Some(thread_id), Some(turn_id)) = (scope.thread_id.as_deref(), scope.turn_id.as_deref())
        else {
            // Never cache a turn-scoped approval when threadId or turn_id is absent.
            return Ok(());
        };
        if self.is_turn_ended(Some(thread_id), turn_id) {
            return Err(DenyReason::TurnEnded);
        }
        let state = self.thread_mut(thread_id);
        match state.current_turn_id.as_deref() {
            Some(current) if current != turn_id => return Err(DenyReason::TurnEnded),
            None => state.current_turn_id = Some(turn_id.to_owned()),
            Some(_) => {}
        }
        if state.turn_allows.len() < MAX_DECISIONS_PER_SCOPE {
            state.turn_allows.insert(origin.to_owned());
        }
        Ok(())
    }

    fn record_thread_allow(&mut self, scope: &CallScope, origin: &str) -> Result<(), DenyReason> {
        if let Some(turn_id) = scope.turn_id.as_deref()
            && self.is_turn_ended(scope.thread_id.as_deref(), turn_id)
        {
            return Err(DenyReason::TurnEnded);
        }
        let Some(thread_id) = scope.thread_id.as_deref() else {
            return Ok(());
        };
        let state = self.thread_mut(thread_id);
        state.thread_blocks.remove(origin);
        if state.thread_allows.len() < MAX_DECISIONS_PER_SCOPE
            || state.thread_allows.contains_key(origin)
        {
            state
                .thread_allows
                .insert(origin.to_owned(), scope.turn_id.clone());
        }
        Ok(())
    }

    fn record_thread_block(&mut self, scope: &CallScope, origin: &str) {
        let Some(thread_id) = scope.thread_id.as_deref() else {
            return;
        };
        let state = self.thread_mut(thread_id);
        state.turn_allows.remove(origin);
        state.thread_allows.remove(origin);
        if state.thread_blocks.len() < MAX_DECISIONS_PER_SCOPE {
            state.thread_blocks.insert(origin.to_owned());
        }
    }

    fn is_turn_retired_or_ended(&self, thread_id: Option<&str>, turn_id: &str) -> bool {
        self.ended_turns.iter().any(|entry| entry == turn_id)
            || thread_id
                .and_then(|tid| self.threads.get(tid))
                .is_some_and(|state| state.retired_turns.iter().any(|entry| entry == turn_id))
    }

    fn push_ended_turn(&mut self, turn_id: &str) {
        if !self.ended_turns.iter().any(|entry| entry == turn_id) {
            if self.ended_turns.len() == MAX_RETIRED_TURNS {
                self.ended_turns.pop_front();
            }
            self.ended_turns.push_back(turn_id.to_owned());
        }
    }

    fn thread_mut(&mut self, thread_id: &str) -> &mut ThreadOriginState {
        if !self.threads.contains_key(thread_id) {
            if self.threads.len() == MAX_TRACKED_THREADS
                && let Some(oldest) = self.thread_order.pop_front()
            {
                self.threads.remove(&oldest);
            }
            self.thread_order.push_back(thread_id.to_owned());
            self.threads
                .insert(thread_id.to_owned(), ThreadOriginState::new());
        }
        self.threads.get_mut(thread_id).unwrap()
    }
}

/// Origin access gate enforcing `/airgapped on`, `[browser_use]` precedence tiers,
/// `once`/`turn`/`thread`/`always`/`deny` lifetimes, turn revocation, and `SavedOriginsStore`
/// persistence (`BU16`).
pub struct OriginGate {
    codex_home: PathBuf,
    requirements_file: PathBuf,
    airgap_reader: Box<dyn Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync>,
    saved_store: Arc<dyn SavedOriginsStore>,
    session: Arc<Mutex<OriginSessionState>>,
}

impl OriginGate {
    pub fn new(codex_home: PathBuf, requirements_file: PathBuf) -> Self {
        let store = Arc::new(FileSavedOriginsStore::new(codex_home.clone()));
        Self::with_airgap_and_store(codex_home, requirements_file, resolve_airgap_level, store)
    }

    pub fn with_airgap_reader(
        codex_home: PathBuf,
        requirements_file: PathBuf,
        reader: impl Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync + 'static,
    ) -> Self {
        let store = Arc::new(FileSavedOriginsStore::new(codex_home.clone()));
        Self::with_airgap_and_store(codex_home, requirements_file, reader, store)
    }

    pub fn with_airgap_and_store(
        codex_home: PathBuf,
        requirements_file: PathBuf,
        reader: impl Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync + 'static,
        saved_store: Arc<dyn SavedOriginsStore>,
    ) -> Self {
        Self {
            codex_home,
            requirements_file,
            airgap_reader: Box::new(reader),
            saved_store,
            session: Arc::new(Mutex::new(OriginSessionState::default())),
        }
    }

    pub(crate) fn codex_home(&self) -> &Path {
        &self.codex_home
    }

    pub(crate) fn requirements_file(&self) -> &Path {
        &self.requirements_file
    }

    pub(crate) fn airgap_level(&self, thread_id: Option<&str>) -> ragon_airgapped::Level {
        (self.airgap_reader)(thread_id)
    }

    pub fn saved_store(&self) -> &Arc<dyn SavedOriginsStore> {
        &self.saved_store
    }

    /// Observe `(threadId, turn_id)` and immediately drop any superseded turn's approvals.
    pub fn observe_call(&self, scope: &CallScope) {
        self.session.lock().unwrap().observe_call(scope);
    }

    /// Revoke all `turn`-scoped approvals for `turn_id` (`turn_ended` / interrupt).
    pub fn end_turn(&self, turn_id: &str) {
        self.session.lock().unwrap().end_turn(turn_id);
    }

    /// Subscribe to a Unix [`TurnLifecycle`] so socket closure revokes `turn` approvals immediately.
    #[cfg(unix)]
    pub fn register_turn(&self, turn: &Arc<TurnLifecycle>) {
        let should_register = {
            let mut state = self.session.lock().unwrap();
            if state.watched_turns.iter().any(|id| id == turn.id()) {
                false
            } else {
                if state.watched_turns.len() == MAX_RETIRED_TURNS {
                    state.watched_turns.pop_front();
                }
                state.watched_turns.push_back(turn.id().to_owned());
                true
            }
        };
        if should_register {
            let session = Arc::clone(&self.session);
            let turn_id = turn.id().to_owned();
            turn.on_end(move || {
                session.lock().unwrap().expire_watched_turn(&turn_id);
            });
        }
    }

    /// The non-interactive origin tiers of `evaluate_with` (§4.6), for a gate that only ever
    /// refuses: managed origin, managed default, user origin, this thread's session `Blocked`
    /// set and the saved `sites.toml`, then the user default. `true` means the origin is denied;
    /// a saved file that cannot be read safely denies too. Nothing is ever prompted here.
    pub fn denies_origin(
        &self,
        config: &BrowserConfig,
        origin: &str,
        scope: &CallScope,
        turn_live: bool,
    ) -> bool {
        // The same canonical form navigation records its decisions under; anything else denies.
        let Some(canonical) = canonical_origin(origin) else {
            return true;
        };
        let canonical = canonical.as_str();
        let tiers = config.origin_access_tiers(canonical);
        let policy = tiers.to_origin_policy();
        for access in [
            tiers.managed_origin_access,
            tiers.managed_default_access,
            tiers.user_origin_access,
        ] {
            if let Some(access) = access {
                return access == Access::Deny;
            }
        }
        if let Some(hit) = self.session_hit_aliased(
            scope,
            canonical,
            policy.access_approval_lifetime,
            turn_live,
        ) {
            return hit == SessionHit::Blocked;
        }
        match self.saved_origin_aliased(canonical) {
            Ok(Some(Access::Deny)) | Err(_) => return true,
            Ok(Some(Access::Allow)) if policy.persistent_approval_permitted => return false,
            Ok(Some(Access::Allow)) | Ok(None) => {}
        }
        tiers.user_default_access == Some(Access::Deny)
    }

    /// Session decision for `canonical`, alias-aware. The plain and the trailing-dot spelling
    /// are one server (RT-02): a block on either one holds for both; an approval never crosses
    /// to the other spelling. Shared by `evaluate_with` and `denies_origin`.
    fn session_hit_aliased(
        &self,
        scope: &CallScope,
        canonical: &str,
        lifetime: ApprovalLifetime,
        is_live: bool,
    ) -> Option<SessionHit> {
        let mut hit_own = None;
        let spellings = std::iter::once(canonical.to_owned()).chain(crate::config::dot_twin(canonical));
        for (index, spelling) in spellings.enumerate() {
            match self
                .session
                .lock()
                .unwrap()
                .lookup(scope, &spelling, lifetime, is_live)
            {
                Some(SessionHit::Blocked) => return Some(SessionHit::Blocked),
                Some(hit) if index == 0 => hit_own = Some(hit),
                _ => {}
            }
        }
        hit_own
    }

    /// Saved `sites.toml` decision for `canonical`, alias-aware: a saved deny on either spelling
    /// denies both, an unreadable file on either fails closed.
    fn saved_origin_aliased(&self, canonical: &str) -> io::Result<Option<Access>> {
        let own = self.saved_store.load_origin(canonical);
        match crate::config::dot_twin(canonical) {
            Some(alias) => match (own, self.saved_store.load_origin(&alias)) {
                (Err(e), _) | (_, Err(e)) => Err(e),
                (_, Ok(Some(Access::Deny))) => Ok(Some(Access::Deny)),
                (own, Ok(_)) => own,
            },
            None => own,
        }
    }

    /// Evaluate `target` for a live MCP [`Call`].
    pub fn evaluate_call<W: Write>(
        &self,
        target: &ValidatedUrl,
        call: &Call<'_, W>,
    ) -> OriginVerdict {
        #[cfg(unix)]
        if let Some(turn) = call.turn() {
            self.register_turn(turn);
        }
        self.evaluate_with(
            target,
            call.scope(),
            || {
                let live = !call.is_cancelled() && call.is_turn_live();
                if !live && let Some(tid) = call.scope().turn_id.as_deref() {
                    self.end_turn(tid);
                }
                live
            },
            |prompt| call.authorize(prompt),
        )
    }

    /// Whether the air gap is on for this conversation. A level that cannot be read is on.
    pub fn airgapped(&self, thread_id: Option<&str>) -> bool {
        (self.airgap_reader)(thread_id) == ragon_airgapped::Level::On
    }

    /// Evaluate `target` with explicit scope, turn-liveness probe, and elicitation callback.
    pub fn evaluate_with(
        &self,
        target: &ValidatedUrl,
        scope: &CallScope,
        turn_live: impl Fn() -> bool,
        elicit: impl FnOnce(&ApprovalPrompt) -> Outcome,
    ) -> OriginVerdict {
        // 0. `/airgapped on` unconditionally denies every non-loopback, non-file, non-blank URL
        // before consulting configuration, session grants, or saved approvals (§9.2).
        if (self.airgap_reader)(scope.thread_id.as_deref()) == ragon_airgapped::Level::On
            && !target.allowed_when_airgapped()
        {
            return OriginVerdict::Deny {
                reason: OriginDenyReason::Airgapped,
                message: target.airgapped_message(),
            };
        }

        let config = match BrowserConfig::load(&self.codex_home, &self.requirements_file) {
            Ok(cfg) => cfg,
            Err(_) => {
                return OriginVerdict::Deny {
                    reason: OriginDenyReason::ConfigError,
                    message: "could not read browser configuration".to_owned(),
                };
            }
        };
        if !config.enabled() {
            return OriginVerdict::Deny {
                reason: OriginDenyReason::BrowserDisabled,
                message: "browser use is disabled".to_owned(),
            };
        }

        self.observe_call(scope);

        match target {
            ValidatedUrl::AboutBlank => OriginVerdict::Allow(AllowSource::AboutBlank),
            ValidatedUrl::File { .. } => {
                let tiers = config.origin_access_tiers("");
                if let Some(access) = tiers.managed_default_access {
                    return match access {
                        Access::Allow => OriginVerdict::Allow(AllowSource::ManagedDefault),
                        Access::Deny => OriginVerdict::Deny {
                            reason: OriginDenyReason::ManagedDefault,
                            message: "navigation to file:// is denied by browser policy".to_owned(),
                        },
                    };
                }
                if let Some(access) = tiers.user_default_access {
                    return match access {
                        Access::Allow => OriginVerdict::Allow(AllowSource::UserDefault),
                        Access::Deny => OriginVerdict::Deny {
                            reason: OriginDenyReason::UserDefault,
                            message: "navigation to file:// is denied by browser policy".to_owned(),
                        },
                    };
                }
                OriginVerdict::Allow(AllowSource::LocalReachDefault)
            }
            ValidatedUrl::Loopback { origin, .. }
            | ValidatedUrl::Lan { origin, .. }
            | ValidatedUrl::Internet { origin, .. } => {
                let Some(canonical) = canonical_origin(origin) else {
                    return OriginVerdict::Deny {
                        reason: OriginDenyReason::InvalidOrigin,
                        message: "invalid origin for browser policy".to_owned(),
                    };
                };
                let tiers = config.origin_access_tiers(&canonical);
                let policy = tiers.to_origin_policy();

                // 1. Managed requirements `origins."<o>".access` (§4.6).
                if let Some(access) = tiers.managed_origin_access {
                    return match access {
                        Access::Allow => OriginVerdict::Allow(AllowSource::ManagedOrigin),
                        Access::Deny => OriginVerdict::Deny {
                            reason: OriginDenyReason::ManagedOrigin,
                            message: format!("navigation to {canonical} is denied by browser policy"),
                        },
                    };
                }

                // 2. Managed requirements `default_origin_policy.access` (§4.6: requirements win).
                if let Some(access) = tiers.managed_default_access {
                    return match access {
                        Access::Allow => OriginVerdict::Allow(AllowSource::ManagedDefault),
                        Access::Deny => OriginVerdict::Deny {
                            reason: OriginDenyReason::ManagedDefault,
                            message: format!("navigation to {canonical} is denied by browser policy"),
                        },
                    };
                }

                // 3. User `origins."<o>".access` (`$CODEX_HOME/config.toml`).
                if let Some(access) = tiers.user_origin_access {
                    return match access {
                        Access::Allow => OriginVerdict::Allow(AllowSource::UserOrigin),
                        Access::Deny => OriginVerdict::Deny {
                            reason: OriginDenyReason::UserOrigin,
                            message: format!("navigation to {canonical} is denied by browser policy"),
                        },
                    };
                }

                // 4. Session (`turn`, `thread`, thread `deny`) and saved (`sites.toml` `always`) decisions.
                let is_live = turn_live();
                let session_hit = self.session_hit_aliased(
                    scope,
                    &canonical,
                    policy.access_approval_lifetime,
                    is_live,
                );
                if let Some(hit) = session_hit {
                    return match hit {
                        SessionHit::Blocked => OriginVerdict::Deny {
                            reason: OriginDenyReason::SessionDenied,
                            message: DENIED_BY_USER_MESSAGE.to_owned(),
                        },
                        SessionHit::TurnAllow => OriginVerdict::Allow(AllowSource::SessionTurn),
                        SessionHit::ThreadAllow => OriginVerdict::Allow(AllowSource::SessionThread),
                    };
                }

                let saved = self.saved_origin_aliased(&canonical);
                match saved {
                    Ok(Some(Access::Deny)) => {
                        return OriginVerdict::Deny {
                            reason: OriginDenyReason::SavedDenied,
                            message: DENIED_BY_USER_MESSAGE.to_owned(),
                        };
                    }
                    Ok(Some(Access::Allow)) if policy.persistent_approval_permitted => {
                        return OriginVerdict::Allow(AllowSource::SavedAlways);
                    }
                    Ok(Some(Access::Allow)) | Ok(None) => {}
                    Err(_) => {
                        return OriginVerdict::Deny {
                            reason: OriginDenyReason::ConfigError,
                            message: unreadable_sites_message(&self.codex_home),
                        };
                    }
                }

                // 5. User `default_origin_policy.access` (`$CODEX_HOME/config.toml`).
                if let Some(access) = tiers.user_default_access {
                    return match access {
                        Access::Allow => OriginVerdict::Allow(AllowSource::UserDefault),
                        Access::Deny => OriginVerdict::Deny {
                            reason: OriginDenyReason::UserDefault,
                            message: format!("navigation to {canonical} is denied by browser policy"),
                        },
                    };
                }

                // 6. Built-in reachability defaults when `default_origin_policy.access` is absent (§4.6, §7.1).
                match target {
                    ValidatedUrl::Loopback { .. } => {
                        OriginVerdict::Allow(AllowSource::LocalReachDefault)
                    }
                    // A LAN target that is link-local, metadata, CGNAT, wildcard or an internal
                    // name keeps the prompt (D1, §7.1) instead of the LAN default.
                    ValidatedUrl::Lan { .. } if !is_never_silent_target(target.as_str()) => {
                        OriginVerdict::Allow(AllowSource::LocalReachDefault)
                    }
                    ValidatedUrl::Lan { .. } | ValidatedUrl::Internet { .. } => {
                        // BR-3: reading a new site raises no prompt; the gated actions still ask
                        // (`mutations.rs`). A policy copy asking, or one that cannot be read,
                        // keeps the prompt.
                        // Never silent for a metadata, link-local, CGNAT or wildcard address
                        // or an internal name (D1, the safer reading of BR-3): those keep the
                        // prompt whatever `new_sites` says. Where the policy module is not
                        // built the conservative decision stays: the prompt below.
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        if !is_never_silent_target(target.as_str())
                            && MutationPolicy::load(&self.codex_home, &self.requirements_file)
                                .new_sites()
                                == NewSiteSetting::Read
                        {
                            return OriginVerdict::Allow(AllowSource::NewSiteReadDefault);
                        }
                        if !is_live || self.is_scope_turn_ended(scope) {
                            return OriginVerdict::Deny {
                                reason: OriginDenyReason::Elicited(DenyReason::TurnEnded),
                                message: NEEDS_APPROVAL_MESSAGE.to_owned(),
                            };
                        }
                        let prompt = ApprovalPrompt::custom(
                            &format!("Open internet origin {canonical}?"),
                            ChoiceSet::for_origin_access(&policy),
                            None,
                        )
                        .about("open origin", &canonical);
                        let outcome = elicit(&prompt);
                        if !turn_live() || self.is_scope_turn_ended(scope) {
                            return OriginVerdict::Deny {
                                reason: OriginDenyReason::Elicited(DenyReason::TurnEnded),
                                message: NEEDS_APPROVAL_MESSAGE.to_owned(),
                            };
                        }
                        self.apply_elicited_outcome(scope, &canonical, outcome, &policy)
                    }
                    ValidatedUrl::AboutBlank | ValidatedUrl::File { .. } => unreachable!(),
                }
            }
        }
    }

    fn is_scope_turn_ended(&self, scope: &CallScope) -> bool {
        let Some(turn_id) = scope.turn_id.as_deref() else {
            return false;
        };
        self.session
            .lock()
            .unwrap()
            .is_turn_ended(scope.thread_id.as_deref(), turn_id)
    }

    fn apply_elicited_outcome(
        &self,
        scope: &CallScope,
        canonical: &str,
        outcome: Outcome,
        policy: &OriginPolicy,
    ) -> OriginVerdict {
        match outcome {
            Outcome::Approved(Grant::Once) => {
                OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
            }
            Outcome::Approved(Grant::Turn) => {
                match self
                    .session
                    .lock()
                    .unwrap()
                    .record_turn_allow(scope, canonical)
                {
                    Ok(()) => OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Turn)),
                    Err(reason) => OriginVerdict::Deny {
                        reason: OriginDenyReason::Elicited(reason),
                        message: NEEDS_APPROVAL_MESSAGE.to_owned(),
                    },
                }
            }
            Outcome::Approved(Grant::Thread) => {
                if policy.access_approval_lifetime == ApprovalLifetime::Turn {
                    // Requirements `access_approval_lifetime = "turn"` caps thread lifetime to turn.
                    match self
                        .session
                        .lock()
                        .unwrap()
                        .record_turn_allow(scope, canonical)
                    {
                        Ok(()) => OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Turn)),
                        Err(reason) => OriginVerdict::Deny {
                            reason: OriginDenyReason::Elicited(reason),
                            message: NEEDS_APPROVAL_MESSAGE.to_owned(),
                        },
                    }
                } else {
                    match self
                        .session
                        .lock()
                        .unwrap()
                        .record_thread_allow(scope, canonical)
                    {
                        Ok(()) => {
                            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Thread))
                        }
                        Err(reason) => OriginVerdict::Deny {
                            reason: OriginDenyReason::Elicited(reason),
                            message: NEEDS_APPROVAL_MESSAGE.to_owned(),
                        },
                    }
                }
            }
            Outcome::Approved(Grant::Always) => {
                if !policy.persistent_approval_permitted {
                    return OriginVerdict::Deny {
                        reason: OriginDenyReason::Elicited(DenyReason::PolicyDenied),
                        message: NEEDS_APPROVAL_MESSAGE.to_owned(),
                    };
                }
                match self
                    .saved_store
                    .save_origin(canonical, Access::Allow, policy)
                {
                    Ok(()) => OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Always)),
                    Err(_) => OriginVerdict::Deny {
                        reason: OriginDenyReason::PersistenceFailed,
                        message: "could not persist browser origin approval".to_owned(),
                    },
                }
            }
            Outcome::Denied(DenyReason::UserDenied) => {
                self.session
                    .lock()
                    .unwrap()
                    .record_thread_block(scope, canonical);
                OriginVerdict::Deny {
                    reason: OriginDenyReason::Elicited(DenyReason::UserDenied),
                    message: DENIED_BY_USER_MESSAGE.to_owned(),
                }
            }
            Outcome::Denied(reason) => OriginVerdict::Deny {
                reason: OriginDenyReason::Elicited(reason),
                message: Outcome::Denied(reason)
                    .denial_message()
                    .unwrap_or(NEEDS_APPROVAL_MESSAGE)
                    .to_owned(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elicit::Decision;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn make_scope(thread_id: Option<&str>, turn_id: Option<&str>) -> CallScope {
        let mut meta = serde_json::Map::new();
        if let Some(tid) = thread_id {
            meta.insert("threadId".into(), json!(tid));
        }
        if let Some(uid) = turn_id {
            let mut tm = serde_json::Map::new();
            tm.insert("turn_id".into(), json!(uid));
            if let Some(tid) = thread_id {
                tm.insert("thread_id".into(), json!(tid));
            }
            meta.insert("x-codex-turn-metadata".into(), Value::Object(tm));
        }
        CallScope::from_params(&json!({ "_meta": meta }))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    #[test]
    fn new_site_read_setting_cannot_grant_access_without_a_policy_reader() {
        let home = tempfile::tempdir().unwrap();
        let reqs = home.path().join("requirements.toml");
        std::fs::write(home.path().join("browser-policy.toml"), "new_sites = \"read\"\n").unwrap();
        let gate = OriginGate::with_airgap_reader(home.path().to_path_buf(), reqs, |_| {
            ragon_airgapped::Level::Off
        });
        let asked = std::cell::Cell::new(false);
        let result = gate.evaluate_with(
            &validate_navigation_url("https://new-site.example/").unwrap(),
            &make_scope(Some("thr-1"), Some("turn-1")),
            || true,
            |_| {
                asked.set(true);
                Outcome::Denied(DenyReason::Declined)
            },
        );
        assert!(asked.get());
        assert!(matches!(result, OriginVerdict::Deny { .. }));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_new_internet_site_is_read_without_a_prompt_unless_something_decided_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        let gate = OriginGate::with_airgap_reader(home.clone(), reqs.clone(), |_| {
            ragon_airgapped::Level::Off
        });
        let scope = make_scope(Some("thr-1"), Some("turn-1"));
        let url = |u: &str| validate_navigation_url(u).unwrap();
        let no_prompt = |_: &ApprovalPrompt| -> Outcome { panic!("a new site must not prompt") };
        // 1. The default: allowed, nothing asked.
        assert_eq!(
            gate.evaluate_with(
                &url("https://new-site.example/a"),
                &scope,
                || true,
                no_prompt
            ),
            OriginVerdict::Allow(AllowSource::NewSiteReadDefault)
        );
        // 2. A managed or user rule still wins, both ways.
        std::fs::write(
            &reqs,
            "[browser_use.origins.\"https://blocked.example\"]\naccess = \"deny\"\n",
        )
        .unwrap();
        assert!(matches!(
            gate.evaluate_with(&url("https://blocked.example/"), &scope, || true, no_prompt),
            OriginVerdict::Deny { .. }
        ));
        std::fs::remove_file(&reqs).unwrap();
        // 3. `/airgapped on` still refuses it.
        let airgapped = OriginGate::with_airgap_reader(home.clone(), reqs.clone(), |_| {
            ragon_airgapped::Level::On
        });
        assert!(matches!(
            airgapped.evaluate_with(
                &url("https://new-site.example/"),
                &scope,
                || true,
                no_prompt
            ),
            OriginVerdict::Deny {
                reason: OriginDenyReason::Airgapped,
                ..
            }
        ));
        // 4. A copy of the policy asking (user or managed), or one that cannot be read, keeps the
        // prompt; a value it does not know asks too.
        for text in [
            "new_sites = \"ask\"\n",
            "new_sites = \"anything\"\n",
            "new_sites = true\n",
            "= broken",
            "mystery = 1\n",
        ] {
            let sub = tempfile::tempdir().unwrap();
            let h = sub.path().to_path_buf();
            crate::policy::write_user_policy(&h, text);
            let g = OriginGate::with_airgap_reader(h.clone(), h.join("requirements.toml"), |_| {
                ragon_airgapped::Level::Off
            });
            let asked = std::cell::Cell::new(false);
            let verdict = g.evaluate_with(
                &url("https://new-site.example/"),
                &scope,
                || true,
                |_| {
                    asked.set(true);
                    Outcome::Denied(DenyReason::Declined)
                },
            );
            assert!(asked.get(), "{text:?} did not keep the prompt");
            assert!(matches!(verdict, OriginVerdict::Deny { .. }), "{text:?}");
        }
        let managed = tempfile::tempdir().unwrap();
        let mh = managed.path().to_path_buf();
        std::fs::write(mh.join("browser-policy.toml"), "new_sites = \"ask\"\n").unwrap();
        let g = OriginGate::with_airgap_reader(mh.clone(), mh.join("requirements.toml"), |_| {
            ragon_airgapped::Level::Off
        });
        let asked = std::cell::Cell::new(false);
        let _ = g.evaluate_with(
            &url("https://new-site.example/"),
            &scope,
            || true,
            |_| {
                asked.set(true);
                Outcome::Denied(DenyReason::Declined)
            },
        );
        assert!(asked.get(), "a managed `ask` did not keep the prompt");
    }

    #[test]
    fn defaults_allow_loopback_lan_and_file_while_internet_link_local_and_metadata_ask() {
        let dir = tempfile::tempdir().unwrap();
        let reqs = dir.path().join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(dir.path());
        let gate = OriginGate::with_airgap_reader(dir.path().to_path_buf(), reqs, |_| {
            ragon_airgapped::Level::Off
        });
        let scope = make_scope(Some("thr-1"), Some("turn-1"));

        let auto_allowed = [
            "about:blank",
            "file:///tmp/local.html",
            "http://127.0.0.1:8080/app",
            "http://127.250.1.9:3000/test",
            "http://[::1]:8000/",
            "http://[::ffff:127.0.0.1]:9000/",
            "http://localhost:5173/",
            "http://api.localhost:8080/",
            "http://localhost.:8080/",
            "http://10.0.1.5/status",
            "http://172.16.0.1/admin",
            "http://172.31.255.254/metrics",
            "http://192.168.1.42:8080/",
            "http://[fd12:3456:789a::1]:8443/ula",
        ];
        for raw in auto_allowed {
            let url = validate_navigation_url(raw).unwrap();
            let prompts = AtomicUsize::new(0);
            let verdict = gate.evaluate_with(
                &url,
                &scope,
                || true,
                |_| {
                    prompts.fetch_add(1, Ordering::SeqCst);
                    Outcome::Denied(DenyReason::UserDenied)
                },
            );
            assert!(verdict.is_allowed(), "expected `{raw}` to be auto-allowed: {verdict:?}");
            assert_eq!(prompts.load(Ordering::SeqCst), 0, "`{raw}` must not elicit");
        }

        // Public IPs, non-RFC1918 ranges, cloud metadata (IPv4, mapped IPv6, ECS, EC2 IPv6), and public domains must elicit.
        let internet_targets = [
            "https://example.com/docs",
            "http://93.184.216.34/",
            "http://172.15.255.1/",
            "http://172.32.0.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://169.254.170.2/v2/credentials",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://169.254.12.34:9000/node",
            "http://[fe80::1234]:8080/link",
        ];
        for (idx, raw) in internet_targets.iter().enumerate() {
            let url = validate_navigation_url(raw).unwrap();
            let call_scope = make_scope(Some(&format!("thr-net-{idx}")), Some("turn-1"));
            let prompts = AtomicUsize::new(0);
            let verdict = gate.evaluate_with(
                &url,
                &call_scope,
                || true,
                |_| {
                    prompts.fetch_add(1, Ordering::SeqCst);
                    Outcome::Approved(Grant::Once)
                },
            );
            assert_eq!(prompts.load(Ordering::SeqCst), 1, "`{raw}` must elicit");
            assert_eq!(
                verdict,
                OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
            );
        }
    }

    #[test]
    fn a_file_url_that_names_another_computer_is_refused() {
        for raw in ["file://evil.example/share/a.html", "file://10.0.0.5/a.html", "file://[::1]/a.html"] {
            let error = validate_navigation_url(raw).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{raw}");
        }
        for raw in ["file:///tmp/a.html", "file://localhost/tmp/a.html", "file://LOCALHOST/tmp/a.html"] {
            let target = validate_navigation_url(raw).unwrap();
            assert_eq!(target, ValidatedUrl::File { url: "file:///tmp/a.html".to_owned() }, "{raw}");
        }
    }

    #[test]
    fn airgapped_on_denies_internet_and_lan_without_asking_even_when_preapproved() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        std::fs::write(
            &reqs,
            r#"
            [browser_use.origins."https://corp.example"]
            access = "allow"
            "#,
        )
        .unwrap();
        std::fs::write(
            home.join("config.toml"),
            r#"
            [browser_use.default_origin_policy]
            access = "allow"
            "#,
        )
        .unwrap();

        let airgap_on = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&airgap_on);
        let gate = OriginGate::with_airgap_reader(home, reqs, move |_| {
            if flag.load(Ordering::SeqCst) {
                ragon_airgapped::Level::On
            } else {
                ragon_airgapped::Level::Off
            }
        });
        let scope = make_scope(Some("thr-ag"), Some("turn-1"));

        // Seed a saved `Always` decision while airgapped is off.
        gate.saved_store()
            .save_origin(
                "https://saved.example",
                Access::Allow,
                &OriginPolicy {
                    access: None,
                    downloads: None,
                    access_approval_lifetime: ApprovalLifetime::Thread,
                    persistent_approval_permitted: true,
                },
            )
            .unwrap();

        airgap_on.store(true, Ordering::SeqCst);

        for forbidden_under_airgap in [
            "https://corp.example/",
            "https://saved.example/",
            "https://unknown.example/",
            "http://192.168.1.20:8080/",
            "http://10.0.0.5/",
            "http://169.254.10.20/",
            "http://[fe80::1]/",
        ] {
            let target = validate_navigation_url(forbidden_under_airgap).unwrap();
            let prompts = AtomicUsize::new(0);
            let verdict = gate.evaluate_with(
                &target,
                &scope,
                || true,
                |_| {
                    prompts.fetch_add(1, Ordering::SeqCst);
                    Outcome::Approved(Grant::Always)
                },
            );
            assert_eq!(
                prompts.load(Ordering::SeqCst),
                0,
                "airgapped mode must never elicit for `{forbidden_under_airgap}`"
            );
            assert!(matches!(
                verdict,
                OriginVerdict::Deny {
                    reason: OriginDenyReason::Airgapped,
                    ..
                }
            ));
        }

        // Loopback, file:, and about:blank remain allowed under `/airgapped on`.
        for allowed_under_airgap in [
            "about:blank",
            "file:///tmp/index.html",
            "http://127.0.0.1:8000/",
            "http://[::1]:8000/",
            "http://localhost:3000/",
        ] {
            let target = validate_navigation_url(allowed_under_airgap).unwrap();
            let verdict = gate.evaluate_with(&target, &scope, || true, |_| unreachable!());
            assert!(verdict.is_allowed(), "{allowed_under_airgap}");
        }
    }

    struct FailingStore;

    impl SavedOriginsStore for FailingStore {
        fn load_origin(&self, _origin: &str) -> io::Result<Option<Access>> {
            Err(io::Error::other("corrupt"))
        }

        fn save_origin(&self, _: &str, _: Access, _: &OriginPolicy) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn denies_origin_holds_for_both_spellings_of_a_session_or_saved_block() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        let store = Arc::new(MemorySavedOriginsStore::new());
        let gate = OriginGate::with_airgap_and_store(
            home.clone(),
            reqs.clone(),
            |_| ragon_airgapped::Level::Off,
            store.clone(),
        );
        let scope = make_scope(Some("thr-dot"), Some("turn-1"));
        let config = BrowserConfig::load(&home, &reqs).unwrap();
        let denies = |origin: &str| gate.denies_origin(&config, origin, &scope, true);
        assert!(!denies("https://nobody.example"));
        assert!(!denies("https://nobody.example."));
        // A saved deny written for one spelling holds for the other.
        let policy = config.origin_access_tiers("https://saved.example").to_origin_policy();
        store.save_origin("https://saved.example.", Access::Deny, &policy).unwrap();
        assert!(denies("https://saved.example."));
        assert!(denies("https://saved.example"));
        store.save_origin("https://saved2.example", Access::Deny, &policy).unwrap();
        assert!(denies("https://saved2.example."));
        // A session denial of one spelling holds for the other.
        let target = validate_navigation_url("https://sess.example./").unwrap();
        let verdict = gate.evaluate_with(&target, &scope, || true, |_| {
            Outcome::Denied(DenyReason::UserDenied)
        });
        assert!(!verdict.is_allowed());
        assert!(denies("https://sess.example."));
        assert!(denies("https://sess.example"));
    }

    #[test]
    fn denies_origin_follows_the_non_interactive_tiers_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        let store = Arc::new(MemorySavedOriginsStore::new());
        let gate = OriginGate::with_airgap_and_store(
            home.clone(),
            reqs.clone(),
            |_| ragon_airgapped::Level::Off,
            store.clone(),
        );
        let scope = make_scope(Some("thr-mut"), Some("turn-1"));
        // A session grant made before the user default tightens (the prompt is skipped once denied).
        let granted = validate_navigation_url("https://s-allow.example/").unwrap();
        gate.evaluate_with(&granted, &scope, || true, |_| {
            Outcome::Approved(Grant::Thread)
        });
        std::fs::write(
            home.join("config.toml"),
            r#"
            [browser_use.default_origin_policy]
            access = "deny"
            [browser_use.origins."https://u-allow.example"]
            access = "allow"
            "#,
        )
        .unwrap();
        let config = BrowserConfig::load(&home, &reqs).unwrap();
        let denies = |origin: &str| gate.denies_origin(&config, origin, &scope, true);

        // The user default denies; an explicit user origin, a saved allow and a session grant
        // each beat it (the same order as navigation).
        assert!(denies("https://plain.example"));
        assert!(!denies("https://u-allow.example"));
        let policy = config
            .origin_access_tiers("https://saved.example")
            .to_origin_policy();
        store
            .save_origin("https://saved.example", Access::Allow, &policy)
            .unwrap();
        assert!(!denies("https://saved.example"));
        assert!(!denies("https://s-allow.example"));

        // A saved deny and a session block refuse even where the user default would allow.
        std::fs::write(
            home.join("config.toml"),
            "[browser_use.default_origin_policy]\naccess = \"allow\"\n",
        )
        .unwrap();
        let config = BrowserConfig::load(&home, &reqs).unwrap();
        let denies = |origin: &str| gate.denies_origin(&config, origin, &scope, true);
        assert!(!denies("https://plain.example"));
        store
            .save_origin("https://saved-deny.example", Access::Deny, &policy)
            .unwrap();
        assert!(denies("https://saved-deny.example"));
        gate.session
            .lock()
            .unwrap()
            .thread_mut("thr-mut")
            .thread_blocks
            .insert("https://blocked.example".to_owned());
        assert!(denies("https://blocked.example"));
        // Another thread's block does not leak into this one.
        let other = make_scope(Some("thr-other"), Some("turn-1"));
        assert!(!gate.denies_origin(&config, "https://blocked.example", &other, true));

        // A saved-origins file that cannot be read safely denies everything it would be asked.
        let broken = OriginGate::with_airgap_and_store(
            home.clone(),
            reqs.clone(),
            |_| ragon_airgapped::Level::Off,
            Arc::new(FailingStore),
        );
        assert!(broken.denies_origin(&config, "https://plain.example", &scope, true));
    }

    #[test]
    fn denies_origin_checks_both_spellings_of_a_session_block_and_a_saved_deny() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        let store = Arc::new(MemorySavedOriginsStore::new());
        let gate = OriginGate::with_airgap_and_store(
            home.clone(),
            reqs.clone(),
            |_| ragon_airgapped::Level::Off,
            store.clone(),
        );
        let scope = make_scope(Some("thr-alias"), Some("turn-1"));
        let config = BrowserConfig::load(&home, &reqs).unwrap();
        let policy = config.origin_access_tiers("https://x.example").to_origin_policy();
        for blocked in ["https://sess.example", "https://sess-dot.example."] {
            gate.session
                .lock()
                .unwrap()
                .thread_mut("thr-alias")
                .thread_blocks
                .insert(blocked.to_owned());
        }
        for denied in ["https://saved.example", "https://saved-dot.example."] {
            store.save_origin(denied, Access::Deny, &policy).unwrap();
        }
        for origin in [
            "https://sess.example",
            "https://sess.example.",
            "https://sess-dot.example",
            "https://sess-dot.example.",
            "https://saved.example",
            "https://saved.example.",
            "https://saved-dot.example",
            "https://saved-dot.example.",
        ] {
            assert!(gate.denies_origin(&config, origin, &scope, true), "{origin}");
        }
        assert!(!gate.denies_origin(&config, "https://other.example", &scope, true));
        assert!(!gate.denies_origin(&config, "https://other.example.", &scope, true));
    }

    #[test]
    fn a_link_local_lan_target_obeys_explicit_policy_and_airgap_before_the_prompt_rule() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        std::fs::write(
            home.join("config.toml"),
            "[browser_use.origins.\"http://169.254.12.34:9000\"]\naccess = \"allow\"\n",
        )
        .unwrap();
        let airgap = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&airgap);
        let gate = OriginGate::with_airgap_reader(home, reqs, move |_| {
            if flag.load(Ordering::SeqCst) {
                ragon_airgapped::Level::On
            } else {
                ragon_airgapped::Level::Off
            }
        });
        let scope = make_scope(Some("thr-ll"), Some("turn-1"));
        let url = validate_navigation_url("http://169.254.12.34:9000/node").unwrap();
        let v = gate.evaluate_with(&url, &scope, || true, |_| panic!("explicit allow must not prompt"));
        assert_eq!(v, OriginVerdict::Allow(AllowSource::UserOrigin));
        airgap.store(true, Ordering::SeqCst);
        let v = gate.evaluate_with(&url, &scope, || true, |_| panic!("airgap must not prompt"));
        assert!(matches!(v, OriginVerdict::Deny { reason: OriginDenyReason::Airgapped, .. }));
    }

    #[test]
    fn enforces_every_origin_precedence_tier_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        let user = home.join("config.toml");
        let gate = OriginGate::with_airgap_reader(home.clone(), reqs.clone(), |_| {
            ragon_airgapped::Level::Off
        });
        let scope = make_scope(Some("thr-prec"), Some("turn-1"));

        // Seed session Thread allow on `s-allow.example`, session Deny on `s-deny.example`,
        // and saved Always allow on `saved.example`.
        let s_allow = validate_navigation_url("https://s-allow.example/").unwrap();
        let s_deny = validate_navigation_url("https://s-deny.example/").unwrap();
        let saved = validate_navigation_url("https://saved.example/").unwrap();
        assert_eq!(
            gate.evaluate_with(&s_allow, &scope, || true, |_| Outcome::Approved(Grant::Thread)),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Thread))
        );
        assert!(matches!(
            gate.evaluate_with(&s_deny, &scope, || true, |_| Outcome::Denied(
                DenyReason::UserDenied
            )),
            OriginVerdict::Deny {
                reason: OriginDenyReason::Elicited(DenyReason::UserDenied),
                ..
            }
        ));
        assert_eq!(
            gate.evaluate_with(&saved, &scope, || true, |_| Outcome::Approved(Grant::Always)),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Always))
        );

        // Tier 4 (`user.default_origin_policy.access`) loses to Tier 3 (session & saved decisions),
        // while deciding origins with no higher rule.
        std::fs::write(
            &user,
            r#"
            [browser_use.default_origin_policy]
            access = "deny"
            [browser_use.origins."https://u-allow.example"]
            access = "allow"
            [browser_use.origins."https://saved.example"]
            access = "deny"
            "#,
        )
        .unwrap();

        // `s-allow.example` (session Thread) beats `user.default_origin_policy = "deny"`.
        assert_eq!(
            gate.evaluate_with(&s_allow, &scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SessionThread)
        );
        // `saved.example` has explicit `user.origins` = "deny" (Tier 2), which beats saved Always (Tier 3)!
        assert!(matches!(
            gate.evaluate_with(&saved, &scope, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::UserOrigin,
                ..
            }
        ));
        // `u-allow.example` has explicit `user.origins` = "allow" (Tier 2), beating `user.default_origin_policy = "deny"`.
        let u_allow = validate_navigation_url("https://u-allow.example/").unwrap();
        assert_eq!(
            gate.evaluate_with(&u_allow, &scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::UserOrigin)
        );
        // Undecided origin hits `user.default_origin_policy = "deny"` (Tier 4) without eliciting.
        let other = validate_navigation_url("https://other.example/").unwrap();
        assert!(matches!(
            gate.evaluate_with(&other, &scope, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::UserDefault,
                ..
            }
        ));
        // `file://` also obeys `default_origin_policy.access = "deny"`.
        let file_url = validate_navigation_url("file:///tmp/a.html").unwrap();
        assert!(matches!(
            gate.evaluate_with(&file_url, &scope, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::UserDefault,
                ..
            }
        ));

        // Flip `user.default_origin_policy = "allow"` and remove `saved.example` from `user.origins`:
        // session block (`s-deny.example`) still beats `user.default_origin_policy = "allow"`,
        // and `saved.example` is allowed via `SavedAlways`.
        std::fs::write(
            &user,
            r#"
            [browser_use.default_origin_policy]
            access = "allow"
            "#,
        )
        .unwrap();
        assert!(matches!(
            gate.evaluate_with(&s_deny, &scope, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::SessionDenied,
                ..
            }
        ));
        assert_eq!(
            gate.evaluate_with(&saved, &scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SavedAlways)
        );
        assert_eq!(
            gate.evaluate_with(&other, &scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::UserDefault)
        );

        // Tier 1 (managed requirements) overrides user origins, session grants, and saved grants.
        std::fs::write(
            &user,
            r#"
            [browser_use.origins."https://s-allow.example"]
            access = "allow"
            [browser_use.origins."https://s-deny.example"]
            access = "deny"
            "#,
        )
        .unwrap();
        std::fs::write(
            &reqs,
            r#"
            [browser_use.default_origin_policy]
            access = "deny"
            [browser_use.origins."https://s-deny.example"]
            access = "allow"
            "#,
        )
        .unwrap();

        // Managed `origins."https://s-deny.example".access = "allow"` (Tier 1a) beats user deny & session block.
        assert_eq!(
            gate.evaluate_with(&s_deny, &scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::ManagedOrigin)
        );
        // Managed `default_origin_policy.access = "deny"` (Tier 1b) beats user `origins` allow and session/saved allows.
        assert!(matches!(
            gate.evaluate_with(&s_allow, &scope, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::ManagedDefault,
                ..
            }
        ));
        assert!(matches!(
            gate.evaluate_with(&saved, &scope, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::ManagedDefault,
                ..
            }
        ));
    }

    #[test]
    fn once_turn_thread_always_and_deny_lifetimes_and_turn_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        let gate = OriginGate::with_airgap_reader(home.clone(), reqs.clone(), |_| {
            ragon_airgapped::Level::Off
        });

        let thr1_turn1 = make_scope(Some("thr-1"), Some("turn-1"));
        let thr1_turn2 = make_scope(Some("thr-1"), Some("turn-2"));
        let thr2_turn1 = make_scope(Some("thr-2"), Some("turn-1"));

        // 1. `Once`: allows only that single navigation, never cached even in the same turn.
        let once_url = validate_navigation_url("https://once.example/a").unwrap();
        assert_eq!(
            gate.evaluate_with(&once_url, &thr1_turn1, || true, |_| Outcome::Approved(
                Grant::Once
            )),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
        );
        let once_prompts = AtomicUsize::new(0);
        assert_eq!(
            gate.evaluate_with(&once_url, &thr1_turn1, || true, |_| {
                once_prompts.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Once)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
        );
        assert_eq!(once_prompts.load(Ordering::SeqCst), 1);

        // 2. `Turn`: valid only for `(thr-1, turn-1)`, never shared with `thr-2`, and revoked on turn rollover or `end_turn`.
        std::fs::write(
            &reqs,
            "[browser_use.default_origin_policy]\naccess_approval_lifetime = 'turn'\n",
        )
        .unwrap();
        let turn_url = validate_navigation_url("https://turn.example/page").unwrap();
        assert_eq!(
            gate.evaluate_with(&turn_url, &thr1_turn1, || true, |prompt| {
                assert_eq!(
                    prompt.choices().choices(),
                    vec![Decision::Deny, Decision::Once, Decision::Turn, Decision::Always]
                );
                Outcome::Approved(Grant::Turn)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Turn))
        );
        // Reused within `(thr-1, turn-1)`.
        assert_eq!(
            gate.evaluate_with(&turn_url, &thr1_turn1, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SessionTurn)
        );
        // NOT reused on `thr-2` even with identical `turn-1` string.
        let thr2_prompts = AtomicUsize::new(0);
        assert_eq!(
            gate.evaluate_with(&turn_url, &thr2_turn1, || true, |_| {
                thr2_prompts.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Once)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
        );
        assert_eq!(thr2_prompts.load(Ordering::SeqCst), 1);

        // Advancing `thr-1` to `turn-2` immediately revokes `turn-1`'s approval!
        let rollover_prompts = AtomicUsize::new(0);
        assert_eq!(
            gate.evaluate_with(&turn_url, &thr1_turn2, || true, |_| {
                rollover_prompts.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Turn)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Turn))
        );
        assert_eq!(rollover_prompts.load(Ordering::SeqCst), 1);

        // Replaying retired `turn-1` on `thr-1` is rejected as `TurnEnded`.
        assert!(matches!(
            gate.evaluate_with(&turn_url, &thr1_turn1, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::Elicited(DenyReason::TurnEnded),
                ..
            }
        ));

        // Explicit `end_turn("turn-2")` revokes `turn-2`'s approval immediately.
        gate.end_turn("turn-2");
        assert!(matches!(
            gate.evaluate_with(&turn_url, &thr1_turn2, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::Elicited(DenyReason::TurnEnded),
                ..
            }
        ));
        let thr1_turn3 = make_scope(Some("thr-1"), Some("turn-3"));
        let after_end_prompts = AtomicUsize::new(0);
        assert_eq!(
            gate.evaluate_with(&turn_url, &thr1_turn3, || true, |_| {
                after_end_prompts.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Once)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
        );
        assert_eq!(after_end_prompts.load(Ordering::SeqCst), 1);

        // 3. `Thread` lifetime and dynamic cap to `Turn` when requirements sets `access_approval_lifetime = "turn"`.
        std::fs::remove_file(&reqs).unwrap();
        let thread_url = validate_navigation_url("https://thread.example/").unwrap();
        assert_eq!(
            gate.evaluate_with(&thread_url, &thr1_turn3, || true, |prompt| {
                assert_eq!(
                    prompt.choices().choices(),
                    vec![
                        Decision::Deny,
                        Decision::Once,
                        Decision::Thread,
                        Decision::Always
                    ]
                );
                Outcome::Approved(Grant::Thread)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Thread))
        );
        let thr1_turn4 = make_scope(Some("thr-1"), Some("turn-4"));
        assert_eq!(
            gate.evaluate_with(&thread_url, &thr1_turn4, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SessionThread)
        );
        // Not shared with `thr-2`.
        let thr2_turn2 = make_scope(Some("thr-2"), Some("thr2-turn-2"));
        let thr2_thread_prompts = AtomicUsize::new(0);
        let _ = gate.evaluate_with(&thread_url, &thr2_turn2, || true, |_| {
            thr2_thread_prompts.fetch_add(1, Ordering::SeqCst);
            Outcome::Approved(Grant::Once)
        });
        assert_eq!(thr2_thread_prompts.load(Ordering::SeqCst), 1);

        // Tightening requirements to `access_approval_lifetime = "turn"` caps existing `Thread` approval!
        std::fs::write(
            &reqs,
            "[browser_use.default_origin_policy]\naccess_approval_lifetime = 'turn'\n",
        )
        .unwrap();
        let capped_prompts = AtomicUsize::new(0);
        assert_eq!(
            gate.evaluate_with(&thread_url, &thr1_turn4, || true, |_| {
                capped_prompts.fetch_add(1, Ordering::SeqCst);
                // Even if caller passes `Grant::Thread` directly, gate caps it to `Turn`.
                Outcome::Approved(Grant::Thread)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Turn))
        );
        assert_eq!(capped_prompts.load(Ordering::SeqCst), 1);
        // Still valid within `turn-4`, but expires on `turn-5`!
        assert_eq!(
            gate.evaluate_with(&thread_url, &thr1_turn4, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SessionTurn)
        );
        let thr1_turn5 = make_scope(Some("thr-1"), Some("turn-5"));
        let turn5_prompts = AtomicUsize::new(0);
        let _ = gate.evaluate_with(&thread_url, &thr1_turn5, || true, |_| {
            turn5_prompts.fetch_add(1, Ordering::SeqCst);
            Outcome::Approved(Grant::Once)
        });
        assert_eq!(turn5_prompts.load(Ordering::SeqCst), 1);

        // 4. `Deny` / `Block` lifetime: cached for `thr-1` across turns without re-prompting,
        // while `thr-2` still prompts independently.
        let blocked_url = validate_navigation_url("https://blocked-session.example/").unwrap();
        let deny_verdict = gate.evaluate_with(&blocked_url, &thr1_turn5, || true, |_| {
            Outcome::Denied(DenyReason::UserDenied)
        });
        assert_eq!(
            deny_verdict,
            OriginVerdict::Deny {
                reason: OriginDenyReason::Elicited(DenyReason::UserDenied),
                message: DENIED_BY_USER_MESSAGE.to_owned(),
            }
        );
        let thr1_turn6 = make_scope(Some("thr-1"), Some("turn-6"));
        assert_eq!(
            gate.evaluate_with(&blocked_url, &thr1_turn6, || true, |_| unreachable!()),
            OriginVerdict::Deny {
                reason: OriginDenyReason::SessionDenied,
                message: DENIED_BY_USER_MESSAGE.to_owned(),
            }
        );
        let thr2_turn3 = make_scope(Some("thr-2"), Some("turn-3"));
        let thr2_block_prompts = AtomicUsize::new(0);
        assert_eq!(
            gate.evaluate_with(&blocked_url, &thr2_turn3, || true, |_| {
                thr2_block_prompts.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Once)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
        );
        assert_eq!(thr2_block_prompts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn always_persistence_honours_requirements_and_writes_0700_dir_and_0600_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex-home");
        let reqs = dir.path().join("requirements.toml");
        std::fs::write(dir.path().join("browser-policy.toml"), "new_sites = \"ask\"\n").unwrap();
        let gate = OriginGate::with_airgap_reader(home.clone(), reqs.clone(), |_| {
            ragon_airgapped::Level::Off
        });
        let scope = make_scope(Some("thr-persist"), Some("turn-1"));

        // 1. When `persistent_approval = false` in requirements, `Always` is omitted from choices
        // and `SavedOriginsStore` never creates `$CODEX_HOME/browser/sites.toml`.
        std::fs::write(
            &reqs,
            "[browser_use.default_origin_policy]\npersistent_approval = false\n",
        )
        .unwrap();
        let target = validate_navigation_url("https://persist.example/path").unwrap();
        let forbidden_verdict = gate.evaluate_with(&target, &scope, || true, |prompt| {
            assert!(!prompt.choices().choices().contains(&Decision::Always));
            // Even if a buggy caller returned `Grant::Always`, the gate refuses and never writes.
            Outcome::Approved(Grant::Always)
        });
        assert!(matches!(
            forbidden_verdict,
            OriginVerdict::Deny {
                reason: OriginDenyReason::Elicited(DenyReason::PolicyDenied),
                ..
            }
        ));
        assert!(!home.join("browser").exists());

        // Direct store call also refuses when `!persistent_approval_permitted`.
        let store = FileSavedOriginsStore::new(home.clone());
        assert_eq!(
            store
                .save_origin(
                    "https://persist.example",
                    Access::Allow,
                    &OriginPolicy {
                        access: None,
                        downloads: None,
                        access_approval_lifetime: ApprovalLifetime::Thread,
                        persistent_approval_permitted: false,
                    }
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!home.join("browser").exists());

        // 2. Remove restriction: `Always` is offered, persisted atomically (`0700` dir, `0600` file),
        // and reused by a brand-new `OriginGate` instance.
        std::fs::remove_file(&reqs).unwrap();
        assert_eq!(
            gate.evaluate_with(&target, &scope, || true, |prompt| {
                assert!(prompt.choices().choices().contains(&Decision::Always));
                Outcome::Approved(Grant::Always)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Always))
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(home.join("browser"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(home.join("browser").join("sites.toml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        let restarted_gate = OriginGate::with_airgap_reader(home.clone(), reqs.clone(), |_| {
            ragon_airgapped::Level::Off
        });
        let fresh_scope = make_scope(Some("thr-other"), Some("turn-9"));
        assert_eq!(
            restarted_gate.evaluate_with(&target, &fresh_scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SavedAlways)
        );

        // 3. Setting `allow_global_persistent_approval = false` in requirements disables both
        // offering `Always` AND honouring pre-existing `sites.toml` `Allow` entries!
        std::fs::write(
            &reqs,
            "[browser_use]\nallow_global_persistent_approval = false\n",
        )
        .unwrap();
        let re_elicited = AtomicUsize::new(0);
        assert_eq!(
            restarted_gate.evaluate_with(&target, &fresh_scope, || true, |prompt| {
                assert!(!prompt.choices().choices().contains(&Decision::Always));
                re_elicited.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Once)
            }),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Once))
        );
        assert_eq!(re_elicited.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn normalizes_ports_and_case_while_isolating_trailing_dot_and_nondefault_ports() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let reqs = home.join("requirements.toml");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        crate::policy::ask_on_new_sites(&home);
        let gate = OriginGate::with_airgap_reader(home, reqs, |_| ragon_airgapped::Level::Off);
        let scope = make_scope(Some("thr-norm"), Some("turn-1"));

        let base = validate_navigation_url("HTTPS://Example.COM:443/welcome").unwrap();
        assert_eq!(
            gate.evaluate_with(&base, &scope, || true, |_| Outcome::Approved(Grant::Thread)),
            OriginVerdict::Allow(AllowSource::Elicited(OriginLifetime::Thread))
        );

        // Equivalent canonical origin (`https://example.com`) reuses the Thread approval.
        let same = validate_navigation_url("https://example.com/other").unwrap();
        assert_eq!(
            gate.evaluate_with(&same, &scope, || true, |_| unreachable!()),
            OriginVerdict::Allow(AllowSource::SessionThread)
        );

        // Trailing-dot (`https://example.com.`), non-default port (`:8443`), and `http://` scheme
        // are distinct origins and must NOT inherit `https://example.com`'s approval.
        for distinct in [
            "https://example.com./other",
            "https://example.com:8443/other",
            "http://example.com/other",
            "https://sub.example.com/other",
        ] {
            let url = validate_navigation_url(distinct).unwrap();
            let asked = AtomicUsize::new(0);
            let _ = gate.evaluate_with(&url, &scope, || true, |_| {
                asked.fetch_add(1, Ordering::SeqCst);
                Outcome::Approved(Grant::Once)
            });
            assert_eq!(
                asked.load(Ordering::SeqCst),
                1,
                "`{distinct}` leaked approval"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn saved_origins_store_rejects_symlinks_and_fails_closed_on_corrupt_sites_toml() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("browser")).unwrap();
        std::fs::set_permissions(
            home.join("browser"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let outside = dir.path().join("outside.toml");
        std::fs::write(&outside, "").unwrap();
        symlink(&outside, home.join("browser").join("sites.toml")).unwrap();

        let reqs = dir.path().join("requirements.toml");
        let gate = OriginGate::with_airgap_reader(home.clone(), reqs, |_| {
            ragon_airgapped::Level::Off
        });
        let scope = make_scope(Some("thr-sym"), Some("turn-1"));
        let target = validate_navigation_url("https://example.com/").unwrap();

        // Symlinked `sites.toml` fails closed without eliciting or overwriting `outside.toml`.
        let verdict = gate.evaluate_with(&target, &scope, || true, |_| unreachable!());
        assert!(matches!(
            verdict,
            OriginVerdict::Deny {
                reason: OriginDenyReason::ConfigError,
                ..
            }
        ));

        let store = FileSavedOriginsStore::new(home.clone());
        assert!(
            store
                .save_origin(
                    "https://example.com",
                    Access::Allow,
                    &OriginPolicy {
                        access: None,
                        downloads: None,
                        access_approval_lifetime: ApprovalLifetime::Thread,
                        persistent_approval_permitted: true,
                    }
                )
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "");
    }

    /// A linked home stays refused; the refusal says so and how to go on.
    #[cfg(unix)]
    #[test]
    fn a_linked_home_is_refused_with_the_reason_and_the_setting_that_helps() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real-home");
        std::fs::create_dir(&real).unwrap();
        let home = dir.path().join("home");
        std::os::unix::fs::symlink(&real, &home).unwrap();
        let scope = make_scope(Some("thr-link"), Some("turn-1"));
        let target = validate_navigation_url("http://127.0.0.1:8080/").unwrap();
        let evaluate = |home: &std::path::Path| {
            OriginGate::with_airgap_reader(home.to_path_buf(), dir.path().join("requirements.toml"), |_| {
                ragon_airgapped::Level::Off
            })
            .evaluate_with(&target, &scope, || true, |_| unreachable!())
        };

        let OriginVerdict::Deny { reason: OriginDenyReason::ConfigError, message } = evaluate(&home) else {
            panic!("a linked home was accepted");
        };
        assert!(message.starts_with("could not read saved browser origin policy"), "{message}");
        assert!(
            message.contains(&format!("{} is a link", home.display()))
                && message.contains(&format!("CODEX_HOME to {}", real.display())),
            "bug #6159: the refusal does not say that the home folder is a link: {message}"
        );
        // The way out it names works.
        assert!(matches!(evaluate(&real), OriginVerdict::Allow(_)));
    }

    // Regression tests lifted from the red-team pass (RT-01, RT-02).
    fn rt_visit(gate: &OriginGate, url: &str) -> (OriginVerdict, bool) {
        let asked = std::cell::Cell::new(false);
        let target = validate_navigation_url(url).unwrap_or_else(|e| panic!("{url}: {e}"));
        let scope = make_scope(Some("thr-1"), Some("turn-1"));
        let verdict = gate.evaluate_with(&target, &scope, || true, |_| {
            asked.set(true);
            Outcome::Denied(DenyReason::Declined)
        });
        (verdict, asked.get())
    }

    fn rt_gate(home: &std::path::Path) -> OriginGate {
        OriginGate::with_airgap_reader(home.to_path_buf(), home.join("requirements.toml"), |_| {
            ragon_airgapped::Level::Off
        })
    }

    #[test]
    fn rt01_new_site_default_still_prompts_for_metadata_and_machine_local_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let g = rt_gate(dir.path());
        let mut silent = Vec::new();
        for url in [
            "http://169.254.169.254/latest/meta-data/",
            "http://169.254.170.2/v2/credentials",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://[::ffff:169.254.169.254]/latest/meta-data/",
            "http://0.0.0.0:8080/",
            "http://[::]:8080/",
            "http://100.64.0.1/",
            "http://168.63.129.16/metadata/instance",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://metadata/",
        ] {
            let (verdict, asked) = rt_visit(&g, url);
            if verdict == OriginVerdict::Allow(AllowSource::NewSiteReadDefault) || !asked {
                silent.push(url);
            }
        }
        assert!(silent.is_empty(), "read without a prompt: {silent:?}");
        // An ordinary public site is still read silently, except where no policy reader can
        // allow it: there it is asked for as well.
        let (verdict, asked) = rt_visit(&g, "https://new-site.example/");
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert_eq!(verdict, OriginVerdict::Allow(AllowSource::NewSiteReadDefault));
            assert!(!asked);
        } else {
            assert!(matches!(verdict, OriginVerdict::Deny { .. }), "{verdict:?}");
            assert!(asked);
        }
    }

    #[test]
    fn rt02_managed_deny_holds_for_the_trailing_dot_spelling() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("requirements.toml"),
            "[browser_use.origins.\"https://blocked.example\"]\naccess = \"deny\"\n",
        )
        .unwrap();
        let g = rt_gate(dir.path());
        for url in [
            "https://blocked.example/",
            "https://BLOCKED.example/",
            "https://blocked.example:443/",
            "https://blocked.example./",
            "https://blocked.example%2e/",
        ] {
            let (verdict, asked) = rt_visit(&g, url);
            assert!(matches!(verdict, OriginVerdict::Deny { .. }), "{url}: {verdict:?}");
            assert!(!asked, "{url}");
        }
    }

    #[test]
    fn rt02_a_rule_written_for_the_dotted_spelling_covers_the_plain_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("requirements.toml"),
            "[browser_use.origins.\"https://blocked.example.\"]\naccess = \"deny\"\n",
        )
        .unwrap();
        let g = rt_gate(dir.path());
        let (verdict, _) = rt_visit(&g, "https://blocked.example/");
        assert!(matches!(verdict, OriginVerdict::Deny { .. }), "{verdict:?}");
    }

    #[test]
    fn dot_twin_toggles_one_trailing_dot_and_keeps_the_port() {
        use crate::config::dot_twin;
        assert_eq!(dot_twin("https://a.example."), Some("https://a.example".into()));
        assert_eq!(dot_twin("https://a.example.:8443"), Some("https://a.example:8443".into()));
        assert_eq!(dot_twin("https://a.example"), Some("https://a.example.".into()));
        assert_eq!(dot_twin("http://[::1]:8080"), None);
        assert_eq!(dot_twin("http://10.0.0.1:8080"), None);
    }
}
