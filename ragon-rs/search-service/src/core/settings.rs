use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    sidecars: Sidecars,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Sidecars {
    search: Option<Settings>,
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub general: bool,
    pub verticals: bool,
    pub cache_seconds: u64,
    pub enabled_engines: Option<Vec<String>>,
    pub disabled_engines: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            general: true,
            verticals: true,
            cache_seconds: 30,
            enabled_engines: None,
            disabled_engines: vec![],
        }
    }
}

impl Settings {
    pub fn read() -> Result<Self, &'static str> {
        let cwd = std::env::current_dir().map_err(|_| "Cannot read configuration directory")?;
        for path in ragon_airgapped::config_files(&cwd) {
            match fs::read_to_string(path) {
                Ok(raw) => {
                    let config = toml::from_str::<Config>(raw.trim_start_matches('\u{feff}'))
                        .map_err(|_| "Invalid search configuration")?;
                    if let Some(settings) = config.sidecars.search {
                        return Ok(settings);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(_) => return Err("Cannot read search configuration"),
            }
        }
        Ok(Self::default())
    }
}

/// Matches the other node sidecars: per-account, private secret files, never
/// TOML (which the Admin page can display), command-line arguments or logs.
pub fn keys() -> io::Result<BTreeMap<String, String>> {
    let dir = std::env::var_os("RAGON_SEARCH_SECRETS_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("RAGON_NODE_DIR")
                .map(|p| PathBuf::from(p).join("search").join("secrets"))
        });
    let mut keys = BTreeMap::new();
    let Some(dir) = dir else { return Ok(keys) };
    let items = match fs::read_dir(dir) {
        Ok(items) => items,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(keys),
        Err(e) => return Err(e),
    };
    for entry in items {
        let e = entry?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| io::Error::other("Invalid credential name"))?;
        if name.starts_with('.') {
            continue;
        }
        if keys.len() >= 128
            || name.len() > 64
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b' '))
        {
            return Err(io::Error::other("Invalid credential inventory"));
        }
        keys.insert(name, read_private(&e.path())?);
    }
    Ok(keys)
}

fn read_private(path: &Path) -> io::Result<String> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let f = options.open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err(io::Error::other("Invalid credential file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other("Credential file must be private"));
        }
    }
    let mut raw = String::new();
    f.take(4097).read_to_string(&mut raw)?;
    if raw.len() > 4096 {
        return Err(io::Error::other("Credential too large"));
    }
    Ok(raw.trim().into())
}
