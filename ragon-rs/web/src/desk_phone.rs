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

use serde_json::{Map, Value, json};

/// The prompt name a bridge starts a desk thread with. Its text is `chat-work`'s (the default
/// prompt for Work from a phone); only where the thread works differs.
pub const PROMPT: &str = "desk-work";
/// The prompt whose composed text a desk thread uses.
pub const PROMPT_TEXT: &str = "chat-work";

/// The one sentence for every refusal that comes from the folder not being usable.
pub const DISABLED: &str = "Desk work from the phone is off in the primary configuration.";
pub const NO_FOLDER: &str = "No desk folder is chosen on the primary, so desk work from the phone is off. Set `desk_folder` in the `[chat]` table of the configuration there.";
const BAD_FOLDER: &str = "The desk folder chosen on the primary cannot be used (it must be an existing folder that is not the home folder, the root, or Ragon's own folders), so desk work from the phone is off.";

/// The most one file sent back may hold, as DW2's send verbs: the largest messenger limit is lower.
pub const MAX_FILE_BYTES: usize = 50 * 1024 * 1024;

static RECORD: Mutex<()> = Mutex::new(());

const RECORD_BYTES: usize = 1024 * 1024;
const RECORD_THREADS: usize = 4096;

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

struct Registry {
    directory: std::fs::File,
    #[cfg(not(unix))]
    path: PathBuf,
}

impl Registry {
    fn open(home: &Path, create: bool) -> std::io::Result<Self> {
        use std::{fs, io};
        let path = home.join("desk-phone");
        if create {
            let mut mkdir = fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut mkdir, 0o700);
            if let Err(e) = mkdir.create(&path)
                && e.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(e);
            }
        }
        Self::at(path)
    }

    fn at(path: PathBuf) -> std::io::Result<Self> {
        use std::{fs, io};
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_DIRECTORY | libc::O_NOFOLLOW);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x02000000 | 0x00200000).share_mode(3);
        }
        let directory = options.open(&path)?;
        if !directory.metadata()?.is_dir() || directory.metadata()?.file_type().is_symlink() {
            return Err(io::Error::other("invalid desk registry directory"));
        }
        Ok(Self {
            directory,
            #[cfg(not(unix))]
            path,
        })
    }

    fn file(&self, name: &str, create: bool) -> std::io::Result<std::fs::File> {
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, OFlags, openat};
            let access = if create {
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY
            } else {
                OFlags::RDONLY
            };
            Ok(openat(
                &self.directory,
                name,
                access | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                Mode::from_bits_truncate(0o600),
            )?
            .into())
        }
        #[cfg(not(unix))]
        {
            let mut options = std::fs::OpenOptions::new();
            options.read(!create).write(create).create_new(create);
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x00200000);
            options.open(self.path.join(name))
        }
    }

    fn load(&self) -> std::io::Result<Map<String, Value>> {
        use std::io::{self, Read};
        let file = match self.file("threads.json", false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
            other => other?,
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("invalid desk thread registry"));
        }
        let mut bytes = Vec::new();
        file.take(RECORD_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > RECORD_BYTES {
            return Err(io::Error::other("desk thread registry too large"));
        }
        let map: Map<String, Value> = serde_json::from_slice(&bytes)?;
        if map.len() > RECORD_THREADS
            || map.iter().any(|(id, folder)| {
                !crate::ask::valid_thread_id(id) || !folder.as_str().is_some_and(|s| Path::new(s).is_absolute())
            })
        {
            return Err(io::Error::other("invalid desk thread registry"));
        }
        Ok(map)
    }

    fn save(&self, map: &Map<String, Value>) -> std::io::Result<()> {
        use std::io::{self, Write};
        let bytes = serde_json::to_vec(map)?;
        if map.len() > RECORD_THREADS || bytes.len() > RECORD_BYTES {
            return Err(io::Error::other("desk thread registry full"));
        }
        let temp = format!("threads-{}.tmp", crate::auth::random_hex(16));
        let mut file = self.file(&temp, true)?;
        let result = (|| -> io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            rustix::fs::renameat(&self.directory, temp.as_str(), &self.directory, "threads.json")?;
            #[cfg(not(unix))]
            std::fs::rename(self.path.join(&temp), self.path.join("threads.json"))?;
            Ok(())
        })();
        if result.is_err() {
            #[cfg(unix)]
            let _ = rustix::fs::unlinkat(&self.directory, temp.as_str(), rustix::fs::AtFlags::empty());
            #[cfg(not(unix))]
            let _ = std::fs::remove_file(self.path.join(&temp));
        }
        result
    }
}

pub fn record_thread(codex_home: &Path, thread: &str, folder: &Path) -> std::io::Result<()> {
    if !crate::ask::valid_thread_id(thread) || !folder.is_absolute() {
        return Err(std::io::Error::other("invalid desk thread or folder"));
    }
    let _held = RECORD.lock().unwrap_or_else(|p| p.into_inner());
    let registry = Registry::open(codex_home, true)?;
    #[cfg(unix)]
    rustix::fs::flock(&registry.directory, rustix::fs::FlockOperation::LockExclusive)?;
    // Windows cannot lock a directory: another web server waits on a file inside it.
    #[cfg(not(unix))]
    let _lock = {
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(registry.path.join("threads.lock"))?;
        lock.lock()?;
        lock
    };
    let mut record = registry.load()?;
    let folder = Value::String(folder.to_string_lossy().into_owned());
    if let Some(existing) = record.get(thread) {
        return if existing == &folder {
            Ok(())
        } else {
            Err(std::io::Error::other("desk thread already belongs to another folder"))
        };
    }
    record.insert(thread.to_string(), folder);
    registry.save(&record)
}

pub fn recorded_folder(home: &Path, thread: &str) -> std::io::Result<Option<PathBuf>> {
    let registry = match Registry::open(home, false) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    Ok(registry.load()?.get(thread).and_then(Value::as_str).map(PathBuf::from))
}

fn chosen_thread(
    home: &Path,
    thread: &str,
    configured: Option<&str>,
    config: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let Some(recorded) = recorded_folder(home, thread).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let chosen = chosen_folder(configured, home, config)?;
    if recorded != chosen {
        return Err("The desk folder for this thread has been revoked.".into());
    }
    Ok(Some(chosen))
}

pub fn checked_thread(
    home: &Path,
    thread: &str,
    configured: Option<&str>,
    config: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let place = chosen_thread(home, thread, configured, config)?;
    if place.as_ref().is_some_and(|folder| sealed(Some(thread), folder)) {
        return Err("The desk folder is airgapped.".into());
    }
    Ok(place)
}

pub fn sealed(thread: Option<&str>, folder: &Path) -> bool {
    use std::io::{ErrorKind, Read};
    let checked = (|| -> std::io::Result<bool> {
        let dir = Registry::at(folder.to_owned())?;
        let file = match dir.file("dreamference.toml", false) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            other => other?,
        };
        if !file.metadata()?.is_file() {
            return Ok(true);
        }
        let mut text = String::new();
        file.take(RECORD_BYTES as u64 + 1).read_to_string(&mut text)?;
        if text.len() > RECORD_BYTES {
            return Ok(true);
        }
        let config = [(folder.join("dreamference.toml"), text)];
        Ok(ragon_airgapped::resolve_from(None, None, &config).level == ragon_airgapped::Level::On)
    })();
    checked.unwrap_or(true) || crate::server::thread_airgapped_on(thread, None)
}

pub fn folder_of(home: &Path, thread: &str, configured: Option<&str>, config: Option<&Path>) -> Option<PathBuf> {
    chosen_thread(home, thread, configured, config).ok().flatten()
}

/// List only eligible top-level files. Keep the newest fifty while scanning.
pub fn changed_since(folder: &Path, since_ms: u64) -> Vec<Value> {
    top_level_changes(folder, since_ms, 16_384)
}

fn top_level_changes(folder: &Path, since_ms: u64, scan_limit: usize) -> Vec<Value> {
    use std::{cmp::Reverse, collections::BinaryHeap};
    let mut latest = BinaryHeap::new();
    let Ok(entries) = std::fs::read_dir(folder) else {
        return vec![];
    };
    for (index, entry) in entries.enumerate() {
        if index >= scan_limit {
            return vec![];
        }
        let Ok(entry) = entry else { return vec![] };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || name.contains(['/', '\\', '\0', '\r', '\n']) {
            continue;
        }
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        let at = crate::ask_files::modified_ms(&meta);
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 || at < since_ms {
            continue;
        }
        latest.push((Reverse(at), name, meta.len()));
        if latest.len() > crate::ask_files::MAX_LISTED {
            latest.pop();
        }
    }
    latest
        .into_sorted_vec()
        .into_iter()
        .map(|(Reverse(at), name, bytes)| json!({"name":name,"modifiedMs":at,"bytes":bytes}))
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

    #[cfg(not(unix))]
    #[test]
    fn a_thread_waits_while_another_web_server_holds_the_registry_lock() {
        let home = dir("state-lock");
        record_thread(&home, "0198c5a0-0000-7000-8000-000000000001", &home).unwrap();
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(home.join("desk-phone").join("threads.lock"))
            .unwrap();
        lock.lock().unwrap();
        let (done, waited) = std::sync::mpsc::channel();
        let (other_home, thread) = (home.clone(), "0198c5a0-0000-7000-8000-000000000002");
        let writer = std::thread::spawn(move || done.send(record_thread(&other_home, thread, &other_home)));
        assert!(
            waited.recv_timeout(std::time::Duration::from_millis(500)).is_err(),
            "written while the lock was held"
        );
        lock.unlock().unwrap();
        writer.join().unwrap().unwrap();
        assert_eq!(recorded_folder(&home, thread).unwrap(), Some(home));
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
        assert!(record_thread(&state, "t1", &other).is_err());
        assert_eq!(folder_of(&state, "t1", desk.to_str(), None), Some(desk.clone()));
        // Unrecorded, another folder chosen since, nothing chosen, a bad id.
        assert_eq!(folder_of(&state, "t2", desk.to_str(), None), None);
        assert_eq!(folder_of(&state, "t1", other.to_str(), None), None);
        assert_eq!(folder_of(&state, "t1", None, None), None);
        assert_eq!(folder_of(&state, "../t1", desk.to_str(), None), None);
        assert!(record_thread(&state, "../x", &desk).is_err());
    }

    #[test]
    fn nested_files_cannot_displace_a_top_level_result() {
        let desk = dir("crowded");
        std::fs::write(desk.join("report.pdf"), b"report").unwrap();
        std::fs::File::options().write(true).open(desk.join("report.pdf")).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(5)).unwrap();
        let sub = desk.join("sub");
        std::fs::create_dir(&sub).unwrap();
        for n in 0..100 { std::fs::write(sub.join(format!("{n}.txt")), b"nested").unwrap(); }
        let items = changed_since(&desk, 0);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["name"], "report.pdf");
        assert!(top_level_changes(&desk, 0, 1).is_empty());
    }

    #[test]
    fn unreadable_or_oversized_registry_refuses_lookup_and_publication() {
        let state = dir("bad-registry");
        let folder = dir("registry-folder");
        let reg = state.join("desk-phone");
        std::fs::create_dir(&reg).unwrap();
        let file = reg.join("threads.json");
        let mut large = b"{}".to_vec();
        large.resize(RECORD_BYTES + 1, b' ');
        std::fs::write(&file, &large).unwrap();
        assert!(recorded_folder(&state, "new-thread").is_err());
        assert!(record_thread(&state, "new-thread", &folder).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), large);
        #[cfg(unix)]
        {
            std::fs::remove_file(&file).unwrap();
            let outside = state.join("outside.json");
            std::fs::write(&outside, b"{}").unwrap();
            std::os::unix::fs::symlink(&outside, &file).unwrap();
            assert!(record_thread(&state, "new-thread", &folder).is_err());
            assert_eq!(std::fs::read(outside).unwrap(), b"{}");
        }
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
