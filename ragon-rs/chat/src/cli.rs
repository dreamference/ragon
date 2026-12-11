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

use crate::lines::Lang;
use crate::agent::AgentHandle;
use crate::agent::WebTarget;
use crate::hub::Hub;
use crate::hub::HubConfig;
use crate::store;
use crate::discord;
use crate::store::DiscordConfig;
use crate::store::DiscordState;
use crate::store::MatrixConfig;
use crate::store::TelegramConfig;
use crate::store::WechatConfig;
use crate::wechat_ilink;
use crate::telegram;

pub const UNIT_NAME: &str = "ragon-chat.service";

const USAGE: &str = "Usage: ragon chat start | stop | status | serve | telegram setup | telegram pair | telegram users | telegram remove <id> | telegram off | discord setup | discord pair | discord users | discord remove <id> | discord off | kakao setup | kakao pair | kakao users | kakao remove <key> | kakao off | wechat setup | wechat users | wechat remove <id> | wechat off | repos full-access on | repos full-access off";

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
    pub fn dir(&self) -> PathBuf {
        store::chat_dir(&self.codex_home)
    }

    /// Whether chats pair through accounts on this node.
    pub fn accounts_mode(&self) -> bool {
        crate::bindings::accounts_mode(&self.dir(), self.accounts)
    }

    fn user_config(&self) -> PathBuf {
        self.home.join(".config/dreamference/config.toml")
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
    let mut config = HubConfig::new(environment.dir());
    config.pair_interval = Duration::from_secs(2);
    let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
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
    config.settings_file = Some(environment.user_config());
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
    let takes = match (args.first().map(String::as_str), args.get(1).map(String::as_str)) {
        (Some("serve" | "start" | "stop" | "status"), _) => 1,
        (Some("telegram" | "discord" | "kakao"), Some("setup" | "pair" | "users" | "off")) => 2,
        (Some("telegram" | "discord" | "kakao"), Some("remove")) => 3,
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
    matches!(
        (args.first().map(String::as_str), args.get(1).map(String::as_str)),
        (Some("start" | "serve"), None) | (Some("telegram" | "discord" | "kakao" | "wechat"), Some("setup"))
    )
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
    match ragon_node_locator::node_role(home) {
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
    run_cli_with_browse(args, environment, &|_| None).await
}

pub async fn run_cli_with_browse(
    args: &[String],
    environment: Environment,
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
    let dir = environment.dir();
    match args.first().map(String::as_str) {
        Some("serve") => serve(&environment).await,
        Some("start") => start(&environment),
        // Disabled as well as stopped, so it stays off across a reboot until `ragon chat start`.
        Some("stop") => match systemctl(&["disable", "--now", UNIT_NAME]) {
            Ok(()) => {
                println!("Ragon chat bridge stopped; it stays off until `ragon chat start`.");
                0
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        },
        Some("status") => status(&dir, &environment.user_config(), &environment.home),
        Some("telegram") => match args.get(1).map(String::as_str) {
            Some("setup") => telegram_setup(&dir).await,
            Some("pair") => telegram_pair(&dir, environment.accounts_mode()),
            Some("users") => telegram_users(&dir),
            Some("remove") => match args.get(2) {
                Some(which) => telegram_remove(&dir, which),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => telegram_off(&dir),
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("wechat") => match args.get(1).map(String::as_str) {
            Some("setup") => wechat_setup(&dir, &environment.user_config(), environment.accounts_mode()).await,
            Some("users") => wechat_users(&dir, environment.accounts_mode()),
            Some("remove") => match args.get(2) {
                Some(which) => wechat_remove(&dir, which, environment.accounts_mode()),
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
            Some("setup") => discord_setup(&dir, &environment.user_config()).await,
            Some("pair") => discord_pair(&dir, environment.accounts_mode()),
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
        Some("kakao") => match args.get(1).map(String::as_str) {
            Some("setup") => kakao_setup(&environment),
            Some("pair") => kakao_pair(&dir, environment.accounts_mode()),
            Some("users") => kakao_users(&dir, environment.accounts_mode()),
            Some("remove") => match args.get(2) {
                Some(which) => kakao_remove(&dir, which, environment.accounts_mode()),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => kakao_off(&dir),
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

async fn serve(environment: &Environment) -> i32 {
    let dir = environment.dir();
    let telegram_config = TelegramConfig::load(&dir);
    let matrix_config = MatrixConfig::load(&dir);
    let discord_config = DiscordConfig::load(&dir);
    let kakao_config = crate::kakao::KakaoConfig::load(&dir);
    let wechat_config = WechatConfig::load(&dir);
    if telegram_config.is_none() && matrix_config.is_none() && discord_config.is_none() && kakao_config.is_none() && wechat_config.is_none() {
        eprintln!("No messenger is set up: run `ragon chat telegram setup`, `ragon chat discord setup`, `ragon chat wechat setup`, or `ragon-admin matrix start`.");
        return 1;
    }
    if let Some(line) = crate::bindings::settle_pairings(&dir, environment.accounts) {
        eprintln!("{line}");
    }
    let accounts = environment.accounts_mode();
    eprintln!("{}", mode_line(environment.accounts, accounts));
    let (agent, commands) = AgentHandle::channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let (inbound_tx, inbound) = mpsc::unbounded_channel();
    let user_config = environment.user_config();
    let state_for_users = ragon_web_server::auth::state_dir(&environment.codex_home);
    let ragon_for_users = environment.ragon.clone();
    let events_for_users = events_tx.clone();
    let mut config = hub_config(environment);
    if kakao_config.is_some() {
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        config.adapter_answer.insert(crate::kakao::ADAPTER.to_string(), kakao_answer_bound(&text));
    }
    let mut hub = Hub::new(config, agent, Box::new(move || user_airgapped(&user_config)));
    hub.enable_message_log();
    if accounts {
        let codex_home = environment.codex_home.clone();
        hub = hub.with_owner_account(Box::new(move || ragon_web_server::telegram_app::home_account(&codex_home)));
        hub = hub.with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget { state: state_for_users.clone(), ragon: Some(ragon_for_users.clone()), key: Some(key.to_string()) };
            tokio::spawn(crate::agent::run_link(target, commands, events_for_users.clone()));
            handle
        }));
    }
    let mut adapters = 0;
    if let Some(config) = telegram_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let api = telegram::TelegramApi::new(telegram::API_ROOT, &config.token);
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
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
        match telegram::start(api, dir.clone(), inbound_tx.clone(), out_rx, options).await {
            Ok(username) => eprintln!("ragon chat: Telegram: answering as @{username}"),
            Err(err) if err.description.contains("Unauthorized") => {
                eprintln!("ragon chat: Telegram refused the bot token ({err}); run `ragon chat telegram setup` again.")
            }
            Err(err) => eprintln!("ragon chat: Telegram is not answering yet ({err}); retrying."),
        }
        hub.add_adapter("telegram", out_tx);
        adapters += 1;
    }
    if let Some(config) = matrix_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        match crate::matrix::start(&config, dir.clone(), inbound_tx.clone(), out_rx, accounts).await {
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
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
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
    // setup; otherwise no socket is opened. It answers nothing unless the Kakao adapter is on.
    let hooks_config = crate::hooks::HooksConfig::load(&environment.home);
    let mut hooks_handler = crate::hooks::refuse_all();
    if let Some(config) = kakao_config {
        if hooks_config.is_none() {
            eprintln!("ragon chat: KakaoTalk is set up but the hooks listener is not: run `ragon-admin remote hooks on`; no Kakao request can arrive.");
        } else {
            let (out_tx, out_rx) = mpsc::unbounded_channel();
            let options = crate::kakao::Options { accounts, ..crate::kakao::Options::new(&config) };
            let adapter = crate::kakao::Kakao::new(dir.clone(), &config, inbound_tx.clone(), options);
            hooks_handler = adapter.handler();
            tokio::spawn(adapter.run(out_rx));
            hub.add_adapter(crate::kakao::ADAPTER, out_tx);
            adapters += 1;
            eprintln!("ragon chat: KakaoTalk: answering through the hooks listener");
        }
    }
    if let Some(config) = wechat_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let bot = wechat_ilink::start(&config, dir.clone(), inbound_tx.clone(), out_rx, accounts, chat_language(&text));
        hub.add_adapter("wechat", out_tx);
        adapters += 1;
        eprintln!("ragon chat: WeChat: answering as bot {bot}");
    }
    if adapters == 0 {
        return 1;
    }
    let _hooks = match hooks_config {
        None => None,
        Some(config) => match crate::hooks::start(config, hooks_handler).await {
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
    let target = WebTarget { state: ragon_web_server::auth::state_dir(&environment.codex_home), ragon: Some(environment.ragon.clone()), key: None };
    tokio::spawn(crate::agent::run_link(target, commands, events_tx));
    drop(inbound_tx);
    tokio::select! {
        () = hub.run(inbound, events) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    0
}

/// `[chat] kakao_answer_seconds` (default 150, between 30 and 180): KakaoTalk's answer bound, so the
/// answer, the 30 s grace and the 90 s final turn end inside the 5-minute callback (§5.4).
pub fn kakao_answer_bound(text: &str) -> Duration {
    Duration::from_secs(chat_setting(text, "kakao_answer_seconds").map_or(150, |s| s.clamp(30, 180)))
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

/// Whether any messenger is set up in the chat folder (`start` refuses without one).
fn a_messenger_is_set_up(dir: &Path) -> bool {
    TelegramConfig::load(dir).is_some() || MatrixConfig::load(dir).is_some() || DiscordConfig::load(dir).is_some() || WechatConfig::load(dir).is_some() || crate::kakao::KakaoConfig::load(dir).is_some()
}

fn start(environment: &Environment) -> i32 {
    let dir = environment.dir();
    if !a_messenger_is_set_up(&dir) {
        eprintln!(
            "No messenger is set up yet: run `ragon-admin matrix start` (private), `ragon chat telegram setup` (less private), `ragon chat discord setup` (least private) or `ragon chat wechat setup` (Tencent reads it) first."
        );
        return 1;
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

fn status(dir: &Path, user_config: &Path, home: &Path) -> i32 {
    let running = std::process::Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", UNIT_NAME])
        .status()
        .is_ok_and(|status| status.success());
    println!("Bridge: {}", if running { "running" } else { "not running (`ragon chat start`)" });
    match TelegramConfig::load(dir) {
        Some(config) => println!(
            "Telegram: on (less private), {} paired user(s){}",
            config.users.len(),
            if config.users.is_empty() { "; pair one with `ragon pair telegram`" } else { "" }
        ),
        None => println!("Telegram: off"),
    }
    match MatrixConfig::load(dir) {
        Some(config) => println!("Matrix: on (private), as {}, {} allowed user(s)", config.user_id, config.allowed.len()),
        None => println!("Matrix: off (`ragon-admin matrix start`)"),
    }
    match DiscordConfig::load(dir) {
        Some(config) => println!(
            "Discord: on (least private), gateway {}, {} paired user(s), {} connection(s) in the last 24 hours{}",
            store::GatewayStatus::describe(store::GatewayStatus::load(dir).as_ref(), running),
            config.users.len(),
            DiscordState::load(dir).identifies_today(store::now_secs()),
            if config.users.is_empty() { "; pair one with `ragon pair discord`" } else { "" }
        ),
        None => println!("Discord: off"),
    }
    let lang = std::fs::read_to_string(user_config).ok().and_then(|text| chat_language(&text)).unwrap_or(wechat_ilink::Lang::En);
    for line in vendor_status_lines(dir, lang) {
        println!("{line}");
    }
    hooks_status_line(home)
}

/// KW6: while the hooks name is on, the public handshake must present the node's current leaf. Prints
/// the line and returns the exit status: 1 for another certificate or none on the node (fail closed),
/// 0 otherwise (nothing answering is a warning: the bridge may simply not be running).
fn hooks_status_line(home: &Path) -> i32 {
    let Some(name) = crate::hooks::recorded_name(home) else { return 0 };
    let cert = crate::hooks::folder(home).join(crate::hooks::CERT_FILE);
    let leaf = crate::hooks::check_leaf(&format!("{name}:{}", crate::hooks::PUBLIC_PORT), &name, &cert);
    println!("{}", crate::hooks::leaf_line(&name, leaf));
    i32::from(matches!(leaf, crate::hooks::Leaf::Other | crate::hooks::Leaf::NoCertificate))
}

/// The status page's lines for KakaoTalk and WeChat (KW-8). A bridge that is on carries the
/// vendor-reads-your-messages warning on a line of its own, every time; one that is off says how to
/// turn it on and carries no warning.
pub fn vendor_status_lines(dir: &Path, lang: wechat_ilink::Lang) -> Vec<String> {
    use crate::lines::{Line, render};
    let mut out = Vec::new();
    match crate::kakao::KakaoConfig::load(dir) {
        Some(config) => {
            out.push(format!("KakaoTalk: on (Kakao reads the messages), {} paired user(s)", config.users.len()));
            out.push(format!("KakaoTalk: {}", render(&Line::VendorReadsKakao, lang)));
            out.push(format!("KakaoTalk: {}", render(&Line::GroupsUnsupported, lang)));
        }
        None => out.push("KakaoTalk: off".to_string()),
    }
    match WechatConfig::load(dir) {
        Some(config) => {
            out.push(format!("WeChat: on (Tencent reads the messages), {} paired user(s)", config.users.len()));
            out.push(format!("WeChat: {}", render(&Line::VendorReadsWeChat, lang)));
            out.push(format!("WeChat: {}", render(&Line::GroupsUnsupported, lang)));
            if let Some(line) = wechat_ilink::health_line(dir, lang) {
                out.push(format!("WeChat: {line}"));
            }
        }
        None => out.push("WeChat: off (`ragon chat wechat setup`)".to_string()),
    }
    out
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
struct TerminalIo {
    dir: PathBuf,
    png: Option<crate::private_file::PrivateFile>,
}

impl wechat_ilink::SetupIo for TerminalIo {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String> {
        read_line(prompt, secret)
    }
    fn show_qr(&mut self, content: &str) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        if content.len() > 4096 || content.chars().any(char::is_control) {
            return Err(Error::new(ErrorKind::InvalidData, "invalid QR content"));
        }
        let invalid = || Error::new(ErrorKind::InvalidData, "QR code too large");
        let code = ragon_web_server::qr::terminal(content).ok_or_else(invalid)?;
        let image = ragon_web_server::qr::png(content).ok_or_else(invalid)?;
        let dir = crate::private_file::Directory::open(&self.dir, true)?;
        let file = crate::private_file::PrivateFile::write(dir, "png", &image)?;
        println!("{code}");
        println!("The same code as an image: {}", file.path().display());
        println!("If it does not scan, open this address on the phone: {content}");
        self.png = Some(file);
        Ok(())
    }
}

/// The line after a successful `wechat setup`: with accounts the identity is paired by its
/// binding, not by setup.
fn wechat_setup_next(accounts: bool) -> &'static str {
    if accounts {
        "WeChat is on, but nobody is paired yet. Next: `ragon pair wechat` (it links this WeChat account to your Ragon account), then `ragon chat start`."
    } else {
        "WeChat is on, and this account is paired. Next: `ragon chat start`, then write to the bot in WeChat."
    }
}

async fn wechat_setup(dir: &Path, user_config: &Path, accounts: bool) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat wechat setup` asks for your consent at a terminal; run it in one.");
        return 1;
    }
    let text = std::fs::read_to_string(user_config).unwrap_or_default();
    let lang = chat_language(&text).unwrap_or(wechat_ilink::Lang::En);
    let mut io = TerminalIo { dir: dir.to_owned(), png: None };
    let result = wechat_ilink::setup(dir, wechat_ilink::API_ROOT, &wechat_ilink::api_root, lang, wechat_ilink::SetupTiming::default(), &mut io).await;
    match result {
        wechat_ilink::SetupResult::Bound(_) => {
            println!("{}", wechat_setup_next(accounts));
            0
        }
        wechat_ilink::SetupResult::NoConsent => 1,
        wechat_ilink::SetupResult::Failed(why) => {
            eprintln!("{why}");
            1
        }
    }
}

fn wechat_users(dir: &Path, accounts: bool) -> i32 {
    let Some(config) = WechatConfig::load(dir) else {
        println!("WeChat is off.");
        return 0;
    };
    // With accounts an identity is paired only by its binding; `users` of wechat.json does not count there.
    let users: Vec<String> = if accounts { crate::bindings::Bindings::load(dir).identities("wechat") } else { config.users.iter().cloned().collect() };
    if users.is_empty() {
        println!("{}", if accounts { "No paired users: `ragon pair wechat`." } else { "No paired users: run `ragon chat wechat setup` again." });
    }
    users.iter().for_each(|user| println!("{user}"));
    0
}

fn wechat_remove(dir: &Path, which: &str, accounts: bool) -> i32 {
    let Some(mut config) = WechatConfig::load(dir) else {
        eprintln!("WeChat is off.");
        return 1;
    };
    if accounts {
        let mut bindings = match crate::bindings::Bindings::load_strict(dir) {
            Ok(bindings) => bindings,
            Err(err) => { eprintln!("Cannot read chat pairings: {err}"); return 1 }
        };
        if !bindings.remove("wechat", which) {
            eprintln!("{which} is not paired.");
            return 1;
        }
        if let Err(err) = bindings.save(dir) {
            eprintln!("{err}");
            return 1;
        }
        println!("{which} can no longer use the bot: this bridge dropped its binding and the key with it. The account's session list still shows the binding until it is revoked where you signed in.");
        return 0;
    }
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

fn remove_wechat_files(path: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind;
    let dir = match crate::private_file::Directory::open(path, false) {
        Ok(dir) => dir,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    crate::bindings::Bindings::change(&dir, |bindings| {
        // Withdraw consent first. A failed cleanup can then be retried with delivery disabled.
        for name in ["wechat.json", "wechat-state.json"] {
            match dir.remove(name) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        Ok(bindings.remove_kind("wechat") > 0)
    })
}

fn wechat_off(dir: &Path) -> i32 {
    if let Err(err) = remove_wechat_files(dir) {
        eprintln!("WeChat is NOT off: {err}. Fix that and run `ragon chat wechat off` again.");
        return 1;
    }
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

#[cfg(unix)]
fn stdin_is_terminal() -> bool {
    unsafe { libc::isatty(0) == 1 }
}

#[cfg(not(unix))]
fn stdin_is_terminal() -> bool {
    false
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
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    #[cfg(unix)]
    if let Some(saved) = saved {
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &saved);
        }
        println!();
    }
    read.ok().filter(|n| *n > 0).map(|_| line.trim().to_string())
}

async fn telegram_setup(dir: &Path) -> i32 {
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
    // A new token (after /revoke) keeps the paired users.
    let mut config = TelegramConfig::new(token);
    if let Some(previous) = TelegramConfig::load(dir) {
        config.users = previous.users;
    }
    if let Err(err) = config.save(dir) {
        eprintln!("Could not save the token: {err}");
        return 1;
    }
    let username = me.get("username").and_then(serde_json::Value::as_str).unwrap_or_default();
    println!("Telegram is on, as @{username}. Next: `ragon pair telegram`, then `ragon chat start`.");
    0
}

fn telegram_pair(dir: &Path, accounts: bool) -> i32 {
    if !accounts {
        if TelegramConfig::load(dir).is_none() {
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

fn telegram_users(dir: &Path) -> i32 {
    match TelegramConfig::load(dir) {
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

fn telegram_remove(dir: &Path, which: &str) -> i32 {
    let Some(mut config) = TelegramConfig::load(dir) else {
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
    match config.save(dir) {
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

fn telegram_off(dir: &Path) -> i32 {
    let _ = std::fs::remove_file(TelegramConfig::path(dir));
    store::withdraw_pairing_codes(dir);
    println!(
        "Telegram is off: the token and the pairings are deleted. Revoke the token in @BotFather (/revoke) too.\n\
         A running bridge stops reading Telegram at once; restart it (`ragon chat start`) to drop the adapter entirely."
    );
    0
}

// -- KakaoTalk (spec KAKAO_WECHAT §5.1, row KW7b) ----------------------------------------------

/// The consent text, in the three languages of the adapter's lines (spec §2). The Korean and Chinese
/// texts wait for the two-model check (KW-9).
pub fn kakao_warning(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "KakaoTalk is the less private way to reach Ragon:\n\
- everything you send to Ragon in KakaoTalk, and every answer, passes through Kakao's servers in plain text;\n\
- Kakao can read and keep it under its terms and Korean law;\n\
- answers may contain your mail, files and code that Ragon reads.\n\
For a private chat, use Signal (`ragon signal setup`) or Matrix (`ragon-admin matrix start`) instead.",
        Lang::Ko => "카카오톡은 Ragon에 연결하는 덜 비공개적인 방법입니다:\n\
- 카카오톡에서 Ragon에 보내는 모든 메시지와 모든 답변은 카카오 서버를 평문으로 거칩니다;\n\
- 카카오는 약관과 한국 법에 따라 이를 읽고 보관할 수 있습니다;\n\
- 답변에는 Ragon이 읽는 메일, 파일, 코드가 들어 있을 수 있습니다.\n\
비공개 대화를 원하면 Signal(`ragon signal setup`) 또는 Matrix(`ragon-admin matrix start`)를 사용하세요.",
        Lang::Zh => "KakaoTalk 是连接 Ragon 的较不私密的方式:\n\
- 您在 KakaoTalk 中发给 Ragon 的所有内容和每条回答,都以明文经过 Kakao 的服务器;\n\
- Kakao 可以依其条款和韩国法律读取并保存这些内容;\n\
- 回答中可能包含 Ragon 读取的邮件、文件和代码。\n\
如需私密聊天,请改用 Signal(`ragon signal setup`)或 Matrix(`ragon-admin matrix start`)。",
    }
}

fn kakao_lang() -> Lang {
    let tag = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty())).unwrap_or_default().to_lowercase();
    if tag.starts_with("ko") {
        Lang::Ko
    } else if tag.starts_with("zh") {
        Lang::Zh
    } else {
        Lang::En
    }
}

/// A bot id as the chatbot admin center shows it: letters, digits, `-`, `_`, at most 64.
pub fn valid_bot_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// A DNS name (labels of letters, digits and `-`, 4 to 253 characters, with a dot).
fn valid_host(host: &str) -> bool {
    host.len() >= 4
        && host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-') && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// The hooks name `ragon-admin remote hooks on` recorded (`host` in `hooks.json`), if it is a DNS name.
fn hooks_host(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(crate::hooks::folder(home).join(crate::hooks::SETTINGS_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("host")?.as_str().map(str::to_string).filter(|host| valid_host(host))
}

const KAKAO_BLOCKS: &str = "In the chatbot admin center (https://chatbot.kakao.com), make one skill with that URL and three blocks that call it:\n\
1. Fallback (every message): callback on;\n\
2. Approve / Decline (the quick-reply texts `/approve <code>` and `/decline <code>`): callback on;\n\
3. Answer (the quick-reply text `/answer`): callback off.\n\
Deploy the bot (it takes up to 30 minutes), add the channel as a friend in KakaoTalk, then pair.";

fn kakao_setup(environment: &Environment) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat kakao setup` asks for your consent and the bot id at a terminal; run it in one.");
        return 1;
    }
    let hooks = crate::hooks::HooksConfig::load(&environment.home);
    let host = hooks_host(&environment.home);
    kakao_setup_with(
        &environment.dir(),
        hooks.as_ref(),
        host.as_deref(),
        kakao_lang(),
        &mut |prompt| read_line(prompt, false),
        &mut |line| println!("{line}"),
        &mut |line| eprintln!("{line}"),
    )
}

/// The setup, with its terminal and the hooks setup given: nothing is asked or saved before the
/// hooks listener is set up, the consent is a typed `yes`, and a bot id that does not look like one
/// saves nothing.
pub fn kakao_setup_with(
    dir: &Path,
    hooks: Option<&crate::hooks::HooksConfig>,
    host: Option<&str>,
    lang: Lang,
    ask: &mut dyn FnMut(&str) -> Option<String>,
    say: &mut dyn FnMut(&str),
    complain: &mut dyn FnMut(&str),
) -> i32 {
    let Some(hooks) = hooks else {
        complain("KakaoTalk reaches this node through the hooks name on your relay box, and it is not set up: run `ragon-admin remote setup` (once), then `ragon-admin remote hooks on`, then this command again. There is no other way in: no public port on this machine and no third-party tunnel.");
        return 1;
    };
    say(&format!("{}\n", kakao_warning(lang)));
    if ask("Type yes to turn KakaoTalk on: ").as_deref().map(str::trim) != Some("yes") {
        say("KakaoTalk stays off.");
        return 1;
    }
    say("\nThe bot id is shown in the chatbot admin center (https://chatbot.kakao.com) under your bot.");
    let Some(bot_id) = ask("Bot id: ").map(|id| id.trim().to_string()).filter(|id| valid_bot_id(id)) else {
        complain("That does not look like a bot id (letters, digits, - and _ only).");
        return 1;
    };
    // The pairings belong to one bot (a `botUserKey` differs between bots): a new bot starts empty.
    let mut config = crate::kakao::KakaoConfig::new(&bot_id);
    if let Some(previous) = crate::kakao::KakaoConfig::load(dir).filter(|previous| previous.bot_id == bot_id) {
        config.users = previous.users;
        config.callback_hosts = previous.callback_hosts;
    } else {
        crate::kakao::withdraw_pairing_codes(dir);
        crate::bindings::drop_kind(dir, crate::kakao::ADAPTER);
    }
    if let Err(err) = config.save(dir) {
        complain(&format!("Could not save the setup: {err}"));
        return 1;
    }
    let name = host.unwrap_or("<your hooks name>");
    say(&format!("\nKakaoTalk is on for bot {bot_id}. The skill URL to paste there (it holds a secret: keep it private):\n\n    https://{name}{}\n\n{KAKAO_BLOCKS}", hooks.skill_path()));
    if host.is_none() {
        say("(`hooks.json` does not name the hooks host yet; use the name `ragon-admin remote hooks status` shows.)");
    }
    say("\nNext: `ragon pair kakao` (or `ragon chat kakao pair` on a node without accounts), then `ragon chat start`.");
    0
}

fn kakao_pair(dir: &Path, accounts: bool) -> i32 {
    if !accounts {
        if crate::kakao::KakaoConfig::load(dir).is_none() {
            eprintln!("KakaoTalk is off: run `ragon chat kakao setup` first.");
            return 1;
        }
        return match crate::kakao::issue_pairing_code(dir) {
            Ok(code) => {
                println!("Send this to your channel in KakaoTalk within 10 minutes:\n\n    /pair {code}\n\nThe code works once.");
                0
            }
            Err(err) => {
                eprintln!("Could not write a pairing code: {err}");
                1
            }
        };
    }
    eprintln!("KakaoTalk chats pair to a Ragon account now: run `ragon pair kakao` where you are signed in, then send the code to the channel as `/pair <code>`.");
    1
}

fn kakao_users(dir: &Path, accounts: bool) -> i32 {
    let Some(config) = crate::kakao::KakaoConfig::load(dir) else {
        println!("KakaoTalk is off.");
        return 0;
    };
    // With accounts a key is paired only by its binding; `users` of kakao.json does not count there.
    let users: Vec<String> = if accounts { crate::bindings::Bindings::load(dir).identities(crate::kakao::ADAPTER) } else { config.users.into_iter().collect() };
    if users.is_empty() {
        println!("No paired users: `ragon pair kakao`.");
    }
    for user in users {
        println!("{user}");
    }
    0
}

fn kakao_remove(dir: &Path, which: &str, accounts: bool) -> i32 {
    let Some(mut config) = crate::kakao::KakaoConfig::load(dir) else {
        eprintln!("KakaoTalk is off.");
        return 1;
    };
    if !crate::kakao::valid_user_key(which) {
        eprintln!("That is not a KakaoTalk user key, as `ragon chat kakao users` lists them.");
        return 2;
    }
    if accounts {
        let mut bindings = crate::bindings::Bindings::load(dir);
        if !bindings.remove(crate::kakao::ADAPTER, which) {
            eprintln!("{which} is not paired.");
            return 1;
        }
        if let Err(err) = bindings.save(dir) {
            eprintln!("{err}");
            return 1;
        }
        println!("{which} can no longer use the bot: this bridge dropped its binding and the key with it. The account's session list still shows the binding until it is revoked where you are signed in.");
        return 0;
    }
    if !config.users.remove(which) {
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

fn kakao_off(dir: &Path) -> i32 {
    let _ = std::fs::remove_file(crate::kakao::KakaoConfig::path(dir));
    crate::kakao::withdraw_pairing_codes(dir);
    crate::bindings::drop_kind(dir, crate::kakao::ADAPTER);
    println!(
        "KakaoTalk is off: the setup, the pairings and the pending codes are deleted. Remove the skill and the deploy in the chatbot admin center too.\n\
         A running bridge stops answering Kakao requests at once; restart it (`ragon chat start`) to drop the adapter entirely."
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

    fn status_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-chat-status-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn kw8_the_status_page_carries_the_vendor_warning_while_a_bridge_is_on_and_not_when_it_is_off() {
        use wechat_ilink::Lang;
        let dir = status_dir("kw8");
        let off = vendor_status_lines(&dir, Lang::En).join("\n");
        assert!(off.contains("KakaoTalk: off") && off.contains("WeChat: off"), "{off}");
        assert!(!off.contains("reads every message"), "no warning for a bridge that is off: {off}");
        assert!(!a_messenger_is_set_up(&dir));

        let kakao = crate::kakao::KakaoConfig { bot_id: "b".into(), consented: 5, users: Default::default(), callback_hosts: Vec::new() };
        kakao.save(&dir).unwrap();
        let wechat = WechatConfig { bot_token: "t".into(), ilink_bot_id: "i".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u".into(), consented: 5, users: vec!["u".into()] };
        wechat.save(&dir).unwrap();
        assert!(a_messenger_is_set_up(&dir));
        let on = vendor_status_lines(&dir, Lang::En);
        assert!(on.contains(&"KakaoTalk: Warning: KakaoTalk reads every message you and Ragon exchange.".to_string()), "{on:?}");
        assert!(on.contains(&"WeChat: Warning: Tencent reads every message you and Ragon exchange.".to_string()), "{on:?}");
        // Always on screen, in the three languages, and the missing-groups line beside it (KW-5).
        for lang in [Lang::Ko, Lang::Zh] {
            let text = vendor_status_lines(&dir, lang).join("\n");
            assert!(text.contains(&crate::lines::render(&crate::lines::Line::VendorReadsKakao, lang)), "{text}");
            assert!(text.contains(&crate::lines::render(&crate::lines::Line::VendorReadsWeChat, lang)), "{text}");
            assert!(text.contains(&crate::lines::render(&crate::lines::Line::GroupsUnsupported, lang)), "{text}");
        }
        // A consent of 0 is "not set up": no bridge, so no status of one that is on.
        crate::kakao::KakaoConfig { consented: 0, ..kakao }.save(&dir).unwrap();
        assert!(vendor_status_lines(&dir, Lang::En).join("\n").contains("KakaoTalk: off"));
    }

    #[test]
    fn a_command_refuses_an_unknown_flag_and_a_stray_word() {
        let words = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for command in [&["serve"][..], &["start"], &["stop"], &["status"], &["kakao", "setup"], &["kakao", "pair"], &["kakao", "users"], &["kakao", "off"], &["telegram", "setup"], &["telegram", "pair"], &["telegram", "users"], &["telegram", "off"], &["discord", "setup"], &["discord", "pair"], &["discord", "users"], &["discord", "off"]] {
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
        assert!(has_extra_words(&words(&["kakao", "remove", "k1", "--bogus-flag"])));
        assert!(!has_extra_words(&words(&["kakao", "remove", "k1"])));
        assert!(is_bridge_command(&words(&["kakao", "setup"])), "setup starts a bridge: a secondary node refuses it");
        assert!(!is_bridge_command(&words(&["kakao", "users"])));
    }

    fn kakao_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-kakao-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SECRET: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-abcde";

    /// Runs the setup with scripted answers; returns (exit code, what it said, what it complained of).
    fn run_kakao_setup(dir: &Path, hooks: bool, host: Option<&str>, lang: Lang, answers: &[&str]) -> (i32, String, String, usize) {
        let config = crate::hooks::HooksConfig::new(3110, PathBuf::from("c"), PathBuf::from("k"), SECRET).filter(|_| hooks);
        let mut answers: Vec<String> = answers.iter().rev().map(|a| a.to_string()).collect();
        let mut asked = 0;
        let (mut said, mut complained) = (String::new(), String::new());
        let code = kakao_setup_with(
            dir,
            config.as_ref(),
            host,
            lang,
            &mut |_| {
                asked += 1;
                answers.pop()
            },
            &mut |line| said.push_str(&format!("{line}\n")),
            &mut |line| complained.push_str(&format!("{line}\n")),
        );
        (code, said, complained, asked)
    }

    #[test]
    fn kakao_setup_needs_the_hooks_setup_then_a_typed_yes_and_a_plain_bot_id() {
        let dir = kakao_dir("setup");
        // No hooks setup: it refuses before asking anything, names the command, and saves nothing.
        let (code, _, complained, asked) = run_kakao_setup(&dir, false, None, Lang::En, &["yes", "bot-1"]);
        assert_eq!((code, asked), (1, 0));
        assert!(complained.contains("ragon-admin remote hooks on"), "{complained}");
        assert!(!crate::kakao::KakaoConfig::path(&dir).exists());
        // Anything but a typed yes leaves it off, and the warning names Kakao reading the messages.
        for answer in ["", "y", "YES", "no"] {
            let (code, said, _, _) = run_kakao_setup(&dir, true, Some("hooks.example.org"), Lang::En, &[answer, "bot-1"]);
            assert_eq!(code, 1, "{answer:?}");
            assert!(said.contains("Kakao can read and keep it") && said.contains("stays off"), "{said}");
            assert!(!crate::kakao::KakaoConfig::path(&dir).exists());
        }
        // A bot id that is not one saves nothing.
        for bad in ["", "a b", "a/b", "../x", &"x".repeat(65)] {
            let (code, ..) = run_kakao_setup(&dir, true, Some("hooks.example.org"), Lang::En, &["yes", bad]);
            assert_eq!(code, 1, "{bad:?}");
            assert!(!crate::kakao::KakaoConfig::path(&dir).exists(), "{bad:?}");
        }
        // The good run saves a private file with the consent time, and prints the skill URL once.
        let (code, said, _, _) = run_kakao_setup(&dir, true, Some("hooks.example.org"), Lang::En, &["yes", "bot-1"]);
        assert_eq!(code, 0);
        assert!(said.contains(&format!("https://hooks.example.org/kakao/{SECRET}")), "{said}");
        assert!(said.contains("Fallback") && said.contains("Approve / Decline") && said.contains("Answer"), "the three blocks");
        let config = crate::kakao::KakaoConfig::load(&dir).unwrap();
        assert_eq!(config.bot_id, "bot-1");
        assert!(config.consented > 0 && config.users.is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(crate::kakao::KakaoConfig::path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn kakao_setup_for_another_bot_drops_the_old_bots_pairings_and_the_same_bot_keeps_them() {
        let dir = kakao_dir("rebot");
        run_kakao_setup(&dir, true, Some("hooks.example.org"), Lang::En, &["yes", "bot-1"]);
        let mut config = crate::kakao::KakaoConfig::load(&dir).unwrap();
        config.users.insert("alice".into());
        config.save(&dir).unwrap();
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("kakao", "alice", crate::bindings::Binding { username: "acct-1".into(), key: "sk-1".into(), chat: "kakao:alice".into() });
        bindings.bind("telegram", "7", crate::bindings::Binding { username: "acct-1".into(), key: "sk-2".into(), chat: "telegram:7".into() });
        bindings.save(&dir).unwrap();
        let code = crate::kakao::issue_pairing_code(&dir).unwrap();
        // The same bot again: everything stays.
        run_kakao_setup(&dir, true, None, Lang::En, &["yes", "bot-1"]);
        assert!(crate::kakao::KakaoConfig::load(&dir).unwrap().users.contains("alice"));
        assert!(crate::bindings::Bindings::load(&dir).get("kakao", "alice").is_some());
        // Another bot: a `botUserKey` differs between bots, so nothing carries over; Telegram's binding stays.
        run_kakao_setup(&dir, true, None, Lang::En, &["yes", "bot-2"]);
        assert!(crate::kakao::KakaoConfig::load(&dir).unwrap().users.is_empty());
        let bindings = crate::bindings::Bindings::load(&dir);
        assert!(bindings.get("kakao", "alice").is_none() && bindings.get("telegram", "7").is_some());
        assert!(!crate::kakao::pairing_dir(&dir).join(&code).exists() || std::fs::read_dir(crate::kakao::pairing_dir(&dir)).map_or(0, Iterator::count) == 0);
    }

    #[test]
    fn the_consent_is_said_in_each_language_and_names_the_vendor() {
        for lang in [Lang::En, Lang::Ko, Lang::Zh] {
            let text = kakao_warning(lang);
            assert!(text.contains("Kakao") || text.contains("카카오"), "{text}");
            assert!(text.contains("Signal"), "points at a private way");
        }
        let (_, said, _, _) = run_kakao_setup(&kakao_dir("lang"), true, None, Lang::Ko, &["no"]);
        assert!(said.contains("카카오톡"));
    }

    #[test]
    fn kakao_pair_issues_a_local_code_only_without_accounts_and_only_after_setup() {
        let dir = kakao_dir("pair");
        assert_eq!(kakao_pair(&dir, false), 1, "off: no code");
        assert!(!crate::kakao::pairing_dir(&dir).exists());
        crate::kakao::KakaoConfig::new("bot-1").save(&dir).unwrap();
        assert_eq!(kakao_pair(&dir, true), 1, "with accounts the code comes from `ragon pair kakao`");
        assert!(!crate::kakao::pairing_dir(&dir).exists());
        assert_eq!(kakao_pair(&dir, false), 0);
        assert!(crate::kakao::pairing_dir(&dir).is_dir());
    }

    #[test]
    fn kakao_users_remove_and_off_cut_a_key_off_in_both_modes() {
        let dir = kakao_dir("users");
        assert_eq!(kakao_remove(&dir, "alice", false), 1, "off");
        let mut config = crate::kakao::KakaoConfig::new("bot-1");
        config.users.insert("alice".into());
        config.save(&dir).unwrap();
        assert_eq!(kakao_remove(&dir, "../x", false), 2);
        assert_eq!(kakao_remove(&dir, "nobody", false), 1);
        assert_eq!(kakao_remove(&dir, "alice", false), 0);
        assert!(crate::kakao::KakaoConfig::load(&dir).unwrap().users.is_empty());
        // With accounts the binding is what pairs a key: remove drops it (and its key), the file's list is not consulted.
        config.users.insert("alice".into());
        config.save(&dir).unwrap();
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("kakao", "bob", crate::bindings::Binding { username: "acct-1".into(), key: "sk-1".into(), chat: "kakao:bob".into() });
        bindings.save(&dir).unwrap();
        assert_eq!(kakao_remove(&dir, "alice", true), 1, "alice has no binding");
        assert_eq!(kakao_remove(&dir, "bob", true), 0);
        assert!(crate::bindings::Bindings::load(&dir).is_empty());
        assert_eq!(kakao_users(&dir, true), 0);
        // Off deletes the setup, the codes and every kakao binding; other kinds stay.
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("kakao", "bob", crate::bindings::Binding { username: "acct-1".into(), key: "sk-1".into(), chat: "kakao:bob".into() });
        bindings.bind("matrix", "@a:b", crate::bindings::Binding { username: "acct-1".into(), key: "sk-2".into(), chat: "matrix:!r".into() });
        bindings.save(&dir).unwrap();
        crate::kakao::issue_pairing_code(&dir).unwrap();
        assert_eq!(kakao_off(&dir), 0);
        assert!(crate::kakao::KakaoConfig::load(&dir).is_none() && !crate::kakao::KakaoConfig::path(&dir).exists());
        let bindings = crate::bindings::Bindings::load(&dir);
        assert!(bindings.get("kakao", "bob").is_none() && bindings.get("matrix", "@a:b").is_some());
        assert!(std::fs::read_dir(crate::kakao::pairing_dir(&dir)).map_or(0, Iterator::count) == 0, "no pending code survives");
        assert_eq!(kakao_pair(&dir, false), 1, "off again: no new code");
    }

    #[test]
    fn a_bot_id_and_a_hooks_host_are_checked() {
        assert!(valid_bot_id("abc-DEF_1") && !valid_bot_id("") && !valid_bot_id("a.b") && !valid_bot_id("a b"));
        assert!(valid_host("hooks.example.org") && !valid_host("localhost") && !valid_host("a..b") && !valid_host("-a.b") && !valid_host("a b.c") && !valid_host("x.y/z"));
    }

    /// Without accounts `ragon chat <telegram|discord> pair` issues a local code as in 0.9.7; with
    /// accounts it points at `ragon pair`.
    #[test]
    fn the_bridge_pair_commands_issue_a_local_code_only_without_accounts() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TelegramConfig::new("t".to_string()).save(&dir).unwrap();
        DiscordConfig::new("d".to_string(), "1".to_string()).save(&dir).unwrap();
        assert_eq!(telegram_pair(&dir, true), 1);
        assert_eq!(discord_pair(&dir, true), 1);
        assert!(!dir.join("pairing").exists() && !dir.join("discord/pairing").exists());
        assert_eq!(telegram_pair(&dir, false), 0);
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

    #[test]
    fn wechat_off_reports_a_failed_cleanup_and_does_not_say_off() {
        let dir = kakao_dir("wechat-off-fail");
        // A config path that cannot be removed as a file: a directory with something in it.
        std::fs::create_dir_all(WechatConfig::path(&dir).join("x")).unwrap();
        assert_eq!(wechat_off(&dir), 1);
        std::fs::remove_dir_all(WechatConfig::path(&dir)).unwrap();
        assert_eq!(wechat_off(&dir), 0);
    }

    #[cfg(unix)]
    #[test]
    fn wechat_off_reports_a_failed_pairing_rewrite() {
        use std::os::unix::fs::PermissionsExt;
        let dir = kakao_dir("wechat-off-save-error");
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("wechat", "u", crate::bindings::Binding { username: "acct-1".into(), key: "key".into(), chat: "wechat:u".into() });
        bindings.save(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let denied = std::fs::File::create(dir.join("probe")).is_err();
        let result = wechat_off(&dir);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if denied {
            assert_eq!(result, 1);
            assert_eq!(crate::bindings::Bindings::load_strict(&dir).unwrap(), bindings);
        }
        assert_eq!(wechat_off(&dir), 0);
    }

    #[test]
    fn wechat_off_fails_when_the_pairing_file_is_unreadable_or_garbled() {
        let dir = kakao_dir("wechat-off-garbled");
        std::fs::write(dir.join("bindings.json"), "{ not json").unwrap();
        assert_eq!(wechat_off(&dir), 1, "a pairing file that cannot be parsed is not 'off'");
        assert!(dir.join("bindings.json").exists());
        std::fs::remove_file(dir.join("bindings.json")).unwrap();
        // An existing path that cannot be read as a file (a directory).
        std::fs::create_dir(dir.join("bindings.json")).unwrap();
        assert_eq!(wechat_off(&dir), 1, "an unreadable pairing file is not 'off'");
        std::fs::remove_dir(dir.join("bindings.json")).unwrap();
        assert_eq!(wechat_off(&dir), 0, "no pairing file is off");
    }

    #[test]
    fn the_qr_step_creates_a_private_chat_directory_first() {
        use wechat_ilink::SetupIo;
        let base = kakao_dir("wechat-qr-absent");
        let chat = base.join("not-yet").join("chat");
        let mut io = TerminalIo { dir: chat.clone(), png: None };
        io.show_qr("https://example.test/x").unwrap();
        let image = io.png.as_ref().unwrap().path();
        assert_eq!(std::fs::read(&image).unwrap(), ragon_web_server::qr::png("https://example.test/x").unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&chat).unwrap().permissions().mode() & 0o777, 0o700);
            assert_eq!(std::fs::metadata(&image).unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(io);
        assert!(!image.exists());
    }

    #[test]
    fn wechat_setup_in_accounts_mode_does_not_claim_a_pairing() {
        assert!(wechat_setup_next(true).contains("ragon pair wechat") && wechat_setup_next(true).contains("nobody is paired"));
        assert!(wechat_setup_next(false).contains("is paired"));
    }

    #[test]
    fn simultaneous_setups_only_clean_up_their_own_qr() {
        use wechat_ilink::SetupIo;
        let dir = kakao_dir("two-wechat-setups");
        let mut first = TerminalIo { dir: dir.clone(), png: None };
        let mut second = TerminalIo { dir, png: None };
        for invalid in ["x".repeat(4097), "https://example.test/\x1b[2J".to_owned(), "x".repeat(4096)] {
            assert!(first.show_qr(&invalid).is_err());
            assert!(first.png.is_none());
            assert_eq!(std::fs::read_dir(&first.dir).unwrap().count(), 0);
        }
        first.show_qr("https://example.test/first").unwrap();
        second.show_qr("https://example.test/second").unwrap();
        let image = second.png.as_ref().unwrap().path();
        assert_ne!(first.png.as_ref().unwrap().path(), image);
        drop(first);
        assert_eq!(std::fs::read(image).unwrap(), ragon_web_server::qr::png("https://example.test/second").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn the_qr_does_not_follow_a_substituted_chat_directory() {
        use std::os::unix::fs::symlink;
        use wechat_ilink::SetupIo;
        let base = kakao_dir("qr-link");
        let target = base.join("outside");
        std::fs::create_dir(&target).unwrap();
        let chat = base.join("chat");
        symlink(&target, &chat).unwrap();
        let mut io = TerminalIo { dir: chat, png: None };
        assert!(io.show_qr("https://example.test/x").is_err());
        assert!(io.png.is_none());
        assert_eq!(std::fs::read_dir(target).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn wechat_off_refuses_linked_pairings_and_qr_cleanup_stays_in_its_directory() {
        use std::os::unix::fs::symlink;
        use wechat_ilink::SetupIo;
        let base = kakao_dir("wechat-swap");
        let chat = base.join("chat");
        let outside = base.join("outside");
        std::fs::create_dir(&outside).unwrap();
        let mut io = TerminalIo { dir: chat.clone(), png: None };
        io.show_qr("https://example.test/one").unwrap();
        let image = io.png.as_ref().unwrap().path();
        let name = image.file_name().unwrap();
        std::fs::rename(&chat, base.join("original")).unwrap();
        symlink(&outside, &chat).unwrap();
        std::fs::write(outside.join(name), b"sentinel").unwrap();
        drop(io);
        assert_eq!(std::fs::read(outside.join(name)).unwrap(), b"sentinel");
        assert!(!base.join("original").join(name).exists());

        let dir = base.join("original");
        let bindings = dir.join("bindings.json");
        let target = outside.join("data");
        symlink(&target, &bindings).unwrap();
        std::fs::write(WechatConfig::path(&dir), b"keep").unwrap();
        assert_eq!(wechat_off(&dir), 1, "a dangling symlink is an existing entry");
        std::fs::write(&target, br#"{"bindings":{}}"#).unwrap();
        assert_eq!(wechat_off(&dir), 1, "do not trust a linked binding file");
        assert_eq!(std::fs::read(WechatConfig::path(&dir)).unwrap(), b"keep");
        assert_eq!(std::fs::read(&target).unwrap(), br#"{"bindings":{}}"#);
    }

    #[test]
    fn wechat_off_rejects_the_whole_damaged_document_without_changing_files() {
        let dir = kakao_dir("wechat-malformed-bindings");
        let path = dir.join("bindings.json");
        let config = WechatConfig::path(&dir);
        std::fs::write(&config, b"preserve").unwrap();
        let valid = r#""wechat:u":{"username":"acct-1","key":"key","chat":"wechat:u"}"#;
        let records = [
            r#""matrix:m":{}"#, r#""kakao:k":{"username":"acct","key":false,"chat":"kakao:k"}"#,
            r#""matrix:m":{"username":"","key":"k","chat":"matrix:r"}"#,
            r#""matrix:m":{"username":"acct","key":" ","chat":"matrix:r"}"#,
            r#""matrix:m":{"username":"acct","key":"k","chat":"wechat:u"}"#,
            r#""wechat:":{"username":"acct","key":"k","chat":"wechat:u"}"#,
            r#""matrix:m":["acct","k","matrix:r"]"#, valid,
            r#""matrix:m":{"username":"a","key":"k","chat":"matrix:r","extra":false}"#,
            r#""matrix:m":{"username":"a","key":"k","chat":"matrix:r","key":"other"}"#,
        ];
        let mut cases: Vec<String> = ["{}", "null", "[]", r#"{"bindings":null}"#, r#"{"bindings":{},"bindings":{}}"#, r#"[{}]"#].map(String::from).to_vec();
        cases.extend(records.iter().map(|bad| format!(r#"{{"bindings":{{{valid},{bad}}}}}"#)));
        cases.push(format!(r#"{{"bindings":{{{valid}}}}}{}"#, " ".repeat(crate::private_file::MAX_BYTES)));
        for input in cases {
            std::fs::write(&path, &input).unwrap();
            assert_eq!(wechat_off(&dir), 1);
            assert_eq!(std::fs::read(&path).unwrap(), input.as_bytes());
            assert_eq!(std::fs::read(&config).unwrap(), b"preserve");
        }
        let other = serde_json::json!({"username":"acct","key":"other","chat":"matrix:r"});
        std::fs::write(&path, format!(r#"{{"bindings":{{{valid},"matrix:m":{other}}}}}"#)).unwrap();
        assert_eq!(wechat_off(&dir), 0);
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved, serde_json::json!({"bindings":{"matrix:m":other}}));
    }

    #[test]
    fn wechat_users_and_remove_follow_the_bindings_on_a_node_with_accounts() {
        let dir = kakao_dir("wechat-users");
        assert_eq!(wechat_remove(&dir, "u1@im.wechat", true), 1, "off");
        let config = WechatConfig { bot_token: "t".into(), ilink_bot_id: "b@im.bot".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u1@im.wechat".into(), consented: 1, users: vec!["u1@im.wechat".into()] };
        config.save(&dir).unwrap();
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("wechat", "u2@im.wechat", crate::bindings::Binding { username: "acct-1".into(), key: "sk-1".into(), chat: "wechat:u2@im.wechat".into() });
        bindings.bind("kakao", "k", crate::bindings::Binding { username: "acct-1".into(), key: "sk-2".into(), chat: "kakao:k".into() });
        bindings.save(&dir).unwrap();
        // With accounts the file's list does not pair anyone: it cannot be removed, only a binding can.
        assert_eq!(wechat_remove(&dir, "u1@im.wechat", true), 1);
        assert!(WechatConfig::load(&dir).unwrap().users.contains(&"u1@im.wechat".to_string()));
        assert_eq!(wechat_remove(&dir, "k", true), 1, "another kind's binding is not touched");
        assert_eq!(wechat_remove(&dir, "u2@im.wechat", true), 0);
        let left = crate::bindings::Bindings::load(&dir);
        assert!(left.get("wechat", "u2@im.wechat").is_none() && left.get("kakao", "k").is_some());
        assert_eq!(wechat_users(&dir, true), 0);
        // Without accounts the file's list is the one.
        assert_eq!(wechat_remove(&dir, "u1@im.wechat", false), 0);
        assert!(WechatConfig::load(&dir).unwrap().users.is_empty());
        assert!(crate::bindings::KINDS.contains(&"wechat"), "`ragon pair wechat` asks for a wechat code");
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
        assert!(!a_messenger_is_set_up(&dir));
        WechatConfig { bot_token: "t".into(), ilink_bot_id: "b@im.bot".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u@im.wechat".into(), consented: 1, users: vec![] }.save(&dir).unwrap();
        assert!(a_messenger_is_set_up(&dir));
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
    fn kakaos_answer_bound_leaves_room_for_the_grace_and_the_final_turn() {
        assert_eq!(kakao_answer_bound(""), Duration::from_secs(150));
        assert_eq!(kakao_answer_bound("[chat]\nkakao_answer_seconds = 1\n"), Duration::from_secs(30));
        assert_eq!(kakao_answer_bound("[chat]\nkakao_answer_seconds = 9999\n"), Duration::from_secs(180));
        assert_eq!(kakao_answer_bound("[chat]\nkakao_answer_seconds = 100\n"), Duration::from_secs(100));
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
        assert_eq!(telegram_off(&dir), 0);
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
}
