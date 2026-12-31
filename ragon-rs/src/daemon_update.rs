//! `ragon app-server daemon update` with `[features] remote_sessions` on (tracker #886).
//!
//! Codex updates a daemon by installing its own package. Ragon has one binary, which `ragon update`
//! replaces, so the launcher answers the command itself: it asks the primary for its update script,
//! runs it, drops a package selected by an older installation, so that the installed `ragon` is the
//! daemon (patch 0053), and restarts a running daemon. A refusal by the primary runs nothing, and a
//! daemon with a chat at work is left alone until it is next started. With the switch off, the
//! command is Codex's.

use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::auth;

#[cfg(not(windows))]
const SCRIPT_PATH: &str = "/ragon/v1/install.sh";
#[cfg(windows)]
const SCRIPT_PATH: &str = "/ragon/v1/install.ps1";

/// How long the daemon may take to say what it is doing.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// A daemon calls a chat idle for a few hundred milliseconds after it took its turn.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(2);
/// How long another `daemon` command may hold the lock.
const LOCK_WITHIN: Duration = Duration::from_secs(10);
/// In the daemon's state folder: a selection to drop before the daemon is next started.
const DROP_LATER: &str = "drop-selection";
/// What an installation in the legacy package folder calls the files Codex now calls `daemon…`.
const LEGACY_STATE: [(&str, &str); 4] = [
    ("app-server.pid", "daemon.pid"),
    ("app-server.stderr.log", "daemon.stderr.log"),
    ("app-server-updater.pid", "daemon-updater.pid"),
    ("app-server-updater.stderr.log", "daemon-updater.stderr.log"),
];

/// Whether these words, from the subcommand on, are the command answered here. Codex's own
/// `--from-cli` form installs the calling binary and stays Codex's.
pub(crate) fn asked(words: &[String]) -> bool {
    words == ["app-server", "daemon", "update"]
}

fn exists(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(err) if err.kind() == ErrorKind::NotFound)
}

fn state(home: &Path) -> PathBuf {
    home.join("app-server-daemon")
}

fn packages(home: &Path) -> PathBuf {
    home.join("packages").join("app-server-daemon")
}

/// Codex's own rule (`managed_install::package_root`): the daemon's folder once it has a selection
/// or has run, otherwise the legacy one if that has run.
fn legacy_selected(home: &Path) -> bool {
    let state = state(home);
    !exists(&packages(home).join("current"))
        && !LEGACY_STATE.iter().any(|(_, new)| exists(&state.join(new)))
        && LEGACY_STATE.iter().any(|(old, _)| exists(&state.join(old)))
}

/// Whether a package, and not the installed `ragon`, is the daemon.
fn package_selected(home: &Path) -> bool {
    exists(&packages(home).join("current")) || legacy_selected(home)
}

/// Codex's operation lock, so no other `daemon` command runs in between.
async fn lock(home: &Path) -> anyhow::Result<File> {
    let path = state(home).join("daemon.lock");
    // Codex refuses a folder on Windows that it did not make private itself.
    codex_uds::prepare_private_socket_directory(state(home)).await.context("could not prepare the daemon's folder")?;
    let file = File::options().create(true).truncate(false).write(true).open(&path).with_context(|| format!("could not open {}", path.display()))?;
    let deadline = Instant::now() + LOCK_WITHIN;
    while let Err(err) = file.try_lock() {
        if !matches!(err, std::fs::TryLockError::WouldBlock) || Instant::now() >= deadline {
            bail!("another daemon command holds {}", path.display());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(file)
}

/// Makes the installed `ragon` the daemon. The packages stay on disk, and a running daemon keeps
/// its record, under the name Codex looks for from now on.
async fn drop_selection(home: &Path) -> anyhow::Result<()> {
    let _lock = lock(home).await?;
    let stamp = chrono::Utc::now().timestamp_millis();
    for name in ["auto-update-version", "current"] {
        let path = packages(home).join(name);
        if exists(&path) {
            std::fs::rename(&path, path.with_file_name(format!("{name}.dropped-{stamp}")))
                .with_context(|| format!("could not drop {}", path.display()))?;
        }
    }
    if legacy_selected(home) {
        for (old, new) in LEGACY_STATE {
            let path = state(home).join(old);
            if exists(&path) {
                std::fs::rename(&path, path.with_file_name(new)).with_context(|| format!("could not rename {}", path.display()))?;
            }
        }
    }
    match std::fs::remove_file(state(home).join(DROP_LATER)) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err).context("could not finish dropping the old daemon package"),
        _ => Ok(()),
    }
}

/// Leaves a selection for the daemon's next start to drop.
async fn drop_later(home: &Path) -> anyhow::Result<()> {
    // As in `lock`: a plain folder here would stop every later `daemon` command on Windows.
    codex_uds::prepare_private_socket_directory(state(home)).await.context("could not prepare the daemon's folder")?;
    crate::node_pairing::write_private(&state(home).join(DROP_LATER), "").context("could not note the old daemon package")
}

/// Before the daemon may be started: drops a selection an update had to leave because a chat was at
/// work. A daemon that still runs keeps it, unless this command restarts it.
pub(crate) async fn settle(home: &Path, words: &[String]) {
    if !exists(&state(home).join(DROP_LATER)) {
        return;
    }
    let restarts = words == ["app-server", "daemon", "restart"];
    if (restarts || matches!(connect(home).await, Err(Daemon::Stopped)))
        && let Err(err) = drop_selection(home).await
    {
        eprintln!("ragon: the daemon still starts from its old package: {err:#}");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Daemon {
    Stopped,
    Idle { version: String },
    /// Chats at work, a background process counted as work.
    Working { version: String, chats: usize },
    /// It did not say: treated as working.
    Silent(String),
}

async fn connect(home: &Path) -> Result<codex_uds::UnixStream, Daemon> {
    let socket = home.join("app-server-control").join("app-server-control.sock");
    codex_uds::UnixStream::connect(&socket).await.map_err(|err| match err.kind() {
        // Windows calls the network down when the socket's folder is not there.
        ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::NetworkDown => Daemon::Stopped,
        // A path too long for a socket is refused before anything is looked at.
        _ if !exists(&socket) => Daemon::Stopped,
        _ => Daemon::Silent(err.to_string()),
    })
}

/// What the daemon behind the control socket is doing.
async fn daemon(home: &Path) -> Daemon {
    let stream = match connect(home).await {
        Ok(stream) => stream,
        Err(daemon) => return daemon,
    };
    match tokio::time::timeout(ANSWER_WITHIN, ask(stream)).await {
        Ok(Ok(daemon)) => daemon,
        Ok(Err(err)) => Daemon::Silent(format!("{err:#}")),
        Err(_) => Daemon::Silent("it did not answer in time".into()),
    }
}

type Socket = tokio_tungstenite::WebSocketStream<codex_uds::UnixStream>;

async fn call(socket: &mut Socket, id: u64, method: &str, params: Value) -> anyhow::Result<Value> {
    socket.send(Message::Text(json!({ "id": id, "method": method, "params": params }).to_string().into())).await?;
    while let Some(message) = socket.next().await {
        let Message::Text(text) = message? else { continue };
        let mut answer: Value = serde_json::from_str(&text)?;
        // Notifications have no id; a request of the server's own has a method.
        if answer["id"] == json!(id) && answer.get("method").is_none() {
            return match answer.get_mut("result") {
                Some(result) => Ok(result.take()),
                None => bail!("{method}: {}", answer["error"]["message"].as_str().unwrap_or("no result")),
            };
        }
    }
    bail!("it closed the connection")
}

async fn ask(stream: codex_uds::UnixStream) -> anyhow::Result<Daemon> {
    let (mut socket, _) = tokio_tungstenite::client_async("ws://localhost/", stream).await?;
    // `thread/backgroundTerminals/list` is one of the experimental methods.
    let client = json!({
        "clientInfo": { "name": "ragon-daemon-update", "title": null, "version": env!("CARGO_PKG_VERSION") },
        "capabilities": { "experimentalApi": true },
    });
    let hello = call(&mut socket, 0, "initialize", client).await?;
    // `<client>/<version> (<system>) …`
    let agent = hello["userAgent"].as_str().unwrap_or_default();
    let version = agent.split_once('/').and_then(|(_, rest)| rest.split_whitespace().next()).context("it named no version")?;
    let version = as_shown(version);
    socket.send(Message::Text(json!({ "method": "initialized" }).to_string().into())).await?;
    let mut id = 0;
    let mut chats = working(&mut socket, &mut id).await?;
    if chats == 0 {
        tokio::time::sleep(LOOK_AGAIN_AFTER).await;
        chats = working(&mut socket, &mut id).await?;
    }
    let _ = socket.close(None).await;
    Ok(if chats == 0 { Daemon::Idle { version } } else { Daemon::Working { version, chats } })
}

/// How many of the daemon's chats are at work: with a turn running, or with a background process.
async fn working(socket: &mut Socket, id: &mut u64) -> anyhow::Result<usize> {
    let mut chats = 0;
    let mut cursor = Value::Null;
    loop {
        *id += 1;
        let page = call(socket, *id, "thread/loaded/list", json!({ "cursor": cursor })).await?;
        for thread in page["data"].as_array().context("it listed no chats")? {
            *id += 1;
            let read = call(socket, *id, "thread/read", json!({ "threadId": thread })).await?;
            match read["thread"]["status"]["type"].as_str().context("a chat has no status")? {
                "active" => chats += 1,
                // A restart would end a process the chat left running.
                "idle" | "notLoaded" | "systemError" => {
                    *id += 1;
                    let running = call(socket, *id, "thread/backgroundTerminals/list", json!({ "threadId": thread })).await?;
                    chats += usize::from(!running["data"].as_array().context("it listed no processes")?.is_empty());
                }
                other => bail!("a chat has the unknown status {other}"),
            }
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            return Ok(chats);
        }
    }
}

/// `ragon app-server daemon update`: the process's exit code.
pub(crate) async fn run_cli(home: &Path) -> i32 {
    match run(home).await {
        Ok(answer) => {
            println!("{answer}");
            0
        }
        Err(err) => {
            eprintln!("ragon app-server daemon update: {err:#}");
            1
        }
    }
}

/// The answer has the fields of Codex's own (`UpdateOutput`).
async fn run(home: &Path) -> anyhow::Result<Value> {
    #[cfg(windows)]
    if elevated().context("could not tell whether this terminal is elevated")? {
        // Codex starts no daemon from here either: whoever shares it would be an administrator.
        bail!("run this from a terminal without administrator rights");
    }
    // Before the update: a replaced binary's own path names the deleted file.
    let ragon = std::env::current_exe().and_then(|exe| exe.canonicalize()).context("could not find the installed ragon")?;
    if home.join("packages").canonicalize().is_ok_and(|packages| ragon.starts_with(packages)) {
        bail!("run this with the installed ragon, not with the daemon's own copy");
    }
    // What the answer, the script's PATH and the restarted daemon, which tells the name it was started by, call it.
    let named = as_named(&ragon, |path| path.canonicalize());
    let host = crate::node::resolve_host(false).await?;
    let primary = auth::commands::connect(&host, home).await?;
    if auth::plain_to_another_machine(&primary.gate) {
        bail!("the update script is taken over https only, and this machine reached {} over plain http", primary.primary_name());
    }
    let Some(script) = primary.update_script(SCRIPT_PATH).await? else {
        bail!("{} hands out no updates: they are switched off there. Nothing was changed.", primary.primary_name());
    };
    let before = version_of(&ragon);
    run_script(&script, home, &named)?;
    let installed = version_of(&ragon);

    let selected = package_selected(home);
    let answer = |status: &str, running: Option<String>, message: String| {
        json!({ "status": status, "managedCodexPath": named, "installedVersion": installed, "runningVersion": running, "message": message })
    };
    let changed = |changed: bool| if changed { "updated" } else { "noUpdate" };
    let daemon = daemon(home).await;
    if selected && matches!(daemon, Daemon::Working { .. } | Daemon::Silent(_)) {
        drop_later(home).await?;
    }
    let left_alone = |running: Option<String>, why: String| {
        answer(
            changed(selected || installed != before || running.as_deref().is_some_and(|running| !same_release(running, installed.as_deref()))),
            running,
            format!("{why}, so the daemon was not restarted. It uses the installed ragon when it is next started."),
        )
    };
    match daemon {
        Daemon::Working { version, chats } => {
            Ok(left_alone(Some(version), if chats == 1 {
                "A chat is at work (a turn or a background process)".into()
            } else {
                format!("{chats} chats are at work (turns or background processes)")
            }))
        }
        Daemon::Silent(why) => Ok(left_alone(None, format!("The daemon did not say whether a chat is at work ({why})"))),
        Daemon::Stopped => {
            if selected {
                drop_selection(home).await?;
            }
            Ok(answer(changed(selected || installed != before), None, "The daemon is not running. Its next start uses the installed ragon.".into()))
        }
        Daemon::Idle { version } if !selected && installed == before && same_release(&version, installed.as_deref()) => {
            Ok(answer(changed(false), Some(version), "The daemon already runs the installed ragon.".into()))
        }
        Daemon::Idle { .. } => {
            if selected {
                drop_selection(home).await?;
            }
            let running = restart(&named).context("ragon is updated, but the daemon did not restart; `ragon app-server daemon restart` tries again")?;
            Ok(answer(changed(true), running, "The daemon was restarted and runs the installed ragon.".into()))
        }
    }
}

#[cfg(windows)]
fn elevated() -> std::io::Result<bool> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = 0;
    // SAFETY: the pseudo-handle of this process, and an out-pointer that outlives the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the call above gave this process a handle that nothing else closes.
    let token = unsafe { OwnedHandle::from_raw_handle(token as _) };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
    let mut written = 0;
    // SAFETY: the buffer is a TOKEN_ELEVATION and `size` is its size.
    let read = unsafe {
        GetTokenInformation(token.as_raw_handle() as _, TokenElevation, (&mut elevation as *mut TOKEN_ELEVATION).cast(), size, &mut written)
    };
    if read == 0 { Err(std::io::Error::last_os_error()) } else { Ok(elevation.TokenIsElevated != 0) }
}

/// The installed `ragon` as other programs know it: without the prefix of a resolved path on Windows, where that name
/// leads to the same file; `resolve` says where a name leads.
fn as_named(ragon: &Path, resolve: impl Fn(&Path) -> std::io::Result<PathBuf>) -> PathBuf {
    let plain = crate::uninstall::strip_verbatim(ragon);
    if resolve(&plain).is_ok_and(|found| found == ragon) { plain } else { ragon.to_path_buf() }
}

/// A version the daemon gave, as a build from source shows its own.
fn as_shown(version: &str) -> String {
    crate::update::release_form(version).unwrap_or_else(|| version.to_string())
}

/// A patch release's numbers, its candidate and its fourth number, in Cargo's stamp (`0.9.8+1`, `0.9.9-rc.1+2`) or in
/// the release's own form (`0.9.8.1`, `0.9.9.2-rc.1`); `None` for any other version.
fn patch_release(version: &str) -> Option<(&str, &str, u64)> {
    let (rest, stamp) = version.split_once('+').map_or((version, None), |(rest, stamp)| (rest, Some(stamp)));
    let (numbers, candidate) = rest.split_once('-').unwrap_or((rest, ""));
    let (release, fourth) = match stamp {
        Some(stamp) => (numbers, stamp),
        None => {
            let (third, _) = numbers.match_indices('.').nth(2)?;
            (&numbers[..third], &numbers[third + 1..])
        }
    };
    Some((release, candidate, fourth.parse().ok()?))
}

/// Whether the daemon's version is the installed one. The daemon gives Cargo's stamp, the installed program the release
/// it was built as, a build from source with its commit: they spell one release differently.
fn same_release(running: &str, installed: Option<&str>) -> bool {
    let running = crate::update::strip_build_commit(running);
    installed.map(crate::update::strip_build_commit).is_some_and(|installed| {
        installed == running || patch_release(installed).is_some_and(|release| patch_release(running) == Some(release))
    })
}

/// The last word of `ragon --version`.
fn version_of(ragon: &Path) -> Option<String> {
    let output = Command::new(ragon).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&output.stdout).split_whitespace().last().map(str::to_string)
}

/// Both primary install scripts look for `ragon` in PATH: the invoked install is found there first.
fn script_path(path: OsString, ragon: &Path) -> anyhow::Result<OsString> {
    let own = ragon.parent().context("the installed ragon has no parent directory")?;
    std::env::join_paths(std::iter::once(own.to_path_buf()).chain(std::env::split_paths(&path)))
        .context("could not set PATH for the update script")
}

/// Runs the primary's script as the daemon's own updater does; what it prints goes to stderr.
fn run_script(script: &[u8], home: &Path, ragon: &Path) -> anyhow::Result<()> {
    #[cfg(not(windows))]
    let mut command = {
        let mut command = Command::new("/bin/sh");
        command.arg("-s");
        command
    };
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new(ragon_safegit::programs::powershell());
        command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command"]);
        command.arg("try { Invoke-Expression ([Console]::In.ReadToEnd()) } catch { Write-Error $_; exit 1 }");
        command
    };
    command.env("PATH", script_path(std::env::var_os("PATH").unwrap_or_default(), ragon)?);
    let mut child = command
        .env("CODEX_HOME", home)
        .env("CODEX_INSTALL_IF_LATEST", "1")
        .env("CODEX_INSTALL_DAEMON_ONLY", "1")
        .stdin(Stdio::piped())
        .stdout(std::io::stderr())
        .spawn()
        .context("could not start the update")?;
    let written = child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(script));
    let status = child.wait().context("could not wait for the update")?;
    if !status.success() {
        bail!("the update failed ({status}); the daemon was left as it was");
    }
    written.context("could not hand the script to the shell")
}

/// A new process, so that the daemon is the updated binary and Codex takes its own lock. It has
/// this terminal's environment, which decides who may share the daemon (daemon_env.rs).
fn restart(ragon: &Path) -> anyhow::Result<Option<String>> {
    // The daemon would hold this command's own output open, and who reads it would wait for its end.
    #[cfg(windows)]
    ragon_supervisor::cli::keep_std_handles_from_children();
    let output = Command::new(ragon)
        .args(["app-server", "daemon", "restart"])
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .context("could not start ragon")?;
    if !output.status.success() {
        bail!("`ragon app-server daemon restart` failed ({})", output.status);
    }
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    Ok(answer["appServerVersion"].as_str().map(as_shown))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A home with these files. The daemon's folder is made as Codex makes it: Windows refuses one
    /// that others can open.
    async fn home(files: &[&str]) -> tempfile::TempDir {
        // A socket's path has at most 104 bytes on a Mac, which the case's own folder there fills.
        #[cfg(unix)]
        let home = tempfile::tempdir_in("/tmp").unwrap();
        #[cfg(not(unix))]
        let home = tempfile::tempdir().unwrap();
        if files.iter().any(|file| file.starts_with("app-server-daemon/")) {
            codex_uds::prepare_private_socket_directory(state(home.path())).await.unwrap();
        }
        for file in files {
            let path = home.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, file).unwrap();
        }
        home
    }

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn daemon_versions_match_without_the_build_commit() {
        for (installed, running, same) in [
            (Some("0.9.12+g26f982993207"), "0.9.12", true),
            (Some("0.9.12+g26f982993207"), "0.9.11", false),
            (Some("0.9.9.2"), "0.9.9+2", true),
            (Some("0.9.12+custom"), "0.9.12", false),
            (Some("0.9.12+g26f98299320"), "0.9.12", false),
            (Some("0.9.12+g26f98299320z"), "0.9.12", false),
            (None, "0.9.12", false),
        ] {
            assert_eq!(same_release(running, installed), same, "{installed:?} vs {running}");
        }
    }

    #[test]
    fn only_the_plain_command_is_answered_here() {
        assert!(asked(&words("app-server daemon update")));
        for other in ["app-server daemon update --from-cli", "app-server daemon update --help", "app-server daemon restart", "app-server daemon", "update"] {
            assert!(!asked(&words(other)), "{other}");
        }
    }

    #[test]
    async fn a_pinned_package_is_dropped_and_kept_on_disk() {
        let home = home(&["packages/app-server-daemon/releases/1.0.0/bin/codex", "packages/app-server-daemon/auto-update-version", "app-server-daemon/daemon.pid"]).await;
        let packages = packages(home.path());
        #[cfg(unix)]
        std::os::unix::fs::symlink("releases/1.0.0", packages.join("current")).unwrap();
        #[cfg(not(unix))]
        std::fs::create_dir(packages.join("current")).unwrap();
        assert!(package_selected(home.path()));

        drop_selection(home.path()).await.unwrap();

        assert!(!package_selected(home.path()));
        // Codex keeps an old updater alive while the marker is there.
        assert!(!exists(&packages.join("auto-update-version")));
        assert!(packages.join("releases/1.0.0/bin/codex").is_file());
        assert!(state(home.path()).join("daemon.pid").is_file());
    }

    #[test]
    async fn a_legacy_daemon_keeps_its_record_under_the_new_name() {
        // The log alone, left by a stopped daemon, selects the legacy package too.
        for files in [&["app-server-daemon/app-server.stderr.log"][..], &["app-server-daemon/app-server.pid", "app-server-daemon/app-server-updater.pid"]] {
            let home = home(files).await;
            assert!(package_selected(home.path()));
            drop_selection(home.path()).await.unwrap();
            assert!(!package_selected(home.path()));
            for file in files {
                let new = file.rsplit('/').next().unwrap().replace("app-server-updater", "daemon-updater").replace("app-server", "daemon");
                assert_eq!(std::fs::read_to_string(state(home.path()).join(new)).unwrap(), *file);
            }
        }
    }

    #[test]
    async fn a_legacy_record_beside_a_daemon_that_ran_is_left_alone() {
        let home = home(&["app-server-daemon/app-server.pid", "app-server-daemon/daemon.pid"]).await;
        assert!(!package_selected(home.path()));
        drop_selection(home.path()).await.unwrap();
        assert_eq!(std::fs::read_to_string(state(home.path()).join("daemon.pid")).unwrap(), "app-server-daemon/daemon.pid");
        assert!(state(home.path()).join("app-server.pid").is_file());
    }

    /// A daemon that does not answer may have no folder yet, and Windows refuses one that is not
    /// private to the user, for good.
    #[test]
    async fn a_selection_left_for_later_makes_the_daemons_folder_private() {
        let home = tempfile::tempdir().unwrap();
        drop_later(home.path()).await.unwrap();
        assert!(exists(&state(home.path()).join(DROP_LATER)));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(state(home.path())).unwrap().permissions().mode() & 0o777, 0o700);
        }
        drop_selection(home.path()).await.unwrap();
        assert!(!exists(&state(home.path()).join(DROP_LATER)));
    }

    #[test]
    async fn a_selection_left_by_an_update_is_dropped_once_no_daemon_runs() {
        let left = home(&["app-server-daemon/app-server.pid", "app-server-daemon/drop-selection"]).await;
        settle(left.path(), &words("app-server daemon start")).await;
        assert!(!package_selected(left.path()));
        assert!(!exists(&state(left.path()).join(DROP_LATER)));

        // Nothing was left by an update: the selection is the user's.
        let own = home(&["app-server-daemon/app-server.pid"]).await;
        settle(own.path(), &words("app-server daemon start")).await;
        assert!(package_selected(own.path()));
    }

    /// #3031: a socket's path that is too long for the system is refused before anything is looked at, which
    /// says nothing about a daemon.
    #[test]
    async fn no_daemon_runs_where_a_long_path_has_no_socket() {
        let folder = home(&["app-server-daemon/app-server.pid", "app-server-daemon/drop-selection"]).await;
        let long = folder.path().join("x".repeat(120));
        std::fs::create_dir(&long).unwrap();
        std::fs::rename(state(folder.path()), state(&long)).unwrap();
        settle(&long, &words("app-server daemon start")).await;
        assert!(!package_selected(&long));
        assert!(!exists(&state(&long).join(DROP_LATER)));

        // Something is there: whether a daemon is behind it cannot be asked.
        std::fs::create_dir(long.join("app-server-control")).unwrap();
        std::fs::write(long.join("app-server-control/app-server-control.sock"), "").unwrap();
        assert!(matches!(connect(&long).await, Err(Daemon::Silent(_))));
    }

    /// A daemon that answers each request with what `answer` makes of its method.
    #[cfg(unix)]
    async fn answering(home: &Path, answer: impl Fn(&str, &Value) -> Value + Send + 'static) -> Daemon {
        let socket = home.join("app-server-control/app-server-control.sock");
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(Message::Text(text))) = socket.next().await {
                let request: Value = serde_json::from_str(&text).unwrap();
                let Some(id) = request.get("id") else { continue };
                let mut reply = answer(request["method"].as_str().unwrap(), &request["params"]);
                reply["id"] = id.clone();
                // Another client's traffic comes in between.
                socket.send(Message::Text(json!({ "method": "turn/started", "params": {} }).to_string().into())).await.unwrap();
                socket.send(Message::Text(reply.to_string().into())).await.unwrap();
            }
        });
        let found = daemon(home).await;
        server.abort();
        found
    }

    #[cfg(unix)]
    fn two_pages(second: &str, method: &str, params: &Value) -> Value {
        json!({ "result": match method {
            "initialize" => json!({ "userAgent": "ragon-daemon-update/0.9.11 (Linux) x" }),
            "thread/loaded/list" if params["cursor"].is_null() => json!({ "data": ["a"], "nextCursor": "more" }),
            "thread/loaded/list" => json!({ "data": ["b"], "nextCursor": null }),
            "thread/backgroundTerminals/list" => json!({ "data": [], "nextCursor": null }),
            _ => json!({ "thread": { "status": { "type": if params["threadId"] == "b" { second } else { "idle" } } } }),
        } })
    }

    #[cfg(unix)]
    #[test]
    async fn a_daemon_says_whether_a_chat_is_at_work() {
        let version = "0.9.11".to_string();
        let idle = answering(home(&[]).await.path(), |method, params| two_pages("idle", method, params)).await;
        assert_eq!(idle, Daemon::Idle { version: version.clone() });
        // On the second page of the list.
        let working = answering(home(&[]).await.path(), |method, params| two_pages("active", method, params)).await;
        assert_eq!(working, Daemon::Working { version, chats: 1 });
        assert_eq!(daemon(home(&[]).await.path()).await, Daemon::Stopped);
    }

    /// An idle daemon that names itself with this version.
    #[cfg(unix)]
    async fn idle_with(version: &'static str) -> String {
        let idle = answering(home(&[]).await.path(), move |method, params| match method {
            "initialize" => json!({ "result": { "userAgent": format!("ragon-daemon-update/{version} (Linux) x") } }),
            _ => two_pages("idle", method, params),
        })
        .await;
        let Daemon::Idle { version } = idle else { panic!("{idle:?}") };
        version
    }

    /// #1357: the daemon names Cargo's stamp, and `ragon --version` the release: as `update::shown_version` makes it
    /// of the stamp in a build from source, or as the release workflow gave it. Taken for two versions, an idle
    /// daemon would be restarted by every update.
    #[cfg(unix)]
    #[test]
    async fn an_idle_daemon_of_the_installed_release_is_known_as_that() {
        let one = [
            ("0.9.8", "0.9.8"),
            ("0.9.8+1", "0.9.8.1"),
            // Cargo keeps the zero, the shown version does not.
            ("0.9.8+01", "0.9.8.1"),
            ("0.9.9-rc.1", "0.9.9-rc.1"),
            // A candidate of a patch release: built from source, and built as a release.
            ("0.9.9-rc.1+2", "0.9.9-rc.1+2"),
            ("0.9.9-rc.1+2", "0.9.9.2-rc.1"),
            ("0.9.8+abc", "0.9.8+abc"),
        ];
        let two = [
            ("0.9.8", "0.9.8.1"),
            ("0.9.8+1", "0.9.8"),
            ("0.9.8+1", "0.9.8.2"),
            ("0.9.8+1", "0.9.8.10"),
            ("0.9.9-rc.1+2", "0.9.9.2"),
            ("0.9.9-rc.1+2", "0.9.9.2-rc.2"),
            ("0.9.9-rc.1", "0.9.9.1"),
            ("0.9.8+abc", "0.9.8"),
        ];
        // Side by side: each daemon is looked at twice, two seconds apart.
        let cases = one.map(|case| (case, true)).into_iter().chain(two.map(|case| (case, false)));
        let asked = futures::future::join_all(cases.map(|((stamp, installed), same)| async move { (stamp, idle_with(stamp).await, installed, same) })).await;
        let wrong: Vec<_> = asked.iter().filter(|(_, running, installed, same)| same_release(running, Some(installed)) != *same).collect();
        assert!(wrong.is_empty(), "(stamp, running, installed, the same): {wrong:?}");
        assert!(!same_release("0.9.8", None));
    }

    /// The version in the answer is the daemon's own, as a build from source shows it.
    #[cfg(unix)]
    #[test]
    async fn a_daemons_version_is_shown_as_its_own_program_shows_it() {
        let stamps = ["0.9.8+1", "0.9.8+01", "0.9.9-rc.1+2", "0.9.8", "0.9.8+abc"];
        let shown = futures::future::join_all(stamps.map(idle_with)).await;
        assert_eq!(shown, ["0.9.8.1", "0.9.8.1", "0.9.9-rc.1+2", "0.9.8", "0.9.8+abc"]);
    }

    /// #1357: Codex and the install script know the folder without the prefix a resolved path has on Windows.
    #[test]
    fn the_installed_ragon_is_named_without_the_verbatim_prefix() {
        // What Windows answers when the plain name leads to the same file.
        let same = |path: &Path| Ok(PathBuf::from(format!(r"\\?\{}", path.display())));
        assert_eq!(as_named(Path::new(r"\\?\C:\Users\a\ragon.exe"), same), Path::new(r"C:\Users\a\ragon.exe"));
        // A share has no shorter name that is the same place for every program.
        let share = Path::new(r"\\?\UNC\server\share\ragon.exe");
        assert_eq!(as_named(share, |path| Ok(path.to_path_buf())), share);
        assert_eq!(as_named(Path::new("/usr/bin/ragon"), |path| Ok(path.to_path_buf())), Path::new("/usr/bin/ragon"));
    }

    /// Without the prefix Windows drops a dot at a name's end: `C:\a.` is then the folder `C:\a`.
    #[test]
    fn a_name_that_leads_to_another_file_keeps_the_verbatim_prefix() {
        let resolved = Path::new(r"\\?\C:\a.\ragon.exe");
        assert_eq!(as_named(resolved, |_| Ok(PathBuf::from(r"\\?\C:\a\ragon.exe"))), resolved);
        assert_eq!(as_named(resolved, |_| Err(ErrorKind::NotFound.into())), resolved);
    }

    /// The same on a real disk: the program that is asked, and the folder the script gets, are the installed ones.
    #[cfg(windows)]
    #[test]
    fn a_ragon_in_a_folder_only_a_verbatim_path_can_name_is_still_reached() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        for name in ["plain", "dotted."] {
            std::fs::create_dir(root.join(name)).unwrap();
            let ragon = root.join(name).join("ragon.exe");
            std::fs::write(&ragon, name).unwrap();
            let named = as_named(&ragon.canonicalize().unwrap(), |path| path.canonicalize());
            assert_eq!(std::fs::read_to_string(&named).unwrap(), name);
            assert_eq!(named.to_string_lossy().starts_with(r"\\?\"), name == "dotted.");
            let path = script_path(r"C:\Windows".into(), &named).unwrap();
            let first = std::env::split_paths(&path).next().unwrap();
            assert_eq!(std::fs::read_to_string(first.join("ragon.exe")).unwrap(), name);
        }
    }

    #[test]
    fn the_script_finds_the_installed_ragon_first_on_its_path() {
        let folder = std::env::temp_dir();
        let path = std::env::join_paths([folder.join("first"), folder.join("second")]).unwrap();
        let found: Vec<_> = std::env::split_paths(&script_path(path, &folder.join("own").join("ragon")).unwrap()).collect();
        assert_eq!(found, [folder.join("own"), folder.join("first"), folder.join("second")]);
    }

    #[cfg(unix)]
    #[test]
    async fn a_chat_that_took_its_turn_just_now_is_at_work() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static READS: AtomicUsize = AtomicUsize::new(0);
        // The daemon still calls it idle when it is first asked.
        let working = answering(home(&[]).await.path(), |method, params| {
            let seen = READS.fetch_add(usize::from(method == "thread/read"), Ordering::Relaxed);
            two_pages(if seen < 2 { "idle" } else { "active" }, method, params)
        })
        .await;
        assert_eq!(working, Daemon::Working { version: "0.9.11".into(), chats: 1 });
    }

    #[cfg(unix)]
    #[test]
    async fn a_daemon_that_does_not_say_is_not_taken_for_idle() {
        let refused = answering(home(&[]).await.path(), |method, params| match method {
            "thread/read" => json!({ "error": { "code": -1, "message": "unknown method" } }),
            _ => two_pages("idle", method, params),
        })
        .await;
        assert!(matches!(&refused, Daemon::Silent(why) if why.contains("unknown method")), "{refused:?}");
        let unknown = answering(home(&[]).await.path(), |method, params| match method {
            "thread/read" => json!({ "result": { "thread": {} } }),
            _ => two_pages("idle", method, params),
        })
        .await;
        assert!(matches!(unknown, Daemon::Silent(_)), "{unknown:?}");
    }

    /// #6352: a restart ends a chat's background processes, so an idle chat that has one is at work. The
    /// method is experimental: a daemon refuses it to a client that did not say it takes such methods.
    #[cfg(unix)]
    #[test]
    async fn an_idle_chat_with_a_background_process_is_at_work() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static EXPERIMENTAL: AtomicBool = AtomicBool::new(false);
        let working = answering(home(&[]).await.path(), |method, params| match method {
            "initialize" => {
                EXPERIMENTAL.store(params["capabilities"]["experimentalApi"] == json!(true), Ordering::Relaxed);
                two_pages("idle", method, params)
            }
            "thread/backgroundTerminals/list" if !EXPERIMENTAL.load(Ordering::Relaxed) => {
                json!({ "error": { "code": -1, "message": "requires experimentalApi capability" } })
            }
            "thread/backgroundTerminals/list" if params["threadId"] == "b" => {
                json!({ "result": { "data": [{ "processId": "1", "command": "serve" }], "nextCursor": null } })
            }
            _ => two_pages("idle", method, params),
        })
        .await;
        assert_eq!(working, Daemon::Working { version: "0.9.11".into(), chats: 1 });
    }
}
