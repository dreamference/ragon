//! The configuration: the environment the Linux service reads, plus the native layout. The
//! sidecar's home holds `secret` and the store: under `data/` on Linux
//! (`~/.config/dreamference/image-search/data/images`), directly in `home` on Windows
//! (`ProgramData\Ragon\image-search\images`, interface I2 and I3's `node_sidecars`), which the
//! supervisor passes as `--home {data_dir}`. SearXNG is the node's search service on loopback (its
//! port in the supervisor's `sidecars-state.json` when moved in `sidecars.json`, else 8888),
//! and the SigLIP model is in the node's model store (`<RAGON_NODE_DIR>/models`, Q33).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::SERVICE_PORT;

pub const SEARXNG_URL_ENV: &str = "RAGON_SEARXNG_URL";
pub const SIGLIP_URL_ENV: &str = "RAGON_SIGLIP_URL";
pub const SIGLIP_MODEL_DIR_ENV: &str = "RAGON_SIGLIP_MODEL_DIR";
pub const VISION_URL_ENV: &str = "RAGON_VISION_URL";
pub const VISION_MODEL_ENV: &str = "RAGON_VISION_MODEL";
pub const DATA_DIR_ENV: &str = "RAGON_DATA_DIR";
pub const HOME_ENV: &str = "RAGON_IMAGE_HOME";
pub const NODE_DIR_ENV: &str = "RAGON_NODE_DIR";
pub const SECRET_ENV: &str = "RAGON_IMAGE_SECRET";
pub const SECRET_FILE_ENV: &str = "RAGON_IMAGE_SECRET_FILE";
pub const PORT_ENV: &str = "RAGON_IMAGE_PORT";
pub const DEFAULT_SEARXNG_URL: &str = "http://127.0.0.1:8888";
/// The variable that names the supervisor's state folder (its `sidecar::STATE_DIR_VAR`).
pub const STATE_DIR_ENV: &str = "RAGON_NODE_STATE_DIR";
/// The supervisor's sidecar state file, in its state folder (interface I2).
pub const STATE_FILE: &str = "sidecars-state.json";
/// The model's folder name in the node's model store.
pub const SIGLIP_MODEL_NAME: &str = "siglip-base-patch16-224";

#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub port: u16,
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub searxng_url: String,
    pub siglip_url: String,
    pub siglip_model_dir: Option<PathBuf>,
    pub vision_url: String,
    pub vision_model: String,
    pub engine_status_file: Option<PathBuf>,
    pub secret: String,
}

/// `Debug` shows every setting but the shared secret, so a logged or asserted `Config` never leaks it.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("port", &self.port)
            .field("home", &self.home)
            .field("data_dir", &self.data_dir)
            .field("searxng_url", &self.searxng_url)
            .field("siglip_url", &self.siglip_url)
            .field("siglip_model_dir", &self.siglip_model_dir)
            .field("vision_url", &self.vision_url)
            .field("vision_model", &self.vision_model)
            .field("engine_status_file", &self.engine_status_file)
            .field("secret", &"<redacted>")
            .finish()
    }
}

pub(crate) fn non_empty(env: &BTreeMap<String, String>, key: &str) -> Option<String> {
    env.get(key).filter(|v| !v.is_empty()).cloned()
}

/// The node's data root (`ProgramData\Ragon` on Windows) when known.
pub fn node_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(dir) = non_empty(env, NODE_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    if cfg!(windows) {
        let pd = non_empty(env, "ProgramData").or_else(|| non_empty(env, "PROGRAMDATA")).unwrap_or_else(|| r"C:\ProgramData".into());
        return Some(PathBuf::from(pd).join("Ragon"));
    }
    None
}

/// Use the named supervisor state folder, or the legacy default if no other service has state.
pub fn state_dir(env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(dir) = non_empty(env, STATE_DIR_ENV) {
        return Some(PathBuf::from(dir));
    }
    let root = node_dir(env)?;
    let legacy = root.join("node");
    for entry in std::fs::read_dir(root).ok()? {
        let path = entry.ok()?.path();
        if path != legacy && path.is_dir() && path.join(STATE_FILE).try_exists().ok()? {
            return None;
        }
    }
    Some(legacy)
}

/// The sidecar's home: `RAGON_IMAGE_HOME`, else ProgramData on Windows, else the Linux sidecar's folder.
pub fn home_dir(env: &BTreeMap<String, String>) -> PathBuf {
    if let Some(home) = non_empty(env, HOME_ENV) {
        return PathBuf::from(home);
    }
    if let Some(node) = node_dir(env) {
        node.join("image-search")
    } else {
        let home = non_empty(env, "HOME").unwrap_or_else(|| ".".into());
        PathBuf::from(home).join(".config").join("dreamference").join("image-search")
    }
}

/// Where the store (`images/` and `db.sqlite`) lives inside `home` when `RAGON_DATA_DIR` is not
/// set: `home` itself on Windows (`ProgramData\Ragon\image-search\images`, what `ragon web`'s
/// `node_sidecars` serves), `home/data` elsewhere (`~/.config/dreamference/image-search/data/images`).
pub fn default_data_dir(home: &Path, windows: bool) -> PathBuf {
    if windows { home.to_path_buf() } else { home.join("data") }
}

/// Sidecar `id`'s HTTP port from `<state_dir>/sidecars-state.json` (I2), so a port moved in
/// `sidecars.json` (Q83) is followed automatically.
pub fn sidecar_http_port(state_dir: &Path, id: &str) -> Option<u16> {
    sidecar_port(state_dir, id, false)
}

/// A supervised caller must wait for the health check. The separate `running` flag only
/// means a process exists, including while its listener is still starting.
pub(crate) fn sidecar_port(state_dir: &Path, id: &str, require_healthy: bool) -> Option<u16> {
    let text = std::fs::read_to_string(state_dir.join(STATE_FILE)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let items = value.as_array().or_else(|| value.get("sidecars").and_then(Value::as_array))?;
    let item = items.iter().find(|item| item.get("id").and_then(Value::as_str) == Some(id))?;
    if require_healthy && item["state"] != "running" {
        return None;
    }
    let port = item.pointer("/ports/http").and_then(Value::as_u64).or_else(|| item.get("port").and_then(Value::as_u64))?;
    u16::try_from(port).ok().filter(|p| *p != 0)
}

/// A new secret: 32 random bytes as hex.
fn new_secret() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("no randomness for the secret: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Writes a new file only its owner can read: created with mode 0600 (no window in which the
/// default umask lets others read the secret), and never through a leftover link.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(text.as_bytes())
}

/// The shared secret in `home/secret`, written once (whole, then linked into place, so two first
/// starts agree) when none exists. The MCP tool reads the same file.
pub fn stored_secret(home: &Path) -> Result<String, String> {
    let path = home.join("secret");
    let mut blank = false;
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if !existing.trim().is_empty() {
            return Ok(existing.trim().to_string());
        }
        blank = true;
    }
    std::fs::create_dir_all(home).map_err(|e| format!("cannot create {}: {e}", home.display()))?;
    let temporary = home.join(format!("secret.{}.tmp", std::process::id()));
    write_private(&temporary, &new_secret()?).map_err(|e| format!("cannot write the secret: {e}"))?;
    // A link cannot replace a file, so an empty one (a crash between create and write) is
    // replaced by renaming; otherwise the empty value would be read back as the secret.
    let linked = if blank { std::fs::rename(&temporary, &path) } else { std::fs::hard_link(&temporary, &path) };
    let _ = std::fs::remove_file(&temporary);
    if let Err(e) = linked {
        if !path.exists() {
            return Err(format!("cannot store the secret: {e}"));
        }
    }
    std::fs::read_to_string(&path).map(|s| s.trim().to_string()).map_err(|e| format!("cannot read the secret: {e}"))
}

impl Config {
    /// The configuration from an environment, an optional `--port` and an optional `--home`.
    pub fn from_env(env: &BTreeMap<String, String>, port: Option<u16>, home: Option<PathBuf>) -> Result<Config, String> {
        let port = match (port, non_empty(env, PORT_ENV)) {
            (Some(p), _) => p,
            (None, Some(v)) => v.parse().map_err(|_| format!("{PORT_ENV}={v} is not a port"))?,
            (None, None) => SERVICE_PORT,
        };
        let home = home.unwrap_or_else(|| home_dir(env));
        let secret = match (non_empty(env, SECRET_ENV), non_empty(env, SECRET_FILE_ENV)) {
            (Some(s), _) => s,
            (None, Some(file)) => std::fs::read_to_string(&file)
                .map(|s| s.trim().to_string())
                .map_err(|e| format!("cannot read the secret file {file}: {e}"))?,
            (None, None) => stored_secret(&home)?,
        };
        let node = node_dir(env);
        let siglip_model_dir = non_empty(env, SIGLIP_MODEL_DIR_ENV)
            .map(PathBuf::from)
            .or_else(|| node.as_ref().map(|n| n.join("models").join(SIGLIP_MODEL_NAME)));
        let searxng_url = non_empty(env, SEARXNG_URL_ENV)
            .or_else(|| state_dir(env).and_then(|state| sidecar_http_port(&state, "search")).map(|p| format!("http://127.0.0.1:{p}")))
            .unwrap_or_else(|| DEFAULT_SEARXNG_URL.into());
        Ok(Config {
            port,
            data_dir: non_empty(env, DATA_DIR_ENV).map(PathBuf::from).unwrap_or_else(|| default_data_dir(&home, cfg!(windows))),
            home,
            searxng_url,
            siglip_url: non_empty(env, SIGLIP_URL_ENV).unwrap_or_default(),
            siglip_model_dir,
            vision_url: non_empty(env, VISION_URL_ENV).unwrap_or_default(),
            vision_model: non_empty(env, VISION_MODEL_ENV).unwrap_or_default(),
            engine_status_file: non_empty(env, "RAGON_ENGINE_STATUS_FILE").map(PathBuf::from),
            secret,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn the_defaults_are_the_native_node_s_and_a_secret_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("image-search");
        let c = Config::from_env(&env(&[]), None, Some(home.clone())).unwrap();
        assert_eq!((c.port, c.searxng_url.as_str()), (8768, "http://127.0.0.1:8888"));
        assert_eq!(c.data_dir, default_data_dir(&home, cfg!(windows)));
        assert_eq!(default_data_dir(Path::new("/h"), true), PathBuf::from("/h"));
        assert_eq!(default_data_dir(Path::new("/h"), false), PathBuf::from("/h/data"));
        assert_eq!(c.secret.len(), 64);
        let again = Config::from_env(&env(&[]), None, Some(home.clone())).unwrap();
        assert_eq!(again.secret, c.secret);
        assert_eq!(std::fs::read_to_string(home.join("secret")).unwrap(), c.secret);
        if !cfg!(windows) {
            assert_eq!(c.siglip_model_dir, None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_stored_secret_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("image-search");
        stored_secret(&home).unwrap();
        let mode = std::fs::metadata(home.join("secret")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn debug_output_does_not_carry_the_secret() {
        let dir = tempfile::tempdir().unwrap();
        let c = Config::from_env(&env(&[]), None, Some(dir.path().join("image-search"))).unwrap();
        let shown = format!("{c:?}");
        assert!(!shown.contains(&c.secret));
        assert!(shown.contains("<redacted>"));
    }

    #[test]
    fn the_platform_home() {
        let e = env(&[("HOME", "/h"), ("ProgramData", r"D:\PD")]);
        if cfg!(windows) {
            assert_eq!(home_dir(&e), PathBuf::from(r"D:\PD\Ragon\image-search"));
        } else {
            assert_eq!(home_dir(&e), PathBuf::from("/h/.config/dreamference/image-search"));
        }
        assert_eq!(home_dir(&env(&[(HOME_ENV, "/x")])), PathBuf::from("/x"));
    }

    #[test]
    fn the_environment_flags_and_state_file_override() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("s");
        std::fs::write(&secret, "s3\n").unwrap();
        let node = dir.path().join("node-root");
        let state = node.join("node");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join(STATE_FILE),
            r#"[{"id":"search","port":18888,"ports":{"http":18889}},{"id":"image-search","port":18768}]"#,
        )
        .unwrap();
        assert_eq!(sidecar_http_port(&state, "search"), Some(18889));
        assert_eq!(sidecar_http_port(&state, "image-search"), Some(18768));
        let e = env(&[
            (PORT_ENV, "9000"),
            (SECRET_FILE_ENV, secret.to_str().unwrap()),
            (DATA_DIR_ENV, "/d"),
            (SIGLIP_URL_ENV, "http://e"),
            (NODE_DIR_ENV, node.to_str().unwrap()),
        ]);
        let c = Config::from_env(&e, None, Some(dir.path().into())).unwrap();
        assert_eq!((c.port, c.secret.as_str(), c.data_dir.to_str(), c.siglip_url.as_str()), (9000, "s3", Some("/d"), "http://e"));
        assert_eq!(c.searxng_url, "http://127.0.0.1:18889");
        assert_eq!(c.siglip_model_dir, Some(node.join("models").join(SIGLIP_MODEL_NAME)));
        assert_eq!(Config::from_env(&e, Some(1234), Some(dir.path().into())).unwrap().port, 1234);
        assert!(Config::from_env(&env(&[(PORT_ENV, "x")]), None, Some(dir.path().into())).is_err());
        let both = env(&[(SECRET_ENV, "a"), (SECRET_FILE_ENV, "/none")]);
        assert_eq!(Config::from_env(&both, None, Some(dir.path().into())).unwrap().secret, "a");
    }

    /// Tracker #2182: two services keep their folders in one; the search is that of the service
    /// that started this, whatever its state folder is called.
    #[test]
    fn the_search_is_found_in_the_state_folder_that_the_supervisor_names() {
        let dir = tempfile::tempdir().unwrap();
        for (service, port) in [("node", 18001), ("two", 18002)] {
            std::fs::create_dir(dir.path().join(service)).unwrap();
            let card = format!(r#"[{{"id":"search","state":"running","port":{port}}}]"#);
            std::fs::write(dir.path().join(service).join("sidecars-state.json"), card).unwrap();
        }
        let url = |state: Option<&Path>| {
            let mut e = env(&[(SECRET_ENV, "s"), (NODE_DIR_ENV, dir.path().to_str().unwrap())]);
            e.extend(state.map(|state| ("RAGON_NODE_STATE_DIR".to_string(), state.to_str().unwrap().to_string())));
            Config::from_env(&e, None, Some(dir.path().into())).unwrap().searxng_url
        };
        assert_eq!(url(Some(&dir.path().join("two"))), "http://127.0.0.1:18002");
        assert_eq!(url(Some(&dir.path().join("node"))), "http://127.0.0.1:18001");
        assert_eq!(url(Some(Path::new(""))), "http://127.0.0.1:8888");
        std::fs::remove_dir_all(dir.path().join("two")).unwrap();
        assert_eq!(url(None), "http://127.0.0.1:18001", "legacy single-service fallback");
    }

    #[test]
    fn unnamed_image_search_does_not_take_a_port_from_either_of_two_services() {
        let dir = tempfile::tempdir().unwrap();
        for (service, port) in [("node", 18001), ("two", 18002)] {
            let state = dir.path().join(service);
            std::fs::create_dir(&state).unwrap();
            let card = format!(r#"[{{"id":"search","state":"running","port":{port}}}]"#);
            std::fs::write(state.join(STATE_FILE), card).unwrap();
        }

        let e = env(&[(SECRET_ENV, "s"), (NODE_DIR_ENV, dir.path().to_str().unwrap())]);
        let config = Config::from_env(&e, None, Some(dir.path().into())).unwrap();
        assert_eq!(config.searxng_url, "http://127.0.0.1:8888");
    }

    #[test]
    #[ignore = "bug #4446"]
    fn unnamed_image_search_does_not_take_a_port_from_either_of_two_services() {
        let dir = tempfile::tempdir().unwrap();
        for (service, port) in [("node", 18001), ("two", 18002)] {
            let state = dir.path().join(service);
            std::fs::create_dir(&state).unwrap();
            let card = format!(r#"[{{"id":"search","state":"running","port":{port}}}]"#);
            std::fs::write(state.join(STATE_FILE), card).unwrap();
        }

        let e = env(&[(SECRET_ENV, "s"), (NODE_DIR_ENV, dir.path().to_str().unwrap())]);
        let config = Config::from_env(&e, None, Some(dir.path().into())).unwrap();
        assert_eq!(config.searxng_url, "http://127.0.0.1:8888");
    }

    fn node_with_state(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(STATE_FILE), text).unwrap();
        dir
    }

    #[test]
    fn a_sidecar_port_comes_from_either_state_file_shape() {
        let list = node_with_state(r#"[{"id":"a","port":1111}]"#);
        let wrapped =
            node_with_state(r#"{"sidecars":[{"id":"a","ports":{"http":2222},"port":9}]}"#);
        assert_eq!(sidecar_http_port(list.path(), "a"), Some(1111));
        // `ports.http` wins over the legacy `port`.
        assert_eq!(sidecar_http_port(wrapped.path(), "a"), Some(2222));
        assert_eq!(sidecar_http_port(list.path(), "other"), None);
    }

    #[test]
    fn a_supervised_caller_waits_for_a_running_sidecar() {
        let dir = node_with_state(
            r#"[{"id":"up","state":"running","port":1},{"id":"starting","state":"starting","port":2},{"id":"bare","port":3}]"#,
        );
        for (id, healthy, want) in [
            ("up", true, Some(1)),
            ("starting", true, None),
            ("bare", true, None),
            ("starting", false, Some(2)),
            ("bare", false, Some(3)),
        ] {
            assert_eq!(
                sidecar_port(dir.path(), id, healthy),
                want,
                "{id} {healthy}"
            );
        }
    }

    #[test]
    fn unusable_state_files_and_ports_give_no_port() {
        for text in [
            "",
            "not json",
            "{}",
            r#"{"sidecars":{}}"#,
            r#"[{"id":"a","port":0}]"#,
            r#"[{"id":"a","port":65536}]"#,
            r#"[{"id":"a","port":-1}]"#,
            r#"[{"id":"a","port":"80"}]"#,
            r#"[{"id":"a"}]"#,
            r#"[{"port":80}]"#,
        ] {
            assert_eq!(
                sidecar_http_port(node_with_state(text).path(), "a"),
                None,
                "{text}"
            );
        }
        let missing = tempfile::tempdir().unwrap();
        assert_eq!(sidecar_http_port(missing.path(), "a"), None);
        // A port of 0 in `ports.http` does not fall back to the legacy field.
        let zero = node_with_state(r#"[{"id":"a","ports":{"http":0},"port":5}]"#);
        assert_eq!(sidecar_http_port(zero.path(), "a"), None);
    }

    #[test]
    fn the_stored_secret_is_reused_trimmed_and_rewritten_when_blank() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("deep").join("home");
        let made = stored_secret(&home).unwrap();
        assert_eq!(made.len(), 64);
        assert!(made.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(stored_secret(&home).unwrap(), made);
        std::fs::write(home.join("secret"), "  kept\n").unwrap();
        assert_eq!(stored_secret(&home).unwrap(), "kept");
        // A blank file is no secret: a new one replaces it.
        std::fs::write(home.join("secret"), "\n").unwrap();
        let again = stored_secret(&home).unwrap();
        assert_eq!(again.len(), 64);
        assert_ne!(again, made);
        assert_eq!(stored_secret(&home).unwrap(), again);
        let leftovers = std::fs::read_dir(&home).unwrap().count();
        assert_eq!(leftovers, 1, "no temporary file is left behind");
    }

    #[test]
    fn empty_environment_values_count_as_unset() {
        let e = env(&[("A", ""), ("B", "x")]);
        assert_eq!(non_empty(&e, "A"), None);
        assert_eq!(non_empty(&e, "B").as_deref(), Some("x"));
        assert_eq!(non_empty(&e, "C"), None);
        assert_eq!(home_dir(&env(&[(HOME_ENV, "")])), home_dir(&env(&[])));
    }
}
