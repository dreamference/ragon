//! Ragon's containers on Linux (§7 of the spec, case B4). Docker starts a container with a restart policy
//! by itself, at boot and after a crash, whatever the update record says. So no version may change while
//! one of them has such a policy.
//!
//! The policies are read from Docker's own folder and not from `docker`: the boot job checks them too, and
//! Docker does not run yet at that time.

use crate::Result;
use crate::files::at;
use serde::Deserialize;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const DATA: &str = "/var/lib/docker";
const SETTINGS: &str = "/etc/docker/daemon.json";
const PROGRAM: &str = "/usr/bin/docker";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Config {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostConfig {
    #[serde(default)]
    restart_policy: Policy,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Policy {
    name: String,
}

/// The folder of the Docker of this machine; `None` if it has none.
pub(crate) fn data_folder() -> Option<PathBuf> {
    folder_of(Path::new(SETTINGS), Path::new(PROGRAM), Path::new(DATA))
}

fn folder_of(settings: &Path, program: &Path, usual: &Path) -> Option<PathBuf> {
    let settings = fs::read(settings).ok();
    let named = settings.and_then(|text| {
        let settings: serde_json::Value = serde_json::from_slice(&text).ok()?;
        Some(settings.get("data-root")?.as_str()?.into())
    });
    named.or_else(|| (program.exists() || usual.exists()).then(|| usual.into()))
}

/// Refuses if a container of Ragon starts by itself, and names each one.
pub(crate) fn check(data: &Path) -> Result<()> {
    let folder = data.join("containers");
    // Also if Docker keeps them elsewhere: what is not seen is not taken for guarded.
    let items = fs::read_dir(&folder).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => at(&folder, "only an administrator can read this"),
        _ => at(&folder, error),
    })?;
    let mut found = Vec::new();
    for item in items {
        let path = item.map_err(|error| at(&folder, error))?.path();
        // Without it Docker does not know the container either: it is being made or removed.
        let Some(config) = read::<Config>(&path.join("config.v2.json"))? else {
            continue;
        };
        let name = config.name.trim_start_matches('/');
        if !is_ours(name) {
            continue;
        }
        let file = path.join("hostconfig.json");
        let host: HostConfig = read(&file)?.ok_or_else(|| at(&file, "is missing"))?;
        let policy = host.restart_policy.name;
        if !matches!(policy.as_str(), "" | "no") {
            found.push(format!("{name} ({policy})"));
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    Err(format!(
        "Docker starts these containers by itself, whatever version is installed: {}",
        found.join(", ")
    ))
}

fn is_ours(name: &str) -> bool {
    name == "ragon-forge" || name.starts_with("dreamference-")
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| at(path, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(at(path, error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_is_the_one_of_the_settings_or_the_usual_one_where_docker_is() {
        let root = tempfile::tempdir().unwrap();
        let [settings, program, usual] =
            ["daemon.json", "docker", "data"].map(|name| root.path().join(name));
        let folder = || folder_of(&settings, &program, &usual);
        assert_eq!(folder(), None);
        fs::write(&program, "").unwrap();
        assert_eq!(folder(), Some(usual.clone()));
        fs::write(&settings, r#"{"runtimes": {}}"#).unwrap();
        assert_eq!(folder(), Some(usual.clone()));
        fs::write(&settings, r#"{"data-root": "/big/docker"}"#).unwrap();
        assert_eq!(folder(), Some("/big/docker".into()));
    }
}
