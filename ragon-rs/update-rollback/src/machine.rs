//! The real machine under the transaction, for `ragon` and for `ragon-rescue`.
//!
//! `ragon-rescue` runs without the launcher, at boot as root or SYSTEM, and so without a user's home.
//! The set-up therefore writes down beside the record where the installation is and whose switch counts
//! ([`Place`]). What is still missing refuses: see [`MISSING`].

use crate::boot::{self, Job, Tool};
#[cfg(target_os = "linux")]
use crate::containers::{self, launch};
#[cfg(unix)]
use crate::entries::Entries;
#[cfg(windows)]
use crate::firewall::Firewall;
#[cfg(windows)]
pub use crate::firewall::{Rule, Rules, Step};
#[cfg(unix)]
use crate::launchd::Services as Control;
#[cfg(windows)]
use crate::manager::Control;
#[cfg(windows)]
use crate::services::Entries;
#[cfg(target_os = "linux")]
use crate::units::{Runs, UnitFolder, Units, account_of};
use crate::{
    Entry, Folders, Host, Installed, Launch, Layout, RECORD, Release, Result, State, fence, files,
    os, ours, stopping,
};
#[cfg(target_os = "linux")]
use crate::{Generation, NOT_SET_UP, Record};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What the set-up needs on a real machine and this version does not have (§7 of the spec); empty on a
/// Mac and on Windows, which have every part.
pub const MISSING: &str = if cfg!(target_os = "linux") {
    "an update through the record"
} else {
    ""
};
/// Why a rollback of Linux goes no further than its checks.
pub const NOT_YET: &str = "This version cannot check yet which services and data a rollback would touch, so it does not go back. Nothing was changed.";

pub(crate) const PLACE: &str = "place.json";
#[cfg(unix)]
const NO_GUARDS: &str = "It is not known where the services of this machine are defined.";

/// How long to wait for another run that is at work on the containers.
#[cfg(target_os = "linux")]
pub(crate) const LOCK_PATIENCE: Duration = Duration::from_secs(120);

const PLACE_FORMAT: u32 = 1;
/// No real configuration file comes near this.
const MAX_CONFIG: u64 = 1 << 20;
/// Where the configuration file is in the home folder of its user.
const CONFIG: &str = ".config/dreamference/config.toml";

/// Where one installation is, and the configuration file with its owner's switch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    format: u32,
    pub installed: Installed,
    pub config: Option<PathBuf>,
}

/// Whose generation a program belongs to: see [`Place::of_generation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptBy {
    Installation(Place),
    Nobody,
    /// Somebody other than an administrator could have written what says so. It was not read; this is why.
    Ignored(String),
}

impl Place {
    /// Links in the folder of `config` are resolved here, by the set-up. None is followed later.
    pub fn new(installed: Installed, config: Option<PathBuf>) -> Self {
        let config = config.and_then(|path| {
            let folder = path.parent()?.canonicalize().ok()?;
            Some(folder.join(path.file_name()?))
        });
        Self {
            format: PLACE_FORMAT,
            installed,
            config,
        }
    }

    pub fn layout(&self, folders: &Folders) -> Layout {
        if cfg!(windows) {
            Layout::windows(folders, &self.installed)
        } else {
            Layout::unix(folders, &self.installed)
        }
    }

    /// Read at every start: the owner can turn the switch off at any time. The file is the user's, so
    /// it gives this one answer and nothing else; whatever is not a plain file is off.
    pub fn enabled(&self) -> bool {
        self.config
            .as_ref()
            .and_then(|path| files::read_foreign(path, MAX_CONFIG).ok())
            .is_some_and(|text| switched_on(&text))
    }

    /// The installation whose generation holds the program `own`. Only the folder of that installation is
    /// read, and only after `trusted` passed it: another one beside it says nothing about this program.
    pub fn of_generation(
        folders: &Folders,
        own: &Path,
        trusted: fn(&Path) -> Result<()>,
    ) -> Result<KeptBy> {
        // <generations>/<generation>/client/ragon, and node/bin/ragon.exe on a Windows node.
        let folder = own.parent();
        let part = folder.filter(|folder| !folder.ends_with("node/bin"));
        let part = part.or_else(|| folder?.parent());
        let Some(generations) = part.and_then(|part| part.parent()?.parent()) else {
            return Ok(KeptBy::Nobody);
        };
        let Ok(user) = generations.strip_prefix(&folders.generations) else {
            return Ok(KeptBy::Nobody);
        };
        // Without the slash that an empty `user` leaves: it would follow a link.
        let state: PathBuf = folders.state.join(user).components().collect();
        for path in [state.clone(), state.join(PLACE)] {
            if files::is_gone(&path) {
                return Ok(KeptBy::Nobody);
            }
            if let Err(why) = trusted(&path) {
                return Ok(KeptBy::Ignored(why));
            }
        }
        let place = Self::read(&state)?;
        let layout = place.layout(folders);
        Ok(
            if layout.generations == generations && layout.state == state {
                KeptBy::Installation(place)
            } else {
                KeptBy::Nobody
            },
        )
    }

    /// What the set-up wrote into the folder of a record.
    pub fn read(state: &Path) -> Result<Self> {
        let path = state.join(PLACE);
        let bytes = fs::read(&path).map_err(|error| files::at(&path, error))?;
        let place: Self =
            serde_json::from_slice(&bytes).map_err(|error| files::at(&path, error))?;
        if place.format != PLACE_FORMAT {
            return Err(files::at(
                &path,
                format!("has the unknown format {}", place.format),
            ));
        }
        Ok(place)
    }

    fn write(&self, state: &Path) -> Result<()> {
        let path = state.join(PLACE);
        let bytes = serde_json::to_vec_pretty(self).map_err(|error| files::at(&path, error))?;
        files::atomic_write(&path, &bytes).map_err(|error| files::at(&path, error))
    }
}

/// Path to use in a persistent per-user service definition.
pub fn user_service_launcher(own: &Path) -> Result<PathBuf> {
    let folders = Folders::here()?;
    user_service_launcher_in(&folders, own, crate::only_administrators_write)
}

fn user_service_launcher_in(
    folders: &Folders,
    own: &Path,
    trusted: fn(&Path) -> Result<()>,
) -> Result<PathBuf> {
    let relative = |root: &Path| own.strip_prefix(root).ok().map(Path::to_path_buf);
    let Some(kept) = relative(&folders.generations).or_else(|| {
        relative(&folders.generations.canonicalize().ok()?)
    }) else {
        return Ok(own.to_path_buf());
    };
    let kept = folders.generations.join(kept);
    let place = match Place::of_generation(folders, &kept, trusted)? {
        KeptBy::Installation(place) => place,
        KeptBy::Ignored(why) => return Err(why),
        KeptBy::Nobody => return Err(format!("{} belongs to no installation", own.display())),
    };
    let part = kept.parent().and_then(Path::file_name);
    let in_windows_node = cfg!(windows) && kept.parent().is_some_and(|parent| parent.ends_with("node/bin"));
    let (part, program_dir) = if in_windows_node {
        ("node", "bin")
    } else if part == Some(std::ffi::OsStr::new("node")) {
        ("node", "")
    } else {
        ("client", "")
    };
    place.layout(folders)
        .part(&crate::Entry::Old, part)
        .map(|dir| dir.join(program_dir).join(format!("ragon{}", std::env::consts::EXE_SUFFIX)))
        .filter(|program| program.is_file())
        .ok_or_else(|| format!("{} has no stable launcher", own.display()))
}

#[cfg(test)]
mod user_service_tests {
    use super::*;

    #[test]
    fn per_user_agents_record_the_stable_client_path_across_two_updates() {
        let root = tempfile::tempdir().unwrap();
        let folders = Folders {
            generations: root.path().join("generations"),
            state: root.path().join("state"),
        };
        let bin = root.path().join("installed/bin");
        let place = Place::new(
            crate::Installed { client: Some(bin.clone()), ..Default::default() },
            None,
        );
        let layout = place.layout(&folders);
        fs::create_dir_all(&layout.state).unwrap();
        place.write(&layout.state).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let extension = std::env::consts::EXE_SUFFIX;
        let stable = bin.join(format!("ragon{extension}"));
        fs::write(&stable, "").unwrap();
        let trusted = |_: &Path| Ok(());

        for id in ["first", "second", "third"] {
            let client = layout.generation(id).join("client");
            fs::create_dir_all(&client).unwrap();
            for program in ["ragon", "ragon-automations"] {
                let executable = client.join(format!("{program}{extension}"));
                fs::write(&executable, "").unwrap();
                assert_eq!(
                    user_service_launcher_in(&folders, &executable, trusted).unwrap(),
                    stable,
                    "the service must hand over through the stable launcher"
                );
            }
            fs::remove_dir_all(layout.generation(id)).unwrap();
        }
        let direct = bin.join(format!("ragon-automations{extension}"));
        assert_eq!(user_service_launcher_in(&folders, &direct, trusted).unwrap(), direct);
        assert!(stable.exists());
    }
}

/// `[features] update_rollback` of a configuration file; malformed or not `true` is off.
pub fn switched_on(config: &str) -> bool {
    config
        .parse::<toml::Table>()
        .ok()
        .and_then(|config| config.get("features")?.get("update_rollback")?.as_bool())
        .unwrap_or(false)
}

/// One service of Windows.
#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    /// Its command line, as it is stored.
    pub command: String,
    pub account: String,
    /// No other service runs in its program.
    pub alone: bool,
    /// Nothing can start it.
    pub disabled: bool,
}

/// What a service of Windows does now.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Running {
    /// Never started since the machine was, or stopped by somebody.
    No,
    /// It ended with an error or did not come up. The service manager may start it again.
    Failed,
    /// It starts or stops.
    Changing,
    /// In this process.
    Yes(u32),
}

/// The service manager of Windows, or a stand-in.
#[cfg(windows)]
pub trait Services {
    fn all(&self) -> Result<Vec<Service>>;
    /// Change the command line and nothing else. Returns only when that survives loss of power.
    fn set(&self, name: &str, command: &str) -> Result<()>;
    fn running(&self, name: &str) -> Result<Running>;
    /// Returns when it starts, and also when it runs already.
    fn start(&self, name: &str) -> Result<()>;
    /// Asks for the stop and does not wait for the end.
    fn stop(&self, name: &str) -> Result<()>;
    /// The home folder of an account; `None` as long as it never had one.
    fn home(&self, account: &str) -> Result<Option<PathBuf>>;
}

/// This machine, as far as this version knows it. The engine asks for [`Host::stores`] and
/// [`Host::guards`] before every rollback. On Linux one of them refuses, so nothing that would change the
/// machine is reached.
pub struct Machine<'a> {
    pub folders: &'a Folders,
    pub place: &'a Place,
    /// Whether nobody but an administrator can change a folder.
    pub trusted: fn(&Path) -> Result<()>,
    /// Whether the old paths can be closed here.
    pub can_close: fn(&Layout) -> Result<()>,
    /// The release that is installed. Only the launcher can fetch it; it is asked once everything else is
    /// there.
    pub release: &'a dyn Fn() -> Result<&'a Release>,
    /// Where launchd finds its definitions. Empty on Linux.
    pub entries: Vec<PathBuf>,
    /// Where systemd finds its units. Counts only without `entries`.
    #[cfg(target_os = "linux")]
    pub units: Vec<UnitFolder>,
    /// Docker's own folder. `None`: no node, or no Docker, so nothing that Docker could start.
    #[cfg(target_os = "linux")]
    pub docker: Option<PathBuf>,
    /// `docker`.
    #[cfg(target_os = "linux")]
    pub docker_tool: Tool,
    /// [`LOCK_PATIENCE`], shorter in a test.
    #[cfg(target_os = "linux")]
    pub lock_patience: Duration,
    #[cfg(windows)]
    pub services: &'a dyn Services,
    #[cfg(windows)]
    pub rules: &'a dyn Rules,
    /// `systemctl`, `launchctl` or `schtasks`.
    pub tool: Tool,
    /// How long a service may take to stop, and a version to answer.
    pub patience: Duration,
    /// The version under test may start for as long as this is open.
    pub admitted: Option<fs::File>,
    /// The services were started by this program, so they get the time to come up.
    pub started: bool,
}

impl<'a> Machine<'a> {
    pub fn new(folders: &'a Folders, place: &'a Place) -> Self {
        Self {
            folders,
            place,
            trusted: os::only_administrators_write,
            can_close: fence::check,
            release: &|| Err("only `ragon update --set-up-rollback` knows the release".into()),
            entries: if cfg!(target_os = "macos") {
                vec![
                    "/Library/LaunchDaemons".into(),
                    "/Library/LaunchAgents".into(),
                ]
            } else {
                Vec::new()
            },
            #[cfg(target_os = "linux")]
            units: [&place.installed.client, &place.installed.venv]
                .into_iter()
                .flatten()
                .find_map(|folder| account_of(folder).ok())
                .map_or_else(Vec::new, UnitFolder::here),
            #[cfg(target_os = "linux")]
            docker: place
                .installed
                .venv
                .as_ref()
                .and_then(|_| containers::data_folder()),
            #[cfg(target_os = "linux")]
            docker_tool: containers::tool,
            #[cfg(target_os = "linux")]
            lock_patience: LOCK_PATIENCE,
            #[cfg(windows)]
            services: &os::ServiceManager,
            #[cfg(windows)]
            rules: &crate::firewall::Defender,
            tool: boot::tool,
            patience: Duration::from_secs(600),
            admitted: None,
            started: false,
        }
    }

    fn folders_of<'b>(&'b self, layout: &'b Layout) -> [&'b PathBuf; 4] {
        [
            &self.folders.state,
            &self.folders.generations,
            &layout.state,
            &layout.generations,
        ]
    }

    /// Whether everything that lies in the folders of `layout` already may be used. Changes nothing.
    fn check_folders(&self, layout: &Layout) -> Result<()> {
        for folder in self.folders_of(layout) {
            if !files::is_gone(folder) {
                (self.trusted)(folder).map_err(|why| not_taken(folder, &why))?;
            }
        }
        ours::check(&layout.state, &self.trusted)
            .and_then(|()| ours::no_other_names(&layout.state))
            .map_err(|why| not_taken(&layout.state, &why))
    }

    /// What is written down about the services was written by us. Asked before it is read or added to.
    fn own_services(&self) -> Result<()> {
        let state = self.place.layout(self.folders).state;
        ours::check(&state.join("services"), &self.trusted)
    }

    fn with_job<T>(&self, work: impl FnOnce(&Job) -> Result<T>) -> Result<T> {
        #[cfg(target_os = "linux")]
        if self.has_units() {
            return self.with_unit(boot::UNIT, work);
        }
        work(&Job {
            name: boot::NAME,
            rescue: &self.folders.rescue(),
            #[cfg(unix)]
            folder: self.entries.first(),
            #[cfg(target_os = "linux")]
            state: &self.place.layout(self.folders).state,
            tool: self.tool,
        })
    }

    /// A unit of ours for systemd.
    #[cfg(target_os = "linux")]
    fn with_unit<T>(&self, name: &str, work: impl FnOnce(&Job) -> Result<T>) -> Result<T> {
        work(&Job {
            name,
            rescue: &self.folders.rescue(),
            folder: self.units.first().map(|folder| &folder.drop_ins),
            state: &self.place.layout(self.folders).state,
            tool: self.tool,
        })
    }

    /// The last installation that leaves takes the job with it.
    fn remove_job(&self) -> Result<()> {
        let own = self.place.layout(self.folders).state;
        let others = self.folders.installations(RECORD)?;
        if others.iter().any(|state| *state != own) {
            return Ok(());
        }
        self.with_job(|job| job.remove())
    }
}

/// Why the set-up does not use a folder that was there before it.
fn not_taken(folder: &Path, why: &str) -> String {
    format!(
        "The folder {} was there before, and it is not used: {why}. See what is in it and move it away, then set update rollback up again. Nothing was changed.",
        folder.display()
    )
}

/// What is done with the starts of all services.
#[derive(Clone, Copy)]
enum Starts {
    Check,
    Guard,
    Restore,
    Verify,
}

#[cfg(unix)]
impl Machine<'_> {
    #[cfg(target_os = "linux")]
    fn has_units(&self) -> bool {
        self.entries.is_empty() && !self.units.is_empty()
    }

    /// No container starts without asking the record.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "only Linux has containers"
        )
    )]
    fn containers(&self, what: Starts) -> Result<()> {
        #[cfg(not(target_os = "linux"))]
        let _ = what;
        #[cfg(target_os = "linux")]
        if let Some(data) = &self.docker {
            let state = &self.place.layout(self.folders).state;
            // The service first: a container without its policy needs it.
            let units = [containers::SERVICE, containers::WATCH];
            match what {
                Starts::Check => containers::can_convert(data, self.docker_tool)?,
                Starts::Verify => {
                    for unit in units {
                        self.with_unit(unit, |job| job.verify())?;
                    }
                    containers::check(data)?;
                }
                // Restored when the record is gone: until then a new container gets the policy `no`.
                Starts::Guard => {
                    let _held = self.lock_containers()?;
                    self.open_containers()?;
                    for name in containers::unsure(data, state)? {
                        eprintln!("⚠️  {name}");
                    }
                    containers::convert(data, state, self.docker_tool)?;
                }
                Starts::Restore => {
                    let _held = self.lock_containers()?;
                    self.open_containers()?;
                }
            }
        }
        Ok(())
    }

    /// Everything that gives the containers back when there is no record any more. There from before the
    /// first record until after the last: see the steps in `containers.rs`.
    #[cfg(target_os = "linux")]
    fn open_containers(&self) -> Result<()> {
        let Some(data) = &self.docker else {
            return Ok(());
        };
        self.own_notes()?;
        let account = self.units.iter().find_map(|folder| match &folder.runs {
            Runs::Account(account) => Some(&*account.name),
            _ => None,
        });
        let layout = self.place.layout(self.folders);
        containers::open(data, &layout.state, account, !layout.record().exists())?;
        for unit in [containers::SERVICE, containers::WATCH] {
            self.with_unit(unit, |job| job.enable())?;
        }
        Ok(())
    }

    /// What is written down about the containers was written by us.
    #[cfg(target_os = "linux")]
    fn own_notes(&self) -> Result<()> {
        let state = self.place.layout(self.folders).state;
        containers::NOTES
            .iter()
            .try_for_each(|name| ours::check(&state.join(name), &self.trusted))
    }

    /// Asked of systemd: to ask `docker` would start Docker, and wait for it.
    #[cfg(target_os = "linux")]
    fn docker_runs(&self) -> bool {
        (self.tool)(&["is-active", "docker.service"]).is_ok_and(|now| now.trim() == "active")
    }

    /// Nobody else is at work on the containers for as long as this is held. The folder is known to be ours.
    #[cfg(target_os = "linux")]
    fn lock_containers(&self) -> Result<files::Lock> {
        self.lock_containers_for(self.lock_patience)
    }

    #[cfg(target_os = "linux")]
    fn lock_containers_for(&self, patience: Duration) -> Result<files::Lock> {
        let lock = self.place.layout(self.folders).state.join(containers::LOCK);
        let mut held = files::wait(&lock, patience)?;
        self.is_own(&lock.with_file_name(launch::WANTED))?;
        held.sign(&lock)?;
        Ok(held)
    }

    /// Refuses a list of containers that somebody could have put there before the folder was closed: Docker makes
    /// what it says, with every right.
    #[cfg(target_os = "linux")]
    fn is_own(&self, list: &Path) -> Result<()> {
        if files::is_gone(list) {
            return Ok(());
        }
        (self.trusted)(list)
    }

    /// The end of the undo: [`Machine::start_containers_locked`], when nobody else is at work on them.
    #[cfg(target_os = "linux")]
    pub fn start_containers(&self) -> Result<()> {
        if self.docker.is_none() {
            return Ok(());
        }
        let layout = self.place.layout(self.folders);
        let _held = self.lock_containers()?;
        // Another run has finished the undo since this one was asked for.
        if !layout.record().exists() && files::is_gone(&layout.state.join(containers::SAVED)) {
            return Ok(());
        }
        self.start_containers_locked()
    }

    /// What `ragon-containers.service` does: start the containers that no person stopped, if the record
    /// lets anything start. Without a record the set-up was undone. Then they get their restart policies
    /// back too, and after the next boot the service goes. The caller holds [`containers::LOCK`] and has
    /// seen under it that [`containers::SAVED`] is there.
    #[cfg(target_os = "linux")]
    pub(crate) fn start_containers_locked(&self) -> Result<()> {
        let Some(data) = &self.docker else {
            return Ok(());
        };
        self.own_notes()?;
        let layout = self.place.layout(self.folders);
        if layout.record().exists() {
            let may = || crate::entry(&layout).map(|_| ());
            return containers::start(data, &layout.state, self.docker_tool, may);
        }
        let mut lost = Vec::new();
        let boot = self.boot()?;
        let given = containers::give_back(data, &layout.state, self.docker_tool, &boot, &mut lost);
        let mut unsure = containers::unsure(data, &layout.state)?;
        unsure.extend(lost);
        let done = given.map_err(|why| {
            unsure.insert(0, why);
            unsure.join("\n")
        })?;
        if done {
            // The service last: it is what repeats this.
            for unit in [containers::WATCH, containers::SERVICE] {
                self.with_unit(unit, |job| job.remove())?;
            }
            containers::forget(data, &layout.state)?;
        }
        containers::said(&unsure)
    }

    fn starts(&self, what: Starts) -> Result<()> {
        self.own_services()?;
        let layout = &self.place.layout(self.folders);
        let rescue = &self.folders.rescue();
        #[cfg(target_os = "linux")]
        if self.has_units() {
            let units = Units {
                layout,
                rescue,
                folders: &self.units,
            };
            return match what {
                Starts::Check => units.check(),
                Starts::Guard => units.guard(),
                Starts::Restore => units.restore(),
                Starts::Verify => units.verify(),
            };
        }
        if self.entries.is_empty() {
            // Nothing was guarded, so there is nothing to put back.
            return match what {
                Starts::Restore => Ok(()),
                _ => Err(NO_GUARDS.into()),
            };
        }
        let entries = Entries {
            layout,
            rescue,
            folders: &self.entries,
        };
        match what {
            Starts::Check => entries.check(),
            Starts::Guard => entries.guard(),
            Starts::Restore => entries.restore(),
            Starts::Verify => entries.verify(),
        }
    }
}

#[cfg(windows)]
impl Machine<'_> {
    fn starts(&self, what: Starts) -> Result<()> {
        self.own_services()?;
        let layout = &self.place.layout(self.folders);
        let rescue = &self.folders.rescue();
        let entries = self.entries(layout, rescue);
        match what {
            Starts::Check => entries.check(),
            Starts::Guard => entries.guard(),
            Starts::Restore => entries.restore(),
            Starts::Verify => entries.verify(),
        }
    }
}

#[cfg(windows)]
impl Machine<'_> {
    fn entries<'a>(&'a self, layout: &'a Layout, rescue: &'a Path) -> Entries<'a> {
        Entries {
            layout,
            rescue,
            services: self.services,
        }
    }

    /// See [`Entries::guard_one`].
    pub(crate) fn guard_one(&self, service: &str) -> Result<bool> {
        let layout = self.place.layout(self.folders);
        self.own_services()?;
        ours::no_other_names(&layout.state)?;
        self.entries(&layout, &self.folders.rescue())
            .guard_one(service)
    }

    /// Whether this version can stop and start the services here.
    #[expect(clippy::unused_self, reason = "elsewhere it depends on the machine")]
    fn has_control(&self) -> bool {
        true
    }

    /// Work with the services.
    fn with_services<T>(&self, work: impl FnOnce(&Control) -> Result<T>) -> Result<T> {
        self.own_services()?;
        let layout = &self.place.layout(self.folders);
        work(&Control {
            layout,
            entries: self.entries(layout, &self.folders.rescue()),
            patience: self.patience,
        })
    }

    /// Where the services keep their data: the home folders of their accounts, and the one that the node
    /// gives its web server.
    fn data(&self) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
        let layout = &self.place.layout(self.folders);
        let mut homes = self.entries(layout, &self.folders.rescue()).homes()?;
        homes.push(self.folders.state.with_file_name("Ragon").join("web"));
        Ok((homes, Vec::new()))
    }
}

#[cfg(unix)]
impl Machine<'_> {
    /// Whether this version can stop and start the services here: those of launchd, and not yet those of
    /// systemd.
    fn has_control(&self) -> bool {
        !self.entries.is_empty()
    }

    /// Work with the services.
    fn with_services<T>(&self, work: impl FnOnce(&Control) -> Result<T>) -> Result<T> {
        if !self.has_control() {
            return unknown();
        }
        self.own_services()?;
        let layout = &self.place.layout(self.folders);
        work(&Control {
            layout,
            entries: Entries {
                layout,
                rescue: &self.folders.rescue(),
                folders: &self.entries,
            },
            tool: self.tool,
            session: os::signed_in(),
            patience: self.patience,
        })
    }

    /// Where the services keep their data.
    fn data(&self) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
        let entries = Entries {
            layout: &self.place.layout(self.folders),
            rescue: &self.folders.rescue(),
            folders: &self.entries,
        };
        entries.data()
    }
}

impl Machine<'_> {
    /// The data of the user, and of the accounts of the services.
    fn live_stores(&self) -> Result<BTreeMap<String, String>> {
        let config = self.place.config.as_deref();
        let home = config
            .filter(|path| path.ends_with(CONFIG))
            .and_then(|path| path.ancestors().nth(Path::new(CONFIG).iter().count()))
            .ok_or("It is not known where the data of this installation is.")?;
        let (mut homes, images) = self.data()?;
        homes.push(home.to_path_buf());
        crate::stores::live(&homes, &images)
    }

    /// The version whose services run: the admitted one, or that of the record.
    fn present(&self, layout: &Layout) -> Option<Entry> {
        let record = crate::Record::read(layout).ok()??;
        match record.state {
            State::Held | State::Checking if self.admitted.is_some() => {
                stopping::admitted(layout).map(Entry::Generation)
            }
            State::Held | State::Checking | State::Repair => {
                Some(Entry::Generation(layout.generation(&record.installed.id)))
            }
            _ => crate::entry(layout).ok(),
        }
    }
}

fn unknown<T>() -> Result<T> {
    Err(NOT_YET.into())
}

/// How long the program at the fixed path may stay in use once every service has stopped.
const RESCUE_FREE: Duration = Duration::from_secs(if cfg!(windows) { 30 } else { 0 });

impl Host for Machine<'_> {
    fn free_space(&self, path: &Path) -> io::Result<(String, u64)> {
        Ok((path.display().to_string(), os::free_bytes(path)?))
    }
    fn services(&self) -> Vec<String> {
        self.with_services(|services| services.loaded())
            .unwrap_or_default()
    }
    /// Where it cannot be told, it may.
    fn model_loads(&self, _launch: &Launch) -> bool {
        self.with_services(|services| services.model())
            .unwrap_or(true)
    }
    fn needs_administrator(&self) -> bool {
        true
    }
    fn trusted(&self, path: &Path) -> Result<()> {
        (self.trusted)(path)
    }
    fn guards(&self) -> Result<()> {
        self.starts(Starts::Verify)?;
        self.with_job(|job| job.verify())?;
        #[cfg(unix)]
        self.containers(Starts::Verify)?;
        Ok(())
    }
    /// Refuses as long as one part is missing, so no record is written that could not be undone.
    fn can_set_up(&self) -> Result<()> {
        // First what no machine can do, then what this one cannot.
        if !MISSING.is_empty() {
            return Err(format!(
                "This version cannot set update rollback up yet: it lacks {MISSING}. Nothing was changed."
            ));
        }
        self.check_folders(&self.place.layout(self.folders))?;
        self.starts(Starts::Check)?;
        #[cfg(unix)]
        self.containers(Starts::Check)?;
        self.boot()?;
        let layout = &self.place.layout(self.folders);
        let cannot =
            |why| format!("Update rollback cannot be set up here: {why}. Nothing was changed.");
        (self.can_close)(layout).map_err(cannot)?;
        // This takes a second or two, and the release has to be fetched.
        #[cfg(windows)]
        self.rules.all()?;
        (self.release)()
            .and_then(|release| release.check_old(layout))
            .map_err(cannot)
    }
    /// Whoever can write here decides what runs at boot with every right.
    fn take_folders(&mut self, layout: &Layout) -> Result<()> {
        self.check_folders(layout)?;
        for folder in self.folders_of(layout) {
            files::make_folder(folder).map_err(|error| files::at(folder, error))?;
            // Again, because somebody can have been faster.
            (self.trusted)(folder).map_err(|why| not_taken(folder, &why))?;
            os::close_folder(folder).map_err(|error| files::at(folder, error))?;
        }
        self.check_folders(layout)
    }
    fn prepare_rescue(&mut self, layout: &Layout) -> Result<()> {
        self.take_folders(layout)?;
        let to = self.folders.rescue();
        // The client's own copy: signed with the release, and checked by whoever installed it.
        let client = self.place.installed.client.as_ref();
        let from = client.ok_or("no client is installed, so there is no ragon-rescue to use")?;
        let from = from.join(to.file_name().unwrap_or_default());
        let bytes = fs::read(&from).map_err(|error| files::at(&from, error))?;
        files::install_program(&to, &bytes).map_err(|error| files::at(&to, error))?;
        self.place.write(&layout.state)?;
        #[cfg(target_os = "linux")]
        if self.docker.is_some() {
            let _held = self.lock_containers()?;
            self.open_containers()?;
        }
        Ok(())
    }
    fn replace_rescue(&mut self, folder: &Path) -> Result<()> {
        let to = self.folders.rescue();
        let from = folder
            .join("client")
            .join(to.file_name().unwrap_or_default());
        let bytes = fs::read(&from).map_err(|error| files::at(&from, error))?;
        if fs::read(&to).is_ok_and(|now| now == bytes) {
            return Ok(());
        }
        // On Windows the parent of a service ends a moment after the service.
        stopping::wait(self.patience.min(RESCUE_FREE), || {
            files::install_program(&to, &bytes).map_err(|error| files::at(&to, error))
        })
    }
    fn guard_starts(&mut self, on: bool) -> Result<()> {
        if on {
            self.own_services()?;
            ours::no_other_names(&self.place.layout(self.folders).state)?;
            // The guards first: they refuse before they change anything.
            self.starts(Starts::Guard)?;
            self.with_job(|job| job.enable())?;
            #[cfg(unix)]
            self.containers(Starts::Guard)?;
            return Ok(());
        }
        // Last the boot job, which repeats an undo that was interrupted.
        #[cfg(unix)]
        self.containers(Starts::Restore)?;
        self.starts(Starts::Restore)?;
        self.remove_job()
    }
    #[cfg(windows)]
    fn open_firewall(&mut self, from: Option<&Path>, to: &Path) -> Result<()> {
        let layout = &self.place.layout(self.folders);
        let rules = self.rules;
        Firewall { layout, rules }.open(from, to)
    }
    #[cfg(windows)]
    fn close_firewall(&mut self, gone: &[PathBuf], to: Option<&Path>) -> Result<()> {
        let layout = &self.place.layout(self.folders);
        let rules = self.rules;
        Firewall { layout, rules }.close(gone, to)
    }
    fn fence(&mut self, layout: &Layout, on: bool) -> Result<()> {
        fence::set(layout, os::FENCE, on)
    }
    fn fenced(&self, layout: &Layout) -> Result<()> {
        fence::verify(layout, os::FENCE)
    }
    fn one_version(&self, folder: &Path, version: &str) -> Result<()> {
        let release = (self.release)()?;
        if release.version != version {
            return Err(format!(
                "the programs of version {} were fetched, and version {version} is set up",
                release.version
            ));
        }
        release.check_copy(folder)
    }
    fn now(&self) -> Option<u64> {
        let since = SystemTime::now().duration_since(UNIX_EPOCH);
        since.ok().map(|time| time.as_secs())
    }
    fn elapsed_ms(&self) -> Option<u64> {
        os::elapsed_ms().ok()
    }
    #[cfg(target_os = "linux")]
    fn left(&mut self) -> Result<()> {
        // At boot Docker may not run yet. Then the service does it, as soon as Docker does.
        if self.docker.is_some() && self.docker_runs() {
            self.start_containers()?;
        }
        Ok(())
    }
    fn boot(&self) -> Result<String> {
        os::boot().map_err(|error| format!("this boot has no name: {error}"))
    }
    /// `false` names an image as missing, so only a Docker that answers can say it.
    fn image_present(&self, id: &str) -> bool {
        #[cfg(target_os = "linux")]
        if self.docker.is_some() && (self.docker_tool)(&["image", "inspect", id]).is_err() {
            return (self.docker_tool)(&["version"]).is_err();
        }
        let _ = id;
        true
    }
    #[cfg(target_os = "linux")]
    fn keep_containers(&mut self, layout: &Layout, generation: &Generation) -> Result<()> {
        let Some(data) = &self.docker else {
            return Ok(());
        };
        let _held = self.lock_containers()?;
        let folder = layout.saved(&generation.id);
        launch::keep(
            data,
            &layout.state,
            &folder,
            &generation.id,
            self.docker_tool,
        )
    }
    #[cfg(target_os = "linux")]
    fn kept_launch(&self, layout: &Layout, generation: &Generation) -> Result<Option<Launch>> {
        let folder = layout.saved(&generation.id);
        self.is_own(&folder.join(launch::KEPT))?;
        launch::launch(&folder)
    }
    #[cfg(target_os = "linux")]
    fn forget_containers(&mut self, layout: &Layout, previous: Option<&Generation>) {
        if self.docker.is_some() {
            // Tried again after the next operation.
            let Ok(_held) = self.lock_containers() else {
                return;
            };
            let _ = launch::forget(&layout.state, previous, self.docker_tool);
        }
    }
    fn stores(&self) -> Result<BTreeMap<String, String>> {
        if !self.has_control() {
            return unknown();
        }
        self.live_stores()
    }
    fn busy(&self) -> Result<()> {
        // Without services there is no way back yet, and `stores` says so.
        if !self.has_control() {
            return Ok(());
        }
        self.with_services(|services| services.busy())
    }
    /// The record is held already, so no guarded entry and no program at an old path starts.
    fn hold(&mut self) -> Result<()> {
        self.with_services(|services| {
            services.busy()?;
            services.can_return()
        })
    }
    fn stop(&mut self) -> Result<()> {
        self.admitted = None;
        self.started = false;
        self.with_services(|services| services.stop())
    }
    /// The containers are written down first: `ragon-containers.service` puts them in place when the
    /// record is stable.
    fn start(&mut self, folder: &Path, _launch: &Launch) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(data) = &self.docker {
            // The service stops at the next container, now that the record refuses. The one that it is at can
            // take longer than usual, and without the list the version has not its own containers.
            let _held = self.lock_containers_for(self.lock_patience * 3)?;
            let layout = self.place.layout(self.folders);
            let id = folder.file_name().unwrap_or_default().to_string_lossy();
            // Until the end of the operation the record names the version that is left.
            let left = Record::read(&layout)?.ok_or(NOT_SET_UP)?.installed.id;
            let [folder, left] = [&*id, &left].map(|id| layout.saved(id));
            self.is_own(&folder.join(launch::KEPT))?;
            self.is_own(&left.join(launch::KEPT))?;
            launch::want(data, &layout.state, &folder, &left)?;
        }
        self.admitted = Some(self.with_services(|services| services.start(folder))?);
        self.started = true;
        Ok(())
    }
    /// The record says that every guarded entry starts the old paths, so nothing has to be admitted.
    fn start_old(&mut self) -> Result<()> {
        self.with_services(|services| services.start_stopped())?;
        self.started = true;
        Ok(())
    }
    fn healthy(&mut self) -> bool {
        self.with_services(|services| {
            Ok(self
                .present(services.layout)
                .is_some_and(|entry| services.healthy(&entry, self.started)))
        })
        .unwrap_or(false)
    }
    fn open(&mut self) {
        self.admitted = None;
        self.started = false;
        if self.own_services().is_ok() {
            stopping::open(&self.place.layout(self.folders));
        }
        // The record is stable now, so the containers of a version that came back can be put in place.
        #[cfg(target_os = "linux")]
        if self.docker.is_some() {
            launch::ask(&self.place.layout(self.folders).state);
        }
    }
    fn alert(&mut self, message: &str) {
        eprintln!("⚠️  {message}");
    }
}
