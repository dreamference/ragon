//! `ragon chat …` (RAGON_CHAT §7).
//!
//! - `serve`: the bridge in the foreground; what the user unit runs.
//! - `start`, `stop`: the user unit `ragon-chat.service`.
//! - `status`: which messengers are set up, who is paired, whether the unit runs.
//! - `telegram setup`: the privacy warning, a typed `yes`, and the bot token read with echo off.
//! - `telegram pair`: an 8-digit code to send the bot as `/pair <code>`, ten minutes, one use.
//! - `telegram users`, `telegram remove <id>`, `telegram off`.
//! - `discord setup`, `discord pair`, `discord users`, `discord remove <id>`, `discord off`: the
//!   same for Discord (RAGON_DISCORD §4), the least private of the three.
//!
//! The Matrix homeserver is `ragon-admin matrix …`'s, because containers are; it writes
//! `matrix.json`, which `serve` reads.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::agent::AgentHandle;
use crate::agent::WebTarget;
use crate::hub::Hub;
use crate::hub::HubConfig;
use crate::store;
use crate::matrix_sidecar::MatrixSidecar;
use crate::discord;
use crate::store::DiscordConfig;
use crate::store::DiscordState;
use crate::store::MatrixConfig;
use crate::store::TelegramConfig;
use crate::store::WechatConfig;
use crate::wechat_ilink;
use crate::telegram;

pub const UNIT_NAME: &str = "ragon-chat.service";

const USAGE: &str = "Usage: ragon chat start | stop | status | serve | <messenger> group allow|disallow|list|members ... | telegram serve [--port <port>] [--data-dir <dir>] [--state-dir <dir>] | telegram setup | telegram pair | telegram users | telegram remove <id> | telegram off | discord setup | discord pair | discord users | discord remove <id> | discord off | wechat setup | wechat users | wechat remove <id> | wechat off | repos full-access on | repos full-access off";

pub const TELEGRAM_WARNING: &str = "Telegram is the less private way to reach Ragon:\n\
- everything you send the bot, and every answer, passes through Telegram's servers, unencrypted;\n\
- answers can include what the agent reads for you: mail, files, code;\n\
- Telegram keeps the chat's history until you delete it.\n\
For a private chat, use Matrix instead (`ragon-admin matrix start`).";

pub const DISCORD_WARNING: &str = "Discord is the least private way to reach Ragon:\n\
- everything you send the bot, and every answer, is stored on Discord's servers, readable by Discord; Discord does not encrypt text end to end;\n\
- Discord scans messages and attachments, and may keep what you delete;\n\
- answers can include what the agent reads for you: mail, files, code;\n\
- anyone holding the bot's token can read the whole conversation, past messages included.\n\
For a private chat, use Signal (`ragon signal setup`) or Matrix (`ragon-admin matrix start`) instead.";

const DISCORD_PORTAL_STEPS: &str = "In Discord's Developer Portal (https://discord.com/developers/applications):\n\
1. New Application; give it a name (it is the bot's name).\n\
2. Bot: Reset Token, and copy it.\n\
3. Bot: switch Public Bot off.\n\
4. General Information: leave the Interactions Endpoint URL empty.\n\
5. Installation: keep User Install, and the install link Discord Provided.";

/// What the launcher tells `ragon chat`.
#[derive(Clone, Debug)]
pub struct Environment {
    /// `ragon`'s home folder (`~/.ragon`).
    pub codex_home: PathBuf,
    /// The user's home folder: the user unit and the user-level config live under it.
    pub home: PathBuf,
    /// The `ragon` binary: the unit runs it, and the bridge starts `ragon web` with it.
    pub ragon: PathBuf,
    /// What the node's gate said of accounts: `Some(true)` it has them, `Some(false)` it answered
    /// without them, `None` no answer (or not asked). Chats pair to accounts only with them; without,
    /// as in 0.9.7 (see [`crate::bindings::accounts_mode`]).
    pub accounts: Option<bool>,
}

impl Environment {
    fn for_command(mut self, args: &[String]) -> Result<Self, String> {
        if let Some(home) = matrix_node_home(args)? {
            self.codex_home = home.join(".ragon");
            self.home = home;
        }
        Ok(self)
    }

    pub fn dir(&self) -> PathBuf {
        store::chat_dir(&self.codex_home)
    }

    /// Whether chats pair through accounts on this node.
    pub fn accounts_mode(&self) -> bool {
        crate::bindings::accounts_mode(&self.dir(), self.accounts)
    }

    pub fn user_config(&self) -> PathBuf {
        self.home.join(".config/dreamference/config.toml")
    }
}

/// Optional supervised Windows/node folders for `ragon chat` and `bridge-telegram`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SupervisedDirs {
    /// Optional explicit data directory for a supervised node sidecar (`ProgramData\Ragon\bridge-telegram`).
    pub chat_dir: Option<PathBuf>,
    /// Optional machine-wide node directory (`ProgramData\Ragon` / `RAGON_NODE_DIR`) holding `secrets/`.
    pub node_dir: Option<PathBuf>,
    /// Optional supervisor state directory (`ProgramData\Ragon\node`) holding `sidecars-state.json`.
    pub state_dir: Option<PathBuf>,
}

impl SupervisedDirs {
    pub fn dir_for(&self, env: &Environment) -> PathBuf {
        self.chat_dir.clone().unwrap_or_else(|| env.dir())
    }

    /// Secret-store roots searched beside [`Self::dir_for`]: the node directory (when set) and `home`.
    pub fn secret_roots_for(&self, env: &Environment) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(node_dir) = &self.node_dir {
            roots.push(node_dir.clone());
        }
        roots.push(env.home.clone());
        roots
    }

    /// Whether this command manages the supervised node sidecar (`bridge-telegram`).
    pub fn is_supervised(&self) -> bool {
        cfg!(windows) || self.node_dir.is_some() || self.state_dir.is_some()
    }

    /// Loads Telegram configuration according to supervision mode: secret-store only when
    /// supervised, secret-store with legacy JSON fallback when unsupervised.
    pub fn load_telegram_for(&self, env: &Environment) -> Option<TelegramConfig> {
        let dir = self.dir_for(env);
        let roots = self.secret_roots_for(env);
        if self.is_supervised() {
            TelegramConfig::load_supervised(&dir, &roots)
        } else {
            TelegramConfig::load_from_roots(&dir, &roots)
        }
    }

    /// Whether chats pair through accounts on this node.
    pub fn accounts_mode_for(&self, env: &Environment) -> bool {
        crate::bindings::accounts_mode(&self.dir_for(env), env.accounts)
    }

    pub fn user_config_for(&self, env: &Environment) -> PathBuf {
        if let Some(node_dir) = &self.node_dir {
            let node_cfg = node_dir.join("config.toml");
            if node_cfg.is_file() {
                return node_cfg;
            }
        }
        env.user_config()
    }
}

/// The user unit's text.
pub fn unit_text(ragon: &Path) -> String {
    format!(
        "# Written by `ragon chat start`; `ragon chat stop` stops it.\n\
         [Unit]\n\
         Description=Ragon chat bridge (ragon chat)\n\
         Wants=ragon-web.service\n\
         After=ragon-web.service\n\
         \n\
         [Service]\n\
         SyslogIdentifier=ragon-chat\n\
         EnvironmentFile=-%h/.config/dreamference/log.env\n\
         LogExtraFields=RAGON_COMPONENT=chat\n\
         LogRateLimitIntervalSec=30s\n\
         LogRateLimitBurst=20000\n\
         ExecStart={} chat serve\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        ragon.display()
    )
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .map_err(|err| format!("could not run systemctl: {err}"))?;
    if status.success() { Ok(()) } else { Err(format!("systemctl --user {} failed ({status})", args.join(" "))) }
}

/// A number from the `[chat]` table of the user's config file.
pub fn chat_setting(text: &str, key: &str) -> Option<u64> {
    let mut in_chat = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_chat = line == "[chat]";
            continue;
        }
        if in_chat
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return value.trim().parse().ok();
        }
    }
    None
}

/// A text value (quoted or not) from the `[chat]` table of the user's config file.
pub fn chat_text(text: &str, key: &str) -> Option<String> {
    let mut in_chat = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_chat = line == "[chat]";
            continue;
        }
        if in_chat
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            let value = value.trim().trim_matches('"').trim();
            return (!value.is_empty()).then(|| value.to_string());
        }
    }
    None
}

/// A true/false from the `[chat]` table of the user's config file.
pub fn chat_flag(text: &str, key: &str) -> Option<bool> {
    let mut in_chat = false;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.starts_with('[') {
            in_chat = line == "[chat]";
            continue;
        }
        if in_chat
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return value.trim().parse().ok();
        }
    }
    None
}

/// The hub's settings: the defaults, with the user's `[chat]` values over them.
pub fn hub_config(environment: &Environment) -> HubConfig {
    hub_config_in(&environment.user_config(), &environment.dir())
}

/// [`hub_config`] reading `[chat]` settings from `user_config_path` and storing thread/cursor state in `dir`.
pub fn hub_config_in(user_config_path: &Path, dir: &Path) -> HubConfig {
    let mut config = HubConfig::new(dir.to_path_buf());
    config.pair_interval = Duration::from_secs(2);
    let text = std::fs::read_to_string(user_config_path).unwrap_or_default();
    if let Some(seconds) = chat_setting(&text, "approval_timeout_s") {
        config.approval_timeout = Duration::from_secs(seconds.max(30));
    }
    if let Some(ms) = chat_setting(&text, "telegram_draft_interval_ms") {
        config.draft_interval = Duration::from_millis(ms.max(250));
    }
    if let Some(n) = chat_setting(&text, "max_threads_listed") {
        config.max_threads = (n as usize).clamp(1, 50);
    }
    // The settings both bridges share (RAGON_CHAT §16), read again every minute.
    config.settings = ragon_web_server::chat_settings::ChatSettings::from_toml(&text);
    config.settings_file = Some(user_config_path.to_path_buf());
    config
}

/// Whether the user-level air gap is `on`: the environment, then the user's config file, never a
/// repository's (RAGON_CHAT §3).
pub fn user_airgapped(user_config: &Path) -> bool {
    let configs: Vec<(PathBuf, String)> =
        std::fs::read_to_string(user_config).ok().map(|text| vec![(user_config.to_path_buf(), text)]).unwrap_or_default();
    let environment = std::env::var(ragon_airgapped::ENV_VAR).ok();
    ragon_airgapped::resolve_from(None, environment.as_deref(), &configs).level == ragon_airgapped::Level::On
}

/// Whether `args` has words after what its command takes: `ragon chat stop now` and
/// `ragon chat telegram off --yes` (or `discord off --yes`) are refused, not run as `stop` and `off`.
fn has_extra_words(args: &[String]) -> bool {
    if crate::matrix_node::matches(args) {
        return crate::matrix_node::Args::parse(args).is_err();
    }
    if MatrixSidecar::matches(args) {
        return args.len() != 5;
    }
    let takes = match (args.first().map(String::as_str), args.get(1).map(String::as_str)) {
        (Some("telegram"), Some("serve")) => return false,
        (Some("serve" | "start" | "stop" | "status"), _) => 1,
        (Some("telegram" | "discord"), Some("setup" | "pair" | "users" | "off")) => 2,
        (Some("telegram" | "discord"), Some("remove")) => 3,
        (Some("wechat"), Some("setup" | "users" | "off")) => 2,
        (Some("wechat"), Some("remove")) => 3,
        _ => return false,
    };
    args.len() > takes
}

/// Whether `args` turns the bridge on or sets up an adapter (`BRIDGES_ON_PRIMARY` §2.2).
pub fn is_bridge_command(args: &[String]) -> bool {
    if has_extra_words(args) {
        return false;
    }
    crate::matrix_node::matches(args) || MatrixSidecar::matches(args) || matches!(
        (args.first().map(String::as_str), args.get(1).map(String::as_str)),
        (Some("start" | "serve"), None) | (Some("telegram" | "discord" | "wechat"), Some("setup")) | (Some("telegram" | "discord" | "matrix" | "signal"), Some("group"))
    )
}

/// Both launcher role checks and chat settings use the same machine web home for supervised Matrix.
fn matrix_node_home(args: &[String]) -> Result<Option<PathBuf>, String> {
    let dir = if crate::matrix_node::matches(args) {
        crate::matrix_node::Args::parse(args)?.data
    } else if MatrixSidecar::matches(args) {
        MatrixSidecar::parse(args)?.data_dir
    } else {
        return Ok(None);
    };
    dir.parent().map(|root| Some(root.join("web"))).ok_or_else(|| "Matrix has no node data directory".into())
}

/// Refuses a bridge-starting command on a secondary node with the spec's one-line message (§2.2).
pub fn check_primary_role(
    args: &[String],
    home: &Path,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Result<(), String> {
    if !is_bridge_command(args) {
        return Ok(());
    }
    let node_home = matrix_node_home(args)?;
    match ragon_node_locator::node_role(node_home.as_deref().unwrap_or(home)) {
        ragon_node_locator::NodeRole::Single | ragon_node_locator::NodeRole::Primary => Ok(()),
        ragon_node_locator::NodeRole::Secondary { primary_id } => {
            let name = browse(&primary_id)
                .and_then(|raw| ragon_node_locator::clean_display_node_name(&raw))
                .unwrap_or_else(|| ragon_node_locator::short_node_id(&primary_id));
            let command = format!("ragon chat {}", args.join(" "));
            Err(format!("Phone bridges run only on the primary node, {name}; run `{command}` there."))
        }
    }
}

pub async fn run_cli(args: &[String], environment: Environment) -> i32 {
    run_cli_supervised(args, environment, SupervisedDirs::default()).await
}

pub async fn run_cli_supervised(
    args: &[String],
    environment: Environment,
    dirs: SupervisedDirs,
) -> i32 {
    run_cli_with_browse_supervised(args, environment, dirs, &|_| None).await
}

pub async fn run_cli_with_browse(
    args: &[String],
    environment: Environment,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> i32 {
    run_cli_with_browse_supervised(args, environment, SupervisedDirs::default(), browse).await
}

pub async fn run_cli_with_browse_supervised(
    args: &[String],
    environment: Environment,
    dirs: SupervisedDirs,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> i32 {
    if has_extra_words(args) {
        eprintln!("{USAGE}");
        return 2;
    }
    if let Err(refusal) = check_primary_role(args, &environment.home, browse) {
        eprintln!("{refusal}");
        return 2;
    }
    let environment = match environment.for_command(args) {
        Ok(env) => env,
        Err(e) => { eprintln!("{e}"); return 2; }
    };
    let dir = dirs.dir_for(&environment);
    let secret_roots = dirs.secret_roots_for(&environment);
    if let (Some(messenger), Some("group")) = (args.first().map(String::as_str), args.get(1).map(String::as_str))
        && crate::groups::MESSENGERS.contains(&messenger)
    {
        let (code, line) = crate::groups::run_command(&dir, messenger, &args[2..]);
        if code == 0 {
            if !line.is_empty() {
                println!("{line}");
            }
        } else {
            eprintln!("{line}");
        }
        return code;
    }
    match args.first().map(String::as_str) {
        Some("serve") if crate::matrix_node::matches(args) => crate::matrix_node::run(args, environment).await,
        Some("serve") if MatrixSidecar::matches(args) => match MatrixSidecar::parse(args) {
            Ok(sidecar) => serve(&environment, Some(sidecar)).await,
            Err(error) => {
                eprintln!("{error}");
                2
            }
        },
        Some("serve") => serve_with_dirs(&environment, &dirs, None, telegram::API_ROOT).await,
        Some("start") => start(&environment, &dirs),
        // Disabled as well as stopped, so it stays off across a reboot until `ragon chat start`.
        Some("stop") => stop(&environment, &dirs),
        Some("status") => status(&environment, &dirs),
        Some("telegram") => match args.get(1).map(String::as_str) {
            Some("serve") => crate::sidecar::run_cli(&args[2..], &environment, &dirs).await,
            Some("setup") => {
                telegram_setup(&dir, dirs.node_dir.as_deref(), dirs.is_supervised()).await
            }
            Some("pair") => {
                telegram_pair(&dir, &secret_roots, dirs.accounts_mode_for(&environment), dirs.is_supervised())
            }
            Some("users") => telegram_users(&dir, &secret_roots, dirs.is_supervised()),
            Some("remove") => match args.get(2) {
                Some(which) => telegram_remove(&dir, &secret_roots, which, dirs.is_supervised()),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => telegram_off(&dir, &secret_roots),
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("wechat") => match args.get(1).map(String::as_str) {
            Some("setup") => wechat_setup(&dir, &environment.user_config()).await,
            Some("users") => wechat_users(&dir),
            Some("remove") => match args.get(2) {
                Some(which) => wechat_remove(&dir, which),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => wechat_off(&dir),
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("discord") => match args.get(1).map(String::as_str) {
            Some("setup") => discord_setup(&dir, &dirs.user_config_for(&environment)).await,
            Some("pair") => discord_pair(&dir, dirs.accounts_mode_for(&environment)),
            Some("users") => discord_users(&dir),
            Some("remove") => match args.get(2) {
                Some(which) => discord_remove(&dir, which),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => discord_off(&dir).await,
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

pub(super) async fn serve(environment: &Environment, sidecar: Option<MatrixSidecar>) -> i32 {
    serve_with_dirs(environment, &SupervisedDirs::default(), sidecar, telegram::API_ROOT).await
}

pub async fn serve_with_dirs(
    environment: &Environment,
    dirs: &SupervisedDirs,
    sidecar: Option<MatrixSidecar>,
    telegram_api_root: &str,
) -> i32 {
    let dir = sidecar.as_ref().map_or_else(|| dirs.dir_for(environment), |matrix| matrix.data_dir.clone());
    let matrix_config = MatrixConfig::load(&dir);
    if sidecar.is_some() && matrix_config.is_none() && matches!(MatrixConfig::path(&dir).try_exists(), Ok(false)) {
        eprintln!("Matrix bridge is not configured");
        return crate::matrix_node::NOT_CONFIGURED;
    }
    let (telegram_config, discord_config, hooks_config, wechat_config) = if sidecar.is_some() {
        (None, None, None, None)
    } else {
        (
            dirs.load_telegram_for(environment),
            DiscordConfig::load(&dir),
            crate::hooks::HooksConfig::load(&environment.home),
            WechatConfig::load(&dir),
        )
    };
    if telegram_config.is_none() && matrix_config.is_none() && discord_config.is_none() && hooks_config.is_none() && wechat_config.is_none() {
        eprintln!("No messenger is set up: run `ragon chat telegram setup`, `ragon chat discord setup`, `ragon chat wechat setup`, or `ragon-admin matrix start`.");
        return 1;
    }
    if let Some(line) = crate::bindings::settle_pairings(&dir, environment.accounts) {
        eprintln!("{line}");
    }
    let accounts = crate::bindings::accounts_mode(&dir, environment.accounts);
    eprintln!("{}", mode_line(environment.accounts, accounts));
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let (inbound_tx, inbound) = mpsc::unbounded_channel();
    let supervised_node = sidecar.is_none() && dirs.is_supervised();
    let user_config = if sidecar.is_some() {
        environment.user_config()
    } else {
        dirs.user_config_for(environment)
    };
    let web_home = environment.codex_home.clone();
    let web_state = if supervised_node {
        crate::sidecar::resolve_web_state(None, dirs.node_dir.as_deref(), &web_home)
    } else {
        ragon_web_server::auth::state_dir(&web_home)
    };
    let web_program = (sidecar.is_none() && !supervised_node).then(|| environment.ragon.clone());
    let state_for_users = web_state.clone();
    let ragon_for_users = web_program.clone();
    let events_for_users = events_tx.clone();
    let settings = hub_config_in(&user_config, &dir);
    let airgapped_fn: std::sync::Arc<dyn Fn() -> bool + Send + Sync> = if supervised_node {
        let watch = crate::sidecar::AirgapWatch::new(dirs.node_dir.as_deref(), &environment.home);
        std::sync::Arc::new(move || watch.is_airgapped())
    } else {
        let cfg = user_config.clone();
        std::sync::Arc::new(move || user_airgapped(&cfg))
    };
    let hub_airgap = airgapped_fn.clone();
    let mut hub = Hub::new(settings, agent, Box::new(move || (hub_airgap)()));
    if accounts {
        let codex_home = web_home;
        hub = hub.with_owner_account(Box::new(move || ragon_web_server::telegram_app::home_account(&codex_home)));
        hub = hub.with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget { state: state_for_users.clone(), ragon: ragon_for_users.clone(), key: Some(key.to_string()) };
            tokio::spawn(crate::agent::run_link(target, commands, events_for_users.clone()));
            handle
        }));
    }
    let mut adapters = 0;
    let mut supervised_telegram = None;
    if let Some(config) = telegram_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let api = telegram::TelegramApi::new(telegram_api_root, &config.token);
        let text = std::fs::read_to_string(&user_config).unwrap_or_default();
        let defaults = telegram::Options::default();
        let options = telegram::Options {
            topics: chat_flag(&text, "telegram_topics").unwrap_or(defaults.topics),
            rich: chat_flag(&text, "telegram_rich").unwrap_or(defaults.rich),
            mini_app_url: ragon_web_server::telegram_app::mini_app_url(&text),
            accounts,
        };
        if options.mini_app_url.is_none() && text.contains("telegram_mini_app_url") {
            eprintln!("ragon chat: Telegram: `telegram_mini_app_url` is not a plain https:// address; no app is offered.");
        }
        if supervised_node {
            let node_roots: Vec<PathBuf> = dirs.node_dir.iter().cloned().collect();
            let secret_roots = dirs.secret_roots_for(environment);
            supervised_telegram = Some(
                telegram::start_supervised(
                    api,
                    dir.clone(),
                    node_roots,
                    environment.home.clone(),
                    secret_roots,
                    inbound_tx.clone(),
                    out_rx,
                    options,
                    airgapped_fn.clone(),
                )
                .await,
            );
        } else {
            match telegram::start(api, dir.clone(), inbound_tx.clone(), out_rx, options).await {
                Ok(username) => eprintln!("ragon chat: Telegram: answering as @{username}"),
                Err(err) if err.description.contains("Unauthorized") => {
                    eprintln!("ragon chat: Telegram refused the bot token ({err}); run `ragon chat telegram setup` again.")
                }
                Err(err) => eprintln!("ragon chat: Telegram is not answering yet ({err}); retrying."),
            }
        }
        hub.add_adapter("telegram", out_tx);
        adapters += 1;
    }
    let mut matrix_health = None;
    if let Some(config) = matrix_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let started = if let Some(sidecar) = &sidecar {
            sidecar.start(&config, inbound_tx.clone(), out_rx, accounts).await.map(|health| {
                matrix_health = Some(health);
            })
        } else {
            crate::matrix::start(&config, dir.clone(), inbound_tx.clone(), out_rx, accounts).await
        };
        match started {
            Ok(()) => {
                hub.add_adapter("matrix", out_tx);
                adapters += 1;
                eprintln!("ragon chat: Matrix: answering as {}", config.user_id);
            }
            Err(err) => eprintln!("ragon chat: the Matrix homeserver is not answering ({err}); is `ragon-admin matrix start` done?"),
        }
    }
    if let Some(config) = discord_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let api = discord::DiscordApi::new(discord::API_ROOT, &config.token);
        let text = std::fs::read_to_string(&user_config).unwrap_or_default();
        let options = discord::Options { accounts, ..discord_options(&text) };
        if options.front_url.is_none() && text.contains("discord_web_url") {
            eprintln!("ragon chat: Discord: `discord_web_url` is not a plain https:// address; no links are offered.");
        }
        match discord::start(api, dir.clone(), inbound_tx.clone(), out_rx, options).await {
            Ok(username) => {
                hub.add_adapter("discord", out_tx);
                adapters += 1;
                eprintln!("ragon chat: Discord: answering as {username}");
            }
            Err(err) if err.status == 401 => eprintln!("ragon chat: Discord refused the bot token ({err}); run `ragon chat discord setup` again."),
            Err(err) => eprintln!("ragon chat: Discord is not answering ({err}); `ragon chat start` tries again."),
        }
    }
    // The hooks listener (spec §4): only when `ragon-admin remote hooks on` left a complete, private
    // setup; otherwise no socket is opened. It answers nothing until the Kakao adapter is wired in.
    let hooks = match hooks_config {
        None => None,
        Some(config) => match crate::hooks::start(config, crate::hooks::refuse_all()).await {
            Ok(listener) => {
                eprintln!("ragon chat: hooks listener on {}", listener.address);
                Some(listener)
            }
            Err(err) => {
                eprintln!("ragon chat: the hooks listener did not start ({err}); nothing is open.");
                None
            }
        },
    };

    if let Some(config) = wechat_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let bot = wechat_ilink::start(&config, dir.clone(), inbound_tx.clone(), out_rx, accounts, chat_language(&text));
        hub.add_adapter("wechat", out_tx);
        adapters += 1;
        eprintln!("ragon chat: WeChat: answering as bot {bot}");
    }
    if adapters == 0 {
        if hooks.is_none() { return 1; }
        let _ = tokio::signal::ctrl_c().await;
        return 0;
    }
    let target = WebTarget { state: web_state, ragon: web_program, key: None };
    tokio::spawn(crate::agent::run_link(target, commands, events_tx));
    drop(inbound_tx);
    let exit_code = tokio::select! {
        Err(error) = crate::matrix_sidecar::health(matrix_health) => {
            eprintln!("Matrix bridge health listener: {error}");
            1
        }
        () = hub.run(inbound, events) => 0,
        _ = tokio::signal::ctrl_c() => 0,
    };
    if let Some(tg) = supervised_telegram {
        tg.stop();
    }
    exit_code
}

/// The one line `serve` prints about how chats pair here.
pub fn mode_line(gate: Option<bool>, accounts: bool) -> String {
    let how = if accounts { "chats pair to Ragon accounts (`ragon pair <telegram|discord|matrix>`)" } else { "no accounts on this node; chats pair as before (`ragon chat <telegram|discord> pair`)" };
    let why = match gate {
        Some(_) => "",
        None => " (the node did not answer; going by this folder)",
    };
    format!("ragon chat: {how}{why}")
}

fn start(environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    let dir = dirs.dir_for(environment);
    if dirs.load_telegram_for(environment).is_none()
        && MatrixConfig::load(&dir).is_none()
        && DiscordConfig::load(&dir).is_none()
        && WechatConfig::load(&dir).is_none()
    {
        eprintln!(
            "No messenger is set up yet: run `ragon-admin matrix start` (private), `ragon chat telegram setup` (less private), `ragon chat discord setup` (least private) or `ragon chat wechat setup` (Tencent reads it) first."
        );
        return 1;
    }
    if dirs.is_supervised() {
        if let Err(err) = crate::sidecar::control_sidecar(
            &environment.ragon,
            dirs.state_dir.as_deref(),
            "start",
            crate::sidecar::SIDECAR_ID,
        ) {
            eprintln!("{err}");
            return 1;
        }
        println!("Ragon chat bridge started. `ragon chat status` shows what it answers on.");
        return 0;
    }
    let unit = environment.home.join(".config/systemd/user").join(UNIT_NAME);
    let written = unit.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&unit, unit_text(&environment.ragon)));
    if let Err(err) = written {
        eprintln!("Could not write {}: {err}", unit.display());
        return 1;
    }
    if let Err(err) = systemctl(&["daemon-reload"]).and_then(|()| systemctl(&["enable", UNIT_NAME])).and_then(|()| systemctl(&["restart", UNIT_NAME])) {
        eprintln!("{err}");
        return 1;
    }
    println!("Ragon chat bridge started. `ragon chat status` shows what it answers on.");
    if ragon_web_server::ocr::program().is_none() {
        println!("💡 To read the text in the images you send, install Tesseract (offline): sudo apt install tesseract-ocr");
    }
    0
}

fn stop(environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    let result = if dirs.is_supervised() {
        crate::sidecar::control_sidecar(
            &environment.ragon,
            dirs.state_dir.as_deref(),
            "stop",
            crate::sidecar::SIDECAR_ID,
        )
    } else {
        systemctl(&["disable", "--now", UNIT_NAME])
    };
    match result {
        Ok(()) => {
            println!("Ragon chat bridge stopped; it stays off until `ragon chat start`.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn status(environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    let dir = dirs.dir_for(environment);
    let running = if dirs.is_supervised() {
        dirs.state_dir
            .as_deref()
            .and_then(|state| crate::sidecar::sidecar_running_in_state(state, crate::sidecar::SIDECAR_ID))
            .unwrap_or(false)
    } else {
        std::process::Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", UNIT_NAME])
            .status()
            .is_ok_and(|status| status.success())
    };
    println!("Bridge: {}", if running { "running" } else { "not running (`ragon chat start`)" });
    match dirs.load_telegram_for(environment) {
        Some(config) => println!(
            "Telegram: on (less private), {} paired user(s){}",
            config.users.len(),
            if config.users.is_empty() { "; pair one with `ragon pair telegram`" } else { "" }
        ),
        None => println!("Telegram: off"),
    }
    match MatrixConfig::load(&dir) {
        Some(config) => println!("Matrix: on (private), as {}, {} allowed user(s)", config.user_id, config.allowed.len()),
        None => println!("Matrix: off (`ragon-admin matrix start`)"),
    }
    match DiscordConfig::load(&dir) {
        Some(config) => println!(
            "Discord: on (least private), gateway {}, {} paired user(s), {} connection(s) in the last 24 hours{}",
            store::GatewayStatus::describe(store::GatewayStatus::load(&dir).as_ref(), running),
            config.users.len(),
            DiscordState::load(&dir).identifies_today(store::now_secs()),
            if config.users.is_empty() { "; pair one with `ragon pair discord`" } else { "" }
        ),
        None => println!("Discord: off"),
    }
    match WechatConfig::load(&dir) {
        Some(config) => {
            println!("WeChat: on (Tencent reads the messages), {} paired user(s)", config.users.len());
            if let Some(line) = wechat_ilink::health_line(&dir, wechat_ilink::Lang::En) {
                println!("WeChat: {line}");
            }
        }
        None => println!("WeChat: off (`ragon chat wechat setup`)"),
    }
    0
}

/// `[chat] language = "en" | "ko" | "zh"`: the language of the fixed lines, over the message's own.
pub fn chat_language(text: &str) -> Option<wechat_ilink::Lang> {
    match chat_text(text, "language")?.to_ascii_lowercase().as_str() {
        "en" => Some(wechat_ilink::Lang::En),
        "ko" => Some(wechat_ilink::Lang::Ko),
        "zh" | "zh-cn" => Some(wechat_ilink::Lang::Zh),
        _ => None,
    }
}

/// The terminal, for `wechat setup`.
struct TerminalIo;

impl wechat_ilink::SetupIo for TerminalIo {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String> {
        read_line(prompt, secret)
    }
    fn show_qr(&mut self, content: &str) {
        match ragon_web_server::qr::terminal(content) {
            Some(code) => println!("{code}"),
            None => println!("(The code is too long to draw here.)"),
        }
        println!("If it does not scan, open this address on the phone: {content}");
    }
}

async fn wechat_setup(dir: &Path, user_config: &Path) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat wechat setup` asks for your consent at a terminal; run it in one.");
        return 1;
    }
    let text = std::fs::read_to_string(user_config).unwrap_or_default();
    let lang = chat_language(&text).unwrap_or(wechat_ilink::Lang::En);
    match wechat_ilink::setup(dir, wechat_ilink::API_ROOT, &wechat_ilink::api_root, lang, wechat_ilink::SetupTiming::default(), &mut TerminalIo).await {
        wechat_ilink::SetupResult::Bound(_) => {
            println!("WeChat is on, and this account is paired. Next: `ragon chat start`, then write to the bot in WeChat.");
            println!("{}", crate::lines::render(&crate::lines::Line::MediaScope, lang));
            0
        }
        wechat_ilink::SetupResult::NoConsent => 1,
        wechat_ilink::SetupResult::Failed(why) => {
            eprintln!("{why}");
            1
        }
    }
}

fn wechat_users(dir: &Path) -> i32 {
    match WechatConfig::load(dir) {
        Some(config) if !config.users.is_empty() => {
            config.users.iter().for_each(|user| println!("{user}"));
            0
        }
        Some(_) => {
            println!("No paired users: run `ragon chat wechat setup` again.");
            0
        }
        None => {
            println!("WeChat is off.");
            0
        }
    }
}

fn wechat_remove(dir: &Path, which: &str) -> i32 {
    let Some(mut config) = WechatConfig::load(dir) else {
        eprintln!("WeChat is off.");
        return 1;
    };
    let before = config.users.len();
    config.users.retain(|user| user != which);
    if config.users.len() == before {
        eprintln!("{which} is not paired.");
        return 1;
    }
    match config.save(dir) {
        Ok(()) => {
            println!("{which} can no longer use the bot.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn wechat_off(dir: &Path) -> i32 {
    // Bindings of a node with accounts go too, so a later setup starts from nothing.
    let mut bindings = crate::bindings::Bindings::load(dir);
    let bound = bindings.identities("wechat");
    if !bound.is_empty() {
        for identity in bound {
            bindings.remove("wechat", &identity);
        }
        let _ = bindings.save(dir);
    }
    let _ = std::fs::remove_file(WechatConfig::path(dir));
    let _ = std::fs::remove_file(store::WechatState::path(dir));
    println!(
        "WeChat is off: the bot token and the pairings are deleted. Remove the ClawBot in WeChat too (Me → Settings → Plugins → ClawBot): unbinding there is Tencent's.\n\
         A running bridge stops reading WeChat at once; restart it (`ragon chat start`) to drop the adapter entirely."
    );
    0
}

/// The Discord adapter's settings from the user's config file (DISCORD §5).
pub fn discord_options(text: &str) -> discord::Options {
    let defaults = discord::Options::default();
    discord::Options {
        front_url: ragon_web_server::telegram_app::discord_web_url(text),
        status_interval: chat_setting(text, "discord_status_interval_s").map_or(defaults.status_interval, |s| Duration::from_secs(s.max(5))),
        identify_limit: chat_setting(text, "discord_identify_limit").map_or(defaults.identify_limit, |n| n.clamp(1, 900) as usize),
        home_server: chat_text(text, "discord_home_server").filter(|id| discord::is_snowflake(id)),
        accounts: defaults.accounts,
        test_peer: discord_test_peer(text),
    }
}

/// `[chat] discord_test_peer` (the test bot's id) and `discord_test_channel`: both, or no test peer.
fn discord_test_peer(text: &str) -> Option<discord::TestPeer> {
    let bot = chat_text(text, "discord_test_peer").filter(|id| discord::is_snowflake(id))?;
    let channel = chat_text(text, "discord_test_channel").filter(|id| discord::is_snowflake(id))?;
    Some(discord::TestPeer { bot, channel })
}

fn stdin_is_terminal() -> bool {
    std::io::IsTerminal::is_terminal(&std::io::stdin())
}

/// A line from the terminal, with echo off when `secret`.
fn read_line(prompt: &str, secret: bool) -> Option<String> {
    use std::io::Write;
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    #[cfg(unix)]
    let saved = if secret {
        unsafe {
            let mut term: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut term) == 0 {
                let saved = term;
                term.c_lflag &= !libc::ECHO;
                libc::tcsetattr(0, libc::TCSANOW, &term);
                Some(saved)
            } else {
                None
            }
        }
    } else {
        None
    };
    #[cfg(windows)]
    let saved = if secret {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Console::{
            ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
        };
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode: u32 = 0;
            if handle != 0 && handle != INVALID_HANDLE_VALUE && GetConsoleMode(handle, &raw mut mode) != 0 {
                let _ = SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
                Some((handle, mode))
            } else {
                None
            }
        }
    } else {
        None
    };
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    #[cfg(unix)]
    if let Some(saved) = saved {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &saved);
        }
        println!();
    }
    #[cfg(windows)]
    if let Some((handle, mode)) = saved {
        unsafe {
            let _ = windows_sys::Win32::System::Console::SetConsoleMode(handle, mode);
        }
        println!();
    }
    read.ok().filter(|n| *n > 0).map(|_| line.trim().to_string())
}

async fn telegram_setup(dir: &Path, node_dir: Option<&Path>, use_secret_store: bool) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat telegram setup` asks for your consent and the bot token at a terminal; run it in one.");
        return 1;
    }
    println!("{TELEGRAM_WARNING}\n");
    if read_line("Type yes to turn Telegram on: ", false).as_deref() != Some("yes") {
        println!("Telegram stays off.");
        return 1;
    }
    println!("\nCreate a bot with @BotFather in Telegram (/newbot) and paste its token here. It is not shown as you type.");
    let Some(token) = read_line("Bot token: ", true).filter(|token| token.contains(':')) else {
        eprintln!("That does not look like a bot token (it has the form 123456:ABC…).");
        return 1;
    };
    let api = telegram::TelegramApi::new(telegram::API_ROOT, &token);
    let me = match api.call("getMe", serde_json::json!({})).await {
        Ok(me) => me,
        Err(err) => {
            eprintln!("Telegram refused that token: {err}");
            return 1;
        }
    };
    if use_secret_store {
        let secret_base = node_dir.unwrap_or(dir);
        if let Err(err) = TelegramConfig::save_secret(secret_base, &token) {
            eprintln!("Could not save the token to the secret store: {err}");
            return 1;
        }
        let mut metadata = TelegramConfig::new(String::new());
        metadata.users = TelegramConfig::users_in(dir);
        if let Err(err) = metadata.save_metadata(dir) {
            eprintln!("Could not save Telegram metadata: {err}");
            return 1;
        }
    } else {
        // A new token (after /revoke) keeps the paired users.
        let mut config = TelegramConfig::new(token);
        config.users = TelegramConfig::users_in(dir);
        if let Err(err) = config.save(dir) {
            eprintln!("Could not save the token: {err}");
            return 1;
        }
    }
    let username = me.get("username").and_then(serde_json::Value::as_str).unwrap_or_default();
    println!("Telegram is on, as @{username}. Next: `ragon pair telegram`, then `ragon chat start`.");
    0
}

fn load_telegram_for(dir: &Path, secret_roots: &[PathBuf], supervised: bool) -> Option<TelegramConfig> {
    if supervised {
        TelegramConfig::load_supervised(dir, secret_roots)
    } else {
        TelegramConfig::load_from_roots(dir, secret_roots)
    }
}

fn telegram_pair(dir: &Path, secret_roots: &[PathBuf], accounts: bool, supervised: bool) -> i32 {
    if !accounts {
        if load_telegram_for(dir, secret_roots, supervised).is_none() {
            eprintln!("Telegram is off: run `ragon chat telegram setup` first.");
            return 1;
        }
        return match store::issue_pairing_code(dir) {
            Ok(code) => {
                println!("Send this to your bot in Telegram within 10 minutes:\n\n    /pair {code}\n\nThe code works once.");
                0
            }
            Err(err) => {
                eprintln!("Could not write a pairing code: {err}");
                1
            }
        };
    }
    eprintln!("Telegram chats pair to a Ragon account now: run `ragon pair telegram` where you are signed in, then send the code to the bot.");
    1
}

fn telegram_users(dir: &Path, secret_roots: &[PathBuf], supervised: bool) -> i32 {
    match load_telegram_for(dir, secret_roots, supervised) {
        Some(config) if !config.users.is_empty() => {
            for user in config.users {
                println!("{user}");
            }
            0
        }
        Some(_) => {
            println!("No paired users: `ragon pair telegram`.");
            0
        }
        None => {
            println!("Telegram is off.");
            0
        }
    }
}

fn telegram_remove(dir: &Path, secret_roots: &[PathBuf], which: &str, supervised: bool) -> i32 {
    let Some(mut config) = load_telegram_for(dir, secret_roots, supervised) else {
        eprintln!("Telegram is off.");
        return 1;
    };
    let Ok(user) = which.parse::<i64>() else {
        eprintln!("A Telegram user id is a number, as `ragon chat telegram users` lists it.");
        return 2;
    };
    let before = config.users.len();
    config.users.retain(|u| *u != user);
    if config.users.len() == before {
        eprintln!("{user} is not paired.");
        return 1;
    }
    let saved = if supervised || !TelegramConfig::has_json_token(dir) {
        config.save_metadata(dir)
    } else {
        config.save(dir)
    };
    match saved {
        Ok(()) => {
            println!("{user} can no longer use the bot.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn telegram_off(dir: &Path, secret_roots: &[PathBuf]) -> i32 {
    TelegramConfig::remove_all(dir, secret_roots);
    store::withdraw_pairing_codes(dir);
    println!(
        "Telegram is off: the token and the pairings are deleted. Revoke the token in @BotFather (/revoke) too.\n\
         A running bridge stops reading Telegram at once; restart it (`ragon chat start`) to drop the adapter entirely."
    );
    0
}

async fn discord_setup(dir: &Path, user_config: &Path) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat discord setup` asks for your consent and the bot token at a terminal; run it in one.");
        return 1;
    }
    println!("{DISCORD_WARNING}\n");
    if read_line("Type yes to turn Discord on: ", false).as_deref() != Some("yes") {
        println!("Discord stays off.");
        return 1;
    }
    println!("\n{DISCORD_PORTAL_STEPS}\n\nPaste the bot token here. It is not shown as you type.");
    let Some(token) = read_line("Bot token: ", true).filter(|token| token.len() > 20 && !token.contains(char::is_whitespace)) else {
        eprintln!("That does not look like a bot token.");
        return 1;
    };
    let api = discord::DiscordApi::new(discord::API_ROOT, &token);
    let me = match api.request(reqwest::Method::GET, "/users/@me", None).await {
        Ok(me) => me,
        Err(err) => {
            eprintln!("Discord refused that token: {err}");
            return 1;
        }
    };
    let app = match api.request(reqwest::Method::GET, "/applications/@me", None).await {
        Ok(app) => app,
        Err(err) => {
            eprintln!("Could not read the bot's application: {err}");
            return 1;
        }
    };
    match discord::check_application(&app) {
        Ok(warnings) => warnings.iter().for_each(|warning| println!("⚠️  {warning}")),
        Err(refusal) => {
            eprintln!("❌ Not turned on: {refusal}.");
            return 1;
        }
    }
    let Some(application_id) = app.get("id").and_then(serde_json::Value::as_str).filter(|id| discord::is_snowflake(id)) else {
        eprintln!("Discord named no application id.");
        return 1;
    };
    // A new token (after a reset in the portal) keeps the paired users of the same application.
    let mut config = DiscordConfig::new(token, application_id.to_string());
    if let Some(previous) = DiscordConfig::load(dir).filter(|previous| previous.application_id == application_id) {
        config.users = previous.users;
    }
    if let Err(err) = config.save(dir) {
        eprintln!("Could not save the token: {err}");
        return 1;
    }
    let front = std::fs::read_to_string(user_config).ok().and_then(|text| ragon_web_server::telegram_app::discord_web_url(&text)).is_some();
    if let Err(err) = api.request(reqwest::Method::PUT, &format!("/applications/{application_id}/commands"), Some(discord::commands(front))).await {
        eprintln!("⚠️  The commands were not registered yet ({err}); the bridge registers them when it starts.");
    }
    let username = me.get("username").and_then(serde_json::Value::as_str).unwrap_or_default();
    println!(
        "Discord is on, as {username}. Add the bot to your own account with this link (Add to My Apps):\n\n    {}\n\nNext: `ragon pair discord`, then `ragon chat start`.",
        discord::install_url(application_id)
    );
    0
}

fn discord_pair(dir: &Path, accounts: bool) -> i32 {
    if !accounts {
        if DiscordConfig::load(dir).is_none() {
            eprintln!("Discord is off: run `ragon chat discord setup` first.");
            return 1;
        }
        return match store::issue_discord_pairing_code(dir) {
            Ok(code) => {
                println!("Send this to your bot in a direct message in Discord within 10 minutes:\n\n    /pair {code}\n\nThe code works once.");
                0
            }
            Err(err) => {
                eprintln!("Could not write a pairing code: {err}");
                1
            }
        };
    }
    eprintln!("Discord chats pair to a Ragon account now: run `ragon pair discord` where you are signed in, then send the code to the bot.");
    1
}

fn discord_users(dir: &Path) -> i32 {
    match DiscordConfig::load(dir) {
        Some(config) if !config.users.is_empty() => {
            for user in config.users.keys() {
                println!("{user}");
            }
            0
        }
        Some(_) => {
            println!("No paired users: `ragon pair discord`.");
            0
        }
        None => {
            println!("Discord is off.");
            0
        }
    }
}

fn discord_remove(dir: &Path, which: &str) -> i32 {
    let Some(mut config) = DiscordConfig::load(dir) else {
        eprintln!("Discord is off.");
        return 1;
    };
    if !discord::is_snowflake(which) {
        eprintln!("A Discord user id is a number, as `ragon chat discord users` lists it.");
        return 2;
    }
    if config.users.remove(which).is_none() {
        eprintln!("{which} is not paired.");
        return 1;
    }
    match config.save(dir) {
        Ok(()) => {
            println!("{which} can no longer use the bot.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

async fn discord_off(dir: &Path) -> i32 {
    if let Some(config) = DiscordConfig::load(dir).filter(|config| discord::is_snowflake(&config.application_id)) {
        let api = discord::DiscordApi::new(discord::API_ROOT, &config.token);
        let path = format!("/applications/{}/commands", config.application_id);
        if let Err(err) = api.request(reqwest::Method::PUT, &path, Some(serde_json::json!([]))).await {
            eprintln!("⚠️  The bot's commands were not removed ({err}); deleting the application removes them.");
        }
    }
    let _ = std::fs::remove_file(DiscordConfig::path(dir));
    let _ = std::fs::remove_file(DiscordState::path(dir));
    let _ = std::fs::remove_file(store::GatewayStatus::path(dir));
    store::withdraw_discord_pairing_codes(dir);
    println!(
        "Discord is off: the token and the pairings are deleted. Delete the application in Discord's Developer Portal too, so the token is gone there.\n\
         A running bridge answers no one on Discord from now on, and does not reconnect to it."
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_refuses_an_unknown_flag_and_a_stray_word() {
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for command in [&["serve"][..], &["start"], &["stop"], &["status"], &["telegram", "setup"], &["telegram", "pair"], &["telegram", "users"], &["telegram", "off"], &["discord", "setup"], &["discord", "pair"], &["discord", "users"], &["discord", "off"]] {
            for extra in ["--bogus-flag", "stray"] {
                let mut line = command.to_vec();
                line.push(extra);
                assert!(has_extra_words(&words(&line)), "{line:?}");
            }
            assert!(!has_extra_words(&words(command)), "{command:?}");
        }
        assert!(has_extra_words(&words(&["telegram", "remove", "42", "--bogus-flag"])));
        assert!(!has_extra_words(&words(&["telegram", "remove", "42"])));
        assert!(has_extra_words(&words(&["discord", "remove", "42", "--bogus-flag"])));
        assert!(!has_extra_words(&words(&["discord", "remove", "42"])));
    }

    /// Without accounts `ragon chat <telegram|discord> pair` issues a local code as in 0.9.7; with
    /// accounts it points at `ragon pair`.
    #[test]
    fn the_bridge_pair_commands_issue_a_local_code_only_without_accounts() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TelegramConfig::new("t".to_string()).save(&dir).unwrap();
        DiscordConfig::new("d".to_string(), "1".to_string()).save(&dir).unwrap();
        assert_eq!(telegram_pair(&dir, &[], true, false), 1);
        assert_eq!(discord_pair(&dir, true), 1);
        assert!(!dir.join("pairing").exists() && !dir.join("discord/pairing").exists());
        assert_eq!(telegram_pair(&dir, &[], false, false), 0);
        assert_eq!(discord_pair(&dir, false), 0);
        assert!(dir.join("pairing").is_dir() && dir.join("discord/pairing").is_dir());
        assert!(mode_line(Some(false), false).contains("`ragon chat <telegram|discord> pair`"));
        assert!(mode_line(Some(true), true).contains("`ragon pair <telegram|discord|matrix>`"));
        assert!(mode_line(None, false).contains("did not answer"));
    }

    #[test]
    fn the_unit_runs_the_bridge_after_the_web_server() {
        let text = unit_text(Path::new("/home/u/.local/bin/ragon"));
        assert!(text.contains("ExecStart=/home/u/.local/bin/ragon chat serve\n"));
        assert!(text.contains("After=ragon-web.service\n"));
    }

    #[tokio::test]
    async fn supervised_matrix_uses_the_node_for_role_settings_and_bridge_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("bridge-matrix");
        let node = tmp.path().join("web");
        let cfg = node.join(".config/dreamference");
        let profile = tmp.path().join("profile");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let env = Environment { home: profile.clone(), codex_home: profile.join(".ragon"), ragon: tmp.path().join("unused"), accounts: None };
        let dir = data.display().to_string();
        let state = tmp.path().join("state").display().to_string();
        let program = tmp.path().join("server").display().to_string();
        let address = std::net::Ipv4Addr::new(100, 64, 0, 9).to_string();
        let bridge = ["serve", "--matrix-sidecar", "6168", &dir, &address].map(str::to_owned);
        let role = cfg.join("node-advertise.json");
        std::fs::write(&role, r#"{"primary":"remote-primary"}"#).unwrap();
        for args in [
            bridge.to_vec(),
            ["serve", "--matrix-node", "bridge", "6168", &dir, &state].map(str::to_owned).to_vec(),
            ["serve", "--matrix-node", "homeserver", "8448", &dir, &state, &program].map(str::to_owned).to_vec(),
        ] {
            assert!(check_primary_role(&args, &profile, &|_| None).is_err());
            assert_eq!(run_cli(&args, env.clone()).await, 2);
        }
        std::fs::remove_file(role).unwrap();
        std::fs::write(cfg.join("config.toml"), r#"ragon_airgapped = "on"
[chat]
approval_timeout_s = 81
"#).unwrap();
        let scoped = env.clone().for_command(&bridge).unwrap();
        assert_eq!(scoped.codex_home, node.join(".ragon"));
        assert_eq!(hub_config(&scoped).approval_timeout, Duration::from_secs(81));
        if std::env::var_os(ragon_airgapped::ENV_VAR).is_none() {
            assert!(user_airgapped(&scoped.user_config()));
        }
        assert_eq!(env.clone().for_command(&["serve".into()]).unwrap().home, profile);

        // A usable KW6 configuration would keep a hooks-only normal chat alive.
        let hooks = crate::hooks::folder(&node);
        std::fs::create_dir_all(&hooks).unwrap();
        let port = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap().local_addr().unwrap().port();
        std::fs::write(hooks.join(crate::hooks::SETTINGS_FILE), serde_json::json!({"enabled":true, "port":port}).to_string()).unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["hooks.invalid".into()]).unwrap();
        std::fs::write(hooks.join(crate::hooks::CERT_FILE), cert.cert.pem()).unwrap();
        std::fs::write(hooks.join(crate::hooks::KEY_FILE), cert.signing_key.serialize_pem()).unwrap();
        let secret = hooks.join(crate::hooks::SECRET_FILE);
        std::fs::write(&secret, "a".repeat(43)).unwrap();
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert!(crate::hooks::HooksConfig::load(&node).is_some());
        std::fs::write(MatrixConfig::path(&data), "{}").unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), run_cli(&bridge, env)).await.unwrap(), 1);
    }

    #[test]
    fn wechat_commands_are_bridge_commands_only_for_setup_and_never_with_extra_words() {
        let words = |text: &str| text.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert!(is_bridge_command(&words("wechat setup")));
        assert!(!is_bridge_command(&words("wechat setup now")));
        assert!(!is_bridge_command(&words("wechat off")));
        assert!(!is_bridge_command(&words("wechat users")));
        assert!(has_extra_words(&words("wechat off --yes")));
        assert!(!has_extra_words(&words("wechat remove abc")));
        assert!(has_extra_words(&words("wechat remove abc def")));
    }

    #[test]
    fn a_node_with_only_wechat_set_up_can_start_the_bridge() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-wechat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(WechatConfig::load(&dir).is_none());
        WechatConfig { bot_token: "t".into(), ilink_bot_id: "b@im.bot".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u@im.wechat".into(), consented: 1, users: vec![] }.save(&dir).unwrap();
        assert!(WechatConfig::load(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_language_setting_names_one_of_the_three_languages() {
        assert_eq!(chat_language("[chat]\nlanguage = \"ko\"\n"), Some(wechat_ilink::Lang::Ko));
        assert_eq!(chat_language("[chat]\nlanguage = zh\n"), Some(wechat_ilink::Lang::Zh));
        assert_eq!(chat_language("[chat]\nlanguage = \"EN\"\n"), Some(wechat_ilink::Lang::En));
        assert_eq!(chat_language("[chat]\nlanguage = \"fr\"\n"), None);
        assert_eq!(chat_language("language = \"ko\"\n"), None, "only the [chat] table counts");
    }

    #[test]
    fn chat_settings_come_from_the_chat_table_only() {
        let text = "approval_timeout_s = 5\n[chat]\napproval_timeout_s = 120 # two minutes\n[other]\nmax_threads_listed = 3\n";
        assert_eq!(chat_setting(text, "approval_timeout_s"), Some(120));
        assert_eq!(chat_setting(text, "max_threads_listed"), None);
    }

    #[test]
    fn discords_settings_are_bounded_and_checked() {
        let text = "[chat]\ndiscord_web_url = \"https://dc.example.ts.net/\"\ndiscord_status_interval_s = 1\ndiscord_identify_limit = 5000\ndiscord_home_server = \"123456789012345678\"\n";
        let options = discord_options(text);
        assert_eq!(options.front_url.as_deref(), Some("https://dc.example.ts.net/"));
        assert_eq!(options.status_interval, Duration::from_secs(5));
        assert_eq!(options.identify_limit, 900);
        assert_eq!(options.home_server.as_deref(), Some("123456789012345678"));
        let defaults = discord_options("[chat]\ndiscord_web_url = \"http://dc.example.ts.net/\"\ndiscord_home_server = \"my server\"\n");
        assert_eq!(defaults.front_url, None);
        assert_eq!(defaults.home_server, None);
        assert_eq!(defaults.identify_limit, 100);
        assert!(DISCORD_WARNING.contains("least private") && DISCORD_WARNING.contains("token"));
        assert_eq!(options.test_peer, None);
        let peer = discord_options("[chat]\ndiscord_test_peer = \"111\"\ndiscord_test_channel = \"222\"\n").test_peer;
        assert_eq!(peer, Some(discord::TestPeer { bot: "111".to_string(), channel: "222".to_string() }));
        assert_eq!(discord_options("[chat]\ndiscord_test_peer = \"111\"\n").test_peer, None);
        assert_eq!(discord_options("[chat]\ndiscord_test_peer = \"bot\"\ndiscord_test_channel = \"222\"\n").test_peer, None);
    }

    #[test]
    fn the_air_gap_is_read_from_the_user_level_file() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-airgap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "ragon_airgapped = \"on\"\n").unwrap();
        if std::env::var(ragon_airgapped::ENV_VAR).is_err() {
            assert!(user_airgapped(&file));
            std::fs::write(&file, "ragon_airgapped = \"off\"\n").unwrap();
            assert!(!user_airgapped(&file));
            assert!(!user_airgapped(&dir.join("missing.toml")));
        }
    }

    #[test]
    fn telegram_off_deletes_the_token_and_withdraws_the_pending_codes() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-tg-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TelegramConfig::new("123:abc".to_string()).save(&dir).unwrap();
        let code = store::issue_pairing_code(&dir).unwrap();
        assert_eq!(telegram_off(&dir, &[]), 0);
        assert!(TelegramConfig::load(&dir).is_none());
        assert!(!store::take_pairing_code(&dir, &code));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn single_and_primary_nodes_keep_bridge_commands_unchanged() {
        let scratch = std::env::temp_dir().join(format!("ragon-chat-role-primary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let browsed = std::sync::atomic::AtomicUsize::new(0);
        let browse = |_id: &str| {
            browsed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some("unexpected".to_string())
        };

        for (tag, content) in [
            ("missing", None),
            ("advertise-only", Some("{\"advertise\": true}\n")),
            ("primary", Some("{\"auth\": \"primary\"}\n")),
        ] {
            let home = scratch.join(tag).join("home");
            let codex_home = scratch.join(tag).join("codex-home");
            if let Some(json) = content {
                let file = home.join(".config/dreamference/node-advertise.json");
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, json).unwrap();
            }
            for cmd in [&["start"][..], &["serve"], &["telegram", "setup"], &["discord", "setup"]] {
                let args = words(cmd);
                assert!(check_primary_role(&args, &home, &browse).is_ok(), "{tag} {cmd:?}");
            }
            let env = Environment {
                codex_home: codex_home.clone(),
                home: home.clone(),
                ragon: PathBuf::from("/nonexistent/ragon"),
                accounts: None,
            };
            // Without configured adapters, `start` and `serve` still return 1 (not secondary exit 2).
            assert_eq!(run_cli_with_browse(&words(&["start"]), env.clone(), &browse).await, 1);
            assert_eq!(run_cli_with_browse(&words(&["serve"]), env, &browse).await, 1);
        }
        assert_eq!(browsed.load(std::sync::atomic::Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn secondary_node_refuses_bridge_commands_and_leaves_status_off_remove_alone() {
        let scratch = std::env::temp_dir().join(format!("ragon-chat-role-secondary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let home = scratch.join("home");
        let codex_home = scratch.join("codex-home");
        let pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        let file = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("{{\"primary\": \"{pin}\"}}\n")).unwrap();

        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let named_browse = |id: &str| {
            assert_eq!(id, pin);
            Some("primary-box".to_string())
        };
        let empty_browse = |id: &str| {
            assert_eq!(id, pin);
            None
        };

        for (cmd, rendered) in [
            (&["start"][..], "ragon chat start"),
            (&["serve"], "ragon chat serve"),
            (&["telegram", "setup"], "ragon chat telegram setup"),
            (&["discord", "setup"], "ragon chat discord setup"),
            (&["telegram", "group", "allow", "-100"], "ragon chat telegram group allow -100"),
            (&["wechat", "setup"], "ragon chat wechat setup"),
        ] {
            let args = words(cmd);
            assert_eq!(
                check_primary_role(&args, &home, &named_browse),
                Err(format!(
                    "Phone bridges run only on the primary node, primary-box; run `{rendered}` there."
                ))
            );
            assert_eq!(
                check_primary_role(&args, &home, &empty_browse),
                Err(format!(
                    "Phone bridges run only on the primary node, node-7c1e0c7a; run `{rendered}` there."
                ))
            );
            for bad in ["primary-box.local", "192.0.2.10", "fe80::1"] {
                assert_eq!(
                    check_primary_role(&args, &home, &|_| Some(bad.to_string())),
                    Err(format!(
                        "Phone bridges run only on the primary node, node-7c1e0c7a; run `{rendered}` there."
                    )),
                    "{bad}"
                );
            }
            let env = Environment {
                codex_home: codex_home.clone(),
                home: home.clone(),
                ragon: PathBuf::from("/nonexistent/ragon"),
                accounts: None,
            };
            assert_eq!(run_cli_with_browse(&args, env.clone(), &named_browse).await, 2);
            assert_eq!(run_cli_with_browse(&args, env, &empty_browse).await, 2);
        }
        // Nothing written: no unit file, no state dir, no token file.
        assert!(!home.join(".config/systemd/user").exists());
        assert!(!codex_home.exists());

        // T4: off, users, remove are never refused on a secondary (`status` and `stop` run under
        // the stand-in `systemctl` in `tests/secondary.rs` so unit tests never spawn real systemctl).
        let env = Environment {
            codex_home: codex_home.clone(),
            home: home.clone(),
            ragon: PathBuf::from("/nonexistent/ragon"),
            accounts: None,
        };
        let never_called = |_id: &str| -> Option<String> { panic!("browse must not run") };
        assert_eq!(run_cli_with_browse(&words(&["telegram", "users"]), env.clone(), &never_called).await, 0);
        assert_eq!(run_cli_with_browse(&words(&["discord", "users"]), env.clone(), &never_called).await, 0);
        assert_eq!(run_cli_with_browse(&words(&["telegram", "off"]), env.clone(), &never_called).await, 0);
        assert_eq!(run_cli_with_browse(&words(&["discord", "off"]), env.clone(), &never_called).await, 0);
        assert_eq!(run_cli_with_browse(&words(&["telegram", "remove", "42"]), env.clone(), &never_called).await, 1);
        assert_eq!(run_cli_with_browse(&words(&["discord", "remove", "123456789012345678"]), env, &never_called).await, 1);

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn the_group_commands_run_through_the_audited_store_on_the_primary() {
        let scratch = std::env::temp_dir().join(format!("ragon-chat-group-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let env = Environment { codex_home: scratch.join("codex-home"), home: scratch.join("home"), ragon: PathBuf::from("/nonexistent/ragon"), accounts: None };
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let run = async |v: &[&str]| run_cli(&words(v), env.clone()).await;
        assert_eq!(run(&["telegram", "group", "allow", "-100", "Room"]).await, 0);
        assert_eq!(run(&["telegram", "group", "members", "add", "-100", "42"]).await, 0);
        let groups = crate::groups::Groups::load(&env.dir());
        assert_eq!(groups.role("telegram:-100", "42", false), crate::groups::Role::Member);
        // Hostile or malformed input is refused and changes nothing.
        assert_eq!(run(&["telegram", "group", "allow", "bad id"]).await, 2);
        assert_eq!(run(&["telegram", "group", "bogus"]).await, 2);
        assert_eq!(run(&["telegram", "group", "members", "add", "-100", "a\nb"]).await, 1);
        assert_eq!(run(&["telegram", "group", "members", "remove", "-100", "42"]).await, 0);
        let groups = crate::groups::Groups::load(&env.dir());
        assert_eq!(groups.role("telegram:-100", "42", false), crate::groups::Role::AnswersOnly);
        let log = std::fs::read_to_string(env.dir().join("group-admin.log")).unwrap();
        assert_eq!(log.lines().count(), 3);
        // An unwritable audit log fails the command with the policy unchanged.
        std::fs::remove_file(env.dir().join("group-admin.log")).unwrap();
        std::fs::create_dir(env.dir().join("group-admin.log")).unwrap();
        assert_eq!(run(&["telegram", "group", "allow", "-200"]).await, 1);
        assert!(!crate::groups::Groups::load(&env.dir()).is_allowed("telegram:-200"));
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn supervised_serve_reads_node_secret_store_and_pauses_on_node_airgap_via_run_cli_supervised() {
        let root = std::env::temp_dir().join(format!("ragon-chat-sup-serve-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (home, node) = (root.join("home"), root.join("node"));
        for dir in [
            home.join(".ragon"),
            home.join(".config/dreamference"),
            node.join("secrets"),
            node.join("bridge-telegram"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // User home explicitly says air-gap `off`; node `config.toml` says `on` and must win.
        std::fs::write(home.join(".config/dreamference/config.toml"), "ragon_airgapped = \"off\"\n").unwrap();
        std::fs::write(node.join("config.toml"), "ragon_airgapped = \"on\"\n").unwrap();

        let env = Environment {
            codex_home: home.join(".ragon"),
            home: home.clone(),
            ragon: root.join("ragon"),
            accounts: Some(false),
        };
        let dirs = SupervisedDirs {
            chat_dir: Some(node.join("bridge-telegram")),
            node_dir: Some(node.clone()),
            state_dir: Some(node.join("state")),
        };

        // Legacy JSON token without a secret-store credential must not start a supervised `serve`.
        store::write_private(
            &TelegramConfig::path(&node.join("bridge-telegram")),
            r#"{"token":"111:legacy-json","consented":1,"users":[42]}"#,
        )
        .unwrap();
        assert_eq!(
            run_cli_supervised(&["serve".to_string()], env.clone(), dirs.clone()).await,
            1,
            "supervised serve must ignore legacy JSON tokens when the secret store has none"
        );

        // Once the machine secret store holds the bot token, `run_cli_supervised(["serve"])` finds it,
        // honors `node/config.toml`'s air-gap (`on`) with zero live Bot API traffic, and stays running.
        store::write_private(&node.join("secrets/telegram-bot-token"), "123456:node-secret\n").unwrap();
        assert!(dirs.load_telegram_for(&env).is_some());
        let running = tokio::spawn(async move {
            let args = ["serve".to_string()];
            run_cli_supervised(&args, env, dirs).await
        });
        let finished = tokio::time::timeout(Duration::from_millis(300), async {
            while !running.is_finished() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        running.abort();
        let _ = running.await;
        let _ = std::fs::remove_dir_all(&root);
        assert!(finished.is_err(), "supervised `ragon chat serve` exited early instead of staying up");
    }

    #[tokio::test]
    async fn supervised_serve_uses_node_bridge_dir_secret_roots_node_config_and_group_policy() {
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};
        use serde_json::{Value, json};

        #[derive(Default)]
        struct Standin {
            calls: Vec<(String, String)>,
            updates: VecDeque<Value>,
            sent: Vec<(i64, String)>,
        }

        let root = std::env::temp_dir().join(format!("ragon-chat-sup-serve-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (home, node) = (root.join("home"), root.join("node"));
        let bridge_dir = node.join("bridge-telegram");
        for dir in [
            home.join(".ragon/chat"),
            home.join(".config/dreamference"),
            node.join("secrets"),
            bridge_dir.clone(),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // Per-user files carry decoy values that supervised `serve` must not use.
        std::fs::write(
            home.join(".config/dreamference/config.toml"),
            "ragon_airgapped = \"off\"\n[chat]\napproval_timeout_s = 30\n",
        )
        .unwrap();
        store::write_private(
            &TelegramConfig::path(&home.join(".ragon/chat")),
            r#"{"token":"000:wrong-home-token","consented":1,"users":[]}"#,
        )
        .unwrap();
        // Node config starts air-gapped with distinct `[chat]` settings; `bridge-telegram` has a stale
        // legacy JSON token alongside paired user 4242, while the real token lives in `node/secrets/`.
        std::fs::write(
            node.join("config.toml"),
            "ragon_airgapped = \"on\"\n[chat]\napproval_timeout_s = 95\ntelegram_topics = false\n",
        )
        .unwrap();
        store::write_private(
            &TelegramConfig::path(&bridge_dir),
            r#"{"token":"111:stale-json-token","consented":7,"users":[4242]}"#,
        )
        .unwrap();
        store::write_private(&node.join("secrets/telegram-bot-token"), "777:node-secret-token\n").unwrap();

        let env = Environment {
            codex_home: home.join(".ragon"),
            home: home.clone(),
            ragon: root.join("ragon"),
            accounts: Some(false),
        };
        let dirs = SupervisedDirs {
            chat_dir: Some(bridge_dir.clone()),
            node_dir: Some(node.clone()),
            state_dir: Some(node.join("state")),
        };

        // Group commands write to `node/bridge-telegram`, matching what `serve_with_dirs` loads.
        assert_eq!(
            run_cli_supervised(
                &["telegram", "group", "allow", "-500", "Ops"].map(str::to_string),
                env.clone(),
                dirs.clone(),
            )
            .await,
            0
        );
        assert!(crate::groups::Groups::load(&bridge_dir).is_allowed("telegram:-500"));
        assert!(!crate::groups::Groups::load(&env.dir()).is_allowed("telegram:-500"));
        assert_eq!(
            hub_config_in(&dirs.user_config_for(&env), &dirs.dir_for(&env)).approval_timeout,
            Duration::from_secs(95)
        );

        let state = Arc::new(Mutex::new(Standin::default()));
        let state_srv = state.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_root = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let bot_srv = tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/{bot}/{method}",
                axum::routing::post(
                    move |axum::extract::Path((bot, method)): axum::extract::Path<(String, String)>,
                          axum::Json(body): axum::Json<Value>| {
                        let st = state_srv.clone();
                        async move {
                            st.lock().unwrap().calls.push((bot, method.clone()));
                            match method.as_str() {
                                "getMe" => axum::Json(json!({
                                    "ok": true,
                                    "result": { "id": 9, "is_bot": true, "username": "node_serve_bot" }
                                })),
                                "getUpdates" => {
                                    let next = st.lock().unwrap().updates.pop_front();
                                    if let Some(upd) = next {
                                        axum::Json(json!({ "ok": true, "result": [upd] }))
                                    } else {
                                        tokio::time::sleep(Duration::from_millis(50)).await;
                                        axum::Json(json!({ "ok": true, "result": [] }))
                                    }
                                }
                                "sendMessage" => {
                                    let cid = body["chat_id"].as_i64().unwrap_or_default();
                                    let text = body["text"].as_str().unwrap_or_default().to_string();
                                    st.lock().unwrap().sent.push((cid, text));
                                    axum::Json(json!({ "ok": true, "result": { "message_id": 1 } }))
                                }
                                _ => axum::Json(json!({ "ok": true, "result": true })),
                            }
                        }
                    },
                ),
            );
            let _ = axum::serve(listener, app).await;
        });

        let env_run = env.clone();
        let dirs_run = dirs.clone();
        let root_url = api_root.clone();
        let serve_task = tokio::spawn(async move {
            serve_with_dirs(&env_run, &dirs_run, None, &root_url).await
        });

        // 1. Node `config.toml` has `ragon_airgapped = "on"` (despite user `off`): zero Bot API calls.
        tokio::time::sleep(Duration::from_millis(180)).await;
        assert!(!serve_task.is_finished(), "serve exited prematurely");
        assert!(
            state.lock().unwrap().calls.is_empty(),
            "node config.toml air-gap must block Bot API calls even when user config is off"
        );

        // 2. Lift node air-gap and push `/help` from paired user 4242 (stored in `node/bridge-telegram`).
        state.lock().unwrap().updates.push_back(json!({
            "update_id": 1,
            "message": {
                "message_id": 1,
                "chat": { "id": 4242, "type": "private" },
                "from": { "id": 4242 },
                "text": "/help",
            }
        }));
        std::fs::write(
            node.join("config.toml"),
            "ragon_airgapped = \"off\"\n[chat]\napproval_timeout_s = 95\ntelegram_topics = false\n",
        )
        .unwrap();

        let mut got_help = false;
        for _ in 0..80 {
            {
                let st = state.lock().unwrap();
                if !st.calls.is_empty() {
                    assert!(
                        st.calls.iter().all(|(bot, _)| bot == "bot777:node-secret-token"),
                        "serve must use node secret-store token, got {:?}",
                        st.calls
                    );
                }
                got_help = st.sent.iter().any(|(cid, text)| *cid == 4242 && text.contains("/new"));
            }
            if got_help {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(got_help, "expected Hub reply to paired user 4242 from node/bridge-telegram");

        serve_task.abort();
        let _ = serve_task.await;
        bot_srv.abort();
        let _ = std::fs::remove_dir_all(&root);
    }
}
