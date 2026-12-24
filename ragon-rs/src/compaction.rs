//! When a session compacts, and what it is handed afterwards
//! (specs/DREAMFERENCE_RAGON_COMPACTION.md §4.2 and §10.1).
//!
//! Two things, both done at every launch and neither with a Codex patch:
//!
//! 1. **The limit follows the KV pool.** The catalog tells Codex to compact at the model's context
//!    window, which on the default model (262,144 tokens) is larger than everything the server
//!    can hold for all its streams together (about 157,000). A session that grew would exhaust
//!    the pool long before it compacted. The launcher reads the pool from the server's
//!    `/metrics` and passes `-c model_auto_compact_token_limit=<60% of it>`, unless the user set
//!    that key themselves.
//! 2. **The ledger hook.** `ragon ledger` (ledger.rs) is registered in `config.toml` as a
//!    `SessionStart` hook with matcher `compact`, together with the hash that marks it trusted:
//!    Codex skips a hook nobody trusted, silently. The hook is this binary and nothing else.
//! 3. **Compaction at the end of a turn** (§4.3), on by default at 20% of the
//!    usable window (see [`TURN_END_DEFAULT`] and [`TURN_END_SHARE_PERCENT`]): Codex's
//!    `model_post_turn_compact_threshold_percent` compacts after a final answer, while the user
//!    reads it, instead of in the middle of the next turn. [`with_turn_end`] sets it so that it
//!    fires below the limit of point 1, for sessions someone reads (not `exec`).
//! 4. **Drop-first compaction** (§13), off until a night measures it: when Codex is about to
//!    compact, old tool outputs are dropped from the history first and the summary runs only if
//!    that is not enough. The rule is `ragon_masking::dropping`, which Codex's core calls through
//!    patch `0026`; [`prepare_drop`] hands it the limit the session uses.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use anyhow::Context;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use toml_edit::ArrayOfTables;
use toml_edit::DocumentMut;
use toml_edit::Item;
use toml_edit::Table;
use toml_edit::value;

use crate::ServedModel;

/// The share of the KV pool one session may fill before it compacts. The rest is room for a
/// second stream (a subagent, another terminal) and for the compaction request itself, which
/// sends the whole history once more.
pub const POOL_SHARE_PERCENT: u64 = 60;

/// Codex's config key for the compaction limit; a `-c` of it overrides the model catalog.
pub const LIMIT_KEY: &str = "model_auto_compact_token_limit";

/// Whether the ledger hook is registered when nothing says otherwise. On: Phase 0
/// (specs/DREAMFERENCE_RAGON_COMPACTION.md §11.2) found it halved compactions and commands.
pub const LEDGER_DEFAULT: bool = true;

/// Codex's key for turn-end compaction (`codex-rs/config/src/config_toml.rs`, rust-v0.158.0): the
/// percentage of the *usable* context window at which a turn that has just given its final answer
/// compacts, when no input is queued (`core/src/session/turn.rs`). 0 or absent switches it off.
/// It fires as well whenever the ordinary limit has been reached (`context_window.rs`).
pub const TURN_END_KEY: &str = "model_post_turn_compact_threshold_percent";

/// The environment variable that switches turn-end compaction on or off for one process.
pub const TURN_END_ENV: &str = "DREAMFERENCE_RAGON_TURN_END_COMPACTION";

/// The key in the Dreamference config file.
pub const TURN_END_SETTING: &str = "ragon_turn_end_compaction";

/// On (spec §14.3): the compaction request is cache-hot (patch 0027) and the summary capped, so a
/// turn-end compaction loses no typed message and saves the mid-turn ones. Off with `DREAMFERENCE_RAGON_TURN_END_COMPACTION=0` or `ragon_turn_end_compaction = false`.
pub const TURN_END_DEFAULT: bool = true;

/// Where the turn-end threshold sits, as a share of the session's compaction limit: 53% of the
/// 94,144 limit on this machine's server is 49,896, which Codex reads as 20% of its usable window
/// (the owner's threshold for the earlier bench, which passed; 70%, i.e. 26, left turns that
/// ended at 60–61K uncompacted and the next turn hit the limit mid-way).
pub const TURN_END_SHARE_PERCENT: u64 = 53;

/// The headroom Codex keeps off a model's window when it has no `effective_context_window_percent`
/// (the catalog sets none): `default_effective_context_window_percent` in
/// `protocol/src/openai_models.rs`. The turn-end percentage is of the window *after* it.
const EFFECTIVE_WINDOW_PERCENT: u64 = 95;

/// Codex compacts at 90% of the window at most, whatever the limit says
/// (`ModelInfo::auto_compact_token_limit`).
const MAX_LIMIT_PERCENT_OF_WINDOW: u64 = 90;

/// Codex's key for the model's window; a `-c` of it narrows the catalog's (`with_config_overrides`).
const WINDOW_KEY: &str = "model_context_window";

/// The environment variable that switches drop-first compaction on or off for one process
/// (SWE-bench's `--drop-old-outputs` arm sets it inside the instance's container).
pub const DROP_ENV: &str = "DREAMFERENCE_RAGON_DROP_OLD_OUTPUTS";

/// The key in the Dreamference config file.
pub const DROP_SETTING: &str = "ragon_drop_old_outputs";

/// Off until a SWE-bench night against the default arm shows resolved not lower and compaction
/// time down (compaction survey §3.1).
pub const DROP_DEFAULT: bool = false;

/// A hook the launcher registers in `config.toml`: `<this binary> <subcommand>` for `event`,
/// under `matcher`, waited for `timeout` seconds. The trust hash covers every field. The ledger
/// and the notice are `SessionStart` hooks; refine mode's is a `UserPromptSubmit` one (refine.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionHook {
    /// The subcommand's word or words, which the launcher uses to recognise its own group.
    pub subcommand: &'static str,
    /// Empty for an event Codex matches nothing against (`UserPromptSubmit`): no `matcher` key.
    pub matcher: &'static str,
    pub timeout: i64,
    /// The event's table under `[hooks]`: `SessionStart`, `UserPromptSubmit`.
    pub event: &'static str,
    /// `statusMessage`, shown while the hook runs; empty for none.
    pub status_message: &'static str,
    /// `additionalContextLimit`, the tokens of context above which Codex moves it to a file; `0`
    /// never does. `None` leaves Codex's default (2,500).
    pub context_limit: Option<i64>,
}

impl SessionHook {
    /// A `SessionStart` hook with no status message and Codex's context limit.
    pub const fn session_start(subcommand: &'static str, matcher: &'static str, timeout: i64) -> SessionHook {
        SessionHook { subcommand, matcher, timeout, event: "SessionStart", status_message: "", context_limit: None }
    }

    /// The event's name in Codex's trust keys and hashes: `session_start`, `user_prompt_submit`.
    pub fn event_label(&self) -> String {
        let mut label = String::new();
        for (index, c) in self.event.chars().enumerate() {
            if c.is_ascii_uppercase() && index > 0 {
                label.push('_');
            }
            label.push(c.to_ascii_lowercase());
        }
        label
    }
}

/// Codex's own `additionalContextLimit` when none is given; a limit equal to it is left out of
/// the trust hash, as Codex leaves it out.
const DEFAULT_CONTEXT_LIMIT: i64 = 2_500;

/// The ledger (ledger.rs), after each compaction. It reads one file and runs `git status`.
pub const LEDGER_HOOK: SessionHook = SessionHook::session_start("ledger", "compact", 10);

/// Registers the ledger hook and puts the pool-derived limit on the command line. Nothing here
/// may stop a session from starting, so every failure leaves things as they were.
pub async fn prepare(args: Vec<OsString>, codex_home: &Path, host: &str, model: &ServedModel) -> Vec<OsString> {
    let config_path = codex_home.join("config.toml");
    let _ = register_ledger_hook(&config_path, ledger_enabled());
    let config = std::fs::read_to_string(&config_path).unwrap_or_default();
    with_limit(args, limit_for(model.max_model_len, kv_pool(host).await), &config)
}

/// The tokens of KV cache the server has for all its streams, from its `/metrics`: SGLang's
/// `sglang:max_total_num_tokens`, or vLLM's `num_gpu_blocks` times `block_size`. `None` when the
/// endpoint does not answer or names neither.
pub async fn kv_pool(host: &str) -> Option<u64> {
    let client = crate::proxy::direct_client(Duration::from_secs(1)).ok()?;
    let response = client
        .get(format!("{}/metrics", host.trim_end_matches('/')))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    parse_kv_pool(&response.text().await.ok()?)
}

/// Finds the pool in Prometheus text (see [`kv_pool`]).
pub fn parse_kv_pool(metrics: &str) -> Option<u64> {
    for line in metrics.lines() {
        if let Some(rest) = line.strip_prefix("sglang:max_total_num_tokens") {
            let tokens: f64 = rest.rsplit(' ').next()?.trim().parse().ok()?;
            return (tokens >= 1.0).then_some(tokens as u64);
        }
        if line.starts_with("vllm:cache_config_info") {
            let label = |name: &str| -> Option<u64> {
                let start = line.find(&format!("{name}=\""))? + name.len() + 2;
                line[start..].split('"').next()?.parse().ok()
            };
            if let (Some(blocks), Some(size)) = (label("num_gpu_blocks"), label("block_size")) {
                return Some(blocks * size);
            }
        }
    }
    None
}

/// The limit to compact at: [`POOL_SHARE_PERCENT`] of the pool, when that is below the window.
/// `None` leaves the catalog's limit (the window) alone: the pool is unknown, or large enough.
pub fn limit_for(max_model_len: u64, pool: Option<u64>) -> Option<u64> {
    let limit = pool? * POOL_SHARE_PERCENT / 100;
    (limit > 0 && limit < max_model_len).then_some(limit)
}

/// Puts `-c model_auto_compact_token_limit=<limit>` in front of the user's arguments, unless the
/// command line or `config.toml` (whose text is `config`) already sets that key: Night Shift
/// passes its own, smaller limit this way, and it must win.
pub fn with_limit(args: Vec<OsString>, limit: Option<u64>, config: &str) -> Vec<OsString> {
    let Some(limit) = limit else { return args };
    if is_set(&args, config, LIMIT_KEY) {
        return args;
    }
    with_assignment(args, LIMIT_KEY, limit)
}

/// Turn-end compaction for this launch: reads the switch and `config.toml`, then
/// [`with_turn_end`]. Called once the limit of [`prepare`] is on the command line.
pub fn prepare_turn_end(args: Vec<OsString>, codex_home: &Path, window: u64, is_read: bool) -> Vec<OsString> {
    let settings = dreamference_settings();
    let enabled = turn_end_enabled(std::env::var(TURN_END_ENV).ok().as_deref(), &settings);
    let config = std::fs::read_to_string(codex_home.join("config.toml")).unwrap_or_default();
    with_turn_end(args, &config, window, is_read, enabled)
}

/// Whether turn-end compaction is on: [`TURN_END_ENV`], then [`TURN_END_SETTING`] in the
/// Dreamference config file (`settings`), then [`TURN_END_DEFAULT`].
pub fn turn_end_enabled(env: Option<&str>, settings: &toml::Table) -> bool {
    if let Some(value) = env.filter(|value| !value.is_empty()) {
        return matches!(value.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
    }
    settings.get(TURN_END_SETTING).and_then(toml::Value::as_bool).unwrap_or(TURN_END_DEFAULT)
}

/// The percentage to give [`TURN_END_KEY`] so that a turn ends in a compaction once the context
/// passes [`TURN_END_SHARE_PERCENT`] of `limit`. Codex reads the percentage against the usable
/// window, `window` less its 5% headroom, so the share is converted to that base: 20 for the
/// default model (49,807 of its 262,144 tokens, below the 94,144 limit). At most 50, since Codex
/// never compacts later than 90% of the window. `None` only for a window of 0.
pub fn turn_end_percent(window: u64, limit: u64) -> Option<u8> {
    let usable = window * EFFECTIVE_WINDOW_PERCENT / 100;
    if usable == 0 {
        return None;
    }
    let target = limit.min(window * MAX_LIMIT_PERCENT_OF_WINDOW / 100) * TURN_END_SHARE_PERCENT / 100;
    let percent = (target * 100 / usable).max(1);
    (percent < 100).then(|| percent as u8)
}

/// Puts `-c model_post_turn_compact_threshold_percent=<p>` in front of the arguments when
/// turn-end compaction is `enabled` and the session `is_read` (the TUI, `resume`, `app-server`:
/// not `exec`, whose process ends with its turn, so a compaction after its last answer would cost
/// ~24 s and serve nothing). The limit it sits below is the one the session will use: a `-c` on
/// the command line (point 1, or Night Shift's), then `config.toml` (`config`), then the window's.
/// A percentage the user set themselves, either way, is left alone.
pub fn with_turn_end(args: Vec<OsString>, config: &str, window: u64, is_read: bool, enabled: bool) -> Vec<OsString> {
    if !enabled || !is_read || is_set(&args, config, TURN_END_KEY) {
        return args;
    }
    let number = |key: &str| value_of(&args, config, key).and_then(|text| text.parse::<u64>().ok());
    let window = number(WINDOW_KEY).map_or(window, |narrowed| narrowed.min(window));
    let limit = number(LIMIT_KEY).unwrap_or(window);
    match turn_end_percent(window, limit) {
        Some(percent) => with_assignment(args, TURN_END_KEY, percent),
        None => args,
    }
}

/// Drop-first compaction for this launch: when switched on, hands `ragon_masking` the limit the
/// session will compact at. Called once the limits of [`prepare`] are on the command line, for every
/// subcommand (`exec` included: the benchmark measures it there). Returns whether it is on.
pub fn prepare_drop(args: &[OsString], codex_home: &Path, window: u64) -> bool {
    if !drop_enabled(std::env::var(DROP_ENV).ok().as_deref(), &dreamference_settings()) {
        return false;
    }
    let config = std::fs::read_to_string(codex_home.join("config.toml")).unwrap_or_default();
    ragon_masking::set_drop_policy(ragon_masking::DropPolicy::for_limit(drop_limit(args, &config, window)), codex_home);
    true
}

/// Whether drop-first compaction is on: [`DROP_ENV`], then [`DROP_SETTING`] in the Dreamference
/// config file (`settings`), then [`DROP_DEFAULT`].
pub fn drop_enabled(env: Option<&str>, settings: &toml::Table) -> bool {
    if let Some(value) = env.filter(|value| !value.is_empty()) {
        return matches!(value.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
    }
    settings.get(DROP_SETTING).and_then(toml::Value::as_bool).unwrap_or(DROP_DEFAULT)
}

/// The limit Codex will compact at: a `-c` of it on the command line (point 1's, Night Shift's or
/// SWE-bench's), then `config.toml` (`config`), then the window, never above 90% of the window
/// (narrowed by a `-c model_context_window`), as `ModelInfo::auto_compact_token_limit` caps it.
pub fn drop_limit(args: &[OsString], config: &str, window: u64) -> u64 {
    let number = |key: &str| value_of(args, config, key).and_then(|text| text.parse::<u64>().ok());
    let window = number(WINDOW_KEY).map_or(window, |narrowed| narrowed.min(window));
    number(LIMIT_KEY).unwrap_or(window).min(window * MAX_LIMIT_PERCENT_OF_WINDOW / 100)
}

/// The Dreamference config file as a table; empty when there is none or it does not parse.
pub(crate) fn dreamference_settings() -> toml::Table {
    crate::config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .unwrap_or_default()
}

/// Whether `key` is set on the command line (`-c key=…` in any of its spellings) or at the top of
/// `config.toml` (`config`).
pub(crate) fn is_set(args: &[OsString], config: &str, key: &str) -> bool {
    command_line_value(args, key).is_some()
        || config.parse::<toml::Table>().is_ok_and(|table| table.contains_key(key))
}

/// The value `key` (dotted, e.g. `features.memories`) is set to, on the command line first, then
/// in `config.toml`'s tables; booleans, numbers and strings as text.
pub(crate) fn value_at(args: &[OsString], config: &str, key: &str) -> Option<String> {
    command_line_value(args, key).or_else(|| {
        let table = config.parse::<toml::Table>().ok()?;
        let mut parts = key.split('.');
        let mut value = table.get(parts.next()?)?;
        for part in parts {
            value = value.as_table()?.get(part)?;
        }
        Some(match value {
            toml::Value::String(text) => text.clone(),
            other => other.to_string(),
        })
    })
}

/// What `key` is set to: the command line first, as Codex applies `-c` over the file.
fn value_of(args: &[OsString], config: &str, key: &str) -> Option<String> {
    command_line_value(args, key).or_else(|| {
        let table = config.parse::<toml::Table>().ok()?;
        match table.get(key)? {
            toml::Value::Integer(number) => Some(number.to_string()),
            toml::Value::String(text) => Some(text.clone()),
            _ => None,
        }
    })
}

/// The value of the last `-c key=value` on the command line (`-c k=v`, `--config k=v`,
/// `--config=k=v`, `-ck=v`); `Some("")` for a `-c key` with no value.
pub(crate) fn command_line_value(args: &[OsString], key: &str) -> Option<String> {
    let words: Vec<String> = args.iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let mut found = None;
    for (index, word) in words.iter().enumerate() {
        let assignment = match word.as_str() {
            "-c" | "--config" => words.get(index + 1).map(String::as_str),
            _ => word
                .strip_prefix("--config=")
                .or_else(|| word.strip_prefix("-c").filter(|rest| !rest.is_empty())),
        };
        let Some(assignment) = assignment else { continue };
        let (name, value) = assignment.split_once('=').unwrap_or((assignment, ""));
        if name.trim() == key {
            found = Some(value.trim().trim_matches('"').to_string());
        }
    }
    found
}

/// `args` with `-c key=value` after the program name.
pub(crate) fn with_assignment(args: Vec<OsString>, key: &str, value: impl std::fmt::Display) -> Vec<OsString> {
    let mut args = args.into_iter();
    let mut out: Vec<OsString> = args.next().into_iter().collect();
    out.extend(["-c".into(), format!("{key}={value}").into()]);
    out.extend(args);
    out
}

/// Whether the ledger hook is registered: `DREAMFERENCE_RAGON_COMPACTION_LEDGER`, then
/// `ragon_compaction_ledger` in the config file, then [`LEDGER_DEFAULT`].
pub fn ledger_enabled() -> bool {
    if let Ok(setting) = std::env::var("DREAMFERENCE_RAGON_COMPACTION_LEDGER")
        && !setting.is_empty()
    {
        return matches!(setting.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
    }
    crate::config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok()?.get("ragon_compaction_ledger")?.as_bool())
        .unwrap_or(LEDGER_DEFAULT)
}

/// Brings `config.toml` in line with `enabled`: the hook and its trust entry present, or both
/// gone. A `hooks.json` beside it means the user keeps hooks there, and two representations in
/// one folder draw a warning from Codex at every start, so then the file is left as it is.
pub fn register_ledger_hook(config_path: &Path, enabled: bool) -> anyhow::Result<()> {
    register_session_hook(config_path, &LEDGER_HOOK, "", enabled)
}

/// Brings `config.toml` in line with `enabled` for any of the launcher's `SessionStart` hooks;
/// `argument` follows the subcommand on the command line (empty for none). See
/// [`register_ledger_hook`] for the `hooks.json` rule.
pub fn register_session_hook(config_path: &Path, hook: &SessionHook, argument: &str, enabled: bool) -> anyhow::Result<()> {
    let has_hooks_json = config_path
        .parent()
        .is_some_and(|home| home.join("hooks.json").is_file());
    let Ok(exe) = std::env::current_exe() else { return Ok(()) };
    let existing = std::fs::read_to_string(config_path).unwrap_or_default();
    let command = hook_command_for(&exe, hook, argument);
    let updated = with_session_hook(&existing, config_path, &command, hook, enabled && !has_hooks_json)?;
    if updated != existing {
        crate::write_atomically(config_path, updated.as_bytes())?;
    }
    Ok(())
}

/// The ledger hook's command line: this executable, quoted for the shell where it has to be.
pub fn hook_command(exe: &Path) -> String {
    hook_command_for(exe, &LEDGER_HOOK, "")
}

/// A hook's command line: `<exe> <subcommand>[ <argument>]`, the path quoted where it has to be.
/// `argument` must be a plain word (letters, digits, `-`, `_`).
pub fn hook_command_for(exe: &Path, hook: &SessionHook, argument: &str) -> String {
    hook_command_on(exe, hook, argument, cfg!(windows))
}

pub(crate) fn hook_command_on(exe: &Path, hook: &SessionHook, argument: &str, windows: bool) -> String {
    let args = match argument {
        "" => hook.subcommand.to_string(),
        argument => format!("{} {argument}", hook.subcommand),
    };
    if windows {
        windows_hook_command(exe, &args)
    } else {
        format!("{} {args}", quote_program(&exe.to_string_lossy()))
    }
}

/// Quote the program for POSIX shells, leaving plain paths alone.
pub(crate) fn quote_program(path: &str) -> String {
    let plain = path.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c));
    if plain { path.to_string() } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

pub(crate) fn powershell_literal(text: &str) -> String {
    let mut quoted = String::from("'");
    for ch in text.chars() {
        // PowerShell treats typographic single quotation marks as delimiters too.
        if matches!(ch, '\'' | '‘' | '’' | '‚' | '‛') {
            quoted.push(ch);
        }
        quoted.push(ch);
    }
    quoted.push('\'');
    quoted
}

const WINDOWS_HOOK_INVOKE: &str = "$ErrorActionPreference='Stop'; & ";
const WINDOWS_HOOK_EXIT: &str = "; exit $LASTEXITCODE";
const WINDOWS_POWERSHELL: &str = r"System32\WindowsPowerShell\v1.0\powershell.exe";
const WINDOWS_HOOK_COMMAND: &str = r#" -NoProfile -Command ""#;
const WINDOWS_HOOK_DECODE: &str =
    r#". ([scriptblock]::Create([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('"#;
// Patch 0032 matches the guard command even when PowerShell never starts.
const WINDOWS_HOOK_GUARD_COMMENT: &str = "<# ragon compat guard #> ";
const WINDOWS_HOOK_SUFFIX: &str = r#"'))))" ; exit $LASTEXITCODE"#;

type Invocation = (String, Vec<String>);

/// Every line [`windows_hook_command`] made in this process, with its program and arguments.
static WINDOWS_HOOK_LINES: Mutex<BTreeMap<String, Invocation>> = Mutex::new(BTreeMap::new());

/// Run Ragon directly in the inner shell so it inherits the hook's streams. Arguments are
/// fixed words or hex supplied by the caller.
pub(crate) fn windows_hook_command(exe: &Path, args: &str) -> String {
    let program = powershell_literal(&exe.to_string_lossy());
    let line = windows_hook_script_command(&format!("{WINDOWS_HOOK_INVOKE}{program} {args}{WINDOWS_HOOK_EXIT}"), false);
    let invocation = (exe.to_string_lossy().into_owned(), args.split_whitespace().map(str::to_string).collect());
    WINDOWS_HOOK_LINES.lock().unwrap_or_else(PoisonError::into_inner).insert(line.clone(), invocation);
    line
}

/// The program and arguments of a hook line this launcher itself writes, for Codex's hook runner
/// (patch 0060): a start without a shell takes the program's own time, and PowerShell needs up to
/// two seconds. The whole text has to be equal; any other line, the permission guard's script and
/// an edited copy of ours included, is None and keeps its shell.
pub(crate) fn direct_windows_hook(command: &str) -> Option<Invocation> {
    WINDOWS_HOOK_LINES.lock().unwrap_or_else(PoisonError::into_inner).get(command).cloned()
}

/// Runs the script in `$ragon` as a script block, see [`windows_hook_line_in`]. The script sees the
/// variables set here, so all but `$ragon` stay in a block of their own.
const WINDOWS_USER_HOOK: &str = concat!(
    "; $ragon = $(try { [scriptblock]::Create($ragon + '\nif (!$?) { exit 1 }') } ",
    "catch { try { [scriptblock]::Create($ragon) } catch { throw } }); ",
    "if (& { $isInput = { $args[0] -is [Management.Automation.Language.VariableExpressionAst] ",
    "-and $args[0].VariablePath.UserPath -eq 'input' }; ",
    "$first = $ragon.Ast.Find($isInput, $false); ",
    "$first -and !($first.Parent -is [Management.Automation.Language.AssignmentStatementAst] ",
    "-and !$first.Parent.Right.Find($isInput, $true)) }) ",
    "{ & { while ($null -ne ($line = [Console]::In.ReadLine())) { $line } } | . $ragon } else { . $ragon }",
);

/// Whether PowerShell source seems to assign `$input`; the parser decides in [`WINDOWS_USER_HOOK`].
fn assigns_input(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.match_indices("input").any(|(at, word)| {
        let rest = &line[at + word.len()..];
        line[..at].ends_with(['$', '{', ':']) && rest.strip_prefix('}').unwrap_or(rest).trim_start().starts_with('=')
    })
}

/// The line Codex's hook runner gives the shell instead of `line` (patch 0061), or None for `line`
/// itself. Windows PowerShell 5.1 reads the name of the folder it is started in as a pattern: with
/// `[x]` in it, it begins in its own program folder, a hook that names a file relatively fails,
/// and the call it should refuse runs. PowerShell 7 and cmd begin in the right folder, and a line of
/// ours starts without a shell.
///
/// The hook's own text stays a script of its own: `using`, `param` and `begin` have to come first in
/// one. `-Command` ends with 1 when the last command of its script failed, and a script block hides
/// that, so a check follows the text on a line of its own. A script of `begin` and `end` blocks takes
/// no such line and runs as it is. A script that itself uses `$input` gets the standard input there,
/// as `-Command` gives it; for any other the standard input stays unread.
///
/// Both versions empty the standard input for `$input` as soon as a script names it, also when it
/// only assigns it: `$input = [Console]::In.ReadToEnd()` would read an empty event. Such a script runs
/// the same way in every folder, and its standard input stays unread.
pub(crate) fn windows_hook_line_in(shell: &str, line: &str, folder: &Path) -> Option<String> {
    let program = shell.rsplit(['\\', '/']).next().unwrap_or(shell).to_ascii_lowercase();
    let windows_powershell = matches!(program.as_str(), "powershell.exe" | "powershell");
    if !windows_powershell && !matches!(program.as_str(), "pwsh.exe" | "pwsh") || direct_windows_hook(line).is_some() {
        return None;
    }
    let go = match folder.to_str() {
        Some(folder) if windows_powershell && folder.contains(['[', ']', '`']) => {
            format!("Set-Location -LiteralPath {}; ", powershell_literal(folder))
        }
        _ if assigns_input(line) => String::new(),
        _ => return None,
    };
    Some(format!("{go}$ragon = {}{WINDOWS_USER_HOOK}", powershell_literal(line)))
}

/// One command line for Windows PowerShell, pwsh and cmd. Encode the script before either parser
/// sees it. In PowerShell, the outer exit forwards the inner exit status through `-Command`. In
/// cmd, the suffix is passed to the inner PowerShell as more script text, after the script's exit.
pub(crate) fn windows_hook_script_command(script: &str, is_permission_guard: bool) -> String {
    // Resolve the system executable before running in the workspace. In particular, cmd searches
    // the working directory for a bare program name, including for a trusted hook.
    let system_root = std::env::var("SystemRoot").ok().filter(|root| {
        let bytes = root.as_bytes();
        bytes.first().is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(1..3) == Some(b":\\")
            && bytes[3..].iter().all(|byte| byte.is_ascii_alphanumeric() || b"\\_.-".contains(byte))
    });
    let root = system_root.as_deref().unwrap_or(r"C:\Windows").trim_end_matches('\\');
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let comment = if is_permission_guard { WINDOWS_HOOK_GUARD_COMMENT } else { "" };
    format!(
        r"{root}\{WINDOWS_POWERSHELL}{WINDOWS_HOOK_COMMAND}{comment}{WINDOWS_HOOK_DECODE}{}{WINDOWS_HOOK_SUFFIX}",
        STANDARD.encode(bytes)
    )
}

pub(crate) fn decode_windows_hook_script(command: &str) -> Option<String> {
    let (program, script) = command.split_once(WINDOWS_HOOK_COMMAND)?;
    if !program.ends_with(WINDOWS_POWERSHELL) {
        return None;
    }
    let script = script.strip_prefix(WINDOWS_HOOK_GUARD_COMMENT).unwrap_or(script);
    let encoded = script.strip_prefix(WINDOWS_HOOK_DECODE)?.strip_suffix(WINDOWS_HOOK_SUFFIX)?;
    let bytes = STANDARD.decode(encoded).ok()?;
    let (words, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let utf16: Vec<u16> = words.iter().copied().map(u16::from_le_bytes).collect();
    String::from_utf16(&utf16).ok()
}

/// The hash Codex compares with `hooks.state.<key>.trusted_hash` before it runs a hook
/// (`codex-rs/hooks/src/engine/discovery.rs`, `hook_hash`): SHA-256 over the canonical JSON of the
/// normalised hook, its keys sorted at every level. Rebuilt here from that definition; a test
/// pins a value Codex itself accepted, so a Codex bump that changes the scheme fails the test
/// rather than silently switching the hook off.
pub fn hook_hash(command: &str) -> String {
    hook_hash_for(command, &LEDGER_HOOK)
}

/// [`hook_hash`] for any of the launcher's hooks: the event, matcher, timeout, status message and
/// context limit are part of the hash. Fields Codex leaves unset (`None`) are absent from its
/// identity, which it serialises as TOML; so are they here.
pub fn hook_hash_for(command: &str, hook: &SessionHook) -> String {
    // Keys in sorted order, which is what the canonical form is whatever the map's own order.
    let mut handler = serde_json::Map::new();
    if let Some(limit) = hook.context_limit.filter(|limit| *limit != DEFAULT_CONTEXT_LIMIT) {
        handler.insert("additionalContextLimit".to_string(), json!(limit));
    }
    handler.insert("async".to_string(), json!(false));
    handler.insert("command".to_string(), json!(command));
    if !hook.status_message.is_empty() {
        handler.insert("statusMessage".to_string(), json!(hook.status_message));
    }
    handler.insert("timeout".to_string(), json!(hook.timeout));
    handler.insert("type".to_string(), json!("command"));
    let mut identity = serde_json::Map::new();
    identity.insert("event_name".to_string(), json!(hook.event_label()));
    identity.insert("hooks".to_string(), json!([handler]));
    if !hook.matcher.is_empty() {
        identity.insert("matcher".to_string(), json!(hook.matcher));
    }
    let serialized = serde_json::to_vec(&identity).unwrap_or_default();
    let hex: String = Sha256::digest(serialized).iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

/// Applies the hook's registration to the text of a `config.toml`.
///
/// The hook is one `[[hooks.SessionStart]]` group with matcher `compact`; the trust entry is
/// `[hooks.state."<config path>:session_start:<group>:0"]`, keyed by the group's position. An
/// entry left by an earlier launch (another install path) is rewritten in place, so the file
/// never collects stale ones. Hooks the user wrote are not touched, and if `SessionStart` is
/// written in a form other than an array of tables the file is returned unchanged.
pub fn with_ledger_hook(existing: &str, config_path: &Path, command: &str, enabled: bool) -> anyhow::Result<String> {
    with_session_hook(existing, config_path, command, &LEDGER_HOOK, enabled)
}

/// [`with_ledger_hook`] for any of the launcher's hooks. Each is recognised as the group whose
/// matcher is the hook's and whose only handler's command ends with the hook's whole subcommand, or
/// with it and one argument, so two of them live side by side.
pub fn with_session_hook(existing: &str, config_path: &Path, command: &str, hook: &SessionHook, enabled: bool) -> anyhow::Result<String> {
    let mut doc: DocumentMut = existing.parse().context("config.toml is not valid TOML")?;
    let has_hooks = doc.get("hooks").is_some();
    if !has_hooks && !enabled {
        return Ok(existing.to_string());
    }
    if !doc.get("hooks").is_none_or(Item::is_table) {
        return Ok(existing.to_string());
    }
    let hooks = doc["hooks"].or_insert(Item::Table(Table::new()));
    let Some(hooks) = hooks.as_table_mut() else { return Ok(existing.to_string()) };
    hooks.set_implicit(true);
    if !hooks.get(hook.event).is_none_or(Item::is_array_of_tables) {
        return Ok(existing.to_string());
    }
    let groups = hooks[hook.event].or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
    let Some(groups) = groups.as_array_of_tables_mut() else { return Ok(existing.to_string()) };

    // Ours is the group whose only handler runs `<something> <subcommand>[ <argument>]` under the
    // hook's matcher.
    let ends_with_it = |text: &str| text.strip_suffix(hook.subcommand).is_some_and(|program| program.is_empty() || program.ends_with(' '));
    let runs_ours = |text: &str| {
        let script = decode_windows_hook_script(text);
        let invocation = script.as_deref()
            .and_then(|script| script.strip_prefix(WINDOWS_HOOK_INVOKE)?.strip_suffix(WINDOWS_HOOK_EXIT))
            .unwrap_or(text);
        ends_with_it(invocation) || invocation.rsplit_once(' ').is_some_and(|(head, _)| ends_with_it(head))
    };
    let is_ours = |group: &Table| {
        group.get("matcher").and_then(Item::as_str).unwrap_or_default() == hook.matcher
            && group
                .get("hooks")
                .and_then(Item::as_array_of_tables)
                .is_some_and(|handlers| {
                    handlers.len() == 1
                        && handlers.iter().all(|handler| {
                            handler
                                .get("command")
                                .and_then(Item::as_str)
                                .is_some_and(runs_ours)
                        })
                })
    };
    // The group stays where it is when it exists: trust entries are keyed by position, so
    // moving ours would break the trust of any hook the user added after it.
    let command_of = |group: &Table| {
        group
            .get("hooks")
            .and_then(Item::as_array_of_tables)
            .and_then(|handlers| handlers.get(0))
            .and_then(|handler| handler.get("command"))
            .and_then(Item::as_str)
            .map(str::to_string)
    };
    let found = groups.iter().position(is_ours);
    let old_command = found.and_then(|index| groups.get(index)).and_then(command_of);
    let position = match (found, enabled) {
        (Some(index), true) => {
            if let Some(handler) = groups
                .get_mut(index)
                .and_then(|group| group.get_mut("hooks"))
                .and_then(Item::as_array_of_tables_mut)
                .and_then(|handlers| handlers.get_mut(0))
            {
                handler.insert("command", value(command));
                handler.insert("timeout", value(hook.timeout));
                set_optional_fields(handler, hook);
            }
            Some(index)
        }
        (Some(index), false) => {
            groups.remove(index);
            None
        }
        (None, true) => {
            let mut handler = Table::new();
            handler.insert("type", value("command"));
            handler.insert("command", value(command));
            handler.insert("timeout", value(hook.timeout));
            set_optional_fields(&mut handler, hook);
            let mut handlers = ArrayOfTables::new();
            handlers.push(handler);
            let mut group = Table::new();
            if !hook.matcher.is_empty() {
                group.insert("matcher", value(hook.matcher));
            }
            group.insert("hooks", Item::ArrayOfTables(handlers));
            groups.push(group);
            Some(groups.len() - 1)
        }
        (None, false) => None,
    };
    if groups.is_empty() {
        hooks.remove(hook.event);
    }

    // The trust entries that are ours carry the hash of our command, the one in the file until
    // now or the one written now. They go, and the one for the group's position is written.
    let prefix = format!("{}:{}:", config_path.display(), hook.event_label());
    let ours: Vec<String> = old_command.iter().map(|old| hook_hash_for(old, hook)).chain([hook_hash_for(command, hook)]).collect();
    if let Some(state) = hooks.get_mut("state").and_then(Item::as_table_mut) {
        let stale: Vec<String> = state
            .iter()
            .filter(|(key, entry)| {
                key.starts_with(&prefix)
                    && entry
                        .get("trusted_hash")
                        .and_then(Item::as_str)
                        .is_some_and(|hash| ours.iter().any(|our| our == hash))
            })
            .map(|(key, _)| key.to_string())
            .collect();
        for key in stale {
            state.remove(&key);
        }
    }
    if let Some(position) = position {
        let state = hooks["state"].or_insert(Item::Table(Table::new()));
        if let Some(state) = state.as_table_mut() {
            state.set_implicit(true);
            let mut entry = Table::new();
            entry.insert("trusted_hash", value(hook_hash_for(command, hook)));
            state.insert(&format!("{prefix}{position}:0"), Item::Table(entry));
        }
    } else if hooks.get("state").and_then(Item::as_table).is_some_and(Table::is_empty) {
        hooks.remove("state");
    }
    if hooks.is_empty() {
        doc.remove("hooks");
    }
    Ok(doc.to_string())
}

/// Writes or removes a handler's `statusMessage` and `additionalContextLimit` to match `hook`.
fn set_optional_fields(handler: &mut Table, hook: &SessionHook) {
    if hook.status_message.is_empty() {
        handler.remove("statusMessage");
    } else {
        handler.insert("statusMessage", value(hook.status_message));
    }
    match hook.context_limit {
        Some(limit) => {
            handler.insert("additionalContextLimit", value(limit));
        }
        None => {
            handler.remove("additionalContextLimit");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SGLANG: &str = "# HELP sglang:max_total_num_tokens x\nsglang:max_total_num_tokens{engine_type=\"unified\",model_name=\"m\"} 156907.0\n";
    const VLLM: &str = "vllm:cache_config_info{block_size=\"16\",cache_dtype=\"auto\",num_gpu_blocks=\"9000\"} 1.0\n";

    fn args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_pool_is_read_under_both_engines_names() {
        assert_eq!(parse_kv_pool(SGLANG), Some(156_907));
        assert_eq!(parse_kv_pool(VLLM), Some(144_000));
        assert_eq!(parse_kv_pool("vllm:num_requests_running 0.0\n"), None);
    }

    #[test]
    fn an_empty_sglang_pool_is_no_pool() {
        // Below one token the server has not sized its pool: unknown, not a pool of 0.
        assert_eq!(parse_kv_pool("sglang:max_total_num_tokens{model_name=\"m\"} 0.0\n"), None);
        assert_eq!(parse_kv_pool("sglang:max_total_num_tokens{model_name=\"m\"} 0.5\n"), None);
        assert_eq!(parse_kv_pool("sglang:max_total_num_tokens{model_name=\"m\"} 1.0\n"), Some(1));
    }

    #[test]
    fn the_limit_is_a_share_of_the_pool_and_never_above_the_window() {
        // The default model: a 262,144-token window over a 156,907-token pool.
        assert_eq!(limit_for(262_144, Some(156_907)), Some(94_144));
        // A pool larger than the window needs no limit below it, and an unknown pool gives none.
        assert_eq!(limit_for(32_768, Some(144_000)), None);
        assert_eq!(limit_for(262_144, None), None);
    }

    #[test]
    fn the_limit_lies_strictly_between_zero_and_the_window() {
        // A pool of one token is a share of none: a limit of 0 would compact at every turn.
        assert_eq!(limit_for(262_144, Some(1)), None);
        // 60% of 50,000 is exactly the window: the catalog's limit already says that.
        assert_eq!(limit_for(30_000, Some(50_000)), None);
        assert_eq!(limit_for(30_001, Some(50_000)), Some(30_000));
    }

    #[test]
    fn the_limit_goes_first_on_the_command_line() {
        assert_eq!(
            with_limit(args(&["ragon", "exec", "hi"]), Some(94_144), ""),
            args(&["ragon", "-c", "model_auto_compact_token_limit=94144", "exec", "hi"])
        );
        assert_eq!(with_limit(args(&["ragon"]), None, ""), args(&["ragon"]));
    }

    #[test]
    fn a_limit_the_user_or_night_shift_set_wins() {
        for given in [
            vec!["ragon", "exec", "-c", "model_auto_compact_token_limit=49152", "hi"],
            vec!["ragon", "--config", "model_auto_compact_token_limit=49152"],
            vec!["ragon", "--config=model_auto_compact_token_limit=49152"],
            vec!["ragon", "-cmodel_auto_compact_token_limit=49152"],
        ] {
            assert_eq!(with_limit(args(&given), Some(94_144), ""), args(&given), "{given:?}");
        }
        let given = args(&["ragon"]);
        assert_eq!(with_limit(given.clone(), Some(94_144), "model_auto_compact_token_limit = 64000\n"), given);
        // Another `-c` does not count.
        assert_eq!(with_limit(args(&["ragon", "-c", "x=1"]), Some(1), "").len(), 5);
    }

    #[test]
    fn drop_first_compaction_is_off_unless_switched_on() {
        let table = |text: &str| text.parse::<toml::Table>().unwrap_or_default();
        assert!(!drop_enabled(None, &table("")));
        assert!(drop_enabled(None, &table("ragon_drop_old_outputs = true")));
        assert!(drop_enabled(Some("1"), &table("ragon_drop_old_outputs = false")));
        assert!(!drop_enabled(Some("off"), &table("ragon_drop_old_outputs = true")));
        assert!(!drop_enabled(Some(""), &table("")));
    }

    #[test]
    fn the_drop_switch_reads_every_spelling_and_a_blank_one_is_unset() {
        let table = |text: &str| text.parse::<toml::Table>().unwrap_or_default();
        for word in ["yes", "on", "ON", "True"] {
            assert!(drop_enabled(Some(word), &table("")), "{word}");
        }
        // An empty variable says nothing: the config file's setting applies.
        assert!(drop_enabled(Some(""), &table("ragon_drop_old_outputs = true")));
    }

    #[test]
    fn drop_first_compaction_measures_against_the_limit_the_session_uses() {
        // SWE-bench's `-c` after the launcher's, as the benchmark's command line has it.
        let bench = args(&["ragon", "-c", "model_auto_compact_token_limit=94144", "exec", "-c", "model_auto_compact_token_limit=49152", "hi"]);
        assert_eq!(drop_limit(&bench, "", 262_144), 49_152);
        assert_eq!(drop_limit(&args(&["ragon"]), "model_auto_compact_token_limit = 64000\n", 262_144), 64_000);
        // No limit anywhere: Codex's own cap, 90% of the window, narrowed by a `-c` of it.
        assert_eq!(drop_limit(&args(&["ragon"]), "", 262_144), 235_929);
        assert_eq!(drop_limit(&args(&["ragon", "-c", "model_context_window=40000"]), "", 262_144), 36_000);
    }

    #[test]
    fn the_turn_end_threshold_sits_below_the_limit_on_codexs_base() {
        // The default model: 53% of the 94,144 limit is 49,896; on the usable window of
        // 249,036 (95% of 262,144) that is 20%, i.e. 49,807 tokens (the earlier bench's threshold).
        assert_eq!(turn_end_percent(262_144, 94_144), Some(20));
        let threshold = 262_144 * EFFECTIVE_WINDOW_PERCENT / 100 * 20 / 100;
        assert!(threshold < 94_144 && threshold > 94_144 / 2, "{threshold}");
        // With no limit below the window, Codex's own 90% cap is the limit: 48% of the window.
        assert_eq!(turn_end_percent(262_144, 262_144), Some(50));
        // Never 0 (which would switch it off), and nothing for an empty window.
        assert_eq!(turn_end_percent(262_144, 100), Some(1));
        assert_eq!(turn_end_percent(0, 0), None);
    }

    #[test]
    fn turn_end_compaction_is_on_unless_switched_off() {
        let on: toml::Table = "ragon_turn_end_compaction = true".parse().unwrap();
        let off: toml::Table = "ragon_turn_end_compaction = false".parse().unwrap();
        assert!(turn_end_enabled(None, &toml::Table::new()));
        assert!(!turn_end_enabled(None, &off));
        assert!(turn_end_enabled(None, &on));
        assert!(!turn_end_enabled(Some("0"), &on));
        assert!(turn_end_enabled(Some("on"), &off));
        assert!(!turn_end_enabled(Some(""), &off));
    }

    #[test]
    fn the_turn_end_switch_ignores_case_and_a_blank_one_is_unset() {
        let off: toml::Table = "ragon_turn_end_compaction = false".parse().unwrap();
        assert!(turn_end_enabled(Some("ON"), &off));
        assert!(turn_end_enabled(Some("Yes"), &off));
        // An empty variable says nothing: the default, on, applies.
        assert!(turn_end_enabled(Some(""), &toml::Table::new()));
    }

    #[test]
    fn turn_end_follows_the_limit_on_the_command_line() {
        let given = with_limit(args(&["ragon"]), Some(94_144), "");
        assert_eq!(
            with_turn_end(given.clone(), "", 262_144, true, true),
            [args(&["ragon", "-c", "model_post_turn_compact_threshold_percent=20"]), given[1..].to_vec()].concat()
        );
        // The limit in config.toml counts when the command line has none.
        let from_file = with_turn_end(args(&["ragon"]), "model_auto_compact_token_limit = 94144\n", 262_144, true, true);
        assert_eq!(from_file, args(&["ragon", "-c", "model_post_turn_compact_threshold_percent=20"]));
        // A narrower window on the command line is the base Codex uses.
        // 49,896 of a usable 124,518 (95% of 131,072) is 40%.
        let narrowed = args(&["ragon", "-c", "model_context_window=131072", "-c", "model_auto_compact_token_limit=94144"]);
        assert_eq!(command_line_value(&with_turn_end(narrowed, "", 262_144, true, true), TURN_END_KEY).as_deref(), Some("40"));
    }

    #[test]
    fn turn_end_is_left_alone_for_exec_when_off_and_when_the_user_set_it() {
        let given = args(&["ragon", "-c", "model_auto_compact_token_limit=94144", "exec", "hi"]);
        assert_eq!(with_turn_end(given.clone(), "", 262_144, false, true), given);
        assert_eq!(with_turn_end(given.clone(), "", 262_144, true, false), given);
        let own = args(&["ragon", "--config=model_post_turn_compact_threshold_percent=40"]);
        assert_eq!(with_turn_end(own.clone(), "", 262_144, true, true), own);
        let in_file = "model_post_turn_compact_threshold_percent = 0\n";
        assert_eq!(with_turn_end(args(&["ragon"]), in_file, 262_144, true, true), args(&["ragon"]));
    }

    #[test]
    fn a_value_is_read_from_every_spelling_of_c_and_the_last_wins() {
        let given = args(&["ragon", "-c", "a=1", "--config", "a=2", "--config=b=3", "-cc=\"4\"", "-c", "a=5"]);
        assert_eq!(command_line_value(&given, "a").as_deref(), Some("5"));
        assert_eq!(command_line_value(&given, "b").as_deref(), Some("3"));
        assert_eq!(command_line_value(&given, "c").as_deref(), Some("4"));
        assert_eq!(command_line_value(&given, "d"), None);
    }

    #[test]
    fn a_window_wider_than_the_models_does_not_widen_it() {
        // Codex narrows the catalog's window with a `-c`, never widens it.
        let wide = args(&["ragon", "-c", "model_context_window=1000000"]);
        assert_eq!(drop_limit(&wide, "", 262_144), 235_929);
        let limited = [wide, args(&["-c", "model_auto_compact_token_limit=94144"])].concat();
        let out = with_turn_end(limited, "", 262_144, true, true);
        assert_eq!(command_line_value(&out, TURN_END_KEY).as_deref(), Some("20"));
    }

    #[test]
    fn a_key_is_matched_as_codex_trims_it_and_a_bare_one_counts_as_set() {
        // Codex trims the key of a `-c` (`utils/cli/src/config_override.rs`).
        let spaced = args(&["ragon", "-c", "model_auto_compact_token_limit = 49152"]);
        assert_eq!(with_limit(spaced.clone(), Some(94_144), ""), spaced);
        let bare = args(&["ragon", "-c", "model_auto_compact_token_limit"]);
        assert_eq!(command_line_value(&bare, LIMIT_KEY).as_deref(), Some(""));
        assert_eq!(with_limit(bare.clone(), Some(94_144), ""), bare);
    }

    /// The hook below has the shape a live session accepted: defined in a `config.toml`
    /// exactly like this, the hook ran after a compaction with no `--dangerously-bypass-hook-trust`.
    /// The expected value was taken from Codex's own `hook_hash` (codex-rs/hooks, rust-v0.158.0) for
    /// this path, with the algorithm checked against the hash a live session recorded. If Codex changes how it hashes a hook, this is
    /// where to find out; re-check against Codex before changing the expected value.
    #[test]
    fn the_trust_hash_is_the_one_codex_computes() {
        assert_eq!(
            hook_hash("/home/user/.cache/dreamference/compaction-phase0/ledger-bin/target/release/ragon-ledger"),
            "sha256:ab87b8186a7df6f0715e6926fbd45c4a364b47c9433df21119796e98249b4ff8"
        );
    }

    #[test]
    fn the_hook_is_registered_with_its_trust_entry_and_other_settings_are_kept() {
        let path = Path::new("/home/u/.ragon/config.toml");
        let existing = "model = \"m\"\n\n[features]\ncode_mode = true\n";
        let updated = with_ledger_hook(existing, path, "/opt/ragon ledger", true).unwrap_or_default();
        let parsed: toml::Table = updated.parse().unwrap_or_default();
        assert_eq!(parsed["model"].as_str(), Some("m"));
        assert_eq!(parsed["features"]["code_mode"].as_bool(), Some(true));
        let group = &parsed["hooks"]["SessionStart"][0];
        assert_eq!(group["matcher"].as_str(), Some("compact"));
        assert_eq!(group["hooks"][0]["type"].as_str(), Some("command"));
        assert_eq!(group["hooks"][0]["command"].as_str(), Some("/opt/ragon ledger"));
        assert_eq!(group["hooks"][0]["timeout"].as_integer(), Some(10));
        let key = "/home/u/.ragon/config.toml:session_start:0:0";
        assert_eq!(
            parsed["hooks"]["state"][key]["trusted_hash"].as_str(),
            Some(hook_hash("/opt/ragon ledger").as_str())
        );
        // A second launch changes nothing.
        assert_eq!(with_ledger_hook(&updated, path, "/opt/ragon ledger", true).unwrap_or_default(), updated);
    }

    #[test]
    fn a_moved_binary_replaces_the_entry_and_switching_off_removes_it() {
        let path = Path::new("/h/config.toml");
        let first = with_ledger_hook("", path, "/old/ragon ledger", true).unwrap_or_default();
        let moved = with_ledger_hook(&first, path, "/new/ragon ledger", true).unwrap_or_default();
        let parsed: toml::Table = moved.parse().unwrap_or_default();
        assert_eq!(parsed["hooks"]["SessionStart"].as_array().map(Vec::len), Some(1));
        assert_eq!(parsed["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str(), Some("/new/ragon ledger"));
        assert_eq!(parsed["hooks"]["state"].as_table().map(toml::Table::len), Some(1));
        let off = with_ledger_hook(&moved, path, "/new/ragon ledger", false).unwrap_or_default();
        assert!(off.parse::<toml::Table>().is_ok_and(|table| !table.contains_key("hooks")), "{off}");
        // Never registered and switched off: the file is not touched at all.
        assert_eq!(with_ledger_hook("a = 1\n", path, "/new/ragon ledger", false).unwrap_or_default(), "a = 1\n");
    }

    #[test]
    fn the_users_own_hooks_stay_and_ours_is_keyed_by_its_position() {
        let path = Path::new("/h/config.toml");
        let existing = "[[hooks.SessionStart]]\nmatcher = \"startup\"\n\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = \"echo hi\"\n\n[hooks.state.\"/h/config.toml:session_start:0:0\"]\ntrusted_hash = \"sha256:theirs\"\n";
        let updated = with_ledger_hook(existing, path, "/opt/ragon ledger", true).unwrap_or_default();
        let parsed: toml::Table = updated.parse().unwrap_or_default();
        assert_eq!(parsed["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str(), Some("echo hi"));
        assert_eq!(parsed["hooks"]["SessionStart"][1]["hooks"][0]["command"].as_str(), Some("/opt/ragon ledger"));
        assert_eq!(parsed["hooks"]["state"]["/h/config.toml:session_start:0:0"]["trusted_hash"].as_str(), Some("sha256:theirs"));
        assert!(parsed["hooks"]["state"]["/h/config.toml:session_start:1:0"]["trusted_hash"].as_str().is_some());
        let off = with_ledger_hook(&updated, path, "/opt/ragon ledger", false).unwrap_or_default();
        let parsed: toml::Table = off.parse().unwrap_or_default();
        assert_eq!(parsed["hooks"]["SessionStart"].as_array().map(Vec::len), Some(1));
        assert_eq!(parsed["hooks"]["state"].as_table().map(toml::Table::len), Some(1));
    }

    #[test]
    fn session_start_written_another_way_is_left_alone() {
        let existing = "[hooks]\nSessionStart = [{ matcher = \"startup\", hooks = [] }]\n";
        assert_eq!(
            with_ledger_hook(existing, Path::new("/h/config.toml"), "/opt/ragon ledger", true).unwrap_or_default(),
            existing
        );
    }

    #[test]
    fn a_hooks_json_beside_the_config_keeps_the_hook_out_of_it() {
        let dir = std::env::temp_dir().join(format!("ragon-compaction-hooks-json-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let config = dir.join("config.toml");
        std::fs::write(&config, "a = 1\n").unwrap();
        register_ledger_hook(&config, true).unwrap();
        // The whole command: on Windows it is encoded, so the subcommand is not in the file as a word.
        let written: toml::Table = std::fs::read_to_string(&config).unwrap().parse().unwrap();
        let command = hook_command(&std::env::current_exe().unwrap());
        assert_eq!(written["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str(), Some(command.as_str()));
        std::fs::write(&config, "a = 1\n").unwrap();
        std::fs::write(dir.join("hooks.json"), "{}").unwrap();
        register_ledger_hook(&config, true).unwrap();
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "a = 1\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_users_group_that_only_looks_like_ours_is_not_taken() {
        let path = Path::new("/h/config.toml");
        // Another matcher, and two handlers under ours: both are the user's.
        for existing in [
            "[[hooks.SessionStart]]\nmatcher = \"startup\"\n\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = \"/usr/bin/ragon ledger\"\n",
            "[[hooks.SessionStart]]\nmatcher = \"compact\"\n\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = \"/a/ragon ledger\"\n\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = \"/b/ragon ledger\"\n",
        ] {
            let before: toml::Table = existing.parse().unwrap();
            let updated = with_ledger_hook(existing, path, "/opt/ragon ledger", true).unwrap_or_default();
            let parsed: toml::Table = updated.parse().unwrap_or_default();
            assert_eq!(parsed["hooks"]["SessionStart"][0], before["hooks"]["SessionStart"][0], "{updated}");
            assert_eq!(parsed["hooks"]["SessionStart"][1]["hooks"][0]["command"].as_str(), Some("/opt/ragon ledger"));
        }
    }

    #[test]
    fn an_update_brings_every_field_of_ours_in_line() {
        let path = Path::new("/h/config.toml");
        let existing = "[[hooks.SessionStart]]\nmatcher = \"compact\"\n\n[[hooks.SessionStart.hooks]]\ntype = \"command\"\ncommand = \"/opt/ragon ledger\"\ntimeout = 5\nstatusMessage = \"old\"\nadditionalContextLimit = 0\n";
        let updated = with_ledger_hook(existing, path, "/opt/ragon ledger", true).unwrap_or_default();
        let parsed: toml::Table = updated.parse().unwrap_or_default();
        let handler = parsed["hooks"]["SessionStart"][0]["hooks"][0].as_table().cloned().unwrap_or_default();
        assert_eq!(handler.get("timeout").and_then(toml::Value::as_integer), Some(10), "{updated}");
        assert!(!handler.contains_key("statusMessage"), "{updated}");
        assert!(!handler.contains_key("additionalContextLimit"), "{updated}");
    }

    #[test]
    fn a_trust_entry_for_another_config_file_is_kept() {
        let path = Path::new("/h/config.toml");
        let hash = hook_hash("/opt/ragon ledger");
        let existing = format!("[hooks.state.\"/other/config.toml:session_start:0:0\"]\ntrusted_hash = \"{hash}\"\n");
        let updated = with_ledger_hook(&existing, path, "/opt/ragon ledger", true).unwrap_or_default();
        let parsed: toml::Table = updated.parse().unwrap_or_default();
        assert_eq!(parsed["hooks"]["state"]["/other/config.toml:session_start:0:0"]["trusted_hash"].as_str(), Some(hash.as_str()));
        assert!(parsed["hooks"]["state"]["/h/config.toml:session_start:0:0"]["trusted_hash"].as_str().is_some());
    }

    #[test]
    fn codexs_default_context_limit_is_left_out_of_the_hash() {
        let with_default = SessionHook { context_limit: Some(DEFAULT_CONTEXT_LIMIT), ..LEDGER_HOOK };
        assert_eq!(hook_hash_for("/opt/ragon ledger", &with_default), hook_hash("/opt/ragon ledger"));
        let never = SessionHook { context_limit: Some(0), ..LEDGER_HOOK };
        assert_ne!(hook_hash_for("/opt/ragon ledger", &never), hook_hash("/opt/ragon ledger"));
    }

    #[test]
    #[cfg(not(windows))]
    fn an_argument_follows_the_subcommand() {
        assert_eq!(hook_command_for(Path::new("/opt/ragon"), &LEDGER_HOOK, "k1"), "/opt/ragon ledger k1");
    }

    #[test]
    #[cfg(not(windows))]
    fn a_path_the_shell_would_split_is_quoted() {
        assert_eq!(hook_command(Path::new("/opt/ragon/bin/ragon")), "/opt/ragon/bin/ragon ledger");
        assert_eq!(hook_command(Path::new("/home/a b/ragon")), "'/home/a b/ragon' ledger");
    }

    #[test]
    fn a_windows_ledger_command_replaces_the_old_command_once_and_is_trusted() {
        let path = Path::new(r"C:\Ragon Home\config.toml");
        let exe = Path::new(r"C:\Ragon's bin\ragon.exe");
        let old = r#""C:\Ragon's bin\ragon.exe" ledger"#;
        let command = windows_hook_command(exe, "ledger");
        assert_eq!(
            decode_windows_hook_script(&command).as_deref(),
            Some(r"$ErrorActionPreference='Stop'; & 'C:\Ragon''s bin\ragon.exe' ledger; exit $LASTEXITCODE")
        );
        let before = with_ledger_hook("", path, old, true).unwrap();
        let upgraded = with_ledger_hook(&before, path, &command, true).unwrap();
        assert_eq!(with_ledger_hook(&upgraded, path, &command, true).unwrap(), upgraded);
        // A later launch can resolve PowerShell under a different SystemRoot.
        let (original_root, suffix) = command.split_once(WINDOWS_POWERSHELL).unwrap();
        let other_root = if original_root.eq_ignore_ascii_case(r"D:\WinNT\") { r"E:\WinNT\" } else { r"D:\WinNT\" };
        let command = format!("{other_root}{WINDOWS_POWERSHELL}{suffix}");
        let upgraded = with_ledger_hook(&upgraded, path, &command, true).unwrap();
        assert_eq!(with_ledger_hook(&upgraded, path, &command, true).unwrap(), upgraded);
        let parsed: toml::Table = upgraded.parse().unwrap();
        let hooks = &parsed["hooks"];
        let groups = hooks["SessionStart"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["hooks"][0]["command"].as_str(), Some(command.as_str()));
        let mut identity = groups[0].as_table().unwrap().clone();
        identity.insert("event_name".into(), "session_start".into());
        let handler = &mut identity.get_mut("hooks").unwrap().as_array_mut().unwrap()[0];
        handler.as_table_mut().unwrap().insert("async".into(), false.into());
        let hash = codex_config::version_for_toml(&toml::Value::Table(identity));
        let state = hooks["state"].as_table().unwrap();
        assert_eq!(state.len(), 1);
        let key = format!("{}:session_start:0:0", path.display());
        assert_eq!(state[&key]["trusted_hash"].as_str(), Some(hash.as_str()));
    }

    #[cfg(windows)]
    #[test]
    fn the_generated_windows_hook_passes_through_stdin_stdout_and_exit_status() {
        use std::io::Write;
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("Hook's directory");
        std::fs::create_dir(&directory).unwrap();
        let findstr = directory.join("findstr.exe");
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        std::fs::copy(system.join("findstr.exe"), &findstr).unwrap();

        let run = |shell: &str, line: &str, stdin: &[u8]| {
            let mut command = Command::new(shell);
            if shell == "cmd.exe" {
                command.arg("/C").raw_arg(format!(r#""{line}""#));
            } else {
                command.args(["-NoProfile", "-Command", line]);
            }
            let mut child = command
                .current_dir(&directory)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(stdin).unwrap();
            child.wait_with_output().unwrap()
        };

        // This is the JSON pipe Codex supplies. findstr echoes only input containing the sentinel.
        let payload = b"{\"sentinel\":\"hook input\"}\r\n";
        for shell in ["powershell.exe", "pwsh.exe", "cmd.exe"] {
            if shell == "pwsh.exe"
                && Command::new(shell).arg("-Version").output().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
            {
                continue;
            }
            let output = run(shell, &windows_hook_command(&findstr, "sentinel"), payload);
            assert_eq!(output.status.code(), Some(0), "{shell}: {output:?}");
            assert_eq!(output.stdout, payload, "{shell}");

            let output = run(shell, &windows_hook_command(&findstr, "/R ["), b"");
            assert_eq!(output.status.code(), Some(2), "{shell}: {output:?}");

            // The nonexistent path and findstr with the guard's args both fail before judging.
            for program in [&directory.join("missing.exe"), &findstr] {
                let output = run(shell, &crate::compat_permissions::guard_command_for(program, &[], true), b"");
                assert!(output.status.success(), "{shell}: {output:?}");
                let answer: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(answer, crate::compat_permissions::guard_failed_answer(), "{shell}");
            }
        }
    }

    #[test]
    fn the_runner_gets_program_and_arguments_of_our_own_windows_lines_only() {
        for exe in [r"C:\Ragon's bin\ragon.exe", r"C:\Users\Jane Doe (x86)\‘a’‚‛''\ragon.exe", r"\\server\share\ragon.exe"] {
            for args in ["ledger", "desk look-hook", "compat hook-shim --hex 6c73"] {
                let words: Vec<String> = args.split(' ').map(str::to_string).collect();
                assert_eq!(direct_windows_hook(&windows_hook_command(Path::new(exe), args)), Some((exe.to_string(), words)));
            }
        }
        let exe = Path::new(r"C:\bin\ragon.exe");
        let ours = windows_hook_command(exe, "ledger");
        for other in [
            // The guard's script prints the refusal itself.
            crate::compat_permissions::guard_command_for(exe, &[], true),
            "powershell.exe -NoProfile -Command ls".to_string(),
            format!("Add-Content log run; {ours}"),
            format!("{ours} "),
            ours.replace("-NoProfile", "-noprofile"),
            // A line of the same form that this launcher does not write.
            windows_hook_script_command(r"$ErrorActionPreference='Stop'; & 'C:\old\ragon.exe' ledger; exit $LASTEXITCODE", false),
        ] {
            assert_eq!(direct_windows_hook(&other), None, "{other}");
        }
    }

    #[test]
    fn windows_powershell_is_sent_to_a_folder_whose_name_it_reads_as_a_pattern() {
        const SHELL: &str = r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\PowerShell.exe";
        let line = |shell: &str, folder: &str| windows_hook_line_in(shell, "findstr deny answer", Path::new(folder));
        for (folder, quoted) in [
            (r"C:\w\b [x]", r"'C:\w\b [x]'"),
            (r"C:\w\b's ü & [x]", r"'C:\w\b''s ü & [x]'"),
            (r"C:\w\‘ä’ $x; [x]", r"'C:\w\‘‘ä’’ $x; [x]'"),
            (r"C:\w\a`b", r"'C:\w\a`b'"),
            (r"\\server\share\[x]", r"'\\server\share\[x]'"),
        ] {
            let expected = format!("Set-Location -LiteralPath {quoted}; $ragon = 'findstr deny answer'{WINDOWS_USER_HOOK}");
            assert_eq!(line(SHELL, folder), Some(expected.clone()));
            assert_eq!(line("powershell", folder), Some(expected));
            for other in ["", "cmd.exe", r"C:\Program Files\PowerShell\7\pwsh.exe", "/bin/sh"] {
                assert_eq!(line(other, folder), None, "{other}");
            }
        }
        let quoted = windows_hook_line_in(SHELL, "'it''s ’'", Path::new(r"C:\w\[x]")).unwrap();
        assert!(quoted.contains("; $ragon = '''it''''s ’’'''; $ragon = $("), "{quoted}");
        // A folder that PowerShell finds by itself: the user's line goes there as it was written.
        assert_eq!(line(SHELL, r"C:\w\b's ü & (x)"), None);
        // Our own lines are found by their whole text.
        let ours = windows_hook_command(Path::new(r"C:\bin\ragon.exe"), "ledger");
        assert_eq!(windows_hook_line_in(SHELL, &ours, Path::new(r"C:\w\[x]")), None);
    }

    /// Hooks that put the event in `$input` themselves (ragon-tracker#1546).
    const ASSIGNS_INPUT: [&str; 5] = [
        "$input = [Console]::In.ReadToEnd(); $input.Trim()",
        "using namespace System.IO\n${INPUT}=[Console]::In.ReadToEnd(); $input.Trim()",
        "if ($true) { $input = [Console]::In.ReadToEnd() | ConvertFrom-Json }; if ($input.tool -eq 1) { '{\"tool\": 1}' }",
        "$input = $input | ConvertFrom-Json; if ($input.tool -eq 1) { '{\"tool\": 1}' }",
        // It counts on names nobody has set (ragon-tracker#1803).
        "$input = [Console]::In.ReadToEnd(); if (!$first -and !$isInput) { $input.Trim() }",
    ];

    #[test]
    fn the_wrapper_sets_no_variable_of_a_users_hook() {
        let mut depth = 0;
        for (at, sign) in WINDOWS_USER_HOOK.match_indices(['{', '}', '$']) {
            match sign {
                "{" => depth += 1,
                "}" => depth -= 1,
                _ => {
                    let set = WINDOWS_USER_HOOK[at + 1..].split_once(" = ").map_or("", |(name, _)| name);
                    let name = set.chars().all(|c| c.is_ascii_alphanumeric());
                    assert!(depth > 0 || !name || matches!(set, "" | "ragon"), "${set}");
                }
            }
        }
    }

    #[test]
    fn a_hook_that_assigns_input_is_wrapped_in_every_folder() {
        let folder = Path::new(r"C:\w\plain");
        for shell in ["powershell.exe", r"C:\Program Files\PowerShell\7\pwsh.exe", "pwsh"] {
            for line in ASSIGNS_INPUT {
                let sent = windows_hook_line_in(shell, line, folder).unwrap();
                assert!(sent.starts_with("$ragon = '") && sent.ends_with(WINDOWS_USER_HOOK), "{sent}");
            }
            for line in ["$input | findstr tool", "$x = $input", "$input_text = 1", "input = 1", "'ü$input'", "$input.tool -eq 1"] {
                assert_eq!(windows_hook_line_in(shell, line, folder), None, "{line}");
            }
        }
        assert_eq!(windows_hook_line_in("cmd.exe", ASSIGNS_INPUT[0], folder), None);
        // PowerShell 7 starts in the right folder, whatever its name is.
        let sent = windows_hook_line_in("pwsh.exe", ASSIGNS_INPUT[0], Path::new(r"C:\w\[x]")).unwrap();
        assert!(!sent.contains("Set-Location"), "{sent}");
    }

    /// Runs `line` as Codex's hook runner does; its exit code, output and error text.
    #[cfg(windows)]
    fn run_powershell(shell: &str, line: &str, folder: &Path) -> (Option<i32>, String, String) {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new(shell)
            .args(["-NoProfile", "-Command", line])
            .current_dir(folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A hook that reads nothing may be gone before its input is written.
        let _ = child.stdin.take().unwrap().write_all(b"{\"tool\": 1}\n");
        let output = child.wait_with_output().unwrap();
        // On a UTF-8 console (code page 65001) PowerShell itself puts a byte-order mark before what it
        // pipes into a program.
        let text = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            text.trim_start_matches('\u{feff}').trim().to_string()
        };
        (output.status.code(), text(&output.stdout), text(&output.stderr))
    }

    #[cfg(windows)]
    #[test]
    fn a_users_windows_hook_that_assigns_input_gets_the_event() {
        let root = tempfile::tempdir().unwrap();
        for folder in ["plain", "b's [x]"].map(|name| root.path().join(name)) {
            std::fs::create_dir(&folder).unwrap();
            for shell in ["powershell.exe", "pwsh.exe"] {
                if shell == "pwsh.exe" && std::process::Command::new(shell).arg("-Version").output().is_err() {
                    continue; // PowerShell 7 is not part of Windows.
                }
                for line in ASSIGNS_INPUT {
                    let sent = windows_hook_line_in(shell, line, &folder).unwrap_or(line.to_string());
                    let (code, printed, error) = run_powershell(shell, &sent, &folder);
                    assert_eq!((code, printed.as_str()), (Some(0), "{\"tool\": 1}"), "{shell}: {line}: {error}");
                }
            }
        }
    }

    /// A user's hook in a folder with brackets in its name prints and ends as the same hook does in
    /// a plain folder, under the real Windows PowerShell.
    #[cfg(windows)]
    #[test]
    fn a_users_windows_hook_keeps_its_output_and_exit_code_in_a_folder_with_brackets() {
        let root = tempfile::tempdir().unwrap();
        let (plain, brackets) = (root.path().join("plain"), root.path().join("b's [x]"));
        for folder in [&plain, &brackets] {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("answer"), "deny\r\n").unwrap();
        }
        for (line, code, printed) in [
            ("findstr deny answer", 0, "deny"),
            ("using namespace System.IO; [Path]::GetFileName('a/b'); Get-Content answer", 0, "b\r\ndeny"),
            ("# note\nusing namespace System.IO\nfindstr absent answer", 1, ""),
            ("using namespace System.IO; [Console]::Error.WriteLine('no'); exit 2", 2, ""),
            ("param($a) 'ok' # note", 0, "ok"),
            ("begin { 'first' } end { 'last' }", 0, "first\r\nlast"),
            ("cmd /c exit 3", 1, ""),
            ("cmd /c exit 3; 'ok'", 0, "ok"),
            ("cmd /c exit 2; exit $LASTEXITCODE", 2, ""),
            ("Get-Item absent", 1, ""),
            ("'a'; throw 'x'", 1, "a"),
            ("'it''s", 1, ""),
            ("$input | findstr tool", 0, "{\"tool\": 1}"),
            ("$inputText = [Console]::In.ReadToEnd(); $inputText", 0, "{\"tool\": 1}"),
            ("function f { $input }; [Console]::ReadLine() | f", 0, "{\"tool\": 1}"),
            ("$input | findstr tool; [IO.File]::ReadAllText($PWD.ProviderPath + '\\answer')", 0, "{\"tool\": 1}\r\ndeny"),
            ("[Console]::In.ReadToEnd() # not $input", 0, "{\"tool\": 1}"),
            ("1 | % { $input }; [Console]::In.ReadToEnd()", 0, "1\r\n{\"tool\": 1}"),
            ("findstr tool", 0, "{\"tool\": 1}"),
        ] {
            let sent = windows_hook_line_in("powershell.exe", line, &brackets).unwrap();
            let (own, ours) = (run_powershell("powershell.exe", line, &plain), run_powershell("powershell.exe", &sent, &brackets));
            for (status, stdout, stderr) in [&own, &ours] {
                assert_eq!((*status, stdout.as_str()), (Some(code), printed), "{line}: {stderr}");
            }
            assert_eq!(own.2.is_empty(), ours.2.is_empty(), "{line}: {}: {}", own.2, ours.2);
        }
    }

    #[test]
    fn posix_program_quoting_is_unchanged() {
        assert_eq!(quote_program("/opt/ragon/bin/ragon"), "/opt/ragon/bin/ragon");
        assert_eq!(quote_program("/home/o'b/ragon"), r"'/home/o'\''b/ragon'");
    }
}
