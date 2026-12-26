//! Ragon's containers on Linux (§7 of the spec, case B4). Docker starts a container with a restart policy
//! by itself, at boot and after a crash, whatever the update record says. So the set-up writes the policy
//! down and gives the container `no`, and no version may change while one of them has another. Then the
//! service [`SERVICE`] starts them by the record, after every start of Docker and when [`ASK`] is written.
//!
//! While there is a record, every new container gets the policy `no`. So the service has to be there for
//! longer than the record. These are the lasting steps, and a stop after any of them loses no container:
//!
//! 1. [`ASK`], [`STOPPED`] and [`SAVED`] are made, then the units are switched on ([`open`]).
//! 2. The record is written.
//! 3. [`SAVED`] holds the policies, [`UNDONE`] of an earlier undo goes, and each container gets `no`
//!    ([`convert`]).
//! 4. The undo repeats step 1, then removes the record.
//! 5. Each container is started if it is due, gets its policy back, and is noted in [`UNDONE`]
//!    ([`give_back`]). One that did not start is noted as such and tried again. A note goes before each
//!    policy too: after a stop between the two, nobody can tell our `no` from the one of a person, so the
//!    container keeps it and is named.
//! 6. In a later boot step 5 comes once more. Then the units go, the service last, and then the files:
//!    [`SAVED`], by which `ragon-rescue` finds the installation, and [`UNDONE`] last ([`forget`]).
//!
//! From step 1 on, the service runs at every start of Docker. With a record it starts what is due, and
//! without one it does steps 5 and 6.
//!
//! Whoever does one of these steps holds [`LOCK`], and looks what is there only then.
//!
//! What Docker knows is read from its own folder: the boot job asks for the policies before Docker runs,
//! and `docker` does not tell whether a person stopped a container.

pub(crate) mod launch;

use crate::boot::Tool;
use crate::files::{self, at};
use crate::{Result, os};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
/// Ends a line of [`STOPPED`] that a change of the version wrote, and not that guard.
const LEFT: &str = " left";
/// Beside the record: held by whoever changes a container or one of these files, so that the service, a try
/// by hand and a set-up come one after the other. It is never removed.
pub(crate) const LOCK: &str = "containers.lock";
/// Beside the record, how often this has started a container that kept failing.
const TRIES: &str = "containers.tries";
/// The same, from the undo of the set-up until the next boot. See [`give_back`].
const UNDONE: &str = "containers.undone";
/// What only root writes, and what is done to a container follows from it.
pub(crate) const NOTES: [&str; 3] = [SAVED, UNDONE, TRIES];
/// On a container that was made while a record exists: the policy it would have without one.
const LABEL: &str = "ragon.restart";
/// In [`SAVED`]: it has the label, and somebody has taken its policy away since.
const NEVER: &str = "no";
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
    /// Docker's own count of the starts since the last one that somebody asked for.
    #[serde(default)]
    restart_count: u32,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Inner {
    labels: Option<BTreeMap<String, String>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Run {
    running: bool,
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

/// How often a container was started again without anybody asking for it, up to the start at `started`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Tries {
    started: String,
    count: u32,
    /// Written before the next start is asked for. If the container has another start afterwards, that is the
    /// one, and it counts. See [`settle`].
    #[serde(default)]
    begun: bool,
}

/// What is written down beside the record.
struct Notes {
    saved: AllSaved,
    /// The last stop of each container that Docker did not see, by its name.
    stopped: BTreeMap<String, String>,
    /// Those of them by the guard against a full memory.
    killed: BTreeMap<String, String>,
    tries: BTreeMap<String, Tries>,
}

/// The undo has given these containers back in this boot.
#[derive(Default, Serialize, Deserialize)]
struct Undone {
    boot: String,
    containers: BTreeSet<String>,
    /// Those of them that did not start and are still to be started.
    #[serde(default)]
    failed: BTreeSet<String>,
    /// Those that were about to get this policy.
    #[serde(default)]
    begun: BTreeMap<String, String>,
}

impl Undone {
    /// It has the policy `no`, and nobody can tell whether a person gave it that: the undo was stopped
    /// while it gave the old one back. Returns the old one.
    fn unsure(&self, found: &Container) -> Option<&String> {
        let begun = self.begun.get(&found.id);
        begun.filter(|_| found.policy.starts().is_none())
    }
}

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

/// Runs `docker` and returns what it printed. `make <name> <description>` is ours: see [`launch::make`].
pub(crate) fn tool(args: &[&str]) -> Result<String> {
    if let ["make", name, create] = args {
        return launch::make(name, create);
    }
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
    let mut notes = Notes::read(state)?;
    let undone = read_undone(state)?;
    notes
        .saved
        .retain(|id, _| found.iter().any(|found| found.id == *id));
    for found in &found {
        // An undo has given it back since, so `no` is what somebody wants now.
        let is_back = undone.containers.contains(&found.id) || undone.unsure(found).is_some();
        if is_back && !found.is_killed(&notes) {
            notes.saved.insert(found.id.clone(), found.never());
        }
    }
    let starting: Vec<_> = found
        .iter()
        .filter_map(|found| Some((found, found.policy.starts()?)))
        .collect();
    for (found, restart) in &starting {
        let old = Saved {
            name: found.name.clone(),
            restart: restart.clone(),
        };
        notes.saved.insert(found.id.clone(), old);
    }
    write(&state.join(SAVED), &notes.saved)?;
    files::forget(&state.join(UNDONE))?;
    for (found, _) in &starting {
        docker(&["update", "--restart=no", &found.id])?;
    }
    check(data)
}

/// Make what the service needs to find this installation, and the two files that its `account` writes.
/// Repeatable: what is written down stays. `first`: there is no record.
pub(crate) fn open(data: &Path, state: &Path, account: Option<&str>, first: bool) -> Result<()> {
    if account.is_some() {
        for name in [ASK, STOPPED] {
            let path = state.join(name);
            files::open_to_give(&path)
                .and_then(|file| os::lock_belongs_to(&file, account, false))
                .map_err(|error| at(&path, error))?;
        }
    }
    let path = state.join(SAVED);
    if !path.exists() {
        let mut saved = AllSaved::new();
        if first {
            // No undo is at work either. So a container of an earlier record that has `no` was given that.
            let notes = Notes::read(state)?;
            for found in all(data)? {
                let has_none = found.policy.starts().is_none() && found.restart(&notes).is_some();
                if has_none && !found.is_killed(&notes) {
                    saved.insert(found.id.clone(), found.never());
                }
            }
        }
        write(&path, &saved)?;
    }
    // A boot of before does not count for the undo that may follow.
    let path = state.join(UNDONE);
    if path.exists() {
        let undone = Undone {
            boot: String::new(),
            ..read_undone(state)?
        };
        write(&path, &undone)?;
    }
    Ok(())
}

/// After the undo, when the record is gone: start what is due, as Docker found the policy `no` at its own
/// start, and give each container back what it had, or what it was made for. One that the guard against a
/// full memory has stopped keeps `no`: Docker did not see that stop and would start it.
///
/// A container that is being made at this moment can still get the policy `no`, because a record was there
/// when somebody asked. So this counts as done only in another `boot`, and until then the service stays.
/// Returns whether it is done; then [`forget`] is next. Repeatable. [`unsure`] has to be asked before that.
///
/// A container that a return of the version still has to make is made first, and this is not done before. What
/// [`launch::give_up`] drops at the last run is in `lost`.
pub(crate) fn give_back(
    data: &Path,
    state: &Path,
    docker: Tool,
    boot: &str,
    lost: &mut Vec<String>,
) -> Result<bool> {
    let path = state.join(UNDONE);
    let mut undone = read_undone(state)?;
    let done = !undone.boot.is_empty() && undone.boot != boot;
    settle(data, state)?;
    let mut left = launch::put_back(data, state, docker, || Ok(()))?;
    if done {
        lost.extend(launch::give_up(data, state, docker, &mut left)?);
    }
    let mut faults = Vec::new();
    for found in all(data)? {
        if left.missing.contains_key(&found.name) {
            continue;
        }
        let Some((found, mut notes)) = found.now(data, state)? else {
            continue;
        };
        let again = undone.failed.contains(&found.id);
        if undone.containers.contains(&found.id) && !again || undone.unsure(&found).is_some() {
            continue;
        }
        // Once given back, the policy belongs to whoever changes it.
        let restart = match again {
            true => found.policy.starts(),
            false => found.restart(&notes),
        };
        undone.failed.remove(&found.id);
        if let Some(restart) = restart {
            if found.is_due(&restart, &notes)
                && let Err(why) = found.start(data, state, docker, &restart, &mut notes)
            {
                faults.push(why);
                undone.failed.insert(found.id.clone());
            }
            // The start can have taken long enough for another stop.
            let notes = Notes::read(state)?;
            if found.policy.starts().is_none() && !found.is_killed(&notes) {
                undone.begun.insert(found.id.clone(), restart.clone());
                write(&path, &undone)?;
                let given = docker(&["update", &format!("--restart={restart}"), &found.id]);
                if given.is_err() {
                    // Nothing has come back yet, so all of it is tried again.
                    undone.begun.remove(&found.id);
                    undone.failed.remove(&found.id);
                    write(&path, &undone)?;
                }
                given?;
            }
        }
        undone.begun.remove(&found.id);
        undone.containers.insert(found.id);
        write(&path, &undone)?;
    }
    said(&faults)?;
    left.faults.extend(left.missing.into_values());
    // The last run is still to come if this one was to be it and has left something.
    if !done || left.faults.is_empty() {
        undone.boot = boot.into();
        write(&path, &undone)?;
    }
    said(&left.faults)?;
    // Until here the node monitor asks again for one that did not start.
    for name in [ASK, TRIES] {
        files::forget(&state.join(name))?;
    }
    // Best effort: a tag that stays keeps an image and nothing else.
    let _ = launch::forget(state, None, docker);
    Ok(done)
}

/// Names each container that the undo leaves alone because of [`Undone::unsure`], with the way back.
pub(crate) fn unsure(data: &Path, state: &Path) -> Result<Vec<String>> {
    let undone = read_undone(state)?;
    let found = all(data)?;
    Ok(found
        .iter()
        .filter_map(|found| Some((&found.name, undone.unsure(found)?)))
        .map(|(name, restart)| format!(
            "{name} was left alone. It had the restart policy {restart}, and the undo was stopped while it gave that back. Now it has the policy no, which can be your choice. To have it as before, run docker update --restart={restart} {name} and docker start {name}"
        ))
        .collect())
}

/// Forget what was written down. The stops stay as long as one of them keeps a container down: a later
/// set-up has to know that.
pub(crate) fn forget(data: &Path, state: &Path) -> Result<()> {
    let notes = Notes::read(state)?;
    if !all(data)?.iter().any(|found| found.is_killed(&notes)) {
        files::forget(&state.join(STOPPED))?;
    }
    // Without the first nothing finds this installation. Until then the second says what was given back.
    [SAVED, UNDONE]
        .iter()
        .try_for_each(|name| files::forget(&state.join(name)))
}

/// Start every container that Docker would have started, but none that a person stopped. After a return to
/// this version its own are put back first. `may` is asked before each of them. One that does not start
/// keeps no other from it.
pub(crate) fn start(
    data: &Path,
    state: &Path,
    docker: Tool,
    may: impl Fn() -> Result<()>,
) -> Result<()> {
    settle(data, state)?;
    let launch::Left {
        mut faults,
        missing,
    } = launch::put_back(data, state, docker, &may)?;
    for found in all(data)? {
        if missing.contains_key(&found.name) {
            continue;
        }
        let Some((found, mut notes)) = found.now(data, state)? else {
            continue;
        };
        let Some(restart) = found.restart(&notes) else {
            continue;
        };
        if !found.is_due(&restart, &notes) {
            continue;
        }
        may()?;
        faults.extend(found.start(data, state, docker, &restart, &mut notes).err());
    }
    faults.extend(missing.into_values());
    said(&faults)
}

pub(crate) fn said(faults: &[String]) -> Result<()> {
    if faults.is_empty() {
        return Ok(());
    }
    Err(faults.join("\n"))
}

/// A start that was asked for and whose end nobody has written down counts, if there was one: the run was cut off
/// after Docker had done it. Later nobody could tell it from the start of a person, who begins anew.
fn settle(data: &Path, state: &Path) -> Result<()> {
    let path = state.join(TRIES);
    let mut tries: BTreeMap<String, Tries> = read(&path)?.unwrap_or_default();
    if !tries.values().any(|tries| tries.begun) {
        return Ok(());
    }
    let folder = data.join("containers");
    tries.retain(|id, _| folder.join(id).exists());
    for (id, tries) in tries.iter_mut().filter(|(_, tries)| tries.begun) {
        let now = read::<Config>(&folder.join(id).join("config.v2.json"))?;
        if let Some(now) = now.filter(|now| now.state.started_at != tries.started) {
            tries.started = now.state.started_at;
            tries.count += 1;
        }
        tries.begun = false;
    }
    write(&path, &tries)
}

impl Container {
    /// The same one and the notes as they are now: since the look at all of them, the start of another one can
    /// have taken minutes, and a person or the guard against a full memory can have stopped this one.
    fn now(&self, data: &Path, state: &Path) -> Result<Option<(Container, Notes)>> {
        let found = all(data)?.into_iter().find(|found| found.id == self.id);
        found
            .map(|found| Ok((found, Notes::read(state)?)))
            .transpose()
    }

    /// The policy without the set-up.
    fn restart(&self, notes: &Notes) -> Option<String> {
        let label = || self.config.config.labels.as_ref()?.get(LABEL).cloned();
        self.policy
            .starts()
            .or_else(|| match notes.saved.get(&self.id) {
                Some(saved) => Some(saved.restart.clone()).filter(|restart| restart != NEVER),
                None => label(),
            })
    }

    fn never(&self) -> Saved {
        Saved {
            name: self.name.clone(),
            restart: NEVER.into(),
        }
    }

    /// The guard against a full memory stopped it, and nobody has started it since. A new one with the name of
    /// such a container was not stopped.
    fn is_killed(&self, notes: &Notes) -> bool {
        if !self.config.has_been_started_before {
            return false;
        }
        let started = self.config.state.started_at.get(..SECONDS);
        let killed = notes.stopped.get(&self.name).zip(started);
        killed.is_some_and(|(stop, started)| stop.as_str() >= started)
    }

    /// A person stopped it, or that guard.
    fn is_stopped(&self, notes: &Notes) -> bool {
        self.config.has_been_manually_stopped || self.is_killed(notes)
    }

    /// It runs, or Docker would start it.
    fn is_up(&self, restart: &str, notes: &Notes) -> bool {
        self.config.state.running && !self.is_stopped(notes) || self.is_due(restart, notes)
    }

    /// As Docker decides it when it starts, for the policy `unless-stopped`; `always` too respects a stop.
    fn is_due(&self, restart: &str, notes: &Notes) -> bool {
        self.config.has_been_started_before
            && !self.is_stopped(notes)
            && (!restart.starts_with("on-failure") || self.config.state.exit_code != 0)
            && limit(restart).is_none_or(|limit| self.tries(notes) < limit)
    }

    /// How often it was started again. A start by a person begins anew.
    fn tries(&self, notes: &Notes) -> u32 {
        match notes.tries.get(&self.id) {
            Some(ours) if ours.started == self.config.state.started_at => ours.count,
            Some(ours) if ours.begun => ours.count + 1,
            _ => self.config.restart_count,
        }
    }

    /// Docker counts from 0 after every `docker start`, so the ones for a policy with a limit are counted here:
    /// written down before Docker is asked, and settled after it.
    fn start(
        &self,
        data: &Path,
        state: &Path,
        docker: Tool,
        restart: &str,
        notes: &mut Notes,
    ) -> Result<()> {
        let fault = |why| format!("{} was not started: {why}", self.name);
        if limit(restart).is_none() {
            return docker(&["start", &self.id]).map(|_| ()).map_err(fault);
        }
        let begun = Tries {
            started: self.config.state.started_at.clone(),
            count: self.tries(notes),
            begun: true,
        };
        notes.tries.insert(self.id.clone(), begun);
        write(&state.join(TRIES), &notes.tries)?;
        // An error says not that nothing was started, and one that ran already has no new start.
        let done = docker(&["start", &self.id]).map(|_| ()).map_err(fault);
        settle(data, state)?;
        done
    }
}

/// The number of `on-failure:<number>`.
fn limit(restart: &str) -> Option<u32> {
    restart.strip_prefix("on-failure:")?.parse().ok()
}

impl Notes {
    fn read(state: &Path) -> Result<Self> {
        let [stopped, killed] = read_stopped(state)?;
        Ok(Self {
            saved: read_saved(state)?,
            stopped,
            killed,
            tries: read(&state.join(TRIES))?.unwrap_or_default(),
        })
    }
}

fn read_undone(state: &Path) -> Result<Undone> {
    Ok(read(&state.join(UNDONE))?.unwrap_or_default())
}

fn read_saved(state: &Path) -> Result<AllSaved> {
    Ok(read(&state.join(SAVED))?.unwrap_or_default())
}

/// All stops, and those by the guard. A line that says nothing is passed over.
fn read_stopped(state: &Path) -> Result<[BTreeMap<String, String>; 2]> {
    let path = state.join(STOPPED);
    let text = match files::read_foreign(&path, MAX_STOPPED) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        text => text.map_err(|error| at(&path, error))?,
    };
    let mut found = [BTreeMap::new(), BTreeMap::new()];
    for line in text.lines() {
        if let Some((name, time)) = line.split_once(' ')
            && let Some(time) = time.get(..SECONDS)
        {
            let count = if line.ends_with(LEFT) { 1 } else { 2 };
            for found in &mut found[..count] {
                let last = found.entry(name.to_string()).or_insert_with(String::new);
                *last = std::mem::take(last).max(time.into());
            }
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

fn write(path: &Path, content: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(content).map_err(|error| at(path, error))?;
    files::atomic_write(path, &bytes).map_err(|error| at(path, error))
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

    #[test]
    fn a_note_with_another_name_is_given_to_no_service() {
        for name in [ASK, STOPPED] {
            let root = tempfile::tempdir().unwrap();
            let account = os::account_of(root.path()).unwrap().name;
            let give = || open(root.path(), root.path(), Some(&account), false);
            files::only_one_name_is_given(&root.path().join(name), give);
        }
    }
}
