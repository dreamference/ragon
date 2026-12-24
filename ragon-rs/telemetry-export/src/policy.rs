//! Whether export is allowed now, read from the files each time.

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::SystemTime;

use ragon_airgapped::{Level, Resolved, Source};
use ragon_log::telemetry::{ADMIN_POLICY_FILE, admin_policy_name};

use crate::net::Net;
use crate::settings::{self, Collector, Settings};
use crate::wire::{MOVED, addresses};

/// The state of the files a permission was read from. Another state is another permission, even if
/// it says the same: it may have been withdrawn in between.
pub type Stamp = Vec<Option<(SystemTime, u64, u64)>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Closed {
    /// The switch or the collector is gone: there is nothing to wait for.
    Off(String),
    /// Air gap, or a policy that cannot be read: export may come back.
    Held(String),
}

impl std::fmt::Display for Closed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Closed::Off(why) | Closed::Held(why)) = self;
        f.write_str(why)
    }
}

pub trait Policy: Send + Sync {
    fn read(&self) -> Result<(Settings, Stamp), Closed>;

    /// The collector's name leads elsewhere than its owner approved: `settings` count no more until
    /// they are approved again.
    fn moved(&self, _settings: &Settings) {}
}

/// Why nothing is exported while an air gap that was set on waits for an export's answer.
pub const NO_ANSWER_YET: &str =
    "the air gap is not confirmed: no telemetry export has answered yet";

const AIR_GAPPED: &str = "the machine is air-gapped";

/// Why nothing is exported although the policy files of this program's own home may say off.
const ADMINS_FILE: &str =
    "the air-gap policy that Admin wrote cannot be read; set the air gap again in Admin";

/// Why nothing is exported while only the environment says that the air gap is off. Admin shows what the
/// file says, and whoever set it there need not have asked an export.
pub const ONLY_THE_ENVIRONMENT: &str = "the air gap is on in the configuration, and \
    DREAMFERENCE_RAGON_AIRGAPPED=off does not lift it for the telemetry export";

/// The policy of the account this program runs as.
pub struct Files {
    /// The user's `config.toml`, for the switches.
    pub config: PathBuf,
    /// Where the collector's settings are.
    pub dir: PathBuf,
}

impl Files {
    pub fn of_the_user() -> Option<Files> {
        Some(Files {
            config: ragon_log::telemetry::default_config()?,
            dir: settings::default_dir()?,
        })
    }

    /// Both switches are on, or why not.
    pub fn switched_on(&self) -> Result<(), Closed> {
        // No file is the same as an empty one: what that means is for ragon_log::telemetry to say.
        let text = match std::fs::read_to_string(&self.config) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => return Err(Closed::Off("the configuration cannot be read".into())),
        };
        if text.parse::<toml::Table>().is_err() {
            return Err(Closed::Off("the configuration is not TOML".into()));
        }
        let off = |switch| Err(Closed::Off(format!("[features] {switch} is off")));
        if !ragon_log::telemetry::enabled(&text) {
            return off("telemetry");
        }
        if !ragon_log::telemetry::export_enabled(&text) {
            return off(settings::SWITCH);
        }
        Ok(())
    }

    /// Why this process does not read the air gap as on, or `None` when it does. An environment
    /// variable is named, because it beats what Admin writes.
    pub fn air_gap_is_off(&self) -> Option<String> {
        self.network_allowed().ok()?;
        Some(match ragon_airgapped::resolve(&[]).source {
            Source::Environment => format!(
                "an environment value keeps the export on: {} says off where the telemetry export \
                 runs, and it overrides this setting; remove it there, restart Ragon and set the \
                 air gap to on again",
                ragon_airgapped::ENV_VAR
            ),
            _ => "the telemetry export still reads the air gap as off".into(),
        })
    }

    /// The policy files say off, Admin's one included, whatever this process's environment says.
    pub fn files_allow_network(&self) -> bool {
        is_off(&self.resolve(None))
    }

    /// The air gap by this program's own policy files and by the one that Admin wrote, which is another one
    /// where the home folder is. The strictest counts. As everywhere, `environment` beats the files.
    fn resolve(&self, environment: Option<String>) -> Resolved {
        let own = ragon_airgapped::resolve_with(&[], environment);
        if own.source == Source::Environment || !is_off(&own) {
            return own;
        }
        self.admins()
            .filter(|admins| !is_off(admins))
            .unwrap_or(own)
    }

    /// What Admin's policy file says; `None` while Admin has named none. One that cannot be found or read
    /// counts as on.
    fn admins(&self) -> Option<Resolved> {
        let file = self.admins_file()?;
        let text = if admin_policy_name(&file).is_some() {
            ragon_airgapped::read_file(&file).unwrap_or_else(|| Err("it is gone".into()))
        } else {
            Err("its name cannot be read".into())
        };
        Some(ragon_airgapped::resolve_read(None, None, &[(file, text)]))
    }

    /// The file that Admin named, or an empty path where the name cannot be read.
    fn admins_file(&self) -> Option<PathBuf> {
        match std::fs::read_to_string(self.dir.join(ADMIN_POLICY_FILE)) {
            Ok(name) => Some(PathBuf::from(name)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(PathBuf::new()),
        }
    }

    /// Names this program's own policy file as Admin's, for `enable`, which Admin runs in its own home. Not
    /// in place of another name: only a change of the air gap says that another file counts from now on. And
    /// not a file that is not there: Admin has never set the air gap then, and names it when it does.
    pub fn name_admins_file(&self) -> Result<(), String> {
        let own = ragon_airgapped::user_config_file().unwrap_or_default();
        if self.admins_file().is_some() || ragon_airgapped::read_file(&own).is_none() {
            return Ok(());
        }
        let name =
            admin_policy_name(&own).ok_or("the policy file's path cannot be written down")?;
        settings::replace(&self.dir, ADMIN_POLICY_FILE, name).map_err(|e| e.to_string())
    }

    /// The admin's air gap was set off again without Admin, as in the terminal: these files say off, and
    /// so does the one that the open question names. This program may have another home folder than Admin.
    pub fn set_off_since_asked(&self) -> bool {
        let Ok(asked) = std::fs::read_to_string(self.dir.join(settings::UNANSWERED_FILE)) else {
            return false;
        };
        let file = PathBuf::from(asked);
        // One that is gone was not set off by anybody.
        ragon_airgapped::read_file(&file)
            .is_some_and(|text| is_off(&ragon_airgapped::resolve_read(None, None, &[(file, text)])))
            && self.files_allow_network()
    }

    /// The air gap is off, and nothing about it was unclear.
    pub fn network_allowed(&self) -> Result<(), Closed> {
        self.network_allowed_in(std::env::var(ragon_airgapped::ENV_VAR).ok())
    }

    fn network_allowed_in(&self, environment: Option<String>) -> Result<(), Closed> {
        let resolved = self.resolve(environment);
        if self
            .admins_file()
            .is_some_and(|file| resolved.source == Source::ConfigFile(file))
            && !resolved.invalid.is_empty()
        {
            return Err(Closed::Held(ADMINS_FILE.into()));
        }
        if resolved.level != Level::Off {
            return Err(Closed::Held(AIR_GAPPED.into()));
        }
        if !resolved.invalid.is_empty() {
            return Err(Closed::Held("the air-gap policy cannot be read".into()));
        }
        Ok(())
    }

    /// Beside [`Files::network_allowed`]: no air gap that was set on still waits for an export's answer or was
    /// refused, and the policy files say off themselves.
    fn nothing_else_holds(&self) -> Result<(), Closed> {
        if let Some(why) = settings::not_confirmed(&self.dir) {
            return Err(Closed::Held(format!("the air gap is not confirmed: {why}")));
        }
        if settings::unanswered(&self.dir) {
            return Err(Closed::Held(NO_ANSWER_YET.into()));
        }
        if !self.files_allow_network() {
            // Without such a variable the files have changed since they were read above.
            let overridden = ragon_airgapped::resolve(&[]).source == Source::Environment;
            let why = if overridden {
                ONLY_THE_ENVIRONMENT
            } else {
                AIR_GAPPED
            };
            return Err(Closed::Held(why.into()));
        }
        Ok(())
    }

    /// What the collector's name stands for, for `enable`: the only lookup outside an export that runs, and
    /// under the same rules. `environment` is what `DREAMFERENCE_RAGON_AIRGAPPED` says.
    pub fn look_up(
        &self,
        net: &dyn Net,
        collector: &Collector,
        environment: Option<String>,
    ) -> Result<Vec<IpAddr>, String> {
        self.network_allowed_in(environment)
            .and_then(|()| self.nothing_else_holds())
            .map_err(|e| e.to_string())?;
        addresses(net, collector).map_err(|e| e.to_string())
    }

    fn stamp(&self) -> Stamp {
        let cwd = std::env::current_dir().unwrap_or_default();
        let mut files = ragon_airgapped::config_files(&cwd);
        files.push(self.config.clone());
        files.push(self.dir.join(settings::FILE));
        files.push(self.dir.join(ADMIN_POLICY_FILE));
        files.extend(self.admins_file());
        files
            .iter()
            .map(|file| {
                let meta = std::fs::metadata(file).ok()?;
                #[cfg(unix)]
                let id = std::os::unix::fs::MetadataExt::ino(&meta);
                #[cfg(not(unix))]
                let id = 0;
                Some((meta.modified().ok()?, meta.len(), id))
            })
            .collect()
    }
}

/// Off, and nothing about it was unclear.
fn is_off(resolved: &Resolved) -> bool {
    resolved.level == Level::Off && resolved.invalid.is_empty()
}

impl Policy for Files {
    fn read(&self) -> Result<(Settings, Stamp), Closed> {
        // Before the files, so that a change while they are read shows at the next reading.
        let stamp = self.stamp();
        self.switched_on()?;
        self.network_allowed()?;
        let settings = Settings::read(&self.dir).map_err(Closed::Off)?;
        self.nothing_else_holds()?;
        match std::fs::read_to_string(self.dir.join(settings::MOVED_FILE)) {
            Ok(approval) if approval != settings.approval => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(Closed::Held(MOVED.into())),
        }
        Ok((settings, stamp))
    }

    fn moved(&self, settings: &Settings) {
        // If this fails, the next export asks the resolver again and refuses again.
        let _ = settings::replace(&self.dir, settings::MOVED_FILE, &settings.approval);
    }
}
