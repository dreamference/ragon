//! `/airgapped`: how much of the internet a session may use (specs/DREAMFERENCE_RAGON_AIRGAPPED.md).
//!
//! The levels and their resolution live in the leaf crate `ragon-airgapped` (`airgapped/`), because
//! Codex's sandbox helper asks the same question for every command it starts (patch 0019) and must
//! not depend on the launcher. This module is what the user sees: the command, the status, the
//! `default` writer, and the World State section that tells the model when the level changes.
//!
//! It also keeps the **seals**: a session seen at `on` gets a file under the user's runtime directory,
//! which the command sandbox cannot write, and the leaf crate holds the level at `on` while that
//! file exists. Without it `ragon` started in the home directory let a command rewrite its own
//! level file (`~/.ragon` is inside the working directory there). The seal is written by this
//! process (when the section below sees `on`, and by `/airgapped on`), removed by `/airgapped off`,
//! and pruned at the next launch once the process that wrote it is gone.
//!
//! The level file is keyed by thread id, the only id the TUI's hook and the World State input
//! carry; the sandbox helper also looks under the root session's id, so a subagent with no file of
//! its own takes its parent's.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use std::time::SystemTime;

use codex_extension_api::ContextContributor;
use codex_extension_api::ExtensionFuture;
use codex_extension_api::ExtensionRegistryBuilder;
use codex_extension_api::PreviousWorldStateSection;
use codex_extension_api::RenderedWorldStateFragment;
use codex_extension_api::WorldStateContributionInput;
use codex_extension_api::WorldStateSectionContribution;
pub use ragon_airgapped::ENV_VAR;
pub use ragon_airgapped::Level;
pub use ragon_airgapped::Resolved;
pub use ragon_airgapped::TOML_KEY;
use serde_json::Value;
use serde_json::json;

const SECTION_ID: &str = "airgapped";
const START_MARKER: &str = "<airgapped>";
const END_MARKER: &str = "</airgapped>";
const SESSION_FILE_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const USAGE: &str = "Usage: /airgapped [off|on] or /airgapped default <off|on>";

/// What the model is told when the level changes to `on`.
pub const ON_TEXT: &str = "This session has no network. ragon-search, ragon-fetch, ragon-admin gmail, curl, git fetch and push, and package installs fail by design. Do not try them, and do not ask to run a command outside the sandbox to get around it. Work from the files here; when an answer needs something you cannot look up, say which part is from memory and may be out of date.";

/// What the model is told when the level goes back to `off`.
/// Said plainly and with the commands named: the first wording ("the earlier restriction no longer
/// applies") was delivered and the model still refused to run `curl`, quoting the `on` message.
pub const OFF_TEXT: &str = "The user has lifted this session's air-gap restriction. The earlier message about it no longer applies: commands have the network again, and curl, git fetch and push, package installs, ragon-search and ragon-fetch work as the system prompt describes. Run them when the task calls for it.";

/// Whether a session's level can change while it runs. On Linux every sandboxed command goes through
/// Codex's helper, which reads the level for that command (patch 0019). On macOS the sandbox is
/// Seatbelt, whose network rule Codex derives from the configuration once, when `ragon` starts: the
/// launcher can set it then ([`launch_overrides`]), and nothing it writes later reaches a running
/// session. So there the level is fixed at launch, and `/airgapped <level>` says so instead of
/// claiming a change it cannot make.
const LEVEL_FIXED_AT_LAUNCH: bool = cfg!(target_os = "macos");

/// The configured level this process was launched at.
static LAUNCH_LEVEL: std::sync::OnceLock<Level> = std::sync::OnceLock::new();

pub(crate) fn note_launch_level(level: Level) {
    let _ = LAUNCH_LEVEL.set(level);
}

/// Whether the level is not one that was fixed at `on`, or at one nobody noted, when the process was
/// launched: what the files say later does not reach its sessions then.
pub(crate) fn open_at_launch() -> bool {
    !LEVEL_FIXED_AT_LAUNCH || LAUNCH_LEVEL.get() == Some(&Level::Off)
}

/// The `-c` setting that takes the network away from the workspace-write sandbox.
const NO_NETWORK_SETTING: &str = "sandbox_workspace_write.network_access=false";
const NETWORK_KEY: &str = "sandbox_workspace_write.network_access";
const NETWORK_TABLE: &str = "sandbox_workspace_write";

/// The `key=value` of a `-c` written in one word, as clap takes it: `--config=k=v`, `-ck=v`, `-c=k=v`.
fn attached_config(arg: &str) -> Option<&str> {
    arg.strip_prefix("--config=")
        .or_else(|| arg.strip_prefix("-c").map(|rest| rest.strip_prefix('=').unwrap_or(rest)))
        .filter(|setting| !setting.is_empty())
}

/// The words Codex can read as options: those before the first `--`. After it clap takes every word
/// as it is, and no option of a session takes a `--` as its value.
pub(crate) fn options(user_args: &[String]) -> &[String] {
    user_args.split(|arg| arg == "--").next().unwrap_or_default()
}

/// The `key=value` of every `-c` in `user_args`, in order.
fn config_settings(user_args: &[String]) -> impl Iterator<Item = &str> {
    let mut args = options(user_args).iter().map(String::as_str);
    std::iter::from_fn(move || {
        loop {
            match args.next()? {
                "-c" | "--config" => return args.next(),
                arg => {
                    if let Some(setting) = attached_config(arg) {
                        return Some(setting);
                    }
                }
            }
        }
    })
}

/// What `-c` settings leave in `sandbox_workspace_write.network_access`, applied in order as Codex
/// applies them (`config/src/overrides.rs`): a table replaces the whole table before it. `None` is
/// a key left to the configuration files, where Ragon writes `true` unless the user chose.
fn network_after<'a>(settings: impl IntoIterator<Item = &'a str>) -> Option<toml::Value> {
    let mut network = None;
    for (key, value) in settings.into_iter().filter_map(|setting| setting.split_once('=')) {
        let (key, value) = (key.trim(), value.trim());
        let value = toml::from_str::<toml::Table>(&format!("v = {value}"))
            .ok()
            .and_then(|mut table| table.remove("v"))
            .unwrap_or_else(|| toml::Value::String(value.to_string()));
        if key == NETWORK_TABLE {
            network = value.get("network_access").cloned();
        } else if key == NETWORK_KEY {
            network = Some(value);
        } else if key.strip_prefix(NETWORK_KEY).is_some_and(|rest| rest.starts_with('.')) {
            // A key below it makes it a table, which is no answer.
            network = Some(toml::Value::Table(toml::Table::new()));
        }
    }
    network
}

fn network_refusal() -> String {
    format!(
        "airgapped is on, and -c {NETWORK_KEY} would decide the sandbox's network instead. Leave it out, or run ragon airgapped default off ({ENV_VAR}=off for one run)."
    )
}

/// The last look at a command line before Codex gets it: `settings` is the `-c` list clap makes of
/// `args`. Where the launcher took the network away at launch, the list has to end that way, however
/// it was written.
pub fn check_final_settings(args: &[std::ffi::OsString], settings: &[String]) -> Result<(), String> {
    if LEVEL_FIXED_AT_LAUNCH && resolve(None).level == Level::On { final_settings(args, settings) } else { Ok(()) }
}

fn final_settings(args: &[std::ffi::OsString], settings: &[String]) -> Result<(), String> {
    let launched = args.windows(2).any(|pair| pair[0] == "-c" && pair[1] == NO_NETWORK_SETTING);
    if launched && network_after(settings.iter().map(String::as_str)) != Some(toml::Value::Boolean(false)) {
        return Err(network_refusal());
    }
    Ok(())
}

/// What enforces `on` here, for the status.
fn enforced_line(fixed_at_launch: bool) -> String {
    if fixed_at_launch {
        "Enforced: sandboxed commands run with no network (Seatbelt, set when ragon started).".to_string()
    } else {
        format!("Enforced: sandboxed commands run with no network ({ENFORCED_BY}).")
    }
}

/// The `-c` settings a launch at `level` needs on this platform, or why it must not start. On
/// macOS a configured `on` becomes `sandbox_workspace_write.network_access=false`, which Codex turns
/// into Seatbelt's network denial for every workspace-write command; the read-only sandbox is given
/// the network only below `on` (patch 0031 asks [`ragon_airgapped::read_only_network`] per command),
/// and Full Access is refused by [`full_access_conflict`]. A `-c` of the same key from the user
/// would decide instead, so it is refused rather than silently lost or obeyed; so is a table of it
/// that does not say `network_access=false` itself.
pub fn launch_overrides(user_args: &[String], level: Level) -> Result<Vec<String>, String> {
    launch_overrides_for(user_args, level, LEVEL_FIXED_AT_LAUNCH)
}

fn launch_overrides_for(user_args: &[String], level: Level, fixed_at_launch: bool) -> Result<Vec<String>, String> {
    if !fixed_at_launch || level != Level::On {
        return Ok(Vec::new());
    }
    let typed_key = config_settings(user_args).any(|text| text.split_once('=').is_some_and(|(key, _)| key.trim() == NETWORK_KEY));
    // A whole table replaces the launcher's key as well; one that says `false` itself changes nothing.
    let network = network_after(std::iter::once(NO_NETWORK_SETTING).chain(config_settings(user_args)));
    if typed_key || network != Some(toml::Value::Boolean(false)) {
        return Err(network_refusal());
    }
    Ok(vec![NO_NETWORK_SETTING.to_string()])
}

/// The launch arguments with [`launch_overrides`] added after the program name, where Codex reads
/// global `-c` settings.
pub fn with_launch_policy(
    args: Vec<std::ffi::OsString>,
    user_args: &[String],
    level: Level,
) -> Result<Vec<std::ffi::OsString>, String> {
    let settings = launch_overrides(user_args, level)?;
    if settings.is_empty() {
        return Ok(args);
    }
    let mut args = args.into_iter();
    let mut out: Vec<std::ffi::OsString> = args.next().into_iter().collect();
    for setting in settings {
        out.extend(["-c".into(), setting.into()]);
    }
    out.extend(args);
    Ok(out)
}

/// What `/airgapped <level>` says on a platform where the level is fixed at launch.
fn fixed_at_launch_lines(level: Level, now: Level) -> Vec<String> {
    vec![
        format!(
            "Airgapped not changed: this session stays {}. On macOS the sandbox's network is set once, when ragon starts, so a level cannot change inside a running session.",
            now.name()
        ),
        format!(
            "To start at {0}: ragon airgapped default {0} (or {ENV_VAR}={0} for one run), then restart ragon.",
            level.name()
        ),
    ]
}

fn summary(level: Level) -> &'static str {
    match level {
        Level::Off => "search through every engine SearXNG has enabled; pages fetched directly",
        Level::On => "no network for anything the agent runs: no search, no fetch, no Gmail",
    }
}

fn text(level: Level) -> &'static str {
    match level {
        Level::Off => OFF_TEXT,
        Level::On => ON_TEXT,
    }
}

/// Resolves the level for a thread (or, with none, the configured level), reading every tier.
pub fn resolve(thread_id: Option<&str>) -> Resolved {
    ragon_airgapped::resolve(&[thread_id.unwrap_or_default()])
}

/// Deletes session files older than thirty days, and the seals of `ragon` processes that have
/// exited. Called at launch; errors are ignored.
pub fn prune_session_files() {
    if let Some(dir) = ragon_airgapped::codex_home().map(|home| home.join(ragon_airgapped::SESSION_DIR)) {
        prune_older_than(&dir, SESSION_FILE_MAX_AGE, SystemTime::now());
    }
    // Without /proc (not Linux) nothing can be told about a process, and nothing is pruned; on
    // Windows the process table answers instead.
    if let Some(dir) = ragon_airgapped::seal_dir() {
        if cfg!(windows) {
            prune_seals(&dir, process_alive);
        } else if Path::new("/proc/self").exists() {
            prune_seals(&dir, |pid| Path::new(&format!("/proc/{pid}")).exists());
        }
    }
}

/// Whether process `pid` is running (also worktree.rs's check).
#[cfg(windows)]
pub(crate) fn process_alive(pid: u32) -> bool {
    ragon_supervisor::process::is_running(pid)
}

#[cfg(not(windows))]
fn process_alive(_pid: u32) -> bool {
    false
}

/// Removes the seals whose writer is no longer running: "sealed until `ragon` is restarted".
fn prune_seals(dir: &Path, alive: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let writer = std::fs::read_to_string(entry.path()).ok().and_then(|text| text.trim().parse::<u32>().ok());
        if !writer.is_some_and(&alive) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Holds a session at `on`: writes its seal, naming this process. Returns the seal's path, or None
/// when there is no place a command cannot write (no runtime directory).
fn seal(thread_id: &str) -> Option<std::path::PathBuf> {
    let path = ragon_airgapped::seal_file(thread_id)?;
    let own = format!("{}\n", std::process::id());
    if std::fs::read_to_string(&path).is_ok_and(|text| text == own) {
        return Some(path);
    }
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(&path, own).ok()?;
    Some(path)
}

/// Lifts the hold. Only `/airgapped off`, typed by the user, calls this.
fn unseal(thread_id: &str) {
    if let Some(path) = ragon_airgapped::seal_file(thread_id) {
        let _ = std::fs::remove_file(path);
    }
}

/// What `/airgapped` says about whether a command could change the level it runs under: checked
/// for this session, not fixed text.
fn guard_lines(level: Level, seal: Option<&Path>, exposed: bool, can_seal: bool) -> Vec<String> {
    if let Some(seal) = seal {
        return vec![format!(
            "Held: commands cannot change this level. It is kept outside the folders they can write ({}); /airgapped off lifts it.",
            seal.display()
        )];
    }
    if level == Level::On && exposed && !can_seal {
        return vec![
            "NOT ENFORCED against a command rewriting the level: ragon was started in a folder that contains its own settings, and there is no runtime directory to hold the level outside it. Start ragon in a project folder, or set DREAMFERENCE_RAGON_AIRGAPPED=on.".to_string(),
        ];
    }
    Vec::new()
}

/// [`guard_lines`] for a thread, read from the machine.
fn guard_lines_now(level: Level, thread_id: Option<&str>) -> Vec<String> {
    let seal = thread_id.and_then(ragon_airgapped::seal_file).filter(|path| path.is_file());
    guard_lines(
        level,
        seal.as_deref(),
        ragon_airgapped::level_files_exposed(),
        ragon_airgapped::seal_dir().is_some(),
    )
}

fn prune_older_than(dir: &Path, max_age: Duration, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > max_age);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Unit tests link this module with cfg(test); integration tests link the ordinary library.
fn test_write_refused() -> bool {
    let case = std::env::var_os("RAGON_TEST_CASE_FILE").map(std::path::PathBuf::from);
    if !cfg!(test) && case.is_none() {
        return false;
    }
    let Some(root) = case.as_deref().and_then(Path::parent).filter(|path| path.is_absolute()) else {
        return true;
    };
    let config = root.join(".config/dreamference/config.toml");
    let (runtime_key, runtime) = if cfg!(windows) { ("LOCALAPPDATA", "local") } else { ("XDG_RUNTIME_DIR", "run") };
    let runtime = root.join(runtime);
    std::env::var_os("RAGON_TEST_CONFIG_FILE").as_deref() != Some(config.as_os_str())
        || ragon_airgapped::user_config_file().as_ref() != Some(&config)
        || ragon_airgapped::codex_home() != Some(root.join(".ragon"))
        || std::env::var_os(runtime_key).as_deref() != Some(runtime.as_os_str())
        || !runtime.is_dir()
}

/// Runs `/airgapped [args]` and returns the lines to print. It never calls the model. Generic over
/// the thread id so the TUI's hook can pass its `Option<ThreadId>` as it is.
pub fn command<T: std::fmt::Display>(thread_id: Option<T>, args: &str) -> Vec<String> {
    let thread_id = thread_id.map(|id| id.to_string());
    answer(thread_id.as_deref(), args).unwrap_or_else(NotDone::lines)
}

/// Why `/airgapped` did not do what it was asked; the lines say so to the user. `ragon airgapped`
/// ends with the exit code from it, never from the text (tracker #4629).
enum NotDone {
    /// Not a form the command knows: exit 2.
    Usage(Vec<String>),
    /// Refused, or not saved: exit 1.
    Refused(Vec<String>),
}

impl NotDone {
    fn lines(self) -> Vec<String> {
        match self {
            NotDone::Usage(lines) | NotDone::Refused(lines) => lines,
        }
    }

    fn exit_code(&self) -> i32 {
        match self {
            NotDone::Usage(_) => 2,
            NotDone::Refused(_) => 1,
        }
    }
}

fn refused(line: String) -> NotDone {
    NotDone::Refused(vec![line])
}

/// [`command`]: the lines when it did what was asked, else why not.
fn answer(thread_id: Option<&str>, args: &str) -> Result<Vec<String>, NotDone> {
    let words: Vec<&str> = args.split_whitespace().collect();
    // On Windows only the elevated sandbox, set up, takes a command's network away (§7.4).
    let wanted = match words.as_slice() {
        [name] => Level::parse(name),
        [default, name] if default.eq_ignore_ascii_case("default") => Level::parse(name),
        _ => None,
    };
    if wanted.is_some() && test_write_refused() {
        return Err(refused("Airgapped not changed: test requires explicit temporary config and state paths.".into()));
    }
    if cfg!(windows)
        && wanted == Some(Level::On)
        && let Some(lines) = windows_on_refusal(windows_sandbox_of(&[], &config_layers()), windows_sandbox_set_up_now())
    {
        return Err(NotDone::Refused(lines));
    }
    // On Linux the sandbox's empty network namespace is what enforces `on`: with bubblewrap refused
    // its namespaces there is nothing to enforce it (userns.rs).
    if wanted == Some(Level::On)
        && let Some(lines) = crate::userns::on_refusal_now()
    {
        return Err(NotDone::Refused(lines));
    }
    match (words.as_slice(), wanted) {
        ([], _) => {
            let resolved = resolve(thread_id);
            let guard = guard_lines_now(resolved.level, thread_id);
            Ok(status_lines(&resolved, thread_id.is_some(), &guard))
        }
        ([_], Some(level)) => set_session(thread_id, level),
        ([_, _], Some(level)) => set_default(thread_id, level),
        _ => Err(NotDone::Usage(vec![USAGE.to_string()])),
    }
}

/// Runs `ragon airgapped …` from a shell: the status of the configured level, or `default
/// <level>`. Returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    if args.iter().any(|arg| arg == "--json") {
        return match json_options(args) {
            Some(options) => {
                println!("{}", json_answer(&options.resolve()));
                0
            }
            None => {
                println!("{JSON_USAGE}");
                2
            }
        };
    }
    let answered = match args.first().map(String::as_str) {
        None => answer(None, ""),
        Some("default") => answer(None, &args.join(" ")),
        // The level a thread is at, for a client that is not inside the session: the desktop
        // app's Work window shows it in its title bar (desktop/electron/src/airgapped.ts).
        Some("--thread") if args.len() == 2 => answer(args.get(1).map(String::as_str), ""),
        Some(_) => Err(NotDone::Usage(vec![
            "Usage: ragon airgapped [default <off|on>] [--thread <id>]".to_string(),
            JSON_USAGE.to_string(),
            format!("For one run: {ENV_VAR}=on ragon exec …; inside a session: /airgapped <level>."),
        ])),
    };
    let code = if crate::help::requested(args) {
        0
    } else {
        answered.as_ref().err().map_or(0, NotDone::exit_code)
    };
    for line in answered.unwrap_or_else(NotDone::lines) {
        println!("{line}");
    }
    code
}

const JSON_USAGE: &str = "       ragon airgapped --json [--thread <id>] [--cwd <dir>] [--sealed-by <pid>]";

/// What `ragon airgapped --json` was asked about (spec §6.5).
#[derive(Debug, Default, PartialEq, Eq)]
struct JsonOptions {
    thread: Option<String>,
    cwd: Option<std::path::PathBuf>,
    sealed_by: Option<u32>,
}

impl JsonOptions {
    /// The level in force, as the text form resolves it, judged from `cwd`'s repository and held
    /// at `on` by a seal the process `sealed_by` wrote.
    fn resolve(&self) -> Resolved {
        let ids = [self.thread.as_deref().unwrap_or_default()];
        let cwd = self.cwd.clone().or_else(|| std::env::current_dir().ok()).unwrap_or_default();
        let resolved = ragon_airgapped::resolve_in(&ids, std::env::var(ENV_VAR).ok(), &cwd);
        match self.sealed_by {
            Some(pid) => held_by_seal(resolved, ragon_airgapped::sealed_by(pid)),
            None => resolved,
        }
    }
}

/// Parses `--json`'s options; `None` for anything else, a repeated option or a bad pid.
fn json_options(args: &[String]) -> Option<JsonOptions> {
    let mut options = JsonOptions::default();
    let mut seen_json = false;
    let mut words = args.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" if !seen_json => seen_json = true,
            "--thread" if options.thread.is_none() => options.thread = Some(words.next()?.clone()),
            "--cwd" if options.cwd.is_none() => options.cwd = Some(words.next()?.into()),
            "--sealed-by" if options.sealed_by.is_none() => options.sealed_by = Some(words.next()?.parse().ok()?),
            _ => return None,
        }
    }
    Some(options)
}

/// `resolved`, or `on` from a seal when `sealed` holds and the files say less.
fn held_by_seal(resolved: Resolved, sealed: bool) -> Resolved {
    if !sealed || resolved.level == Level::On {
        return resolved;
    }
    Resolved { level: Level::On, source: ragon_airgapped::Source::Sealed, invalid: resolved.invalid }
}

/// The one line `ragon airgapped --json` prints: `{"level","tier","source","invalid"}`.
fn json_answer(resolved: &Resolved) -> String {
    // In this order, which serde_json's map would sort.
    format!(
        "{{\"level\":{},\"tier\":{},\"source\":{},\"invalid\":{}}}",
        json!(resolved.level.name()),
        json!(resolved.source.tier()),
        json!(resolved.source.label()),
        json!(resolved.invalid),
    )
}

/// What takes the network away from a sandboxed command at `on`.
const ENFORCED_BY: &str = if cfg!(windows) { "the Windows sandbox's offline account" } else { "bwrap --unshare-net" };

fn status_lines(resolved: &Resolved, in_session: bool, guard: &[String]) -> Vec<String> {
    let mut lines = vec![format!("Airgapped: {} ({})", resolved.level.name(), resolved.source.label())];
    for level in Level::ALL {
        let marker = if level == resolved.level { "   ← in force" } else { "" };
        lines.push(format!("  {:<11} {}{marker}", level.name(), summary(level)));
    }
    if resolved.level == Level::On {
        lines.push(enforced_line(LEVEL_FIXED_AT_LAUNCH));
        lines.push("NOT ENFORCED for: Full Access, a command you approve to run outside the sandbox, MCP servers, and ragon's own connection to the model server.".to_string());
        lines.push(crate::plugins::STATUS_LINE.to_string());
    }
    lines.extend(guard.iter().cloned());
    lines.extend(resolved.invalid.iter().map(|note| format!("Note: {note}.")));
    lines.push("Not covered at any level: the web chat, MCP servers you configured.".to_string());
    lines.push(if LEVEL_FIXED_AT_LAUNCH {
        "Change: ragon airgapped default <level>, then restart ragon (on macOS the level is set when ragon starts).".to_string()
    } else if in_session {
        "Change: /airgapped on (this session) or /airgapped default on (new sessions).".to_string()
    } else {
        "Change: ragon airgapped default <level> (new sessions), or /airgapped <level> inside a session.".to_string()
    });
    lines
}

fn set_session(thread_id: Option<&str>, level: Level) -> Result<Vec<String>, NotDone> {
    if LEVEL_FIXED_AT_LAUNCH {
        return Err(NotDone::Refused(fixed_at_launch_lines(level, resolve(thread_id).level)));
    }
    let Some(path) = thread_id.and_then(ragon_airgapped::session_file) else {
        return Err(refused("No session yet: send a message first, or use /airgapped default <level>.".to_string()));
    };
    // The user typed this, in a process no command controls: the one place a hold may be lifted.
    // Sealed before the file is written, lifted before it is, so no command starts in between
    // under a looser level than the user asked for.
    let thread = thread_id.unwrap_or_default();
    if level == Level::On {
        seal(thread);
    } else {
        unseal(thread);
    }
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, format!("{}\n", level.name())));
    if let Err(err) = written {
        return Err(refused(format!("Could not save the level to {}: {err}", path.display())));
    }
    // With no place for a seal, an exposed level file may tighten but not loosen (leaf crate).
    let now = resolve(thread_id);
    if now.level != level {
        let mut lines = vec![format!(
            "Airgapped stays at {} ({}): ragon was started in a folder that contains its own settings, so commands could have written this session's level and it is not trusted to loosen.",
            now.level.name(),
            now.source.label()
        )];
        lines.push(format!(
            "To change it: ragon airgapped default {0}, or {ENV_VAR}={0}, then restart ragon.",
            level.name()
        ));
        return Err(NotDone::Refused(lines));
    }
    let mut lines = vec![format!(
        "Airgapped: {} for this session, from the next command the agent starts.",
        level.name()
    )];
    lines.extend(guard_lines_now(level, thread_id));
    match level {
        Level::On => {
            lines.push(
                "Sandboxed commands now run with no network. Not covered: Full Access, commands you approve to run outside the sandbox, MCP servers.".to_string(),
            );
            lines.extend(crate::compat::takeover_airgapped_line());
        }
        Level::Off => {}
    }
    Ok(lines)
}

/// Printed after "off" while the telemetry export still holds a refused air gap. Only Admin lifts
/// that: the refusal is its question's answer.
const EXPORT_HELD: &str = "The telemetry export of this machine stays held, because an air gap set on in Admin \
    was not confirmed. To lift that, set the air gap again in Admin: on, then off.";

fn export_held() -> bool {
    ragon_telemetry_export::settings::default_dir()
        .is_some_and(|dir| ragon_telemetry_export::settings::not_confirmed(&dir).is_some())
}

fn set_default(thread_id: Option<&str>, level: Level) -> Result<Vec<String>, NotDone> {
    let Some(path) = ragon_airgapped::user_config_file() else {
        return Err(refused("Could not find a configuration file to write: HOME is not set.".to_string()));
    };
    let _held = ragon_airgapped::hold_user_config(&path);
    // Only a file that is not there counts as empty: one that cannot be read is not written over.
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(refused(format!("Could not read {}: {err}", path.display()))),
    };
    let updated = match with_default(&existing, level) {
        Ok(updated) => updated,
        Err(err) => return Err(refused(format!("Could not update {}: {err}", path.display()))),
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(anyhow::Error::from)
        .and_then(|()| crate::write_through(&path, updated.as_bytes()));
    if let Err(err) = written {
        return Err(refused(format!("Could not write {}: {err}", path.display())));
    }
    let mut lines = vec![format!(
        "Airgapped: {} for new sessions ({TOML_KEY} in {}).",
        level.name(),
        path.display()
    )];
    if thread_id.is_some() && LEVEL_FIXED_AT_LAUNCH {
        lines.push(format!(
            "This session stays {} until ragon restarts: on macOS the sandbox's network is set when ragon starts.",
            resolve(thread_id).level.name()
        ));
    } else if thread_id.is_some() {
        // The default is saved either way; the session's own answer follows it.
        lines.extend(set_session(thread_id, level).unwrap_or_else(NotDone::lines));
    }
    // Say so when another tier still decides differently for a new session.
    let configured = resolve(None);
    if configured.level != level {
        lines.push(format!(
            "New sessions still start at {}: {} says so.",
            configured.level.name(),
            configured.source.label()
        ));
    }
    if level == Level::Off && export_held() {
        lines.push(EXPORT_HELD.to_string());
    }
    Ok(lines)
}

/// The TOML text with `ragon_airgapped` set to `level`, everything else kept as written. The key
/// is inserted before the first table, where a top-level key has to be.
fn with_default(existing: &str, level: Level) -> Result<String, toml_edit::TomlError> {
    let mut document: toml_edit::DocumentMut = existing.parse()?;
    let mut value = toml_edit::Value::from(level.name());
    if let Some(previous) = document.get(TOML_KEY).and_then(toml_edit::Item::as_value) {
        *value.decor_mut() = previous.decor().clone();
    }
    document[TOML_KEY] = toml_edit::Item::Value(value);
    Ok(document.to_string())
}

/// What `ragon` prints before a session that starts at `on` (§5.3), so the user sees whether the
/// level holds before typing anything; nothing at the other levels. `exposed` and `can_seal` are
/// as for [`guard_lines`]: the seal itself is written with the first message, so at start the only
/// hole that depends on this machine is a level file a command could rewrite with no seal to hold it.
fn startup_lines(resolved: &Resolved, exposed: bool, can_seal: bool) -> Vec<String> {
    if resolved.level != Level::On {
        return Vec::new();
    }
    let mut lines = vec![format!(
        "🔒 Airgapped: on ({}). Enforced: sandboxed commands run with no network.",
        resolved.source.label()
    )];
    lines.extend(guard_lines(Level::On, None, exposed, can_seal));
    lines.push(
        "NOT ENFORCED for: a command you approve to run outside the sandbox, MCP servers you configured.".to_string(),
    );
    lines.extend(resolved.invalid.iter().map(|note| format!("Note: {note}.")));
    lines
}

/// [`startup_lines`] for the configured level, read from the machine.
pub fn startup_lines_now(resolved: &Resolved) -> Vec<String> {
    startup_lines(resolved, ragon_airgapped::level_files_exposed(), ragon_airgapped::seal_dir().is_some())
}

/// Whether a session starting at this configured level is told about Gmail (§5.2): not at `on`,
/// where `ragon-admin gmail` cannot reach the service, so the prompt does not offer what fails. A
/// session switched to `on` later keeps the section, and the `on` fragment says Gmail is unavailable.
pub fn offers_gmail(level: Level) -> bool {
    level != Level::On
}

/// Why `on` and Full Access are never had together; every refusal of one for the other says it.
const INCOMPATIBLE: &str = "Full Access runs commands with no sandbox, and the sandbox is what takes their network away, so the two are incompatible";

/// What the permissions picker says beside a disabled Full Access row.
pub const FULL_ACCESS_DISABLED: &str = "/airgapped is on, and Full Access has no sandbox to keep commands off the network; run /airgapped off first";

/// The id Codex gives its Full Access preset, and the permission profile and sandbox mode it selects.
const FULL_ACCESS_PRESET: &str = "full-access";
const FULL_ACCESS_PROFILE: &str = ":danger-full-access";
const FULL_ACCESS_SANDBOX: &str = "danger-full-access";

/// The reason `ragon` must not start with these arguments at a configured `on`, if there is one.
/// Full Access is chosen by a flag, a `-c` override or a configuration file, so all three are read.
pub fn full_access_conflict(user_args: &[String], level: Level) -> Option<String> {
    if level != Level::On {
        return None;
    }
    let source = full_access_source(user_args, &config_layers())?;
    Some(format!(
        "airgapped is on, and {source} selects Full Access. {INCOMPATIBLE}. Choose one: another sandbox (-s workspace-write), or ragon airgapped default off ({ENV_VAR}=off for one run)."
    ))
}

/// Whether this launch runs in Full Access, by the flag, `-c` or the configuration files.
pub(crate) fn full_access_selected(user_args: &[String]) -> bool {
    full_access_source(user_args, &config_layers()).is_some()
}

/// What selects Full Access for this launch, if anything does, following Codex's precedence: a
/// sandbox flag, then `-c`, then the configuration files (the selected profile's keys before the
/// top level's, a later file before an earlier one). `layers` are (name, table), lowest first.
fn full_access_source(user_args: &[String], layers: &[(String, toml::Table)]) -> Option<String> {
    let mut profile: Option<String> = None;
    let mut cli_override: Option<(String, bool)> = None;
    let mut args = options(user_args).iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let sandbox = match arg {
            "--dangerously-bypass-approvals-and-sandbox" | "--yolo" => return Some(arg.to_string()),
            // A sandbox named on the command line overrides every configuration file.
            "--full-auto" => return None,
            "-s" | "--sandbox" => args.next(),
            "-p" | "--profile" => {
                profile = args.next().map(str::to_string);
                None
            }
            "-c" | "--config" => {
                if let Some(found) = args.next().and_then(config_override) {
                    cli_override = Some(found);
                }
                None
            }
            _ => arg.strip_prefix("--sandbox=").or_else(|| {
                arg.strip_prefix("-s")
                    .map(|mode| mode.strip_prefix('=').unwrap_or(mode))
                    .filter(|mode| matches!(*mode, "read-only" | "workspace-write" | FULL_ACCESS_SANDBOX))
            }),
        };
        if let Some(mode) = sandbox {
            return (mode == FULL_ACCESS_SANDBOX).then(|| format!("--sandbox {mode}"));
        }
        if let Some(name) = arg.strip_prefix("--profile=") {
            profile = Some(name.to_string());
        }
        if let Some(found) = attached_config(arg).and_then(config_override) {
            cli_override = Some(found);
        }
    }
    if let Some((text, full_access)) = cli_override {
        return full_access.then(|| format!("-c {text}"));
    }
    let profile = profile.or_else(|| {
        layers.iter().rev().find_map(|(_, table)| table.get("profile")?.as_str().map(str::to_string))
    });
    if let Some(name) = &profile {
        for (file, table) in layers.iter().rev() {
            let section = table.get("profiles").and_then(|profiles| profiles.get(name.as_str())).and_then(toml::Value::as_table);
            if let Some((key, full_access)) = section.and_then(table_mode) {
                return full_access.then(|| format!("{key} in profile \"{name}\" of {file}"));
            }
        }
    }
    for (file, table) in layers.iter().rev() {
        if let Some((key, full_access)) = table_mode(table) {
            return full_access.then(|| format!("{key} in {file}"));
        }
    }
    None
}

/// Whether a configuration table selects Full Access, and by which key, if it says either way.
fn table_mode(table: &toml::Table) -> Option<(&'static str, bool)> {
    if let Some(value) = table.get("default_permissions").and_then(toml::Value::as_str) {
        return Some(("default_permissions", value == FULL_ACCESS_PROFILE));
    }
    let value = table.get("sandbox_mode").and_then(toml::Value::as_str)?;
    Some(("sandbox_mode", value == FULL_ACCESS_SANDBOX))
}

/// A `-c key=value` that decides the sandbox: the text and whether it selects Full Access. The value
/// is read as TOML and, failing that, as a bare string, as Codex reads it.
fn config_override(text: &str) -> Option<(String, bool)> {
    let (key, value) = text.split_once('=')?;
    let key = key.trim();
    if key != "sandbox_mode" && key != "default_permissions" {
        return None;
    }
    let parsed = toml::from_str::<toml::Table>(&format!("v = {value}"))
        .ok()
        .and_then(|table| table.get("v")?.as_str().map(str::to_string))
        .unwrap_or_else(|| value.trim().to_string());
    let mut table = toml::Table::new();
    table.insert(key.to_string(), toml::Value::String(parsed));
    table_mode(&table).map(|(_, full_access)| (text.to_string(), full_access))
}

/// What the model is told about the read-only sandbox while it has the network: Codex's own sentence
/// (`prompts/templates/permissions/sandbox_mode/read_only.md`) with the network named as it is.
/// Without it the session would read "Network access is restricted." from the permission profile,
/// which patch 0031 widens only when a command starts.
pub const READ_ONLY_SANDBOX_TEXT: &str = "Filesystem sandboxing defines which files can be read or written. `sandbox_mode` is `read-only`: The sandbox only permits reading files. Network access is enabled: commands can reach the internet and the local network, unless a later message says this session is air-gapped.";

/// Turns the user's "no network" for the workspace-write sandbox into
/// [`ragon_airgapped::READ_ONLY_NETWORK_ENV_VAR`]` = off` for this process and what it starts, so the
/// read-only sandbox, which has no setting of its own, keeps no network either (patch 0031). A value
/// already in the environment is the user's and is left alone.
///
/// Called from `home::use_ragon_home`, first thing in Codex's `main()`, once `CODEX_HOME` is
/// settled and before any other thread exists: the only point at which setting a variable is sound.
pub fn export_read_only_network_choice() {
    if std::env::var_os(ragon_airgapped::READ_ONLY_NETWORK_ENV_VAR).is_some() {
        return;
    }
    let user_args: Vec<String> = std::env::args().skip(1).collect();
    if network_refused(&user_args, &config_layers(), crate::home::old_home_refuses_network()) {
        // SAFETY: see above; no other thread can be reading the environment yet.
        unsafe { std::env::set_var(ragon_airgapped::READ_ONLY_NETWORK_ENV_VAR, "off") };
    }
}

/// Whether the read-only sandbox has the network for a session starting now: the configured level
/// is `off` and the user has not said no network ([`export_read_only_network_choice`]).
pub fn read_only_network_now() -> bool {
    resolve(None).level == Level::Off
        && ragon_airgapped::read_only_network_allowed(std::env::var(ragon_airgapped::READ_ONLY_NETWORK_ENV_VAR).ok().as_deref())
}

/// Whether the user set `sandbox_workspace_write.network_access = false`: the last `-c` of the key
/// decides, then the configuration files (a later layer before an earlier one). `layers` are as
/// [`config_layers`] returns them. `old_home` is [`crate::home::old_home_refuses_network`]: it holds
/// whatever the files say, and only a `-c` goes before it.
fn network_refused(user_args: &[String], layers: &[(String, toml::Table)], old_home: bool) -> bool {
    let cli = network_after(config_settings(user_args)).and_then(|value| value.as_bool());
    let access = cli.or(old_home.then_some(false)).or_else(|| {
        layers.iter().rev().find_map(|(_, table)| table.get("sandbox_workspace_write")?.get("network_access")?.as_bool())
    });
    access == Some(false)
}

/// The configuration files Codex layers, lowest first: the system file, the user's, and the
/// project's `.codex/config.toml` from the repository root down to the working directory. A project
/// file counts even where Codex would not trust it: refusing is the safe side to be wrong on.
fn config_layers() -> Vec<(String, toml::Table)> {
    let mut files = vec![std::path::PathBuf::from("/etc/codex/config.toml")];
    files.extend(ragon_airgapped::codex_home().map(|home| home.join("config.toml")));
    if let Ok(cwd) = std::env::current_dir() {
        let mut project = Vec::new();
        for dir in cwd.ancestors() {
            project.push(dir.join(".codex").join("config.toml"));
            if dir.join(".git").exists() {
                break;
            }
        }
        files.extend(project.into_iter().rev());
    }
    files
        .into_iter()
        .filter_map(|path| {
            let table = std::fs::read_to_string(&path).ok()?.parse::<toml::Table>().ok()?;
            Some((path.display().to_string(), table))
        })
        .collect()
}

/// The sandbox Codex runs commands in on Windows, as it resolves it (`resolve_windows_sandbox_mode`
/// in core/src/windows_sandbox.rs). Only the elevated one can take a command's network away: it
/// runs the command as a separate offline account that the firewall blocks (patch 0024;
/// specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md §7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsSandbox {
    Elevated,
    Unelevated,
    Mxc,
    None,
}

/// The legacy features that chose the Windows sandbox before `[windows] sandbox`.
const ELEVATED_FEATURE: &str = "elevated_windows_sandbox";
const UNELEVATED_FEATURES: [&str; 2] = ["experimental_windows_sandbox", "enable_experimental_windows_sandbox"];

/// What to do about a Windows sandbox that cannot enforce `on`.
const WINDOWS_SETUP: &str = "Set the Windows sandbox up: run install.ps1 again and accept the Administrator prompt";
const WINDOWS_SELECT: &str = "Choose the elevated sandbox: [windows] sandbox = \"elevated\" in config.toml";

/// The Windows sandbox these arguments and configuration files select: `[windows] sandbox`, else
/// the legacy features, each from the last layer that sets it, with `-c` overrides last.
pub fn windows_sandbox_of(user_args: &[String], layers: &[(String, toml::Table)]) -> WindowsSandbox {
    let overrides = crate::option_values(options(user_args), &["-c", "--config"]).filter_map(override_table);
    let tables: Vec<toml::Table> = layers.iter().map(|(_, table)| table.clone()).chain(overrides).collect();
    let mut mode = None;
    let mut features = std::collections::BTreeMap::new();
    for table in &tables {
        if let Some(chosen) = table.get("windows").and_then(|windows| windows.get("sandbox")).and_then(toml::Value::as_str) {
            mode = Some(chosen.to_string());
        }
        for (key, value) in table.get("features").and_then(toml::Value::as_table).into_iter().flatten() {
            if let Some(on) = value.as_bool() {
                features.insert(key.clone(), on);
            }
        }
    }
    let enabled = |key: &str| features.get(key).copied().unwrap_or(false);
    match mode.as_deref() {
        Some("elevated") => WindowsSandbox::Elevated,
        Some("unelevated") => WindowsSandbox::Unelevated,
        Some("mxc") => WindowsSandbox::Mxc,
        _ if enabled(ELEVATED_FEATURE) => WindowsSandbox::Elevated,
        _ if UNELEVATED_FEATURES.iter().any(|key| enabled(key)) => WindowsSandbox::Unelevated,
        _ => WindowsSandbox::None,
    }
}

/// A `-c key.path=value` as the table it stands for. The value is read as TOML and, failing that,
/// as a bare string, as Codex reads it.
fn override_table(text: &str) -> Option<toml::Table> {
    let (key, value) = text.split_once('=')?;
    let mut node = toml::from_str::<toml::Table>(&format!("v = {value}"))
        .ok()
        .and_then(|table| table.get("v").cloned())
        .unwrap_or_else(|| toml::Value::String(value.trim().to_string()));
    for part in key.trim().split('.').rev() {
        let mut table = toml::Table::new();
        table.insert(part.trim().to_string(), node);
        node = toml::Value::Table(table);
    }
    match node {
        toml::Value::Table(table) => Some(table),
        _ => None,
    }
}

/// Why a command could keep the network at `on` with this Windows sandbox, and what to do, if it
/// could. `set_up` is whether the elevated sandbox's accounts and firewall rules exist.
fn windows_sandbox_gap(sandbox: WindowsSandbox, set_up: bool) -> Option<(&'static str, &'static str)> {
    match sandbox {
        WindowsSandbox::Elevated if set_up => None,
        WindowsSandbox::Elevated => Some(("the Windows sandbox is not set up on this machine", WINDOWS_SETUP)),
        WindowsSandbox::Unelevated => Some(("the non-admin sandbox cannot take a command's network away", WINDOWS_SELECT)),
        WindowsSandbox::Mxc => Some(("the MXC sandbox is not a security boundary yet", WINDOWS_SELECT)),
        WindowsSandbox::None if set_up => Some(("no Windows sandbox is selected, so commands run without one", WINDOWS_SELECT)),
        WindowsSandbox::None => Some(("no Windows sandbox is set up, so commands run without one", WINDOWS_SETUP)),
    }
}

/// Whether the elevated Windows sandbox is set up for this `CODEX_HOME`, as Codex itself checks.
#[cfg(windows)]
pub fn windows_sandbox_set_up(codex_home: &Path) -> bool {
    codex_windows_sandbox::sandbox_setup_is_complete(codex_home)
}

#[cfg(not(windows))]
pub fn windows_sandbox_set_up(_codex_home: &Path) -> bool {
    false
}

/// Whether a scheduled run may start with this home's settings: on Windows only where its commands run
/// in the elevated sandbox, since nobody is there to approve one; on every other system always.
pub fn windows_commands_are_held(codex_home: &Path) -> bool {
    !cfg!(windows) || elevated_sandbox_is_used(windows_sandbox_of(&[], &config_layers()), windows_sandbox_set_up(codex_home))
}

/// A home that chose no sandbox gets the elevated one at the app-server's start, once it is set up
/// ([`select_elevated_sandbox`]).
fn elevated_sandbox_is_used(sandbox: WindowsSandbox, set_up: bool) -> bool {
    set_up && matches!(sandbox, WindowsSandbox::Elevated | WindowsSandbox::None)
}

fn windows_sandbox_set_up_now() -> bool {
    ragon_airgapped::codex_home().is_some_and(|home| windows_sandbox_set_up(&home))
}

/// The reason `ragon` must not start with these arguments at a configured `on` on Windows, if
/// there is one: the sandbox they select would leave commands their network (§7.4).
pub fn windows_sandbox_conflict(user_args: &[String], level: Level) -> Option<String> {
    if !cfg!(windows) || level != Level::On {
        return None;
    }
    let sandbox = windows_sandbox_of(user_args, &config_layers());
    let (gap, remedy) = windows_sandbox_gap(sandbox, windows_sandbox_set_up_now())?;
    Some(format!(
        "airgapped is on, and {gap}, so commands would keep the network. {remedy}, or ragon airgapped default off ({ENV_VAR}=off for one run)."
    ))
}

/// What `ragon` says at every start on Windows when commands run without a sandbox (§7.1).
pub fn windows_sandbox_lines(user_args: &[String]) -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let sandbox = windows_sandbox_of(user_args, &config_layers());
    windows_sandbox_notice(sandbox, windows_sandbox_set_up_now())
}

fn windows_sandbox_notice(sandbox: WindowsSandbox, set_up: bool) -> Vec<String> {
    match (sandbox, windows_sandbox_gap(sandbox, set_up)) {
        (WindowsSandbox::Elevated | WindowsSandbox::None, Some((gap, remedy))) => {
            vec![format!("⚠️ {}{}; /airgapped on is refused until it is. {remedy}.", gap[..1].to_uppercase(), &gap[1..])]
        }
        // The non-admin and MXC sandboxes are the user's choice; only `on` is refused with them.
        _ => Vec::new(),
    }
}

/// `/airgapped on` refused on Windows when the configured sandbox cannot enforce it. Read from the
/// configuration files: a `-c` given when the session started is not visible here.
fn windows_on_refusal(sandbox: WindowsSandbox, set_up: bool) -> Option<Vec<String>> {
    let (gap, remedy) = windows_sandbox_gap(sandbox, set_up)?;
    Some(vec![
        format!("Airgapped not changed: {gap}, so commands would keep the network."),
        format!("{remedy}, then restart ragon."),
    ])
}

/// Selects the elevated Windows sandbox in a `config.toml` that chooses none (§7.1), once setup
/// has made it usable. A choice already in the file, new or legacy, is left alone.
pub fn select_elevated_sandbox(doc: &mut toml_edit::DocumentMut) {
    let chosen = doc.get("windows").and_then(|windows| windows.get("sandbox")).is_some()
        || doc.get("features").is_some_and(|features| {
            std::iter::once(ELEVATED_FEATURE).chain(UNELEVATED_FEATURES).any(|key| features.get(key).is_some())
        });
    if chosen {
        return;
    }
    if !doc.get("windows").is_some_and(toml_edit::Item::is_table) {
        doc.insert("windows", toml_edit::Item::Table(toml_edit::Table::new()));
    }
    doc["windows"]["sandbox"] = toml_edit::value("elevated");
}

/// Why the permissions picker offers Full Access disabled, if it does: this session is at `on`.
/// The TUI asks for each built-in preset, by its id (patch 0019).
pub fn full_access_refusal<T: std::fmt::Display>(thread_id: Option<T>, preset: &str) -> Option<String> {
    if preset != FULL_ACCESS_PRESET {
        return None;
    }
    let thread_id = thread_id.map(|id| id.to_string());
    (resolve(thread_id.as_deref()).level == Level::On).then(|| FULL_ACCESS_DISABLED.to_string())
}

/// [`command`] inside a TUI session, which knows whether it runs with no sandbox (`full_access`):
/// Full Access, or a profile of its own that has none.
/// There `/airgapped on` is refused, not claimed: the sandbox is what enforces it, and Full Access
/// has none.
pub fn session_command<T: std::fmt::Display>(thread_id: Option<T>, args: &str, full_access: bool) -> Vec<String> {
    let thread_id = thread_id.map(|id| id.to_string());
    if !full_access {
        return command(thread_id, args);
    }
    let words: Vec<&str> = args.split_whitespace().collect();
    let wanted = match words.as_slice() {
        [name] => Level::parse(name),
        [default, name] if default.eq_ignore_ascii_case("default") => Level::parse(name),
        _ => None,
    };
    if wanted == Some(Level::On) {
        return full_access_lines("Airgapped not changed: this session runs with no sandbox, like Full Access.");
    }
    let mut lines = command(thread_id.as_deref(), args);
    if words.is_empty() && resolve(thread_id.as_deref()).level == Level::On {
        lines.extend(full_access_lines("NOT ENFORCED in this session: it runs with no sandbox, like Full Access."));
    }
    lines
}

fn full_access_lines(first: &str) -> Vec<String> {
    vec![
        format!("{first} {INCOMPATIBLE}."),
        "To air-gap it, choose another mode with /permissions first, then /airgapped on.".to_string(),
    ]
}

/// What the section sends, given the level in force and what the model last saw.
fn render(level: Level, previous: PreviousWorldStateSection<'_>) -> Option<&'static str> {
    let before = match previous {
        PreviousWorldStateSection::Known(known) => known.get("level").and_then(Value::as_str),
        PreviousWorldStateSection::Absent | PreviousWorldStateSection::Unknown => None,
    };
    match (level, before) {
        // Never restricted, or still off: a session at `off` is exactly today's.
        (Level::Off, None | Some("off")) => None,
        (_, Some(name)) if name == level.name() => None,
        // A switch, the first request of a restricted session, or the text gone after a compaction.
        _ => Some(text(level)),
    }
}

fn section(level: Level) -> WorldStateSectionContribution {
    let contribution = WorldStateSectionContribution::new(SECTION_ID, json!({ "level": level.name() }), move |previous| {
        render(level, previous).map(|text| RenderedWorldStateFragment::new("developer", (START_MARKER, END_MARKER), text))
    });
    if level == Level::Off {
        // Nothing has to stay in history for `off`; a matcher would turn a switch to `off` into
        // "absent" on the history path and swallow the message that lifts the restriction.
        contribution
    } else {
        contribution.with_retained_fragment_matcher(move |role, fragment| role == "developer" && fragment.contains(text(level)))
    }
}

struct Airgapped;

impl ContextContributor for Airgapped {
    fn contribute_world_state<'a>(
        &'a self,
        input: WorldStateContributionInput<'a>,
    ) -> ExtensionFuture<'a, Vec<WorldStateSectionContribution>> {
        Box::pin(async move {
            let thread_id = input.thread_id.to_string();
            let level = resolve(Some(&thread_id)).level;
            // Before the turn's first command: from here on a command that rewrites the level's
            // files changes nothing.
            if level == Level::On {
                seal(&thread_id);
            }
            vec![section(level)]
        })
    }
}

/// Registers the section. Called in the app server's registry and in the one `ragon debug
/// prompt-input` builds. The loop guard rides on the same call (loop_guard.rs), which keeps it out of
/// the patches.
pub fn install(registry: &mut ExtensionRegistryBuilder<codex_core::config::Config>) {
    registry.prompt_contributor(Arc::new(Airgapped));
    crate::turn_trace_hooks::install(registry);
    crate::content_debug::install(registry);
    crate::loop_guard::install(registry);
    crate::node_silence::install(registry);
    crate::approval_review::install(registry);
    #[cfg(unix)]
    crate::browser_turns::install(registry);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(text: &str) -> Value {
        serde_json::from_str(text).unwrap_or_default()
    }

    #[test]
    fn default_and_session_writes_use_the_isolated_home() {
        let home = ragon_airgapped::home_dir().unwrap();
        for key in ["CODEX_THREAD_ID", "CODEX_SESSION_ID", "CODEX_SANDBOX", "DREAMFERENCE_CONFIG_PATH"] {
            assert!(std::env::var_os(key).is_none(), "{key}");
        }
        let reply = command(None::<String>, "default off");
        let text = std::fs::read_to_string(home.join(".config/dreamference/config.toml"))
            .unwrap_or_else(|err| panic!("{reply:?}: {err}"));
        assert_eq!(ragon_airgapped::config_value(&text), Some(Some("off".into())));
        if !LEVEL_FIXED_AT_LAUNCH {
            command(Some("test-session"), "off");
            assert_eq!(std::fs::read_to_string(home.join(".ragon/airgapped/test-session")).unwrap(), "off\n");
        }
    }

    /// #6315: a fleet import holds the settings file's lock until it is done or has put it back.
    #[test]
    fn a_saved_choice_waits_for_whoever_holds_the_users_settings() {
        let path = ragon_airgapped::user_config_file().unwrap();
        let writers: [(&str, fn()); 4] = [
            // "off": a machine without a working sandbox refuses "on" and writes nothing.
            (TOML_KEY, || drop(command(None::<String>, "default off"))),
            ("ragon_prompt", || assert_eq!(crate::prompt::use_prompt("terse").1, 0)),
            ("ragon_compat", || assert_eq!(crate::compat::use_mode("off").1, 0)),
            ("full_access", || {
                crate::chat::write_full_access(&ragon_airgapped::user_config_file().unwrap(), true).unwrap();
            }),
        ];
        for (key, write) in writers {
            let held = ragon_airgapped::hold_user_config(&path).unwrap();
            std::fs::write(&path, "from = \"the import\"\n").unwrap();
            let writer = std::thread::spawn(write);
            std::thread::sleep(Duration::from_millis(500));
            std::fs::write(&path, "from = \"before\"\n").unwrap();
            drop(held);
            writer.join().unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("from = \"before\"") && text.contains(key), "{key}: {text}");
        }
    }

    #[test]
    fn test_writes_require_an_explicit_temporary_config() {
        if std::env::var_os("RAGON_TEST_CONFIG_FILE").is_none() {
            for args in ["default off", "off"] {
                assert!(command(Some("test-session"), args)[0].contains("test requires explicit"));
            }
            assert!(!ragon_airgapped::user_config_file().unwrap().exists());
            assert!(!ragon_airgapped::session_file("test-session").unwrap().exists());
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "airgapped::tests::test_writes_require_an_explicit_temporary_config", "--nocapture"])
            .env_remove("RAGON_TEST_CONFIG_FILE").output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
    }

    #[test]
    fn a_launcher_test_leaves_the_callers_config_and_state_untouched() {
        let owner = tempfile::tempdir().unwrap();
        let config = owner.path().join(".config/dreamference");
        let state = owner.path().join(".ragon");
        for dir in [&config, &state] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("config.toml"), "# caller settings\n").unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "airgapped::tests::default_and_session_writes_use_the_isolated_home", "--nocapture"])
            .env("HOME", owner.path()).env("USERPROFILE", owner.path()).env("CODEX_HOME", &state)
            .env("XDG_CONFIG_HOME", config.parent().unwrap())
            .env("CODEX_THREAD_ID", "outer-thread").env("CODEX_SESSION_ID", "outer-session")
            .env("CODEX_SANDBOX", "outer-sandbox").env("DREAMFERENCE_CONFIG_PATH", config.join("config.toml"))
            .output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
        for dir in [&config, &state] {
            assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
            assert_eq!(std::fs::read_to_string(dir.join("config.toml")).unwrap(), "# caller settings\n");
        }
    }

    /// #1701: after a refused air gap the export stays held, and the terminal says who lifts that. The
    /// harness gives each test a home of its own.
    #[test]
    fn a_default_set_off_says_that_the_export_stays_held() {
        let quiet = command(None::<String>, "default off");
        assert!(quiet.iter().all(|line| line != EXPORT_HELD), "{quiet:?}");
        let dir = ragon_telemetry_export::settings::default_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        // Exercise the non-private test directory on Unix too. Windows test homes can inherit a
        // directory's access list instead of the private one used by the exporter in production.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // The same on Windows, where it is the fault of #4710: let the local Users group read the
        // folder, as an inherited workspace list does. The private writer refuses such a folder.
        #[cfg(windows)]
        {
            let granted = std::process::Command::new("icacls")
                .arg(&dir)
                .args(["/grant", "*S-1-5-32-545:(OI)(CI)R"])
                .status()
                .unwrap();
            assert!(granted.success(), "icacls: {granted}");
        }
        // This fixture contains only a hold marker. The private collector writer is not part
        // of the launcher command's read path.
        std::fs::write(dir.join(ragon_telemetry_export::settings::NOT_CONFIRMED_FILE), "why").unwrap();
        let held = command(None::<String>, "default off");
        assert_eq!(held.last().map(String::as_str), Some(EXPORT_HELD), "{held:?}");
    }

    #[test]
    fn a_session_at_off_is_told_nothing() {
        assert_eq!(render(Level::Off, PreviousWorldStateSection::Absent), None);
        assert_eq!(render(Level::Off, PreviousWorldStateSection::Unknown), None);
        assert_eq!(render(Level::Off, PreviousWorldStateSection::Known(&known(r#"{"level":"off"}"#))), None);
    }

    #[test]
    fn each_change_of_level_sends_its_fragment_once() {
        let off = known(r#"{"level":"off"}"#);
        let on = known(r#"{"level":"on"}"#);
        assert_eq!(render(Level::On, PreviousWorldStateSection::Known(&off)), Some(ON_TEXT));
        assert_eq!(render(Level::On, PreviousWorldStateSection::Absent), Some(ON_TEXT));
        assert_eq!(render(Level::On, PreviousWorldStateSection::Known(&on)), None);
        assert_eq!(render(Level::Off, PreviousWorldStateSection::Known(&on)), Some(OFF_TEXT));
        // A session resumed from before the `duckduckgo` level was removed is told search is back.
        let ddg = known(r#"{"level":"duckduckgo"}"#);
        assert_eq!(render(Level::Off, PreviousWorldStateSection::Known(&ddg)), Some(OFF_TEXT));
    }

    #[test]
    fn only_on_is_called_a_session_without_network() {
        // RAGON_EGRESS: no text may call `off` air-gapped.
        assert!(ON_TEXT.contains("no network"));
        assert!(!OFF_TEXT.contains("no network"));
    }

    #[test]
    fn the_json_answer_is_one_line_in_the_spec_s_order() {
        let resolved = Resolved {
            level: Level::On,
            source: ragon_airgapped::Source::ConfigFile("/repo/dreamference.toml".into()),
            invalid: vec!["\"nope\" from x is not a level: taken as on".to_string()],
        };
        assert_eq!(
            json_answer(&resolved),
            r#"{"level":"on","tier":"config","source":"ragon_airgapped in /repo/dreamference.toml","invalid":["\"nope\" from x is not a level: taken as on"]}"#
        );
        let off = Resolved { level: Level::Off, source: ragon_airgapped::Source::Default, invalid: vec![] };
        let answer: Value = serde_json::from_str(&json_answer(&off)).unwrap_or_default();
        assert_eq!(answer, json!({"level": "off", "tier": "default", "source": off.source.label(), "invalid": []}));
    }

    #[test]
    fn the_json_options_parse_and_anything_else_is_refused() {
        let args = |words: &str| words.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(json_options(&args("--json")), Some(JsonOptions::default()));
        assert_eq!(
            json_options(&args("--json --thread t1 --cwd /w --sealed-by 42")),
            Some(JsonOptions { thread: Some("t1".into()), cwd: Some("/w".into()), sealed_by: Some(42) })
        );
        assert_eq!(json_options(&args("--thread t1 --json")).map(|o| o.thread), Some(Some("t1".into())));
        for bad in ["--json --thread", "--json --sealed-by me", "--json --cwd /a --cwd /b", "--json default on", "--json -v"] {
            assert_eq!(json_options(&args(bad)), None, "{bad}");
        }
    }

    #[test]

    fn repeated_json_option_is_a_usage_error() {
        let args = ["--json".to_owned(), "--json".to_owned()];
        assert_eq!(run_cli(&args), 2);
    }

    #[test]
    fn a_seal_by_the_parent_holds_on() {
        let off = Resolved { level: Level::Off, source: ragon_airgapped::Source::Default, invalid: vec!["n".into()] };
        assert_eq!(held_by_seal(off.clone(), false), off);
        let held = held_by_seal(off, true);
        assert_eq!((held.level, held.source.tier(), held.invalid), (Level::On, "sealed", vec!["n".to_string()]));
        let env = Resolved { level: Level::On, source: ragon_airgapped::Source::Environment, invalid: vec![] };
        assert_eq!(held_by_seal(env.clone(), true), env);
    }

    #[test]
    fn every_form_of_the_command_parses() {
        assert_eq!(command(None::<String>, "loud"), vec![USAGE.to_string()]);
        assert_eq!(command(None::<String>, "default"), vec![USAGE.to_string()]);
        assert_eq!(command(None::<String>, "default loud"), vec![USAGE.to_string()]);
        assert_eq!(command(None::<String>, "on off"), vec![USAGE.to_string()]);
        assert!(command(None::<String>, "on")[0].starts_with(&first_line_of_on_without_a_session()));
        assert!(command(None::<String>, "OFF")[0].starts_with(no_session_first_line()));
        // The removed level is an unknown word.
        assert_eq!(command(None::<String>, "duckduckgo"), vec![USAGE.to_string()]);
    }

    #[test]
    fn the_status_names_the_level_its_source_and_what_is_not_enforced() {
        let resolved = Resolved { level: Level::On, source: ragon_airgapped::Source::Environment, invalid: vec![] };
        let lines = status_lines(&resolved, true, &[]);
        assert_eq!(lines[0], format!("Airgapped: on ({ENV_VAR})"));
        assert!(lines.iter().any(|line| line.starts_with("  on ") && line.ends_with("← in force")));
        assert!(lines.iter().any(|line| line.starts_with("NOT ENFORCED for: Full Access")));
        assert!(lines.iter().any(|line| line.starts_with("Plugins: off in a session started at on")));
        let resolved = Resolved { level: Level::Off, source: ragon_airgapped::Source::Default, invalid: vec!["ignored \"x\" from this session".into()] };
        let lines = status_lines(&resolved, false, &["Held: x".to_string()]);
        assert!(lines.iter().any(|line| line == "Held: x"));
        assert_eq!(lines[0], "Airgapped: off (default)");
        assert!(!lines.iter().any(|line| line.contains("ENFORCED")));
        assert!(lines.iter().any(|line| line == "Note: ignored \"x\" from this session."));
    }

    #[test]
    fn a_session_starting_at_on_is_told_what_holds_and_what_does_not() {
        let on = Resolved { level: Level::On, source: ragon_airgapped::Source::Environment, invalid: vec![] };
        let lines = startup_lines(&on, false, true);
        assert_eq!(lines[0], format!("🔒 Airgapped: on ({ENV_VAR}). Enforced: sandboxed commands run with no network."));
        assert!(lines[1].starts_with("NOT ENFORCED for: a command you approve to run outside the sandbox"));
        assert_eq!(lines.len(), 2);
        // The machine's own hole is named between the two when there is no place for a seal.
        let exposed = startup_lines(&on, true, false);
        assert!(exposed[1].starts_with("NOT ENFORCED against a command rewriting the level"));
        assert_eq!(exposed.len(), 3);
        // Nothing at `off`.
        let off = Resolved { level: Level::Off, source: ragon_airgapped::Source::Default, invalid: vec![] };
        assert!(startup_lines(&off, true, false).is_empty());
    }

    #[test]
    fn a_session_starting_at_on_is_not_offered_gmail() {
        assert!(!offers_gmail(Level::On));
        assert!(offers_gmail(Level::Off));
    }

    #[test]
    fn default_keeps_the_other_keys_and_stays_above_the_tables() {
        let updated = with_default("vllm_host = \"http://x\"\n\n[night]\nwindow = \"01:00-07:00\"\n", Level::On).unwrap_or_default();
        assert_eq!(ragon_airgapped::toml_value(&updated).as_deref(), Some("on"));
        assert!(updated.contains("vllm_host = \"http://x\"") && updated.contains("[night]\nwindow"));
        let again = with_default(&updated, Level::Off).unwrap_or_default();
        assert_eq!(ragon_airgapped::toml_value(&again).as_deref(), Some("off"));
        assert_eq!(again.matches(TOML_KEY).count(), 1);
    }

    #[test]
    fn default_keeps_the_inline_comment() {
        let config = "# Network policy for this machine\nragon_airgapped  =  \"off\" # reason\nother = 123\n";
        let updated = with_default(config, Level::On).unwrap();
        assert_eq!(updated, config.replace("\"off\"", "\"on\""));
    }

    #[test]
    fn full_access_is_refused_only_at_on() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert!(full_access_conflict(&args(&["-s", "danger-full-access"]), Level::On).is_some());
        assert!(full_access_conflict(&args(&["exec", "--dangerously-bypass-approvals-and-sandbox", "x"]), Level::On).is_some());
        assert!(full_access_conflict(&args(&["--sandbox=danger-full-access"]), Level::On).is_some());
        assert_eq!(full_access_conflict(&args(&["-s", "workspace-write"]), Level::On), None);
        assert_eq!(full_access_conflict(&args(&["-s", "danger-full-access"]), Level::Off), None);
        let refusal = full_access_conflict(&args(&["--yolo"]), Level::On).unwrap_or_default();
        assert!(refusal.contains("--yolo selects Full Access") && refusal.contains("incompatible"));
    }

    #[test]
    fn on_macos_a_configured_on_takes_the_sandbox_network_away_at_launch() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        // Where the level is fixed at launch (macOS), `on` becomes Seatbelt's network denial.
        assert_eq!(
            launch_overrides_for(&args(&["exec", "hi"]), Level::On, true),
            Ok(vec![NO_NETWORK_SETTING.to_string()])
        );
        assert_eq!(launch_overrides_for(&args(&["exec", "hi"]), Level::Off, true), Ok(Vec::new()));
        // Linux enforces through the sandbox helper instead, so nothing is added there.
        assert_eq!(launch_overrides_for(&args(&["exec", "hi"]), Level::On, false), Ok(Vec::new()));
        // The user's own setting of the same key would decide instead: refused, not overridden.
        for user in [
            args(&["-c", "sandbox_workspace_write.network_access=true"]),
            args(&["--config", "sandbox_workspace_write.network_access = true"]),
            args(&["--config=sandbox_workspace_write.network_access=false"]),
            args(&["-csandbox_workspace_write.network_access=true"]),
            args(&["exec", "-c=sandbox_workspace_write.network_access=true"]),
            args(&["-c", "sandbox_workspace_write={network_access=true}"]),
            // Without the key, the `true` Ragon writes to config.toml would show through.
            args(&["-csandbox_workspace_write={writable_roots=[]}"]),
            args(&["-c", "sandbox_workspace_write={network_access=\"false\"}"]),
            args(&["-c", "sandbox_workspace_write={network_access=false"]),
            args(&["-c", "sandbox_workspace_write={network_access=false}", "exec", "-c", "sandbox_workspace_write={}"]),
            args(&["-c", "sandbox_workspace_write.network_access.x=1"]),
            args(&["exec", "-csandbox_workspace_write.network_access=true", "--", "hi"]),
        ] {
            let refusal = launch_overrides_for(&user, Level::On, true).unwrap_err();
            assert!(refusal.contains("airgapped is on") && refusal.contains(NETWORK_KEY));
        }
        // Another `-c` is no conflict.
        for user in [
            args(&["-c", "model=x"]),
            args(&["-c", "sandbox_workspace_write.writable_roots=[]"]),
            // A table that leaves the network off itself.
            args(&["-c", "sandbox_workspace_write={network_access=false,writable_roots=[]}", "exec", "-s", "workspace-write", "hi"]),
            // A prompt after `--` is no option, whatever it looks like.
            args(&["exec", "--", "-csandbox_workspace_write.network_access=false"]),
            args(&["exec", "--", "-c", "sandbox_workspace_write.network_access=true"]),
        ] {
            assert!(launch_overrides_for(&user, Level::On, true).is_ok(), "{user:?}");
        }
    }

    #[test]
    fn the_list_codex_gets_ends_with_the_network_off() {
        let line: Vec<std::ffi::OsString> = ["ragon", "-c", NO_NETWORK_SETTING, "exec", "hi"].iter().map(Into::into).collect();
        let check = |settings: &[&str]| final_settings(&line, &settings.iter().map(|text| text.to_string()).collect::<Vec<_>>());
        for settings in [
            &[NO_NETWORK_SETTING][..],
            &[NO_NETWORK_SETTING, "model=x"],
            &[NO_NETWORK_SETTING, "sandbox_workspace_write={network_access=false}"],
        ] {
            assert_eq!(check(settings), Ok(()), "{settings:?}");
        }
        for settings in [
            // Any list that does not end with the key at `false`.
            &[][..],
            &["model=x"],
            &[NO_NETWORK_SETTING, "sandbox_workspace_write.network_access=true"],
            &[NO_NETWORK_SETTING, "sandbox_workspace_write={writable_roots=[]}"],
            &[NO_NETWORK_SETTING, "sandbox_workspace_write=1"],
        ] {
            assert_eq!(check(settings), Err(network_refusal()), "{settings:?}");
        }
        // A command the launcher gave no setting to is not its business.
        assert_eq!(final_settings(&["ragon".into(), "mcp".into()], &[]), Ok(()));
    }

    #[test]
    fn the_setting_goes_after_the_program_name_where_codex_reads_global_flags() {
        let args: Vec<std::ffi::OsString> = ["ragon", "exec", "hi"].iter().map(Into::into).collect();
        let settings = launch_overrides_for(&[], Level::On, true).unwrap();
        let mut expected: Vec<std::ffi::OsString> = vec!["ragon".into()];
        for setting in &settings {
            expected.extend(["-c".into(), setting.into()]);
        }
        expected.extend(["exec".into(), "hi".into()]);
        // with_launch_policy uses this platform's rule; check the shape it produces where it applies.
        if LEVEL_FIXED_AT_LAUNCH {
            assert_eq!(with_launch_policy(args.clone(), &[], Level::On).unwrap(), expected);
        } else {
            assert_eq!(with_launch_policy(args.clone(), &[], Level::On).unwrap(), args);
        }
    }

    #[test]
    fn where_the_level_is_fixed_at_launch_a_switch_is_refused_and_says_how() {
        let lines = fixed_at_launch_lines(Level::On, Level::Off).join("\n");
        assert!(lines.contains("Airgapped not changed: this session stays off"));
        assert!(lines.contains("ragon airgapped default on"));
        assert!(lines.contains(&format!("{ENV_VAR}=on")));
        assert!(enforced_line(true).contains("Seatbelt") && enforced_line(false).contains(ENFORCED_BY));
    }

    fn layers(files: &[(&str, &str)]) -> Vec<(String, toml::Table)> {
        files.iter().map(|(name, text)| (name.to_string(), text.parse().unwrap_or_default())).collect()
    }

    #[test]
    fn the_users_no_network_is_read_from_the_command_line_then_the_files() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        let refused = layers(&[("user.toml", "[sandbox_workspace_write]\nnetwork_access = false\n")]);
        let allowed = layers(&[("user.toml", "[sandbox_workspace_write]\nnetwork_access = true\n")]);
        // Nothing said, or the launcher's own `true`: the read-only sandbox gets the network.
        assert!(!network_refused(&[], &layers(&[]), false));
        assert!(!network_refused(&[], &allowed, false));
        assert!(network_refused(&[], &refused, false));
        assert!(network_refused(&[], &allowed, true), "the old home folder's refusal holds");
        assert!(!network_refused(&args(&["-c", "sandbox_workspace_write.network_access=true"]), &allowed, true));
        // A project's file is a later layer than the user's.
        let project = layers(&[("user.toml", "[sandbox_workspace_write]\nnetwork_access = true\n"), ("project.toml", "sandbox_workspace_write.network_access = false\n")]);
        assert!(network_refused(&[], &project, false));
        // The command line beats the files, and its last word counts.
        assert!(network_refused(&args(&["-c", "sandbox_workspace_write.network_access=false"]), &allowed, false));
        assert!(network_refused(&args(&["--config=sandbox_workspace_write.network_access = false"]), &layers(&[]), false));
        assert!(network_refused(&args(&["-csandbox_workspace_write.network_access=false"]), &layers(&[]), false));
        assert!(network_refused(&args(&["-c", "sandbox_workspace_write={network_access=false}"]), &allowed, false));
        assert!(network_refused(&args(&["exec", "--", "-csandbox_workspace_write.network_access=true"]), &refused, false));
        assert!(!network_refused(&args(&["-c", "sandbox_workspace_write.network_access=true"]), &refused, false));
        assert!(!network_refused(
            &args(&["-c", "sandbox_workspace_write.network_access=false", "-c", "sandbox_workspace_write.network_access=true"]),
            &layers(&[]),
            false
        ));
        // Another key, or a value that is not a boolean, says nothing.
        assert!(!network_refused(&args(&["-c", "sandbox_mode=read-only", "-c", "sandbox_workspace_write.network_access=nope"]), &layers(&[]), false));
    }

    #[test]
    fn the_read_only_text_keeps_codex_s_sentence_and_names_the_network() {
        assert!(READ_ONLY_SANDBOX_TEXT.starts_with("Filesystem sandboxing defines which files can be read or written. `sandbox_mode` is `read-only`"));
        assert!(READ_ONLY_SANDBOX_TEXT.contains("Network access is enabled"));
        assert!(!READ_ONLY_SANDBOX_TEXT.contains("{{"));
    }

    #[test]
    fn the_windows_sandbox_is_read_as_codex_reads_it() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert_eq!(windows_sandbox_of(&[], &layers(&[])), WindowsSandbox::None);
        let elevated = layers(&[("config.toml", "[windows]\nsandbox = \"elevated\"\n")]);
        assert_eq!(windows_sandbox_of(&[], &elevated), WindowsSandbox::Elevated);
        // `-c` comes last, as a key path or an inline table.
        assert_eq!(windows_sandbox_of(&args(&["-c", "windows.sandbox=unelevated"]), &elevated), WindowsSandbox::Unelevated);
        assert_eq!(windows_sandbox_of(&args(&["--config=windows={sandbox=\"mxc\"}"]), &elevated), WindowsSandbox::Mxc);
        // The legacy features, when `[windows] sandbox` says nothing; it wins when it does.
        let legacy = layers(&[("config.toml", "[features]\nexperimental_windows_sandbox = true\n")]);
        assert_eq!(windows_sandbox_of(&[], &legacy), WindowsSandbox::Unelevated);
        assert_eq!(windows_sandbox_of(&args(&["-c", "features.elevated_windows_sandbox=true"]), &legacy), WindowsSandbox::Elevated);
        let both = layers(&[("a.toml", "[features]\nelevated_windows_sandbox = true\n"), ("b.toml", "[windows]\nsandbox = \"unelevated\"\n")]);
        assert_eq!(windows_sandbox_of(&[], &both), WindowsSandbox::Unelevated);
        // A later file overrides an earlier one.
        let later = layers(&[("a.toml", "[windows]\nsandbox = \"unelevated\"\n"), ("b.toml", "[windows]\nsandbox = \"elevated\"\n")]);
        assert_eq!(windows_sandbox_of(&[], &later), WindowsSandbox::Elevated);
    }

    #[test]
    fn at_on_only_the_elevated_sandbox_set_up_is_accepted() {
        assert_eq!(windows_sandbox_gap(WindowsSandbox::Elevated, true), None);
        let refused = [
            (WindowsSandbox::Elevated, false, "not set up", WINDOWS_SETUP),
            (WindowsSandbox::Unelevated, true, "the non-admin sandbox cannot take a command's network away", WINDOWS_SELECT),
            (WindowsSandbox::Mxc, true, "MXC", WINDOWS_SELECT),
            (WindowsSandbox::None, false, "no Windows sandbox is set up", WINDOWS_SETUP),
            (WindowsSandbox::None, true, "no Windows sandbox is selected", WINDOWS_SELECT),
        ];
        for (sandbox, set_up, reason, remedy) in refused {
            let (gap, said) = windows_sandbox_gap(sandbox, set_up).unwrap_or_default();
            assert!(gap.contains(reason) && said == remedy, "{sandbox:?} {set_up}: {gap}");
            let lines = windows_on_refusal(sandbox, set_up).unwrap_or_default();
            assert!(lines[0].starts_with("Airgapped not changed: ") && lines[1].starts_with(remedy));
        }
        assert_eq!(windows_on_refusal(WindowsSandbox::Elevated, true), None);
    }

    #[test]
    fn a_scheduled_run_needs_the_elevated_sandbox_set_up() {
        // Nothing chosen counts: the app-server's start selects the elevated one.
        assert!(elevated_sandbox_is_used(WindowsSandbox::Elevated, true));
        assert!(elevated_sandbox_is_used(WindowsSandbox::None, true));
        for (sandbox, set_up) in [
            (WindowsSandbox::Elevated, false),
            (WindowsSandbox::None, false),
            (WindowsSandbox::Unelevated, true),
        ] {
            assert!(!elevated_sandbox_is_used(sandbox, set_up), "{sandbox:?} {set_up}");
        }
        if !cfg!(windows) {
            assert!(windows_commands_are_held(Path::new("/nonexistent")));
        }
    }

    #[test]
    fn every_start_says_when_commands_run_without_a_sandbox() {
        assert_eq!(
            windows_sandbox_notice(WindowsSandbox::None, false),
            vec![format!("⚠️ No Windows sandbox is set up, so commands run without one; /airgapped on is refused until it is. {WINDOWS_SETUP}.")]
        );
        assert_eq!(windows_sandbox_notice(WindowsSandbox::Elevated, false).len(), 1);
        // A sandbox the user chose, or the elevated one set up, says nothing at start.
        assert!(windows_sandbox_notice(WindowsSandbox::Unelevated, true).is_empty());
        assert!(windows_sandbox_notice(WindowsSandbox::Elevated, true).is_empty());
        // Off Windows there is nothing to say and nothing to refuse.
        if !cfg!(windows) {
            assert!(windows_sandbox_lines(&[]).is_empty());
            assert_eq!(windows_sandbox_conflict(&[], Level::On), None);
        }
    }

    #[test]
    fn the_elevated_sandbox_is_selected_only_where_nothing_is_chosen() {
        let select = |text: &str| {
            let mut doc: toml_edit::DocumentMut = text.parse().unwrap_or_default();
            select_elevated_sandbox(&mut doc);
            doc.to_string()
        };
        let written = select("model = \"x\"\n");
        assert_eq!(written.parse::<toml::Table>().ok().and_then(|t| t["windows"]["sandbox"].as_str().map(str::to_string)).as_deref(), Some("elevated"));
        assert!(written.starts_with("model = \"x\"\n"));
        for chosen in ["[windows]\nsandbox = \"unelevated\"\n", "[features]\nexperimental_windows_sandbox = true\n", "[features]\nelevated_windows_sandbox = false\n"] {
            assert_eq!(select(chosen), chosen);
        }
    }

    #[test]
    fn full_access_is_found_in_flags_overrides_and_configuration_files() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        let none = layers(&[]);
        assert_eq!(full_access_source(&args(&["exec", "explain danger-full-access"]), &none), None);
        assert_eq!(full_access_source(&args(&["-sdanger-full-access"]), &none).as_deref(), Some("--sandbox danger-full-access"));
        assert_eq!(full_access_source(&args(&["-c", "sandbox_mode=danger-full-access"]), &none).as_deref(), Some("-c sandbox_mode=danger-full-access"));
        assert_eq!(full_access_source(&args(&["--config=default_permissions=\":danger-full-access\""]), &none).as_deref(), Some("-c default_permissions=\":danger-full-access\""));
        assert!(full_access_source(&args(&["-csandbox_mode=danger-full-access"]), &none).is_some());
        assert!(full_access_source(&args(&["exec", "-c=sandbox_mode=danger-full-access"]), &none).is_some());
        assert!(full_access_source(&args(&["-s=danger-full-access"]), &none).is_some());
        assert_eq!(full_access_source(&args(&["-c", "model=x"]), &none), None);
        assert_eq!(full_access_source(&args(&["exec", "--", "-sdanger-full-access"]), &none), None);
        assert_eq!(full_access_source(&args(&["exec", "--", "--yolo"]), &none), None);

        let user = layers(&[("user.toml", "sandbox_mode = \"danger-full-access\"\n")]);
        assert_eq!(full_access_source(&args(&[]), &user).as_deref(), Some("sandbox_mode in user.toml"));
        // A sandbox named on the command line, or by -c, overrides the file.
        assert_eq!(full_access_source(&args(&["-s", "workspace-write"]), &user), None);
        assert_eq!(full_access_source(&args(&["--full-auto"]), &user), None);
        assert_eq!(full_access_source(&args(&["-c", "sandbox_mode=\"workspace-write\""]), &user), None);
        // A later file overrides an earlier one.
        let project = layers(&[
            ("user.toml", "sandbox_mode = \"danger-full-access\"\n"),
            ("project.toml", "default_permissions = \":workspace\"\n"),
        ]);
        assert_eq!(full_access_source(&args(&[]), &project), None);

        // The selected profile's keys come before the top level's, whichever file selects it.
        let profiled = layers(&[
            ("user.toml", "sandbox_mode = \"workspace-write\"\n[profiles.wild]\nsandbox_mode = \"danger-full-access\"\n"),
            ("project.toml", "profile = \"wild\"\n"),
        ]);
        assert_eq!(full_access_source(&args(&[]), &profiled).as_deref(), Some("sandbox_mode in profile \"wild\" of user.toml"));
        assert_eq!(full_access_source(&args(&["-p", "tame"]), &profiled), None);
        assert!(full_access_source(&args(&["--profile=wild"]), &profiled).is_some());
    }

    #[test]
    fn full_access_and_on_are_refused_inside_a_session() {
        assert_eq!(full_access_refusal(None::<String>, "auto"), None);
        assert_eq!(full_access_refusal(None::<String>, "read-only"), None);
        // In Full Access, `on` is refused for the session and as the default, with the reason.
        for args in ["on", "ON", "default on"] {
            let lines = session_command(None::<String>, args, true);
            assert!(lines[0].starts_with("Airgapped not changed: this session runs with no sandbox, like Full Access."), "{args}");
            assert!(lines[0].contains("incompatible") && lines[1].contains("/permissions"), "{args}");
        }
        // Everything else is the ordinary command.
        assert_eq!(session_command(None::<String>, "loud", true), vec![USAGE.to_string()]);
        assert!(session_command(None::<String>, "off", true)[0].starts_with(no_session_first_line()));
        assert!(session_command(None::<String>, "on", false)[0].starts_with(&first_line_of_on_without_a_session()));
    }

    #[test]
    fn a_custom_profile_writing_the_whole_disk_with_the_network_on_is_refused_at_on() {
        use codex_protocol::permissions::{FileSystemAccessMode, FileSystemPath, FileSystemSandboxEntry, FileSystemSandboxPolicy, FileSystemSpecialPath, NetworkSandboxPolicy};
        // `[permissions]` with `":root" = "write"` and the network on: Codex runs its commands with no
        // sandbox, so no seal could cut their network, and `/airgapped on` must refuse it as it does Full Access.
        let root_write = FileSystemSandboxPolicy::restricted(vec![FileSystemSandboxEntry { path: FileSystemPath::Special { value: FileSystemSpecialPath::Root }, access: FileSystemAccessMode::Write, missing_path_behavior: None }]);
        let profile = codex_protocol::models::PermissionProfile::from_runtime_permissions(&root_write, NetworkSandboxPolicy::Enabled);
        let unsandboxed = codex_sandboxing::policy_transforms::runs_without_platform_sandbox(&profile);
        assert!(unsandboxed);
        assert!(session_command(None::<String>, "on", unsandboxed)[0].starts_with("Airgapped not changed"));
    }

    /// What `/airgapped on` says first with no session yet. On Windows, without the elevated
    /// sandbox selected and set up on the machine running the tests, the refusal comes first
    /// (§7.4); `at_on_only_the_elevated_sandbox_set_up_is_accepted` covers its wording.
    fn first_line_of_on_without_a_session() -> String {
        let refusal = if cfg!(windows) { windows_on_refusal(windows_sandbox_of(&[], &config_layers()), windows_sandbox_set_up_now()) } else { None };
        refusal.map_or_else(|| no_session_first_line().to_string(), |lines| lines[0].clone())
    }

    /// What a level change says first with no session. On macOS a level cannot change inside a
    /// running session at all, so the answer is the fixed-at-launch notice, not "No session yet".
    fn no_session_first_line() -> &'static str {
        if LEVEL_FIXED_AT_LAUNCH { "Airgapped not changed: this session stays" } else { "No session yet" }
    }

    #[test]
    fn the_status_says_whether_a_command_could_change_the_level() {
        let seal = Path::new("/run/user/1000/ragon-airgapped/abc");
        // Held: said at any exposure, and it names where.
        let held = guard_lines(Level::On, Some(seal), true, true);
        assert!(held[0].starts_with("Held: commands cannot change this level") && held[0].contains("/run/user/1000/ragon-airgapped/abc"));
        // The hole, when nothing can close it: `on`, exposed, and no place for a seal.
        let open = guard_lines(Level::On, None, true, false);
        assert!(open[0].starts_with("NOT ENFORCED against a command rewriting the level"));
        // Nothing to say otherwise: not exposed, or not at `on`, or a seal will be written.
        assert!(guard_lines(Level::On, None, false, false).is_empty());
        assert!(guard_lines(Level::On, None, true, true).is_empty());
        assert!(guard_lines(Level::Off, None, true, false).is_empty());
    }

    #[test]
    fn seals_of_processes_that_exited_are_pruned() {
        let dir = std::env::temp_dir().join(format!("ragon-airgapped-seals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        std::fs::write(dir.join("running"), "100\n").unwrap_or_default();
        std::fs::write(dir.join("exited"), "200\n").unwrap_or_default();
        std::fs::write(dir.join("garbage"), "not a pid").unwrap_or_default();
        prune_seals(&dir, |pid| pid == 100);
        assert!(dir.join("running").exists());
        assert!(!dir.join("exited").exists() && !dir.join("garbage").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_session_files_are_pruned() {
        let dir = std::env::temp_dir().join(format!("ragon-airgapped-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_default();
        std::fs::write(dir.join("a"), "on\n").unwrap_or_default();
        prune_older_than(&dir, Duration::from_secs(3600), SystemTime::now());
        assert!(dir.join("a").exists());
        prune_older_than(&dir, Duration::ZERO, SystemTime::now() + Duration::from_secs(5));
        assert!(!dir.join("a").exists());
    }
}
