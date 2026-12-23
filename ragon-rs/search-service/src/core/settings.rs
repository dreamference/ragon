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
    // A folder (or a link) is refused by name before it is opened: Windows will not open a
    // directory for reading and would report "Access is denied" instead.
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::other("Invalid credential file"));
    }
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

    fn private_file(path: &Path, content: &[u8]) {
        fs::write(path, content).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }

    const GOOD: &str = r#"{"brave":"b","yep":"y","google cse":"g","google cse cx":"cx"}"#;

    #[test]
    fn the_settings_default_to_everything_on_with_a_thirty_second_cache() {
        let config: Config = toml::from_str("").unwrap();
        assert!(config.sidecars.search.is_none());
        let s = Settings::default();
        assert!(
            s.general
                && s.verticals
                && s.enabled_engines.is_none()
                && s.disabled_engines.is_empty()
        );
        assert_eq!(s.cache_seconds, 30);
    }

    #[test]
    fn a_partial_search_table_keeps_the_defaults_for_the_rest_and_ignores_other_sidecars() {
        let config: Config = toml::from_str(
            "[sidecars.other]\nx = 1\n[sidecars.search]\nverticals = false\ndisabled_engines = [\"a\", \"b\"]\n",
        )
        .unwrap();
        let s = config.sidecars.search.unwrap();
        assert!(s.general && !s.verticals);
        assert_eq!(
            (s.cache_seconds, s.disabled_engines.as_slice()),
            (30, &["a".to_string(), "b".to_string()][..])
        );
        assert!(toml::from_str::<Config>("[sidecars.search]\ncache_seconds = \"x\"").is_err());
    }

    #[test]
    fn a_credential_record_needs_all_four_printable_bounded_fields_and_no_others() {
        let dir = tempdir().unwrap();
        let try_record = |text: &str| {
            private_file(&dir.path().join(RECORD), text.as_bytes());
            let mut keys = Keys::new();
            let result = load_provider_record(dir.path(), &mut keys);
            (result.map_err(|e| e.to_string()), keys)
        };
        assert_eq!(try_record(GOOD).0.unwrap(), true);
        let invalid = "Invalid search provider credential record";
        for bad in [
            r#"{"brave":"b","yep":"y","google cse":"g"}"#.to_string(),
            r#"{"brave":"b","yep":"y","google cse":"g","google cse cx":"cx","extra":"e"}"#
                .to_string(),
            r#"{"brave":"","yep":"y","google cse":"g","google cse cx":"cx"}"#.to_string(),
            r#"{"brave":"a b","yep":"y","google cse":"g","google cse cx":"cx"}"#.to_string(),
            r#"{"brave":"b\n","yep":"y","google cse":"g","google cse cx":"cx"}"#.to_string(),
            r#"{"brave":"b\u00e9","yep":"y","google cse":"g","google cse cx":"cx"}"#.to_string(),
            format!(
                r#"{{"brave":"{}","yep":"y","google cse":"g","google cse cx":"cx"}}"#,
                "k".repeat(513)
            ),
            r#"{"brave":1,"yep":"y","google cse":"g","google cse cx":"cx"}"#.to_string(),
            "not json".to_string(),
        ] {
            let (result, keys) = try_record(&bad);
            assert_eq!(result.unwrap_err(), invalid, "{bad}");
            assert!(keys.is_empty(), "nothing is loaded from a rejected record");
        }
        let at_limit = format!(
            r#"{{"brave":"{}","yep":"y","google cse":"g","google cse cx":"cx"}}"#,
            "k".repeat(512)
        );
        assert_eq!(try_record(&at_limit).0.unwrap(), true);
    }

    #[test]
    fn the_first_root_holding_the_record_wins_and_later_roots_are_not_read() {
        let (empty, first, second) = (tempdir().unwrap(), tempdir().unwrap(), tempdir().unwrap());
        private_file(&first.path().join(RECORD), GOOD.as_bytes());
        private_file(&second.path().join(RECORD), b"broken");
        let roots = [
            empty.path().into(),
            first.path().into(),
            second.path().into(),
        ];
        let mut keys = Keys::from([
            ("brave".into(), "old".into()),
            ("other".into(), "kept".into()),
        ]);
        apply_provider_record(&roots, &mut keys).unwrap();
        assert_eq!(
            (keys["brave"].as_str(), keys["other"].as_str(), keys.len()),
            ("b", "kept", 5)
        );
        let mut keys = Keys::new();
        let reversed = [second.path().into(), first.path().into()];
        assert!(
            apply_provider_record(&reversed, &mut keys).is_err(),
            "a broken record stops the load"
        );
        assert!(keys.is_empty());
        apply_provider_record(&[], &mut keys).unwrap();
    }

    #[test]
    fn the_legacy_key_folder_reads_private_files_by_name_trimmed_and_skips_dot_files() {
        let dir = tempdir().unwrap();
        private_file(&dir.path().join("brave"), b"  secret-1 \n");
        private_file(&dir.path().join("google cse cx"), b"cx");
        private_file(&dir.path().join(".hidden"), b"x");
        let keys = private_engine_keys(dir.path()).unwrap();
        assert_eq!(
            keys,
            Keys::from([
                ("brave".into(), "secret-1".into()),
                ("google cse cx".into(), "cx".into())
            ])
        );
        assert!(
            private_engine_keys(&dir.path().join("missing"))
                .unwrap()
                .is_empty(),
            "no folder, no keys"
        );
    }

    #[test]
    fn the_legacy_key_folder_refuses_odd_names_too_many_files_and_unreadable_entries() {
        let odd = tempdir().unwrap();
        private_file(&odd.path().join("a/b".replace('/', "_")), b"x");
        private_file(&odd.path().join("name$"), b"x");
        assert_eq!(
            private_engine_keys(odd.path()).unwrap_err().to_string(),
            "Invalid credential inventory"
        );
        let long = tempdir().unwrap();
        private_file(&long.path().join("n".repeat(65)), b"x");
        assert_eq!(
            private_engine_keys(long.path()).unwrap_err().to_string(),
            "Invalid credential inventory"
        );
        let many = tempdir().unwrap();
        for i in 0..129 {
            private_file(&many.path().join(format!("k{i}")), b"x");
        }
        assert_eq!(
            private_engine_keys(many.path()).unwrap_err().to_string(),
            "Invalid credential inventory"
        );
        let nested = tempdir().unwrap();
        fs::create_dir(nested.path().join("sub")).unwrap();
        assert_eq!(
            private_engine_keys(nested.path()).unwrap_err().to_string(),
            "Invalid credential file"
        );
    }

    #[test]
    fn a_credential_file_is_cut_at_its_limit_and_trimmed() {
        let dir = tempdir().unwrap();
        let f = dir.path().join("f");
        private_file(&f, &[b'a'; 10]);
        assert_eq!(read_private(&f, 10).unwrap().len(), 10);
        assert_eq!(
            read_private(&f, 9).unwrap_err().to_string(),
            "Credential too large"
        );
        private_file(&f, b"\n\n");
        assert_eq!(read_private(&f, 10).unwrap(), "");
        private_file(&f, &[0xff, 0xfe]);
        assert!(read_private(&f, 10).is_err(), "not UTF-8");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_or_group_readable_credential_is_refused() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempdir().unwrap();
        let real = dir.path().join("real");
        private_file(&real, b"x");
        symlink(&real, dir.path().join("link")).unwrap();
        assert!(read_private(&dir.path().join("link"), 10).is_err());
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(
            read_private(&real, 10).unwrap_err().to_string(),
            "Credential file must be private"
        );
        fs::set_permissions(&real, fs::Permissions::from_mode(0o604)).unwrap();
        assert!(read_private(&real, 10).is_err(), "world-readable");
        assert!(
            read_private(dir.path(), 10).is_err(),
            "a directory is not a credential"
        );
    }
}
