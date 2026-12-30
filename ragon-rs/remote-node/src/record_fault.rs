//! Why `remote.json` and the listener's switch, `hooks.json`, stop the native `remote setup` and
//! `remote remove`, judged before either asks the box anything (`RemoteHooksRecord.sound` in Python).
//!
//! There is no native `hooks off`. Anything the two files say about a hooks name, malformed or
//! not, is therefore a refusal: setup would write a record without it, and remove would take the
//! box away under it. Both files absent, or both sound and neither naming one, is the only "off".
//!
//! It is also the one reader of what remote access keeps on disk ([`text`], [`object`],
//! [`remote_record`], [`secret`]; `dreamference/remote/remote_record.py` in Python): absent is None,
//! usable is the content, and everything else is an error that names the file and the reason, so
//! that no caller takes it for absent.

use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use ragon_supervisor::json::{self, Value};

use crate::box_deploy::valid_dns_name;
use crate::paths::RemoteDirs;

/// The listener's switch, as `hooks on` and `hooks off` write it.
pub const SWITCH_FILE: &str = "hooks.json";
/// Maximum size of `remote.json` or `hooks.json`, read without following links.
const MAX_RECORD_BYTES: u64 = 1024 * 1024;
/// What `remote.json` holds of a hooks name: the name, and what `hooks off` needs.
const HOOKS_KEYS: [&str; 2] = ["hooks_name", "hooks_cleanup"];
/// Fields that hold text whenever they are there.
const TEXTS: [&str; 5] = ["ssh", "overlay_name", "overlay_domain", "ca_scope", "relay_name"];
const FLAGS: [&str; 2] = ["node_peer", "peer_check_pending"];

/// What the two files hold.
#[derive(Debug, Default)]
pub struct Records {
    /// `remote.json`, when it is a JSON object.
    pub record: Option<Value>,
    /// Why this version cannot use `remote.json` for the box; None also when there is none.
    pub unusable: Option<String>,
    /// What says something of a hooks name, or cannot be told.
    pub hooks: Option<String>,
}

impl Records {
    /// Reads both files. `switches` are the places where the listener looks ([`switches`]).
    pub fn read(dirs: &RemoteDirs, switches: &[PathBuf]) -> Records {
        let record_path = dirs.record();
        let (record, unusable) = match read(&record_path) {
            Ok(None) => (None, None),
            Ok(Some(Value::Object(pairs))) => {
                let record = Value::Object(pairs);
                let fault = box_fault(&record).map(|field| format!("{field} in remote.json is malformed"));
                (Some(record), fault)
            }
            Ok(Some(_)) => (None, Some(format!("remote.json is not a JSON object ({})", record_path.display()))),
            Err(why) => (None, Some(why)),
        };
        // Known only when `remote.json` was read: an unreadable one is not "missing".
        let there = record.is_some() || unusable.is_some();
        let hooks = record
            .as_ref()
            .and_then(hooks_fault)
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
            format!("{why}, and this command cannot close a hooks name. {OFF}, {REST}.")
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

/// Whether the file is a switch that reads as closed, and nothing else: no link, nothing oversized
/// or malformed. A purge that takes `remote.json` away takes such a switch with it.
pub fn closed_switch(path: &Path) -> bool {
    matches!(read(path), Ok(Some(value @ Value::Object(_))) if value.get("enabled") == Some(&Value::Bool(false)))
}

fn file_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

fn unreadable(path: &Path) -> String {
    format!("{} cannot be read ({})", file_name(path), path.display())
}

/// A regular file's text: None when there is no such file, Err when it is oversized, cannot be
/// read, or is a link to nothing.
pub fn text(path: &Path) -> Result<Option<String>, String> {
    let cannot = || unreadable(path);
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Nothing there, or a link whose target is gone.
            return if std::fs::symlink_metadata(path).is_ok() { Err(cannot()) } else { Ok(None) };
        }
        Err(_) => return Err(cannot()),
    };
    if !meta.is_file() || meta.len() > MAX_RECORD_BYTES {
        return Err(cannot());
    }
    let mut bytes = Vec::new();
    if std::fs::File::open(path)
        .and_then(|file| file.take(MAX_RECORD_BYTES + 1).read_to_end(&mut bytes))
        .is_err()
        || bytes.len() as u64 > MAX_RECORD_BYTES
    {
        return Err(cannot());
    }
    String::from_utf8(bytes).map(Some).map_err(|_| cannot())
}

fn parsed(path: &Path) -> Result<Option<Value>, String> {
    let Some(text) = text(path)? else {
        return Ok(None);
    };
    json::parse_strict_strings(&text)
        .map(Some)
        .map_err(|why| format!("{} is not JSON: {why} ({})", file_name(path), path.display()))
}

/// [`parsed`] for the commands that write the file again: a link is refused too.
fn read(path: &Path) -> Result<Option<Value>, String> {
    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(unreadable(path));
    }
    parsed(path)
}

/// A file's JSON object: None when there is no such file.
pub fn object(path: &Path) -> Result<Option<Value>, String> {
    match parsed(path)? {
        None => Ok(None),
        Some(value @ Value::Object(_)) => Ok(Some(value)),
        Some(_) => Err(format!("{} is not a JSON object ({})", file_name(path), path.display())),
    }
}

/// `remote.json` whose fields about the box and this node hold what they should: None when there is
/// none. What it says of a hooks name is not judged here ([`Records`] does).
pub fn remote_record(dirs: &RemoteDirs) -> Result<Option<Value>, String> {
    let path = dirs.record();
    let record = object(&path)?;
    match record.as_ref().and_then(box_fault) {
        Some(field) => Err(format!("{field} in {} is malformed or missing", path.display())),
        None => Ok(record),
    }
}

/// A secret without the white space around it: None when there is no such file, Err also when it
/// holds nothing.
pub fn secret(path: &Path) -> Result<Option<String>, String> {
    match text(path)? {
        None => Ok(None),
        Some(text) if text.trim().is_empty() => Err(format!("{} is empty ({})", file_name(path), path.display())),
        Some(text) => Ok(Some(text.trim().to_string())),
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

fn valid_cleanup(value: &Value) -> bool {
    let Value::Object(_) = value else {
        return false;
    };
    let non_empty = |key: &str| value.get(key).and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty());
    let active_ok = value.get("active").is_none_or(|v| matches!(v, Value::Bool(_)));
    let removed_ok = matches!(value.get("removed"), Some(Value::Object(_)));
    non_empty("name") && non_empty("marker") && active_ok && removed_ok
}

fn hooks_fault(record: &Value) -> Option<String> {
    if let Some(cleanup) = record.get("hooks_cleanup")
        && !valid_cleanup(cleanup)
    {
        return Some("hooks_cleanup in remote.json is malformed".into());
    }
    if let Some(name) = record.get("hooks_name") {
        if !name.as_str().is_some_and(|s| valid_dns_name(s.trim())) {
            return Some("hooks_name in remote.json is malformed".into());
        }
        return Some("hooks_name in remote.json is about a hooks name".into());
    }
    if record.get("hooks_cleanup").is_some() {
        return Some("hooks_cleanup in remote.json is about a hooks name".into());
    }
    None
}

fn switch_fault(path: &Path, there: bool) -> Option<String> {
    let switch = match read(path) {
        Ok(None) => return None,
        Ok(Some(Value::Object(pairs))) => Value::Object(pairs),
        Ok(Some(_)) => return Some(format!("{} is not a JSON object", path.display())),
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
        #[cfg(unix)]
        {
            std::fs::remove_file(dirs.record()).unwrap();
            std::os::unix::fs::symlink(root.join("dangling"), dirs.record()).unwrap();
            let why = Records::read(&dirs, &places).refusal().unwrap();
            assert!(why.contains("remote.json cannot be read"), "{why}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_without_the_right_to_read_it_is_not_absent() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("ragon-record-right-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("relay-secret");
        assert_eq!(secret(&path), Ok(None));
        std::fs::write(&path, "s\n").unwrap();
        assert_eq!(secret(&path), Ok(Some("s".to_string())));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            eprintln!("skipped: this account reads every file (root)");
        } else {
            let why = format!("relay-secret cannot be read ({})", path.display());
            assert_eq!((text(&path), secret(&path)), (Err(why.clone()), Err(why.clone())));
            assert_eq!(object(&path), Err(why));
        }
        let record = root.join("remote.json");
        std::fs::write(&record, r#"{"x": NaN}"#).unwrap();
        let why = object(&record).unwrap_err();
        assert!(why.contains("at byte 6") && why.contains(&record.display().to_string()), "{why}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
