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
    let (mut keys, roots) = key_sources()?;
    apply_provider_record(&roots, &mut keys)?;
    Ok(keys)
}

pub(crate) type Keys = BTreeMap<String, String>;

pub(crate) fn key_sources() -> io::Result<(Keys, Vec<PathBuf>)> {
    let node = std::env::var_os("RAGON_NODE_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from);
    #[cfg(windows)]
    let node =
        node.or_else(|| std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("Ragon")));
    let home = ragon_airgapped::home_dir();
    let shared = node.as_ref().map(|p| p.join("secrets"));
    let user = home.map(|p| p.join(".config/dreamference/secrets"));
    let legacy = std::env::var_os("RAGON_SEARCH_SECRETS_DIR")
        .map(PathBuf::from)
        .or_else(|| node.map(|p| p.join("search/secrets")));
    let mut keys = BTreeMap::new();
    if let Some(dir) = legacy.filter(|p| Some(p) != shared.as_ref() && Some(p) != user.as_ref()) {
        keys = private_engine_keys(&dir)?;
    }
    Ok((keys, shared.or(user).into_iter().collect()))
}

pub(crate) fn apply_provider_record(roots: &[PathBuf], keys: &mut Keys) -> io::Result<()> {
    for dir in roots {
        if load_provider_record(dir, keys)? {
            break;
        }
    }
    Ok(())
}

const RECORD: &str = "search-test-keys.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderKeys {
    brave: String,
    yep: String,
    #[serde(rename = "google cse")]
    google_key: String,
    #[serde(rename = "google cse cx")]
    google_id: String,
}

/// Open just the named record. The shared store also holds unrelated credentials.
fn load_provider_record(dir: &Path, keys: &mut BTreeMap<String, String>) -> io::Result<bool> {
    let raw = match read_private(&dir.join(RECORD), 16 * 1024) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let invalid = || io::Error::other("Invalid search provider credential record");
    let values: ProviderKeys = serde_json::from_str(&raw).map_err(|_| invalid())?;
    let fields = [
        ("brave", values.brave),
        ("yep", values.yep),
        ("google cse", values.google_key),
        ("google cse cx", values.google_id),
    ];
    if fields
        .iter()
        .any(|(_, v)| v.is_empty() || v.len() > 512 || !v.bytes().all(|b| b.is_ascii_graphic()))
    {
        return Err(invalid());
    }
    keys.extend(fields.map(|(name, value)| (name.to_owned(), value)));
    Ok(true)
}

fn private_engine_keys(dir: &Path) -> io::Result<BTreeMap<String, String>> {
    let mut keys = BTreeMap::new();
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
        keys.insert(name, read_private(&e.path(), 4096)?);
    }
    Ok(keys)
}

fn read_private(path: &Path, limit: u64) -> io::Result<String> {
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
    f.take(limit + 1).read_to_string(&mut raw)?;
    if raw.len() as u64 > limit {
        return Err(io::Error::other("Credential too large"));
    }
    Ok(raw.trim().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn only_the_named_record_is_read_and_errors_never_expose_its_contents() {
        let dir = tempdir().unwrap();
        let mut keys = BTreeMap::from([("another engine".into(), "fixture".into())]);
        fs::write(dir.path().join("unrelated"), [0xff]).unwrap();
        assert!(!load_provider_record(dir.path(), &mut keys).unwrap());
        let path = dir.path().join(RECORD);
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).unwrap();
        file.write_all(br#"{"brave":"b","yep":"y","google cse":"g","google cse cx":"cx"}"#)
            .unwrap();
        drop(file);
        assert!(load_provider_record(dir.path(), &mut keys).unwrap());
        assert_eq!(keys.len(), 5);
        assert_eq!(keys["google cse cx"], "cx");
        let before = keys.clone();
        fs::write(&path, br#"{"brave":"fixture-to-redact"}"#).unwrap();
        let err = load_provider_record(dir.path(), &mut keys).unwrap_err();
        assert_eq!(err.to_string(), "Invalid search provider credential record");
        assert_eq!(keys, before);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(
                load_provider_record(dir.path(), &mut keys)
                    .unwrap_err()
                    .to_string(),
                "Credential file must be private"
            );
        }
    }
}
