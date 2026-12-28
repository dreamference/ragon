//! `ragon update --rollback` (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md, trackers #216 and #217), and
//! what `ragon update` asks before it changes a file.
//!
//! Both read the record of `ragon-rs/update-rollback`. Only `ragon update --set-up-rollback` creates one,
//! when the switch is on and a person at a terminal agrees. Before that question it compares every
//! installed program with the release, and refuses a mixture. On Linux this version still refuses it there,
//! because it lacks [`ragon_update_rollback::machine::MISSING`].
//! Without a record a rollback is refused with one line and an update works as before.
//!
//! With a record, `--rollback` says why the record allows none. Where the record allows one, this
//! version still refuses on Linux, before the first service is held: it cannot read the live stores there
//! or tell whether every service starts through its guarded entry (§6 and §7 of the spec). `ragon update`
//! goes through the record: the release is put into a copy of the installed version ([`Here::stage`]),
//! which then becomes the next one ([`Here::install`]). On Linux it is refused in the same place, for the
//! same reason.

use anyhow::Context;
use ragon_update_rollback::machine::{KeptBy, Machine, Place};
use ragon_update_rollback::{
    Adopt, Engine, Folders, Host, Installed, Launch, Layout, NOT_SET_UP, OFF, Outcome, Release, Stage, UpdateLock, cli,
    only_administrators_write,
};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const USAGE: &str = "usage: ragon update --rollback [--yes | --check [--json]]";
const SET_UP: &str = "--set-up-rollback";
const SET_UP_USAGE: &str = "usage: ragon update --set-up-rollback";

/// One installation: its folders, what the set-up writes down for `ragon-rescue`, and its layout.
pub struct Here {
    folders: Folders,
    pub(crate) place: Place,
    pub(crate) layout: Layout,
    /// What stands in for the services, the fence and the restart in a test; otherwise [`Machine`].
    pub(crate) host: Option<Box<dyn Host + Send>>,
    /// What a test puts in place of the parts of [`Machine`] that only an administrator has.
    #[cfg(test)]
    replace: for<'a> fn(Machine<'a>) -> Machine<'a>,
    /// Gets the installed release for the set-up, which compares it with what is installed.
    fetch: Box<dyn Fn(&Installed) -> anyhow::Result<Release> + Send + Sync>,
    /// Why it is not known whether the desktop app is installed. That stops a set-up and nothing else: every
    /// start of `ragon` looks for its installation, and an app says nothing about the client.
    app_unknown: Option<String>,
    /// Where an update says how it ended.
    pub(crate) out: Box<dyn io::Write + Send>,
}

impl Here {
    pub(crate) fn new(folders: Folders, place: Place) -> Self {
        let layout = place.layout(&folders);
        let fetch = Box::new(|installed: &Installed| {
            let version = crate::update::RAGON_VERSION.context("this ragon was built from source")?;
            crate::update::installed_release(installed, version)
        });
        Self {
            folders,
            place,
            layout,
            host: None,
            #[cfg(test)]
            replace: |machine| machine,
            fetch,
            app_unknown: None,
            out: Box::new(io::stdout()),
        }
    }

    fn say(&mut self, line: &str) {
        let _ = writeln!(self.out, "{line}");
    }

    pub(crate) fn with_engine<T>(&mut self, enabled: bool, work: impl FnOnce(&mut Engine<dyn Host + '_>) -> T) -> T {
        let layout = &self.layout;
        match &mut self.host {
            Some(host) => work(&mut Engine { layout, host: host.as_mut(), enabled }),
            None => {
                // Asked up to three times by a set-up, and by nothing else.
                let fetched = OnceLock::new();
                let fetch = || (self.fetch)(&self.place.installed).map_err(|why| format!("{why:#}"));
                let release = || fetched.get_or_init(fetch).as_ref().map_err(Clone::clone);
                let mut machine = Machine { release: &release, ..Machine::new(&self.folders, &self.place) };
                #[cfg(test)]
                {
                    machine = (self.replace)(machine);
                }
                work(&mut Engine { layout, host: &mut machine, enabled })
            }
        }
    }

    /// Whether `ragon update` goes through the record. If not, [`Here::before_update`] says whether it
    /// may go on at all.
    pub fn updates_through_the_record(&self) -> anyhow::Result<bool> {
        ragon_update_rollback::is_set_up(&self.layout).map_err(anyhow::Error::msg)
    }

    /// An unfinished update or rollback stops this one before anything is downloaded, and the shared
    /// lock keeps the next one out until this one is over.
    pub fn before_update(&self) -> anyhow::Result<Option<UpdateLock>> {
        ragon_update_rollback::before_update(&self.layout).map_err(anyhow::Error::msg)
    }

    /// A copy of the installed version for the updater to work in, and the folder of its programs.
    pub fn stage(&mut self) -> anyhow::Result<(Stage, PathBuf)> {
        ragon_update_rollback::may_change(&self.layout).map_err(anyhow::Error::msg)?;
        let stage = self.with_engine(self.place.enabled(), |engine| engine.stage_update()).map_err(anyhow::Error::msg)?;
        let programs = stage.folder.join("client");
        Ok((stage, programs))
    }

    /// `updated` says which version the updater put into `stage`; `None` if it had nothing to do.
    pub fn install(&mut self, stage: Stage, updated: anyhow::Result<Option<String>>) -> anyhow::Result<()> {
        let version = match updated {
            Ok(Some(version)) => version,
            nothing => {
                self.with_engine(false, |engine| engine.discard(stage));
                return nothing.map(|_| ());
            }
        };
        let before = stage.installed().version.clone();
        let enabled = self.place.enabled();
        let stores = match stores_of(&stage.folder.join("client")) {
            Ok(stores) => stores,
            Err(why) => {
                self.with_engine(false, |engine| engine.discard(stage));
                return Err(why.context(format!("Ragon {version} was not installed: it does not say which data it can read")));
            }
        };
        let done = self.with_engine(enabled, |engine| engine.install(stage, &version, stores, "ragon update"));
        let done = done.map_err(anyhow::Error::msg)?;
        match &done {
            Outcome::Returned(_) => {}
            Outcome::Unhealthy(why) => self.say(&format!("⚠️  Ragon {version} is installed, but {why}")),
            _ => self.say(&format!("✅ Ragon {version} is installed.")),
        }
        if !matches!(done, Outcome::Returned(_)) {
            if self.place.installed.app.is_some() {
                self.say("ℹ️  The desktop app stays as it is: it is not updated yet on a machine that keeps its previous version.");
            }
            if enabled && before != version {
                self.say(&format!("ℹ️  Version {before} is kept. `ragon update --rollback` goes back to it."));
            }
        }
        // For the day when no `ragon` starts, so it is said now, however this update ended.
        let rescue = self.folders.rescue();
        self.say(&format!("ℹ️  If ragon does not start, an administrator can still run {} --rollback", quoted(&rescue)));
        match done {
            Outcome::Returned(why) => {
                anyhow::bail!("Ragon {version} was not installed, and version {before} is back: {why}")
            }
            _ => Ok(()),
        }
    }
}

/// The path as a person can paste it: the Mac's and the Windows folder may have a space.
fn quoted(path: &Path) -> String {
    let path = path.display().to_string();
    if path.contains(' ') { format!("\"{path}\"") } else { path }
}

/// The stores that the release in `client` reads, from its own `ragon-rescue`.
fn stores_of(client: &Path) -> anyhow::Result<BTreeMap<String, Vec<String>>> {
    let program = client.join(format!("{}{}", crate::update::RESCUE_COMMAND, std::env::consts::EXE_SUFFIX));
    let answer = std::process::Command::new(&program)
        .arg("--stores")
        .output()
        .with_context(|| program.display().to_string())?;
    if !answer.status.success() {
        anyhow::bail!("{} --stores: {}", program.display(), answer.status);
    }
    serde_json::from_slice(&answer.stdout).with_context(|| format!("{} --stores", program.display()))
}

/// Runs `ragon update <args>` and returns its exit code, or `None` when it is neither a rollback nor its
/// set-up.
pub fn run(args: &[String]) -> Option<i32> {
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    if !has("--rollback") && !has(SET_UP) {
        return None;
    }
    let (mut stdout, mut stderr) = (io::stdout(), io::stderr());
    // An answer to `--check` is what was asked for; everything else talks to a person.
    let out: &mut dyn io::Write = if has("--check") { &mut stdout } else { &mut stderr };
    let mut io = cli::Io {
        input: &mut io::stdin().lock(),
        out,
        terminal: io::IsTerminal::is_terminal(&io::stdin()),
    };
    // Read as `ragon-rescue` reads it, so that both always see the same switch.
    let on = Place::new(Installed::default(), ragon_airgapped::user_config_file()).enabled();
    Some(if has(SET_UP) {
        set_up(args, on, here(), crate::update::RAGON_VERSION, &mut io)
    } else {
        rollback_where(args, on, here(), only_administrators_write, &mut io)
    })
}

/// `ragon update --set-up-rollback`: the one command that creates a record.
fn set_up(
    args: &[String],
    enabled: bool,
    here: anyhow::Result<Option<Here>>,
    version: Option<&str>,
    io: &mut cli::Io,
) -> i32 {
    if args != [SET_UP] {
        let _ = writeln!(io.out, "{SET_UP_USAGE}");
        return 2;
    }
    let refused = match (here, version) {
        _ if !enabled => OFF.to_string(),
        (Err(why), _) => format!("{why:#}. Nothing was changed."),
        (_, None) => "This ragon was built from source, and only a release can be kept. Nothing was changed.".into(),
        (Ok(None), _) => "This ragon is a kept version, and its record is ignored. Nothing was changed.".into(),
        (Ok(Some(mut here)), Some(version)) => {
            if let Some(manager) = here.place.installed.client.as_deref().and_then(package_manager) {
                // It replaces the programs itself, which a set-up closes, and brings no `ragon-rescue`.
                let _ = writeln!(
                    io.out,
                    "{manager} installed this ragon and updates it, so update rollback cannot be set up here. Nothing was changed."
                );
                return 1;
            }
            if let Some(why) = &here.app_unknown {
                let _ = writeln!(io.out, "Update rollback cannot be set up here: {why}. Nothing was changed.");
                return 1;
            }
            let adopt = Adopt {
                id: version,
                version,
                launch: Launch::default(),
                stores: ragon_update_rollback::known_stores(),
                asked_by: "ragon update --set-up-rollback",
            };
            return here.with_engine(enabled, |engine| ragon_update_rollback::set_up(engine, &adopt, io));
        }
    };
    let _ = writeln!(io.out, "{refused}");
    1
}

/// The package manager that installed the client in this folder.
fn package_manager(client: &Path) -> Option<&'static str> {
    if client.join(crate::update::HOMEBREW_MARKER).is_file() {
        return Some("Homebrew");
    }
    crate::update::scoop_managed(client).then_some("Scoop")
}

/// A rollback in the folders of a test, which belong to its user.
#[cfg(all(test, unix))]
pub(crate) fn rollback(args: &[String], enabled: bool, here: anyhow::Result<Here>, io: &mut cli::Io) -> i32 {
    rollback_where(args, enabled, here.map(Some), |_| Ok(()), io)
}

fn rollback_where(
    args: &[String],
    enabled: bool,
    here: anyhow::Result<Option<Here>>,
    trusted: fn(&Path) -> ragon_update_rollback::Result<()>,
    io: &mut cli::Io,
) -> i32 {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut rest: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--rollback").collect();
    rest.sort_unstable();
    // `ragon-rescue` takes more than this, for the watchdog and for recovery.
    if !matches!(rest[..], [] | ["--yes"] | ["--check"] | ["--check", "--json"]) {
        let _ = writeln!(io.out, "{USAGE}");
        return 2;
    }
    let refused = match here {
        // Off is off, whatever else is wrong.
        _ if !enabled => OFF.to_string(),
        Ok(None) => NOT_SET_UP.to_string(),
        Ok(Some(mut here)) => match counts(&here.layout, trusted) {
            Ok(true) => {
                return here.with_engine(enabled, |engine| cli::run(&args, engine, "ragon update --rollback", io));
            }
            Ok(false) => NOT_SET_UP.to_string(),
            Err(why) => format!("{why}. Nothing was changed."),
        },
        Err(why) => format!("{why:#}. Nothing was changed."),
    };
    let line = if rest.contains(&"--json") {
        serde_json::json!({ "possible": false, "reason": refused }).to_string()
    } else {
        refused
    };
    let _ = writeln!(io.out, "{line}");
    1
}

/// The installation of the running `ragon` for an update; `None` where its folders do not count.
pub fn here_for_update() -> anyhow::Result<Option<Here>> {
    let Running { exe, folders, trusted, .. } = Running::now()?;
    let here = told_what_to_run(&exe, &folders.generations, here())?;
    here.map_or(Ok(None), |here| that_counts(here, trusted))
}

/// A kept version whose installation cannot be told says which `ragon` updates it, and then why.
fn told_what_to_run(
    exe: &Path,
    generations: &Path,
    found: anyhow::Result<Option<Here>>,
) -> anyhow::Result<Option<Here>> {
    found.map_err(|cause| match refuse_kept_version(exe, generations) {
        Ok(()) => cause,
        Err(what_to_run) => cause.context(what_to_run.to_string()),
    })
}

fn that_counts(here: Here, trusted: fn(&Path) -> ragon_update_rollback::Result<()>) -> anyhow::Result<Option<Here>> {
    let counts = counts(&here.layout, trusted).map_err(|why| anyhow::anyhow!("{why}; nothing was changed"))?;
    Ok(counts.then_some(here))
}

/// Whether the record and the kept versions may stop, start or change anything: not if a user could have
/// written one of them. Says so, once in a run. An error: they do, and what they say is not known.
fn counts(layout: &Layout, trusted: fn(&Path) -> ragon_update_rollback::Result<()>) -> Result<bool, String> {
    let ignored = ragon_update_rollback::ignored(layout, trusted)?;
    if let Some(why) = &ignored {
        say_ignored(why);
    }
    Ok(ignored.is_none())
}

fn say_ignored(why: &str) {
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| eprintln!("⚠️  The update record is ignored: {why}."));
}

/// The line of `ragon doctor` about an old path that the boot job found open; `None` when there is none.
pub fn doctor_line() -> Option<String> {
    if !Folders::here().is_ok_and(|folders| folders.state.exists()) {
        return None;
    }
    open_line(&here().ok()??.layout, only_administrators_write)
}

fn open_line(layout: &Layout, trusted: fn(&Path) -> ragon_update_rollback::Result<()>) -> Option<String> {
    match counts(layout, trusted) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(why) => return Some(format!("Update rollback: {why}. Nothing is started or updated until that is repaired.")),
    }
    let why = ragon_update_rollback::open_paths(layout, trusted)?;
    Some(format!(
        "Update rollback, at the last start of this machine: {why}. The services still start the installed version."
    ))
}

/// What `ragon uninstall` has to do first where rollback is set up: the old files are closed there and the
/// services start from the kept versions, so a removal would end halfway.
pub struct Undo {
    rescue: Vec<String>,
    /// The folder of the client that the uninstall then removes; the running `ragon` may be a kept one.
    pub client: PathBuf,
}

/// `None` where rollback was never set up. Changes nothing.
pub fn undo_before_uninstall() -> Result<Option<Undo>, String> {
    // Without the folder there is no record, and nothing else is looked at.
    if !Folders::here().is_ok_and(|folders| folders.state.exists()) {
        return Ok(None);
    }
    let Some(here) = here().map_err(|why| format!("{why:#}"))? else { return Ok(None) };
    if !counts(&here.layout, only_administrators_write)? {
        return Ok(None);
    }
    undo_there(&here)
}

fn undo_there(here: &Here) -> Result<Option<Undo>, String> {
    // Also a record that cannot be read: the files are closed all the same.
    if here.layout.record().symlink_metadata().is_err() {
        return Ok(None);
    }
    let mut rescue = vec![here.folders.rescue().display().to_string(), "--undo".to_string()];
    if here.layout.state != here.folders.state {
        let user = here.layout.state.file_name().unwrap_or_default();
        rescue.push(format!("--user={}", user.to_string_lossy()));
    }
    if cfg!(windows) {
        // A running program cannot be deleted there, and this may be the kept version's.
        return Err(format!(
            "update rollback is set up on this machine. In an administrator's console run {} {}, then `ragon uninstall` again; nothing was removed",
            quoted(Path::new(&rescue[0])),
            rescue[1..].join(" ")
        ));
    }
    let client = here.place.installed.client.clone().ok_or("no installed client was found; nothing was removed")?;
    Ok(Some(Undo { rescue, client }))
}

impl Undo {
    /// Takes the set-up back, as root, and then runs `ragon uninstall <args>` of the installed client.
    /// Returns the exit code.
    pub fn then_uninstall(&self, args: &[String], yes: bool, administrator: bool) -> i32 {
        let mut command = if administrator { Vec::new() } else { vec!["sudo".to_string()] };
        // With `--yes` nobody is there to type a password.
        command.extend((yes && !administrator).then(|| "-n".to_string()));
        command.extend(self.rescue.iter().cloned());
        command.extend(yes.then(|| "--yes".to_string()));
        println!("Update rollback is set up on this machine, so that is taken back first.");
        let done = ragon_safegit::programs::given(&command[0]).and_then(|mut start| start.args(&command[1..]).status());
        if !done.as_ref().is_ok_and(std::process::ExitStatus::success) {
            let why = done.map_or_else(|error| error.to_string(), |status| status.to_string());
            eprintln!("❌ Not uninstalled: `{}` failed ({why}).", command.join(" "));
            return 1;
        }
        let ragon = self.client.join(format!("ragon{}", std::env::consts::EXE_SUFFIX));
        match std::process::Command::new(&ragon).arg("uninstall").args(args).status() {
            Ok(status) => status.code().unwrap_or(1),
            Err(error) => {
                eprintln!("❌ Not uninstalled: {}: {error}.", ragon.display());
                1
            }
        }
    }
}

/// The running program, and what of this machine says which installation it belongs to.
#[cfg_attr(test, derive(Clone))]
struct Running {
    exe: PathBuf,
    folders: Folders,
    config: Option<PathBuf>,
    admin: Option<PathBuf>,
    trusted: fn(&Path) -> ragon_update_rollback::Result<()>,
}

impl Running {
    fn now() -> anyhow::Result<Self> {
        #[cfg(test)]
        if let Some(stand_in) = tests::RUNNING.with_borrow(Clone::clone) {
            return Ok(stand_in);
        }
        Ok(Self {
            exe: std::env::current_exe()?.canonicalize()?,
            folders: Folders::here().map_err(anyhow::Error::msg)?,
            config: ragon_airgapped::user_config_file(),
            admin: crate::node_command::admin_path(),
            trusted: only_administrators_write,
        })
    }
}

/// The installation of the running `ragon`; `None` for a kept version whose record does not count.
pub fn here() -> anyhow::Result<Option<Here>> {
    let Running { exe, folders, config, admin, trusted } = Running::now()?;
    installation_of(&exe, folders, config, admin, trusted)
}

/// The installation whose client has the program `exe`; `admin` is its user's `ragon-admin`. `None` for a
/// kept version whose record a user could have written: says so, and does not read it.
pub(crate) fn installation_of(
    exe: &Path,
    folders: Folders,
    config: Option<PathBuf>,
    admin: Option<PathBuf>,
    trusted: fn(&Path) -> ragon_update_rollback::Result<()>,
) -> anyhow::Result<Option<Here>> {
    installation_for(exe, folders, config, admin, trusted, ragon_update_rollback::is_administrator())
}

/// [`installation_of`] with whether this process has an administrator's rights.
fn installation_for(
    exe: &Path,
    folders: Folders,
    config: Option<PathBuf>,
    admin: Option<PathBuf>,
    trusted: fn(&Path) -> ragon_update_rollback::Result<()>,
    administrator: bool,
) -> anyhow::Result<Option<Here>> {
    if let Some(kept) = below_generations(exe, &folders.generations) {
        return match Place::of_generation(&folders, &kept, trusted).map_err(anyhow::Error::msg)? {
            KeptBy::Installation(place) => Ok(Some(Here::new(folders, place))),
            KeptBy::Nobody => anyhow::bail!("{} belongs to no installation", exe.display()),
            KeptBy::Ignored(why) => {
                say_ignored(&why);
                Ok(None)
            }
        };
    }
    let client = exe.parent().context("the running ragon has no folder")?;
    let node = if cfg!(windows) {
        crate::node_update::installed().map(|node| node.root)
    } else {
        crate::mac_node_update::installed().map(|node| node.prefix)
    };
    let app = crate::update::recorded_app(client);
    let why_unknown = match &app {
        Err(why) => Some(format!("{why:#}")),
        // A set-up with these rights takes over what the record names. As in `update::installed_app`, only a
        // record that a user cannot have written says what that is (tracker #4268).
        Ok(Some(_)) if administrator => {
            client.parent().and_then(|folder| trusted(&folder.join(crate::update::APP_RECORD)).err())
        }
        Ok(_) => None,
    };
    let app_unknown = why_unknown.map(|why| format!("whether the desktop app is installed is not known: {why}"));
    let installed = Installed {
        client: Some(client.into()),
        app: app.ok().flatten(),
        node,
        venv: admin.filter(|_| cfg!(target_os = "linux")).and_then(|admin| environment(&admin)),
        user: Some(owner(client)?),
    };
    Ok(Some(Here { app_unknown, ..Here::new(folders, Place::new(installed, config)) }))
}

/// The path of `exe` below `generations`, written as that folder is; `None` for a program outside it. The
/// real path of a running program can be another: `\\?\C:\...` on Windows, or one without a link elsewhere.
fn below_generations(exe: &Path, generations: &Path) -> Option<PathBuf> {
    let below = |folder: &Path| Some(generations.join(exe.strip_prefix(folder).ok()?));
    below(generations).or_else(|| below(&generations.canonicalize().ok()?))
}

/// An update that does not go through the record changes the folder of the program that runs it. That may not
/// be a kept version's: a rollback goes back to it, and the installed `ragon` would stay as it is.
pub(crate) fn refuse_kept_version(exe: &Path, generations: &Path) -> anyhow::Result<()> {
    if below_generations(exe, generations).is_none() {
        return Ok(());
    }
    anyhow::bail!(
        "{} is a kept version, and its update record does not count or is gone, so it cannot be updated; run `ragon update` with the installed ragon; nothing was changed",
        exe.display()
    )
}

/// The Python environment that a `ragon-admin` belongs to, through its links.
fn environment(admin: &Path) -> Option<PathBuf> {
    let venv = admin.canonicalize().ok()?.parent()?.parent()?.to_path_buf();
    venv.join("pyvenv.cfg").is_file().then_some(venv)
}

/// The first thing `ragon` does: where rollback is set up, the programs at the
/// old paths are not the installed version. This starts the installed one in its place, or nothing.
pub fn hand_over_at_start() {
    let set_up = Folders::here().is_ok_and(|folders| folders.state.exists());
    if !set_up {
        return;
    }
    let Ok(Some(here)) = here() else { return };
    let own = std::env::current_exe().and_then(|exe| exe.canonicalize());
    let Ok(own) = own else { return };
    let why = match program_to_start(&here.layout, &own, only_administrators_write) {
        Ok(None) => return,
        Ok(Some(program)) => format!("{}: {}", program.display(), become_program(&program)),
        Err(why) => why,
    };
    eprintln!("❌ ragon was not started: {why}. `ragon-rescue --status` says more.");
    std::process::exit(1);
}

fn program_to_start(
    layout: &Layout,
    own: &Path,
    trusted: fn(&Path) -> ragon_update_rollback::Result<()>,
) -> Result<Option<PathBuf>, String> {
    if !counts(layout, trusted)? {
        return Ok(None);
    }
    ragon_update_rollback::hand_over(layout, own)
}

/// Returns only if `program` could not be started.
fn become_program(program: &Path) -> io::Error {
    let mut command = std::process::Command::new(program);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::exec(&mut command)
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}

/// Whose client this is: the owner of its folder, also under `sudo`.
#[cfg(unix)]
fn owner(client: &Path) -> anyhow::Result<String> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(client).with_context(|| client.display().to_string())?.uid().to_string())
}

/// Windows installs a client below the profile of the user who runs it.
#[cfg(windows)]
fn owner(_client: &Path) -> anyhow::Result<String> {
    ragon_supervisor::windows_service::current_user_sid().context("could not tell which user this is")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ragon_update_rollback::machine::{MISSING, NOT_YET};
    use ragon_update_rollback::{
        FORMAT, FirstCopy, Generation, NOT_SET_UP, Record, State, atomic_write, build,
    };

    const N: &str = "0.9.12";
    const N1: &str = "0.9.13";

    type Trusted = fn(&Path) -> ragon_update_rollback::Result<()>;

    fn refuse(path: &Path, name: &str) -> ragon_update_rollback::Result<()> {
        if path.ends_with(name) { Err(format!("a user can write {name}")) } else { Ok(()) }
    }

    /// The exit code and what was printed.
    fn asked(args: &[&str], enabled: bool, here: impl Into<Option<Here>>) -> (i32, String) {
        asked_where(args, enabled, here, |_| Ok(()))
    }

    fn asked_where(
        args: &[&str],
        enabled: bool,
        here: impl Into<Option<Here>>,
        trusted: fn(&Path) -> ragon_update_rollback::Result<()>,
    ) -> (i32, String) {
        let here = Ok(here.into());
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let mut io = cli::Io { input: &mut io::empty(), out: &mut out, terminal: false };
        let code = rollback_where(&args, enabled, here, trusted, &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    /// A test install: a Mac client without a node, whose user is 501.
    fn test_install(root: &Path) -> Here {
        let client = root.join("client/bin");
        std::fs::create_dir_all(&client).unwrap();
        std::fs::write(client.join("ragon"), N1).unwrap();
        installed_in(root)
    }

    /// The same without a change to its programs.
    fn installed_in(root: &Path) -> Here {
        let client = root.join("client/bin");
        let folders = Folders { generations: root.join("generations"), state: root.join("state") };
        let installed = Installed { client: Some(client), user: Some("501".into()), ..Installed::default() };
        let layout = Layout { reserve_bytes: 0, ..Layout::unix(&folders, &installed) };
        Here { layout, ..Here::new(folders, Place::new(installed, None)) }
    }

    /// The record of a machine that keeps both versions, as an update leaves it.
    fn keep_both(layout: &Layout, state: State) {
        std::fs::create_dir_all(&layout.state).unwrap();
        std::fs::create_dir_all(&layout.generations).unwrap();
        let generation = |version: &str| -> Generation {
            let source = layout.state.join("unpacked").join(version);
            std::fs::create_dir_all(source.join("client")).unwrap();
            std::fs::write(source.join("client/ragon"), version).unwrap();
            build(layout, version, version, &source, &Launch::default(), &BTreeMap::new()).unwrap()
        };
        let record = Record {
            format: FORMAT,
            state,
            installed: generation(N1),
            previous: Some(generation(N)),
            activated: 0,
            since: None,
            operation: None,
            target: None,
            operation_id: String::new(),
            asked_by: "test".into(),
            was_healthy: true,
            returning: false,
            retries: 0,
            result: "broken".into(),
            leftovers: Vec::new(),
            boot: None,
            copy: FirstCopy::Sealed,
            prepared: false,
            tried: None,
            watchdog: None,
        };
        atomic_write(&layout.record(), &serde_json::to_vec(&record).unwrap()).unwrap();
    }

    fn files(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                found.extend(files(&path));
            } else {
                found.insert(path.clone(), std::fs::read(&path).unwrap());
            }
        }
        found
    }

    #[test]
    fn a_plain_update_is_not_a_rollback() {
        assert_eq!(run(&[]), None);
        assert_eq!(run(&["--check".to_string()]), None);
    }

    #[test]
    fn a_machine_that_was_never_set_up_refuses_with_one_line() {
        let root = tempfile::tempdir().unwrap();
        test_install(root.path());
        let before = files(root.path());
        for (enabled, line) in [(false, OFF), (true, NOT_SET_UP)] {
            let here = || test_install(root.path());
            for args in [vec!["--rollback"], vec!["--rollback", "--yes"], vec!["--check", "--rollback"]] {
                assert_eq!(asked(&args, enabled, here()), (1, format!("{line}\n")), "{args:?}");
            }
            let (code, out) = asked(&["--rollback", "--check", "--json"], enabled, here());
            let answer: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!((code, answer), (1, serde_json::json!({ "possible": false, "reason": line })));
        }
        assert_eq!(files(root.path()), before);
    }

    fn asked_to_set_up(
        args: &[&str],
        enabled: bool,
        here: impl Into<Option<Here>>,
        version: Option<&str>,
    ) -> (i32, String) {
        let args: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut out = Vec::new();
        let mut io = cli::Io { input: &mut io::Cursor::new("yes\n"), out: &mut out, terminal: true };
        let code = set_up(&args, enabled, Ok(here.into()), version, &mut io);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn the_set_up_is_refused_before_its_question_and_leaves_no_record() {
        let root = tempfile::tempdir().unwrap();
        let here = || test_install(root.path());
        let layout = test_install(root.path()).layout;
        let before = files(root.path());
        for (enabled, here, version, words) in [
            (false, here(), Some(N), OFF),
            (true, here(), None, "built from source"),
        ] {
            let (code, out) = asked_to_set_up(&[SET_UP], enabled, here, version);
            assert_eq!((code, out.lines().count()), (1, 1), "{out}");
            assert!(out.contains(words), "{out}");
        }
        assert_eq!(files(root.path()), before);
        assert!(!layout.state.exists() && !layout.generations.exists());
    }

    /// Tracker #1858: a Mac and Windows are set up as long as every program is of one version. On Linux the
    /// guarded containers are still missing, and are named first.
    #[test]
    fn one_version_reaches_the_question_and_a_mixture_is_refused_before_it() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap();
        let client = test_install(&path).place.installed.client.unwrap();
        let file = |name: &str| crate::update::installed_name(name);
        let programs = ["ragon", "ragon-rescue", crate::update::CODE_MODE_HOST].map(file);
        let write = |name: &str, version: &str| std::fs::write(client.join(name), format!("{name} {version}")).unwrap();
        for name in &programs {
            write(name, N);
        }
        let here = |fetch: fn(&[String]) -> anyhow::Result<Release>| {
            let programs = programs.clone();
            Here {
                fetch: Box::new(move |_| fetch(&programs)),
                replace: |machine| Machine {
                    trusted: |_| Ok(()),
                    can_close: |_| Ok(()),
                    // A Mac without a service. An empty list would mean there that the folder is unknown.
                    entries: if cfg!(target_os = "macos") {
                        vec![machine.folders.state.with_file_name("daemons")]
                    } else {
                        Vec::new()
                    },
                    ..machine
                },
                ..installed_in(&path)
            }
        };
        let release = |programs: &[String]| {
            let mut release = Release::new(N);
            for name in programs {
                release.add_bytes(&format!("client/{name}"), format!("{name} {N}").as_bytes());
            }
            Ok(release)
        };
        let ask = |here: Here| {
            let before = files(&path);
            let (code, out) = asked_to_set_up(&[SET_UP], true, here, Some(N));
            assert!(!path.join("state").exists() && !path.join("generations").exists());
            assert_eq!(files(&path), before);
            (code, out)
        };
        let refused = |here: Here, why: &str| {
            let (code, out) = ask(here);
            let why = if MISSING.is_empty() { why } else { MISSING };
            assert_eq!((code, out.lines().count()), (1, 1), "{out}");
            assert!(out.contains(why) && out.contains("Nothing was changed"), "{out}");
        };

        if MISSING.is_empty() {
            let mut out = Vec::new();
            let mut io = cli::Io { input: &mut io::Cursor::new("no\n"), out: &mut out, terminal: true };
            assert_ne!(set_up(&[SET_UP.to_string()], true, Ok(Some(here(release))), Some(N), &mut io), 0);
            let out = String::from_utf8(out).unwrap();
            assert!(out.contains("Set update rollback up on this machine?"), "{out}");
            assert!(!path.join("state").exists() && !path.join("generations").exists());
        } else {
            refused(here(release), MISSING);
        }
        refused(here(|_| anyhow::bail!("could not reach GitHub")), "could not reach GitHub");
        for name in &programs {
            write(name, N1);
            refused(here(release), name);
            write(name, N);
        }
        // A program that the release does not have.
        std::fs::write(client.join(file("ragon-search")), b"#!/bin/sh\n").unwrap();
        refused(here(release), &file("ragon-search"));
    }

    #[test]
    fn a_client_of_homebrew_or_scoop_is_refused_by_name_before_the_question() {
        for (marks, manager) in
            [(&[".ragon-homebrew-managed"] as &[&str], "Homebrew"), (&["install.json", "manifest.json"], "Scoop")]
        {
            let root = tempfile::tempdir().unwrap();
            let here = test_install(root.path());
            let client = here.place.installed.client.clone().unwrap();
            for name in marks {
                std::fs::write(client.join(name), "{}").unwrap();
            }
            let before = files(root.path());
            let (code, out) = asked_to_set_up(&[SET_UP], true, here, Some(N));
            assert_eq!((code, out.lines().count()), (1, 1), "{out}");
            assert!(out.starts_with(manager) && out.contains("Nothing was changed"), "{out}");
            assert_eq!(files(root.path()), before);
        }
    }

    /// Tracker #1327: everybody may create the state folder on Windows, so what a user wrote there stops
    /// no start, no update and no uninstall.
    #[test]
    fn a_record_that_a_user_wrote_does_not_count() {
        let root = tempfile::tempdir().unwrap();
        let layout = test_install(&root.path().canonicalize().unwrap()).layout;
        let own = layout.old[0].path.join("ragon");
        assert_eq!(counts(&layout, only_administrators_write), Ok(true), "nothing is there");
        std::fs::create_dir_all(&layout.state).unwrap();
        std::fs::write(layout.record(), "x").unwrap();
        // This folder belongs to the user of the test, as one below C:\ProgramData would.
        assert_eq!(program_to_start(&layout, &own, only_administrators_write), Ok(None));
        assert_eq!(counts(&layout, only_administrators_write), Ok(false));
        // The same record in a folder of an administrator does stop.
        let why = program_to_start(&layout, &own, |_| Ok(())).unwrap_err();
        assert!(why.contains("cannot be read"), "{why}");
        assert_eq!(counts(&layout, |_| Ok(())), Ok(true));
    }

    /// Tracker #2497: nothing is started from, or read in, a folder that a user can write, and nobody is
    /// locked out by one: it reads as a machine that was never set up.
    #[test]
    fn a_folder_that_a_user_can_write_reads_as_not_set_up() {
        let users: [(&str, Trusted); 5] = [
            ("generations", |path| refuse(path, "generations/501")),
            ("state", |path| refuse(path, "state/501")),
            ("record.json", |path| refuse(path, "record.json")),
            ("place.json", |path| refuse(path, "place.json")),
            // As the product asks: all of it belongs to the user of the test.
            ("everything", only_administrators_write),
        ];
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let here = || test_install(&root);
        let layout = here().layout;
        keep_both(&layout, State::Stable);
        std::fs::write(layout.state.join("place.json"), "{}").unwrap();
        let own = layout.old[0].path.join("ragon");
        let before = files(&root);

        // In folders of an administrator the kept version is started, and all three go on.
        let kept = program_to_start(&layout, &own, |_| Ok(())).unwrap().unwrap();
        assert!(kept.starts_with(&layout.generations), "{}", kept.display());
        assert!(that_counts(here(), |_| Ok(())).unwrap().is_some());

        let mut wrong = Vec::new();
        for (name, trusted) in users {
            let started = program_to_start(&layout, &own, trusted);
            if started != Ok(None) {
                wrong.push(format!("{name}: start: {started:?}"));
            }
            if that_counts(here(), trusted).unwrap().is_some() {
                wrong.push(format!("{name}: update: goes by the record"));
            }
            let json = serde_json::json!({ "possible": false, "reason": NOT_SET_UP }).to_string();
            for (args, line) in [
                (&["--rollback"] as &[&str], NOT_SET_UP),
                (&["--rollback", "--yes"], NOT_SET_UP),
                (&["--rollback", "--check"], NOT_SET_UP),
                (&["--rollback", "--check", "--json"], &json),
            ] {
                let (code, out) = asked_where(args, true, here(), trusted);
                if (code, out.as_str()) != (1, &format!("{line}\n")) {
                    wrong.push(format!("{name}: {args:?}: {code} {out}"));
                }
            }
            let (_, out) = asked_where(&["--rollback"], false, here(), trusted);
            assert_eq!(out, format!("{OFF}\n"), "{name}: off is off");
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert_eq!(files(&root), before, "nothing was written, not even a lock");
    }

    /// Tracker #1867: all but the file beside the record is an administrator's, so the machine is set up. What
    /// is installed is then not known, so nothing starts or changes, and the file is named.
    #[test]
    fn an_installation_whose_second_file_a_user_can_write_is_refused_and_not_ignored() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let layout = test_install(&root).layout;
        let theirs: Trusted = |path| refuse(path, "record-more.json");
        let own = root.join("client/bin/ragon");
        std::fs::create_dir_all(&layout.state).unwrap();
        std::fs::write(layout.record_more(), "[]").unwrap();
        assert_eq!(program_to_start(&layout, &own, theirs), Ok(None), "without a record nothing is set up");
        keep_both(&layout, State::Stable);
        let before = files(&root);
        let mut wrong = Vec::new();
        let started = program_to_start(&layout, &own, theirs);
        if !started.as_ref().is_err_and(|why| why.contains("record-more.json")) {
            wrong.push(format!("start: {started:?}"));
        }
        let updated = that_counts(installed_in(&root), theirs).err().map(|why| format!("{why:#}"));
        for (what, said) in [("update", updated), ("doctor", open_line(&layout, theirs))] {
            if !said.as_ref().is_some_and(|said| said.contains("record-more.json")) {
                wrong.push(format!("{what}: {said:?}"));
            }
        }
        for args in [&["--rollback"] as &[&str], &["--rollback", "--yes"], &["--rollback", "--check", "--json"]] {
            let (code, out) = asked_where(args, true, installed_in(&root), theirs);
            if code != 1 || !out.contains("record-more.json") || out.lines().count() != 1 {
                wrong.push(format!("{args:?}: {code} {out}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        assert_eq!(files(&root), before, "nothing was written, not even a lock");
    }

    /// Tracker #1858: whether the desktop app is installed has to be known before the question. Only a record
    /// or an app that is not there says that it is not.
    #[test]
    fn a_desktop_app_that_cannot_be_found_out_about_is_refused_before_the_question() {
        const LINE: &str = "whether the desktop app is installed is not known";
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        test_install(&root);
        let record = root.join("client").join(crate::update::APP_RECORD);
        let ask = || {
            let folders = Folders { generations: root.join("generations"), state: root.join("state") };
            let found = installation_of(&root.join("client/bin/ragon"), folders, None, None, |_| Ok(())).unwrap();
            let here = Here { fetch: Box::new(|_| anyhow::bail!("no release here")), ..found.unwrap() };
            let before = files(&root.join("client/bin"));
            let (code, out) = asked_to_set_up(&[SET_UP], true, here, Some(N));
            assert_eq!((code, out.lines().count()), (1, 1), "{out}");
            assert!(out.contains("Nothing was changed") && !out.contains("[y/N]"), "{out}");
            assert_eq!(files(&root.join("client/bin")), before);
            assert!(!root.join("state").exists() && !root.join("generations").exists());
            out
        };
        let mut wrong = Vec::new();
        let mut expect = |what: &str, refused: bool| {
            let out = ask();
            if out.contains(LINE) != refused {
                wrong.push(format!("{what}: {out}"));
            }
        };
        expect("no record", false);
        let gone = root.join("Ragon.app").display().to_string();
        let path = |app: &str| format!("path={app}\nversion=v{N}\n").into_bytes();
        let twice = [path(&gone), path("/another/Ragon.app")].concat();
        for (what, text, refused) in [
            ("the app was removed", path(&gone), false),
            ("empty", Vec::new(), true),
            ("no path", b"version=v1\n".to_vec(), true),
            ("no text", b"path=\xff\xfe\n".to_vec(), true),
            ("a path from nowhere", path("Ragon.app"), true),
            ("two paths", twice, true),
            ("a path that no system can look at", path(&format!("{gone}\0")), true),
        ] {
            std::fs::write(&record, text).unwrap();
            expect(what, refused);
        }
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        expect("a record that cannot be read", true);
        std::fs::remove_dir(&record).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink("nowhere", &record).unwrap();
            expect("a record that is a link to nothing", true);
            std::fs::remove_file(&record).unwrap();
            std::fs::write(&record, path(&gone)).unwrap();
            symlink("elsewhere", &gone).unwrap();
            expect("an app that is a link to nothing", true);
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Tracker #4268: a set-up with root's rights takes over the app that the record names, so a record that
    /// others can write does not name it.
    #[cfg(unix)]
    #[test]
    fn a_set_up_with_root_rights_does_not_take_the_app_from_a_record_that_others_can_write() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        test_install(&root);
        let record = root.join("client").join(crate::update::APP_RECORD);
        let ask = |trusted: fn(&Path) -> ragon_update_rollback::Result<()>, administrator| {
            let folders = Folders { generations: root.join("generations"), state: root.join("state") };
            let found = installation_for(&root.join("client/bin/ragon"), folders, None, None, trusted, administrator);
            let here = Here { fetch: Box::new(|_| anyhow::bail!("no release here")), ..found.unwrap().unwrap() };
            asked_to_set_up(&[SET_UP], true, here, Some(N)).1
        };
        let refusal = format!("{} can be changed without administrator rights", record.display());
        assert!(!ask(only_administrators_write, true).contains(&refusal), "without a record there is none to judge");

        std::fs::write(&record, format!("path={}\nversion=v{N}\n", root.join("Ragon.app").display())).unwrap();
        std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o666)).unwrap();
        let out = ask(only_administrators_write, true);
        assert!(out.contains(&refusal) && out.contains("Nothing was changed") && !out.contains("[y/N]"), "{out}");
        assert!(!root.join("state").exists() && !root.join("generations").exists());
        assert!(!ask(only_administrators_write, false).contains(&refusal), "a start without root's rights says nothing");
        assert!(!ask(|_| Ok(()), true).contains(&refusal), "a record that only root can change counts");
    }

    /// Tracker #2664: a kept version looks for its installation before anything is started, stopped or
    /// removed. What a user wrote there is not read, neither for it nor for another installation.
    #[test]
    fn a_kept_version_finds_its_installation_only_by_what_administrators_write() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let Here { folders, place, layout, .. } = test_install(&root);
        keep_both(&layout, State::Stable);
        let own_place = layout.state.join("place.json");
        let good = serde_json::to_string(&place).unwrap();
        std::fs::write(&own_place, &good).unwrap();
        let exe = layout.generation(N1).join("client/ragon");
        let find = |trusted: Trusted| {
            let folders = Folders { generations: folders.generations.clone(), state: folders.state.clone() };
            installation_of(&exe, folders, None, None, trusted)
        };
        let mut wrong = Vec::new();

        // Another user's folder, read first by its name, that says it is this installation.
        let theirs = folders.state.join("000_other");
        std::fs::create_dir_all(&theirs).unwrap();
        let elsewhere = Installed { client: Some(root.join("theirs")), ..place.installed.clone() };
        let spoofed = serde_json::to_string(&Place::new(elsewhere, Some(root.join("theirs.toml")))).unwrap();
        for (name, text) in [("torn", "{"), ("spoofed", spoofed.as_str())] {
            std::fs::write(theirs.join("place.json"), text).unwrap();
            let found = find(|path| refuse(path, "state/000_other"));
            let found = found.map(|here| here.map(|here| here.place)).map_err(|why| format!("{why:#}"));
            if found != Ok(Some(place.clone())) {
                wrong.push(format!("{name} beside it: {found:?}"));
            }
        }

        // Its own: the kept program goes on, and there is no record for it.
        let own: [(&str, Trusted); 3] = [
            ("state", |path| refuse(path, "state/501")),
            ("place.json", |path| refuse(path, "place.json")),
            ("everything", only_administrators_write),
        ];
        for (name, trusted) in own {
            for text in [good.as_str(), "{"] {
                std::fs::write(&own_place, text).unwrap();
                match find(trusted) {
                    Ok(None) => {}
                    Ok(Some(_)) => wrong.push(format!("{name}: was read")),
                    Err(why) => wrong.push(format!("{name}: {why:#}")),
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Tracker #2699: the system gives the real path of a running program, `\\?\C:\...` on Windows and one without
    /// links elsewhere. The folder of the kept versions is written another way there.
    #[test]
    fn a_kept_version_is_known_by_its_real_path() {
        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().canonicalize().unwrap();
        #[cfg(windows)]
        let written = crate::uninstall::strip_verbatim(&real);
        #[cfg(unix)]
        let written = {
            std::fs::create_dir(real.join("real")).unwrap();
            std::os::unix::fs::symlink(real.join("real"), real.join("link")).unwrap();
            real.join("link")
        };
        let Here {
            folders, mut place, ..
        } = test_install(&written);
        // As the set-up writes it down: the user who runs this.
        place.installed.user = Some(owner(&real).unwrap());
        let layout = Layout {
            reserve_bytes: 0,
            ..place.layout(&folders)
        };
        keep_both(&layout, State::Stable);
        std::fs::write(
            layout.state.join("place.json"),
            serde_json::to_string(&place).unwrap(),
        )
        .unwrap();
        let exe = layout
            .generation(N1)
            .join("client/ragon")
            .canonicalize()
            .unwrap();
        assert!(!exe.starts_with(&folders.generations), "{}", exe.display());
        let here = installation_of(&exe, folders, None, None, |_| Ok(()))
            .unwrap()
            .unwrap();
        // It would start itself without end.
        assert_eq!(program_to_start(&here.layout, &exe, |_| Ok(())), Ok(None));
        assert_eq!(here.place, place);
    }

    thread_local! {
        /// Stands in for the running program and its machine, in the thread of one test.
        pub(super) static RUNNING: std::cell::RefCell<Option<Running>> = const { std::cell::RefCell::new(None) };
    }

    /// Tracker #3868: `ragon update` from a kept version whose installation cannot be told.
    #[test]
    fn an_update_from_a_kept_version_says_what_to_run_instead() {
        for part in ["client", "node/bin"] {
            for broken in ["no place", "no state folder", "a torn place"] {
                let root = tempfile::tempdir().unwrap();
                let Here {
                    folders, layout, ..
                } = test_install(root.path());
                keep_both(&layout, State::Stable);
                match broken {
                    "no state folder" => std::fs::remove_dir_all(&layout.state).unwrap(),
                    "a torn place" => std::fs::write(layout.state.join("place.json"), "{").unwrap(),
                    _ => {}
                }
                RUNNING.set(Some(Running {
                    exe: layout.generation(N1).join(part).join("ragon"),
                    folders,
                    config: None,
                    admin: None,
                    trusted: |_| Ok(()),
                }));
                // The command's own first step, before it asks for a release.
                let why = crate::update::look_up_for_update().unwrap_err();
                RUNNING.set(None);
                let said = why.to_string();
                assert!(
                    said.contains(
                        "run `ragon update` with the installed ragon; nothing was changed"
                    ),
                    "{part}, {broken}: {said}"
                );
                assert!(
                    why.chain().count() > 1,
                    "{part}, {broken}: the cause is not said"
                );
            }
        }
        // Another program's failure stays as it is.
        let other = told_what_to_run(
            Path::new("/x/ragon"),
            Path::new("/kept"),
            Err(anyhow::anyhow!("torn")),
        );
        assert_eq!(format!("{:#}", other.map(|_| ()).unwrap_err()), "torn");
    }

    #[test]
    fn a_kept_version_without_a_record_that_counts_is_not_set_up() {
        assert_eq!(asked(&["--rollback"], true, None::<Here>), (1, format!("{NOT_SET_UP}\n")));
        assert_eq!(asked(&["--rollback"], false, None::<Here>), (1, format!("{OFF}\n")));
        let (code, out) = asked_to_set_up(&["--set-up-rollback"], true, None::<Here>, Some(N));
        assert!(code == 1 && out.contains("its record is ignored. Nothing was changed."), "{out}");
    }

    /// Tracker #1327: nobody reads what the boot job prints, so `ragon doctor` says it.
    #[test]
    fn doctor_names_an_old_path_that_the_boot_job_found_open() {
        let root = tempfile::tempdir().unwrap();
        let here = test_install(root.path());
        keep_both(&here.layout, State::Stable);
        assert_eq!(open_line(&here.layout, |_| Ok(())), None);
        std::fs::write(here.layout.open_report(), "client/ragon can still be changed\n").unwrap();
        let line = open_line(&here.layout, |_| Ok(())).unwrap();
        assert!(line.contains("client/ragon can still be changed") && line.lines().count() == 1, "{line}");
        // What a user wrote there is not read out.
        assert_eq!(open_line(&here.layout, only_administrators_write), None);
        assert_eq!(open_line(&here.layout, |path| refuse(path, "open-paths")), None, "the file itself is a user's");
        // Tracker #2691: it is read only after the folder was found to be an administrator's.
        std::fs::remove_file(here.layout.open_report()).unwrap();
        let line = open_line(&here.layout, |path| {
            if path.ends_with("state/501") {
                std::fs::write(path.join("open-paths"), "closed meanwhile\n").unwrap();
            }
            Ok(())
        });
        assert!(line.is_some_and(|line| line.contains("closed meanwhile")), "read before the check");
        // Undone since then.
        std::fs::remove_file(here.layout.record()).unwrap();
        assert_eq!(open_line(&here.layout, |_| Ok(())), None);
    }

    #[test]
    fn uninstall_undoes_only_what_was_set_up() {
        let root = tempfile::tempdir().unwrap();
        let here = test_install(root.path());
        let record = here.layout.record();
        assert!(undo_there(&here).unwrap().is_none());
        std::fs::create_dir_all(&here.layout.state).unwrap();
        assert!(undo_there(&here).unwrap().is_none());
        std::fs::write(record, "torn").unwrap();
        if cfg!(windows) {
            let why = undo_there(&here).err().unwrap();
            assert!(why.contains("--undo") && why.contains("nothing was removed"), "{why}");
        } else {
            let undo = undo_there(&here).unwrap().unwrap();
            assert_eq!(undo.rescue[..2], [here.folders.rescue().display().to_string(), "--undo".into()]);
            assert_eq!(Some(undo.client), here.place.installed.client);
        }
    }

    /// The set-up is taken back first, and then the client at the old path removes itself. Nothing is
    /// removed when the first part fails.
    #[test]
    #[cfg(unix)]
    fn uninstall_continues_with_the_client_at_the_old_path_after_the_undo() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("log");
        let script = |name: &str, code: i32| {
            let path = root.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\necho \"{name} $*\" >> '{}'\nexit {code}\n", log.display())).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.display().to_string()
        };
        script("ragon", 7);
        let undo = |code| Undo { rescue: vec![script("rescue", code), "--undo".into(), "--user=501".into()], client: root.path().into() };
        let args = ["--purge".to_string(), "--yes".to_string()];
        assert_eq!(undo(1).then_uninstall(&args, true, true), 1);
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "rescue --undo --user=501 --yes\n");
        assert_eq!(undo(0).then_uninstall(&args, true, true), 7, "the exit code is the uninstall's own");
        let said = std::fs::read_to_string(&log).unwrap();
        assert!(said.ends_with("rescue --undo --user=501 --yes\nragon uninstall --purge --yes\n"), "{said}");
    }

    #[test]
    fn the_set_up_takes_no_answer_beforehand() {
        let root = tempfile::tempdir().unwrap();
        for args in [vec![SET_UP, "--yes"], vec![SET_UP, "--rollback"], vec![SET_UP, SET_UP]] {
            assert_eq!(asked_to_set_up(&args, true, test_install(root.path()), Some(N)), (2, format!("{SET_UP_USAGE}\n")), "{args:?}");
        }
    }

    #[test]
    fn what_only_ragon_rescue_takes_is_not_an_argument_here() {
        let root = tempfile::tempdir().unwrap();
        for args in [
            vec!["--rollback", "--watchdog=13"],
            vec!["--rollback", "--resume"],
            vec!["--rollback", "--json"],
            vec!["--rollback", "--yes", "--check"],
            vec!["--rollback", "extra"],
        ] {
            assert_eq!(asked(&args, true, test_install(root.path())), (2, format!("{USAGE}\n")), "{args:?}");
        }
    }

    #[test]
    fn the_answer_comes_from_the_record_and_changes_nothing() {
        for (state, line) in [
            (State::Adopting, "restart this machine"),
            (State::Repair, "needs repair: broken"),
            // Both versions are kept and whole, so only what this version cannot check is in the way. A
            // Mac and Windows cannot tell where the data is: this installation has no configuration file.
            (State::Stable, if cfg!(target_os = "linux") { NOT_YET } else { "where the data" }),
        ] {
            let root = tempfile::tempdir().unwrap();
            keep_both(&test_install(root.path()).layout, state);
            let before = files(root.path());
            for args in [["--rollback", "--check"], ["--rollback", "--yes"]] {
                let (code, out) = asked(&args, true, test_install(root.path()));
                assert_eq!(code, 1);
                assert!(out.contains(line), "{state:?} {args:?}: {out}");
            }
            let mut after = files(root.path());
            after.retain(|path, _| !path.ends_with("update.lock") && !path.ends_with(".install.lock"));
            assert_eq!(after, before, "{state:?}");
        }
    }

    #[test]
    fn a_changed_file_of_the_previous_version_is_named() {
        let root = tempfile::tempdir().unwrap();
        let here = test_install(root.path());
        keep_both(&here.layout, State::Stable);
        let kept = here.layout.generation(N).join("client/ragon");
        std::fs::write(&kept, "changed").unwrap();
        let (code, out) = asked(&["--rollback", "--check"], true, here);
        assert_eq!(code, 1);
        assert!(!out.contains(NOT_YET) && out.contains("ragon"), "{out}");
    }

    #[test]
    #[cfg(unix)]
    fn the_stores_of_a_release_come_from_its_own_program_or_not_at_all() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let program = root.path().join("ragon-rescue");
        assert!(format!("{:#}", stores_of(root.path()).unwrap_err()).contains("ragon-rescue"));
        for (text, known) in [
            ("[ \"$1\" = --stores ] && echo '{\"state\": [\"5\"]}'", true),
            ("echo 'usage: ragon-rescue'", false),
            ("echo '{}'; exit 2", false),
        ] {
            std::fs::write(&program, format!("#!/bin/sh\n{text}\n")).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(stores_of(root.path()).is_ok(), known, "{text}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_client_belongs_to_the_owner_of_its_folder() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let mine = std::fs::metadata(root.path()).unwrap().uid();
        assert_eq!(owner(root.path()).unwrap(), mine.to_string());
    }
}
