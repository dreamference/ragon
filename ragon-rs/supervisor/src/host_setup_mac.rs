//! What a Mac node needs of its Mac, for `ragon server setup` (`host_setup.rs`): the power settings on
//! mains ([`crate::macos_power`]), changed after a yes. The GPU's memory limit and the power source are
//! only said: Ragon never changes them (specs/DREAMFERENCE_MAC_NODE.md §4).
//!
//! `run` runs `pmset` and `sysctl`; a test and a readings file answer in their place.

#[cfg(unix)]
use crate::held_folder::Folder;
use crate::host_setup::{Node, Row, Setting, State};
use crate::json::Value;
use crate::macos_power::{self as power, NODE_SETTINGS, PowerSource};

pub struct MacNode<R> {
    pub run: R,
    /// The node's state folder, where the old values are kept; or why there is none.
    #[cfg(unix)]
    pub folder: Result<Folder, String>,
    /// Who writes the record: root.
    #[cfg(unix)]
    pub writer: u32,
    pub no_rights: Option<String>,
    pub command: String,
}

fn named(key: &str) -> String {
    let what = match key {
        "sleep" => "sleep on mains power, in minutes, 0 is never",
        "autorestart" => "start again after a power cut",
        "womp" => "wake for network access",
        _ => "power",
    };
    format!("{what} (pmset {key})")
}

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(ToString::to_string).collect()
}

impl<R: FnMut(&str, &[String]) -> Result<String, String>> MacNode<R> {
    fn values(&mut self) -> Result<Vec<(String, String)>, String> {
        let values = power::parse_custom_ac(&(self.run)("pmset", &words(&["-g", "custom"]))?);
        if values.is_empty() { Err("pmset named no settings for mains power".into()) } else { Ok(values) }
    }
}

impl<R: FnMut(&str, &[String]) -> Result<String, String>> Node for MacNode<R> {
    fn look(&mut self) -> Vec<Setting> {
        let setting = |id: &str, name: String, now: &str, state| Setting { id: id.into(), name, now: now.into(), state };
        let mut all = Vec::new();
        match self.values() {
            Err(why) => all.push(setting("power", "power settings".into(), "", State::Missing(format!("could not be read: {why}")))),
            Ok(values) => {
                for (key, wanted) in NODE_SETTINGS {
                    all.push(match values.iter().find(|(found, _)| found == key) {
                        // A laptop has no `autorestart`.
                        None => setting(key, named(key), "this Mac does not have it", State::Note),
                        Some((_, now)) if now == wanted => setting(key, named(key), now, State::Right),
                        Some((_, now)) => setting(key, named(key), now, State::Change(wanted.into())),
                    });
                }
            }
        }
        let limit = (self.run)("sysctl", &words(&["-n", "iogpu.wired_limit_mb"])).unwrap_or_default();
        let limit = match limit.trim() {
            "0" => "macOS's default".to_string(),
            set if !set.is_empty() && set.bytes().all(|b| b.is_ascii_digit()) => format!("set by hand to {set} MB"),
            _ => "could not be read".into(),
        };
        all.push(setting("gpu-limit", "memory limit of the GPU".into(), &format!("{limit}; Ragon reads it and never changes it"), State::Note));
        let source = (self.run)("pmset", &words(&["-g", "batt"])).map_or(PowerSource::Unknown, |text| power::parse_batt(&text));
        if source == PowerSource::Battery {
            all.push(setting("source", "power source".into(), "battery; the node serves while it is on mains power", State::Note));
        }
        all
    }

    fn read(&mut self, id: &str) -> Result<Option<String>, String> {
        Ok(self.values()?.into_iter().find(|(key, _)| key == id).map(|(_, value)| value))
    }

    fn write(&mut self, id: &str, value: &str) -> Result<(), String> {
        (self.run)("pmset", &words(&["-c", id, value])).map(|_| ())
    }

    #[cfg(unix)]
    fn record(&mut self) -> Result<Vec<Row>, String> {
        let folder = self.folder.as_ref().map_err(String::clone)?;
        let saved = power::read_saved(folder, self.writer).map_err(|e| e.to_string())?.unwrap_or_default();
        let row = |(key, before): (String, String)| {
            let (_, after) = NODE_SETTINGS.into_iter().find(|(name, _)| *name == key)?;
            Some(Row { name: named(&key), id: key, before, after: after.into(), pending: false })
        };
        Ok(saved.into_iter().filter_map(row).collect())
    }

    #[cfg(unix)]
    fn keep(&mut self, rows: &[Row]) -> Result<(), String> {
        let folder = self.folder.as_ref().map_err(String::clone)?;
        let values: Vec<_> = rows.iter().map(|row| (row.id.clone(), row.before.clone())).collect();
        power::write_saved(folder, &values)
    }

    #[cfg(not(unix))]
    fn record(&mut self) -> Result<Vec<Row>, String> {
        Err(ONLY_READ.into())
    }

    #[cfg(not(unix))]
    fn keep(&mut self, _: &[Row]) -> Result<(), String> {
        Err(ONLY_READ.into())
    }

    fn no_rights(&mut self) -> Option<String> {
        #[cfg(unix)]
        return self.no_rights.clone().or_else(|| self.folder.as_ref().err().cloned());
        #[cfg(not(unix))]
        Some(ONLY_READ.into())
    }

    fn restore_needs_elevation(&self) -> Option<String> {
        self.no_rights.as_ref().map(|_| format!("this needs administrator rights: run {} with --restore", self.command))
    }

    fn command(&self) -> String {
        self.command.clone()
    }
}

/// A Mac described by a file: `pmset_custom`, `pmset_batt` and `gpu_limit_mb` as the Mac says them.
pub fn from_file(all: &Value) -> impl Node + use<> {
    let said = |key: &str| all.get(key).and_then(Value::as_str).map(String::from).ok_or(format!("the file has no {key}"));
    let (custom, batt, limit) = (said("pmset_custom"), said("pmset_batt"), said("gpu_limit_mb"));
    MacNode {
        run: move |program: &str, args: &[String]| match (program, args.last().map(String::as_str)) {
            ("pmset", Some("custom")) => custom.clone(),
            ("pmset", Some("batt")) => batt.clone(),
            ("sysctl", _) => limit.clone(),
            _ => Err(ONLY_READ.into()),
        },
        #[cfg(unix)]
        folder: Err(ONLY_READ.into()),
        #[cfg(unix)]
        writer: 0,
        no_rights: None,
        command: COMMAND.into(),
    }
}

const ONLY_READ: &str = "these are the readings of a file";
const COMMAND: &str = "`sudo ragon server setup`";

#[cfg(target_os = "macos")]
pub fn this_mac() -> impl Node {
    let run = |program: &str, args: &[String]| {
        let out = ragon_safegit::programs::given(program).and_then(|mut command| command.args(args).output()).map_err(|e| format!("{program}: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(format!("{program}: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    };
    let state = crate::cli::default_state_dir();
    let command = std::env::current_exe().map_or(COMMAND.into(), |exe| format!("`sudo {} server setup`", exe.display()));
    MacNode {
        run,
        folder: Folder::open(&state).map_err(|e| format!("the node's folder {} cannot be opened: {e}", state.display())),
        writer: 0,
        no_rights: (!crate::cli::is_root()).then(|| format!("this needs administrator rights: {command}")),
        command,
    }
}
