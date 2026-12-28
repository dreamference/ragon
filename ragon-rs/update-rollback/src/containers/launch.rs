//! The launch record (§3 of the spec): with which image, models and arguments the containers of a version
//! run. An update may replace a container. So [`keep`] writes them down before a version is left, and
//! [`want`] asks for them when it comes back. Then [`put_back`] makes each one again that was replaced,
//! without a registry and without a model hub.

use super::{ASK, Container, LABEL, LEFT, Notes, SECONDS, STOPPED, Tool, Tries, all, limit, read};
use crate::files::{self, Launch, Model, at};
use crate::{Generation, Layout, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// In the folder of the saved copies of a version. The arguments can hold a token, so only root reads it.
pub(crate) const KEPT: &str = "containers.json";
/// Beside the record: the same, from the return to that version until every container is in place.
pub(crate) const WANTED: &str = "containers.wanted";
/// `ragon-kept/<container>:<generation>` keeps an image from the clean-up of unused ones.
const TAGS: &str = "ragon-kept";
const SOCKET: &str = "/var/run/docker.sock";
/// Docker answers when the file system of the container is there.
const TIMEOUT: Duration = Duration::from_secs(120);
const OFFLINE: &str = "HF_HUB_OFFLINE=1";
/// On a container that was made here: the version whose list asked for it.
const MADE_FOR: &str = "ragon.generation";
/// A commit or a tag of a model hub is far shorter.
const MAX_REVISION: u64 = 128;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    generation: String,
    launch: Launch,
    containers: BTreeMap<String, Made>,
}

/// One container, as Docker can make it again.
#[derive(Clone, Serialize, Deserialize)]
struct Made {
    id: String,
    /// It ran, or Docker would have started it. The version that is left says so for both: afterwards an
    /// update stops the containers, which looks like the stop of a person.
    starts: bool,
    /// It ran, so its next start is no new attempt after a crash.
    ran: bool,
    /// Its last start, and how often it had been started again after a crash.
    started: String,
    tries: u32,
    /// The container that had its name when it was wanted back.
    replaces: Option<String>,
    /// The last start of that container, noted right before it is stopped here: only this tells our stop from
    /// the one of a person.
    halted: Option<String>,
    /// This one itself, when it was wanted back. What differs later is the choice of a person.
    seen: Option<Seen>,
    models: Vec<Model>,
    /// What Docker's `POST /containers/create` takes, with the local ID of the image.
    create: Value,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Seen {
    started: String,
    stopped: bool,
    policy: Option<String>,
}

impl Seen {
    fn of(found: &Container) -> Self {
        Self {
            started: found.config.state.started_at.clone(),
            stopped: found.config.has_been_manually_stopped,
            policy: found.policy.starts(),
        }
    }
}

/// Write down how the containers of the installed version run, in the folder of its saved copies. The caller
/// holds [`super::LOCK`], as for [`want`] and [`forget`].
pub(crate) fn keep(
    data: &Path,
    state: &Path,
    folder: &Path,
    generation: &str,
    docker: Tool,
) -> Result<()> {
    let notes = Notes::read(state)?;
    let mut kept = Kept {
        generation: generation.into(),
        ..Kept::default()
    };
    // What could not be put back yet is still how this version runs.
    let wanted = read::<Kept>(&state.join(WANTED))?.unwrap_or_default();
    kept.containers = wanted.containers;
    for found in all(data)? {
        let pending = kept.containers.get(&found.name);
        if pending.is_some_and(|made| made.replaces.as_ref() == Some(&found.id)) {
            continue;
        }
        let Some(restart) = found.restart(&notes) else {
            kept.containers.remove(&found.name);
            continue;
        };
        let mut made = Made::of(data, &found, &restart, &notes)?;
        // In place, but its start is still to come.
        if let Some(pending) = pending.filter(|pending| {
            pending.is(&found, &wanted.generation) && pending.is_due(&found, &notes)
        }) {
            (made.starts, made.ran) = (true, pending.ran);
            made.tries = made.tries.max(pending.tries);
        }
        kept.containers.insert(found.name, made);
    }
    for (name, made) in &kept.containers {
        let image = made.image();
        docker(&["tag", image, &format!("{TAGS}/{name}:{generation}")])
            .map_err(|why| format!("the image of {name} cannot be kept: {why}"))?;
        kept.launch.images.insert(name.clone(), image.into());
        kept.launch.models.extend(made.models.clone());
    }
    write(&folder.join(KEPT), &kept)
}

/// The images and models of a version that was left; `None` if nothing was written down.
pub(crate) fn launch(folder: &Path) -> Result<Option<Launch>> {
    Ok(read::<Kept>(&folder.join(KEPT))?.map(|kept| kept.launch))
}

/// The version of `folder` runs its own containers from now on, and a new version those of the one that
/// is `left`. Repeatable.
pub(crate) fn want(data: &Path, layout: &Layout, folder: &Path, left: &Path) -> Result<()> {
    let state = &layout.state;
    let left = read::<Kept>(&left.join(KEPT))?;
    let Some(mut kept) = read::<Kept>(&folder.join(KEPT))?.or_else(|| left.clone()) else {
        return Ok(());
    };
    // A new version takes the list over, and what is made from now on is its own.
    let from = kept.generation.clone();
    if let Some(id) = folder.file_name() {
        kept.generation = id.to_string_lossy().into_owned();
    }
    for (name, last) in left.into_iter().flat_map(|left| left.containers) {
        if let Some(made) = kept.containers.get_mut(&name) {
            (made.starts, made.ran, made.started) = (last.starts, last.ran, last.started);
            made.halted = last.halted;
        }
    }
    let notes = Notes::read(state)?;
    let mut unknown = String::new();
    for found in all(data)? {
        if let Some(made) = kept.containers.get_mut(&found.name) {
            made.seen = Some(Seen::of(&found));
            if made.is(&found, &from) {
                made.id = found.id;
            } else {
                made.replaces = Some(found.id);
            }
        } else if found.restart(&notes).is_some() && !found.is_stopped(&notes) {
            // The version that was left has made it, and this one does not know it. It stays down as if
            // a person had stopped it at its last start.
            let started = found.config.state.started_at.get(..SECONDS);
            let line = started.map(|started| format!("{} {started}{LEFT}\n", found.name));
            unknown.extend(line);
        }
    }
    let path = state.join(WANTED);
    let bytes = bytes(&path, &kept)?;
    files::with_room(&layout.reserve(), || files::write_private(&path, &bytes))
        .map_err(|error| at(&path, error))?;
    if unknown.is_empty() {
        return Ok(());
    }
    let path = state.join(STOPPED);
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
        .and_then(|mut file| {
            file.write_all(unknown.as_bytes())?;
            // The record that lets containers start comes next, and it survives loss of power.
            file.sync_all()
        })
        .and_then(|()| crate::os::sync_folder(state))
        .map_err(|error| at(&path, error))
}

/// Wake the service, if containers are still to be put back. At the latest the next start of Docker does.
pub(crate) fn ask(state: &Path) {
    if state.join(WANTED).exists() {
        let _ = fs::write(state.join(ASK), "a version is back\n");
    }
}

/// What [`put_back`] could not do.
#[derive(Default)]
pub(super) struct Left {
    /// What is settled, and has to be said once.
    pub(super) faults: Vec<String>,
    /// Still on the list, each with the reason: nothing else may run under such a name.
    pub(super) missing: BTreeMap<String, String>,
}

/// Put every container that [`want`] asked for in place, and start it if it ran. One leaves the list when both
/// are done, or when somebody has decided otherwise since. `may` is asked before anything is changed: an
/// operation that has begun writes a list of its own. The caller holds [`super::LOCK`].
pub(super) fn put_back(
    data: &Path,
    state: &Path,
    docker: Tool,
    may: impl Fn() -> Result<()>,
) -> Result<Left> {
    let path = state.join(WANTED);
    let mut left = Left::default();
    let Some(mut wanted) = read::<Kept>(&path)? else {
        return Ok(left);
    };
    let names: Vec<String> = wanted.containers.keys().cloned().collect();
    for name in names {
        may()?;
        let made = wanted.containers[&name].clone();
        let present = named(data, &name)?;
        let done = match present {
            Some(found) if made.is(&found, &wanted.generation) => Ok(Some(found)),
            Some(found) if made.replaces.as_ref() != Some(&found.id) => {
                left.faults.push(format!(
                    "{name} was not put back: somebody has made another container with this name, and it is left as it is"
                ));
                Ok(None)
            }
            present => halts(&mut wanted, present.as_ref(), data, state, false)
                .and_then(|()| made.check(docker))
                .and_then(|()| halts(&mut wanted, present.as_ref(), data, state, true))
                .and_then(|()| made.put(&name, &wanted.generation, present.as_ref(), docker))
                .and_then(|()| named(data, &name)?.ok_or("Docker does not show it".into()))
                .map(Some)
                .map_err(|why| format!("{name} was not put back: {why}")),
        };
        let done = done.and_then(|found| match found {
            // What was before this one can have taken minutes, and somebody can have stopped it since.
            Some(found) => Notes::read(state)
                .and_then(|mut notes| made.start(&found, data, state, docker, &mut notes)),
            None => Ok(()),
        });
        if let Err(why) = done {
            left.missing.insert(name, why);
            continue;
        }
        wanted.containers.remove(&name);
        write(&path, &wanted)?;
    }
    if wanted.containers.is_empty() {
        files::forget(&path)?;
    }
    Ok(left)
}

/// Note that the container in the place of an entry is stopped now to make room, if it is up. One that is up
/// while nothing is stopped yet has no such note: the run that wrote it was cut off before the stop, and the
/// next stop is the choice of a person.
fn halts(
    wanted: &mut Kept,
    present: Option<&Container>,
    data: &Path,
    state: &Path,
    now: bool,
) -> Result<()> {
    let Some(present) = present else {
        return Ok(());
    };
    let Some((found, notes)) = present.now(data, state)? else {
        return Ok(());
    };
    let due = |restart: String| found.is_due(&restart, &notes);
    let runs = found.config.state.running && !found.is_stopped(&notes);
    if !runs && !found.restart(&notes).is_some_and(due) {
        return Ok(());
    }
    let note = now.then(|| found.config.state.started_at.clone());
    match wanted.containers.get_mut(&found.name) {
        Some(made) if made.halted != note => made.halted = note,
        _ => return Ok(()),
    }
    write(&state.join(WANTED), wanted)
}

/// For the last run of the undo: an entry goes whose place still has the container that it would replace, and
/// that one stays, and runs again if a run that was cut off had stopped it. If it does not start, the entry stays
/// for the next try. An entry whose place is empty is all that is known of its container, so it never goes here.
/// Returns what is lost.
pub(super) fn give_up(
    data: &Path,
    state: &Path,
    docker: Tool,
    left: &mut Left,
) -> Result<Vec<String>> {
    let path = state.join(WANTED);
    let mut lost = Vec::new();
    if left.missing.is_empty() {
        return Ok(lost);
    }
    // A Docker that does not answer says nothing about a container.
    docker(&["version"])?;
    let mut wanted = read::<Kept>(&path)?.unwrap_or_default();
    for found in all(data)? {
        let made = wanted.containers.get(&found.name);
        let Some(made) = made.filter(|made| made.replaces.as_ref() == Some(&found.id)) else {
            continue;
        };
        if let Err(stays_down) = made.start_again(&found, data, state, docker) {
            let why = left.missing.entry(found.name).or_default();
            why.push_str(&format!(
                ". The container that is there was stopped for it, and {stays_down}"
            ));
            continue;
        }
        wanted.containers.remove(&found.name);
        let why = left.missing.remove(&found.name).unwrap_or_default();
        lost.push(format!(
            "{why}. This was the last try, and the container that is there stays"
        ));
    }
    if wanted.containers.is_empty() {
        files::forget(&path)?;
    } else {
        write(&path, &wanted)?;
    }
    for why in left.missing.values_mut() {
        why.push_str(&format!(
            ". It is tried again at every start of Docker. To do without it, remove {}",
            path.display()
        ));
    }
    Ok(lost)
}

fn named(data: &Path, name: &str) -> Result<Option<Container>> {
    Ok(all(data)?.into_iter().find(|found| found.name == name))
}

/// Give up the images of every version but `previous` and the one whose containers are still to be put
/// back. What cannot be removed now is tried again after the next operation.
pub(crate) fn forget(state: &Path, previous: Option<&Generation>, docker: Tool) -> Result<()> {
    let wanted = read::<Kept>(&state.join(WANTED))?.map(|kept| kept.generation);
    let previous = previous.map(|previous| previous.id.clone());
    let filter = format!("reference={TAGS}/*");
    let format = "{{.Repository}}:{{.Tag}}";
    for image in docker(&["image", "ls", "--filter", &filter, "--format", format])?.lines() {
        let tag = image.rsplit_once(':').map(|(_, tag)| tag.to_string());
        if tag.is_some() && tag != wanted && tag != previous {
            let _ = docker(&["image", "rm", image]);
        }
    }
    Ok(())
}

impl Made {
    fn of(data: &Path, found: &Container, restart: &str, notes: &Notes) -> Result<Self> {
        let folder = data.join("containers").join(&found.id);
        let part = |name: &str| -> Result<Value> {
            let path = folder.join(name);
            read(&path)?.ok_or_else(|| at(&path, "is missing"))
        };
        let (mut config, mut host) = (part("config.v2.json")?, part("hostconfig.json")?);
        host["RestartPolicy"] = json!({"Name": "no", "MaximumRetryCount": 0});
        let mut create = config["Config"].take();
        if !create.is_object() || !config["Image"].is_string() {
            return Err(at(&folder, "says not how the container was made"));
        }
        create["Image"] = config["Image"].take();
        if !create["Labels"].is_object() {
            create["Labels"] = json!({});
        }
        create["Labels"][LABEL] = restart.into();
        volumes(&config["MountPoints"], &mut host);
        // Docker's own choice, which is another one for every container.
        let own = |name: &Value| {
            name.as_str()
                .is_some_and(|name| !name.is_empty() && found.id.starts_with(name))
        };
        let network = host["NetworkMode"].as_str().unwrap_or_default();
        if own(&create["Hostname"]) || network == "host" || network.starts_with("container:") {
            create["Hostname"] = "".into();
        }
        let mut networks = json!({});
        for (name, old) in config["NetworkSettings"]["Networks"]
            .as_object()
            .into_iter()
            .flatten()
        {
            if matches!(name.as_str(), "host" | "none" | "bridge" | "default") {
                continue;
            }
            for part in ["IPAMConfig", "Links", "Aliases", "DriverOpts"] {
                networks[name][part] = old[part].clone();
            }
            if let Some(aliases) = networks[name]["Aliases"].as_array_mut() {
                aliases.retain(|alias| !own(alias));
            }
        }
        create["NetworkingConfig"] = json!({"EndpointsConfig": networks});
        create["HostConfig"] = host;
        let starts = found.is_up(restart, notes);
        let named = models(&create)?;
        let names_one = !named.found.is_empty() || !named.missing.is_empty();
        let models = named.found;
        // Said without the revision: that can be what a user has written into the cache.
        let gone = models.iter().filter(|model| !model.snapshot.is_dir());
        let gone = gone.map(|model| model.name.clone());
        // One that stays down keeps no version from being left, and it asks no hub if somebody starts it later.
        if let Some(name) = named.missing.into_iter().chain(gone).next()
            && starts
        {
            return Err(format!(
                "{} cannot be kept: its model {name} is not in the model cache of this machine",
                found.name
            ));
        }
        if names_one {
            let mut env = strings(&create["Env"]);
            env.retain(|word| !word.starts_with("HF_HUB_OFFLINE="));
            env.push(OFFLINE.into());
            create["Env"] = json!(env);
        }
        Ok(Self {
            id: found.id.clone(),
            starts,
            ran: found.config.state.running && !found.is_stopped(notes),
            started: found.config.state.started_at.clone(),
            tries: found.tries(notes),
            replaces: None,
            halted: None,
            seen: None,
            models,
            create,
        })
    }

    fn image(&self) -> &str {
        self.create["Image"].as_str().unwrap_or_default()
    }

    /// It is this one, or the one that was made for it.
    fn is(&self, found: &Container, generation: &str) -> bool {
        let labels = found.config.config.labels.as_ref();
        let made_for = labels.and_then(|labels| labels.get(MADE_FOR));
        found.id == self.id || made_for.is_some_and(|made_for| made_for == generation)
    }

    /// It ran when it was written down, and neither a person nor the guard against a full memory has decided
    /// otherwise since. That Docker calls it stopped does not count: the update did that.
    fn is_due(&self, found: &Container, notes: &Notes) -> bool {
        let Some(restart) = found.restart(notes) else {
            return false;
        };
        let killed = notes.killed.get(&found.name);
        let started = self.started.get(..SECONDS).unwrap_or_default();
        let (untouched, tries) = if found.id == self.id {
            let mut now = Seen::of(found);
            // The set-up takes a policy away as well, and writes it down.
            if now.policy.is_none() && notes.saved.contains_key(&found.id) {
                now.policy = self.seen.as_ref().and_then(|seen| seen.policy.clone());
            }
            let same = self.seen.as_ref().is_some_and(|seen| *seen == now);
            (same, found.tries(notes))
        } else {
            (!found.config.has_been_started_before, self.tries)
        };
        self.starts
            && untouched
            && killed.is_none_or(|killed| killed.as_str() < started)
            && (self.ran || limit(&restart).is_none_or(|limit| tries < limit))
    }

    /// Counted as every other start.
    fn start(
        &self,
        found: &Container,
        data: &Path,
        state: &Path,
        docker: Tool,
        notes: &mut Notes,
    ) -> Result<()> {
        let restart = found.restart(notes);
        let Some(restart) = restart.filter(|_| self.is_due(found, notes)) else {
            return Ok(());
        };
        if found.id != self.id {
            let started = found.config.state.started_at.clone();
            let count = self.tries;
            notes.tries.insert(
                found.id.clone(),
                Tries {
                    started,
                    count,
                    begun: false,
                },
            );
        }
        found.start(data, state, docker, &restart, notes)
    }

    /// Start the container that this one was to replace, if it is down only because it was stopped here.
    fn start_again(
        &self,
        present: &Container,
        data: &Path,
        state: &Path,
        docker: Tool,
    ) -> Result<()> {
        let Some((found, mut notes)) = present.now(data, state)? else {
            return Ok(());
        };
        let ours = self.halted.as_ref() == Some(&found.config.state.started_at);
        if !ours || !found.config.has_been_manually_stopped || found.is_killed(&notes) {
            return Ok(());
        }
        let restart = found.restart(&notes).unwrap_or_default();
        found.start(data, state, docker, &restart, &mut notes)
    }

    /// Refuses, with its name, what Docker or the engine would otherwise make empty or look for elsewhere.
    fn check(&self, docker: Tool) -> Result<()> {
        for name in named_volumes(&self.create) {
            docker(&["volume", "inspect", "--format", "{{.Name}}", &name])
                .map_err(|why| format!("its volume {name} cannot be used: {why}"))?;
        }
        for from in mounts(&self.create)
            .into_iter()
            .filter_map(|mount| mount.source)
        {
            fs::metadata(&from).map_err(|error| at(&from, error))?;
        }
        self.models.iter().try_for_each(files::check_snapshot)?;
        let now = models(&self.create)?;
        if let Some(name) = now.missing.first().filter(|_| self.starts) {
            return Err(format!(
                "its model {name} is not in the model cache of this machine"
            ));
        }
        for model in &self.models {
            if !now.found.contains(model) {
                return Err(format!(
                    "the model {} is not at the revision {} any more",
                    model.name, model.revision
                ));
            }
        }
        docker(&["image", "inspect", "--format", "{{.Id}}", self.image()]).map(|_| ())
    }

    fn put(
        &self,
        name: &str,
        generation: &str,
        present: Option<&Container>,
        docker: Tool,
    ) -> Result<()> {
        if let Some(present) = present {
            // Docker removes none that runs.
            docker(&["stop", &present.id])?;
            docker(&["rm", &present.id])?;
        }
        let mut create = self.create.clone();
        create["Labels"][MADE_FOR] = generation.into();
        docker(&["make", name, &create.to_string()]).map(|_| ())
    }
}

/// Docker gives a volume without a name one of its own, which only the mounts of the container say. Name it, or
/// the next container gets an empty one.
fn volumes(mounted: &Value, host: &mut Value) {
    // Docker says a target without the slash that somebody has put at its end.
    let same = |old: &str, target: &str| old.trim_end_matches('/') == target.trim_end_matches('/');
    let short: Vec<String> = strings(&host["Binds"])
        .iter()
        .filter_map(|bind| Some(bind.split(':').nth(1)?.to_string()))
        .collect();
    let mut long = host["Mounts"].as_array().cloned().unwrap_or_default();
    let mounted = mounted.as_object().into_iter().flat_map(|all| all.values());
    for mount in mounted.filter(|mount| mount["Type"] == "volume") {
        let part = |name: &str| mount[name].as_str().filter(|part| !part.is_empty());
        let Some((name, target)) = part("Name").zip(part("Destination")) else {
            continue;
        };
        if short.iter().any(|short| same(short, target)) {
            continue;
        }
        let old = long
            .iter_mut()
            .find(|old| same(old["Target"].as_str().unwrap_or_default(), target));
        match old {
            Some(old) => old["Source"] = name.into(),
            None => long.push(json!({"Type": "volume", "Source": name, "Target": target,
                "ReadOnly": mount["RW"] == false})),
        }
    }
    if !long.is_empty() {
        host["Mounts"] = long.into();
    }
}

/// The volumes that Docker keeps for the container.
fn named_volumes(create: &Value) -> Vec<String> {
    let host = &create["HostConfig"];
    let short = strings(&host["Binds"]).into_iter().filter_map(|bind| {
        let (name, _) = bind.split_once(':')?;
        (!name.starts_with('/')).then(|| name.to_string())
    });
    let long = host["Mounts"].as_array().into_iter().flatten();
    let long = long
        .filter(|mount| mount["Type"] == "volume")
        .filter_map(|mount| Some(mount["Source"].as_str()?.to_string()));
    short.chain(long).collect()
}

/// A container mount. Only a host bind exposes a source that rescue can inspect.
struct Mount {
    target: PathBuf,
    source: Option<PathBuf>,
}

fn mounts(create: &Value) -> Vec<Mount> {
    let host = &create["HostConfig"];
    let short = strings(&host["Binds"]);
    let short = short.iter().filter_map(|bind| {
        let mut parts = bind.split(':');
        let source = Path::new(parts.next()?);
        Some(Mount {
            target: parts.next()?.into(),
            source: source.is_absolute().then(|| source.into()),
        })
    });
    let long = host["Mounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mount| {
            let source = mount["Source"]
                .as_str()
                .map(Path::new)
                .filter(|path| mount["Type"] == "bind" && path.is_absolute());
            Some(Mount {
                target: mount["Target"].as_str()?.into(),
                source: source.map(Path::to_owned),
            })
        });
    let tmpfs = host["Tmpfs"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
        .map(|target| Mount {
            target: target.into(),
            source: None,
        });
    short.chain(long).chain(tmpfs).collect()
}

/// What the arguments and the environment of a container say about its models.
struct Named {
    found: Vec<Model>,
    /// The names of those that it needs and that are in no cache of this machine.
    missing: Vec<String>,
}

/// The models that the arguments name: by the folder of a revision, or by the name of a repository, which
/// means the revision after `--revision` or else the one that the hub's folder calls `main`.
fn models(create: &Value) -> Result<Named> {
    let mounts = mounts(create);
    let env = strings(&create["Env"]);
    let hub = cache_path(&env, &create["User"]);
    let named_model = |name: &str, revision: Option<&str>| {
        let cache = hub.as_deref().and_then(|path| here(&mounts, path, name));
        by_name(cache, name, revision)
    };
    // A model variable in a client can name a remote model. A cache mount or
    // explicit cache setting identifies a local requirement even for opaque storage.
    let local_models = mounts.iter().any(|mount| {
        matches!(
            mount.target.file_name().and_then(|s| s.to_str()),
            Some("hub" | "huggingface" | ".cache")
        ) || hub
            .as_ref()
            .is_some_and(|hub| hub.starts_with(&mount.target))
    }) || env.iter().filter_map(|word| word.split_once('=')).any(
        |(key, value)| {
            !value.is_empty() && matches!(key, "HF_HUB_CACHE" | "HUGGINGFACE_HUB_CACHE" | "HF_HOME")
        },
    );
    let arguments: Vec<String> = ["Entrypoint", "Cmd"]
        .iter()
        .flat_map(|part| strings(&create[part]))
        .collect();
    let mut named = Named {
        found: Vec::new(),
        missing: Vec::new(),
    };
    let mut add = |name: String, model: Option<Model>, needed: bool| match model {
        Some(model) if !named.found.contains(&model) => named.found.push(model),
        None if needed && !named.missing.contains(&name) => named.missing.push(name),
        _ => {}
    };
    let by_path = |word: &str| {
        let (before, rest) = word.split_once("/models--")?;
        let (name, rest) = rest.split_once("/snapshots/")?;
        let revision = rest.split(['/', ',', '"']).next().unwrap_or_default();
        // An argument or a variable can hold more than the path.
        let hub = &before[before.rfind(['=', '"', ',']).map_or(0, |end| end + 1)..];
        let model = here(&mounts, Path::new(hub), name)
            .filter(|_| plain(name) && plain(revision))
            .map(|(root, rest)| model(&root.join(rest), name, revision));
        Some((name.replace("--", "/"), model))
    };
    for word in &env {
        if let Some((name, model)) = by_path(word) {
            add(name, model, true);
        } else if let Some((variable, value)) = word.split_once('=')
            && variable.to_ascii_uppercase().contains("MODEL")
            && let Some(name) = repository(value)
        {
            // Without a cache it is the name of a model that another server has.
            add(value.into(), named_model(&name, None)?, local_models);
        }
    }
    let revision = arguments.iter().enumerate().find_map(|(index, word)| {
        word.strip_prefix("--revision=").or_else(|| {
            let next = arguments.get(index + 1).map(String::as_str);
            next.filter(|_| word == "--revision")
        })
    });
    for (index, word) in arguments.iter().enumerate() {
        let before = index.checked_sub(1).map_or("", |index| &arguments[index]);
        let (option, value) = match word.split_once('=') {
            Some((option, value)) if option.starts_with("--") => (option, value),
            _ => (before, word.as_str()),
        };
        if let Some((name, model)) = by_path(word) {
            add(name, model, true);
        } else if option == "--served-model-name" {
            continue;
        } else if let Ok(Value::Object(parts)) = serde_json::from_str(value) {
            // As `--speculative-config` takes a drafter, with a revision of its own.
            if let Some(value) = parts.get("model").and_then(Value::as_str)
                && let Some(name) = repository(value)
            {
                let revision = parts.get("revision").and_then(Value::as_str);
                let model = named_model(&name, revision)?;
                add(value.into(), model, true);
            }
        } else if let Some(name) = repository(value) {
            let is_draft = option.contains("draft");
            let needed = option == "serve"
                || option.starts_with("--")
                    && (is_draft || option.contains("model") || option.contains("tokenizer"));
            let model = named_model(&name, revision.filter(|_| !is_draft))?;
            add(value.into(), model, needed);
        }
    }
    Ok(named)
}

fn model(hub: &Path, name: &str, revision: &str) -> Model {
    let folder = hub.join(format!("models--{name}")).join("snapshots");
    Model {
        name: name.replace("--", "/"),
        revision: revision.into(),
        snapshot: folder.join(revision),
    }
}

fn plain(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

/// `owner/name` as the folder of the hub calls it.
fn repository(word: &str) -> Option<String> {
    let (owner, name) = word.split_once('/')?;
    (plain(owner) && plain(name)).then(|| format!("{owner}--{name}"))
}

/// The hub as seen by this process inside the container.
fn cache_path(env: &[String], user: &Value) -> Option<PathBuf> {
    let get = |key| {
        env.iter()
            .filter_map(|word| word.split_once('='))
            .find_map(|(name, value)| {
                (name == key && !value.is_empty()).then_some(Path::new(value))
            })
    };
    if let Some(hub) = get("HF_HUB_CACHE").or_else(|| get("HUGGINGFACE_HUB_CACHE")) {
        return Some(hub.into());
    }
    if let Some(home) = get("HF_HOME") {
        return Some(home.join("hub"));
    }
    if let Some(cache) = get("XDG_CACHE_HOME") {
        return Some(cache.join("huggingface/hub"));
    }
    let root = matches!(
        user.as_str().unwrap_or("").split(':').next(),
        Some("" | "0" | "root")
    );
    let home = get("HOME").or_else(|| root.then_some(Path::new("/root")))?;
    Some(home.join(".cache/huggingface/hub"))
}

fn by_name(
    cache: Option<(&Path, &Path)>,
    name: &str,
    revision: Option<&str>,
) -> Result<Option<Model>> {
    let Some((root, rest)) = cache else {
        return Ok(None);
    };
    let hub = root.join(rest);
    let repository = format!("models--{name}");
    let folder = hub.join(&repository);
    if !folder.is_dir() {
        return Ok(None);
    }
    let revision = match revision {
        Some(revision) => revision.to_string(),
        None => {
            // A user can write here: a short line of plain letters in the cache itself, or nothing.
            let mut text = String::new();
            let mut parts: Vec<_> = rest
                .iter()
                .map(|part| part.to_str().expect("container path is UTF-8"))
                .collect();
            parts.extend([repository.as_str(), "refs", "main"]);
            files::open_below(root, &parts)
                .and_then(|file| file.take(MAX_REVISION).read_to_string(&mut text))
                .map_err(|error| at(&folder.join("refs/main"), error))?;
            text.trim().to_string()
        }
    };
    if !plain(&revision) {
        return Err(at(&folder, "names no revision"));
    }
    Ok(Some(model(&hub, name, &revision)))
}

/// Resolve a container path at its most specific bind. An opaque mount hiding the
/// path, or a mount splitting the model cache underneath it, gives no single host tree.
fn here<'a>(mounts: &'a [Mount], path: &'a Path, name: &str) -> Option<(&'a Path, &'a Path)> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return None;
    }
    let mount = mounts
        .iter()
        .filter(|mount| path.starts_with(&mount.target))
        .max_by_key(|mount| mount.target.components().count())?;
    let repository = path.join(format!("models--{name}"));
    if mounts.iter().any(|other| {
        other.target != path
            && other.target.starts_with(path)
            && (repository.starts_with(&other.target) || other.target.starts_with(&repository))
    }) {
        return None;
    }
    Some((
        mount.source.as_deref()?,
        path.strip_prefix(&mount.target).ok()?,
    ))
}

fn strings(list: &Value) -> Vec<String> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(|word| Some(word.as_str()?.to_string()))
        .collect()
}

fn bytes(path: &Path, kept: &Kept) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(kept).map_err(|error| at(path, error))
}

fn write(path: &Path, kept: &Kept) -> Result<()> {
    let bytes = bytes(path, kept)?;
    files::write_private(path, &bytes).map_err(|error| at(path, error))
}

/// Make a container from a whole description, which the program `docker` cannot take. Docker answers with an
/// error if the image is not here: only that program asks a registry.
pub(super) fn make(name: &str, create: &str) -> Result<String> {
    make_at(Path::new(SOCKET), name, create)
        .map_err(|why| format!("Docker made no container: {why}"))
}

fn make_at(socket: &Path, name: &str, create: &str) -> Result<String> {
    let mut answer = String::new();
    let mut ask = || {
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        write!(
            stream,
            "POST /containers/create?name={name} HTTP/1.0\r\nHost: docker\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{create}",
            create.len()
        )?;
        stream.read_to_string(&mut answer)
    };
    ask().map_err(|error| at(socket, error))?;
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    if head.split(' ').nth(1) == Some("201") {
        return Ok(body.into());
    }
    let said: Value = serde_json::from_str(body).unwrap_or_default();
    let why = said["message"].as_str();
    Err(why.or(head.lines().next()).unwrap_or_default().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;

    #[test]
    fn a_volume_is_named_once_however_its_target_is_written() {
        let volume = |name: &str, target: &str| json!({"Type": "volume", "Name": name, "Destination": target, "RW": false});
        let mounted = json!({"/a": volume("va", "/a"), "/b": volume("vb", "/b"), "/c": volume("vc", "/c"),
            "/d": {"Type": "bind", "Name": "", "Destination": "/d"}});
        let mut host =
            json!({"Binds": ["va:/a/:ro"], "Mounts": [{"Type": "volume", "Target": "/b/"}]});
        volumes(&mounted, &mut host);
        assert_eq!(
            host["Mounts"],
            json!([{"Type": "volume", "Target": "/b/", "Source": "vb"},
                {"Type": "volume", "Source": "vc", "Target": "/c", "ReadOnly": true}])
        );
        assert_eq!(
            named_volumes(&json!({"HostConfig": host})),
            ["va", "vb", "vc"]
        );
    }

    /// Answers one request, and returns it.
    fn ask(answer: &'static str) -> (Result<String>, String) {
        let folder = tempfile::tempdir().unwrap();
        let socket = folder.path().join("docker.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            let mut part = [0; 4096];
            while !asked.ends_with(b"{\"Image\":\"sha256:one\"}") {
                let count = stream.read(&mut part).unwrap();
                assert_ne!(count, 0, "the request ended early");
                asked.extend(&part[..count]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(asked).unwrap()
        });
        let said = make_at(&socket, "dreamference-x", r#"{"Image":"sha256:one"}"#);
        (said, server.join().unwrap())
    }

    #[test]
    fn docker_is_asked_for_a_container_and_its_reason_is_passed_on() {
        let (said, asked) = ask("HTTP/1.0 201 Created\r\nA: b\r\n\r\n{\"Id\":\"77\"}");
        assert_eq!(said, Ok(r#"{"Id":"77"}"#.into()));
        assert!(
            asked.starts_with("POST /containers/create?name=dreamference-x HTTP/1.0\r\n")
                && asked.contains("\r\nContent-Length: 22\r\n"),
            "{asked}"
        );
        let (said, _) = ask("HTTP/1.0 404 Not Found\r\n\r\n{\"message\":\"No such image: one\"}");
        assert_eq!(said, Err("No such image: one".into()));
        let (said, _) = ask("HTTP/1.0 500 Internal Server Error\r\n\r\nno");
        assert_eq!(said, Err("HTTP/1.0 500 Internal Server Error".into()));
        assert!(make_at(Path::new("/nowhere"), "x", "{}").is_err());
    }
}
