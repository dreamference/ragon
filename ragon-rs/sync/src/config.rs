//! What a device keeps for sync (specs/DREAMFERENCE_RAGON_SYNC.md §5.1, §11):
//!
//! - `~/.ragon/sync/device.toml` (0600): the device's id, name and secret from pairing, and the
//!   hub's port. The secret opens the hub's `/api/sync/` routes on the node and nothing else. The
//!   node's address is never kept: it is found by the node tiers each time the agent starts
//!   (`ragon node`), and on the node itself the hub is on loopback.
//! - `[sync]` in the user's own `~/.config/dreamference/config.toml`, never a repository's file:
//!   `exec` (publish `ragon exec` sessions too, off), `exclude` (folders whose threads never leave
//!   this device) and `replicate` (Phase 4, not built).

use std::path::Path;
use std::path::PathBuf;

use ragon_web_server::auth;

/// The sync folder under `ragon`'s home: the device file, the agent's state, and on the node the hub.
pub fn sync_dir(codex_home: &Path) -> PathBuf {
    codex_home.join("sync")
}

pub fn device_path(codex_home: &Path) -> PathBuf {
    sync_dir(codex_home).join("device.toml")
}

fn stop_path(codex_home: &Path) -> PathBuf {
    sync_dir(codex_home).join("stopped")
}

/// Ends the agents that run now, also one started by hand: each ends once this mark is not the one it started with.
pub(crate) fn stop_agents(codex_home: &Path) -> std::io::Result<()> {
    auth::write_private(&stop_path(codex_home), &auth::random_hex(8))
}

/// The mark of the last `ragon sync disable`, if there was one.
pub(crate) fn stop_mark(codex_home: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(stop_path(codex_home)) {
        Ok(mark) => Ok(Some(mark)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Whether `ragon sync disable` ran since `mark` was read. A read error says nothing.
pub(crate) fn stopped_since(codex_home: &Path, mark: &Option<String>) -> bool {
    stop_mark(codex_home).is_ok_and(|now| now != *mark)
}

/// This device's pairing with the hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceFile {
    pub device: String,
    pub name: String,
    pub secret: String,
    /// The hub's port: `ragon web`'s.
    pub port: u16,
    /// The node itself: its hub is on loopback.
    pub local: bool,
}

impl DeviceFile {
    pub fn load(codex_home: &Path) -> Option<DeviceFile> {
        Self::read(codex_home).ok()
    }

    fn read(codex_home: &Path) -> std::io::Result<DeviceFile> {
        if codex_home.join(ragon_primary_store::SYNC_DISABLED).try_exists()? {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let text = std::fs::read_to_string(device_path(codex_home))?;
        Self::parse(&text).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid sync pairing"))
    }

    /// Missing or replaced ends this pairing. Other read errors may be temporary.
    pub(crate) fn is_current(&self, codex_home: &Path) -> std::io::Result<bool> {
        match Self::read(codex_home) {
            Ok(current) => Ok(*self == current),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err),
        }
    }

    fn parse(text: &str) -> Option<DeviceFile> {
        let table: toml::Table = toml::from_str(text).ok()?;
        let text_of = |key: &str| table.get(key).and_then(toml::Value::as_str).map(str::to_string);
        Some(DeviceFile {
            device: text_of("device")?,
            name: text_of("name").unwrap_or_default(),
            secret: text_of("secret")?,
            port: table.get("port").and_then(toml::Value::as_integer).and_then(|port| u16::try_from(port).ok()).unwrap_or(3100),
            local: table.get("local").and_then(toml::Value::as_bool).unwrap_or(false),
        })
    }

    pub fn save(&self, codex_home: &Path) -> std::io::Result<()> {
        let mut table = toml::Table::new();
        table.insert("device".to_string(), toml::Value::String(self.device.clone()));
        table.insert("name".to_string(), toml::Value::String(self.name.clone()));
        table.insert("secret".to_string(), toml::Value::String(self.secret.clone()));
        table.insert("port".to_string(), toml::Value::Integer(i64::from(self.port)));
        table.insert("local".to_string(), toml::Value::Boolean(self.local));
        let text = format!(
            "# Written by `ragon sync enable`; `ragon sync forget` removes it. The secret opens the sync\n\
             # hub's routes on the node (`/api/sync/`) and nothing else; `ragon web revoke` ends it.\n{}",
            toml::to_string(&table).unwrap_or_default()
        );
        ragon_primary_store::save_sync_pairing(codex_home, &text)
    }
}

/// `[sync]` in the user's configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Publish `ragon exec` sessions too (O2: they are not threads a user browses).
    pub exec: bool,
    /// Folders whose threads never leave this device, absolute.
    pub exclude: Vec<PathBuf>,
    /// Copy other devices' threads into this device's own store (Phase 4; not built).
    pub replicate: bool,
}

impl Settings {
    /// Reads `[sync]` from the user's own configuration file; nothing set is the defaults.
    pub fn load() -> Settings {
        Settings::load_checked().unwrap_or_default()
    }

    /// As `load`, but a file that is there and does not read or parse is an error, never the
    /// defaults: the agent must not take a typo for an empty `[sync] exclude`.
    pub fn load_checked() -> Result<Settings, String> {
        match home() {
            Some(home) => Settings::load_from(&home, ragon_airgapped::old_home_dir().as_deref()),
            None => Ok(Settings::default()),
        }
    }

    /// `[sync]` of the user whose home folder is `home`. A folder excluded in the `old` home folder
    /// (`ragon_airgapped::old_home_dir`) stays excluded.
    fn load_from(home: &Path, old: Option<&Path>) -> Result<Settings, String> {
        let read = |home: &Path| Settings::read(&home.join(".config").join("dreamference").join("config.toml"), Some(home));
        let mut settings = read(home)?;
        if let Some(old) = old {
            settings.exclude.extend(read(old)?.exclude);
        }
        Ok(settings)
    }

    pub fn read(config: &Path, home: Option<&Path>) -> Result<Settings, String> {
        let text = match std::fs::read_to_string(config) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
            Err(err) => return Err(format!("could not read {}: {err}", config.display())),
        };
        toml::from_str::<toml::Table>(&text).map_err(|err| format!("{} is not valid TOML: {err}", config.display()))?;
        let mut settings = Settings::parse(&text, home);
        // A thread records the folder a link leads to; the entry as written counts too.
        let real: Vec<_> = settings.exclude.iter().flat_map(|folder| resolved(folder)).filter(|real| !settings.exclude.contains(real)).collect();
        settings.exclude.extend(real);
        Ok(settings)
    }

    pub fn parse(text: &str, home: Option<&Path>) -> Settings {
        let Ok(table) = toml::from_str::<toml::Table>(text) else { return Settings::default() };
        let Some(sync) = table.get("sync").and_then(toml::Value::as_table) else { return Settings::default() };
        let flag = |key: &str| sync.get(key).and_then(toml::Value::as_bool).unwrap_or(false);
        let exclude = sync
            .get("exclude")
            .and_then(toml::Value::as_array)
            .map(|paths| paths.iter().filter_map(toml::Value::as_str).filter_map(|path| expand(path, home)).collect())
            .unwrap_or_default();
        Settings { exec: flag("exec"), exclude, replicate: flag("replicate") }
    }

    /// Whether a thread that ran in `cwd` stays on this device.
    pub fn excluded(&self, cwd: &str) -> bool {
        let cwd = Path::new(cwd);
        self.exclude.iter().any(|folder| cwd.starts_with(folder))
    }
}

fn home() -> Option<PathBuf> {
    let (home, profile) = (std::env::var_os("HOME"), std::env::var_os("USERPROFILE"));
    if cfg!(windows) {
        home_from(profile, home)
    } else {
        home_from(home, profile)
    }
}

/// The home folder from given values, the first that is set and not empty: `HOME` then
/// `USERPROFILE`, and the other way round on Windows.
fn home_from(home: Option<std::ffi::OsString>, userprofile: Option<std::ffi::OsString>) -> Option<PathBuf> {
    home.filter(|home| !home.is_empty()).or_else(|| userprofile.filter(|home| !home.is_empty())).map(PathBuf::from)
}

/// `~/x` (and `~\x` on Windows) and absolute paths; anything relative names no folder.
fn expand(path: &str, home: Option<&Path>) -> Option<PathBuf> {
    expand_for(path, home, cfg!(windows))
}

fn expand_for(path: &str, home: Option<&Path>, windows: bool) -> Option<PathBuf> {
    let path = path.trim();
    let rest = path.strip_prefix("~/").or_else(|| if windows { path.strip_prefix("~\\") } else { None });
    if let Some(rest) = rest {
        return home.map(|home| home.join(rest));
    }
    if path == "~" {
        return home.map(Path::to_path_buf);
    }
    let path = PathBuf::from(path);
    path.is_absolute().then_some(path)
}

/// `folder` with its links followed, as far as it exists.
fn resolved(folder: &Path) -> Vec<PathBuf> {
    for part in folder.ancestors() {
        let (Ok(real), Ok(rest)) = (part.canonicalize(), folder.strip_prefix(part)) else { continue };
        return spellings(real).into_iter().map(|real| real.join(rest)).collect();
    }
    vec![folder.to_path_buf()]
}

/// The ways a thread may have recorded the folder that `canonicalize` calls `real`: as it is, and
/// without the `\\?\` of Windows where a drive or a share follows. Nothing else has a plain form.
fn spellings(real: PathBuf) -> Vec<PathBuf> {
    let plain = real.to_str().and_then(|text| text.strip_prefix(r"\\?\")).and_then(|text| match text.strip_prefix(r"UNC\") {
        Some(share) => Some(format!(r"\\{share}")),
        None => (text.as_bytes().get(1) == Some(&b':')).then(|| text.to_string()),
    });
    std::iter::once(real).chain(plain.map(PathBuf::from)).collect()
}

/// `ragon sync exclude <folder>`: adds the folder to `[sync] exclude` in the user's configuration,
/// keeping the rest of the file as it is. Returns false when it was already there.
pub fn add_exclude(config: &Path, folder: &Path) -> Result<bool, String> {
    let _held = ragon_airgapped::try_hold_user_config(config)?;
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("could not read {}: {err}", config.display())),
    };
    let mut document: toml_edit::DocumentMut = text.parse().map_err(|err| format!("{} is not valid TOML: {err}", config.display()))?;
    let sync = document.entry("sync").or_insert(toml_edit::table());
    let Some(sync) = sync.as_table_mut() else { return Err("`sync` in the configuration is not a table".to_string()) };
    let list = sync.entry("exclude").or_insert(toml_edit::value(toml_edit::Array::new()));
    let Some(list) = list.as_array_mut() else { return Err("`[sync] exclude` is not a list".to_string()) };
    let wanted = folder.to_string_lossy();
    if list.iter().any(|value| value.as_str() == Some(&wanted)) {
        return Ok(false);
    }
    list.push(wanted.as_ref());
    if let Some(parent) = config.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    // Whole or not at all: the running agent reads this file every second.
    let temporary = config.with_file_name(format!(".{}.sync-{}", config.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let written = std::fs::write(&temporary, document.to_string())
        .and_then(|()| match std::fs::metadata(config) {
            Ok(metadata) => std::fs::set_permissions(&temporary, metadata.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&temporary, config));
    if let Err(err) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("could not write {}: {err}", config.display()));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-sync-config-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        resolved(&dir).pop().unwrap()
    }

    #[test]
    fn the_device_file_is_private_and_reads_back() {
        let home = scratch("device");
        assert!(DeviceFile::load(&home).is_none());
        let device = DeviceFile { device: "ab12".to_string(), name: "laptop".to_string(), secret: "s".repeat(64), port: 3101, local: false };
        device.save(&home).unwrap();
        assert_eq!(DeviceFile::load(&home), Some(device));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(device_path(&home)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(sync_dir(&home)).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    /// An absolute path on this platform: `/a/b` on Unix, `C:\a\b` on Windows.
    fn abs(parts: &str) -> PathBuf {
        let mut path = PathBuf::from(if cfg!(windows) { "C:\\" } else { "/" });
        path.extend(parts.split('/').filter(|part| !part.is_empty()));
        path
    }

    /// `path` as a TOML literal string, so Windows backslashes need no escaping.
    fn literal(path: &Path) -> String {
        format!("'{}'", path.display())
    }

    fn text_of(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn settings_are_off_by_default_and_read_from_the_sync_table() {
        assert_eq!(Settings::parse("", None), Settings::default());
        assert_eq!(Settings::parse("[chat]\nx = 1\n", None), Settings::default());
        let home = abs("home/u");
        let (secret, srv) = (abs("home/u/work/secret"), abs("srv/x"));
        let text = format!("[sync]\nexec = true\nexclude = [\"~/work/secret\", {}, \"relative\"]\n", literal(&srv));
        let settings = Settings::parse(&text, Some(&home));
        assert!(settings.exec && !settings.replicate);
        assert_eq!(settings.exclude, [secret.clone(), srv]);
        assert!(settings.excluded(&text_of(&secret.join("app"))));
        assert!(settings.excluded(&text_of(&secret)));
        assert!(!settings.excluded(&text_of(&abs("home/u/work/secretive"))), "a folder, not a prefix of a name");
        assert!(!settings.excluded(&text_of(&abs("home/u/work"))));
    }

    /// #6315: a fleet import holds the settings file's lock until it is done or has put it back.
    #[test]
    fn exclude_waits_for_whoever_holds_the_users_settings() {
        let config = scratch("held").join(".config/dreamference/config.toml");
        let held = ragon_airgapped::hold_user_config(&config).unwrap();
        std::fs::write(&config, "from = \"the import\"\n").unwrap();
        let file = config.clone();
        let writer = std::thread::spawn(move || add_exclude(&file, &abs("w/secret")));
        std::thread::sleep(std::time::Duration::from_millis(500));
        std::fs::write(&config, "from = \"before\"\n").unwrap();
        drop(held);
        assert_eq!(writer.join().unwrap(), Ok(true));
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.starts_with("from = \"before\"\n"), "{text}");
        assert_eq!(Settings::parse(&text, None).exclude, [abs("w/secret")]);
    }

    /// #6843: whoever holds the lock may write back what they read before it.
    #[test]
    fn exclude_writes_nothing_while_the_users_settings_stay_held() {
        let config = scratch("kept-held").join(".config/dreamference/config.toml");
        let held = ragon_airgapped::hold_user_config(&config).unwrap();
        std::fs::write(&config, "from = \"before\"\n").unwrap();
        let told = add_exclude(&config, &abs("w/secret"));
        assert!(told.is_err(), "{told:?}");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "from = \"before\"\n");
        drop(held);
        assert_eq!(add_exclude(&config, &abs("w/secret")), Ok(true));
    }

    /// #6821: a thread records the folder a link leads to, a hand-written entry may name the link.
    #[cfg(unix)]
    #[test]
    fn an_excluded_folder_behind_a_link_is_the_folder_it_leads_to() {
        let dir = scratch("linked");
        std::fs::create_dir_all(dir.join("real/secret")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, "[sync]\nexclude = [\"~/alias/secret\", \"~/alias/gone\"]\n").unwrap();
        let settings = Settings::read(&config, Some(&dir)).unwrap();
        let real = dir.join("real").canonicalize().unwrap();
        assert!(settings.excluded(&text_of(&real.join("secret/app"))));
        assert!(settings.excluded(&text_of(&real.join("gone"))), "a folder that is not there any more");
        assert!(settings.excluded(&text_of(&dir.join("alias/secret"))), "the entry as written");
        assert!(!settings.excluded(&text_of(&real)) && !settings.excluded(&text_of(&real.join("secretive"))));
    }

    /// #6821: Windows calls a canonical path `\\?\C:\x`, and a thread may have recorded either spelling.
    #[test]
    fn a_canonical_windows_folder_counts_in_both_spellings() {
        let of = |real: &str| spellings(PathBuf::from(real)).iter().map(|path| text_of(path)).collect::<Vec<_>>();
        assert_eq!(of(r"\\?\C:\real\secret"), [r"\\?\C:\real\secret", r"C:\real\secret"]);
        assert_eq!(of(r"\\?\UNC\srv\share\x"), [r"\\?\UNC\srv\share\x", r"\\srv\share\x"]);
        let volume = r"\\?\Volume{01501d9e-35a4-7942-99ae-c3151dc137cc}\x";
        assert_eq!(of(volume), [volume], "without its prefix it is a relative path");
        assert_eq!(of("/real/secret"), ["/real/secret"]);
    }

    /// #6821: a junction needs no privilege, unlike a symbolic link.
    #[cfg(windows)]
    #[test]
    fn an_excluded_folder_behind_a_junction_counts_in_both_spellings() {
        let dir = scratch("junction");
        std::fs::create_dir_all(dir.join("real").join("secret")).unwrap();
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(dir.join("alias")).arg(dir.join("real")).status().unwrap();
        assert!(made.success());
        let config = dir.join("config.toml");
        std::fs::write(&config, "[sync]\nexclude = [\"~/alias/secret\", \"~/alias/gone/sub\"]\n").unwrap();
        let settings = Settings::read(&config, Some(&dir)).unwrap();
        for real in [dir.join("real").canonicalize().unwrap(), dir.join("real")] {
            assert!(settings.excluded(&text_of(&real.join("secret").join("app"))), "{real:?}");
            assert!(settings.excluded(&text_of(&real.join("gone").join("sub"))), "{real:?}");
            assert!(!settings.excluded(&text_of(&real)) && !settings.excluded(&text_of(&real.join("secretive"))), "{real:?}");
        }
    }

    #[test]
    fn exclude_adds_a_folder_once_and_keeps_the_rest_of_the_file() {
        let dir = scratch("exclude");
        let config = dir.join("config.toml");
        let folder = abs("w/secret");
        std::fs::write(&config, "# mine\nvllm_host = \"http://n:8000\"\n\n[chat]\nnight_repos = []\n").unwrap();
        assert_eq!(add_exclude(&config, &folder), Ok(true));
        assert_eq!(add_exclude(&config, &folder), Ok(false));
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.starts_with("# mine\nvllm_host = \"http://n:8000\"\n"));
        assert_eq!(Settings::parse(&text, None).exclude, [folder]);
    }

    #[test]
    fn a_device_file_from_before_local_is_a_remote_device() {
        let home = scratch("older");
        std::fs::create_dir_all(sync_dir(&home)).unwrap();
        std::fs::write(device_path(&home), "device = \"ab12\"\nsecret = \"s\"\n").unwrap();
        let device = DeviceFile::load(&home).unwrap();
        assert!(!device.local, "only `ragon sync enable` on the node itself makes the hub loopback");
        assert_eq!(device.port, 3100);
    }

    #[test]
    fn exclude_takes_the_home_folder_and_paths_with_spaces_around() {
        let home = abs("home/u");
        let srv = abs("srv/x");
        let settings = Settings::parse(&format!("[sync]\nexclude = [\"~\", '  {}  ']\n", srv.display()), Some(&home));
        assert_eq!(settings.exclude, [home.clone(), srv.clone()]);
        assert!(settings.excluded(&text_of(&home.join("anything"))));
        assert!(settings.excluded(&text_of(&srv.join("app"))));
    }

    /// #7089: the user configuration may be a link into a dotfiles folder.
    #[cfg(unix)]
    #[test]
    #[ignore = "bug #7089"]
    fn exclude_writes_the_file_a_linked_configuration_leads_to() {
        let dir = scratch("linked-config");
        let (kept, config) = (dir.join("dotfiles/config.toml"), dir.join("config.toml"));
        std::fs::create_dir_all(dir.join("dotfiles")).unwrap();
        std::fs::write(&kept, "# mine\nvllm_host = \"http://n:8000\"\n").unwrap();
        std::os::unix::fs::symlink("dotfiles/config.toml", &config).unwrap();
        assert_eq!(add_exclude(&config, &abs("w/secret")), Ok(true));
        assert_eq!(std::fs::read_link(&config).unwrap(), Path::new("dotfiles/config.toml"), "the link stays");
        let text = std::fs::read_to_string(&kept).unwrap();
        assert!(text.starts_with("# mine\nvllm_host = \"http://n:8000\"\n"), "{text}");
        assert_eq!(Settings::parse(&text, None).exclude, [abs("w/secret")]);
        // A link that leads nowhere is the user's to mend, not a place for a new file.
        std::fs::remove_file(&kept).unwrap();
        assert!(add_exclude(&config, &abs("w/other")).is_err());
        assert!(config.is_symlink() && !kept.exists());
    }

    #[cfg(unix)]
    #[test]
    fn exclude_keeps_the_configuration_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("mode");
        let config = dir.join("config.toml");
        std::fs::write(&config, "vllm_host = \"http://n:8000\"\n").unwrap();
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(add_exclude(&config, Path::new("/w/secret")), Ok(true));
        assert_eq!(std::fs::metadata(&config).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_folder_excluded_in_the_old_home_folder_stays_excluded() {
        let dir = scratch("old-home");
        let (home, old) = (dir.join("profile"), dir.join("shell-home"));
        for (home, text) in [(&home, "[sync]\nexclude = [\"~/new\"]\n"), (&old, "[sync]\nexec = true\nexclude = [\"~/private\"]\n")] {
            std::fs::create_dir_all(home.join(".config/dreamference")).unwrap();
            std::fs::write(home.join(".config/dreamference/config.toml"), text).unwrap();
        }
        let settings = Settings::load_from(&home, Some(&old)).unwrap();
        assert!(settings.excluded(&text_of(&home.join("new"))));
        assert!(settings.excluded(&text_of(&old.join("private"))));
        assert!(!settings.exec, "only what holds back counts there");
        std::fs::write(old.join(".config/dreamference/config.toml"), "[sync\n").unwrap();
        assert!(Settings::load_from(&home, Some(&old)).is_err(), "a typo there is not an empty list");
        let current = Settings::load_from(&home, None).unwrap();
        assert!(current.excluded(&text_of(&home.join("new"))));
        assert!(!current.excluded(&text_of(&old.join("private"))));
    }

    #[test]
    fn a_configuration_that_does_not_read_is_not_the_defaults() {
        let dir = scratch("unreadable");
        let config = dir.join("config.toml");
        assert_eq!(Settings::read(&config, None), Ok(Settings::default()), "no file is the defaults");
        // A typo anywhere in the file must not turn `[sync] exclude` off.
        std::fs::write(&config, "[sync]\nexclude = [\"/w/secret\"]\n\n[chat\n").unwrap();
        assert!(Settings::read(&config, None).is_err());
        // Nor may `ragon sync exclude` write a file it could not read over the user's.
        let bytes = b"[sync]\nexclude = [\"/w/secret\"]\nnote = \"\xff\"\n";
        std::fs::write(&config, bytes).unwrap();
        assert!(Settings::read(&config, None).is_err());
        assert!(add_exclude(&config, Path::new("/w/other")).is_err());
        assert_eq!(std::fs::read(&config).unwrap(), bytes);
    }
}

#[cfg(test)]
mod home_tests {
    use super::*;
    use std::ffi::OsString;

    fn os(text: &str) -> Option<OsString> {
        Some(OsString::from(text))
    }

    #[test]
    fn home_falls_back_to_userprofile() {
        assert_eq!(home_from(None, os("C:\\Users\\a")), Some(PathBuf::from("C:\\Users\\a")));
        assert_eq!(home_from(os(""), os("/u")), Some(PathBuf::from("/u")));
        assert_eq!(home_from(os("/h"), os("/u")), Some(PathBuf::from("/h")));
        assert_eq!(home_from(None, None), None);
        assert_eq!(home_from(os(""), os("")), None);
    }

    #[test]
    fn tilde_forms_expand() {
        let home = Path::new("/home/a");
        assert_eq!(expand_for("~/x", Some(home), false), Some(home.join("x")));
        assert_eq!(expand_for("~/x", Some(home), true), Some(home.join("x")));
        assert_eq!(expand_for("~\\x", Some(home), true), Some(home.join("x")));
        assert_eq!(expand_for("~\\x", Some(home), false), None);
        assert_eq!(expand_for("~", Some(home), true), Some(home.to_path_buf()));
        assert_eq!(expand_for("~/x", None, true), None);
    }

    #[test]
    fn relative_path_names_no_folder() {
        let home = Path::new("/home/a");
        assert_eq!(expand_for("docs/x", Some(home), true), None);
        assert_eq!(expand_for("docs/x", Some(home), false), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_backslash_exclude_parses() {
        let home = Path::new("C:\\Users\\a");
        let settings = Settings::parse("[sync]\nexclude = [\"~\\\\Documents\\\\x\", \"~/y\"]\n", Some(home));
        assert_eq!(settings.exclude.len(), 2);
    }
}
