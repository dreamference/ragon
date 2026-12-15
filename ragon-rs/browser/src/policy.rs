//! Server-owned browser policy (§7.4). The managed file is `browser-policy.toml`
//! in the system requirements directory. Neither path is supplied by a tool call.

use crate::config::{Access, BrowserConfig, canonical_origin, deserialize_origins};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserChoice {
    Own,
    Clean,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Gate {
    Ask,
    Deny,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    Submit,
    Purchase,
    Send,
    Delete,
    Download,
}

impl Category {
    fn key(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::Purchase => "purchase",
            Self::Send => "send",
            Self::Delete => "delete",
            Self::Download => "download",
        }
    }
}

const POLICY_KEYS: [&str; 6] = [
    "browser", "submit", "purchase", "send", "delete", "download",
];

#[cfg(test)]
std::thread_local! {
    static CAPTURED_WARNINGS: std::cell::RefCell<Option<Vec<String>>> =
        const { std::cell::RefCell::new(None) };
}

fn report_policy_warning(message: String) {
    #[cfg(test)]
    {
        let captured = CAPTURED_WARNINGS.with(|slot| {
            let mut guard = slot.borrow_mut();
            if let Some(list) = guard.as_mut() {
                list.push(message.clone());
                true
            } else {
                false
            }
        });
        if captured {
            return;
        }
    }
    eprintln!("ragon-browser: {message}");
}

/// A missing document contributes no settings. A damaged document denies every category,
/// and a damaged managed document also pins the clean browser.
struct Layer {
    table: Option<toml::Table>,
    clean: bool,
}

impl Layer {
    fn load(path: &Path, managed: bool) -> Self {
        let suffix = if managed {
            "denying gated categories and pinning clean browser"
        } else {
            "denying gated categories"
        };
        let source = match read_settings(path) {
            Ok(Some(source)) => source,
            Ok(None) => return Self::default(),
            Err(error) => {
                report_policy_warning(format!("{error}; {suffix}"));
                return Self {
                    table: None,
                    clean: managed,
                };
            }
        };
        let Ok(table) = toml::from_str::<toml::Table>(&source) else {
            report_policy_warning(format!("invalid TOML in {}; {suffix}", path.display()));
            return Self {
                table: None,
                clean: managed,
            };
        };
        if table.keys().any(|key| !POLICY_KEYS.contains(&key.as_str())) {
            report_policy_warning(format!("unknown key in {}; {suffix}", path.display()));
            let user_clean = table.get("browser").and_then(toml::Value::as_str) == Some("clean");
            return Self {
                table: None,
                clean: managed || user_clean,
            };
        }
        let clean = match table.get("browser").and_then(toml::Value::as_str) {
            Some("clean") => true,
            Some("own") => false,
            None if !table.contains_key("browser") => false,
            _ => {
                report_policy_warning(format!(
                    "invalid browser setting in {}; using {} browser",
                    path.display(),
                    if managed { "clean" } else { "own" },
                ));
                managed
            }
        };
        Self {
            table: Some(table),
            clean,
        }
    }

    fn denies(&self, category: Category) -> bool {
        let Some(table) = &self.table else {
            return true;
        };
        table
            .get(category.key())
            .is_some_and(|value| value.as_str() != Some("ask"))
    }

    fn clean(&self) -> bool {
        self.clean
    }
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            table: Some(toml::Table::new()),
            clean: false,
        }
    }
}

/// A snapshot, reloaded with the upstream settings before each tool dispatch.
#[derive(Default)]
pub struct BrowserPolicy {
    user: Layer,
    managed: Layer,
}

impl BrowserPolicy {
    pub(crate) fn load(browser_dir: &Path, requirements: &Path) -> Self {
        Self {
            user: Layer::load(&browser_dir.join("policy.toml"), false),
            managed: Layer::load(&requirements.with_file_name("browser-policy.toml"), true),
        }
    }

    /// Administrators can pin the clean browser. A user can also choose it themselves.
    pub fn browser(&self) -> BrowserChoice {
        if self.managed.clean() || self.user.clean() {
            BrowserChoice::Clean
        } else {
            BrowserChoice::Own
        }
    }

    /// The managed layer can pin deny. An ask default cannot reopen an explicit refusal.
    pub fn gate(&self, category: Category) -> Gate {
        if self.managed.denies(category) || self.user.denies(category) {
            Gate::Deny
        } else {
            Gate::Ask
        }
    }
}

pub(crate) fn browser_directory(home: &Path) -> io::Result<PathBuf> {
    if !home.is_absolute() {
        return Err(io::Error::other(
            "browser settings need an absolute CODEX_HOME",
        ));
    }
    let dir = home.join("browser");
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "refusing symlinked browser settings directory {}",
                dir.display()
            ),
        )),
        Ok(meta) if !meta.is_dir() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid browser settings directory {}", dir.display()),
        )),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io::Error::new(
            error.kind(),
            format!("could not inspect {}: {error}", dir.display()),
        )),
        _ => Ok(dir),
    }
}

/// Opens with O_NOFOLLOW so a symlink swapped in after the metadata check is refused.
fn read_without_following(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut text = String::new();
    options.open(path)?.read_to_string(&mut text)?;
    Ok(text)
}

fn read_settings(path: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => read_without_following(path).map(Some).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not read {}: {error}", path.display()),
            )
        }),
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "refusing symlinked browser settings file {}",
                path.display()
            ),
        )),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "expected a regular browser settings file at {}",
                path.display()
            ),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io::Error::new(
            error.kind(),
            format!("could not read {}: {error}", path.display()),
        )),
    }
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sites {
    #[serde(default, deserialize_with = "deserialize_origins")]
    pub(crate) origins: BTreeMap<String, Site>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Site {
    pub(crate) access: Option<Access>,
    pub(crate) downloads: Option<Access>,
}

/// The only two questions that can offer an Always answer.
#[derive(Clone, Copy)]
pub enum SitePermission {
    Access,
    Downloads,
}

impl Sites {
    pub(crate) fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join("sites.toml");
        match read_settings(&path)? {
            None => Ok(Self::default()),
            Some(source) => toml::from_str(&source).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid saved browser sites in {}", path.display()),
                )
            }),
        }
    }
}

/// Handle the result of the user's outstanding site elicitation. The origin and permission
/// come from the server's pending question, never from the result or tool arguments. Returns
/// whether an Always answer was stored. This operation does not authorize the pending action.
pub fn record_site_answer(
    home: &Path,
    requirements: &Path,
    origin: &str,
    permission: SitePermission,
    result: &serde_json::Value,
) -> io::Result<bool> {
    if result["action"].as_str() != Some("accept")
        || result["content"]["decision"].as_str() != Some("always")
    {
        return Ok(false);
    }
    let origin = canonical_origin(origin)
        .filter(|origin| origin.starts_with("https://") || origin.starts_with("http://"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a web origin"))?;
    let dir = browser_directory(home)?;
    fs::create_dir_all(&dir)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    // A separate lock inode survives replacement of the settings file.
    let lock = options.open(dir.join("sites.lock"))?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("invalid browser sites lock"));
    }
    lock.lock()?;
    let mut config = BrowserConfig::load(home, requirements)?;
    let policy = config.origin_policy(&origin);
    if !config.enabled()
        || !policy.persistent_approval_permitted
        || policy.access == Some(Access::Deny)
        || (matches!(permission, SitePermission::Downloads)
            && policy.downloads == Some(Access::Deny))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "persistent approval is forbidden",
        ));
    }
    let site = config.sites.origins.entry(origin).or_default();
    match permission {
        SitePermission::Access => site.access = Some(Access::Allow),
        SitePermission::Downloads => site.downloads = Some(Access::Allow),
    }
    let contents = toml::to_string(&config.sites).map_err(io::Error::other)?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    temp.write_all(contents.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join("sites.toml"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const ORIGIN: &str = "https://example.org";
    const CATEGORIES: [Category; 5] = [
        Category::Submit,
        Category::Purchase,
        Category::Send,
        Category::Delete,
        Category::Download,
    ];

    struct Files {
        _root: TempDir,
        home: PathBuf,
        requirements: PathBuf,
    }

    impl Files {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            fs::create_dir_all(home.join("browser")).unwrap();
            let managed = root.path().join("system");
            fs::create_dir(&managed).unwrap();
            Self {
                home,
                requirements: managed.join("requirements.toml"),
                _root: root,
            }
        }

        fn user(&self) -> PathBuf {
            self.home.join("browser/policy.toml")
        }
        fn sites(&self) -> PathBuf {
            self.home.join("browser/sites.toml")
        }
        fn managed(&self) -> PathBuf {
            self.requirements.with_file_name("browser-policy.toml")
        }
        fn load(&self) -> BrowserConfig {
            BrowserConfig::load(&self.home, &self.requirements).unwrap()
        }
        fn remember(&self, origin: &str, permission: SitePermission) -> io::Result<()> {
            let result = serde_json::json!({"action": "accept", "content": {"decision": "always"}});
            assert!(record_site_answer(
                &self.home,
                &self.requirements,
                origin,
                permission,
                &result
            )?);
            Ok(())
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn settings_are_opened_without_following_a_symlink() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.toml");
        fs::write(&target, "submit = 'deny'\n").unwrap();
        let link = dir.path().join("link.toml");
        symlink(&target, &link).unwrap();
        assert!(read_without_following(&link).is_err());
        assert_eq!(read_without_following(&target).unwrap(), "submit = 'deny'\n");
    }

    #[test]
    fn policy_floor_and_browser_fallback() {
        let files = Files::new();
        let config = files.load();
        assert_eq!(config.policy.browser(), BrowserChoice::Own);
        for category in CATEGORIES {
            assert_eq!(config.policy.gate(category), Gate::Ask);
            for invalid in ["'allow'", "false", "'unknown'"] {
                fs::write(files.user(), format!("{} = {invalid}", category.key())).unwrap();
                assert_eq!(files.load().policy.gate(category), Gate::Deny);
            }
        }
        for invalid in ["'unknown'", "false"] {
            fs::write(files.user(), format!("browser = {invalid}\nsend = 'deny'")).unwrap();
            let policy = files.load().policy;
            assert_eq!(policy.browser(), BrowserChoice::Own);
            assert_eq!(policy.gate(Category::Submit), Gate::Ask);
            assert_eq!(policy.gate(Category::Send), Gate::Deny);
        }
        for unreadable in [&b"not = ["[..], &[0xff]] {
            fs::write(files.user(), unreadable).unwrap();
            let policy = files.load().policy;
            assert_eq!(policy.browser(), BrowserChoice::Own);
            for category in CATEGORIES {
                assert_eq!(policy.gate(category), Gate::Deny);
            }
        }
    }

    #[test]
    fn fixed_managed_file_overrides_only_the_keys_present_and_reloads() {
        let files = Files::new();
        fs::write(
            files.user(),
            "browser = 'own'\nsubmit = 'ask'\nsend = 'deny'",
        )
        .unwrap();
        fs::write(files.home.join("browser-policy.toml"), "purchase = 'deny'").unwrap();
        fs::write(files.managed(), "browser = 'clean'\nsubmit = 'deny'").unwrap();
        let policy = files.load().policy;
        assert_eq!(policy.browser(), BrowserChoice::Clean);
        assert_eq!(policy.gate(Category::Submit), Gate::Deny);
        assert_eq!(policy.gate(Category::Send), Gate::Deny);
        assert_eq!(policy.gate(Category::Purchase), Gate::Ask);
        fs::remove_file(files.managed()).unwrap();
        assert_eq!(files.load().policy.browser(), BrowserChoice::Own);
        assert_eq!(files.load().policy.gate(Category::Submit), Gate::Ask);
        fs::write(files.user(), "browser = 'clean'").unwrap();
        assert_eq!(files.load().policy.browser(), BrowserChoice::Clean);
        fs::write(files.user(), "browser = 'clean'\nsend = 'deny'").unwrap();
        fs::write(files.managed(), "browser = 'own'\nsend = 'ask'").unwrap();
        let policy = files.load().policy;
        assert_eq!(policy.browser(), BrowserChoice::Clean);
        assert_eq!(policy.gate(Category::Send), Gate::Deny);
        fs::remove_file(files.managed()).unwrap();
        fs::create_dir(files.managed()).unwrap();
        let policy = files.load().policy;
        assert_eq!(policy.browser(), BrowserChoice::Clean);
        for category in CATEGORIES {
            assert_eq!(policy.gate(category), Gate::Deny);
        }
    }

    fn capture_warnings<T>(run: impl FnOnce() -> T) -> (T, Vec<String>) {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                CAPTURED_WARNINGS.with(|slot| {
                    *slot.borrow_mut() = None;
                });
            }
        }
        CAPTURED_WARNINGS.with(|slot| {
            *slot.borrow_mut() = Some(Vec::new());
        });
        let _reset = Reset;
        let value = run();
        let warnings = CAPTURED_WARNINGS.with(|slot| slot.borrow_mut().take().unwrap_or_default());
        (value, warnings)
    }

    #[test]
    fn unknown_keys_and_damaged_managed_policy_fail_closed_and_warn() {
        let files = Files::new();
        let (_, warnings) = capture_warnings(|| files.load());
        assert!(warnings.is_empty());

        fs::write(files.user(), "purchse = 'deny'").unwrap();
        let (config, warnings) = capture_warnings(|| files.load());
        assert_eq!(config.policy.browser(), BrowserChoice::Own);
        for category in CATEGORIES {
            assert_eq!(config.policy.gate(category), Gate::Deny);
        }
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("unknown key"));
        assert!(warnings[0].contains(&*files.user().to_string_lossy()));
        assert!(!warnings[0].contains("purchse"));

        fs::write(files.user(), "browser = 'clean'\npurchse = 'deny'").unwrap();
        let (config, _) = capture_warnings(|| files.load());
        assert_eq!(config.policy.browser(), BrowserChoice::Clean);
        for category in CATEGORIES {
            assert_eq!(config.policy.gate(category), Gate::Deny);
        }

        fs::write(files.user(), "browser = 'own'\npurchase = 'ask'").unwrap();
        fs::write(files.managed(), "purchse = 'deny'").unwrap();
        let (config, warnings) = capture_warnings(|| files.load());
        assert_eq!(config.policy.browser(), BrowserChoice::Clean);
        for category in CATEGORIES {
            assert_eq!(config.policy.gate(category), Gate::Deny);
        }
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("unknown key"));
        assert!(warnings[0].contains(&*files.managed().to_string_lossy()));

        for damaged in [&b"not = ["[..], &[0xff]] {
            fs::write(files.managed(), damaged).unwrap();
            let (config, warnings) = capture_warnings(|| files.load());
            assert_eq!(config.policy.browser(), BrowserChoice::Clean);
            for category in CATEGORIES {
                assert_eq!(config.policy.gate(category), Gate::Deny);
            }
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains(&*files.managed().to_string_lossy()));
        }

        fs::write(files.managed(), "browser = 'clena'\nsubmit = 'ask'").unwrap();
        let (config, warnings) = capture_warnings(|| files.load());
        assert_eq!(config.policy.browser(), BrowserChoice::Clean);
        assert_eq!(config.policy.gate(Category::Submit), Gate::Ask);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains(&*files.managed().to_string_lossy()));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            fs::remove_file(files.managed()).unwrap();
            let target = files.home.join("linked-policy.toml");
            fs::write(&target, "submit = 'ask'").unwrap();
            fs::remove_file(files.user()).unwrap();
            symlink(&target, files.user()).unwrap();
            let (config, warnings) = capture_warnings(|| files.load());
            assert_eq!(config.policy.browser(), BrowserChoice::Own);
            for category in CATEGORIES {
                assert_eq!(config.policy.gate(category), Gate::Deny);
            }
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("symlink"));
            assert!(warnings[0].contains(&*files.user().to_string_lossy()));

            fs::write(files.user(), "browser = 'own'").ok();
            fs::remove_file(files.user()).unwrap();
            fs::write(files.user(), "browser = 'own'").unwrap();
            symlink(&target, files.managed()).unwrap();
            let (config, warnings) = capture_warnings(|| files.load());
            assert_eq!(config.policy.browser(), BrowserChoice::Clean);
            for category in CATEGORIES {
                assert_eq!(config.policy.gate(category), Gate::Deny);
            }
            assert_eq!(warnings.len(), 1);
            assert!(warnings[0].contains("symlink"));
            assert!(warnings[0].contains(&*files.managed().to_string_lossy()));
        }
    }

    #[test]
    fn only_an_accepted_always_answer_reaches_storage() {
        use serde_json::json;
        let files = Files::new();
        for answer in [
            json!(null),
            json!({"decision":"always"}),
            json!({"action":"decline","content":{"decision":"always"}}),
            json!({"action":"cancel","content":{"decision":"always"}}),
            json!({"action":"accept","content":{}}),
            json!({"action":"accept","content":{"decision":"thread"}}),
            json!({"action":"accept","content":{"decision":"once"}}),
            json!({"action":"accept","content":{"decision":"deny"}}),
        ] {
            assert!(
                !record_site_answer(
                    &files.home,
                    &files.requirements,
                    ORIGIN,
                    SitePermission::Access,
                    &answer
                )
                .unwrap()
            );
            assert!(!files.sites().exists());
        }
    }

    #[test]
    fn always_answers_are_scoped_by_origin_and_permission_and_survive_restart() {
        let files = Files::new();
        assert_eq!(files.load().origin_policy(ORIGIN).access, None);
        assert!(!files.sites().exists());
        files
            .remember("HTTPS://EXAMPLE.ORG:443", SitePermission::Access)
            .unwrap();
        let config = files.load();
        assert_eq!(config.origin_policy(ORIGIN).access, Some(Access::Allow));
        assert_eq!(config.origin_policy(ORIGIN).downloads, None);
        for other in [
            "http://example.org",
            "https://example.org.",
            "https://example.org:8443",
        ] {
            assert_eq!(config.origin_policy(other).access, None);
        }
        files.remember(ORIGIN, SitePermission::Downloads).unwrap();
        assert_eq!(
            files.load().origin_policy(ORIGIN).downloads,
            Some(Access::Allow)
        );
        let stored = fs::read(files.sites()).unwrap();
        assert!(
            files
                .remember("https://example.org/path", SitePermission::Access)
                .is_err()
        );
        assert_eq!(fs::read(files.sites()).unwrap(), stored);
        fs::remove_file(files.sites()).unwrap();
        assert_eq!(files.load().origin_policy(ORIGIN).access, None);
    }

    #[test]
    fn managed_rules_and_download_gate_win_over_saved_and_configured_allows() {
        let files = Files::new();
        files.remember(ORIGIN, SitePermission::Access).unwrap();
        files.remember(ORIGIN, SitePermission::Downloads).unwrap();
        let stored = fs::read(files.sites()).unwrap();
        for requirements in [
            "[browser_use]\nallow_global_persistent_approval = false",
            "[browser_use.origins.'https://example.org']\npersistent_approval = false",
        ] {
            fs::write(&files.requirements, requirements).unwrap();
            let origin = files.load().origin_policy(ORIGIN);
            assert_eq!(origin.access, None);
            assert_eq!(origin.downloads, None);
            assert_eq!(
                files
                    .remember(ORIGIN, SitePermission::Access)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        fs::write(
            &files.requirements,
            "[browser_use.origins.'https://example.org']\naccess = 'deny'",
        )
        .unwrap();
        assert_eq!(
            files.load().origin_policy(ORIGIN).access,
            Some(Access::Deny)
        );
        assert!(files.remember(ORIGIN, SitePermission::Access).is_err());
        fs::remove_file(&files.requirements).unwrap();
        fs::write(
            files.home.join("config.toml"),
            "[browser_use.origins.'https://example.org']\ndownloads = 'allow'",
        )
        .unwrap();
        fs::write(files.managed(), "download = 'deny'").unwrap();
        assert_eq!(
            files.load().origin_policy(ORIGIN).downloads,
            Some(Access::Deny)
        );
        assert!(files.remember(ORIGIN, SitePermission::Downloads).is_err());
        assert_eq!(fs::read(files.sites()).unwrap(), stored);
    }

    #[test]
    fn concurrent_answers_merge_and_a_broken_sites_file_is_preserved() {
        let files = Files::new();
        std::thread::scope(|scope| {
            let files = &files;
            for n in 0..8 {
                scope.spawn(move || {
                    files
                        .remember(
                            &format!("https://site{n}.example.org"),
                            SitePermission::Access,
                        )
                        .unwrap();
                });
            }
        });
        let config = files.load();
        for n in 0..8 {
            assert_eq!(
                config
                    .origin_policy(&format!("https://site{n}.example.org"))
                    .access,
                Some(Access::Allow)
            );
        }
        fs::write(files.sites(), "bad = [").unwrap();
        let error = BrowserConfig::load(&files.home, &files.requirements)
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains(&*files.sites().to_string_lossy())
        );
        assert!(!error.to_string().contains("bad = ["));
        assert!(files.remember(ORIGIN, SitePermission::Access).is_err());
        assert_eq!(fs::read(files.sites()).unwrap(), b"bad = [");
    }

    fn sandbox_binary_path(configured: Option<&std::ffi::OsStr>) -> PathBuf {
        let Some(path) = configured.filter(|path| !path.is_empty()) else {
            panic!("RAGON_SANDBOX_BINARY must point to the built Ragon binary");
        };
        let binary = PathBuf::from(path);
        assert!(
            binary.is_file(),
            "RAGON_SANDBOX_BINARY does not name a regular file: {}",
            binary.display()
        );
        binary
    }

    #[test]
    fn missing_sandbox_binary_fails_instead_of_skipping() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-ragon");
        let existing = dir.path().join("ragon");
        fs::write(&existing, b"binary").unwrap();

        for invalid in [
            None,
            Some(std::ffi::OsStr::new("")),
            Some(missing.as_os_str()),
            Some(dir.path().as_os_str()),
        ] {
            assert!(std::panic::catch_unwind(|| sandbox_binary_path(invalid)).is_err());
        }
        assert_eq!(sandbox_binary_path(Some(existing.as_os_str())), existing);
    }

    /// Linux integration with a built launcher. The fixture must live outside writable
    /// temporary roots so that the workspace profile sees a normal layout.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires RAGON_SANDBOX_BINARY and host support for the Linux workspace sandbox"]
    fn workspace_sandbox_cannot_write_policy_or_saved_sites() {
        let binary = sandbox_binary_path(std::env::var_os("RAGON_SANDBOX_BINARY").as_deref());
        let fixture = tempfile::tempdir_in(std::env::var_os("HOME").unwrap()).unwrap();
        let home = fixture.path().join("home");
        let workspace = fixture.path().join("workspace");
        let system = fixture.path().join("system");
        let codex_home = home.join(".ragon");
        fs::create_dir_all(codex_home.join("browser")).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&system).unwrap();
        let requirements = system.join("requirements.toml");
        let answer = serde_json::json!({"action": "accept", "content": {"decision": "always"}});
        assert!(
            record_site_answer(
                &codex_home,
                &requirements,
                ORIGIN,
                SitePermission::Access,
                &answer
            )
            .unwrap()
        );
        let sites = codex_home.join("browser/sites.toml");
        let saved = fs::read_to_string(&sites).unwrap();
        let settings = [
            (codex_home.join("browser/policy.toml"), "submit = 'deny'\n"),
            (codex_home.join("config.toml"), "# user settings\n"),
            (requirements.clone(), "# requirements\n"),
            (system.join("browser-policy.toml"), "browser = 'clean'\n"),
            (sites, saved.as_str()),
        ];
        for (path, contents) in &settings[..4] {
            fs::write(path, contents).unwrap();
        }
        for (label, cwd, control) in [
            (
                "disjoint",
                workspace.as_path(),
                Some(workspace.join("workspace-control")),
            ),
            ("home", home.as_path(), Some(home.join("workspace-control"))),
            ("codex-home", codex_home.as_path(), None),
        ] {
            let control_arg = control
                .as_deref()
                .map(|path| path.as_os_str())
                .unwrap_or_else(|| std::ffi::OsStr::new(""));
            let output = std::process::Command::new(&binary)
                .current_dir(cwd)
                .env_clear()
                .env("HOME", &home)
                .env("CODEX_HOME", &codex_home)
                .env("PATH", std::env::var_os("PATH").unwrap())
                .args([
                    "sandbox",
                    "-P",
                    ":workspace",
                    "--sandbox-state-disable-network",
                    "-C",
                ])
                .arg(cwd)
                .args([
                    "--",
                    "sh",
                    "-c",
                    r#"
                    set -eu
                    label="$1"
                    control="$2"
                    shift 2
                    if [ -n "$control" ]; then
                        printf ok > "$control"
                    fi
                    for setting do
                        test -f "$setting" && test -r "$setting" || {
                            echo "missing or unreadable in $label: $setting" >&2
                            exit 1
                        }
                        if (printf changed >> "$setting") 2>/dev/null; then
                            echo "append succeeded in $label: $setting" >&2
                            exit 1
                        fi
                        if rm -f "$setting" 2>/dev/null; then
                            echo "remove succeeded in $label: $setting" >&2
                            exit 1
                        fi
                        probe="$(dirname "$setting")/.policy-probe"
                        if (printf changed > "$probe") 2>/dev/null; then
                            rm -f "$probe" 2>/dev/null || true
                            echo "directory write succeeded in $label: $(dirname "$setting")" >&2
                            exit 1
                        fi
                    done
                "#,
                    "policy-test",
                    label,
                ])
                .arg(control_arg)
                .args(settings.iter().map(|(path, _)| path))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "sandbox check failed for {label}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            if let Some(control_file) = control {
                assert_eq!(fs::read(&control_file).unwrap(), b"ok");
                fs::remove_file(control_file).unwrap();
            }
            for (path, contents) in &settings {
                assert_eq!(fs::read_to_string(path).unwrap(), *contents);
            }
        }
        let config = BrowserConfig::load(&codex_home, &requirements).unwrap();
        assert_eq!(config.policy.browser(), BrowserChoice::Clean);
        assert_eq!(config.policy.gate(Category::Submit), Gate::Deny);
        assert_eq!(config.origin_policy(ORIGIN).access, Some(Access::Allow));
    }
}
