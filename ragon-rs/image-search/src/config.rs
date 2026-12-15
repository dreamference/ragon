//! The configuration: the environment the Linux service reads, plus the native layout. The
//! sidecar's home holds `secret` and the store under `data/`, as `~/.config/dreamference/image-search`
//! does on Linux; on Windows it is `ProgramData\Ragon\image-search` (interface I2), which the
//! supervisor passes as `--home {data_dir}`. SearXNG is the node's search service on loopback 8888,
//! and the SigLIP model is in the node's model store (`<RAGON_NODE_DIR>/models`, Q33).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
/// The model's folder name in the node's model store.
pub const SIGLIP_MODEL_NAME: &str = "siglip-base-patch16-224";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub port: u16,
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub searxng_url: String,
    pub siglip_url: String,
    pub siglip_model_dir: Option<PathBuf>,
    pub vision_url: String,
    pub vision_model: String,
    pub secret: String,
}

fn non_empty(env: &BTreeMap<String, String>, key: &str) -> Option<String> {
    env.get(key).filter(|v| !v.is_empty()).cloned()
}

/// The sidecar's home: `RAGON_IMAGE_HOME`, else ProgramData on Windows, else the Linux sidecar's folder.
pub fn home_dir(env: &BTreeMap<String, String>) -> PathBuf {
    if let Some(home) = non_empty(env, HOME_ENV) {
        return PathBuf::from(home);
    }
    if cfg!(windows) {
        let program_data = non_empty(env, "ProgramData").or_else(|| non_empty(env, "PROGRAMDATA")).unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(program_data).join("Ragon").join("image-search")
    } else {
        let home = non_empty(env, "HOME").unwrap_or_else(|| ".".into());
        PathBuf::from(home).join(".config").join("dreamference").join("image-search")
    }
}

/// A new secret: 32 random bytes as hex.
fn new_secret() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("no randomness for the secret: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The shared secret in `home/secret`, written once (whole, then linked into place, so two first
/// starts agree) when none exists. The MCP tool reads the same file.
pub fn stored_secret(home: &Path) -> Result<String, String> {
    let path = home.join("secret");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if !existing.trim().is_empty() {
            return Ok(existing.trim().to_string());
        }
    }
    std::fs::create_dir_all(home).map_err(|e| format!("cannot create {}: {e}", home.display()))?;
    let temporary = home.join(format!("secret.{}.tmp", std::process::id()));
    std::fs::write(&temporary, new_secret()?).map_err(|e| format!("cannot write the secret: {e}"))?;
    let linked = std::fs::hard_link(&temporary, &path);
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
        let siglip_model_dir = non_empty(env, SIGLIP_MODEL_DIR_ENV)
            .map(PathBuf::from)
            .or_else(|| non_empty(env, NODE_DIR_ENV).map(|n| PathBuf::from(n).join("models").join(SIGLIP_MODEL_NAME)));
        Ok(Config {
            port,
            data_dir: non_empty(env, DATA_DIR_ENV).map(PathBuf::from).unwrap_or_else(|| home.join("data")),
            home,
            searxng_url: non_empty(env, SEARXNG_URL_ENV).unwrap_or_else(|| DEFAULT_SEARXNG_URL.into()),
            siglip_url: non_empty(env, SIGLIP_URL_ENV).unwrap_or_default(),
            siglip_model_dir,
            vision_url: non_empty(env, VISION_URL_ENV).unwrap_or_default(),
            vision_model: non_empty(env, VISION_MODEL_ENV).unwrap_or_default(),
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
        assert_eq!(c.data_dir, home.join("data"));
        assert_eq!(c.secret.len(), 64);
        let again = Config::from_env(&env(&[]), None, Some(home.clone())).unwrap();
        assert_eq!(again.secret, c.secret);
        assert_eq!(std::fs::read_to_string(home.join("secret")).unwrap(), c.secret);
        assert_eq!(c.siglip_model_dir, None);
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
    fn the_environment_and_the_flags_override() {
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("s");
        std::fs::write(&secret, "s3\n").unwrap();
        let e = env(&[
            (PORT_ENV, "9000"),
            (SECRET_FILE_ENV, secret.to_str().unwrap()),
            (DATA_DIR_ENV, "/d"),
            (SIGLIP_URL_ENV, "http://e"),
            (NODE_DIR_ENV, "/node"),
        ]);
        let c = Config::from_env(&e, None, Some(dir.path().into())).unwrap();
        assert_eq!((c.port, c.secret.as_str(), c.data_dir.to_str(), c.siglip_url.as_str()), (9000, "s3", Some("/d"), "http://e"));
        assert_eq!(c.siglip_model_dir, Some(PathBuf::from("/node").join("models").join(SIGLIP_MODEL_NAME)));
        assert_eq!(Config::from_env(&e, Some(1234), Some(dir.path().into())).unwrap().port, 1234);
        assert!(Config::from_env(&env(&[(PORT_ENV, "x")]), None, Some(dir.path().into())).is_err());
        let both = env(&[(SECRET_ENV, "a"), (SECRET_FILE_ENV, "/none")]);
        assert_eq!(Config::from_env(&both, None, Some(dir.path().into())).unwrap().secret, "a");
    }
}
