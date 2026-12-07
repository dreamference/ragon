//! Desk tasks from a phone bridge (specs/DREAMFERENCE_RAGON_DESK_WORK.md DK-7, row DW6).
//!
//! A phone's `/desk <task>` starts a thread with the prompt [`PROMPT`] that works in one folder the
//! user chose on this machine (`desk_folder` in the `[chat]` table of the user's configuration).
//! The phone never names that folder: the policy writes it on `thread/start`, on every resume and
//! fork, and this module is the only place that decides whether it may be used. It fails closed:
//! nothing chosen, a folder that is missing, the filesystem root, the home folder, the Ask folders'
//! root or anything holding or inside the node's own state, and no thread runs.
//!
//! The thread is recorded here, with its folder, when `thread/start` answers. A file of that folder
//! reaches the phone only through [`file_of`], which is DW2's send check (a bare name, no link, no
//! hidden file, directly inside the folder, one open), and only while the thread's folder is still
//! the chosen one. The bridge still asks the user before every file it sends.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Map;
use serde_json::Value;

/// The prompt name a bridge starts a desk thread with. Its text is `chat-work`'s (the default
/// prompt for Work from a phone); only where the thread works differs.
pub const PROMPT: &str = "desk-work";
/// The prompt whose composed text a desk thread uses.
pub const PROMPT_TEXT: &str = "chat-work";

/// The one sentence for every refusal that comes from the folder not being usable.
pub const NO_FOLDER: &str = "No desk folder is chosen on the primary, so desk work from the phone is off. Set `desk_folder` in the `[chat]` table of the configuration there.";
const BAD_FOLDER: &str = "The desk folder chosen on the primary cannot be used (it must be an existing folder that is not the home folder, the root, or Ragon's own folders), so desk work from the phone is off.";

/// The most one file sent back may hold, as DW2's send verbs: the largest messenger limit is lower.
pub const MAX_FILE_BYTES: usize = 50 * 1024 * 1024;

static RECORD: Mutex<()> = Mutex::new(());

fn record_file(codex_home: &Path) -> PathBuf {
    codex_home.join("desk-phone").join("threads.json")
}

/// The user's home folder, from the configuration file's place (`<home>/.config/dreamference/
/// config.toml`) and from the environment: a folder equal to either is refused.
fn homes(user_config: Option<&Path>) -> Vec<PathBuf> {
    let mut homes = Vec::new();
    if let Some(home) = user_config.and_then(|file| Some(file.parent()?.parent()?.parent()?.to_path_buf())) {
        homes.extend(home.canonicalize().ok());
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from) {
        homes.extend(home.canonicalize().ok());
    }
    homes
}

/// The folder desk tasks run in: the configured one, checked now, canonical. An error is the
/// sentence a phone gets. Never a fallback to another folder.
pub fn chosen_folder(configured: Option<&str>, codex_home: &Path, user_config: Option<&Path>) -> Result<PathBuf, String> {
    let configured = configured.map(str::trim).filter(|f| !f.is_empty()).ok_or_else(|| NO_FOLDER.to_string())?;
    let path = Path::new(configured);
    if !path.is_absolute() {
        return Err(BAD_FOLDER.to_string());
    }
    let folder = path.canonicalize().map_err(|_| BAD_FOLDER.to_string())?;
    if !folder.is_dir() || folder.parent().is_none() {
        return Err(BAD_FOLDER.to_string());
    }
    // Not the home folder, nor a folder that holds it (`/home`), nor the folder the user's
    // configuration lives in or any folder holding or inside it: the choices (this one, the air-gap
    // level) must stay out of the agent's reach, as `~/.config/dreamference` is.
    let mut guarded: Vec<PathBuf> = user_config.and_then(Path::parent).map(Path::to_path_buf).into_iter().collect();
    for home in homes(user_config) {
        if home.starts_with(&folder) {
            return Err(BAD_FOLDER.to_string());
        }
        guarded.push(home.join(".config").join("dreamference"));
    }
    for place in guarded {
        let place = place.canonicalize().unwrap_or(place);
        if folder.starts_with(&place) || place.starts_with(&folder) {
            return Err(BAD_FOLDER.to_string());
        }
    }
    // Neither Ragon's own state (inside it, or holding it) nor the Ask folders: a desk thread must
    // never be pointed at the place the node keeps its keys, records and other threads' folders.
    let state = codex_home.canonicalize().unwrap_or_else(|_| codex_home.to_path_buf());
    if folder.starts_with(&state) || state.starts_with(&folder) {
        return Err(BAD_FOLDER.to_string());
    }
    Ok(folder)
}

fn load(codex_home: &Path) -> Map<String, Value> {
    std::fs::read_to_string(record_file(codex_home))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

/// Records that `thread` is a desk thread working in `folder`.
pub fn record_thread(codex_home: &Path, thread: &str, folder: &Path) -> std::io::Result<()> {
    if !crate::ask::valid_thread_id(thread) {
        return Err(std::io::Error::other("not a thread id"));
    }
    let _held = RECORD.lock().unwrap_or_else(|p| p.into_inner());
    let mut record = load(codex_home);
    record.insert(thread.to_string(), Value::String(folder.to_string_lossy().into_owned()));
    crate::auth::write_private(&record_file(codex_home), &format!("{}\n", Value::Object(record)))
}

/// The folder of a desk thread: only when the thread was recorded and its folder is the chosen
/// folder now. A thread recorded under another folder, or a folder no longer usable, is no desk
/// thread here, so it is neither resumed by a phone nor served.
pub fn folder_of(codex_home: &Path, thread: &str, configured: Option<&str>, user_config: Option<&Path>) -> Option<PathBuf> {
    if !crate::ask::valid_thread_id(thread) {
        return None;
    }
    let recorded = load(codex_home).get(thread)?.as_str().map(PathBuf::from)?;
    let chosen = chosen_folder(configured, codex_home, user_config).ok()?;
    (recorded.canonicalize().ok()? == chosen).then_some(chosen)
}

/// The files of the desk folder changed since `since_ms`: its own plain files only (no folder
/// below it, no hidden name), as the names a send would accept.
pub fn changed_since(folder: &Path, since_ms: u64) -> Vec<Value> {
    crate::ask_files::changed_since(folder, since_ms)
        .into_iter()
        .filter(|file| file.get("name").and_then(Value::as_str).is_some_and(|name| !name.contains('/')))
        .collect()
}

/// One file of the desk folder, by DW2's check; the sentence it refuses with otherwise.
pub fn file_of(folder: &Path, name: &str) -> Result<Vec<u8>, String> {
    ragon_apps::mcp::sendable_file(folder, name, MAX_FILE_BYTES).map(|(_, bytes)| bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-desk-phone-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn nothing_chosen_or_an_unusable_folder_is_refused_with_no_fallback() {
        let home = dir("state-a");
        assert_eq!(chosen_folder(None, &home, None), Err(NO_FOLDER.to_string()));
        assert_eq!(chosen_folder(Some("  "), &home, None), Err(NO_FOLDER.to_string()));
        for bad in ["relative/dir", "/", "/no/such/folder-xyz"] {
            assert_eq!(chosen_folder(Some(bad), &home, None), Err(BAD_FOLDER.to_string()), "{bad}");
        }
        let a_file = home.join("a-file");
        std::fs::write(&a_file, "x").unwrap();
        assert!(chosen_folder(a_file.to_str(), &home, None).is_err());
    }

    #[test]
    fn the_home_folder_and_ragons_own_folders_are_refused() {
        let root = dir("state-b");
        let state = root.join("codex");
        std::fs::create_dir_all(state.join("ask")).unwrap();
        let config = root.join(".config").join("dreamference").join("config.toml");
        // The home the configuration file sits under, a folder holding it, the configuration's own
        // folder and a folder inside it.
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        assert!(chosen_folder(root.to_str(), &state, Some(&config)).is_err());
        let above = root.parent().unwrap();
        assert!(chosen_folder(above.to_str(), &state, Some(&config)).is_err(), "a folder that holds the home");
        assert!(chosen_folder(config.parent().unwrap().to_str(), &state, Some(&config)).is_err());
        let inside = config.parent().unwrap().join("sub");
        std::fs::create_dir_all(&inside).unwrap();
        assert!(chosen_folder(inside.to_str(), &state, Some(&config)).is_err());
        // An ordinary folder in the home is fine.
        let docs = root.join("Documents");
        std::fs::create_dir_all(&docs).unwrap();
        assert_eq!(chosen_folder(docs.to_str(), &state, Some(&config)), Ok(docs.canonicalize().unwrap()));
        // The node's state, a folder inside it, and a folder that holds it.
        assert!(chosen_folder(state.to_str(), &state, None).is_err());
        assert!(chosen_folder(state.join("ask").to_str(), &state, None).is_err());
        let outer = dir("state-b-outer");
        let inner = outer.join("codex");
        std::fs::create_dir_all(&inner).unwrap();
        assert!(chosen_folder(outer.to_str(), &inner, None).is_err());
        // A folder beside them is fine and comes back canonical.
        let desk = dir("desk-b");
        assert_eq!(chosen_folder(desk.to_str(), &state, None), Ok(desk));
    }

    #[test]
    fn a_thread_is_a_desk_thread_only_while_its_folder_is_the_chosen_one() {
        let state = dir("state-c");
        let desk = dir("desk-c");
        let other = dir("desk-c-other");
        record_thread(&state, "t1", &desk).unwrap();
        assert_eq!(folder_of(&state, "t1", desk.to_str(), None), Some(desk.clone()));
        // Unrecorded, another folder chosen since, nothing chosen, a bad id.
        assert_eq!(folder_of(&state, "t2", desk.to_str(), None), None);
        assert_eq!(folder_of(&state, "t1", other.to_str(), None), None);
        assert_eq!(folder_of(&state, "t1", None, None), None);
        assert_eq!(folder_of(&state, "../t1", desk.to_str(), None), None);
        assert!(record_thread(&state, "../x", &desk).is_err());
    }

    #[test]
    fn only_the_folders_own_plain_files_are_listed_and_given() {
        let desk = dir("desk-d");
        std::fs::write(desk.join("report.docx"), b"docx-bytes").unwrap();
        std::fs::write(desk.join(".hidden"), b"h").unwrap();
        std::fs::create_dir_all(desk.join("sub")).unwrap();
        std::fs::write(desk.join("sub").join("deep.txt"), b"d").unwrap();
        let secret = dir("secret-d").join("secret.txt");
        std::fs::write(&secret, b"s").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, desk.join("link.txt")).unwrap();
            std::os::unix::fs::symlink(&secret, desk.join("link-out.txt")).unwrap();
        }
        let listed: Vec<String> = changed_since(&desk, 0).iter().filter_map(|f| f["name"].as_str().map(str::to_string)).collect();
        assert_eq!(listed, ["report.docx"]);
        assert_eq!(file_of(&desk, "report.docx").unwrap(), b"docx-bytes");
        for bad in [".hidden", "sub/deep.txt", "../secret.txt", "/etc/passwd", "sub", "missing", ""] {
            assert!(file_of(&desk, bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        assert!(file_of(&desk, "link.txt").is_err());
    }
}
