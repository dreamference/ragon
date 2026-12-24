//! Ragon's containers on Linux (§7 of the spec, case B4). Docker starts a container with a restart policy
//! by itself, at boot and after a crash, whatever the update record says. So the set-up writes the policy
//! down and gives the container `no`, and no version may change while one of them has another. Then the
//! service [`SERVICE`] starts them by the record, after every start of Docker and when [`ASK`] is written.
//!
//! What Docker knows is read from its own folder: the boot job asks for the policies before Docker runs,
//! and `docker` does not tell whether a person stopped a container.

use crate::boot::Tool;
use crate::files::{self, at};
use crate::{Result, os};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The service that starts them, and the unit that waits for [`ASK`].
pub(crate) const SERVICE: &str = "ragon-containers.service";
pub(crate) const WATCH: &str = "ragon-containers.path";
/// Beside the record: the policies of before the set-up, by the id of the container.
pub(crate) const SAVED: &str = "containers.json";
/// Beside the record, for the account of the installation: the node monitor writes it when a container
/// has ended.
pub(crate) const ASK: &str = "containers.ask";
/// The same, a line `<container> <UTC time>` for each stop that Docker did not see. The guard against a
/// full memory kills processes and not the container.
pub(crate) const STOPPED: &str = "containers.stopped";
/// On a container that was made while a record exists: the policy it would have without one.
const LABEL: &str = "ragon.restart";
/// No real file of stops comes near this.
const MAX_STOPPED: u64 = 1 << 20;
/// `2026-12-24T01:02:03`, as Docker and the line of a stop begin a time.
const SECONDS: usize = 19;

const DATA: &str = "/var/lib/docker";
const SETTINGS: &str = "/etc/docker/daemon.json";
const PROGRAM: &str = "/usr/bin/docker";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Config {
    name: String,
    #[serde(default)]
    config: Inner,
    #[serde(default)]
    state: Run,
    /// Since its last start, by `docker stop` or `docker kill`. Docker keeps it for every policy.
    #[serde(default)]
    has_been_manually_stopped: bool,
    #[serde(default)]
    has_been_started_before: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Inner {
    labels: Option<BTreeMap<String, String>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Run {
    started_at: String,
    exit_code: i64,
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
    maximum_retry_count: u32,
}

impl Policy {
    /// As `docker update --restart=` takes it; `None` if Docker starts nothing by it.
    fn starts(&self) -> Option<String> {
        match (self.name.as_str(), self.maximum_retry_count) {
            ("" | "no", _) => None,
            (name, 0) => Some(name.into()),
            (name, count) => Some(format!("{name}:{count}")),
        }
    }
}

/// A policy that the set-up took away.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    name: String,
    restart: String,
}

type AllSaved = BTreeMap<String, Saved>;

/// A container of Ragon.
struct Container {
    id: String,
    name: String,
    /// What Docker does with it by itself.
    policy: Policy,
    config: Config,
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

/// Runs `docker` and returns what it printed.
pub(crate) fn tool(args: &[&str]) -> Result<String> {
    crate::boot::run(Path::new(PROGRAM), args)
}

/// Refuses if a container of Ragon starts by itself, and names each one.
pub(crate) fn check(data: &Path) -> Result<()> {
    let mut found: Vec<String> = all(data)?
        .iter()
        .filter(|found| found.policy.starts().is_some())
        .map(|found| format!("{} ({})", found.name, found.policy.name))
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    Err(format!(
        "Docker starts these containers by itself, whatever version is installed: {}",
        found.join(", ")
    ))
}

/// Refuses if a policy would have to be changed and Docker does not answer.
pub(crate) fn can_convert(data: &Path, docker: Tool) -> Result<()> {
    if check(data).is_err() {
        all(data)?;
        docker(&["version"])?;
    }
    Ok(())
}

/// Give every container of Ragon the policy `no`. The old one is written down first. Repeatable.
pub(crate) fn convert(data: &Path, state: &Path, docker: Tool) -> Result<()> {
    let found = all(data)?;
    let mut saved = read_saved(state)?;
    saved.retain(|id, _| found.iter().any(|found| found.id == *id));
    let starting: Vec<_> = found
        .iter()
        .filter_map(|found| Some((found, found.policy.starts()?)))
        .collect();
    for (found, restart) in &starting {
        let old = Saved {
            name: found.name.clone(),
            restart: restart.clone(),
        };
        saved.insert(found.id.clone(), old);
    }
    let path = state.join(SAVED);
    let bytes = serde_json::to_vec_pretty(&saved).map_err(|error| at(&path, error))?;
    files::atomic_write(&path, &bytes).map_err(|error| at(&path, error))?;
    for (found, _) in &starting {
        docker(&["update", "--restart=no", &found.id])?;
    }
    check(data)
}

/// Make the two files that the account of the installation writes.
pub(crate) fn open_to(state: &Path, account: &str) -> Result<()> {
    for name in [ASK, STOPPED] {
        let path = state.join(name);
        files::open_lock(&path)
            .and_then(|_| os::lock_belongs_to(&path, Some(account), false))
            .map_err(|error| at(&path, error))?;
    }
    Ok(())
}

/// Give each container back what it had, or what it was made for, and forget what was written down.
/// Repeatable.
pub(crate) fn restore(data: &Path, state: &Path, docker: Tool) -> Result<()> {
    let saved = read_saved(state)?;
    for found in all(data)? {
        if let Some(restart) = found.restart(&saved)
            && found.policy.starts().is_none()
        {
            docker(&["update", &format!("--restart={restart}"), &found.id])?;
        }
    }
    [ASK, STOPPED, SAVED]
        .iter()
        .try_for_each(|name| files::forget(&state.join(name)))
}

/// Start every container that Docker would have started, but none that a person stopped. `may` is asked
/// before each of them. One that does not start keeps no other from it.
pub(crate) fn start(
    data: &Path,
    state: &Path,
    docker: Tool,
    may: impl Fn() -> Result<()>,
) -> Result<()> {
    let (saved, stopped) = (read_saved(state)?, read_stopped(state)?);
    let mut faults = Vec::new();
    for found in all(data)? {
        let Some(restart) = found.restart(&saved) else {
            continue;
        };
        if !found.is_due(&restart, &stopped) {
            continue;
        }
        may()?;
        if let Err(why) = docker(&["start", &found.id]) {
            faults.push(format!("{} was not started: {why}", found.name));
        }
    }
    if faults.is_empty() {
        return Ok(());
    }
    Err(faults.join("\n"))
}

impl Container {
    /// The policy without the set-up.
    fn restart(&self, saved: &AllSaved) -> Option<String> {
        let label = || self.config.config.labels.as_ref()?.get(LABEL).cloned();
        self.policy
            .starts()
            .or_else(|| Some(saved.get(&self.id)?.restart.clone()))
            .or_else(label)
    }

    /// As Docker decides it when it starts, for the policy `unless-stopped`; `always` too respects a stop.
    fn is_due(&self, restart: &str, stopped: &BTreeMap<String, String>) -> bool {
        let started = self.config.state.started_at.get(..SECONDS);
        let killed = stopped.get(&self.name).zip(started);
        let killed = killed.is_some_and(|(stop, started)| stop.as_str() >= started);
        self.config.has_been_started_before
            && !self.config.has_been_manually_stopped
            && !killed
            && (!restart.starts_with("on-failure") || self.config.state.exit_code != 0)
    }
}

fn read_saved(state: &Path) -> Result<AllSaved> {
    Ok(read(&state.join(SAVED))?.unwrap_or_default())
}

/// The last stop of each container that Docker did not see. A line that says nothing is passed over.
fn read_stopped(state: &Path) -> Result<BTreeMap<String, String>> {
    let path = state.join(STOPPED);
    let text = match files::read_foreign(&path, MAX_STOPPED) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        text => text.map_err(|error| at(&path, error))?,
    };
    let mut found = BTreeMap::new();
    for line in text.lines() {
        if let Some((name, time)) = line.split_once(' ')
            && let Some(time) = time.get(..SECONDS)
        {
            let last = found.entry(name.to_string()).or_insert_with(String::new);
            *last = std::mem::take(last).max(time.into());
        }
    }
    Ok(found)
}

/// Every container of Ragon, by its name.
fn all(data: &Path) -> Result<Vec<Container>> {
    let folder = data.join("containers");
    // Also if Docker keeps them elsewhere: what is not seen is not taken for guarded.
    let items = fs::read_dir(&folder).map_err(|error| match error.kind() {
        io::ErrorKind::PermissionDenied => at(&folder, "only an administrator can read this"),
        _ => at(&folder, error),
    })?;
    let mut found = Vec::new();
    for item in items {
        let item = item.map_err(|error| at(&folder, error))?;
        let path = item.path();
        // Without it Docker does not know the container either: it is being made or removed.
        let Some(config) = read::<Config>(&path.join("config.v2.json"))? else {
            continue;
        };
        let name = config.name.trim_start_matches('/').to_string();
        if !is_ours(&name) {
            continue;
        }
        let file = path.join("hostconfig.json");
        let host: HostConfig = read(&file)?.ok_or_else(|| at(&file, "is missing"))?;
        found.push(Container {
            id: item.file_name().to_string_lossy().into_owned(),
            name,
            policy: host.restart_policy,
            config,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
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
