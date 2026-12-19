//! The loader of `~/.config/dreamference/web-public.toml` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md
//! §8, PW-56): the numbers of the abuse limits, the session lifetimes, the sign-in floor and the
//! log's retention, set by an admin and read by the node.
//!
//! Fail closed, everywhere:
//! - no file, or `enabled = false` (the default): [`Loaded::Disabled`], and `ragon web` behaves as
//!   it did before this file existed;
//! - a file that cannot be read, is not a regular file (a symlink is refused: a link could point
//!   into a checkout the agent writes), is writable by group or others, is over 64 KiB, does not
//!   parse, names an unknown key, or holds a number a `validated()` refuses, is an error, and the
//!   caller must not open the public listener (it must not fall back to the defaults: a typo in
//!   a limit would then silently loosen it);
//! - a number can only make a limit stricter than the ceilings of `public_limits`, `public_session`
//!   and `public_signin`; those refuse zero and the out-of-range.

use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;

use crate::public::PublicConfig;
use crate::public_limits;
use crate::public_session;
use crate::public_signin;

/// The file's name under `~/.config/dreamference/`.
pub const FILE_NAME: &str = "web-public.toml";
/// The default loopback port the route's tunnel is pointed at (PW-8).
pub const DEFAULT_PORT: u16 = 18_443;
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Log retention default (PW-47).
pub const DEFAULT_RETENTION_DAYS: u32 = 30;
/// One log file is closed and a new one started at this size.
pub const DEFAULT_LOG_FILE_BYTES: u64 = 10 << 20;

/// `[log]`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogSettings {
    pub retention_days: u32,
    pub max_file_bytes: u64,
}

impl Default for LogSettings {
    fn default() -> Self {
        LogSettings { retention_days: DEFAULT_RETENTION_DAYS, max_file_bytes: DEFAULT_LOG_FILE_BYTES }
    }
}

impl LogSettings {
    pub fn validated(self) -> Result<LogSettings, String> {
        if self.retention_days == 0 || self.retention_days > 365 {
            return Err("log.retention_days must be between 1 and 365".into());
        }
        if self.max_file_bytes < 64 * 1024 || self.max_file_bytes > (1 << 30) {
            return Err("log.max_file_bytes must be between 65536 and 1073741824".into());
        }
        Ok(self)
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    enabled: bool,
    name: Option<String>,
    port: u16,
    hsts: bool,
    limits: public_limits::Config,
    sessions: public_session::Config,
    signin: public_signin::Config,
    log: LogSettings,
}

impl Default for File {
    fn default() -> Self {
        File {
            enabled: false,
            name: None,
            port: DEFAULT_PORT,
            hsts: true,
            limits: public_limits::Config::default(),
            sessions: public_session::Config::default(),
            signin: public_signin::Config::default(),
            log: LogSettings::default(),
        }
    }
}

/// An enabled configuration, every part validated.
#[derive(Clone, Debug)]
pub struct Settings {
    pub public: PublicConfig,
    /// The loopback port the listener binds (never another address: PW-9).
    pub port: u16,
    pub limits: public_limits::Config,
    pub sessions: public_session::Config,
    pub signin: public_signin::Config,
    pub log: LogSettings,
}

#[derive(Clone, Debug)]
pub enum Loaded {
    /// No file, or `enabled = false`.
    Disabled,
    Enabled(Box<Settings>),
}

/// `~/.config/dreamference/web-public.toml` for the node's home.
pub fn path_for(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join(FILE_NAME)
}

/// Parses the text of the file. No file access: the checks of the file itself are in [`load`].
pub fn parse(text: &str) -> Result<Loaded, String> {
    let file: File = toml::from_str(text).map_err(|e| format!("{FILE_NAME}: {}", e.message()))?;
    if !file.enabled {
        return Ok(Loaded::Disabled);
    }
    let name = file.name.as_deref().ok_or_else(|| format!("{FILE_NAME}: enabled needs a name"))?;
    let public = PublicConfig::new(name, file.hsts).ok_or_else(|| format!("{FILE_NAME}: name is not a valid host name"))?;
    if file.port < 1024 {
        return Err(format!("{FILE_NAME}: port must be 1024 or above"));
    }
    Ok(Loaded::Enabled(Box::new(Settings {
        public,
        port: file.port,
        limits: file.limits.validated().map_err(|e| format!("{FILE_NAME}: limits: {e}"))?,
        sessions: file.sessions.validated().map_err(|e| format!("{FILE_NAME}: sessions: {e}"))?,
        signin: file.signin.validated().map_err(|e| format!("{FILE_NAME}: signin: {e}"))?,
        log: file.log.validated().map_err(|e| format!("{FILE_NAME}: {e}"))?,
    })))
}

/// Reads and parses the file at `path`. A missing file is `Disabled`; anything else wrong is an
/// error (see the module's header).
pub fn load(path: &Path) -> Result<Loaded, String> {
    // One no-follow open of the file itself; every check below is on that open handle and the read
    // is bounded, so a link swapped in after a name check is never followed (read_input refuses it).
    let (bytes, meta) = match crate::public_cert::read_input(path, false, MAX_FILE_BYTES) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Loaded::Disabled),
        Err(e) => return Err(format!("{FILE_NAME}: {e}")),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o022 != 0 {
            return Err(format!("{FILE_NAME}: writable by group or others"));
        }
    }
    #[cfg(not(unix))]
    let _ = meta;
    let text = String::from_utf8(bytes).map_err(|_| format!("{FILE_NAME}: not UTF-8"))?;
    parse(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled(text: &str) -> Settings {
        match parse(text).expect("parses") {
            Loaded::Enabled(s) => *s,
            Loaded::Disabled => panic!("disabled"),
        }
    }

    #[test]
    fn an_empty_file_or_enabled_false_is_disabled() {
        assert!(matches!(parse("").unwrap(), Loaded::Disabled));
        assert!(matches!(parse("enabled = false\nname = \"a.example\"").unwrap(), Loaded::Disabled));
    }

    #[test]
    fn the_defaults_are_the_table_of_the_spec() {
        let s = enabled("enabled = true\nname = \"Me.Example.org\"");
        assert_eq!(s.public.name(), "me.example.org");
        assert_eq!(s.port, DEFAULT_PORT);
        assert_eq!(s.limits, public_limits::Config::default());
        assert_eq!(s.sessions, public_session::Config::default());
        assert_eq!(s.signin.floor_ms, 500);
        assert_eq!(s.log, LogSettings::default());
    }

    #[test]
    fn numbers_are_read_and_a_partial_table_keeps_the_rest() {
        let s = enabled(
            "enabled = true\nname = \"a.example\"\nport = 20000\n[limits]\naddr_failures = 40\n[sessions]\nidle_secs = 3600\n[signin]\nfloor_ms = 700\nmin_password_chars = 16\n[log]\nretention_days = 7\n",
        );
        assert_eq!(s.port, 20000);
        assert_eq!(s.limits.addr_failures, 40);
        assert_eq!(s.limits.account_failures, 10);
        assert_eq!(s.sessions.idle_secs, 3600);
        assert_eq!(s.signin.floor_ms, 700);
        assert_eq!(s.signin.min_password_chars, 16);
        assert_eq!(s.log.retention_days, 7);
    }

    #[test]
    fn a_bad_file_is_an_error_never_the_defaults() {
        let base = "enabled = true\nname = \"a.example\"\n";
        for extra in [
            "typo_key = 1\n",
            "[limits]\naccount_failures = 0\n",
            "[limits]\nunknown = 3\n",
            "[limits]\nwindow_secs = \"900\"\n",
            "[limits]\nwindow_secs = -1\n",
            "[limits]\naccount_failures = 50\n",
            "[sessions]\nidle_secs = 0\n",
            "[sessions]\nidle_secs = 99999999\nabsolute_secs = 100\n",
            "[signin]\nmin_password_chars = 4\n",
            "[signin]\nfloor_ms = 0\n",
            "[log]\nretention_days = 0\n",
            "[log]\nmax_file_bytes = 10\n",
            "port = 80\n",
            "port = 70000\n",
            "enabled = \"yes\"\n",
        ] {
            assert!(parse(&format!("{base}{extra}")).is_err(), "accepted: {extra}");
        }
    }

    #[test]
    fn enabled_needs_a_valid_name() {
        assert!(parse("enabled = true").is_err());
        assert!(parse("enabled = true\nname = \"10.0.0.1\"").is_err());
        assert!(parse("enabled = true\nname = \"a b.example\"").is_err());
        assert!(parse("enabled = true\nname = \"\"").is_err());
    }

    #[test]
    fn the_file_checks_refuse_a_link_a_loose_mode_and_a_big_file() {
        let dir = std::env::temp_dir().join(format!("ragon-public-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        assert!(matches!(load(&path).unwrap(), Loaded::Disabled), "missing is disabled");
        std::fs::write(&path, "enabled = true\nname = \"a.example\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(matches!(load(&path).unwrap(), Loaded::Enabled(_)));
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert!(load(&path).unwrap_err().contains("writable"));
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let link = dir.join("link.toml");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(load(&link).is_err(), "a link is refused, never followed");
            // A link where the file was is refused too (the open itself does not follow).
            std::fs::remove_file(&path).unwrap();
            std::fs::write(dir.join("other.toml"), "enabled = true\nname = \"b.example\"\n").unwrap();
            std::os::unix::fs::symlink(dir.join("other.toml"), &path).unwrap();
            assert!(load(&path).is_err(), "a swapped-in link is not read");
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, "enabled = true\nname = \"a.example\"\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        std::fs::write(&path, "#".repeat(70_000)).unwrap();
        assert!(load(&path).is_err());
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert!(load(&path).is_err(), "not text");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
