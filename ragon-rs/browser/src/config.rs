//! The user and managed `[browser_use]` settings from §4.6.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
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
struct Document<T> {
    #[serde(default)]
    features: Features,
    #[serde(default)]
    browser_use: T,
}

#[derive(Default, Deserialize)]
struct Features {
    browser_use: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserConfig {
    #[serde(rename = "allow_history_access")]
    _allow_history_access: Option<bool>,
    #[serde(default)]
    default_origin_policy: UserOrigin,
    #[serde(default)]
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
    #[serde(default)]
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

/// A snapshot of the user configuration and managed requirements.
#[derive(Default)]
pub struct BrowserConfig {
    user: Document<UserConfig>,
    managed: Document<Requirements>,
}

impl BrowserConfig {
    /// Read the user config under `codex_home` and the machine's requirements file.
    /// A missing file contributes no settings. A malformed or unreadable file is an error.
    pub fn load(codex_home: &Path, requirements_file: &Path) -> io::Result<Self> {
        Ok(Self {
            user: read_document(&codex_home.join("config.toml"))?,
            managed: read_document(requirements_file)?,
        })
    }

    pub fn enabled(&self) -> bool {
        self.managed
            .features
            .browser_use
            .or(self.user.features.browser_use)
            .unwrap_or(true)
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
        let managed = &self.managed.browser_use;
        let managed_origin = managed.origins.get(origin);
        let user = &self.user.browser_use;
        let user_origin = user.origins.get(origin);
        OriginPolicy {
            access: managed_origin
                .and_then(|rule| rule.access)
                .or(managed.default_origin_policy.access)
                .or_else(|| user_origin.and_then(|rule| rule.access))
                .or(user.default_origin_policy.access),
            downloads: managed_origin
                .and_then(|rule| rule.downloads)
                .or_else(|| user_origin.and_then(|rule| rule.downloads)),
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
}

fn read_document<T: Default + for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(error) => return Err(error),
    };
    // TOML diagnostics can quote arbitrary settings elsewhere in the source file.
    toml::from_str(&source)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid browser configuration"))
}

pub(crate) fn system_requirements_file() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("ProgramData")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join(r"OpenAI\Codex\requirements.toml")
    }
    #[cfg(not(windows))]
    PathBuf::from("/etc/codex/requirements.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
