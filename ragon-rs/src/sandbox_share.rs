//! The elevated Windows sandbox on a PC with several users (WINDOWS_ARM §23.4 W11).
//!
//! The elevated sandbox runs commands as two machine-wide accounts, `CodexSandboxOffline` and
//! `CodexSandboxOnline`. Each user's setup (`ragon sandbox setup --elevated`, which `install.ps1`'s
//! elevated step runs) gives both accounts fresh random passwords and keeps them, protected with
//! machine-scope DPAPI, in that user's `CODEX_HOME\.sandbox-secrets\sandbox_users.json`. So the
//! second user's setup changed the passwords the first user's file still held: every other user's
//! elevated sandbox then failed to log on, and asked for an administrator again, whose setup broke
//! the next one. Seen on the test PC: one test user's setup broke the other's and the owner's.
//!
//! What the launcher does, without a Codex patch: it runs an elevated setup as a child, and when it
//! succeeds, writes the new passwords file into the `.sandbox-secrets` of every user on this PC who
//! already has one (their `~\.ragon`), in place. Nobody who had not set up learns the passwords: only
//! files that an administrator's setup made are rewritten, which their owner and their access list say
//! (`sandbox_share/rights.rs`), and only when they name the same two accounts. The new setup's own files
//! are asked the same before they are read. Each file is opened once, and that one open file is checked,
//! read and written: a file reached through a link or junction, or with a second name, is refused, so a
//! user cannot point the administrator's write somewhere else, not even between the check and the write.
//! What is written gets its access list from here, not from what lay there: the system, the
//! administrators and the account whose profile it is. A `CODEX_HOME` outside `~\.ragon` is not found;
//! such a user runs setup again.
//!
//! The accounts' network filters are the machine's too, and each user's `.sandbox\setup_marker.json`
//! says which ones that user's Codex believes in place. So the new settings go into the marker first:
//! an air-gapped command then sees that they are not its own and has them closed again (tracker
//! #2833).
//!
//! The setup's own user can write its files too, also between the setup's end and the sharing. So the
//! setup writes down for the whole PC, where only an administrator can write, which passwords file it
//! made and what network it left (`ragon_sandbox_network`): any other passwords file is not shared, and
//! the network settings come from there, not from the marker (tracker #4168). A user whose marker cannot be checked and brought up to date does not get the passwords either, and
//! so cannot log on past a filter nobody told them about.

use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use ragon_sandbox_network::Network;
use ragon_sandbox_network::Recorded;
use rights::Rules;

mod rights;

/// Set for the child the launcher runs the setup as, so the child does not wrap itself again.
pub const CHILD_ENV: &str = "DREAMFERENCE_RAGON_SANDBOX_SETUP_CHILD";

/// The passwords file, relative to a `CODEX_HOME`.
const SECRETS_FILE: [&str; 2] = [".sandbox-secrets", "sandbox_users.json"];

/// What a setup last did, relative to a `CODEX_HOME`.
const MARKER_FILE: [&str; 2] = [".sandbox", "setup_marker.json"];

/// Whether `user_args`, with the subcommand at `index`, are an elevated sandbox setup.
pub fn is_elevated_setup(user_args: &[String], index: usize) -> bool {
    user_args.get(index).map(String::as_str) == Some("sandbox")
        && user_args.get(index + 1).map(String::as_str) == Some("setup")
        && user_args.iter().skip(index + 2).any(|arg| arg == "--elevated")
}

/// The `CODEX_HOME` the setup writes: its `--codex-home`, else the environment's, else the default.
pub fn codex_home_of(user_args: &[String], from_env: Option<PathBuf>, default: Option<PathBuf>) -> Option<PathBuf> {
    let mut args = user_args.iter();
    while let Some(arg) = args.next() {
        if arg == "--codex-home" {
            return args.next().map(PathBuf::from);
        }
        if let Some(value) = arg.strip_prefix("--codex-home=") {
            return Some(PathBuf::from(value));
        }
    }
    from_env.or(default)
}

/// The two account names a passwords file holds, if it is one.
fn accounts(text: &[u8]) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_slice(text).ok()?;
    let name = |key: &str| value.get(key)?.get("username")?.as_str().map(str::to_string);
    Some((name("offline")?, name("online")?))
}

/// A setup's file, opened once: what was checked is what is read and written, whatever its name
/// comes to mean meanwhile.
struct Held {
    path: PathBuf,
    file: File,
    /// Whose it is.
    account: String,
}

/// What a file is opened for. One that is written is open to nobody else at the same time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum For {
    Reading,
    Writing,
}

impl Held {
    /// `account`'s file at `below` in `folder`, or `None` when there is none. An error when it is not a
    /// plain file of that place alone (reached through a link, known by a second name, or not to be
    /// told), or not one that a setup made for that account alone. Nothing in it was read by then.
    fn open(rules: &Rules, folder: &Path, below: &Path, account: &str, what_for: For) -> io::Result<Option<Self>> {
        let Some(file) = open_below(folder, below, what_for)? else { return Ok(None) };
        rules.check(&file, account)?;
        Ok(Some(Self { path: folder.join(below), file, account: account.to_string() }))
    }

    fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut text = Vec::new();
        self.file.rewind()?;
        self.file.read_to_end(&mut text)?;
        Ok(text)
    }

    /// Replaces the text in place, after the access list.
    fn write(&mut self, rules: &Rules, text: &[u8]) -> io::Result<()> {
        #[cfg(test)]
        if let Some(meanwhile) = MEANWHILE.get() {
            meanwhile(&self.path);
        }
        rules.close(&self.file, &self.account)?;
        self.file.set_len(0)?;
        self.file.rewind()?;
        self.file.write_all(text)
    }
}

/// Opens each folder from the one before it, so that no link is followed on the way.
#[cfg(unix)]
fn open_below(folder: &Path, below: &Path, what_for: For) -> io::Result<Option<File>> {
    use std::os::fd::AsRawFd;
    use std::os::fd::FromRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let mut here = File::open(folder)?;
    let mut parts = below.iter().peekable();
    while let Some(part) = parts.next() {
        let name = std::ffi::CString::new(part.as_bytes())?;
        let kind = match what_for {
            _ if parts.peek().is_some() => libc::O_RDONLY | libc::O_DIRECTORY,
            For::Reading => libc::O_RDONLY | libc::O_NONBLOCK,
            For::Writing => libc::O_RDWR | libc::O_NONBLOCK,
        };
        // SAFETY: an open folder and a NUL-terminated name.
        let next = unsafe { libc::openat(here.as_raw_fd(), name.as_ptr(), kind | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        if next < 0 {
            let err = io::Error::last_os_error();
            return if err.kind() == io::ErrorKind::NotFound { Ok(None) } else { Err(err) };
        }
        // SAFETY: just opened, and owned by nothing else.
        here = unsafe { File::from_raw_fd(next) };
    }
    let meta = here.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::other("it is not a plain file with one name"));
    }
    Ok(Some(here))
}

/// Opens the file so that nobody else can write, move or delete it, nor read it while it is written,
/// then asks Windows where it is.
#[cfg(windows)]
fn open_below(folder: &Path, below: &Path, what_for: For) -> io::Result<Option<File>> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
    use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    use windows_sys::Win32::Storage::FileSystem::WRITE_DAC;
    let (access, share) = match what_for {
        For::Reading => (FILE_GENERIC_READ, FILE_SHARE_READ),
        For::Writing => (FILE_GENERIC_READ | FILE_GENERIC_WRITE | WRITE_DAC, 0),
    };
    let open = || std::fs::OpenOptions::new().access_mode(access).share_mode(share).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(folder.join(below));
    let mut opened = open();
    // Another program may be reading it just now: that user's own ragon, or a virus scanner.
    for _ in 0..20 {
        if !matches!(&opened, Err(err) if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        opened = open();
    }
    let file = match opened {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            // Not there, unless a link on the way leads nowhere just now.
            let mut here = folder.to_path_buf();
            for part in below {
                here.push(part);
                match std::fs::symlink_metadata(&here) {
                    Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {}
                    Ok(_) => return Err(io::Error::other("it is reached through a link")),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(err),
                }
            }
            return Err(err);
        }
        Err(err) => return Err(err),
    };
    // SAFETY: plain data, for which zero is a valid value.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is open and `info` is valid for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0 || info.nNumberOfLinks != 1 {
        return Err(io::Error::other("it is not a plain file with one name"));
    }
    let folder = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(folder)?;
    if place(&file)?.to_lowercase() != Path::new(&place(&folder)?).join(below).to_string_lossy().to_lowercase() {
        return Err(io::Error::other("it is reached through a link"));
    }
    Ok(Some(file))
}

/// Where an open file or folder really is, without links or short names.
#[cfg(windows)]
fn place(file: &File) -> io::Result<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut wide = vec![0u16; 32_768];
    // SAFETY: the handle is open and the buffer is as long as said.
    let length = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle() as _, wide.as_mut_ptr(), wide.len() as u32, 0) } as usize;
    match length {
        0 => Err(io::Error::last_os_error()),
        length if length >= wide.len() => Err(io::Error::other("its place has too long a name")),
        length => String::from_utf16(&wide[..length]).map_err(io::Error::other),
    }
}

/// `<home>` and the way to one of its files.
fn below(home: &Path, file: [&str; 2]) -> PathBuf {
    file.iter().fold(home.to_path_buf(), |path, part| path.join(part))
}

/// The other users' passwords files there are under `profiles` (each `<profile>\.ragon\…`), as the
/// profile's name. Skips `source_home`.
fn others(profiles: &Path, source_home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(profiles) else { return Vec::new() };
    let source = below(source_home, SECRETS_FILE);
    let file = |profile: &Path| below(&profiles.join(profile).join(".ragon"), SECRETS_FILE);
    let mut found: Vec<PathBuf> = entries.flatten().map(|entry| PathBuf::from(entry.file_name())).collect();
    found.retain(|profile| file(profile).is_file() && !same_file(&file(profile), &source));
    found.sort();
    found
}

/// Those of `others` that name the same accounts as `source`, held open, and a line for each that
/// cannot be used.
fn targets(rules: &Rules, profiles: &Path, others: &[PathBuf], source: &[u8]) -> (Vec<Held>, Vec<String>) {
    let (mut found, mut failed) = (Vec::new(), Vec::new());
    let Some(wanted) = accounts(source) else { return (found, failed) };
    for profile in others {
        let below = below(&profile.join(".ragon"), SECRETS_FILE);
        let text = rules
            .account_of(&profiles.join(profile))
            .and_then(|account| Held::open(rules, profiles, &below, &account, For::Writing))
            .and_then(|held| held.map(|mut held| Ok((held.read()?, held))).transpose());
        match text {
            Ok(Some((text, held))) if accounts(&text).as_ref() == Some(&wanted) => found.push(held),
            Ok(_) => {}
            Err(err) => failed.push(format!("{}: {err}", profiles.join(below).display())),
        }
    }
    (found, failed)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
thread_local! {
    /// What another program does to a file's folder just before that file is written.
    static MEANWHILE: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    /// Stands in for what a setup wrote down about itself on this machine.
    static RECORDED: std::cell::RefCell<Recorded> = std::cell::RefCell::default();
}

/// What the last setup on this machine wrote down, where only an administrator can write.
fn recorded() -> io::Result<Recorded> {
    #[cfg(test)]
    return Ok(RECORDED.with_borrow(Clone::clone));
    #[cfg(all(windows, not(test)))]
    return ragon_sandbox_network::recorded();
    #[cfg(all(not(windows), not(test)))]
    Err(io::ErrorKind::Unsupported.into())
}

/// Brings `account`'s marker in `home`, below `profiles`, up to `network`, which the
/// setup that just ran left. A home without a marker needs none: its next command runs the setup anyway.
fn share_network(rules: &Rules, network: Option<&Network>, profiles: &Path, home: &Path, account: &str) -> io::Result<()> {
    let why = |err: io::Error| io::Error::new(err.kind(), format!("its setup marker cannot be used: {err}"));
    let Some(mut held) = Held::open(rules, profiles, &below(home, MARKER_FILE), account, For::Writing).map_err(why)? else { return Ok(()) };
    let mut marker: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&held.read().map_err(why)?).map_err(|err| why(err.into()))?;
    let before = marker.clone();
    let network = network.ok_or_else(|| io::Error::other("this setup's network settings are not written down, or another setup is running"))?;
    marker.insert("proxy_ports".to_string(), network.proxy_ports.clone().into());
    marker.insert("allow_local_binding".to_string(), network.allow_local_binding.into());
    if marker == before {
        return Ok(());
    }
    held.write(rules, &serde_json::to_vec_pretty(&marker)?)
}

/// The passwords file that the setup in `codex_home` just made, and the network it left. Both files
/// are held and checked before the passwords are read. `None` where there is no passwords file.
fn just_made(rules: &Rules, codex_home: &Path) -> io::Result<Option<(Vec<u8>, Option<Network>)>> {
    let account = rules.account_above(codex_home)?;
    let open = |file: [&str; 2]| Held::open(rules, codex_home, &below(Path::new(""), file), &account, For::Reading);
    let (passwords, _marker) = (open(SECRETS_FILE)?, open(MARKER_FILE)?);
    let Some(mut passwords) = passwords else { return Ok(None) };
    let text = passwords.read()?;
    let recorded = recorded()?;
    if recorded.passwords != Some(ragon_sandbox_network::digest(&text)) {
        return Err(io::Error::other("the passwords file is not what the setup wrote"));
    }
    Ok(Some((text, recorded.network)))
}

/// Gives what the setup in `codex_home` just made to every other user under `profiles` set up before.
/// Returns how many got it and a line for each that could not.
pub fn share(profiles: &Path, codex_home: &Path) -> (usize, Vec<String>) {
    share_by(&Rules::system(), profiles, codex_home)
}

fn share_by(rules: &Rules, profiles: &Path, codex_home: &Path) -> (usize, Vec<String>) {
    let others = others(profiles, codex_home);
    if others.is_empty() || !below(codex_home, SECRETS_FILE).exists() {
        return (0, Vec::new());
    }
    let (source, network) = match just_made(rules, codex_home) {
        Ok(Some(made)) => made,
        Ok(None) => return (0, Vec::new()),
        // Nobody can be told what they need, so each of them hears it.
        Err(err) => {
            let line = |profile: &PathBuf| format!("{}: this setup's own files cannot be used: {err}", profiles.join(profile).join(".ragon").display());
            return (0, others.iter().map(line).collect());
        }
    };
    let mut written = 0;
    let (found, mut failed) = targets(rules, profiles, &others, &source);
    for mut passwords in found {
        // `<home>/.sandbox-secrets/sandbox_users.json`.
        let home = passwords.path.ancestors().nth(SECRETS_FILE.len()).and_then(|home| home.strip_prefix(profiles).ok());
        let Some(home) = home.map(Path::to_path_buf) else { continue };
        match share_network(rules, network.as_ref(), profiles, &home, &passwords.account).and_then(|()| passwords.write(rules, &source)) {
            Ok(()) => written += 1,
            Err(err) => failed.push(format!("{}: {err}", passwords.path.display())),
        }
    }
    (written, failed)
}

/// Runs the elevated setup as a child, then shares its passwords with the users already set up.
/// Returns the setup's exit code.
pub fn run(user_args: &[String]) -> i32 {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("❌ could not find the running ragon");
        return 1;
    };
    let status = std::process::Command::new(&exe).args(user_args).env(CHILD_ENV, "1").status();
    let code = match status {
        Ok(status) => status.code().unwrap_or(1),
        Err(err) => {
            eprintln!("❌ could not run the sandbox setup: {err}");
            return 1;
        }
    };
    if code != 0 {
        return code;
    }
    let home = ragon_node_locator::home_dir();
    let Some(codex_home) = codex_home_of(user_args, std::env::var_os("CODEX_HOME").map(PathBuf::from), home.as_ref().map(|home| home.join(".ragon"))) else {
        return code;
    };
    let Some(profiles) = home.as_deref().and_then(Path::parent) else {
        return code;
    };
    let (written, failed) = share(profiles, &codex_home);
    if written > 0 {
        println!("The sandbox accounts' new passwords were given to {written} other user(s) of this PC set up before, so their sandbox keeps working.");
    }
    for line in failed {
        eprintln!("⚠️  Could not give the sandbox accounts' new passwords to {line}; that user runs ragon sandbox setup again.");
    }
    code
}

#[cfg(all(test, windows))]
mod two_accounts;

#[cfg(test)]
mod tests {
    use super::*;
    use super::rights::profiles_root;

    /// These folders are no profiles, and on Windows whoever runs the tests may be no administrator:
    /// here every file is that account's own. `two_accounts.rs` has the real owners and access lists.
    fn rules() -> Rules {
        #[cfg(windows)]
        return Rules::this_account();
        #[cfg(not(windows))]
        Rules::system()
    }

    fn share(profiles: &Path, codex_home: &Path) -> (usize, Vec<String>) {
        setup_ends(codex_home);
        share_by(&rules(), profiles, codex_home)
    }

    /// The setup in `home` ends: this machine's record says what its files say now.
    pub(super) fn setup_ends(home: &Path) {
        let read = |file| std::fs::read(below(home, file)).ok();
        let passwords = read(SECRETS_FILE).map(|text| ragon_sandbox_network::digest(&text));
        let network = read(MARKER_FILE).and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok()).map(|marker| Network {
            proxy_ports: serde_json::from_value(marker["proxy_ports"].clone()).unwrap(),
            allow_local_binding: marker["allow_local_binding"].as_bool().unwrap(),
        });
        RECORDED.set(Recorded { network, passwords });
    }

    /// Between the setup's end and the sharing, its own user can write its files (tracker #4168).
    #[test]
    fn passwords_changed_after_the_setup_are_not_shared() {
        let (dir, alice, _) = two_users();
        let profiles = dir.path().join("p");
        let bob = profiles.join("bob");
        setup_ends(&bob.join(".ragon"));
        secrets(&bob, &FILE.replace("bmV3", "Zm9yZ2Vk"));
        let before = texts(&alice);
        let (written, failed) = share_by(&rules(), &profiles, &bob.join(".ragon"));
        assert_eq!((written, failed.len()), (0, 1), "{failed:?}");
        assert!(failed[0].contains("not what the setup wrote"), "{failed:?}");
        assert_eq!(texts(&alice), before);
    }

    #[test]
    fn a_marker_changed_after_the_setup_does_not_say_what_the_network_is() {
        let (dir, alice, _) = two_users();
        let profiles = dir.path().join("p");
        let bob = profiles.join("bob");
        setup_ends(&bob.join(".ragon"));
        // The network is open for a proxy; the other user must not be told that it is closed.
        marker(&bob, CLOSED);
        assert_eq!(share_by(&rules(), &profiles, &bob.join(".ragon")), (1, vec![]));
        let [passwords, known] = texts(&alice);
        assert_eq!(passwords, FILE);
        let known: serde_json::Value = serde_json::from_str(&known).unwrap();
        assert_eq!(known["proxy_ports"], serde_json::json!([3128]));
    }

    #[test]
    fn a_setup_that_wrote_nothing_down_shares_nothing() {
        let (dir, alice, _) = two_users();
        let profiles = dir.path().join("p");
        RECORDED.set(Recorded::default());
        let before = texts(&alice);
        let (written, failed) = share_by(&rules(), &profiles, &profiles.join("bob").join(".ragon"));
        assert_eq!((written, failed.len()), (0, 1), "{failed:?}");
        assert_eq!(texts(&alice), before);
    }

    /// The files that would get the passwords.
    fn targets(profiles: &Path, source_home: &Path, source: &[u8]) -> Vec<PathBuf> {
        super::targets(&rules(), profiles, &others(profiles, source_home), source).0.into_iter().map(|held| held.path).collect()
    }

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_string).collect()
    }

    pub(super) const FILE: &str = r#"{"version":5,"offline":{"username":"CodexSandboxOffline","password":"bmV3"},"online":{"username":"CodexSandboxOnline","password":"bmV3"}}"#;
    pub(super) const OLD: &str = r#"{"version":5,"offline":{"username":"CodexSandboxOffline","password":"b2xk"},"online":{"username":"CodexSandboxOnline","password":"b2xk"}}"#;

    #[test]
    fn only_an_elevated_setup_is_wrapped() {
        assert!(is_elevated_setup(&args("sandbox setup --elevated --user pc\\a"), 0));
        assert!(is_elevated_setup(&args("-c x=1 sandbox setup --user pc\\a --elevated"), 2));
        assert!(!is_elevated_setup(&args("sandbox setup"), 0));
        assert!(!is_elevated_setup(&args("sandbox -- cmd /c echo --elevated"), 0));
        assert!(!is_elevated_setup(&args("exec --elevated"), 0));
    }

    #[test]
    fn the_codex_home_is_the_flag_then_the_environment_then_the_default() {
        let env = Some(PathBuf::from("env"));
        let default = Some(PathBuf::from("default"));
        assert_eq!(codex_home_of(&args("sandbox setup --elevated --codex-home C:\\h"), env.clone(), default.clone()), Some(PathBuf::from("C:\\h")));
        assert_eq!(codex_home_of(&args("sandbox setup --codex-home=C:\\h2"), env.clone(), default.clone()), Some(PathBuf::from("C:\\h2")));
        assert_eq!(codex_home_of(&args("sandbox setup"), env.clone(), default.clone()), env);
        assert_eq!(codex_home_of(&args("sandbox setup"), None, default.clone()), default);
    }

    pub(super) fn secrets(profile: &Path, text: &str) -> PathBuf {
        let dir = profile.join(".ragon").join(".sandbox-secrets");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sandbox_users.json");
        std::fs::write(&file, text).unwrap();
        file
    }

    #[test]
    fn the_new_passwords_go_to_users_already_set_up_and_nowhere_else() {
        let dir = profiles_root();
        let root = dir.path();
        let admin = root.join("admin");
        let source = secrets(&admin, FILE);
        let earlier = secrets(&root.join("earlier"), OLD);
        let other_accounts = secrets(&root.join("other"), r#"{"offline":{"username":"X"},"online":{"username":"Y"}}"#);
        let not_json = secrets(&root.join("broken"), "not json");
        std::fs::create_dir_all(root.join("never").join(".ragon")).unwrap();
        let files = targets(root, &admin.join(".ragon"), FILE.as_bytes());
        assert_eq!(files, vec![earlier.clone()]);
        // The other user set up before has no marker: their next command runs the setup anyway.
        assert_eq!(share(root, &admin.join(".ragon")), (1, vec![]));
        assert!(!root.join("earlier").join(".ragon").join(".sandbox").exists());
        assert_eq!(std::fs::read_to_string(&earlier).unwrap(), FILE);
        assert!(std::fs::read_to_string(&other_accounts).unwrap().contains("\"X\""));
        assert_eq!(std::fs::read_to_string(&not_json).unwrap(), "not json");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), FILE);
        assert!(!root.join("never").join(".ragon").join(".sandbox-secrets").exists());
        assert!(targets(root, &admin.join(".ragon"), b"not json").is_empty());
    }

    pub(super) fn marker(profile: &Path, network: &str) -> PathBuf {
        let dir = profile.join(".ragon").join(".sandbox");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("setup_marker.json");
        std::fs::write(&file, format!(r#"{{"version":1005,"offline_username":"CodexSandboxOffline",{network}}}"#)).unwrap();
        file
    }

    pub(super) const CLOSED: &str = r#""proxy_ports":[],"allow_local_binding":false"#;

    /// The two accounts' network filters are the machine's, so a user whose marker still names the
    /// old ones would log on with the new password and never close them again (tracker #2833).
    #[test]
    fn a_user_who_gets_the_new_passwords_also_learns_the_new_network_settings() {
        for network in [r#""proxy_ports":[3128],"allow_local_binding":false"#, r#""proxy_ports":[],"allow_local_binding":true"#] {
            let dir = profiles_root();
            let root = dir.path();
            let (bob, alice) = (root.join("bob"), root.join("alice"));
            secrets(&bob, FILE);
            marker(&bob, network);
            let passwords = secrets(&alice, OLD);
            let known = marker(&alice, CLOSED);
            assert_eq!(share(root, &bob.join(".ragon")), (1, vec![]));
            assert_eq!(std::fs::read_to_string(&passwords).unwrap(), FILE);
            let known: serde_json::Value = serde_json::from_slice(&std::fs::read(&known).unwrap()).unwrap();
            let wanted: serde_json::Value = serde_json::from_str(&format!(r#"{{"version":1005,"offline_username":"CodexSandboxOffline",{network}}}"#)).unwrap();
            assert_eq!(known, wanted);
        }
    }

    #[test]
    fn a_user_whose_marker_cannot_follow_does_not_get_the_passwords() {
        let dir = profiles_root();
        let root = dir.path();
        let (bob, alice) = (root.join("bob"), root.join("alice"));
        // This setup's own marker is missing, so nobody knows which filters are in place.
        secrets(&bob, FILE);
        let passwords = secrets(&alice, OLD);
        let known = marker(&alice, CLOSED);
        let before = std::fs::read_to_string(&known).unwrap();
        let (written, failed) = share(root, &bob.join(".ragon"));
        assert_eq!((written, failed.len()), (0, 1), "{failed:?}");
        assert_eq!(std::fs::read_to_string(&passwords).unwrap(), OLD);
        assert_eq!(std::fs::read_to_string(&known).unwrap(), before);
    }

    /// A folder that is another name of `target`: a symbolic link, on Windows a junction.
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    pub(super) const OPEN: &str = r#""proxy_ports":[3128],"allow_local_binding":false"#;

    /// `<root>/p/bob` has just been set up, `<root>/p/alice` was before, and `<root>/elsewhere` holds
    /// files of the same names that belong to neither.
    fn two_users() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = profiles_root();
        let root = dir.path();
        secrets(&root.join("p").join("bob"), FILE);
        marker(&root.join("p").join("bob"), OPEN);
        let (alice, elsewhere) = (root.join("p").join("alice"), root.join("elsewhere"));
        for profile in [&alice, &elsewhere] {
            secrets(profile, OLD);
            marker(profile, CLOSED);
        }
        (dir, alice.join(".ragon"), elsewhere.join(".ragon"))
    }

    pub(super) fn texts(home: &Path) -> [String; 2] {
        [SECRETS_FILE, MARKER_FILE].map(|file| std::fs::read_to_string(file.iter().fold(home.to_path_buf(), |path, part| path.join(part))).unwrap())
    }

    /// Only one object may be checked and written: between a check of a name and a second look at it,
    /// the name can come to mean another file (tracker #2833).
    #[test]
    fn a_folder_replaced_after_the_check_does_not_move_the_write() {
        let mut moved = Vec::new();
        for folder in [MARKER_FILE[0], SECRETS_FILE[0]] {
            let (dir, alice, elsewhere) = two_users();
            let root = dir.path();
            let before = texts(&elsewhere);
            // Made before: only the renames happen in between.
            link_folder(&elsewhere.join(folder), &alice.join(format!("{folder}.link")));
            MEANWHILE.set(Some(|file| {
                let folder = file.parent().unwrap();
                let beside = |end: &str| PathBuf::from(format!("{}{end}", folder.display()));
                // Windows refuses this while a file in the folder is held.
                if beside(".link").symlink_metadata().is_ok() && std::fs::rename(folder, beside(".aside")).is_ok() {
                    std::fs::rename(beside(".link"), folder).unwrap();
                }
            }));
            let shared = share(&root.join("p"), &root.join("p").join("bob").join(".ragon"));
            MEANWHILE.set(None);
            if texts(&elsewhere) != before {
                moved.push((folder, shared));
            }
        }
        assert!(moved.is_empty(), "written elsewhere: {moved:?}");
    }

    #[test]
    fn a_file_with_a_second_name_elsewhere_is_not_written() {
        for file in [SECRETS_FILE, MARKER_FILE] {
            let (dir, alice, elsewhere) = two_users();
            let root = dir.path();
            let before = texts(&elsewhere);
            let [own, outside] = [&alice, &elsewhere].map(|home| home.join(file[0]).join(file[1]));
            std::fs::remove_file(&own).unwrap();
            std::fs::hard_link(&outside, &own).unwrap();
            let (written, failed) = share(&root.join("p"), &root.join("p").join("bob").join(".ragon"));
            assert_eq!((written, failed.len()), (0, 1), "{failed:?}");
            assert_eq!(texts(&elsewhere), before);
            assert_eq!(texts(&alice)[0], OLD);
        }
    }

    #[test]
    fn a_marker_that_cannot_be_judged_keeps_the_passwords_back() {
        type Change = fn(&Path, &Path);
        let cases: [(&str, Change); 4] = [
            ("not-json", |alice, _| std::fs::write(alice.join(".sandbox").join("setup_marker.json"), "not json").unwrap()),
            ("a-folder", |alice, _| {
                let file = alice.join(".sandbox").join("setup_marker.json");
                std::fs::remove_file(&file).unwrap();
                std::fs::create_dir(file).unwrap();
            }),
            ("behind-a-link", |alice, elsewhere| {
                std::fs::remove_dir_all(alice.join(".sandbox")).unwrap();
                link_folder(&elsewhere.join(".sandbox"), &alice.join(".sandbox"));
            }),
            // The marker is not there now, and is again as soon as the link has a target.
            ("behind-a-dead-link", |alice, elsewhere| {
                std::fs::remove_dir_all(alice.join(".sandbox")).unwrap();
                let gone = elsewhere.join("gone");
                std::fs::create_dir(&gone).unwrap();
                link_folder(&gone, &alice.join(".sandbox"));
                std::fs::remove_dir(gone).unwrap();
            }),
        ];
        for (name, change) in cases {
            let (dir, alice, elsewhere) = two_users();
            let root = dir.path();
            let before = texts(&elsewhere);
            change(&alice, &elsewhere);
            let (written, failed) = share(&root.join("p"), &root.join("p").join("bob").join(".ragon"));
            assert_eq!((written, failed.len()), (0, 1), "{name}: {failed:?}");
            assert_eq!(std::fs::read_to_string(alice.join(".sandbox-secrets").join("sandbox_users.json")).unwrap(), OLD, "{name}");
            assert_eq!(texts(&elsewhere), before, "{name}");
        }
    }

    #[test]
    fn a_marker_behind_a_link_is_not_written_and_that_user_gets_no_passwords() {
        let dir = profiles_root();
        let root = dir.path();
        let (bob, alice, elsewhere) = (root.join("p").join("bob"), root.join("p").join("alice"), root.join("elsewhere"));
        secrets(&bob, FILE);
        marker(&bob, r#""proxy_ports":[3128],"allow_local_binding":false"#);
        let passwords = secrets(&alice, OLD);
        let outside = marker(&elsewhere, CLOSED);
        let before = std::fs::read_to_string(&outside).unwrap();
        link_folder(&elsewhere.join(".ragon").join(".sandbox"), &alice.join(".ragon").join(".sandbox"));
        assert_eq!(share(&root.join("p"), &bob.join(".ragon")).0, 0);
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&passwords).unwrap(), OLD);
    }

    #[test]
    fn a_folder_reached_through_a_link_is_skipped() {
        let dir = profiles_root();
        let root = dir.path();
        let profiles = root.join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        let elsewhere = root.join("elsewhere");
        secrets(&elsewhere, OLD);
        std::fs::create_dir_all(profiles.join("linked")).unwrap();
        link_folder(&elsewhere.join(".ragon"), &profiles.join("linked").join(".ragon"));
        assert!(targets(&profiles, &root.join("admin").join(".ragon"), FILE.as_bytes()).is_empty());
    }
}
