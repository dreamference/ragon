//! The real machine under the transaction, for `ragon` and for `ragon-rescue`.
//!
//! `ragon-rescue` runs without the launcher, at boot as root or SYSTEM, and so without a user's home.
//! The set-up therefore writes down beside the record where the installation is and whose switch counts
//! ([`Place`]). What is still missing refuses: see [`MISSING`].

use crate::boot::{self, Job, Tool};
#[cfg(target_os = "linux")]
use crate::containers;
#[cfg(unix)]
use crate::entries::Entries;
#[cfg(unix)]
use crate::launchd::Services;
#[cfg(windows)]
use crate::services::Entries;
#[cfg(target_os = "linux")]
use crate::units::{UnitFolder, Units, account_of};
use crate::{Folders, Host, Installed, Launch, Layout, RECORD, Result, fence, files, os};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

/// What the set-up needs on a real machine and this version does not have (§7 of the spec). An
/// update through the record is named where a node's update stops on a machine that is set up.
pub const MISSING: &str = if cfg!(windows) {
    "an update through the record"
} else if cfg!(target_os = "linux") {
    "guarded containers"
} else {
    "old paths that nothing but the undo opens again"
};
/// Why a rollback goes no further than its checks.
pub const NOT_YET: &str = "This version cannot check yet which services and data a rollback would touch, so it does not go back. Nothing was changed.";

pub(crate) const PLACE: &str = "place.json";
#[cfg(unix)]
const NO_GUARDS: &str = "It is not known where the services of this machine are defined.";

const PLACE_FORMAT: u32 = 1;
/// No real configuration file comes near this.
const MAX_CONFIG: u64 = 1 << 20;
/// Where the configuration file is in the home folder of its user.
#[cfg(unix)]
const CONFIG: &str = ".config/dreamference/config.toml";

/// Where one installation is, and the configuration file with its owner's switch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    format: u32,
    pub installed: Installed,
    pub config: Option<PathBuf>,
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

    /// The installation whose generation holds the program `own`.
    pub fn of_generation(folders: &Folders, own: &Path) -> Result<Option<Self>> {
        for state in folders.installations(PLACE)? {
            let place = Self::read(&state)?;
            // <generations>/<generation>/client/ragon
            if own.ancestors().nth(3) == Some(&place.layout(folders).generations) {
                return Ok(Some(place));
            }
        }
        Ok(None)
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
}

/// The service manager of Windows, or a stand-in.
#[cfg(windows)]
pub trait Services {
    fn all(&self) -> Result<Vec<Service>>;
    /// Change the command line and nothing else. Returns only when that survives loss of power.
    fn set(&self, name: &str, command: &str) -> Result<()>;
}

/// This machine, as far as this version knows it. The engine asks for [`Host::stores`] and
/// [`Host::guards`] before every rollback. On Linux and on Windows one of them refuses, so nothing that
/// would change the machine is reached.
pub struct Machine<'a> {
    pub folders: &'a Folders,
    pub place: &'a Place,
    /// Whether nobody but an administrator can change a folder.
    pub trusted: fn(&Path) -> Result<()>,
    /// Where launchd finds its definitions. Empty on Linux.
    pub entries: Vec<PathBuf>,
    /// Where systemd finds its units. Counts only without `entries`.
    #[cfg(target_os = "linux")]
    pub units: Vec<UnitFolder>,
    /// Docker's own folder. `None`: no node, or no Docker, so nothing that Docker could start.
    #[cfg(target_os = "linux")]
    pub docker: Option<PathBuf>,
    #[cfg(windows)]
    pub services: &'a dyn Services,
    /// `systemctl`, `launchctl` or `schtasks`.
    pub tool: Tool,
    /// How long a service may take to stop, and a version to answer.
    #[cfg(unix)]
    pub patience: Duration,
    /// The version under test may start for as long as this is open.
    #[cfg(unix)]
    pub admitted: Option<fs::File>,
}

impl<'a> Machine<'a> {
    pub fn new(folders: &'a Folders, place: &'a Place) -> Self {
        Self {
            folders,
            place,
            trusted: os::only_administrators_write,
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
            #[cfg(windows)]
            services: &os::ServiceManager,
            tool: boot::tool,
            #[cfg(unix)]
            patience: Duration::from_secs(600),
            #[cfg(unix)]
            admitted: None,
        }
    }

    fn with_job<T>(&self, work: impl FnOnce(&Job) -> Result<T>) -> Result<T> {
        #[cfg(target_os = "linux")]
        if self.has_units() {
            return work(&Job {
                name: boot::UNIT,
                rescue: &self.folders.rescue(),
                folder: self.units.first().map(|folder| &folder.drop_ins),
                tool: self.tool,
            });
        }
        work(&Job {
            name: boot::NAME,
            rescue: &self.folders.rescue(),
            #[cfg(unix)]
            folder: self.entries.first(),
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

    /// No container starts without asking the record. This version changes no restart policy.
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            clippy::unused_self,
            clippy::unnecessary_wraps,
            reason = "only Linux has containers"
        )
    )]
    fn containers(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(data) = &self.docker {
            containers::check(data)?;
        }
        Ok(())
    }

    fn starts(&self, what: Starts) -> Result<()> {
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
        let entries = Entries {
            layout: &self.place.layout(self.folders),
            rescue: &self.folders.rescue(),
            services: self.services,
        };
        match what {
            Starts::Check => entries.check(),
            Starts::Guard => entries.guard(),
            Starts::Restore => entries.restore(),
            Starts::Verify => entries.verify(),
        }
    }
}

#[cfg(unix)]
impl Machine<'_> {
    /// Work with the services, where launchd starts them: this version cannot stop and start those of
    /// systemd yet.
    fn with_services<T>(&self, work: impl FnOnce(&Services) -> Result<T>) -> Result<T> {
        if self.entries.is_empty() {
            return unknown();
        }
        let layout = &self.place.layout(self.folders);
        work(&Services {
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

    /// The data of the user, and of the accounts of the services.
    fn live_stores(&self) -> Result<BTreeMap<String, String>> {
        let config = self.place.config.as_deref();
        let home = config
            .filter(|path| path.ends_with(CONFIG))
            .and_then(|path| path.ancestors().nth(Path::new(CONFIG).iter().count()))
            .ok_or("It is not known where the data of this installation is.")?;
        let mut homes = vec![home.to_path_buf()];
        let layout = &self.place.layout(self.folders);
        let entries = Entries {
            layout,
            rescue: &self.folders.rescue(),
            folders: &self.entries,
        };
        let (of_services, images) = entries.data()?;
        homes.extend(of_services);
        crate::stores::live(&homes, &images)
    }

    /// The generation whose services run: the admitted one, or that of the record.
    fn present(&self, layout: &Layout) -> Option<PathBuf> {
        if self.admitted.is_some() {
            return crate::launchd::admitted(layout);
        }
        let record = crate::Record::read(layout).ok()??;
        Some(layout.generation(&record.installed.id))
    }
}

fn unknown<T>() -> Result<T> {
    Err(NOT_YET.into())
}

impl Host for Machine<'_> {
    fn free_space(&self, path: &Path) -> io::Result<(String, u64)> {
        Ok((path.display().to_string(), os::free_bytes(path)?))
    }
    #[cfg(unix)]
    fn services(&self) -> Vec<String> {
        self.with_services(|services| services.loaded())
            .unwrap_or_default()
    }
    #[cfg(windows)]
    fn services(&self) -> Vec<String> {
        Vec::new()
    }
    /// Where it cannot be told, it may.
    #[cfg(unix)]
    fn model_loads(&self, _launch: &Launch) -> bool {
        self.with_services(|services| services.model())
            .unwrap_or(true)
    }
    #[cfg(windows)]
    fn model_loads(&self, _launch: &Launch) -> bool {
        true
    }
    fn needs_administrator(&self) -> bool {
        true
    }
    fn guards(&self) -> Result<()> {
        self.starts(Starts::Verify)?;
        self.with_job(|job| job.verify())?;
        #[cfg(unix)]
        self.containers()?;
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
        self.starts(Starts::Check)?;
        #[cfg(unix)]
        self.containers()?;
        self.boot()?;
        fence::check(&self.place.layout(self.folders)).map_err(|why| {
            format!("Update rollback cannot be set up here: {why}. Nothing was changed.")
        })
    }
    fn prepare_rescue(&mut self, layout: &Layout) -> Result<()> {
        // Whoever can write here decides what runs at boot with every right.
        for folder in [
            &self.folders.state,
            &self.folders.generations,
            &layout.state,
            &layout.generations,
        ] {
            os::close_folder(folder).map_err(|error| files::at(folder, error))?;
            (self.trusted)(folder)?;
        }
        let to = self.folders.rescue();
        // The client's own copy: signed with the release, and checked by whoever installed it.
        let client = self.place.installed.client.as_ref();
        let from = client.ok_or("no client is installed, so there is no ragon-rescue to use")?;
        let from = from.join(to.file_name().unwrap_or_default());
        let bytes = fs::read(&from).map_err(|error| files::at(&from, error))?;
        files::install_program(&to, &bytes).map_err(|error| files::at(&to, error))?;
        self.place.write(&layout.state)
    }
    fn guard_starts(&mut self, on: bool) -> Result<()> {
        if on {
            // The guards first: they refuse before they change anything.
            self.starts(Starts::Guard)?;
            return self.with_job(|job| job.enable());
        }
        self.starts(Starts::Restore)?;
        self.remove_job()
    }
    fn fence(&mut self, layout: &Layout, on: bool) -> Result<()> {
        fence::set(layout, os::FENCE, on)
    }
    fn fenced(&self, layout: &Layout) -> Result<()> {
        fence::verify(layout, os::FENCE)
    }
    fn now(&self) -> Option<u64> {
        None
    }
    fn boot(&self) -> Result<String> {
        os::boot().map_err(|error| format!("this boot has no name: {error}"))
    }
    /// Not looked up: `false` would name an image as missing. The refusal comes from `stores`.
    fn image_present(&self, _id: &str) -> bool {
        true
    }
    #[cfg(unix)]
    fn stores(&self) -> Result<BTreeMap<String, String>> {
        if self.entries.is_empty() {
            return unknown();
        }
        self.live_stores()
    }
    #[cfg(unix)]
    fn busy(&self) -> Result<()> {
        // Without services there is no way back yet, and `stores` says so.
        if self.entries.is_empty() {
            return Ok(());
        }
        self.with_services(|services| services.busy())
    }
    /// The record is held already, so no guarded entry and no program at an old path starts.
    #[cfg(unix)]
    fn hold(&mut self) -> Result<()> {
        self.with_services(|services| {
            services.busy()?;
            services.can_return()
        })
    }
    #[cfg(unix)]
    fn stop(&mut self) -> Result<()> {
        self.admitted = None;
        self.with_services(|services| services.stop())
    }
    #[cfg(unix)]
    fn start(&mut self, folder: &Path, _launch: &Launch) -> Result<()> {
        self.admitted = Some(self.with_services(|services| services.start(folder))?);
        Ok(())
    }
    #[cfg(unix)]
    fn healthy(&mut self) -> bool {
        let started = self.admitted.is_some();
        self.with_services(|services| {
            Ok(self
                .present(services.layout)
                .is_some_and(|folder| services.healthy(&folder, started)))
        })
        .unwrap_or(false)
    }
    #[cfg(unix)]
    fn open(&mut self) {
        self.admitted = None;
        let _ = self.with_services(|services| {
            services.open();
            Ok(())
        });
    }
    #[cfg(windows)]
    fn stores(&self) -> Result<BTreeMap<String, String>> {
        unknown()
    }
    #[cfg(windows)]
    fn hold(&mut self) -> Result<()> {
        unknown()
    }
    #[cfg(windows)]
    fn stop(&mut self) -> Result<()> {
        unknown()
    }
    #[cfg(windows)]
    fn start(&mut self, _folder: &Path, _launch: &Launch) -> Result<()> {
        unknown()
    }
    #[cfg(windows)]
    fn healthy(&mut self) -> bool {
        false
    }
    #[cfg(windows)]
    fn open(&mut self) {}
    fn alert(&mut self, message: &str) {
        eprintln!("⚠️  {message}");
    }
}
