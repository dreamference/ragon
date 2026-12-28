//! `ragon claude`: starts the user's own Claude Code against this machine's node, for one session
//! (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §9: CL-32, CL-35, CL-36, CL-51).
//!
//! Off until `claude_api = true` under `[features]` in the user's `config.toml`: until then the
//! launcher does not know the word, and `ragon claude` is a session with that prompt, as before.
//!
//! What the session gets is the node's address, a key of the signed-in user, the node's CA, the
//! node's model for every model name, and the switches that keep it from asking the vendor
//! anything. It goes into the environment of that one process, and again into a settings file of
//! Ragon's own that `--settings` names, because Claude Code lets the `env` of a user's settings
//! file win over the environment. No file of Claude Code's is written, except by a bare
//! `ragon claude --settings`, which shows the change and asks first.

use std::ffi::OsString;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde_json::{Map, Value, json};

use crate::auth;
use crate::auth::commands::{ClaudeModel, Primary, Probe, create_secret_file};

/// The switch, shared with the node (`NodeSettings.claude_api`).
const SWITCH: &str = "claude_api";

/// Ragon's folder for this command under its own home: one settings file per primary, which also
/// holds the key, and the answer to the install question.
const FOLDER: &str = "claude-code";
const NO_INSTALL: &str = "install-declined";
/// How many names a key may take before giving up: the first one may be held by another account
/// folder of this machine.
const KEY_NAMES: u32 = 9;
/// The longest key name the accounts service takes (`KEY_NAME`).
const KEY_NAME_MAX: usize = 64;
const TOKEN: &str = "ANTHROPIC_AUTH_TOKEN";
const BASE_URL: &str = "ANTHROPIC_BASE_URL";

/// Variables that would send the session elsewhere, or hand the node a credential that is not its
/// own. Remove them from the child process and clear them in both settings files.
const REMOVED: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
    "CLAUDE_CODE_USE_MANTLE",
    // With it set the client ignores the address and the key it is given.
    "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
];

#[cfg(not(windows))]
const INSTALLER: (&str, &[&str]) = ("bash", &["-c", "set -o pipefail; curl -fsSL https://claude.ai/install.sh | bash"]);
#[cfg(windows)]
const INSTALLER: (&str, &[&str]) =
    ("powershell.exe", &["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "irm https://claude.ai/install.ps1 | iex"]);
const BY_HAND: &str = if cfg!(windows) {
    "To install it by hand, run this in PowerShell: irm https://claude.ai/install.ps1 | iex"
} else {
    "To install it by hand, run: curl -fsSL https://claude.ai/install.sh | bash"
};

/// Whether this user turned the command on.
#[must_use]
pub fn on() -> bool {
    auth::user_feature(SWITCH)
}

/// The shell `--env` writes for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shell {
    Posix,
    PowerShell,
}

/// What the words after `ragon claude` ask for. Only a bare `--env` and a bare `--settings` are
/// Ragon's; Claude Code's own `--settings` takes a value, so the two cannot be confused.
#[derive(Debug, PartialEq, Eq)]
enum Request {
    Session,
    Env(Shell),
    Settings,
}

fn request(args: &[String]) -> Request {
    let own = if cfg!(windows) { Shell::PowerShell } else { Shell::Posix };
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--env"] => Request::Env(own),
        ["--env", "sh"] => Request::Env(Shell::Posix),
        ["--env", "powershell"] => Request::Env(Shell::PowerShell),
        ["--settings"] => Request::Settings,
        _ => Request::Session,
    }
}

/// `ragon claude …`: the process's exit code. On Unix a started session replaces this process.
pub async fn run_cli(args: &[String]) -> i32 {
    finish_cli(request(args), run(args).await, &mut std::io::stdout(), &mut std::io::stderr())
}

fn finish_cli(asked: Request, outcome: anyhow::Result<i32>, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match outcome {
        Ok(code) => code,
        Err(error) => {
            if let Request::Env(shell) = asked {
                let _ = write!(out, "{}", shell_failure(shell));
                let _ = out.flush();
            }
            let _ = writeln!(err, "ragon claude: {error:#}");
            1
        }
    }
}

async fn run(args: &[String]) -> anyhow::Result<i32> {
    let asked = request(args);
    if asked == Request::Session
        && args.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--settings" || arg.starts_with("--settings="))
    {
        bail!("remove the session's --settings option so Ragon can apply the node's settings");
    }
    let home = codex_utils_home_dir::find_codex_home().context("could not resolve CODEX_HOME")?.as_path().to_path_buf();
    // Before the node is asked: without the client there is nothing to start.
    let program = match asked {
        Request::Session => match installed_or_offered(&home)? {
            Some(program) => Some(program),
            None => return Ok(1),
        },
        _ => None,
    };
    let host = match asked {
        Request::Session => crate::node::session_host(false, false).await?,
        _ => crate::node::resolve_host(false).await?,
    };
    let node = auth::commands::connect(&host, &home).await?;
    let (env, name) = settings_of(&node, &home).await?;
    match asked {
        Request::Env(shell) => {
            let lines = env_lines_for_user(&env, shell, user_settings(), &mut std::io::stderr())?;
            print!("{lines}");
            Ok(0)
        }
        Request::Settings => {
            let mut input = std::io::stdin().lock();
            write_user_settings(&user_settings()?, &env, std::io::stdin().is_terminal(), &mut input, &mut std::io::stdout())
        }
        Request::Session => {
            let file = settings_file(&home, &node);
            eprintln!("{}", first_line(&node.node_name(), &name));
            start(&program.context("Claude Code was not found")?, args, &env, &file, &node.gate)
        }
    }
}

/// What §0.1 of the spec says, in one line.
fn first_line(node: &str, model: &str) -> String {
    format!(
        "Claude Code on {node}: the answers come from the node's own model ({model}), not from Claude, so their quality and speed are the node's."
    )
}

/// The settings of a session with this node, and its model's name. Creates the key on first use.
async fn settings_of(node: &Primary, home: &Path) -> anyhow::Result<(Vec<(&'static str, String)>, String)> {
    let file = settings_file(home, node);
    if auth::plain_to_another_machine(&node.gate) {
        bail!("{}", auth::commands::https_only_line(&node.primary_name(), &node.gate));
    }
    let given = std::env::var("RAGON_API_KEY").ok().map(|key| key.trim().to_string()).filter(|key| !key.is_empty());
    let own = given.or_else(|| node.stored_key());
    let found = match own.clone().or_else(|| saved_key(&file)) {
        Some(key) => match node.claude_model(&key).await? {
            // Made by an earlier run and revoked since.
            Probe::Refused if own.is_none() => None,
            other => Some((key, expect_model(other, node)?)),
        },
        None => None,
    };
    let (key, model) = match found {
        Some(found) => found,
        None => new_key(node).await?,
    };
    let env = session_env(&node.gate, &key, node.ca_file().as_deref(), &model);
    save_settings(&file, &env)?;
    Ok((env, model.id))
}

fn expect_model(probe: Probe, node: &Primary) -> anyhow::Result<ClaudeModel> {
    let name = node.node_name();
    match probe {
        Probe::Model(model) => Ok(model),
        Probe::Refused => bail!("{name} does not accept this machine's key. Run `ragon login`, then try again."),
        Probe::NotServed => bail!(
            "{name} does not serve Claude's API. On that node, set `{SWITCH} = true` under `[features]` in ~/.config/dreamference/config.toml, then run `ragon-admin server stop` and `ragon-admin server start`."
        ),
        Probe::Failed(reason) => bail!("{name} did not list its model: {reason}"),
    }
}

/// A key of the signed-in user, named after this machine, and the model it may use.
async fn new_key(node: &Primary) -> anyhow::Result<(String, ClaudeModel)> {
    if !node.info.as_ref().is_some_and(|info| info.accounts) {
        bail!(
            "{} has its accounts turned off, and it serves Claude's API only with an account's key. On that node, set `enabled = true` under `[accounts]` in ~/.config/dreamference/config.toml.",
            node.node_name()
        );
    }
    // A node that does not serve the API gets no key: a signed-in user's own token asks first.
    let own = node.session_token().await.context("Run `ragon login`, then try again")?;
    let model = expect_model(node.claude_model(&own).await?, node)?;
    let name = key_name(&auth::commands::machine_name());
    for number in 1..=KEY_NAMES {
        let name = if number == 1 { name.clone() } else { format!("{name}-{number}") };
        if let Some(key) = node.new_key(&name).await? {
            return Ok((key, model));
        }
    }
    bail!("{} already has {KEY_NAMES} keys named `{name}`. Remove one with `/apikey` in a session, then try again.", node.primary_name())
}

/// `claude-code-<machine>`, with what a key name may not hold replaced.
fn key_name(machine: &str) -> String {
    let machine: String =
        machine.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' }).collect();
    // Room for the `-9` of a second try.
    format!("claude-code-{machine}").chars().take(KEY_NAME_MAX - 2).collect()
}

/// The whole block of §9.1.
fn session_env(gate: &str, key: &str, ca: Option<&Path>, model: &ClaudeModel) -> Vec<(&'static str, String)> {
    let mut env = vec![(BASE_URL, crate::reachable_gate(gate).trim_end_matches('/').to_string()), (TOKEN, key.to_string())];
    for name in [
        "ANTHROPIC_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL",
    ] {
        env.push((name, model.id.clone()));
    }
    // The client does not know this model: without these it assumes a window of its own choosing and
    // keeps 32000 tokens free for an answer, half of a small node's window.
    if let Some(window) = model.window {
        env.push(("CLAUDE_CODE_MAX_CONTEXT_TOKENS", window.to_string()));
        env.push(("CLAUDE_CODE_MAX_OUTPUT_TOKENS", (window / 4).clamp(1, 32_000).to_string()));
    }
    // A long prompt is read at the node's speed: ten minutes, the client's own default, cut it off.
    env.push(("API_TIMEOUT_MS", "3600000".to_string()));
    env.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".to_string()));
    env.push(("CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL", "1".to_string()));
    if let Some(ca) = ca {
        env.push(("NODE_EXTRA_CA_CERTS", ca.to_string_lossy().into_owned()));
    }
    env
}

// -- Ragon's own settings file ---------------------------------------------------------------------

fn settings_file(home: &Path, node: &Primary) -> PathBuf {
    let safe: String =
        node.primary_id().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    home.join(FOLDER).join(format!("{safe}.json"))
}

fn saved_key(file: &Path) -> Option<String> {
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    doc["env"][TOKEN].as_str().filter(|key| !key.is_empty()).map(str::to_string)
}

/// Claude Code's fetch tool asks the vendor about a domain first unless a settings file says no.
fn save_settings(file: &Path, env: &[(&str, String)]) -> anyhow::Result<()> {
    let doc = json!({ "env": block(env), "skipWebFetchPreflight": true });
    write_secret(file, &format!("{}\n", serde_json::to_string_pretty(&doc)?))
}

fn block(env: &[(&str, String)]) -> Map<String, Value> {
    env.iter()
        .map(|(name, value)| ((*name).to_string(), Value::String(value.clone())))
        .chain(REMOVED.iter().map(|name| (name.to_string(), Value::String(String::new()))))
        .collect()
}

/// Replaces FILE by one only this user can read; the old one stays until the new one is whole.
fn write_secret(file: &Path, text: &str) -> anyhow::Result<()> {
    let folder = file.parent().context("no folder")?;
    std::fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    let fresh = folder.join(format!(".{}.{}", std::process::id(), file.file_name().unwrap_or_default().to_string_lossy()));
    let _ = std::fs::remove_file(&fresh);
    let written = create_secret_file(&fresh)
        .and_then(|mut out| out.write_all(text.as_bytes()).and_then(|()| out.sync_all()))
        .and_then(|()| std::fs::rename(&fresh, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    written.with_context(|| format!("could not write {}", file.display()))
}

// -- the session -----------------------------------------------------------------------------------

/// Ragon supplies the settings file first, then passes through the session arguments.
fn session_args(args: &[String], file: &Path) -> Vec<OsString> {
    let mut all = vec![OsString::from("--settings"), file.as_os_str().to_os_string()];
    all.extend(args.iter().map(OsString::from));
    all
}

fn start(program: &Path, args: &[String], env: &[(&'static str, String)], file: &Path, gate: &str) -> anyhow::Result<i32> {
    let failed = |error: std::io::Error| anyhow::anyhow!("could not start {}: {error}", program.display());
    let mut command = ragon_safegit::programs::given(program).map_err(failed)?;
    command.args(session_args(args, file));
    for name in REMOVED {
        command.env_remove(name);
    }
    command.envs(env.iter().map(|(name, value)| (name, value)));
    // Its commands (ragon-search and the like) use the primary this session went to.
    command.envs(crate::node::session_env());
    // The node is never asked through a proxy (proxy.rs).
    let now = |name: &str| std::env::var(name).ok();
    let direct = crate::proxy::merged(now("NO_PROXY").as_deref(), now("no_proxy").as_deref(), &[gate.to_string()]);
    command.env("NO_PROXY", &direct).env("no_proxy", &direct);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(failed(command.into_program().map_err(failed)?.exec()))
    }
    #[cfg(not(unix))]
    {
        // Ctrl-C reaches the client, which shares this console; its exit code is the answer.
        Ok(command.status().map_err(failed)?.code().unwrap_or(1))
    }
}

// -- `--env` ---------------------------------------------------------------------------------------

/// The settings as lines a shell reads. SDK apps in Python take the CA from `SSL_CERT_FILE`.
fn shell_lines(env: &[(&'static str, String)], shell: Shell) -> String {
    let ca = env.iter().find(|(name, _)| *name == "NODE_EXTRA_CA_CERTS").map(|(_, value)| ("SSL_CERT_FILE", value.clone()));
    let mut lines = String::new();
    for name in REMOVED {
        lines.push_str(&match shell {
            Shell::Posix => format!("unset {name}\n"),
            Shell::PowerShell => format!("Remove-Item Env:{name} -ErrorAction SilentlyContinue\n"),
        });
    }
    for (name, value) in env.iter().cloned().chain(ca) {
        lines.push_str(&match shell {
            Shell::Posix => format!("export {name}='{}'\n", value.replace('\'', r"'\''")),
            Shell::PowerShell => format!("$env:{name} = '{}'\n", value.replace('\'', "''")),
        });
    }
    lines
}

/// A command the shell fails on when `eval "$(ragon claude --env)"` or `Invoke-Expression`
/// ignores `ragon`'s exit status, without closing an interactive shell.
fn shell_failure(shell: Shell) -> &'static str {
    match shell {
        Shell::Posix => "false\n",
        Shell::PowerShell => "throw 'ragon claude --env failed'\n",
    }
}

fn env_lines_for_user(
    env: &[(&'static str, String)],
    shell: Shell,
    user_file: anyhow::Result<PathBuf>,
    err: &mut dyn Write,
) -> anyhow::Result<String> {
    // The client applies its settings file over the shell, so the lines cannot keep it to the
    // node: return no exports, and fail both the command and any shell evaluating its output.
    let address = env.iter().find(|(name, _)| *name == BASE_URL).map_or("", |(_, value)| value.as_str());
    let token = env.iter().find(|(name, _)| *name == TOKEN).map_or("", |(_, value)| value.as_str());
    match user_file.and_then(|file| Ok((user_provider_settings(&file, address, token)?, file))) {
        Ok((names, file)) if !names.is_empty() => bail!(
            "Claude Code's user settings ({}) set {}, which overrides these shell exports, so the client could reach another provider or send another token to the node. No exports were printed. Start it with `ragon claude`, or take the setting out of that file.",
            file.display(),
            names.join(", ")
        ),
        Err(_) => {
            let _ = writeln!(
                err,
                "Could not check Claude Code's user settings for provider overrides. Use `ragon claude --settings` to inspect and update that file."
            );
        }
        Ok(_) => {}
    }
    Ok(shell_lines(env, shell))
}

/// Whether the client reads VALUE, in a settings file's `env`, as a switch that is on. Measured with
/// 2.1.355 and 2.1.357: `1`, `true`, `yes` and `on` in any case, trimmed; every other value is off.
fn switched_on(value: &Value) -> bool {
    let text = value.as_str().map_or_else(|| value.to_string(), str::to_string);
    matches!(text.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// The names, never the values, of what FILE sets over a session with the node at ADDRESS using
/// NODE_TOKEN. Empty strings are how Ragon clears credentials, and a switch that is off chooses
/// nothing; an address or auth token other than this node's, empty too, overrides the exports.
fn user_provider_settings(file: &Path, address: &str, node_token: &str) -> anyhow::Result<Vec<&'static str>> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    // Some Windows editors write a byte order mark, which the client reads past.
    let doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    let doc = doc.as_object().context("settings must be an object")?;
    let Some(env) = doc.get("env") else { return Ok(Vec::new()) };
    let env = env.as_object().context("settings env must be an object")?;
    let elsewhere = env.get(BASE_URL).is_some_and(|value| value.as_str().map(|value| value.trim_end_matches('/')) != Some(address));
    let other_token = env.get(TOKEN).is_some_and(|value| node_token.is_empty() || value.as_str() != Some(node_token));
    Ok(REMOVED
        .iter()
        .copied()
        .filter(|name| {
            let switch = name.starts_with("CLAUDE_CODE_USE_") || *name == "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST";
            env.get(*name).is_some_and(|value| if switch { switched_on(value) } else { value.as_str() != Some("") })
        })
        .chain(elsewhere.then_some(BASE_URL))
        .chain(other_token.then_some(TOKEN))
        .collect())
}

// -- `--settings` ----------------------------------------------------------------------------------

/// Claude Code's user settings file.
fn user_settings() -> anyhow::Result<PathBuf> {
    let folder = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        Some(folder) => PathBuf::from(folder),
        None => ragon_node_locator::home_dir().context("could not resolve HOME")?.join(".claude"),
    };
    Ok(folder.join("settings.json"))
}

/// Shows what changes in the file's `env`, asks, and writes that block only.
fn write_user_settings(
    file: &Path,
    env: &[(&'static str, String)],
    terminal: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> anyhow::Result<i32> {
    // A linked settings file stays a link.
    let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let mut doc: Value = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not JSON; nothing was changed", file.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(error) => return Err(error).with_context(|| format!("could not read {}", file.display())),
    };
    let old = match doc.as_object().map(|doc| doc.get("env")) {
        Some(None) => Map::new(),
        Some(Some(Value::Object(old))) => old.clone(),
        _ => bail!("{} has no `env` block of names and values; nothing was changed", file.display()),
    };
    let managed = block(env);
    let changed: Vec<_> = managed.iter().filter(|(name, value)| old.get(*name) != Some(*value)).collect();
    if changed.is_empty() {
        writeln!(out, "{} already points Claude Code at this node.", file.display())?;
        return Ok(0);
    }
    writeln!(out, "This changes the `env` block of {}, and nothing else:", file.display())?;
    for (name, value) in changed {
        let cleared = REMOVED.contains(&name.as_str());
        let shown = |value: &Value| {
            if name == TOKEN {
                "(a key)".to_string()
            } else if cleared {
                if value.as_str() == Some("") { "(cleared)" } else { "(set)" }.to_string()
            } else {
                value.as_str().map_or_else(|| value.to_string(), str::to_string)
            }
        };
        match old.get(name) {
            Some(old) => writeln!(out, "  {name}: {} -> {}", shown(old), shown(value))?,
            None => writeln!(out, "  {name}: {}", shown(value))?,
        }
    }
    writeln!(out, "Every Claude Code session of yours then uses this node, until you take the lines out again.")?;
    if !terminal {
        bail!("run this in a terminal to agree to the change; nothing was changed");
    }
    if !agreed("Write it? [y/N] ", input, out)? {
        writeln!(out, "Nothing was changed.")?;
        return Ok(1);
    }
    let mut merged = old;
    merged.extend(managed);
    doc["env"] = Value::Object(merged);
    write_secret(&file, &format!("{}\n", serde_json::to_string_pretty(&doc)?))?;
    writeln!(out, "Written.")?;
    Ok(0)
}

fn agreed(question: &str, input: &mut dyn BufRead, out: &mut dyn Write) -> anyhow::Result<bool> {
    write!(out, "{question}")?;
    out.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}

// -- finding and installing the client -------------------------------------------------------------

/// Claude Code on PATH, else where its installer puts it.
fn find(path: Option<&std::ffi::OsStr>, home: Option<&Path>) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    ragon_safegit::programs::folders(path)
        .into_iter()
        .chain(home.map(|home| home.join(".local/bin")))
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        .find(|file| ragon_safegit::programs::runnable(file))
}

fn found() -> Option<PathBuf> {
    find(std::env::var_os("PATH").as_deref(), ragon_node_locator::home_dir().as_deref())
}

fn installed_or_offered(home: &Path) -> anyhow::Result<Option<PathBuf>> {
    if let Some(program) = found() {
        return Ok(Some(program));
    }
    let airgapped = ragon_airgapped::resolve_for_command();
    let closed = (airgapped.level == ragon_airgapped::Level::On).then(|| airgapped.source.label());
    let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    let mut input = std::io::stdin().lock();
    let wanted = install_wanted(&home.join(FOLDER).join(NO_INSTALL), closed.as_deref(), terminal, &mut input, &mut std::io::stderr())?;
    if !wanted {
        return Ok(None);
    }
    let status = ragon_safegit::programs::start(INSTALLER.0).args(INSTALLER.1).status().context("could not start the installer")?;
    if !status.success() {
        bail!("the installer failed. {BY_HAND}");
    }
    Ok(Some(found().with_context(|| format!("the installer ended, but `claude` is not where it is expected. {BY_HAND}"))?))
}

/// Asks once whether to install; a no is kept in MARK, so the question does not come again.
/// CLOSED is where an air-gap level of `on` comes from: then nothing is offered.
fn install_wanted(mark: &Path, closed: Option<&str>, terminal: bool, input: &mut dyn BufRead, out: &mut dyn Write) -> anyhow::Result<bool> {
    if let Some(source) = closed {
        writeln!(
            out,
            "Claude Code is not installed. Ragon does not offer to install it now: that downloads from Anthropic, and airgapped is on ({source})."
        )?;
        return Ok(false);
    }
    if !terminal || mark.exists() {
        writeln!(out, "Claude Code is not installed. {BY_HAND}")?;
        return Ok(false);
    }
    let question = "Claude Code is not installed. Install it with Anthropic's official installer? It downloads from Anthropic. [y/N] ";
    if agreed(question, input, out)? {
        return Ok(true);
    }
    write_secret(mark, "")?;
    writeln!(out, "{BY_HAND}")?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use crate::test_tls_gate::TlsGate;
    use super::*;
    use std::io::Cursor;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const MODEL: &str = "org/model";

    fn words(all: &[&str]) -> Vec<String> {
        all.iter().map(ToString::to_string).collect()
    }

    fn model(window: Option<u64>) -> ClaudeModel {
        ClaudeModel { id: MODEL.into(), window }
    }

    fn env() -> Vec<(&'static str, String)> {
        session_env("http://127.0.0.1:8000/", "sk-ragon-it's", Some(Path::new("/pins/ca.pem")), &model(Some(65_536)))
    }

    fn value(env: &[(&'static str, String)], name: &str) -> Option<String> {
        env.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone())
    }

    #[test]
    fn the_word_is_a_prompt_until_the_user_switches_the_command_on() {
        let config = ragon_airgapped::user_config_file().unwrap();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        for (text, on) in [(None, false), (Some("false"), false), (Some("\"true\""), false), (Some("true"), true)] {
            if let Some(text) = text {
                std::fs::write(&config, format!("[features]\nclaude_api = {text}\n")).unwrap();
            }
            assert_eq!(super::on(), on, "{text:?}");
            assert_eq!(crate::is_launcher_subcommand("claude"), on, "{text:?}");
            assert!(crate::is_launcher_subcommand("node"));
        }
    }

    #[test]
    fn only_a_bare_env_or_settings_is_ragons_own() {
        assert_eq!(request(&words(&["--settings"])), Request::Settings);
        assert_eq!(request(&words(&["--env", "powershell"])), Request::Env(Shell::PowerShell));
        assert_eq!(request(&words(&["--env", "sh"])), Request::Env(Shell::Posix));
        assert!(matches!(request(&words(&["--env"])), Request::Env(_)));
        for session in [&[][..], &["-p", "fix it"], &["--settings", "mine.json"], &["-p", "--env"], &["--help"]] {
            assert_eq!(request(&words(session)), Request::Session, "{session:?}");
        }
    }

    #[test]
    fn a_session_gets_the_node_its_model_and_no_way_to_the_vendor() {
        let env = env();
        assert_eq!(value(&env, "ANTHROPIC_BASE_URL").unwrap(), "http://127.0.0.1:8000");
        for name in ["ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL"] {
            assert_eq!(value(&env, name).unwrap(), MODEL, "{name}");
        }
        assert_eq!(value(&env, "CLAUDE_CODE_MAX_CONTEXT_TOKENS").unwrap(), "65536");
        assert_eq!(value(&env, "CLAUDE_CODE_MAX_OUTPUT_TOKENS").unwrap(), "16384");
        assert_eq!(value(&env, "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC").unwrap(), "1");
        assert_eq!(value(&env, "NODE_EXTRA_CA_CERTS").unwrap(), "/pins/ca.pem");
        let bare = session_env("http://127.0.0.1:8000", "k", None, &model(None));
        assert!(value(&bare, "NODE_EXTRA_CA_CERTS").is_none() && value(&bare, "CLAUDE_CODE_MAX_CONTEXT_TOKENS").is_none());
    }

    #[test]
    fn the_users_arguments_follow_the_node_settings_unchanged() {
        let file = Path::new("/r/primary.json");
        let line = |all: &[&str]| session_args(&words(all), file).into_iter().map(|arg| arg.into_string().unwrap()).collect::<Vec<_>>();
        assert_eq!(line(&["-p", "fix it", "--verbose"]), ["--settings", "/r/primary.json", "-p", "fix it", "--verbose"]);
        assert_eq!(line(&["-p", "--", "--settings"]), ["--settings", "/r/primary.json", "-p", "--", "--settings"]);
    }

    #[test]
    fn env_lines_are_quoted_for_each_shell() {
        let posix = shell_lines(&env(), Shell::Posix);
        assert!(posix.contains("export ANTHROPIC_AUTH_TOKEN='sk-ragon-it'\\''s'\n"), "{posix}");
        assert!(posix.contains("export SSL_CERT_FILE='/pins/ca.pem'\n") && posix.starts_with("unset ANTHROPIC_API_KEY\n"), "{posix}");
        let power = shell_lines(&env(), Shell::PowerShell);
        assert!(power.contains("$env:ANTHROPIC_AUTH_TOKEN = 'sk-ragon-it''s'\n"), "{power}");
        assert!(power.contains("$env:SSL_CERT_FILE = '/pins/ca.pem'\n"), "{power}");
    }

    #[test]
    fn env_lines_unset_each_alternate_provider_variable() {
        let posix = shell_lines(&env(), Shell::Posix);
        let power = shell_lines(&env(), Shell::PowerShell);
        for name in REMOVED {
            assert!(posix.lines().any(|line| line == format!("unset {name}")), "{name}");
            assert!(power.lines().any(|line| line == format!("Remove-Item Env:{name} -ErrorAction SilentlyContinue")), "{name}");
        }
    }

    #[test]
    fn the_user_settings_that_beat_env_lines_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let node = "http://127.0.0.1:8000";
        let key = "sk-ragon-it's";
        let named = |text: &str| {
            std::fs::write(&file, text).unwrap();
            user_provider_settings(&file, node, key).unwrap()
        };
        assert!(named("{}").is_empty());
        assert!(named(r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"","ANTHROPIC_BASE_URL":"http://127.0.0.1:8000/"}}"#).is_empty());
        assert_eq!(named("\u{feff}{\"env\":{\"CLAUDE_CODE_USE_VERTEX\":\"1\"}}"), ["CLAUDE_CODE_USE_VERTEX"]);
        for off in [r#""0""#, r#""false""#, r#""FALSE""#, r#""no""#, r#""off""#, r#"" 0 ""#, r#""2""#, "false", "0", "null"] {
            assert!(named(&format!(r#"{{"env":{{"CLAUDE_CODE_USE_BEDROCK":{off}}}}}"#)).is_empty(), "{off}");
        }
        for on in [r#""1""#, r#""TRUE""#, r#""yes""#, r#"" On ""#, "true", "1"] {
            let text = format!(r#"{{"env":{{"CLAUDE_CODE_USE_BEDROCK":{on}}}}}"#);
            assert_eq!(named(&text), ["CLAUDE_CODE_USE_BEDROCK"], "{on}");
        }
        assert_eq!(named(r#"{"env":{"ANTHROPIC_API_KEY":"0"}}"#), ["ANTHROPIC_API_KEY"]);
        for elsewhere in [r#""http://127.0.0.1:9""#, r#""""#, "null"] {
            assert_eq!(named(&format!(r#"{{"env":{{"ANTHROPIC_BASE_URL":{elsewhere}}}}}"#)), [BASE_URL], "{elsewhere}");
        }
    }

    #[test]
    fn a_user_auth_token_other_than_the_nodes_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let node = "http://127.0.0.1:8000";
        let key = "sk-ragon-it's";
        for token in [r#""sk-other-secret""#, r#""""#, "null", "0"] {
            std::fs::write(&file, format!(r#"{{"env":{{"ANTHROPIC_AUTH_TOKEN":{token}}}}}"#)).unwrap();
            assert_eq!(user_provider_settings(&file, node, key).unwrap(), [TOKEN], "{token}");
        }
        std::fs::write(&file, r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"sk-ragon-it's"}}"#).unwrap();
        assert!(user_provider_settings(&file, node, key).unwrap().is_empty());
        assert_eq!(user_provider_settings(&file, node, "").unwrap(), [TOKEN]);

        std::fs::write(&file, r#"{"env":{"ANTHROPIC_AUTH_TOKEN":"sk-other-secret"}}"#).unwrap();
        let mut err = Vec::new();
        let refused = format!("{:#}", env_lines_for_user(&env(), Shell::Posix, Ok(file), &mut err).unwrap_err());
        assert!(refused.contains(TOKEN) && !refused.contains("sk-other-secret"), "{refused}");
    }

    #[test]
    fn failed_env_requests_print_a_failing_line_for_each_shell() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"1"}}"#).unwrap();
        for (shell, expected) in [
            (Shell::Posix, "false\n"),
            (Shell::PowerShell, "throw 'ragon claude --env failed'\n"),
        ] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let outcome = env_lines_for_user(&env(), shell, Ok(file.clone()), &mut err).map(|lines| {
                write!(out, "{lines}").unwrap();
                0
            });
            let code = finish_cli(Request::Env(shell), outcome, &mut out, &mut err);
            let stdout = String::from_utf8(out).unwrap();
            let stderr = String::from_utf8(err).unwrap();
            assert_eq!((code, stdout.as_str()), (1, expected));
            assert!(stderr.contains("CLAUDE_CODE_USE_BEDROCK") && !stdout.contains("export") && !stdout.contains("$env:"), "{stderr}");
        }
        #[cfg(unix)]
        {
            let ran = std::process::Command::new("/bin/sh")
                .args(["-c", "eval \"$1\" && echo STARTED", "sh", shell_failure(Shell::Posix)])
                .output()
                .unwrap();
            assert!(!ran.status.success() && !String::from_utf8_lossy(&ran.stdout).contains("STARTED"));
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(finish_cli(Request::Session, Err(anyhow::anyhow!("refused")), &mut out, &mut err), 1);
        assert!(out.is_empty());
    }

    #[test]
    fn a_key_name_fits_what_the_accounts_service_takes() {
        assert_eq!(key_name("spark-1.local"), "claude-code-spark-1.local");
        assert_eq!(key_name("Büro PC"), "claude-code-B-ro-PC");
        assert!(format!("{}-{KEY_NAMES}", key_name(&"n".repeat(200))).len() <= KEY_NAME_MAX);
    }

    #[test]
    fn the_client_is_found_on_path_then_where_its_installer_puts_it() {
        let dir = tempfile::tempdir().unwrap();
        let name = if cfg!(windows) { "claude.exe" } else { "claude" };
        let tool = |folder: &str| {
            let file = dir.path().join(folder).join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "x").unwrap();
            #[cfg(unix)]
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            file
        };
        let path = std::env::join_paths([PathBuf::from("bin"), dir.path().join("bin")]).unwrap();
        assert_eq!(find(Some(&path), Some(dir.path())), None);
        let home = tool(".local/bin");
        assert_eq!(find(Some(&path), Some(dir.path())), Some(home));
        let first = tool("bin");
        assert_eq!(find(Some(&path), Some(dir.path())), Some(first));
    }

    fn offer(mark: &Path, closed: Option<&str>, terminal: bool, answer: &str) -> (bool, String) {
        let mut out = Vec::new();
        let wanted = install_wanted(mark, closed, terminal, &mut Cursor::new(answer), &mut out).unwrap();
        (wanted, String::from_utf8(out).unwrap())
    }

    #[test]
    fn the_install_is_asked_once_and_never_while_airgapped() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("claude-code/declined");
        let (wanted, said) = offer(&mark, Some("this session"), true, "y\n");
        assert!(!wanted && said.contains("airgapped is on (this session)") && !said.contains("[y/N]"), "{said}");
        let (wanted, said) = offer(&mark, None, false, "y\n");
        assert!(!wanted && said.contains(BY_HAND) && !said.contains("[y/N]"), "{said}");
        assert_eq!(offer(&mark, None, true, "yes\n"), (true, offer(&mark, None, true, "y\n").1));
        let (wanted, said) = offer(&mark, None, true, "\n");
        assert!(!wanted && said.contains("[y/N]") && said.contains(BY_HAND), "{said}");
        let (wanted, said) = offer(&mark, None, true, "y\n");
        assert!(!wanted && said.contains(BY_HAND) && !said.contains("[y/N]"), "the answer is remembered: {said}");
    }

    fn settle(file: &Path, terminal: bool, answer: &str) -> (anyhow::Result<i32>, String) {
        let mut out = Vec::new();
        let code = write_user_settings(file, &env(), terminal, &mut Cursor::new(answer), &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    #[test]
    fn session_settings_clear_every_alternate_provider_variable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.json");
        save_settings(&file, &env()).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        for name in REMOVED {
            assert_eq!(doc["env"][*name], "", "{name}");
        }
    }

    #[test]
    fn user_settings_preview_and_clear_provider_variables_without_disclosing_values() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let before = json!({"env": Map::from_iter(REMOVED.iter().map(|name| (name.to_string(), json!("fixture-value"))))});
        std::fs::write(&file, before.to_string()).unwrap();

        let (code, said) = settle(&file, true, "n\n");
        assert_eq!(code.unwrap(), 1);
        assert!(!said.contains("fixture-value"));
        for name in REMOVED {
            assert!(said.contains(&format!("{name}: (set) -> (cleared)")), "{name}");
        }
        let unchanged: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(unchanged, before);

        assert_eq!(settle(&file, true, "y\n").0.unwrap(), 0);
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        for name in REMOVED {
            assert_eq!(doc["env"][*name], "", "{name}");
        }
        assert!(settle(&file, true, "").1.contains("already points"));
    }

    #[test]
    fn the_users_settings_file_changes_only_after_a_yes_and_only_in_env() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let before = r#"{"permissions":{"allow":["Bash(ls)"]},"env":{"MINE":"1","ANTHROPIC_MODEL":"other","ANTHROPIC_AUTH_TOKEN":"old-secret"}}"#;
        std::fs::write(&file, before).unwrap();
        let (code, said) = settle(&file, true, "\n");
        assert_eq!(code.unwrap(), 1);
        assert!(said.contains("ANTHROPIC_MODEL: other -> org/model") && said.contains("ANTHROPIC_AUTH_TOKEN: (a key) -> (a key)"), "{said}");
        assert!(!said.contains("sk-ragon") && !said.contains("old-secret"), "{said}");
        assert!(settle(&file, false, "y\n").0.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

        assert_eq!(settle(&file, true, "y\n").0.unwrap(), 0);
        let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["env"]["MINE"], "1");
        for (name, value) in env() {
            assert_eq!(doc["env"][name], value, "{name}");
        }
        doc.as_object_mut().unwrap().remove("env");
        assert_eq!(doc, json!({"permissions": {"allow": ["Bash(ls)"]}}));
        assert!(settle(&file, true, "").1.contains("already points"));

        for broken in ["{", "[]", r#"{"env":"x"}"#] {
            std::fs::write(&file, broken).unwrap();
            assert!(settle(&file, true, "y\n").0.is_err(), "{broken}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        }
    }

    #[test]
    #[cfg(unix)]
    fn what_holds_the_key_is_readable_by_its_owner_only_and_a_link_stays_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("dotfiles.json"), dir.path().join("settings.json"));
        std::fs::write(&real, "{}").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(settle(&link, true, "y\n").0.unwrap(), 0);
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let own = dir.path().join("claude-code/p.json");
        save_settings(&own, &env()).unwrap();
        for file in [&real, &own] {
            assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600, "{}", file.display());
        }
        assert_eq!(saved_key(&own).unwrap(), "sk-ragon-it's");
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&own).unwrap()).unwrap();
        assert_eq!(doc["skipWebFetchPreflight"], true);
    }

    async fn gate(accounts: bool, served: bool) -> MockServer {
        let server = MockServer::start().await;
        let info = json!({"node_id": "p1", "node_name": "box", "primary_id": "p1", "primary_name": "box", "accounts": accounts, "follows": null});
        Mock::given(path("/ragon/v1/info")).respond_with(ResponseTemplate::new(200).set_body_json(info)).mount(&server).await;
        let entry = if served { json!({"type": "model", "id": MODEL, "max_input_tokens": 65_536}) } else { json!({"object": "model", "id": MODEL}) };
        // As the node does it: the model for any key, a message for a good one only.
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("anthropic-version", "2023-06-01"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [entry]})))
            .mount(&server)
            .await;
        for bearer in ["session", "sk-ragon-new"] {
            Mock::given(method("POST"))
                .and(path("/v1/messages"))
                .and(header("authorization", format!("Bearer {bearer}")))
                .respond_with(ResponseTemplate::new(400))
                .mount(&server)
                .await;
        }
        Mock::given(path("/v1/messages")).respond_with(ResponseTemplate::new(401)).with_priority(9).mount(&server).await;
        Mock::given(path("/ragon/v1/users/me"))
            .and(header("authorization", "Bearer session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        server
    }

    async fn keys_asked(server: &MockServer) -> Vec<String> {
        let asked = server.received_requests().await.unwrap();
        asked.iter().filter(|r| r.url.path().ends_with("/keys")).map(|r| r.body_json::<Value>().unwrap()["name"].as_str().unwrap().into()).collect()
    }

    fn sign_in(home: &Path, front: &TlsGate) {
        let entry = auth::test_sign_in::account_entry("p1", "session", "again");
        auth::test_sign_in::sign_in(home, "p1", &front.ca_pem, Some(&entry));
    }

    #[test]
    async fn the_key_is_made_once_kept_and_made_again_when_it_was_revoked() {
        let (server, dir) = (gate(true, true).await, tempfile::tempdir().unwrap());
        let front = TlsGate::before(&server.uri());
        sign_in(dir.path(), &front);
        // The first name is held by a key that is not on this machine any more.
        Mock::given(method("POST")).and(path("/ragon/v1/users/me/keys")).respond_with(ResponseTemplate::new(409)).up_to_n_times(1).mount(&server).await;
        Mock::given(method("POST"))
            .and(path("/ragon/v1/users/me/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"key": "sk-ragon-new"})))
            .mount(&server)
            .await;
        let node = auth::commands::connect(&front.gate, dir.path()).await.unwrap();
        let name = key_name(&auth::commands::machine_name());
        for _ in 0..2 {
            let (env, model) = settings_of(&node, dir.path()).await.unwrap();
            assert_eq!((value(&env, TOKEN).unwrap().as_str(), model.as_str()), ("sk-ragon-new", MODEL));
            assert_eq!(keys_asked(&server).await, [name.clone(), format!("{name}-2")]);
        }
        let file = settings_file(dir.path(), &node);
        save_settings(&file, &[(TOKEN, "sk-ragon-revoked".into())]).unwrap();
        let (env, _) = settings_of(&node, dir.path()).await.unwrap();
        assert_eq!(value(&env, TOKEN).unwrap(), "sk-ragon-new");
        assert_eq!(keys_asked(&server).await.len(), 3);
    }

    #[test]
    async fn a_node_that_does_not_serve_the_api_or_knows_no_user_makes_no_key() {
        for (served, signed_in, words) in [(false, true, "claude_api = true"), (true, false, "ragon login")] {
            let (server, dir) = (gate(true, served).await, tempfile::tempdir().unwrap());
            let front = TlsGate::before(&server.uri());
            if signed_in {
                sign_in(dir.path(), &front);
            }
            let node = auth::commands::connect(&front.gate, dir.path()).await.unwrap();
            let said = format!("{:#}", settings_of(&node, dir.path()).await.unwrap_err());
            assert!(said.contains(words), "{said}");
            assert!(keys_asked(&server).await.is_empty() && !settings_file(dir.path(), &node).exists());
        }
    }

    #[test]
    async fn a_node_without_accounts_takes_a_key_it_knows_and_says_why_it_makes_none() {
        let (server, dir) = (gate(false, true).await, tempfile::tempdir().unwrap());
        let front = TlsGate::before(&server.uri());
        auth::test_sign_in::sign_in(dir.path(), "p1", &front.ca_pem, None);
        let node = auth::commands::connect(&front.gate, dir.path()).await.unwrap();
        let said = format!("{:#}", settings_of(&node, dir.path()).await.unwrap_err());
        assert!(said.contains("accounts turned off"), "{said}");
        save_settings(&settings_file(dir.path(), &node), &[(TOKEN, "sk-ragon-new".into())]).unwrap();
        let (env, _) = settings_of(&node, dir.path()).await.unwrap();
        assert_eq!(value(&env, TOKEN).unwrap(), "sk-ragon-new");
        assert!(keys_asked(&server).await.is_empty());
    }

    #[test]
    fn a_node_answers_with_its_model_or_says_why_not() {
        use auth::commands::probe_answer;
        assert_eq!(probe_answer(401, ""), Probe::Refused);
        assert_eq!(probe_answer(404, "{}"), Probe::NotServed);
        assert_eq!(probe_answer(200, r#"{"data":[{"id":"m","object":"model"}]}"#), Probe::NotServed);
        assert_eq!(probe_answer(200, r#"{"data":[{"id":"m","type":"model"}]}"#), Probe::Model(ClaudeModel { id: "m".into(), window: None }));
        let Probe::Failed(said) = probe_answer(529, r#"{"error":{"message":"The model server is starting."}}"#) else { panic!() };
        assert!(said.contains("529") && said.contains("starting"), "{said}");
    }
}
