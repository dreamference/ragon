//! `ragon app`: opens Ragon's desktop window, `ragon-app`.
//!
//! Upstream `codex app` opens the upstream vendor's closed-source desktop app, and is compiled only
//! on macOS and Windows. Ragon's own window is the Electron app in `desktop/electron`
//! (`ragon-app`, specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md), so the launcher answers `app`
//! itself before Codex parses the command line. It does what `ragon-admin desktop run` does before
//! opening the window, minus building it: empty the webview's HTTP cache.
//!
//! The app has one window with two views on the app's own `ragon app-server`. Ask
//! (specs/DREAMFERENCE_RAGON_ASK.md §18.6) is questions with no project;
//! `ragon app` alone opens it. Work is the coding agent (specs/DREAMFERENCE_RAGON_DESKTOP.md):
//! `ragon app --work`, `ragon app <folder>` and `ragon app --thread <id>` open it. Both wait for the model server on the window's start-up screen rather than refusing.
//!
//! The app's output goes to `$CODEX_HOME/log/ragon-app.log`, and `ragon app` watches it for its first
//! seconds: when Chromium cannot start its sandbox (Ubuntu refuses a user namespace to a program
//! without an AppArmor profile) its zygote aborts before the app's own code runs, and with the
//! output thrown away `ragon app` returned as if the window had opened (1.7 Linux tests).

use anyhow::{Context, bail};
use std::ffi::OsStr;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
#[cfg(all(test, unix))]
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

/// The executable and the desktop entry `ragon-admin desktop install` registers for it.
const EXECUTABLE: &str = "ragon-app";
const DESKTOP_ENTRY: &str = "ragon-app.desktop";

/// The app's data directory's name, its identifier (`desktop/electron/app.json`); where it is, is
/// [`data_dir_for`]. Its HTTP cache is emptied when Ask is opened, so a window never shows a page
/// from before an upgrade. Chromium's `Cookies` file beside it is left alone.
const WEBVIEW_DATA_DIR: &str = "dev.dreamference.ragon";
const WEBVIEW_CACHE_DIR: &str = "Cache";

/// The app's stdout and stderr, under `$CODEX_HOME/log`, replaced at each `ragon app`.
const LOG_FILE: &str = "ragon-app.log";

/// How long `ragon app` watches the app it started. A sandbox failure ends it within a second; a
/// second `ragon app` hands its arguments to the open window and exits 0 just as fast, which is
/// success.
const STARTUP_WATCH: Duration = Duration::from_secs(3);

/// How many of the log's last lines a failure shows.
const TAIL_LINES: usize = 12;

/// What Chromium prints when it cannot start its sandbox.
const SANDBOX_FAILURES: [&str; 3] = ["No usable sandbox", "zygote_host", "setuid sandbox"];

/// Setuid sandbox helpers that Chromium-based programs install as root, by their default paths.
/// Chromium uses one in place of its user-namespace sandbox when `CHROME_DEVEL_SANDBOX` names it
/// and the app's binary belongs to the user (an unpacked build); the protocol between them has not
/// changed in years. This is Chromium's own documented route for builds without a profile
/// (docs/security/apparmor-userns-restrictions.md, "Option 3"), measured: an
/// unprofiled copy of the app started with Google Chrome's helper, its zygote in new PID and
/// network namespaces and its renderer under seccomp (specs/DREAMFERENCE_RAGON_NO_SUDO.md).
const SETUID_HELPERS: [(&str, &str); 9] = [
    ("Google Chrome", "/opt/google/chrome/chrome-sandbox"),
    ("Microsoft Edge", "/opt/microsoft/msedge/msedge-sandbox"),
    ("Brave", "/opt/brave.com/brave/chrome-sandbox"),
    ("Vivaldi", "/opt/vivaldi/vivaldi-sandbox"),
    ("Chromium", "/usr/lib/chromium/chrome-sandbox"),
    ("Visual Studio Code", "/usr/share/code/chrome-sandbox"),
    ("Slack", "/usr/lib/slack/chrome-sandbox"),
    ("Discord", "/usr/share/discord/chrome-sandbox"),
    ("Signal", "/opt/Signal/chrome-sandbox"),
];

/// The variable that hands Chromium a setuid sandbox helper.
const HELPER_VARIABLE: &str = "CHROME_DEVEL_SANDBOX";

/// The script `forge.config.js` copies beside an unpacked build's binary.
const PROFILE_SCRIPT: &str = "install-sandbox-profile.sh";

/// How the app's Chromium sandbox can start on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChromiumSandbox {
    /// User namespaces are not restricted here, or a profile lets the binary create one.
    Ready,
    /// No profile, but a root-owned setuid helper is installed and the binary is the user's.
    Helper { owner: String, path: PathBuf },
    /// Neither: the app aborts at start with "No usable sandbox!".
    Missing,
}

/// Decides from the facts: the sysctl, a covering profile, who owns the binary, a helper found.
pub fn chromium_sandbox(restricted: bool, covered: bool, user_owned: bool, helper: Option<(&str, &Path)>) -> ChromiumSandbox {
    if !restricted || covered {
        return ChromiumSandbox::Ready;
    }
    match helper {
        // Chromium reads the variable only for a binary the user owns (setuid_sandbox_host.cc).
        Some((owner, path)) if user_owned => ChromiumSandbox::Helper {
            owner: owner.to_string(),
            path: path.to_path_buf(),
        },
        _ => ChromiumSandbox::Missing,
    }
}

/// What `ragon app` says before starting the app, for each case, and what fixes it for good.
pub fn sandbox_lines(sandbox: &ChromiumSandbox, binary: &Path) -> Vec<String> {
    let fix = match binary.parent().map(|dir| dir.join(PROFILE_SCRIPT)).filter(|script| script.is_file()) {
        Some(script) => format!("an administrator runs {} once (--print shows what it does)", script.display()),
        None => "from a checkout, ragon-admin desktop install (sudo, once)".to_string(),
    };
    match sandbox {
        ChromiumSandbox::Ready => Vec::new(),
        ChromiumSandbox::Helper { owner, path } => vec![
            format!("💡 No AppArmor profile lets {} create Chromium's sandbox; using {owner}'s setuid sandbox helper instead ({path}), another vendor's root-owned program, which Chromium calls slightly weaker than its own sandbox.", binary.display(), path = path.display()),
            format!("   For the app's own sandbox, {fix}."),
        ],
        ChromiumSandbox::Missing => vec![
            format!("⚠️ No AppArmor profile lets {} create Chromium's sandbox (kernel.apparmor_restrict_unprivileged_userns=1), and no setuid sandbox helper from a Chromium browser can stand in for it (none is installed, or the binary is not yours, which Chromium requires): the app will stop at start.", binary.display()),
            format!("   The fix: {fix}."),
        ],
    }
}

/// The facts for `executable` on this machine, read without root.
#[cfg(target_os = "linux")]
pub fn chromium_sandbox_now(executable: &Path) -> (PathBuf, ChromiumSandbox) {
    use std::os::unix::fs::MetadataExt;
    let binary = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let restricted = std::fs::read_to_string(crate::userns::USERNS_SYSCTL).is_ok_and(|value| value.trim() == "1");
    if !restricted {
        return (binary, ChromiumSandbox::Ready);
    }
    let covered = covering_profile(Path::new(crate::userns::APPARMOR_DIR), &binary).is_some();
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let user_owned = binary.metadata().is_ok_and(|meta| meta.uid() == uid);
    let helper = SETUID_HELPERS.iter().find(|(_, path)| {
        Path::new(path)
            .metadata()
            .is_ok_and(|meta| meta.is_file() && meta.uid() == 0 && meta.mode() & 0o4000 != 0)
    });
    let sandbox = chromium_sandbox(restricted, covered, user_owned, helper.map(|(owner, path)| (*owner, Path::new(*path))));
    (binary, sandbox)
}

/// A profile file in `dir` that lets `binary` create a user namespace: one naming its quoted path
/// (the `.deb`'s, `ragon-admin desktop install`'s, the unpacked build's script's) or attaching to it
/// unquoted, with `userns,` in it. The test `DesktopInstaller.covering_profile()` makes.
pub fn covering_profile(dir: &Path, binary: &Path) -> Option<PathBuf> {
    let quoted = format!("\"{}\"", binary.display());
    let attaching = crate::userns::profiles_attaching(dir, binary);
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(Result::ok).map(|entry| entry.path()).collect();
    names.sort();
    names.into_iter().find(|path| {
        std::fs::read_to_string(path).is_ok_and(|text| {
            text.contains("userns,") && (text.contains(&quoted) || attaching.contains(path))
        })
    })
}

/// Which view `ragon app` opens the window on: Ask, or Work with the arguments `ragon-app` takes
/// for it (`--work`, `--cwd <folder>`, `--thread <id>`).
#[derive(Debug, PartialEq)]
pub enum Window {
    Ask,
    Work(Vec<String>),
}

/// Reads `ragon app`'s arguments. A folder must exist; it is passed on as an absolute path, since
/// `ragon-app` starts in its own working directory.
pub fn window(args: &[String]) -> Result<Window, String> {
    let mut work = false;
    let mut ask = false;
    let mut forwarded = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--work" => work = true,
            "--ask" => ask = true,
            "--thread" => {
                let id = rest.next().ok_or("--thread needs a thread id")?;
                forwarded.extend(["--thread".to_string(), id.clone()]);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            folder => {
                let path = std::fs::canonicalize(folder).map_err(|error| format!("{folder}: {error}"))?;
                if !path.is_dir() {
                    return Err(format!("{folder} is not a folder"));
                }
                forwarded.extend(["--cwd".to_string(), path.display().to_string()]);
            }
        }
    }
    if ask && (work || !forwarded.is_empty()) {
        return Err("--ask opens Ask, which takes no folder or thread".to_string());
    }
    if work || !forwarded.is_empty() {
        forwarded.insert(0, "--work".to_string());
        return Ok(Window::Work(forwarded));
    }
    Ok(Window::Ask)
}

/// Finds the HTTPS gate of the primary with this id; it may block on the network.
type PrimaryFinder = Arc<dyn Fn(PathBuf, String) -> FoundGate + Send + Sync>;

/// The gate of the primary, when it is found.
type FoundGate = std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send>>;

/// The machine `ragon app` works on: its platform, where the app is, what installs it and where
/// its primary is. The tests describe one of their own.
struct Desktop<'a> {
    os: &'a str,
    arch: &'a str,
    /// Ragon's home: its `config.toml`, sign-in and pinned certificates.
    home: Option<PathBuf>,
    /// The user's `Applications` folder, where the macOS app is installed.
    applications: Option<PathBuf>,
    /// The folder of the `ragon` command; the record of the app is beside it.
    install_dir: Option<PathBuf>,
    /// The issuer named in the environment, ahead of the configured node.
    issuer: Option<String>,
    /// The model server's host, when neither the environment nor `config.toml` names a node.
    host: &'a (dyn Fn() -> Option<String> + Sync),
    find_primary: PrimaryFinder,
    /// The installed app, including a locally installed macOS bundle.
    find_app: &'a (dyn Fn() -> Option<PathBuf> + Sync),
    /// Runs one tool of the macOS installation.
    run_tool: &'a (dyn Fn(&str, &[&OsStr]) -> anyhow::Result<()> + Sync),
    /// Runs the Windows installer.
    run_setup: &'a (dyn Fn(&Path) -> anyhow::Result<()> + Sync),
    release_keys: &'a (dyn Fn() -> anyhow::Result<Vec<[u8; 32]>> + Sync),
    log: &'a (dyn Fn() -> Option<PathBuf> + Sync),
}

/// What `/app` puts before `--thread`: this option, the session's root session and its folder. With
/// them the installer can ask the level that session is at; without them it installs nothing.
const FROM_SESSION: &str = "--from-session";

/// The exit code when the app is not installed and `/airgapped` keeps it from being fetched.
const REFUSED: i32 = 3;

/// How long the installer looks for the level before it fetches nothing. A level that is on is refused
/// as soon as the files and folders that say so have settled.
const LEVEL_WAIT: Duration = Duration::from_secs(5);

/// Why nothing may be fetched; [`open_on`] ends with [`REFUSED`].
#[derive(Debug)]
struct Refused(&'static str);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Refused {}

/// The sessions and folders that `ragon app` was asked to open: their level decides, with the one
/// of new sessions, whether the app may be fetched.
struct Origin {
    ids: Vec<String>,
    folders: Vec<PathBuf>,
    /// Whether all that decides the level is here: a thread's id does not say where it works.
    known: bool,
}

impl Origin {
    fn new(window: &Window, session: Option<(&str, &Path)>) -> Self {
        let mut origin = Self { ids: Vec::new(), folders: Vec::new(), known: true };
        if let Window::Work(args) = window {
            for pair in args.windows(2) {
                match pair[0].as_str() {
                    "--thread" => origin.ids.push(pair[1].clone()),
                    "--cwd" => origin.folders.push(pair[1].clone().into()),
                    _ => {}
                }
            }
        }
        if !origin.ids.is_empty() {
            origin.known = origin.ids.len() == 1 && session.is_some();
        }
        if let Some((root, folder)) = session {
            origin.ids.push(root.to_string());
            origin.folders.push(folder.to_path_buf());
        }
        origin
    }

    fn may_fetch(&self) -> Result<(), Refused> {
        if crate::airgapped::resolve(None).level == crate::airgapped::Level::On {
            return Err(Refused("downloads are disabled while /airgapped is on"));
        }
        if self.ids.is_empty() && self.folders.is_empty() {
            return Ok(());
        }
        let ids: Vec<&str> = self.ids.iter().map(String::as_str).collect();
        let folders: Vec<&Path> = self.folders.iter().map(PathBuf::as_path).collect();
        // A folder that is not here, as a remote session's, has settings that cannot be read.
        let open = self.known
            && folders.iter().all(|folder| folder.is_dir())
            && ragon_airgapped::Open::now_within(&ids, &folders, LEVEL_WAIT).is_some();
        open.then_some(()).ok_or(Refused(
            "/airgapped is on for this session or folder, or its level cannot be read here; run ragon app in a shell to install the app first",
        ))
    }
}

/// `/app` in the terminal: `ragon app` on `thread`, whose root session is `root` and which works in
/// `folder`, `None` when that is on another machine: a folder of the same name here has other
/// settings. Then, or when its level was fixed at `on` at its launch, the session says neither, and
/// nothing is installed. No pipes: on Windows the window would inherit them and hold them open.
pub fn open_from_session(ragon: &Path, thread: &str, root: Option<&str>, folder: Option<&Path>) -> Result<(), String> {
    let mut command = ragon_safegit::programs::given(ragon).map_err(|error| error.to_string())?;
    command.arg("app");
    if let Some((root, folder)) = root.zip(folder).filter(|_| crate::airgapped::open_at_launch()) {
        command.args([FROM_SESSION, root]).arg(folder);
    }
    let status = command
        .args(["--thread", thread])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| format!("could not run `ragon app`: {err}"))?;
    match status.code() {
        Some(0) => Ok(()),
        Some(REFUSED) => Err("the Desktop app is not installed, and this session may not fetch it: /airgapped is on for it, or its level cannot be read on this machine; run `ragon app` in a shell to install it first".to_string()),
        _ => Err(format!("`ragon app --thread {thread}` failed ({status}); run it in a shell to see why")),
    }
}

/// The root session and the folder that [`FROM_SESSION`] names, and the arguments after them.
fn from_session(args: &[String]) -> (Option<(&str, &Path)>, &[String]) {
    match args {
        [flag, root, folder, rest @ ..] if flag == FROM_SESSION => {
            (Some((root.as_str(), Path::new(folder))), rest)
        }
        _ => (None, args),
    }
}

/// Whether `ragon app <args>` may fetch a missing app: what [`install_desktop`] asks before it does.
/// Public for the terminal's tests, which put what `/app` really runs to it.
#[doc(hidden)]
pub fn may_fetch(args: &[String]) -> Result<(), String> {
    let (session, args) = from_session(args);
    let (window, _) = app_request(args, true)?;
    Origin::new(&window, session).may_fetch().map_err(|refused| refused.to_string())
}

/// Handles `ragon app [args...]` and returns the process exit code.
pub async fn open(args: &[String]) -> i32 {
    let desktop = Desktop {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        home: codex_utils_home_dir::find_codex_home()
            .ok()
            .map(|home| home.as_path().to_path_buf()),
        applications: home_dir().map(|home| home.join("Applications")),
        install_dir: std::env::current_exe()
            .and_then(|exe| exe.canonicalize())
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf)),
        issuer: crate::auth::signin_rpc::issuer(),
        host: &crate::configured_vllm_host,
        find_primary: Arc::new(|home, id| Box::pin(crate::remote_default::primary_gate(home, id))),
        find_app: &|| installed_app(find_executable, find_macos_app),
        run_tool: &crate::update::run_tool,
        run_setup: &crate::update::install_app_from_setup,
        release_keys: &crate::release_signature::trusted_keys,
        log: &log_path,
    };
    open_on(args, &desktop).await
}

/// [`open`] on the machine `desktop` describes.
async fn open_on(args: &[String], desktop: &Desktop<'_>) -> i32 {
    let (session, args) = from_session(args);
    let config = desktop
        .home
        .as_ref()
        .and_then(|home| std::fs::read_to_string(home.join("config.toml")).ok());
    let install_enabled = installer_enabled(config.as_deref(), desktop.os, desktop.arch);
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("Open Ragon's desktop window (ragon-app).\n");
        println!("Usage: ragon app [--ask]                Ask: questions with no project");
        println!(
            "       ragon app --work [<folder>]      the coding agent (Work), on a project folder"
        );
        println!("       ragon app --thread <id>          a thread in Work");
        if install_enabled {
            println!("       ragon app [<folder>] [--download-url <url>]  install if missing");
            println!(
                "       Use a release installer URL beside its signed SHA256SUMS and SHA256SUMS.sig."
            );
        }
        return 0;
    }
    let (window, download_url) = match app_request(args, install_enabled) {
        Ok(window) => window,
        Err(error) => {
            eprintln!("❌ ragon app: {error}");
            return 2;
        }
    };

    let existing = (desktop.find_app)();
    let download = install_enabled
        .then(|| install_desktop(download_url.as_deref(), config.as_deref(), desktop, Origin::new(&window, session)));
    let executable = match app_executable(existing, download).await {
        Ok(Some(executable)) => executable,
        Ok(None) => {
            eprintln!("❌ ragon-app is not installed.");
            eprintln!("💡 {}", install_hint(cfg!(windows)));
            return 1;
        }
        Err(error) => {
            eprintln!("❌ Could not install ragon-app: {error:#}");
            return if error.is::<Refused>() { REFUSED } else { 1 };
        }
    };
    // Nothing to check first: the app starts its own app-server, and says in its window
    // what it is waiting for.
    if window == Window::Ask {
        if let Some(data) = data_dir_for(cfg!(windows), &|name: &str| std::env::var_os(name)) {
            let _ = std::fs::remove_dir_all(data.join(WEBVIEW_CACHE_DIR));
        }
    }

    let forwarded = match &window {
        Window::Work(forwarded) => forwarded.clone(),
        Window::Ask => Vec::new(),
    };
    // Chromium's sandbox, checked before it aborts the app where nothing can catch it.
    #[cfg(target_os = "linux")]
    let helper = {
        let (binary, sandbox) = chromium_sandbox_now(&executable);
        for line in sandbox_lines(&sandbox, &binary) {
            eprintln!("{line}");
        }
        match sandbox {
            ChromiumSandbox::Helper { path, .. } => Some(path),
            _ => None,
        }
    };
    #[cfg(not(target_os = "linux"))]
    let helper: Option<PathBuf> = None;
    let log = (desktop.log)();
    let mut child = match launch_with(&executable, &forwarded, log.as_deref(), helper.as_deref()) {
        Ok(child) => child,
        Err(error) => {
            eprintln!("❌ Could not start {}: {error}", executable.display());
            return 1;
        }
    };
    match watch(&mut child, STARTUP_WATCH).await {
        Some(status) if !status.success() => {
            let text = log.as_deref().and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
            for line in failure_lines(status.code(), &text, log.as_deref()) {
                eprintln!("{line}");
            }
            1
        }
        _ => 0,
    }
}

async fn app_executable(
    installed: Option<PathBuf>,
    download: Option<impl Future<Output = anyhow::Result<PathBuf>>>,
) -> anyhow::Result<Option<PathBuf>> {
    match (installed, download) {
        (Some(path), _) => Ok(Some(path)),
        (None, Some(download)) => download.await.map(Some),
        (None, None) => Ok(None),
    }
}

const PRIMARY_INSTALLERS: &str = "/ragon/v1/desktop/";

fn installer_enabled(config: Option<&str>, os: &str, arch: &str) -> bool {
    matches!(os, "macos" | "windows")
        && matches!(arch, "aarch64" | "x86_64")
        && config
            .and_then(|config| config.parse::<toml::Table>().ok())
            .and_then(|config| config.get("features")?.get("remote_sessions")?.as_bool())
            == Some(true)
}

fn app_request(args: &[String], install_enabled: bool) -> Result<(Window, Option<String>), String> {
    if !install_enabled {
        return window(args).map(|view| (view, None));
    }
    let mut option = None;
    let mut app_args = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let url = if arg == "--download-url" {
            Some(
                rest.next()
                    .filter(|url| !url.is_empty() && !url.starts_with('-'))
                    .ok_or("--download-url needs an installer URL")?
                    .as_str(),
            )
        } else {
            arg.strip_prefix("--download-url=")
        };
        match url {
            Some(url) if !url.is_empty() && option.is_none() => option = Some(url.to_string()),
            Some(_) => return Err("--download-url needs one installer URL".into()),
            None => {
                app_args.push(arg.clone());
                if arg == "--thread" {
                    app_args.push(rest.next().ok_or("--thread needs a thread id")?.clone());
                }
            }
        }
    }
    Ok((window(&app_args)?, option))
}

fn installer_url(raw: &str) -> anyhow::Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw).context("invalid installer URL")?;
    let loopback = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        bail!(
            "an installer URL needs HTTPS without credentials or a fragment (HTTP is allowed on loopback)"
        );
    }
    Ok(url)
}

fn primary_installers(gate: &str) -> anyhow::Result<reqwest::Url> {
    Ok(installer_url(gate)?.join(PRIMARY_INSTALLERS)?)
}

/// How often one download of an explicit installer URL may be sent to another address. GitHub
/// sends a release file on once, to its asset host.
const INSTALLER_REDIRECTS: usize = 5;

/// How long one request for an installer file may take, its body included.
const INSTALLER_TIMEOUT: Duration = Duration::from_secs(300);

/// Gets one file of the installer distribution. `explicit` is Ragon's home when the user named the
/// URL: only then are redirects followed, each address checked as the first one was. The files
/// are trusted by the release's signature and checksum, not by the address they come from.
async fn installer_response(
    client: &reqwest::Client,
    mut url: reqwest::Url,
    explicit: Option<&Path>,
) -> anyhow::Result<reqwest::Response> {
    async fn get(client: &reqwest::Client, url: &reqwest::Url) -> reqwest::Result<reqwest::Response> {
        let response = client.get(url.clone()).send().await;
        response.map_err(reqwest::Error::without_url)
    }
    let mut response = get(client, &url).await?;
    let mut redirects = 0;
    while let Some(home) = explicit
        && matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308)
    {
        redirects += 1;
        anyhow::ensure!(
            redirects <= INSTALLER_REDIRECTS,
            "the installer distribution redirects more than {INSTALLER_REDIRECTS} times"
        );
        let next = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|location| url.join(location.to_str().ok()?).ok())
            .context("the installer distribution redirects to no valid address")?;
        let next = installer_url(next.as_str()).context("the installer distribution redirects")?;
        anyhow::ensure!(
            next.scheme() == "https" || url.scheme() == "http",
            "the installer distribution redirects from HTTPS to HTTP"
        );
        response = get(&installer_client(&next, home, None, INSTALLER_TIMEOUT)?, &next).await?;
        url = next;
    }
    if !response.status().is_success() {
        bail!(
            "the installer distribution returned HTTP {}",
            response.status().as_u16()
        );
    }
    Ok(response)
}

async fn installer_file(
    client: &reqwest::Client,
    distro: reqwest::Url,
    explicit: Option<&Path>,
    os: &str,
    arch: &str,
    keys: &[[u8; 32]],
    work: &Path,
) -> anyhow::Result<PathBuf> {
    use crate::{release_signature as signature, update};
    use sha2::{Digest, Sha256};
    use std::io::Write;

    let metadata = async |name| {
        let mut response = installer_response(client, distro.join(name)?, explicit).await?;
        let mut content = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            anyhow::ensure!(
                content.len() + chunk.len() <= 1024 * 1024,
                "installer metadata exceeds 1 MiB"
            );
            content.extend_from_slice(&chunk);
        }
        Ok::<_, anyhow::Error>(content)
    };
    let sums = metadata(signature::SUMS_ASSET).await?;
    let signed = metadata(signature::SIGNATURE_ASSET).await?;
    signature::verify_release(&sums, std::str::from_utf8(&signed)?, None, keys)?;
    let checksums = update::parse_sums(std::str::from_utf8(&sums)?);
    let name = if explicit.is_some() {
        let name = distro.path().rsplit('/').next().unwrap_or_default();
        update::desktop_app_asset([name], os, arch)
    } else {
        let mut names: Vec<_> = checksums.keys().map(String::as_str).collect();
        names.sort_unstable();
        update::desktop_app_asset(names, os, arch)
    }
    .context("no installer for this desktop platform")?;
    anyhow::ensure!(
        name.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')),
        "invalid installer filename"
    );
    let digest = checksums
        .get(&name)
        .context("installer is missing from the signed checksums")?;
    let url = if explicit.is_some() { distro } else { distro.join(&name)? };
    let mut response = installer_response(client, url, explicit).await?;
    let path = work.join(name);
    let mut out = std::io::BufWriter::new(std::fs::File::create(&path)?);
    let mut hash = Sha256::new();
    let mut size = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        size += chunk.len() as u64;
        anyhow::ensure!(
            size <= 1024 * 1024 * 1024,
            "desktop installer exceeds 1 GiB"
        );
        hash.update(&chunk);
        out.write_all(&chunk)?;
    }
    out.flush()?;
    anyhow::ensure!(
        format!("{:x}", hash.finalize()) == *digest,
        "desktop installer checksum mismatch"
    );
    Ok(path)
}

const MAC_APP: &str = "Ragon.app";
const MAC_EXECUTABLE: &str = "Contents/MacOS/Ragon";

fn find_macos_app() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let user = home_dir().map(|dir| dir.join("Applications"));
    find_macos_app_in(user.into_iter().chain([PathBuf::from("/Applications")]))
}

fn find_macos_app_in(applications: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    applications.into_iter()
        .map(|dir| dir.join(MAC_APP).join(MAC_EXECUTABLE))
        .find(|app| is_executable(app))
}

/// The installed app: `ragon-app` first, then a macOS bundle, whatever the download switch says (#5550).
fn installed_app(executable: impl FnOnce() -> Option<PathBuf>, bundle: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    executable().or_else(bundle)
}

/// How long the configured node may take to say which node it is.
const IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);

/// A client for the installer at `url`, or for the node that serves it. Over HTTPS a node is
/// trusted by its `pin` alone, as for a remote session; a release URL by the public authorities.
pub(crate) fn installer_client(
    url: &reqwest::Url,
    home: &Path,
    pin: Option<&Path>,
    timeout: Duration,
) -> anyhow::Result<reqwest::Client> {
    let mut builder = crate::destination::require_direct(url.as_str(), home)?
        .apply(reqwest::Client::builder())
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(timeout);
    if url.scheme() == "https"
        && let Some(pin) = pin
    {
        let node = crate::auth::pin::node_of(pin).context("the certificate is no node's")?;
        let trust = crate::auth::pin::trust(&std::fs::read(pin)?, &node, url.as_str());
        builder = builder.use_preconfigured_tls(trust.config().map_err(anyhow::Error::msg)?);
    }
    Ok(builder.build()?)
}

/// The gate that serves the default installer, and the certificate it is trusted by. A client may
/// use a secondary for its model, and a secondary serves no installer: the node this client signed
/// in to is found by its id, as a bare `--remote` finds it, unless `gate` proves to be that node.
/// Before a sign-in there is no id, and `gate` is taken as the primary.
async fn primary_distribution(
    gate: Option<&str>,
    home: &Path,
    find: &PrimaryFinder,
) -> anyhow::Result<(reqwest::Url, Option<PathBuf>)> {
    let primary = crate::auth::store::primary(home)?.map(|bound| bound.primary_id);
    let Some(primary) = primary else {
        let gate =
            gate.context("no primary is configured; connect to a primary or use --download-url")?;
        return Ok((primary_installers(gate)?, None));
    };
    let pin_at = |url: &str| {
        Some(crate::auth::pin::path_at(home, &primary, url)).filter(|pin| pin.is_file())
    };
    if let Some(url) = gate.and_then(|gate| installer_url(gate).ok())
        && let Ok(client) =
            installer_client(&url, home, pin_at(url.as_str()).as_deref(), IDENTITY_TIMEOUT)
        && let Some(info) =
            crate::auth::fetch_info(&client, &url.origin().ascii_serialization()).await
        && info.node_id == primary
    {
        return Ok((primary_installers(url.as_str())?, pin_at(url.as_str())));
    }
    // The pin's file is chosen after the search, which may keep the door's authority beside the pin.
    let found = find(home.to_path_buf(), primary.clone()).await?;
    let found = found.with_context(|| {
        format!(
            "your primary {primary} was not found on the network, and only it serves the desktop installer: run ragon login --primary <primary address>, or use --download-url"
        )
    })?;
    Ok((primary_installers(&found)?, pin_at(&found)))
}

async fn install_desktop(
    override_url: Option<&str>,
    config: Option<&str>,
    desktop: &Desktop<'_>,
    origin: Origin,
) -> anyhow::Result<PathBuf> {
    origin.may_fetch()?;
    let explicit = override_url.map(installer_url).transpose()?;
    let home = desktop
        .home
        .as_deref()
        .context("Ragon's home directory is unavailable")?;
    let explicit_home = explicit.is_some().then_some(home);
    std::fs::create_dir_all(home)?;
    let _lock = crate::update::acquire_destination_lock(home)?;
    if let Some(existing) = (desktop.find_app)() {
        return Ok(existing);
    }
    // Again: another install may have held the lock for minutes.
    origin.may_fetch()?;

    let (url, pin) = if let Some(url) = explicit {
        (url, None)
    } else {
        let configured = config
            .and_then(|text| text.parse::<toml::Table>().ok())
            .and_then(|doc| doc.get("chatgpt_base_url")?.as_str().map(str::to_string))
            .filter(|url| url != crate::OFFLINE_CHATGPT_BASE_URL);
        let gate = desktop
            .issuer
            .clone()
            .or(configured)
            .or_else(desktop.host)
            .map(|gate| crate::reachable_gate(&gate));
        primary_distribution(gate.as_deref(), home, &desktop.find_primary).await?
    };
    origin.may_fetch()?;
    let client = installer_client(&url, home, pin.as_deref(), INSTALLER_TIMEOUT)?;
    let work = tempfile::tempdir()?;
    let installer = installer_file(
        &client,
        url,
        explicit_home,
        desktop.os,
        desktop.arch,
        &(desktop.release_keys)()?,
        work.path(),
    )
    .await?;
    println!("📦 Installing the Ragon desktop app");
    if desktop.os == "macos" {
        let applications = desktop
            .applications
            .as_deref()
            .context("the user home directory is unavailable")?;
        std::fs::create_dir_all(applications)?;
        let app = applications.join(MAC_APP);
        crate::update::install_app_from_dmg(&installer, work.path(), &app, desktop.run_tool)?;
        record_app(desktop.install_dir.as_deref(), &app, &installer);
        Ok(app.join(MAC_EXECUTABLE))
    } else {
        (desktop.run_setup)(&installer)?;
        let executable = (desktop.find_app)()
            .context("the installer finished but Ragon.exe could not be found")?;
        if let Some(folder) = executable.parent() {
            record_app(desktop.install_dir.as_deref(), folder, &installer);
        }
        Ok(executable)
    }
}

/// Writes the record by which `ragon update` updates the app at `path`, as the one-line installers
/// do. The app is installed by now, so a record that cannot be written is a warning.
fn record_app(install_dir: Option<&Path>, path: &Path, installer: &Path) {
    use crate::update;
    let written = install_dir
        .context("the folder of the ragon command is unknown")
        .and_then(|dir| {
            let version = installer
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(update::desktop_app_version)
                .context("the installer's name has no version")?;
            let file = dir
                .parent()
                .context("the folder of the ragon command has no parent")?
                .join(update::APP_RECORD);
            let record = update::AppRecord {
                path: path.to_path_buf(),
                version: format!("v{version}"),
            };
            std::fs::write(&file, update::format_app_record(&record))
                .with_context(|| format!("could not write {}", file.display()))
        });
    if let Err(error) = written {
        eprintln!("⚠️  `ragon update` will not update the desktop app: {error:#}");
    }
}

/// `$CODEX_HOME/log/ragon-app.log`, its folder created; None when there is no `CODEX_HOME`.
fn log_path() -> Option<PathBuf> {
    let dir = ragon_node_locator::codex_home()?.join("log");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join(LOG_FILE))
}

/// Starts the app detached from this terminal, its output in `log` (replaced), or nowhere.
///
/// A file, not a pipe: the app outlives `ragon app`, and a pipe whose reader is gone would fail its
/// writes.
pub fn launch(executable: &Path, args: &[String], log: Option<&Path>) -> std::io::Result<Child> {
    launch_with(executable, args, log, None)
}

/// [`launch`], with a setuid sandbox helper for Chromium when one is to be used.
pub fn launch_with(executable: &Path, args: &[String], log: Option<&Path>, helper: Option<&Path>) -> std::io::Result<Child> {
    let mut command = ragon_safegit::programs::given(executable)?.into_program()?;
    command.args(args).stdin(Stdio::null());
    if let Some(helper) = helper {
        command.env(HELPER_VARIABLE, helper);
    }
    match log.and_then(|path| std::fs::File::create(path).ok()) {
        Some(file) => {
            let stderr = file.try_clone()?;
            command.stdout(Stdio::from(file)).stderr(Stdio::from(stderr));
        }
        None => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    // Its own process group, so a Ctrl-C in this terminal does not close the window.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::DETACHED_PROCESS_FLAGS);
    }
    command.spawn()
}

/// How the app ended if it ended within `limit`; None while it still runs, which is a window open.
pub async fn watch(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < limit => tokio::time::sleep(Duration::from_millis(100)).await,
            _ => return None,
        }
    }
}

/// What `ragon app` prints when the app ended as it started: how, the log's last lines, and for a
/// sandbox failure what fixes it.
pub fn failure_lines(code: Option<i32>, log_text: &str, log: Option<&Path>) -> Vec<String> {
    let how = match code {
        Some(code) => format!("with code {code}"),
        None => "on a signal".to_string(),
    };
    let mut lines = vec![format!("❌ ragon-app stopped as it started ({how}); no window opened.")];
    let tail: Vec<&str> = log_text.lines().filter(|line| !line.trim().is_empty()).collect();
    for line in &tail[tail.len().saturating_sub(TAIL_LINES)..] {
        lines.push(format!("   {line}"));
    }
    if SANDBOX_FAILURES.iter().any(|marker| log_text.contains(marker)) {
        lines.push("💡 Chromium could not start its sandbox: the app needs an AppArmor profile that allows it a user namespace.".to_string());
        lines.push("   From a checkout: ragon-admin desktop install. An unpacked build: an administrator runs install-sandbox-profile.sh beside the binary.".to_string());
        lines.push("   Without an administrator: ragon app uses the setuid sandbox helper of a Chromium browser that ships one (Google Chrome, Edge, Brave), for an unpacked build in your home.".to_string());
    }
    if let Some(log) = log {
        lines.push(format!("   The app's output: {}", log.display()));
    }
    lines
}

/// `ragon-app` on PATH, else the binary the registered desktop entry launches.
///
/// The desktop entry is where `ragon-admin desktop` records the built binary's absolute path, so
/// it finds a checkout's build without this crate knowing where the checkout is.
pub fn find_executable() -> Option<PathBuf> {
    if let Some(on_path) = ragon_safegit::programs::find_in(EXECUTABLE, std::env::var_os("PATH").as_deref()) {
        return Some(on_path);
    }
    if cfg!(windows) {
        return installed_windows_app();
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".local/share")))?;
    let entry = std::fs::read_to_string(data_home.join("applications").join(DESKTOP_ENTRY)).ok()?;
    exec_path(&entry).filter(|path| is_executable(path))
}

/// The desktop app's executable on Windows, where the installer put it.
const WINDOWS_APP: &str = "Ragon.exe";

/// How to get the desktop app: Windows has the installer script, not `ragon-admin`.
pub fn install_hint(windows: bool) -> &'static str {
    if windows {
        "Install the desktop app with install.ps1 (run it again without -NoApp)"
    } else {
        "Build and register it with: ragon-admin desktop build"
    }
}

/// The app on Windows: where install.ps1's record beside `bin` says (`uninstall::app_record`), else
/// the folder the app's own installer registered under HKCU.
fn installed_windows_app() -> Option<PathBuf> {
    let recorded = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().and_then(crate::uninstall::app_record))
        .and_then(|(_, app)| app);
    #[cfg(windows)]
    let registered = crate::uninstall::registered_app_dir();
    #[cfg(not(windows))]
    let registered = None;
    windows_app_in(recorded, registered, &|path: &Path| path.is_file())
}

/// The first of the app folders (the record's, then the registry's) that holds the app's
/// executable; a record that names the executable itself is taken as it is.
pub fn windows_app_in(
    recorded: Option<PathBuf>,
    registered: Option<PathBuf>,
    is_file: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    [recorded, registered].into_iter().flatten().find_map(|path| {
        let executable = if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(WINDOWS_APP)) {
            path
        } else {
            path.join(WINDOWS_APP)
        };
        is_file(&executable).then_some(executable)
    })
}

/// The program named on a desktop entry's `Exec=` line, without its arguments or field codes.
pub fn exec_path(entry: &str) -> Option<PathBuf> {
    let exec = entry
        .lines()
        .find_map(|line| line.trim().strip_prefix("Exec="))?;
    let program = exec.split_whitespace().next()?.trim_matches('"');
    (!program.is_empty()).then(|| PathBuf::from(program))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn home_dir() -> Option<PathBuf> {
    ragon_node_locator::home_dir()
}

/// The app's data folder (Electron's `userData`), by the rule the app itself follows
/// (`desktop/electron/src/data-folder.ts`; both are tested against
/// `ragon-rs/vectors/app-data-folder.json`): `%LOCALAPPDATA%\<identifier>` on Windows, else
/// `%USERPROFILE%\AppData\Local\<identifier>`; elsewhere `~/.local/share/<identifier>` (`HOME`,
/// else `USERPROFILE`), the Tauri app's folder. `var` reads a variable, so the rule is tested for
/// every platform on any machine: the path is built with the platform's separator, never with
/// `Path::join`, whose separator is the host's.
/// specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §23.4 W4.
pub fn data_dir_for(windows: bool, var: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    if windows {
        if let Some(local) = set("LOCALAPPDATA") {
            return Some(joined(local, true, &[WEBVIEW_DATA_DIR]));
        }
        return set("USERPROFILE").map(|profile| joined(profile, true, &["AppData", "Local", WEBVIEW_DATA_DIR]));
    }
    set("HOME")
        .or_else(|| set("USERPROFILE"))
        .map(|home| joined(home, false, &[".local", "share", WEBVIEW_DATA_DIR]))
}

/// `base` without separators at its end, then `parts`, joined with `\` on Windows and `/` elsewhere.
fn joined(base: OsString, windows: bool, parts: &[&str]) -> PathBuf {
    let separators: &[char] = if windows { &['\\', '/'] } else { &['/'] };
    let mut path = match base.into_string() {
        Ok(text) => OsString::from(text.trim_end_matches(separators)),
        Err(raw) => raw,
    };
    for part in parts {
        path.push(if windows { "\\" } else { "/" });
        path.push(part);
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exec_line_names_the_program() {
        let entry = "[Desktop Entry]\nName=Ragon\nExec=/opt/ragon/ragon-app %U\nIcon=ragon-app\n";
        assert_eq!(exec_path(entry), Some(PathBuf::from("/opt/ragon/ragon-app")));
        assert_eq!(exec_path("Exec=\"/opt/ragon-app\"\n"), Some(PathBuf::from("/opt/ragon-app")));
        assert_eq!(exec_path("[Desktop Entry]\nName=x\n"), None);
    }

    #[test]
    fn the_data_folder_is_the_one_the_app_uses() {
        // The cases the app's own rule is tested against too (desktop/electron/src/data-folder.test.ts),
        // each run here for its platform whatever this machine is.
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../vectors/app-data-folder.json")).expect("the cases parse");
        assert_eq!(vectors["identifier"], WEBVIEW_DATA_DIR);
        let cases = vectors["cases"].as_array().expect("cases");
        assert!(cases.len() >= 10);
        for case in cases {
            let windows = case["platform"] == "win32";
            let env = case["env"].as_object().expect("env");
            let var = |name: &str| env.get(name).and_then(|value| value.as_str()).map(OsString::from);
            let expected = case["expected"].as_str().map(PathBuf::from);
            assert_eq!(data_dir_for(windows, &var), expected, "{}", case["name"]);
        }
    }

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn desktop_installer_switch_preserves_the_off_command() {
        let on = Some("[features]\nremote_sessions = true");
        let off = Some("[features]\nremote_sessions = false");
        let cli = args(". --download-url https://release.example/install");
        assert!(installer_enabled(on, "macos", "aarch64"));
        assert!(installer_enabled(on, "windows", "x86_64"));
        assert!(!installer_enabled(on, "linux", "x86_64"));
        assert!(!installer_enabled(None, "macos", "aarch64"));
        assert!(!installer_enabled(
            Some("[features]\nremote_sessions = 'true'"),
            "macos",
            "aarch64"
        ));
        assert_eq!(
            app_request(&cli, installer_enabled(off, "macos", "aarch64")),
            Err("unknown option --download-url".into())
        );
        let (view, url) = app_request(&cli, installer_enabled(on, "macos", "aarch64")).unwrap();
        assert_eq!(view, window(&args(".")).unwrap());
        assert_eq!(url.as_deref(), Some("https://release.example/install"));
        assert!(app_request(&args("--download-url"), true).is_err());
    }

    #[cfg(unix)]
    const PRIMARY: &str = "11111111-aaaa";
    #[cfg(unix)]
    const INSTALLERS: [(&str, &str, &str); 2] = [
        ("macos", "aarch64", "Ragon-0.9.12-arm64.dmg"),
        ("windows", "x86_64", "Ragon-Setup-0.9.12-x64.exe"),
    ];

    #[cfg(unix)]
    fn release_key() -> ed25519_dalek::SigningKey {
        ed25519_dalek::SigningKey::from_bytes(&[9; 32])
    }

    /// A signed test release under `folder`; each installer's text is its own name.
    #[cfg(unix)]
    fn release(folder: &str) -> Vec<(String, String)> {
        use crate::release_signature::{RELEASE_NAMESPACE, testing::sign};
        let names = INSTALLERS.map(|(_, _, name)| name);
        let sums: String = names
            .iter()
            .map(|name| format!("{}  {name}\n", crate::update::hex_sha256(name.as_bytes())))
            .collect();
        let signed = sign(sums.as_bytes(), &release_key(), RELEASE_NAMESPACE);
        names
            .iter()
            .map(|name| (name.to_string(), name.to_string()))
            .chain([
                ("SHA256SUMS".into(), sums),
                ("SHA256SUMS.sig".into(), signed),
            ])
            .map(|(name, body)| (format!("{folder}{name}"), body))
            .collect()
    }

    #[cfg(unix)]
    fn info(id: &str) -> (String, String) {
        let body = serde_json::json!({ "node_id": id, "name": id }).to_string();
        ("/ragon/v1/info".into(), body)
    }

    /// A CA of its own (its certificate) and a TLS server for `localhost` under it.
    #[cfg(unix)]
    fn node_tls() -> (String, tokio_rustls::TlsAcceptor) {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
        let mut authority = CertificateParams::new(Vec::new()).unwrap();
        authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        // Not the leaf's default name: a leaf issued by its own name reads as self-signed.
        authority
            .distinguished_name
            .push(DnType::CommonName, "test node authority");
        let authority_key = KeyPair::generate().unwrap();
        let pem = authority.clone().self_signed(&authority_key).unwrap().pem();
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["localhost".to_string()])
            .unwrap()
            .signed_by(&key, &Issuer::new(authority, authority_key))
            .unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap();
        (pem, tokio_rustls::TlsAcceptor::from(Arc::new(config)))
    }

    #[cfg(unix)]
    type Requests = Arc<std::sync::Mutex<Vec<String>>>;

    /// A file of a [`node`] with this prefix is a 302 to the address after it.
    #[cfg(unix)]
    const REDIRECT: &str = "redirect to ";

    /// `files`, each answered by a 302 to the same path under `target`.
    #[cfg(unix)]
    fn redirected(files: &[(String, String)], target: &str) -> Vec<(String, String)> {
        files
            .iter()
            .map(|(path, _)| (path.clone(), format!("{REDIRECT}{target}{path}")))
            .collect()
    }

    #[cfg(unix)]
    async fn answer(
        stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        files: &[(String, String)],
        requests: &Requests,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let mut stream = tokio::io::BufReader::new(stream);
        let mut request = String::new();
        let mut line = String::new();
        while stream.read_line(&mut line).await.is_ok_and(|read| read > 0) {
            if request.is_empty() {
                request = line.split(' ').nth(1).unwrap_or_default().to_string();
            }
            if line.trim().is_empty() {
                break;
            }
            line.clear();
        }
        if request.is_empty() {
            return;
        }
        requests.lock().unwrap().push(request.clone());
        let (status, body) = files
            .iter()
            .find(|(path, _)| *path == request)
            .map_or(("404 Not Found", ""), |(_, body)| ("200 OK", body.as_str()));
        let (status, body) = match body.strip_prefix(REDIRECT) {
            Some(location) => (format!("302 Found\r\nLocation: {location}"), ""),
            None => (status.to_string(), body),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all((head + body).as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    /// A node on loopback that serves `files` and records what it is asked for.
    #[cfg(unix)]
    async fn node(
        tls: Option<tokio_rustls::TlsAcceptor>,
        files: Vec<(String, String)>,
    ) -> (String, Requests) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = match tls {
            Some(_) => format!("https://localhost:{port}"),
            None => format!("http://127.0.0.1:{port}"),
        };
        let requests = Requests::default();
        let seen = requests.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                match &tls {
                    Some(tls) => {
                        if let Ok(stream) = tls.accept(stream).await {
                            answer(stream, &files, &seen).await;
                        }
                    }
                    None => answer(stream, &files, &seen).await,
                }
            }
        });
        (url, requests)
    }

    /// Writes a stand-in app that prints its arguments, one to a line. A child writes it: a file
    /// this process had open for writing could still be busy in another test's fork (ETXTBSY).
    #[cfg(unix)]
    fn put_app(app: &Path, slow_start: bool) {
        let delay = if slow_start { "sleep 6\n" } else { "" };
        let body = format!(
            "#!/bin/sh\n{delay}printf '%s\\n' \"$@\" && : > \"${{0%/*}}/started\"\n"
        );
        let script = r#"mkdir -p "$(dirname "$1")" && printf '%s' "$2" > "$1" && chmod 700 "$1""#;
        let status = Command::new("/bin/sh")
            .args(["-c", script, "sh"])
            .arg(app)
            .arg(body)
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// One client machine: its home, a project, and no app until an installer or a test puts one.
    #[cfg(unix)]
    struct Machine {
        dir: tempfile::TempDir,
        os: &'static str,
        arch: &'static str,
        /// The primary's gate as the network search finds it.
        primary: Option<String>,
        slow_start: bool,
        /// Whether the project says `on` from the search for the primary on.
        closes: bool,
        searches: Requests,
        /// The text of each installer that ran.
        installs: std::sync::Mutex<Vec<String>>,
    }

    #[cfg(unix)]
    impl Machine {
        /// A machine whose client uses `gate`, with the switch on or off.
        fn new(os: &'static str, arch: &'static str, switch: bool, gate: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("home")).unwrap();
            std::fs::create_dir_all(dir.path().join("test project")).unwrap();
            std::fs::create_dir_all(dir.path().join("ragon/bin")).unwrap();
            std::fs::write(
                dir.path().join("home/config.toml"),
                format!("chatgpt_base_url = \"{gate}/backend-api/\"\n[features]\nremote_sessions = {switch}\n"),
            )
            .unwrap();
            Self {
                dir,
                os,
                arch,
                primary: None,
                slow_start: false,
                closes: false,
                searches: Requests::default(),
                installs: Default::default(),
            }
        }

        /// Signs the client in to [`PRIMARY`], whose CA is `pem`.
        fn sign_in(&self, pem: &str) {
            let home = self.dir.path().join("home");
            crate::auth::test_sign_in::sign_in(&home, PRIMARY, pem, None);
        }

        fn app(&self) -> PathBuf {
            match self.os {
                "macos" => self.applications().join(MAC_APP).join(MAC_EXECUTABLE),
                _ => self.dir.path().join("Programs").join(WINDOWS_APP),
            }
        }

        fn applications(&self) -> PathBuf {
            self.dir.path().join("Applications")
        }

        fn install_dir(&self) -> PathBuf {
            self.dir.path().join("ragon/bin")
        }

        /// `ragon app <options> <the project>`: the exit code. A busy folder above the project can leave its
        /// level unsettled, and then nothing is fetched (#5092): what was refused is asked again.
        async fn open(&self, options: &[&str]) -> i32 {
            let project = self.dir.path().join("test project").display().to_string();
            let args: Vec<String> = options
                .iter()
                .map(ToString::to_string)
                .chain([project])
                .collect();
            let mut code = self.run(&args).await;
            for _ in 0..50 {
                if code != REFUSED {
                    break;
                }
                self.searches.lock().unwrap().clear();
                code = self.run(&args).await;
            }
            code
        }

        /// `ragon app` with these arguments: the exit code.
        async fn run(&self, args: &[String]) -> i32 {
            self.run_with_app_lookup(args, &|| Some(self.app()).filter(|app| is_executable(app))).await
        }

        async fn run_with_app_lookup(
            &self,
            args: &[String],
            find_app: &(dyn Fn() -> Option<PathBuf> + Sync),
        ) -> i32 {
            let (found, searches) = (self.primary.clone(), self.searches.clone());
            let closes = self.closes.then(|| self.dir.path().join("test project/dreamference.toml"));
            let install = |installer: &Path, app: &Path| {
                self.installs
                    .lock()
                    .unwrap()
                    .push(std::fs::read_to_string(installer).unwrap());
                put_app(app, self.slow_start);
            };
            let dmg = std::sync::Mutex::new(PathBuf::new());
            let desktop = Desktop {
                os: self.os,
                arch: self.arch,
                home: Some(self.dir.path().join("home")),
                applications: Some(self.applications()),
                install_dir: Some(self.install_dir()),
                issuer: None,
                host: &|| None,
                find_primary: Arc::new(move |_home, id| {
                    searches.lock().unwrap().push(id);
                    if let Some(settings) = &closes {
                        std::fs::write(settings, "ragon_airgapped = \"on\"\n").unwrap();
                    }
                    let found = found.clone();
                    Box::pin(async move { Ok(found) })
                }),
                find_app,
                run_tool: &|tool, args| {
                    if tool == "hdiutil" && args[0] == "attach" {
                        *dmg.lock().unwrap() = args[1].into();
                    } else if tool == "ditto" {
                        install(
                            &dmg.lock().unwrap(),
                            &Path::new(args[1]).join(MAC_EXECUTABLE),
                        );
                    }
                    Ok(())
                },
                run_setup: &|setup| {
                    install(setup, &self.app());
                    Ok(())
                },
                release_keys: &|| Ok(vec![release_key().verifying_key().to_bytes()]),
                log: &|| Some(self.dir.path().join(LOG_FILE)),
            };
            open_on(args, &desktop).await
        }

        fn installs(&self) -> Vec<String> {
            self.installs.lock().unwrap().clone()
        }

        fn searches(&self) -> Vec<String> {
            self.searches.lock().unwrap().clone()
        }

        /// The app started once, on the project.
        async fn assert_project_opened(&self) {
            // The launcher can return while the detached app is still starting. Wait for the
            // stand-in to finish writing its arguments before reading the log.
            let started = self.app().parent().unwrap().join("started");
            tokio::time::timeout(Duration::from_secs(30), async {
                while !started.exists() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{} app did not log its arguments", self.os));
            let project = self.dir.path().join("test project").canonicalize().unwrap();
            assert_eq!(
                std::fs::read_to_string(self.dir.path().join(LOG_FILE)).unwrap(),
                format!("--work\n--cwd\n{}\n", project.display()),
                "{}",
                self.os
            );
        }

        fn assert_nothing_opened(&self) {
            assert!(!self.dir.path().join(LOG_FILE).exists(), "{}", self.os);
        }
    }

    #[cfg(unix)]
    fn asked_for_an_installer(requests: &Requests) -> bool {
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|path| path.starts_with(PRIMARY_INSTALLERS))
    }

    #[cfg(unix)]
    const THREAD: &str = "33333333-3333-7333-8333-333333333333";

    /// Writes the level of one session, as `/airgapped` does.
    #[cfg(unix)]
    fn set_level(thread: &str, level: &str) {
        let file = ragon_airgapped::session_file(thread).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, level).unwrap();
    }

    /// #2809. `/app` in a session: its own level decides, not only the one of new sessions.
    #[cfg(unix)]
    #[test]
    async fn desktop_installer_keeps_to_the_level_of_the_session_it_is_opened_from() {
        use crate::airgapped::{Level, resolve};
        for (os, arch, _) in INSTALLERS {
            let mut files = release(PRIMARY_INSTALLERS);
            files.push(info(PRIMARY));
            let (primary, asked) = node(None, files).await;
            let mut machine = Machine::new(os, arch, true, &primary);
            machine.primary = Some(primary);
            machine.sign_in("");
            set_level(THREAD, "on\n");
            assert_eq!(resolve(Some(THREAD)).level, Level::On);
            assert_eq!(resolve(None).level, Level::Off);

            let code = machine.run(&args(&format!("--thread {THREAD}"))).await;
            assert_eq!(*asked.lock().unwrap(), Vec::<String>::new(), "{os}");
            assert_eq!(machine.searches(), Vec::<String>::new(), "{os}");
            assert_eq!(machine.installs(), Vec::<String>::new(), "{os}");
            assert_ne!(code, 0, "{os}");
            machine.assert_nothing_opened();

            put_app(&machine.app(), false);
            let code = machine.run(&args(&format!("--thread {THREAD}"))).await;
            assert_eq!(code, 0, "{os}: an installed app opens");
            assert_eq!(*asked.lock().unwrap(), Vec::<String>::new(), "{os}");
        }
    }

    /// What `/app` runs, taken from a stand-in for `ragon`, without its `app`; `code` is its exit.
    #[cfg(unix)]
    fn handed_over(root: Option<&str>, folder: Option<&Path>, code: i32) -> (Vec<String>, Result<(), String>) {
        let dir = tempfile::tempdir().unwrap();
        let ragon = dir.path().join("ragon");
        let body = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\nexit {code}\n");
        // A child writes it, as in `put_app`.
        let script = r#"printf '%s' "$2" > "$1" && chmod 700 "$1""#;
        let written = Command::new("/bin/sh").args(["-c", script, "sh"]).arg(&ragon).arg(body).status();
        assert!(written.unwrap().success());
        let opened = open_from_session(&ragon, THREAD, root, folder);
        let said = std::fs::read_to_string(format!("{}.args", ragon.display())).unwrap();
        let mut args: Vec<String> = said.lines().map(String::from).collect();
        assert_eq!(args.remove(0), "app");
        (args, opened)
    }

    /// #2809, from the command `/app` runs to the installer: each thing that decides a session's
    /// level keeps the app from being fetched, and an open session still installs it.
    #[cfg(unix)]
    #[test]
    async fn desktop_installer_asks_all_that_decides_the_level_of_the_session() {
        const ROOT: &str = "44444444-4444-7444-8444-444444444444";
        crate::airgapped::note_launch_level(crate::airgapped::Level::Off);
        let clear = || {
            for id in [THREAD, ROOT] {
                let _ = std::fs::remove_file(ragon_airgapped::session_file(id).unwrap());
            }
        };
        let work = tempfile::tempdir().unwrap();
        let settings = work.path().join("dreamference.toml");
        let away = work.path().join("not here");
        for (os, arch, installer) in INSTALLERS {
            for case in ["open", "thread", "root", "folder", "unreadable", "away", "remote", "no root", "shell", "url"] {
                clear();
                let _ = std::fs::remove_file(&settings);
                let mut files = release(PRIMARY_INSTALLERS);
                files.push(info(PRIMARY));
                let (primary, asked) = node(None, files).await;
                let mut machine = Machine::new(os, arch, true, &primary);
                machine.primary = Some(primary.clone());
                machine.sign_in("");
                let (mut root, mut folder) = (Some(ROOT), Some(work.path()));
                match case {
                    "thread" | "url" => set_level(THREAD, "on\n"),
                    "root" => set_level(ROOT, "on\n"),
                    "folder" => std::fs::write(&settings, "ragon_airgapped = \"on\"\n").unwrap(),
                    "unreadable" => set_level(THREAD, "neither\n"),
                    "away" => folder = Some(&away),
                    // The folder of that name here is `work`, whose settings are as open as in "open".
                    "remote" => folder = None,
                    "no root" => root = None,
                    _ => {}
                }
                assert_eq!(crate::airgapped::resolve(None).level, crate::airgapped::Level::Off);
                let (mut argv, _) = handed_over(root, folder, 0);
                if case == "shell" {
                    argv = args(&format!("--thread {THREAD}"));
                } else if case == "url" {
                    argv.push(format!("--download-url={primary}{PRIMARY_INSTALLERS}{installer}"));
                }

                assert_eq!(may_fetch(&argv).is_ok(), case == "open", "{os}, {case}");
                let code = machine.run(&argv).await;
                if case == "open" {
                    assert_eq!(code, 0, "{os}");
                    assert_eq!(machine.installs(), [installer]);
                    continue;
                }
                assert_eq!(*asked.lock().unwrap(), Vec::<String>::new(), "{os}, {case}");
                assert_eq!(machine.searches(), Vec::<String>::new(), "{os}, {case}");
                assert_eq!(machine.installs(), Vec::<String>::new(), "{os}, {case}");
                assert_eq!(code, REFUSED, "{os}, {case}");
                machine.assert_nothing_opened();
                put_app(&machine.app(), false);
                assert_eq!(machine.run(&argv).await, 0, "{os}, {case}: an installed app opens");
            }
        }
    }

    /// #6931: what comes and goes in a folder above, as in the temporary folder that the tests beside
    /// this one share, holds the look at the level up for a moment; that is no level that is on.
    #[cfg(unix)]
    #[test]
    fn desktop_installer_waits_while_a_folder_above_the_project_is_busy() {
        crate::airgapped::note_launch_level(crate::airgapped::Level::Off);
        let above = tempfile::tempdir().unwrap();
        let project = above.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let argv = [project.display().to_string()];
        assert_eq!(may_fetch(&argv), Ok(()), "before");

        let (started, busy) = std::sync::mpsc::channel();
        let asked = std::thread::scope(|scope| {
            for name in ["one", "two"] {
                let (started, beside) = (started.clone(), above.path().join(name));
                scope.spawn(move || {
                    let until = std::time::Instant::now() + Duration::from_millis(500);
                    started.send(()).unwrap();
                    while std::time::Instant::now() < until {
                        std::fs::write(&beside, "").unwrap();
                        std::fs::remove_file(&beside).unwrap();
                    }
                });
            }
            busy.iter().take(2).for_each(drop);
            may_fetch(&argv)
        });
        assert_eq!(asked, Ok(()), "the level is off all the time");
    }

    /// The level of new sessions still decides too, and so does the folder that is opened.
    #[cfg(unix)]
    #[test]
    async fn desktop_installer_asks_the_level_of_new_sessions_and_of_the_folder() {
        crate::airgapped::note_launch_level(crate::airgapped::Level::Off);
        let work = tempfile::tempdir().unwrap();
        let (gate, asked) = node(None, vec![info(PRIMARY)]).await;
        let machine = Machine::new("windows", "x86_64", true, &gate);
        let settings = machine.dir.path().join("test project/dreamference.toml");
        std::fs::write(&settings, "ragon_airgapped = \"on\"\n").unwrap();
        assert_eq!(machine.open(&[]).await, REFUSED, "the folder says on");
        std::fs::remove_file(&settings).unwrap();

        // A session at off does not open what the machine keeps closed.
        set_level(THREAD, "off\n");
        let user = ragon_airgapped::user_config_file().unwrap();
        std::fs::create_dir_all(user.parent().unwrap()).unwrap();
        std::fs::write(&user, "ragon_airgapped = \"on\"\n").unwrap();
        let (argv, _) = handed_over(Some(THREAD), Some(work.path()), 0);
        assert_eq!(machine.run(&argv).await, REFUSED);
        assert_eq!(*asked.lock().unwrap(), Vec::<String>::new());
        machine.assert_nothing_opened();
    }

    #[cfg(unix)]
    #[test]
    fn a_session_is_told_how_ragon_app_ended() {
        crate::airgapped::note_launch_level(crate::airgapped::Level::Off);
        let folder = Some(Path::new("/a folder"));
        let (argv, opened) = handed_over(Some("root"), folder, 0);
        assert_eq!(argv, [FROM_SESSION, "root", "/a folder", "--thread", THREAD]);
        assert_eq!(opened, Ok(()));
        let refused = handed_over(Some("root"), folder, REFUSED).1.unwrap_err();
        assert!(refused.contains("/airgapped"), "{refused}");
        let failed = handed_over(Some("root"), folder, 1).1.unwrap_err();
        assert!(failed.contains("run it in a shell"), "{failed}");
    }

    /// Where the level is fixed at launch, a session launched at on says nothing that could open it.
    #[cfg(unix)]
    #[test]
    fn a_session_whose_level_was_fixed_at_on_hands_nothing_over() {
        crate::airgapped::note_launch_level(crate::airgapped::Level::On);
        let (argv, _) = handed_over(Some("root"), Some(Path::new("/w")), 0);
        assert_eq!(argv.contains(&FROM_SESSION.to_string()), !cfg!(target_os = "macos"));
    }

    /// #5092: an app that is refused after its primary was found was asked for once, and searched for once.
    #[cfg(unix)]
    #[test]
    async fn desktop_installer_refused_after_the_search_keeps_its_one_search() {
        let (pem, tls) = node_tls();
        let (primary, asked) = node(Some(tls), release(PRIMARY_INSTALLERS)).await;
        let (secondary, _) = node(None, vec![info("22222222-bbbb")]).await;
        let mut machine = Machine::new("macos", "aarch64", true, &secondary);
        machine.sign_in(&pem);
        machine.primary = Some(primary);
        machine.closes = true;
        assert_eq!(machine.open(&[]).await, REFUSED);
        assert_eq!(machine.searches(), [PRIMARY]);
        assert!(!asked_for_an_installer(&asked), "{asked:?}");
        machine.assert_nothing_opened();
    }

    /// #5092: whatever other programs do in the temporary folder, and without a pause.
    #[cfg(unix)]
    #[test]
    fn a_busy_temporary_folder_keeps_no_app_from_its_installer() {
        let temporary = std::env::temp_dir();
        crate::quiet_folder::beside_a_busy_program(&temporary, || {
            for case in [
                "asks_all_that_decides_the_level_of_the_session",
                "fresh_install_from_the_primary_opens_the_project",
                "refused_after_the_search_keeps_its_one_search",
            ] {
                let name = format!("app::tests::desktop_installer_{case}");
                crate::launcher_test_home::start(&name, &temporary, Duration::from_secs(120), false);
            }
        });
    }

    /// Another program's folder comes and goes in `folder` for a moment, as in the temporary folder of a
    /// busy machine.
    #[cfg(unix)]
    fn busy_for_a_moment(folder: &Path) -> std::thread::JoinHandle<()> {
        let (other, began) = (folder.join("of-another-program"), Instant::now());
        std::thread::spawn(move || {
            while began.elapsed() < Duration::from_millis(500) {
                std::fs::create_dir(&other).unwrap();
                std::fs::remove_dir(&other).unwrap();
            }
        })
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_fresh_install_from_the_primary_opens_the_project() {
        for (os, arch, installer) in INSTALLERS {
            // The client's model is on a secondary, which serves no installer.
            let (secondary, asked) = node(None, vec![info("22222222-bbbb")]).await;
            let (pem, tls) = node_tls();
            let (primary, _) = node(Some(tls), release(PRIMARY_INSTALLERS)).await;
            let mut machine = Machine::new(os, arch, true, &secondary);
            machine.sign_in(&pem);
            machine.primary = Some(primary);
            // #5092: the folder above the project is busy when the app is asked for.
            let other = busy_for_a_moment(machine.dir.path());
            assert_eq!(machine.open(&[]).await, 0, "{os}");
            other.join().unwrap();
            assert_eq!(machine.installs(), [installer]);
            assert_eq!(machine.searches(), [PRIMARY]);
            assert!(!asked_for_an_installer(&asked), "{asked:?}");
            machine.assert_project_opened().await;
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_uses_the_configured_node_when_it_is_the_primary() {
        for (os, arch, installer) in INSTALLERS {
            let (pem, tls) = node_tls();
            let mut files = release(PRIMARY_INSTALLERS);
            files.push(info(PRIMARY));
            let (primary, _) = node(Some(tls), files).await;
            let machine = Machine::new(os, arch, true, &primary);
            machine.sign_in(&pem);
            assert_eq!(machine.open(&[]).await, 0, "{os}");
            assert_eq!(machine.installs(), [installer]);
            assert!(machine.searches().is_empty());
            machine.assert_project_opened().await;
        }
    }

    /// Tracker #2322: the primary's model port is closed and this client uses another node. Each case has
    /// a process, a home and a network of its own.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    async fn desktop_installer_comes_from_the_door_while_the_model_port_is_closed() {
        const NAME: &str = "app::tests::desktop_installer_comes_from_the_door_while_the_model_port_is_closed";
        let Ok(case) = std::env::var("RAGON_TEST_DOOR_CASE") else {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let run = |case: &str| {
                let mut run = Command::new("python3");
                run.arg(&fixture).arg(case).arg(std::env::current_exe().unwrap()).args(["--exact", NAME, "--nocapture"]).output().unwrap()
            };
            let failed: Vec<String> = std::thread::scope(|scope| {
                let runs = ["remembered", "open-again", "impostor", "intercepted"].map(|case| (case, scope.spawn(move || run(case))));
                let ends = runs.map(|(case, run)| (case, run.join().unwrap()));
                ends.into_iter()
                    .filter(|(_, end)| !end.status.success())
                    .map(|(case, end)| format!("{case}: {}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr)))
                    .collect()
            });
            assert!(failed.is_empty(), "{} cases failed\n{}", failed.len(), failed.join("\n"));
            return;
        };
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let port: u16 = std::env::var("RAGON_TEST_MODEL_PORT").unwrap().parse().unwrap();
        let primary = ragon_node_locator::Node {
            node: "fixture-id".into(),
            name: "fixture".into(),
            address: "::ffff:127.0.0.1".into(),
            model_port: port,
            ..ragon_node_locator::Node::default()
        };
        crate::node::write_node_file(&home.join(ragon_node_locator::NODE_FILE), &primary).unwrap();
        let pem = std::fs::read_to_string(home.join("machine.pem")).unwrap();
        crate::auth::test_sign_in::sign_in(&home, "fixture-id", &pem, None);
        let pin = crate::auth::pin::path(&home, "fixture-id");
        if case == "intercepted" {
            std::fs::write(home.join("intercepted"), "").unwrap();
        }
        // The node this client uses does not answer; the search is the one of `ragon app`.
        let find: PrimaryFinder = Arc::new(|home, id| Box::pin(crate::remote_default::primary_gate(home, id)));
        let found = primary_distribution(Some("http://127.0.0.1:9"), &home, &find).await;
        let at_port = format!("https://fixture.local:{port}/ragon/v1/desktop/");
        if case == "impostor" || case == "intercepted" {
            // Another machine at the door serves no installer: what is left is the closed model port.
            assert!(found.as_ref().map_or(true, |(url, _)| url.as_str() == at_port), "{found:?}");
            assert!(!pin.with_file_name("door-ca.pem").exists());
            return;
        }
        let (url, trusted) = found.unwrap();
        let (expected, file) = match case.as_str() {
            "remembered" => ("https://fixture.local/ragon/v1/desktop/", pin.with_file_name("door-ca.pem")),
            _ => (at_port.as_str(), pin),
        };
        assert_eq!((url.as_str(), trusted.as_deref()), (expected, Some(file.as_path())));
        // The certificate it is trusted by is the one that is shown there.
        let client = installer_client(&url, &home, trusted.as_deref(), IDENTITY_TIMEOUT).unwrap();
        let info = crate::auth::fetch_info(&client, &url.origin().ascii_serialization()).await;
        assert_eq!(info.unwrap().node_id, "fixture-id");
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_never_falls_back_to_another_node() {
        for (os, arch, _) in INSTALLERS {
            // This one would serve an installer, were it asked.
            let mut files = release(PRIMARY_INSTALLERS);
            files.push(info("22222222-bbbb"));
            let (secondary, asked) = node(None, files).await;
            let (pem, _) = node_tls();
            let mut machine = Machine::new(os, arch, true, &secondary);
            machine.sign_in(&pem);
            assert_eq!(machine.open(&[]).await, 1, "not found: {os}");

            // Found, but under another CA than the pinned one.
            let (_, tls) = node_tls();
            let (impostor, served) = node(Some(tls), release(PRIMARY_INSTALLERS)).await;
            machine.primary = Some(impostor);
            assert_eq!(machine.open(&[]).await, 1, "another CA: {os}");
            assert!(served.lock().unwrap().is_empty());
            assert!(!asked_for_an_installer(&asked), "{asked:?}");
            assert_eq!(machine.searches(), [PRIMARY, PRIMARY]);
            assert!(machine.installs().is_empty());
            machine.assert_nothing_opened();
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_explicit_url_installs_and_opens_the_project() {
        for (os, arch, installer) in INSTALLERS {
            let (site, _) = node(None, release("/override/")).await;
            let (gate, asked) = node(None, vec![info(PRIMARY)]).await;
            let machine = Machine::new(os, arch, true, &gate);
            machine.sign_in(&node_tls().0);
            let url = format!("{site}/override/{installer}");
            assert_eq!(machine.open(&["--download-url", &url]).await, 0, "{os}");
            assert_eq!(machine.installs(), [installer]);
            assert!(asked.lock().unwrap().is_empty() && machine.searches().is_empty());
            machine.assert_project_opened().await;
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_explicit_url_follows_a_releases_redirects() {
        for (os, arch, installer) in INSTALLERS {
            let files = release("/override/");
            let (assets, served) = node(None, files.clone()).await;
            let (site, asked) = node(None, redirected(&files, &assets)).await;
            let machine = Machine::new(os, arch, true, &site);
            let url = format!("{site}/override/{installer}");
            assert_eq!(machine.open(&["--download-url", &url]).await, 0, "{os}");
            assert_eq!(machine.installs(), [installer]);
            let three = ["SHA256SUMS", "SHA256SUMS.sig", installer].map(|name| format!("/override/{name}"));
            assert_eq!(*asked.lock().unwrap(), three);
            assert_eq!(*served.lock().unwrap(), three);
            machine.assert_project_opened().await;
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_refuses_a_redirect_to_plain_http_and_a_redirect_loop() {
        for (os, arch, installer) in INSTALLERS {
            let files = release("/override/");
            let (site, asked) =
                node(None, redirected(&files, "http://release.example")).await;
            let machine = Machine::new(os, arch, true, &site);
            let url = format!("{site}/override/{installer}");
            assert_eq!(machine.open(&["--download-url", &url]).await, 1, "{os}");
            assert_eq!(asked.lock().unwrap().len(), 1);
            let error = installer_response(
                &reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap(),
                installer_url(&url).unwrap(),
                Some(machine.dir.path()),
            )
            .await
            .unwrap_err();
            assert!(format!("{error:#}").contains("needs HTTPS"), "{error:#}");

            let (looping, asked) =
                node(None, vec![("/override/SHA256SUMS".into(), format!("{REDIRECT}SHA256SUMS"))]).await;
            let url = format!("{looping}/override/{installer}");
            assert_eq!(machine.open(&["--download-url", &url]).await, 1, "{os}");
            assert_eq!(asked.lock().unwrap().len(), 1 + INSTALLER_REDIRECTS);

            assert!(machine.installs().is_empty());
            assert!(crate::update::installed_app(&machine.install_dir()).is_none());
            machine.assert_nothing_opened();
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_refuses_a_redirect_of_the_primary() {
        for (os, arch, _) in INSTALLERS {
            let files = release(PRIMARY_INSTALLERS);
            let (other, served) = node(None, files.clone()).await;
            let (primary, asked) = node(None, redirected(&files, &other)).await;
            let machine = Machine::new(os, arch, true, &primary);
            assert_eq!(machine.open(&[]).await, 1, "{os}");
            assert!(asked_for_an_installer(&asked));
            assert!(served.lock().unwrap().is_empty());
            machine.assert_nothing_opened();
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_records_the_app_for_ragon_update() {
        for (os, arch, _) in INSTALLERS {
            let (primary, _) = node(None, release(PRIMARY_INSTALLERS)).await;
            let machine = Machine::new(os, arch, true, &primary);
            assert_eq!(machine.open(&[]).await, 0, "{os}");
            let (_, record) = crate::update::installed_app(&machine.install_dir()).expect(os);
            let app = match os {
                "macos" => machine.applications().join(MAC_APP),
                _ => machine.dir.path().join("Programs"),
            };
            assert_eq!((record.path, record.version.as_str()), (app, "v0.9.12"));

            // An app whose record cannot be written is still installed and opened.
            let mut machine = Machine::new(os, arch, true, &primary);
            // The app may first run after the launcher's startup watch has elapsed.
            machine.slow_start = true;
            std::fs::create_dir(machine.dir.path().join("ragon/desktop-app")).unwrap();
            assert_eq!(machine.open(&[]).await, 0, "{os}");
            machine.assert_project_opened().await;
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_existing_app_opens_the_project_without_a_download() {
        for (os, arch, _) in INSTALLERS {
            let (gate, asked) = node(None, release(PRIMARY_INSTALLERS)).await;
            let machine = Machine::new(os, arch, true, &gate);
            put_app(&machine.app(), false);
            let url = format!("--download-url={gate}/ragon/v1/desktop/unused");
            assert_eq!(machine.open(&[&url]).await, 0, "{os}");
            assert!(machine.installs().is_empty() && asked.lock().unwrap().is_empty());
            machine.assert_project_opened().await;
        }
    }

    #[cfg(unix)]
    #[test]
    async fn desktop_installer_switched_off_never_installs_and_still_opens_an_app() {
        for (os, arch, _) in INSTALLERS {
            let (gate, asked) = node(None, release(PRIMARY_INSTALLERS)).await;
            let machine = Machine::new(os, arch, false, &gate);
            assert_eq!(machine.open(&[]).await, 1, "no app: {os}");
            let url = format!("--download-url={gate}/ragon/v1/desktop/unused");
            assert_eq!(machine.open(&[&url]).await, 2, "unknown option: {os}");
            machine.assert_nothing_opened();
            put_app(&machine.app(), false);
            assert_eq!(machine.open(&[]).await, 0, "{os}");
            assert!(machine.installs().is_empty() && machine.searches().is_empty());
            assert!(asked.lock().unwrap().is_empty());
            machine.assert_project_opened().await;
        }
    }

    #[cfg(unix)]
    #[test]
    async fn opens_installed_macos_bundle_with_remote_sessions_off() {
        let machine = Machine::new("macos", "aarch64", false, "");
        put_app(&machine.app(), false);
        let project = machine.dir.path().join("test project").display().to_string();
        let find_app = || installed_app(|| None, || find_macos_app_in([machine.applications()]));
        let code = machine.run_with_app_lookup(&[project], &find_app).await;
        assert!(machine.installs().is_empty() && machine.searches().is_empty());
        assert_eq!(code, 0, "bug #5550: the installed bundle should open");
        machine.assert_project_opened().await;
    }

    #[test]
    fn installed_app_prefers_the_executable_over_the_bundle() {
        let (exe, bundle) = (PathBuf::from("/opt/ragon-app"), PathBuf::from("/Applications/Ragon.app/Contents/MacOS/Ragon"));
        assert_eq!(installed_app(|| Some(exe.clone()), || Some(bundle.clone())), Some(exe));
        assert_eq!(installed_app(|| None, || Some(bundle.clone())), Some(bundle));
    }

    #[test]
    async fn desktop_installer_uses_the_primary_and_explicit_signed_distributions() {
        use crate::release_signature::{RELEASE_NAMESPACE, testing::sign};
        use ed25519_dalek::SigningKey;
        use std::io::{BufRead, Write};

        let key = SigningKey::from_bytes(&[9; 32]);
        let mac = "Ragon-0.9.12-arm64.dmg";
        let windows = "Ragon-Setup-0.9.12-x64.exe";
        let payload = "synthetic release installer";
        let digest = crate::update::hex_sha256(payload.as_bytes());
        let sums = format!("{digest}  {mac}\n{digest}  {windows}\n");
        let signed = sign(sums.as_bytes(), &key, RELEASE_NAMESPACE);
        let keys = [key.verifying_key().to_bytes()];
        let server = std::net::TcpListener::bind(("localhost", 0)).unwrap();
        let primary = format!("http://{}", server.local_addr().unwrap());
        let paths = [
            ("/ragon/v1/desktop/SHA256SUMS".to_string(), sums.clone()),
            (
                "/ragon/v1/desktop/SHA256SUMS.sig".to_string(),
                signed.clone(),
            ),
            (format!("/ragon/v1/desktop/{mac}"), payload.to_string()),
            ("/override/SHA256SUMS".into(), sums),
            ("/override/SHA256SUMS.sig".into(), signed),
            (
                format!("/override/{windows}?fixture=1"),
                payload.to_string(),
            ),
        ];
        let server = std::thread::spawn(move || {
            for (path, body) in paths {
                let (mut socket, _) = server.accept().unwrap();
                let mut reader = std::io::BufReader::new(&socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(line.trim_end(), format!("GET {path} HTTP/1.1"));
                while !line.trim().is_empty() {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let work = tempfile::tempdir().unwrap();
        let default = primary_installers(&format!("{primary}/backend-api/")).unwrap();
        let path = app_executable(
            None,
            Some(installer_file(
                &http,
                default,
                None,
                "macos",
                "aarch64",
                &keys,
                work.path(),
            )),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(path, work.path().join(mac));
        assert_eq!(std::fs::read_to_string(path).unwrap(), payload);
        let explicit = installer_url(&format!("{primary}/override/{windows}?fixture=1")).unwrap();
        let path = installer_file(
            &http,
            explicit,
            Some(work.path()),
            "windows",
            "x86_64",
            &keys,
            work.path(),
        )
        .await
        .unwrap();
        assert_eq!(path, work.path().join(windows));
        assert_eq!(std::fs::read_to_string(path).unwrap(), payload);
        server.join().unwrap();
    }

    #[test]
    fn ragon_app_alone_opens_ask() {
        assert_eq!(window(&[]), Ok(Window::Ask));
        assert_eq!(window(&args("--ask")), Ok(Window::Ask));
            }

    #[test]
    fn a_folder_or_a_thread_opens_work() {
        assert_eq!(window(&args("--work")), Ok(Window::Work(args("--work"))));
        assert_eq!(window(&args("--thread t1")), Ok(Window::Work(args("--work --thread t1"))));
        let here = std::fs::canonicalize(".").map(|p| p.display().to_string()).unwrap_or_default();
        assert_eq!(window(&args(". --work")), Ok(Window::Work(vec!["--work".into(), "--cwd".into(), here])));
    }

    #[test]
    fn a_sandbox_failure_says_what_fixes_it() {
        let log = "[1:1:FATAL:zygote_host_impl_linux.cc(127)] No usable sandbox! If you are running on Ubuntu 23.10+ ...\n";
        let lines = failure_lines(None, log, Some(Path::new("/h/.ragon/log/ragon-app.log")));
        assert_eq!(lines[0], "❌ ragon-app stopped as it started (on a signal); no window opened.");
        assert!(lines[1].contains("No usable sandbox!"));
        assert!(lines.iter().any(|line| line.contains("AppArmor profile")));
        assert!(lines.iter().any(|line| line.contains("ragon-admin desktop install")));
        assert_eq!(lines.last().map(String::as_str), Some("   The app's output: /h/.ragon/log/ragon-app.log"));
    }

    #[test]
    fn the_chromium_sandbox_is_ready_from_a_profile_and_otherwise_borrows_a_helper() {
        let chrome = Path::new("/opt/google/chrome/chrome-sandbox");
        assert_eq!(chromium_sandbox(false, false, true, None), ChromiumSandbox::Ready);
        assert_eq!(chromium_sandbox(true, true, true, Some(("Google Chrome", chrome))), ChromiumSandbox::Ready);
        assert_eq!(
            chromium_sandbox(true, false, true, Some(("Google Chrome", chrome))),
            ChromiumSandbox::Helper { owner: "Google Chrome".into(), path: chrome.into() }
        );
        // Chromium ignores the variable for a binary root owns (an installed package's).
        assert_eq!(chromium_sandbox(true, false, false, Some(("Google Chrome", chrome))), ChromiumSandbox::Missing);
        assert_eq!(chromium_sandbox(true, false, true, None), ChromiumSandbox::Missing);
    }

    #[test]
    fn each_case_says_what_it_does_and_never_turns_the_sandbox_off() {
        let binary = Path::new("/home/u/.local/opt/Ragon/Ragon");
        assert!(sandbox_lines(&ChromiumSandbox::Ready, binary).is_empty());
        let helper = ChromiumSandbox::Helper { owner: "Google Chrome".into(), path: "/opt/google/chrome/chrome-sandbox".into() };
        let lines = sandbox_lines(&helper, binary);
        assert!(lines[0].contains("Google Chrome's setuid sandbox helper") && lines[0].contains("/opt/google/chrome/chrome-sandbox"));
        // §5.3: the trade-offs are said in the message too.
        assert!(lines[0].contains("another vendor's root-owned") && lines[0].contains("slightly weaker"), "{lines:?}");
        let missing = sandbox_lines(&ChromiumSandbox::Missing, binary);
        assert!(missing[0].contains("will stop at start") && missing[1].contains("ragon-admin desktop install"));
        assert!(!lines.iter().chain(&missing).any(|line| line.contains("--no-sandbox")));
    }

    #[test]
    fn an_unpacked_build_is_fixed_by_the_script_beside_it() {
        // §6.3: install-sandbox-profile.sh beside an unpacked binary, ragon-admin desktop install
        // for a checkout.
        let dir = std::env::temp_dir().join(format!("ragon-app-unpacked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("Ragon");
        std::fs::write(&binary, "").unwrap();
        std::fs::write(dir.join(PROFILE_SCRIPT), "").unwrap();
        let script = dir.join(PROFILE_SCRIPT).display().to_string();
        let missing = sandbox_lines(&ChromiumSandbox::Missing, &binary);
        let helper = sandbox_lines(&ChromiumSandbox::Helper { owner: "Google Chrome".into(), path: "/opt/google/chrome/chrome-sandbox".into() }, &binary);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(missing[1], format!("   The fix: an administrator runs {script} once (--print shows what it does)."));
        assert!(helper[1].contains(&script), "{helper:?}");
        assert!(!missing.iter().chain(&helper).any(|line| line.contains("ragon-admin")));
    }

    #[test]
    fn the_helpers_are_tried_in_the_specs_order() {
        // §5.3: the first root-owned setuid helper of these browsers, in this order.
        let owners: Vec<&str> = SETUID_HELPERS.iter().map(|(owner, _)| *owner).collect();
        assert_eq!(
            owners,
            ["Google Chrome", "Microsoft Edge", "Brave", "Vivaldi", "Chromium", "Visual Studio Code", "Slack", "Discord", "Signal"]
        );
        assert!(SETUID_HELPERS.iter().all(|(_, path)| path.starts_with('/') && path.ends_with("-sandbox")));
    }

    #[test]
    fn a_helper_that_speaks_another_protocol_is_caught_at_start() {
        // §5.3: an old browser's helper fails loudly, and the log watch says what fixes it.
        let log = "[1:1:FATAL:setuid_sandbox_host.cc(158)] The SUID sandbox helper binary was found, but is not configured correctly.\nThe setuid sandbox is not running as root.\n";
        let lines = failure_lines(Some(1), log, None);
        assert!(lines.iter().any(|line| line.contains("Chromium could not start its sandbox")), "{lines:?}");
    }

    #[test]
    fn a_profile_covers_the_binary_it_names() {
        let dir = std::env::temp_dir().join(format!("ragon-app-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ragon-unpacked"), "profile ragon-unpacked \"/home/u/m/Ragon\" flags=(unconfined) {\n  userns,\n}\n").unwrap();
        std::fs::write(dir.join("obsidian"), "profile obsidian /opt/Obsidian/obsidian flags=(unconfined) {\n  userns,\n}\n").unwrap();
        std::fs::write(dir.join("named-only"), "# \"/home/u/x/Ragon\" without the rule\n").unwrap();
        assert_eq!(covering_profile(&dir, Path::new("/home/u/m/Ragon")), Some(dir.join("ragon-unpacked")));
        assert_eq!(covering_profile(&dir, Path::new("/opt/Obsidian/obsidian")), Some(dir.join("obsidian")));
        assert_eq!(covering_profile(&dir, Path::new("/home/u/x/Ragon")), None);
        assert_eq!(covering_profile(&dir, Path::new("/home/u/m/Ragon2")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    async fn the_helper_reaches_the_app() {
        let (script, log) = stand_in("helper", "echo \"helper=$CHROME_DEVEL_SANDBOX\"");
        let (program, args) = sh(&script, &[]);
        let mut child = launch_with(&program, &args, Some(&log), Some(Path::new("/opt/x/chrome-sandbox"))).unwrap();
        assert!(watch(&mut child, Duration::from_secs(5)).await.is_some());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "helper=/opt/x/chrome-sandbox\n");
    }

    #[test]
    fn another_failure_shows_the_logs_last_lines_and_no_sandbox_hint() {
        let log: String = (1..=20).map(|n| format!("line {n}\n")).collect();
        let lines = failure_lines(Some(3), &log, None);
        assert_eq!(lines[0], "❌ ragon-app stopped as it started (with code 3); no window opened.");
        assert_eq!(lines[1], "   line 9");
        assert_eq!(lines.last().map(String::as_str), Some("   line 20"));
        assert!(!lines.iter().any(|line| line.contains("AppArmor")));
    }

    /// A stand-in app: a script `/bin/sh` runs. Not made executable and run itself, since another
    /// test thread's fork can still hold the file open for writing (ETXTBSY, "Text file busy").
    #[cfg(unix)]
    fn stand_in(name: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ragon-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("ragon-app.sh");
        std::fs::write(&script, format!("{body}\n")).unwrap();
        (script, dir.join(LOG_FILE))
    }

    #[cfg(unix)]
    fn sh(script: &Path, rest: &[&str]) -> (PathBuf, Vec<String>) {
        let mut args = vec![script.display().to_string()];
        args.extend(rest.iter().map(|arg| arg.to_string()));
        (PathBuf::from("/bin/sh"), args)
    }

    #[cfg(unix)]
    #[test]
    async fn an_app_that_dies_at_start_is_caught_with_its_output() {
        let (script, log) = stand_in("dies", "echo 'No usable sandbox!' >&2; exit 1");
        let (program, args) = sh(&script, &[]);
        let mut child = launch(&program, &args, Some(&log)).unwrap();
        let status = watch(&mut child, Duration::from_secs(5)).await.expect("it ended");
        assert!(!status.success());
        assert!(std::fs::read_to_string(&log).unwrap().contains("No usable sandbox!"));
    }

    #[cfg(unix)]
    #[test]
    async fn an_app_still_running_after_the_watch_is_a_window() {
        let (script, log) = stand_in("runs", "echo started; sleep 2");
        let (program, args) = sh(&script, &["--work"]);
        let mut child = launch(&program, &args, Some(&log)).unwrap();
        assert!(watch(&mut child, Duration::from_millis(300)).await.is_none());
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "started\n");
    }

    #[cfg(unix)]
    #[test]
    async fn a_second_instance_handing_off_and_exiting_zero_is_success() {
        let (script, log) = stand_in("hands-off", "exit 0");
        let (program, args) = sh(&script, &[]);
        let mut child = launch(&program, &args, Some(&log)).unwrap();
        assert!(watch(&mut child, Duration::from_secs(5)).await.is_some_and(|status| status.success()));
    }

    #[test]
    fn what_ragon_app_cannot_do_is_refused() {
        assert!(window(&args("--thread")).is_err());
        assert!(window(&args("--yolo")).is_err());
        assert!(window(&args("/no/such/folder/anywhere")).is_err());
        assert!(window(&args("--ask --work")).is_err());
        assert!(window(&args("--ask --thread t1")).is_err());
        assert!(window(&args("Cargo.toml")).is_err() || !std::path::Path::new("Cargo.toml").exists());
    }

    #[test]
    fn the_windows_app_is_found_by_the_record_then_the_registry() {
        let present = |paths: &'static [&'static str]| move |p: &Path| paths.iter().any(|q| p == Path::new(q));
        let record = Some(PathBuf::from("/a/App"));
        let registry = Some(PathBuf::from("/b/App"));
        let both = present(&["/a/App/Ragon.exe", "/b/App/Ragon.exe"]);
        assert_eq!(windows_app_in(record.clone(), registry.clone(), &both), Some(PathBuf::from("/a/App/Ragon.exe")));
        let only_registry = present(&["/b/App/Ragon.exe"]);
        assert_eq!(windows_app_in(record.clone(), registry.clone(), &only_registry), Some(PathBuf::from("/b/App/Ragon.exe")));
        assert_eq!(windows_app_in(None, registry, &only_registry), Some(PathBuf::from("/b/App/Ragon.exe")));
        assert_eq!(windows_app_in(record, None, &only_registry), None);
        assert_eq!(windows_app_in(None, None, &both), None);
        // A record that names the executable itself.
        let direct = present(&["/c/Ragon.exe"]);
        assert_eq!(
            windows_app_in(Some(PathBuf::from("/c/Ragon.exe")), None, &direct),
            Some(PathBuf::from("/c/Ragon.exe"))
        );
    }

    #[test]
    fn the_install_hint_names_the_windows_installer_there() {
        assert!(install_hint(true).contains("install.ps1") && !install_hint(true).contains("ragon-admin"));
        assert!(install_hint(false).contains("ragon-admin desktop build"));
    }
}
