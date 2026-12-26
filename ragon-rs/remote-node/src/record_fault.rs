//! Why `remote.json` and the listener's switch, `hooks.json`, stop the native `remote setup` and
//! `remote remove`, judged before either asks the box anything (`RemoteHooksRecord.sound` in Python).
//!
//! There is no native `hooks off`. Anything the two files say about a hooks name, odd or not, is
//! therefore a refusal: setup would write a record without it, and remove would take the box away
//! under it. Both files absent, or both sound and neither naming one, is the only "off".

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ragon_supervisor::json::{self, Value};

use crate::box_deploy::valid_dns_name;
use crate::paths::RemoteDirs;

/// The listener's switch, as `hooks on` and `hooks off` write it.
pub const SWITCH_FILE: &str = "hooks.json";
/// What `remote.json` holds of a hooks name: the name, and what `hooks off` needs.
const HOOKS_KEYS: [&str; 2] = ["hooks_name", "hooks_cleanup"];
/// Fields that hold text whenever they are there.
const TEXTS: [&str; 5] = ["ssh", "overlay_name", "overlay_domain", "ca_scope", "relay_name"];
const FLAGS: [&str; 2] = ["node_peer", "peer_check_pending"];

/// What the two files hold.
#[derive(Debug, Default)]
pub struct Records {
    /// `remote.json`, as far as it is JSON.
    pub record: Option<Value>,
    /// Why this version cannot use `remote.json` for the box; None also when there is none.
    pub unusable: Option<String>,
    /// What says something of a hooks name, or cannot be told.
    pub hooks: Option<String>,
}

impl Records {
    /// Reads both files. `switches` are the places where the listener looks ([`switches`]).
    pub fn read(dirs: &RemoteDirs, switches: &[PathBuf]) -> Records {
        let (record, unusable) = match read(&dirs.record()) {
            Ok(None) => (None, None),
            Ok(Some(record)) => {
                let fault = box_fault(&record).map(|field| format!("{field} in remote.json is malformed"));
                (Some(record), fault)
            }
            Err(why) => (None, Some(why)),
        };
        // Known only when `remote.json` was read: an unreadable one is not "missing".
        let there = record.is_some() || unusable.is_some();
        let hooks = record
            .as_ref()
            .and_then(|r| HOOKS_KEYS.iter().find(|key| r.get(key).is_some()))
            .map(|key| format!("{key} in remote.json is about a hooks name"))
            .or_else(|| switches.iter().find_map(|path| switch_fault(path, there)));
        Records { record, unusable, hooks }
    }

    /// Whether `remote.json` has what puts a hooks name's DNS records back.
    pub fn names_hooks(&self) -> bool {
        self.record.as_ref().is_some_and(|r| HOOKS_KEYS.iter().any(|key| r.get(key).is_some()))
    }

    /// The refusal of a command that changes nothing over such files, with the way out.
    pub fn refusal(&self) -> Option<String> {
        const REST: &str = "or, to give remote access up, run `ragon node remote remove --purge`, which names what it leaves";
        const OFF: &str = "Nothing was changed. Run `ragon-admin remote hooks off` where the hooks name was opened";
        if let Some(why) = &self.unusable {
            return Some(format!("{why}. Nothing was changed. Restore the file from a copy, {REST}."));
        }
        let why = self.hooks.as_ref()?;
        Some(if self.names_hooks() {
            format!("{why}, and this command cannot close one. {OFF}, {REST}.")
        } else {
            format!("{why}. {OFF}. If there is none any more, check its DNS records and the box by hand, then delete that file.")
        })
    }
}

/// Where the listener's switch may be: beside `remote.json`, and in the user's own folder, which is
/// where the listener reads it (`ragon chat`); on Linux and macOS these are one.
pub fn switches(dirs: &RemoteDirs, windows: bool, var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut found = vec![dirs.state.join(SWITCH_FILE)];
    for name in ["USERPROFILE", "HOME"].iter().filter(|_| windows) {
        if let Some(home) = var(name).filter(|home| !home.is_empty()) {
            let path = RemoteDirs::unix(Path::new(&home)).state.join(SWITCH_FILE);
            if !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// A file's JSON: None when there is no such file, Err when it is there and cannot be read.
fn read(path: &Path) -> Result<Option<Value>, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match std::fs::read_to_string(path) {
        Ok(text) => json::parse(&text).map(Some).map_err(|_| format!("{name} is not JSON ({})", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(format!("{name} cannot be read ({})", path.display())),
    }
}

/// The field of `remote.json` that setup or remove cannot go by.
fn box_fault(record: &Value) -> Option<&'static str> {
    let named = |value: Option<&Value>| value.and_then(Value::as_str).is_some_and(|name| valid_dns_name(name.trim()));
    if !named(record.get("dns_name")) {
        return Some("dns_name");
    }
    let odd = |key: &&'static str, sound: fn(&Value) -> bool| record.get(key).is_some_and(|value| !sound(value));
    TEXTS
        .iter()
        .find(|key| odd(key, |value| matches!(value, Value::String(_))))
        .or_else(|| FLAGS.iter().find(|key| odd(key, |value| matches!(value, Value::Bool(_)))))
        .copied()
}

fn switch_fault(path: &Path, there: bool) -> Option<String> {
    let switch = match read(path) {
        Ok(None) => return None,
        Ok(Some(switch)) => switch,
        Err(why) => return Some(why),
    };
    let file = path.display();
    match switch.get("enabled") {
        Some(Value::Bool(false)) if there => None,
        Some(Value::Bool(false)) => Some(format!("{file} is there and remote.json is missing")),
        Some(Value::Bool(true)) => Some(format!("{file} says that a hooks name is open")),
        _ => Some(format!("enabled in {file} is malformed")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_looked_for_where_the_listener_reads_it() {
        let var = |name: &str| match name {
            "USERPROFILE" => Some(OsString::from("/users/one")),
            "HOME" => Some(OsString::new()),
            _ => None,
        };
        let dirs = RemoteDirs::windows(Path::new("/node"));
        let home = Path::new("/users/one/.config/dreamference/remote/hooks.json");
        assert_eq!(switches(&dirs, true, var), [dirs.state.join("hooks.json"), home.to_path_buf()]);
        let dirs = RemoteDirs::unix(Path::new("/users/one"));
        assert_eq!(switches(&dirs, false, var), [home.to_path_buf()]);
        assert_eq!(switches(&dirs, true, var), [home.to_path_buf()], "one place is judged once");
    }

    #[test]
    fn a_switch_in_the_users_own_folder_counts_too() {
        let root = std::env::temp_dir().join(format!("ragon-record-fault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dirs = RemoteDirs::windows(&root);
        std::fs::create_dir_all(&dirs.state).unwrap();
        std::fs::write(dirs.record(), r#"{"dns_name": "remote.example.org"}"#).unwrap();
        let switch = root.join(SWITCH_FILE);
        let places = [dirs.state.join(SWITCH_FILE), switch.clone()];
        assert!(Records::read(&dirs, &places).refusal().is_none());
        std::fs::write(&switch, r#"{"enabled": true}"#).unwrap();
        assert!(Records::read(&dirs, &places).refusal().unwrap().contains("hooks name is open"));
        std::fs::write(&switch, r#"{"enabled": false}"#).unwrap();
        assert!(Records::read(&dirs, &places).refusal().is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
