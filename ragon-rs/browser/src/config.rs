//! The user and managed `[browser_use]` settings from §4.6.

use serde::{Deserialize, Deserializer, Serialize, de};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use url::{Host, Origin, Url};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Allow,
    Deny,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalLifetime {
    Turn,
    #[default]
    Thread,
}

#[derive(Default, Deserialize)]
struct UserDocument {
    #[serde(default, deserialize_with = "deserialize_user_features")]
    features: Features,
    #[serde(default)]
    browser_use: UserConfig,
}

#[derive(Default, Deserialize)]
struct RequirementsDocument {
    #[serde(default, alias = "feature_requirements")]
    features: Features,
    allow_browser_and_computer_use: Option<bool>,
    #[serde(default)]
    browser_use: Requirements,
}

#[derive(Default, Deserialize)]
struct Features {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(default, deserialize_with = "deserialize_optional_switch")]
    browser_airgap_layers: Option<bool>,
    browser_use: Option<bool>,
    bridge_browser: Option<bool>,
    remote_browser_approvals: Option<bool>,
    browser_idle_close: Option<bool>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    browser_firefox: Option<bool>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    browser_user_rules: Option<bool>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    browser_summaries: Option<bool>,
    #[cfg(any(windows, test))]
    browser_attach_windows: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserConfig {
    #[serde(rename = "allow_history_access")]
    _allow_history_access: Option<bool>,
    #[serde(default)]
    default_origin_policy: UserOrigin,
    #[serde(default, deserialize_with = "deserialize_origins")]
    origins: BTreeMap<String, UserOrigin>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserOrigin {
    access: Option<Access>,
    downloads: Option<Access>,
    #[serde(rename = "uploads")]
    _uploads: Option<Access>,
    #[serde(rename = "full_cdp_access")]
    _full_cdp_access: Option<Access>,
}

#[derive(Default, Deserialize)]
struct Requirements {
    allow_global_persistent_approval: Option<bool>,
    #[serde(rename = "allow_history_access")]
    _allow_history_access: Option<bool>,
    #[serde(rename = "allow_webmcp")]
    _allow_webmcp: Option<bool>,
    #[serde(rename = "disable_auto_review")]
    _disable_auto_review: Option<bool>,
    #[serde(default)]
    default_origin_policy: ManagedOrigin,
    #[serde(default, deserialize_with = "deserialize_origins")]
    origins: BTreeMap<String, ManagedOrigin>,
}

#[derive(Default, Deserialize)]
struct ManagedOrigin {
    access: Option<Access>,
    downloads: Option<Access>,
    #[serde(rename = "uploads")]
    _uploads: Option<Access>,
    #[serde(rename = "full_cdp_access")]
    _full_cdp_access: Option<Access>,
    #[serde(rename = "auto_review")]
    _auto_review: Option<Access>,
    persistent_approval: Option<bool>,
    access_approval_lifetime: Option<ApprovalLifetime>,
}

/// The effective inputs to the origin and download gates.
#[derive(Debug, Eq, PartialEq)]
pub struct OriginPolicy {
    /// `None` leaves loopback, LAN, file and internet defaults to the navigation gate.
    pub access: Option<Access>,
    /// `None` requires download approval.
    pub downloads: Option<Access>,
    pub access_approval_lifetime: ApprovalLifetime,
    /// Whether requirements permit storing an Always answer, where the gate offers one.
    pub persistent_approval_permitted: bool,
}

/// Uncollapsed origin access tiers from managed requirements and user `config.toml` (§4.6, §7.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OriginAccessTiers {
    pub managed_origin_access: Option<Access>,
    pub managed_default_access: Option<Access>,
    pub user_origin_access: Option<Access>,
    pub user_default_access: Option<Access>,
    pub access_approval_lifetime: ApprovalLifetime,
    pub persistent_approval_permitted: bool,
}

impl OriginAccessTiers {
    pub fn to_origin_policy(self) -> OriginPolicy {
        OriginPolicy {
            access: self
                .managed_origin_access
                .or(self.managed_default_access)
                .or(self.user_origin_access)
                .or(self.user_default_access),
            downloads: None,
            access_approval_lifetime: self.access_approval_lifetime,
            persistent_approval_permitted: self.persistent_approval_permitted,
        }
    }
}

/// Set to `1` by a chat's own settings (web/policy.json `browserThreadConfig`) on that chat's browser
/// server: the user named `@Browser` in it while their settings have browser use off (tracker #526).
pub const CHAT_ON_ENV: &str = "RAGON_BROWSER_CHAT_ON";

/// A snapshot of the user configuration and managed requirements.
#[derive(Default)]
pub struct BrowserConfig {
    user: UserDocument,
    managed: RequirementsDocument,
    /// This process serves a chat that was switched on by name ([`CHAT_ON_ENV`]).
    chat_on: bool,
}

impl BrowserConfig {
    /// Read the user config under `codex_home` and the machine's requirements file.
    /// A missing file contributes no settings. A malformed or unreadable file is an error.
    pub fn load(codex_home: &Path, requirements_file: &Path) -> io::Result<Self> {
        Ok(Self {
            user: read_document(&codex_home.join("config.toml"))?,
            managed: read_document(requirements_file)?,
            chat_on: std::env::var_os(CHAT_ON_ENV).is_some_and(|value| value == "1"),
        })
    }

    /// Whether browser use is on: a managed requirement decides first, then the chat this process
    /// serves, then the user's settings.
    pub fn enabled(&self) -> bool {
        self.managed.allow_browser_and_computer_use != Some(false)
            && self
                .managed
                .features
                .browser_use
                .or(self.chat_on.then_some(true))
                .or(self.user.features.browser_use)
                .unwrap_or(true)
    }

    /// Whether an unattended run may browse (BR-2): off unless configured, and requirements can forbid it.
    pub(crate) fn bridge_browser_enabled(&self) -> bool {
        self.user.features.bridge_browser == Some(true)
            && self.managed.features.bridge_browser != Some(false)
    }

    /// Whether the user's own Firefox may be paired and used through the Ragon extension (BX1):
    /// off unless configured, and requirements can forbid it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn browser_firefox_enabled(&self) -> bool {
        self.enabled()
            && self.managed.features.browser_firefox != Some(false)
            && self.user.features.browser_firefox == Some(true)
    }

    /// Whether a turn sent from a phone may browse, its approvals asked on the phone (BR-8): off
    /// unless configured, and requirements can forbid it.
    pub fn remote_browser_approvals(&self) -> bool {
        self.enabled()
            && self.user.features.remote_browser_approvals == Some(true)
            && self.managed.features.remote_browser_approvals != Some(false)
    }

    /// Enables the BU29 memory scope, host-safety checks and idle close.
    pub(crate) fn idle_close_enabled(&self) -> bool {
        self.enabled()
            && self.managed.features.browser_idle_close != Some(false)
            && self.user.features.browser_idle_close == Some(true)
    }

    /// Enable the additional rules for the user's browser when explicitly configured.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn browser_user_rules_enabled(&self) -> bool {
        self.managed
            .features
            .browser_user_rules
            .or(self.user.features.browser_user_rules)
            .unwrap_or(false)
    }

    /// Whether tool results carry the terminal summary lines (`BU25`): off unless configured,
    /// and a requirements value wins over the user's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn summaries_enabled(&self) -> bool {
        self.managed
            .features
            .browser_summaries
            .or(self.user.features.browser_summaries)
            .unwrap_or(false)
    }

    /// Whether Windows may attach to a user's browser. A managed denial takes precedence.
    #[cfg(any(windows, test))]
    pub(crate) fn windows_attach_enabled(&self) -> bool {
        self.enabled()
            && self.managed.features.browser_attach_windows != Some(false)
            && self.user.features.browser_attach_windows == Some(true)
    }

    pub fn allow_history_access(&self) -> bool {
        false
    }

    pub fn uploads(&self) -> Access {
        Access::Deny
    }

    pub fn full_cdp_access(&self) -> Access {
        Access::Deny
    }

    /// Look up the serialized origin from the navigation gate.
    pub fn origin_policy(&self, origin: &str) -> OriginPolicy {
        let origin = canonical_origin(origin);
        let managed = &self.managed.browser_use;
        let managed_origin = origin
            .as_ref()
            .and_then(|origin| managed.origins.get(origin));
        let user = &self.user.browser_use;
        let user_origin = origin.as_ref().and_then(|origin| user.origins.get(origin));
        OriginPolicy {
            access: managed_origin
                .and_then(|rule| rule.access)
                .or(managed.default_origin_policy.access)
                .or_else(|| user_origin.and_then(|rule| rule.access))
                .or(user.default_origin_policy.access),
            downloads: managed_origin
                .and_then(|rule| rule.downloads)
                // Only an explicit origin can allow downloads without approval.
                .or(managed
                    .default_origin_policy
                    .downloads
                    .filter(|rule| *rule == Access::Deny))
                .or_else(|| user_origin.and_then(|rule| rule.downloads))
                .or(user
                    .default_origin_policy
                    .downloads
                    .filter(|rule| *rule == Access::Deny)),
            access_approval_lifetime: managed_origin
                .and_then(|rule| rule.access_approval_lifetime)
                .or(managed.default_origin_policy.access_approval_lifetime)
                .unwrap_or_default(),
            persistent_approval_permitted: managed.allow_global_persistent_approval != Some(false)
                && managed_origin
                    .and_then(|rule| rule.persistent_approval)
                    .or(managed.default_origin_policy.persistent_approval)
                    != Some(false),
        }
    }

    /// Look up the separate managed and user access tiers for `origin` (`BU16`, §4.6, §7.1).
    ///
    /// Preserves each tier so session and saved (`sites.toml`) user decisions can slot
    /// between `user.origins."<o>".access` and `user.default_origin_policy.access` while
    /// managed requirements still override all user settings.
    pub fn origin_access_tiers(&self, origin: &str) -> OriginAccessTiers {
        let origin = canonical_origin(origin);
        // A trailing-dot host names the same server as the plain host (RT-02): a rule written
        // for either spelling that DENIES applies to both; an allow stays with its own spelling.
        let alias = origin.as_deref().and_then(dot_twin);
        let managed = &self.managed.browser_use;
        let managed_origin = origin
            .as_ref()
            .and_then(|origin| managed.origins.get(origin));
        let managed_alias = alias.as_ref().and_then(|a| managed.origins.get(a));
        let user = &self.user.browser_use;
        let user_origin = origin.as_ref().and_then(|origin| user.origins.get(origin));
        let user_alias = alias.as_ref().and_then(|a| user.origins.get(a));
        let managed_rule = managed_origin;
        OriginAccessTiers {
            managed_origin_access: deny_wins(
                managed_origin.and_then(|r| r.access),
                managed_alias.and_then(|r| r.access),
            ),
            managed_default_access: managed.default_origin_policy.access,
            user_origin_access: deny_wins(
                user_origin.and_then(|r| r.access),
                user_alias.and_then(|r| r.access),
            ),
            user_default_access: user.default_origin_policy.access,
            access_approval_lifetime: managed_rule
                .and_then(|rule| rule.access_approval_lifetime)
                .or(managed.default_origin_policy.access_approval_lifetime)
                .unwrap_or_default(),
            persistent_approval_permitted: managed.allow_global_persistent_approval != Some(false)
                && managed_origin.and_then(|r| r.persistent_approval) != Some(false)
                && managed_alias.and_then(|r| r.persistent_approval) != Some(false)
                && managed_rule
                    .and_then(|rule| rule.persistent_approval)
                    .or(managed.default_origin_policy.persistent_approval)
                    != Some(false),
        }
    }
}

/// Reads the clean browser's opt-in startup setting from the Ragon home.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn browser_airgap_layers(codex_home: &Path) -> io::Result<bool> {
    let user: UserDocument = read_document(&codex_home.join("config.toml"))?;
    Ok(user.features.browser_airgap_layers.unwrap_or(false))
}

/// Whether that setting is there and is no boolean, which leaves the layers off.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn browser_airgap_layers_damaged(codex_home: &Path) -> bool {
    read_document::<toml::Table>(&codex_home.join("config.toml")).is_ok_and(|document| {
        document
            .get("features")
            .and_then(|features| features.get("browser_airgap_layers"))
            .is_some_and(|value| !value.is_bool())
    })
}

/// The other spelling of a domain origin: the host with its one trailing dot removed, or with
/// one added. `None` for an IP literal.
pub(crate) fn dot_twin(origin: &str) -> Option<String> {
    let (scheme, rest) = origin.split_once("://")?;
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) if !rest.ends_with(']') && p.bytes().all(|b| b.is_ascii_digit()) => {
            (h, Some(p))
        }
        _ => (rest, None),
    };
    if host.starts_with('[') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let host = match host.strip_suffix('.') {
        Some(plain) => plain.to_owned(),
        None => format!("{host}."),
    };
    Some(match port {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    })
}

/// The own spelling's verdict, unless the other spelling denies.
fn deny_wins(own: Option<Access>, twin: Option<Access>) -> Option<Access> {
    if twin == Some(Access::Deny) {
        Some(Access::Deny)
    } else {
        own
    }
}

/// A switch that only adds something: a value that is no boolean counts as not set, so it does not
/// make the whole file unreadable.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn deserialize_optional_switch<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(toml::Value::deserialize(deserializer)?.as_bool())
}

/// The switches that are off unless the user turns them on.
const OPT_IN_SWITCHES: [&str; 5] = [
    "browser_idle_close",
    "browser_firefox",
    "browser_user_rules",
    "browser_summaries",
    "browser_attach_windows",
];

/// The user's `[features]`: one of [`OPT_IN_SWITCHES`] that is no boolean counts as not set, so it
/// does not make the whole file unreadable. In the requirements file such a value stays an error:
/// there it may be a denial.
fn deserialize_user_features<'de, D>(deserializer: D) -> Result<Features, D::Error>
where
    D: Deserializer<'de>,
{
    let mut features = toml::Table::deserialize(deserializer)?;
    features.retain(|key, value| value.is_bool() || !OPT_IN_SWITCHES.contains(&key));
    toml::Value::Table(features)
        .try_into()
        .map_err(de::Error::custom)
}

fn deserialize_origins<'de, D, T>(deserializer: D) -> Result<BTreeMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    let mut origins = BTreeMap::new();
    for (key, rule) in BTreeMap::<String, T>::deserialize(deserializer)? {
        let origin =
            canonical_origin(&key).ok_or_else(|| de::Error::custom("expected an origin"))?;
        if origins.insert(origin, rule).is_some() {
            return Err(de::Error::custom("duplicate canonical origin"));
        }
    }
    Ok(origins)
}

pub(crate) fn canonical_origin(value: &str) -> Option<String> {
    let (scheme, authority) = value.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    // Check the spelling before URL parsing can normalize paths or discard whitespace.
    if authority.is_empty()
        || authority.contains(['/', '\\', '?', '#', '@'])
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let origin = Url::parse(value).ok()?.origin();
    let Origin::Tuple(origin_scheme, host, _) = &origin else {
        return None;
    };
    if !scheme.eq_ignore_ascii_case(origin_scheme) {
        return None;
    }
    if let Host::Domain(domain) = host {
        // Keep a single final dot in the serialized browser origin.
        let name = domain.strip_suffix('.').unwrap_or(domain);
        if name.is_empty() || name.ends_with('.') {
            return None;
        }
    }
    Some(origin.ascii_serialization())
}

fn read_document<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    use std::io::Read;
    const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "browser settings must be regular files"));
    }
    let mut source = String::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut source)?;
    if source.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "browser settings exceed size limit"));
    }
    // TOML diagnostics can quote arbitrary settings elsewhere in the source file.
    toml::from_str(&source)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid browser configuration"))
}

pub fn system_requirements_file() -> PathBuf {
    #[cfg(windows)]
    {
        windows_program_data_dir()
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join(r"OpenAI\Codex\requirements.toml")
    }
    #[cfg(not(windows))]
    PathBuf::from("/etc/codex/requirements.toml")
}

#[cfg(windows)]
fn windows_program_data_dir() -> Option<PathBuf> {
    windows_known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramData)
}

/// The user's `LocalAppData` folder, where browsers on Windows keep their user-data directories.
#[cfg(windows)]
pub(crate) fn windows_local_app_data_dir() -> Option<PathBuf> {
    windows_known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)
}

#[cfg(windows)]
fn windows_known_folder(folder: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

    let mut path = std::ptr::null_mut::<u16>();
    // SAFETY: path is a valid out pointer. The API returns a NUL-terminated
    // UTF-16 string on success and requires freeing any returned allocation.
    unsafe {
        let result = SHGetKnownFolderPath(folder, 0, 0, &mut path);
        if path.is_null() {
            return None;
        }
        let directory = if result == 0 {
            let mut len = 0;
            while *path.add(len) != 0 {
                len += 1;
            }
            Some(PathBuf::from(OsString::from_wide(
                std::slice::from_raw_parts(path, len),
            )))
        } else {
            None
        };
        CoTaskMemFree(path.cast());
        directory.filter(|path| path.is_absolute())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn summaries_are_off_by_default_and_requirements_win() {
        for (user, managed, expected) in [
            ("", "", false),
            ("[features]\nbrowser_use = true", "", false),
            ("[features]\nbrowser_summaries = true", "", true),
            ("[features]\nbrowser_summaries = false", "", false),
            (
                "[features]\nbrowser_summaries = true",
                "[feature_requirements]\nbrowser_summaries = false",
                false,
            ),
            ("", "[features]\nbrowser_summaries = true", true),
        ] {
            let config = BrowserConfig {
                user: toml::from_str(user).unwrap(),
                managed: toml::from_str(managed).unwrap(),
                chat_on: false,
            };
            assert_eq!(config.summaries_enabled(), expected, "{user:?} {managed:?}");
        }
    }

    #[test]
    fn a_chat_switched_on_by_name_beats_the_users_setting_and_never_a_requirement() {
        let off = "[features]\nbrowser_use = false";
        for (user, managed, chat_on, expected) in [
            (off, "", false, false),
            (off, "", true, true),
            ("", "", true, true),
            (off, off, true, false),
            ("", off, true, false),
            (off, "[feature_requirements]\nbrowser_use = false", true, false),
            (off, "allow_browser_and_computer_use = false", true, false),
            (off, "allow_browser_and_computer_use = false\n[features]\nbrowser_use = true", true, false),
        ] {
            let config = BrowserConfig {
                user: toml::from_str(user).unwrap(),
                managed: toml::from_str(managed).unwrap(),
                chat_on,
            };
            assert_eq!(config.enabled(), expected, "{user:?} {managed:?} {chat_on}");
        }
    }

    #[test]
    fn reads_upstream_keys_and_applies_requirements_precedence() {
        let files = tempfile::tempdir().unwrap();
        let home = files.path();
        let requirements = home.join("requirements.toml");
        std::fs::write(
            home.join("config.toml"),
            r#"
            model = "local"
            [features]
            browser_use = true
            unrelated_feature = true
            [browser_use]
            allow_history_access = true
            [browser_use.default_origin_policy]
            access = "allow"
            [browser_use.origins."https://example.com"]
            access = "deny"
            downloads = "deny"
            uploads = "allow"
            full_cdp_access = "allow"
            [browser_use.origins."https://example.org"]
            access = "allow"
            downloads = "deny"
        "#,
        )
        .unwrap();
        std::fs::write(
            &requirements,
            r#"
            [features]
            browser_use = false
            [browser_use]
            allow_history_access = true
            allow_webmcp = true
            disable_auto_review = false
            allow_global_persistent_approval = false
            [browser_use.default_origin_policy]
            access = "deny"
            [browser_use.origins."https://example.com"]
            access = "allow"
            downloads = "allow"
            uploads = "allow"
            full_cdp_access = "allow"
            auto_review = "allow"
            persistent_approval = true
            access_approval_lifetime = "turn"
        "#,
        )
        .unwrap();

        let config = BrowserConfig::load(home, &requirements).unwrap();
        assert!(!config.enabled());
        assert!(!config.allow_history_access());
        assert_eq!(config.uploads(), Access::Deny);
        assert_eq!(config.full_cdp_access(), Access::Deny);
        assert_eq!(
            config.origin_policy("https://example.com"),
            OriginPolicy {
                access: Some(Access::Allow),
                downloads: Some(Access::Allow),
                access_approval_lifetime: ApprovalLifetime::Turn,
                persistent_approval_permitted: false,
            }
        );
        assert_eq!(
            config.origin_policy("https://example.org"),
            OriginPolicy {
                access: Some(Access::Deny),
                downloads: Some(Access::Deny),
                access_approval_lifetime: ApprovalLifetime::Thread,
                persistent_approval_permitted: false,
            }
        );
        assert_eq!(config.origin_policy("https://example.net").downloads, None);

        std::fs::remove_file(&requirements).unwrap();
        let config = BrowserConfig::load(home, &requirements).unwrap();
        assert!(config.enabled());
        assert_eq!(
            config.origin_policy("https://example.com").access,
            Some(Access::Deny)
        );
        assert_eq!(
            config.origin_policy("https://example.net").access,
            Some(Access::Allow)
        );
    }

    #[test]
    fn absent_files_use_defaults_and_managed_persistence_and_lifetime_apply_per_origin() {
        let files = tempfile::tempdir().unwrap();
        let home = files.path();
        let requirements = home.join("requirements.toml");
        let config = BrowserConfig::load(home, &requirements).unwrap();
        assert!(config.enabled());
        assert_eq!(
            config.origin_policy("https://example.com"),
            OriginPolicy {
                access: None,
                downloads: None,
                access_approval_lifetime: ApprovalLifetime::Thread,
                persistent_approval_permitted: true,
            }
        );
        std::fs::write(home.join("config.toml"), "[features]\nbrowser_use = false").unwrap();
        assert!(!BrowserConfig::load(home, &requirements).unwrap().enabled());
        std::fs::write(
            &requirements,
            r#"
            [features]
            browser_use = true
            [browser_use]
            allow_global_persistent_approval = true
            [browser_use.default_origin_policy]
            access_approval_lifetime = "turn"
            [browser_use.origins."https://example.com"]
            persistent_approval = false
            access_approval_lifetime = "thread"
        "#,
        )
        .unwrap();
        let config = BrowserConfig::load(home, &requirements).unwrap();
        assert!(config.enabled());
        let restricted = config.origin_policy("https://example.com");
        assert!(!restricted.persistent_approval_permitted);
        assert_eq!(
            restricted.access_approval_lifetime,
            ApprovalLifetime::Thread
        );
        let other = config.origin_policy("https://example.org");
        assert!(other.persistent_approval_permitted);
        assert_eq!(other.access_approval_lifetime, ApprovalLifetime::Turn);
    }

    #[test]
    fn download_defaults_can_deny_but_only_origin_rules_can_allow() {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        let user = home.path().join("config.toml");
        let default = "[browser_use.default_origin_policy]\n";
        let user_origin = "[browser_use.origins.'https://example.com']\ndownloads = 'allow'\n";
        let managed_origin = "[browser_use.origins.'https://example.org']\ndownloads = 'allow'\n";

        std::fs::write(
            &user,
            format!("{default}downloads = 'allow'\n{user_origin}"),
        )
        .unwrap();
        for managed_default in ["allow", "deny"] {
            std::fs::write(
                &requirements,
                format!("{default}downloads = '{managed_default}'\n{managed_origin}"),
            )
            .unwrap();
            let config = BrowserConfig::load(home.path(), &requirements).unwrap();
            let denied = managed_default == "deny";
            assert_eq!(
                config.origin_policy("https://example.com").downloads,
                Some(if denied { Access::Deny } else { Access::Allow })
            );
            assert_eq!(
                config.origin_policy("https://example.org").downloads,
                Some(Access::Allow)
            );
            assert_eq!(
                config.origin_policy("https://example.net").downloads,
                denied.then_some(Access::Deny)
            );
        }

        std::fs::remove_file(&requirements).unwrap();
        let config = BrowserConfig::load(home.path(), &requirements).unwrap();
        assert_eq!(config.origin_policy("https://example.net").downloads, None);
        std::fs::write(&user, format!("{default}downloads = 'deny'\n{user_origin}")).unwrap();
        let config = BrowserConfig::load(home.path(), &requirements).unwrap();
        assert_eq!(
            config.origin_policy("https://example.net").downloads,
            Some(Access::Deny)
        );
        assert_eq!(
            config.origin_policy("https://example.com").downloads,
            Some(Access::Allow)
        );
    }

    #[test]
    fn canonicalizes_origins_in_both_files_and_on_lookup() {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        let user = home.path().join("config.toml");
        std::fs::write(
            &user,
            "[browser_use.origins.'https://example.com']\naccess = 'allow'\n[browser_use.origins.'https://Example.org.:443/']\naccess = 'allow'",
        ).unwrap();

        let spellings = [
            "https://Example.com",
            "https://example.com/",
            "https://example.com:443",
        ];
        for spelling in spellings {
            std::fs::write(
                &requirements,
                format!("[browser_use.origins.'{spelling}']\naccess = 'deny'"),
            )
            .unwrap();
            let config = BrowserConfig::load(home.path(), &requirements).unwrap();
            for lookup in spellings {
                assert_eq!(config.origin_policy(lookup).access, Some(Access::Deny));
            }
            assert_eq!(
                config.origin_policy("https://example.com:8443").access,
                None
            );
            assert_eq!(
                config.origin_policy("https://example.org.").access,
                Some(Access::Allow)
            );
        }
    }

    #[test]
    fn trailing_dot_origins_have_independent_policies_in_either_file() {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        let user = home.path().join("config.toml");
        for file in [&user, &requirements] {
            std::fs::write(
                file,
                r#"
                [browser_use.origins."https://example.com"]
                access = "allow"
                downloads = "allow"
            "#,
            )
            .unwrap();
            let config = BrowserConfig::load(home.path(), &requirements).unwrap();
            let dotted = config.origin_policy("https://example.com.");
            assert_eq!(dotted.access, None);
            assert_eq!(dotted.downloads, None);

            std::fs::write(
                file,
                r#"
                [browser_use.origins."https://example.com"]
                access = "allow"
                downloads = "allow"
                [browser_use.origins."https://Example.com.:443/"]
                access = "deny"
                downloads = "deny"
            "#,
            )
            .unwrap();
            let config = BrowserConfig::load(home.path(), &requirements).unwrap();
            let plain = config.origin_policy("https://example.com");
            assert_eq!(plain.access, Some(Access::Allow));
            assert_eq!(plain.downloads, Some(Access::Allow));
            let dotted = config.origin_policy("https://example.com.");
            assert_eq!(dotted.access, Some(Access::Deny));
            assert_eq!(dotted.downloads, Some(Access::Deny));
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn rejects_non_origin_and_duplicate_keys_in_either_file() {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        let user = home.path().join("config.toml");
        for file in [&user, &requirements] {
            for invalid in [
                "https://example.com/admin",
                "https://example.com/.",
                "https:example.com/../://other.example",
                "https://example.com..",
                "https://example.com/?q=test",
                "https://example.com/#fragment",
                "https://someone@example.com",
                "example.com",
            ] {
                std::fs::write(
                    file,
                    format!("[browser_use.origins.'{invalid}']\naccess = 'deny'"),
                )
                .unwrap();
                assert_eq!(
                    BrowserConfig::load(home.path(), &requirements)
                        .err()
                        .unwrap()
                        .kind(),
                    io::ErrorKind::InvalidData
                );
            }
            std::fs::write(
                file,
                r#"
                [browser_use.origins."https://example.com"]
                access = "deny"
                [browser_use.origins."https://Example.com:443/"]
                access = "allow"
            "#,
            )
            .unwrap();
            assert_eq!(
                BrowserConfig::load(home.path(), &requirements)
                    .err()
                    .unwrap()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            std::fs::remove_file(file).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn system_requirements_ignore_program_data_environment() {
        use std::process::Command;

        const REDIRECT: &str = "RAGON_TEST_PROGRAM_DATA_REDIRECT";
        if let Some(redirect) = std::env::var_os(REDIRECT) {
            assert!(!system_requirements_file().starts_with(PathBuf::from(redirect)));
            return;
        }

        let redirect = tempfile::tempdir().unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config::tests::system_requirements_ignore_program_data_environment",
            ])
            .env("ProgramData", redirect.path())
            .env(REDIRECT, redirect.path())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_quoted_opt_in_switch_counts_as_off_and_leaves_the_rest_of_the_file() {
        let files = tempfile::tempdir().unwrap();
        let home = files.path();
        let user = home.join("config.toml");
        let requirements = home.join("requirements.toml");
        for switch in OPT_IN_SWITCHES {
            for value in ["\"true\"", "\"false\"", "1", "[]"] {
                let text = format!(
                    "[features]\n{switch} = {value}\nbridge_browser = true\n[browser_use.default_origin_policy]\naccess = 'deny'\n"
                );
                std::fs::write(&user, &text).unwrap();
                let config = BrowserConfig::load(home, &requirements)
                    .unwrap_or_else(|error| panic!("{switch} = {value}: {error}"));
                assert!(config.bridge_browser_enabled(), "{switch} = {value}");
                let access = config.origin_policy("https://example.com").access;
                assert_eq!(access, Some(Access::Deny), "{switch} = {value}");
                assert!(!config.idle_close_enabled(), "{switch} = {value}");
                assert!(!config.windows_attach_enabled(), "{switch} = {value}");
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    assert!(!config.browser_firefox_enabled(), "{switch} = {value}");
                    assert!(!config.browser_user_rules_enabled(), "{switch} = {value}");
                    assert!(!config.summaries_enabled(), "{switch} = {value}");
                }
            }
        }
        // What decides whether browsing is on at all is still checked.
        std::fs::write(&user, "[features]\nbrowser_use = \"false\"\n").unwrap();
        assert!(BrowserConfig::load(home, &requirements).is_err());
    }

    #[test]
    fn a_quoted_switch_in_the_requirements_is_no_permission() {
        let files = tempfile::tempdir().unwrap();
        let home = files.path();
        let requirements = home.join("requirements.toml");
        std::fs::write(
            home.join("config.toml"),
            "[features]\nbrowser_idle_close = true\n",
        )
        .unwrap();
        std::fs::write(
            &requirements,
            "[features]\nbrowser_idle_close = \"false\"\n",
        )
        .unwrap();
        assert!(BrowserConfig::load(home, &requirements).is_err());
    }

    #[test]
    fn rejects_invalid_and_unreadable_policy_files() {
        let files = tempfile::tempdir().unwrap();
        let home = files.path();
        let user = home.join("config.toml");
        let requirements = home.join("requirements.toml");
        for invalid_user in [
            "[browser_use]\nsubmit = 'allow'",
            "[browser_use.origins.'https://example.com']\naccess_approval_lifetime = 'turn'",
            "[browser_use.default_origin_policy]\naccess = 'ask'",
        ] {
            std::fs::write(&user, invalid_user).unwrap();
            assert!(
                matches!(BrowserConfig::load(home, &requirements), Err(error) if error.kind() == io::ErrorKind::InvalidData)
            );
        }
        std::fs::remove_file(&user).unwrap();
        std::fs::write(
            &requirements,
            "[browser_use.default_origin_policy]\naccess_approval_lifetime = 'always'",
        )
        .unwrap();
        assert!(
            matches!(BrowserConfig::load(home, &requirements), Err(error) if error.kind() == io::ErrorKind::InvalidData)
        );
        std::fs::remove_file(&requirements).unwrap();
        std::fs::create_dir(&requirements).unwrap();
        assert!(BrowserConfig::load(home, &requirements).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_file_that_is_a_link_a_pipe_or_oversized_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.toml");
        std::fs::write(&real, "key = \"value\"\n").unwrap();
        assert!(read_document::<toml::Table>(&real).is_ok());
        // A symbolic link to a valid file is not followed.
        let link = dir.path().join("link.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_document::<toml::Table>(&link).is_err());
        // A FIFO is refused without blocking on a writer.
        let fifo = dir.path().join("fifo.toml");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_path is a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert!(read_document::<toml::Table>(&fifo).is_err());
        // Exactly the limit is read; one byte more is refused.
        let limit = 1024 * 1024;
        let at_limit = dir.path().join("at-limit.toml");
        std::fs::write(&at_limit, format!("#{}", "a".repeat(limit - 1))).unwrap();
        assert!(read_document::<toml::Table>(&at_limit).is_ok());
        let over = dir.path().join("over.toml");
        std::fs::write(&over, format!("#{}", "a".repeat(limit))).unwrap();
        assert!(read_document::<toml::Table>(&over).is_err());
    }

    fn tier_config(user: &str, managed: &str) -> (tempfile::TempDir, BrowserConfig) {
        let files = tempfile::tempdir().unwrap();
        let home = files.path();
        let requirements = home.join("requirements.toml");
        std::fs::write(home.join("config.toml"), user).unwrap();
        std::fs::write(&requirements, managed).unwrap();
        let config = BrowserConfig::load(home, &requirements).unwrap();
        (files, config)
    }

    #[test]
    fn origin_access_tiers_keep_each_tier_apart_and_match_origin_policy_access() {
        let (_files, config) = tier_config(
            r#"
            [browser_use.default_origin_policy]
            access = "deny"
            [browser_use.origins."https://a.example"]
            access = "allow"
            [browser_use.origins."https://b.example"]
            access = "allow"
            "#,
            r#"
            [browser_use.default_origin_policy]
            access = "allow"
            [browser_use.origins."https://b.example"]
            access = "deny"
            "#,
        );
        let a = config.origin_access_tiers("https://a.example");
        assert_eq!(a.managed_origin_access, None);
        assert_eq!(a.managed_default_access, Some(Access::Allow));
        assert_eq!(a.user_origin_access, Some(Access::Allow));
        assert_eq!(a.user_default_access, Some(Access::Deny));
        let b = config.origin_access_tiers("https://b.example");
        assert_eq!(b.managed_origin_access, Some(Access::Deny));
        let other = config.origin_access_tiers("https://c.example");
        assert_eq!(other.user_origin_access, None);
        assert_eq!(other.user_default_access, Some(Access::Deny));
        for origin in [
            "https://a.example",
            "https://b.example",
            "https://c.example",
        ] {
            assert_eq!(
                config.origin_access_tiers(origin).to_origin_policy().access,
                config.origin_policy(origin).access,
                "{origin}"
            );
        }
    }

    #[test]
    fn to_origin_policy_orders_managed_origin_managed_default_user_origin_user_default() {
        let tiers = OriginAccessTiers {
            managed_origin_access: None,
            managed_default_access: None,
            user_origin_access: None,
            user_default_access: Some(Access::Deny),
            access_approval_lifetime: ApprovalLifetime::Turn,
            persistent_approval_permitted: false,
        };
        let policy = |t: OriginAccessTiers| t.to_origin_policy();
        assert_eq!(policy(tiers).access, Some(Access::Deny));
        let tiers = OriginAccessTiers {
            user_origin_access: Some(Access::Allow),
            ..tiers
        };
        assert_eq!(policy(tiers).access, Some(Access::Allow));
        let tiers = OriginAccessTiers {
            managed_default_access: Some(Access::Deny),
            ..tiers
        };
        assert_eq!(policy(tiers).access, Some(Access::Deny));
        let tiers = OriginAccessTiers {
            managed_origin_access: Some(Access::Allow),
            ..tiers
        };
        assert_eq!(policy(tiers).access, Some(Access::Allow));
        let out = policy(tiers);
        assert_eq!(out.downloads, None);
        assert_eq!(out.access_approval_lifetime, ApprovalLifetime::Turn);
        assert!(!out.persistent_approval_permitted);
    }

    #[test]
    fn origin_access_tiers_persistence_and_lifetime_come_from_managed_rules_only() {
        let (_files, config) = tier_config(
            "",
            r#"
            [browser_use.default_origin_policy]
            access_approval_lifetime = "turn"
            [browser_use.origins."https://p.example"]
            persistent_approval = false
            [browser_use.origins."https://t.example"]
            access_approval_lifetime = "thread"
            "#,
        );
        let a = config.origin_access_tiers("https://a.example");
        assert_eq!(a.access_approval_lifetime, ApprovalLifetime::Turn);
        assert!(a.persistent_approval_permitted);
        assert!(
            !config
                .origin_access_tiers("https://p.example")
                .persistent_approval_permitted
        );
        assert_eq!(
            config
                .origin_access_tiers("https://t.example")
                .access_approval_lifetime,
            ApprovalLifetime::Thread
        );
        let (_files, config) = tier_config(
            "",
            "[browser_use]\nallow_global_persistent_approval = false\n",
        );
        assert!(
            !config
                .origin_access_tiers("https://x.example")
                .persistent_approval_permitted
        );
    }
}
