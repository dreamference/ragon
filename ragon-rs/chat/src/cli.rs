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
use crate::matrix_sidecar::MatrixSidecar;
use crate::discord;
use crate::store::DiscordConfig;
use crate::store::DiscordState;
use crate::store::MatrixConfig;
use crate::store::TelegramConfig;
use crate::store::WechatConfig;
use crate::wechat_ilink;
use crate::wecom;
use crate::store::WecomConfig;
use crate::telegram;

pub const UNIT_NAME: &str = "ragon-chat.service";

const USAGE: &str = "Usage: ragon chat start | stop | status | serve | <messenger> group allow|disallow|list|members|folder|history|log ... | telegram serve [--port <port>] [--data-dir <dir>] [--state-dir <dir>] | telegram setup | telegram pair | telegram users | telegram remove <id> | telegram off | discord setup | discord pair | discord users | discord remove <id> | discord off | kakao setup | kakao pair | kakao users | kakao remove <key> | kakao off | kakao relay on | kakao relay off | kakao relay status | wechat setup | wechat users | wechat remove <id> | wechat off | wecom setup | wecom users | wecom add <userid> | wecom remove <userid> | wecom group allow <chatid> | wecom group remove <chatid> | wecom group list | wecom group members add|remove <chatid> <userid> | wecom group members list <chatid> | wecom off | repos full-access on | repos full-access off";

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

    /// Where the `ragon web` this node's bridge talks to keeps its state.
    pub fn web_state_for(&self, env: &Environment) -> PathBuf {
        if self.is_supervised() {
            crate::sidecar::resolve_web_state(None, self.node_dir.as_deref(), &env.codex_home)
        } else {
            ragon_web_server::auth::state_dir(&env.codex_home)
        }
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

/// Whether the early WeCom and shared KakaoTalk relay integrations are enabled.
pub fn messenger_groups_enabled(config: &Path) -> bool {
    crate::hooks::read_regular(config, 1024 * 1024, false)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("features")?.get("messenger_groups")?.as_bool())
        .unwrap_or(false)
}

fn requires_messenger_groups(args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        Some("wecom") => !matches!(args.get(1).map(String::as_str), Some("off")),
        Some("kakao") => matches!(args.get(1).map(String::as_str), Some("relay"))
            && !matches!(args.get(2).map(String::as_str), Some("off")),
        _ => false,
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
    let status = ragon_safegit::programs::start("systemctl")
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
            // Read as TOML reads it: `2_500` is 2500.
            let parsed = format!("n={}", value.trim()).parse::<toml::Table>().ok()?;
            return u64::try_from(parsed.get("n")?.as_integer()?).ok();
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

fn kakao_images_enabled(text: &str) -> bool {
    toml::from_str::<toml::Table>(text).ok()
        .and_then(|document| document.get("features")?.get("chat_kakao_images")?.as_bool())
        .unwrap_or(false)
}

/// The hub's settings: the defaults, with the user's `[chat]` values over them and `desk_work`
/// from `<codex_home>/config.toml`.
pub fn hub_config(environment: &Environment) -> HubConfig {
    let mut config = hub_config_in(&environment.user_config(), &environment.dir());
    config.browser_home = Some(environment.codex_home.clone());
    config.settings.desk_work = ragon_web_server::chat_settings::ChatSettings::load_for(
        Some(&environment.codex_home),
        None,
    )
    .desk_work;
    config
}

/// [`hub_config`] reading `[chat]` settings from `user_config_path` and storing thread/cursor state in `dir`.
pub fn hub_config_in(user_config_path: &Path, dir: &Path) -> HubConfig {
    let mut config = HubConfig::new(dir.to_path_buf());
    config.pair_interval = Duration::from_secs(2);
    let text = std::fs::read_to_string(user_config_path).unwrap_or_default();
    config.messenger_groups = text.parse::<toml::Table>().ok()
        .and_then(|table| table.get("features")?.get("messenger_groups")?.as_bool())
        .unwrap_or(false);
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
    config.message_log = ragon_web_server::admin::messages::switch_on(user_config_path);
    config
}

/// The terminal, for `wecom setup`.
struct WecomTerminal;

impl wecom::SetupIo for WecomTerminal {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String> {
        read_line(prompt, secret)
    }
}

async fn wecom_setup(dir: &Path, user_config: &Path) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat wecom setup` asks for your consent and the bot's Secret at a terminal; run it in one.");
        return 1;
    }
    let text = std::fs::read_to_string(user_config).unwrap_or_default();
    let lang = chat_language(&text).unwrap_or(wecom::Lang::En);
    match wecom::setup(dir, wecom::WS_URL, lang, &mut WecomTerminal).await {
        wecom::SetupResult::Bound(_) => {
            println!("WeCom is on, and your account is paired. Next: `ragon chat start`, then write to the bot in WeCom. To use it in a group: `ragon chat wecom group allow <chatid>`, and `ragon chat wecom group members add <chatid> <userid>` for each member who may start tasks there.");
            0
        }
        wecom::SetupResult::NoConsent => 1,
        wecom::SetupResult::Failed(why) => {
            eprintln!("{why}");
            1
        }
    }
}

fn wecom_users(dir: &Path) -> i32 {
    match WecomConfig::load(dir) {
        Some(config) if !config.users.is_empty() => {
            config.users.iter().for_each(|user| println!("{user}"));
            0
        }
        Some(_) => {
            println!("No paired members: `ragon chat wecom add <userid>`.");
            0
        }
        None => {
            println!("WeCom is off.");
            0
        }
    }
}

/// Serializes a WeCom setting change with a pairing in flight.
fn wecom_lock(dir: &Path) -> Result<Option<std::fs::File>, i32> {
    match store::messenger_lock(dir) {
        Ok(lock) => Ok(Some(lock)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => {
            eprintln!("Cannot lock WeCom settings: {err}");
            Err(1)
        }
    }
}

fn wecom_edit(dir: &Path, id: &str, add: bool) -> i32 {
    let _lock = match wecom_lock(dir) { Ok(lock) => lock, Err(code) => return code };
    let Some(mut config) = WecomConfig::load(dir) else {
        eprintln!("WeCom is off.");
        return 1;
    };
    if !wecom::valid_id(id) {
        eprintln!("That is not a WeCom id.");
        return 1;
    }
    let list = &mut config.users;
    let present = list.iter().any(|item| item == id);
    if add == present {
        eprintln!("{id} is {} member.", if add { "already a" } else { "not a" });
        return 1;
    }
    if add {
        list.push(id.to_string());
    } else {
        list.retain(|item| item != id);
    }
    match config.save(dir) {
        Ok(()) => {
            println!("{id}: {}.", if add { "added" } else { "removed" });
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

fn wecom_off(dir: &Path) -> i32 {
    let _lock = match wecom_lock(dir) { Ok(lock) => lock, Err(code) => return code };
    let mut failed = false;
    for path in [WecomConfig::path(dir), store::WecomState::path(dir)] {
        if let Err(err) = std::fs::remove_file(path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Could not remove WeCom settings: {err}");
                failed = true;
            }
        }
    }
    if let Err(err) = crate::groups::Groups::remove_wecom(dir) {
        eprintln!("Could not remove WeCom groups: {err}");
        failed = true;
    }
    if let Err(err) = crate::bindings::drop_kind(dir, "wecom") {
        eprintln!("Could not revoke WeCom bindings: {err}");
        failed = true;
    }
    if failed { return 1; }
    println!(
        "WeCom is off: the BotID, the Secret, the pairings and the allowed groups are deleted. Delete or disable the bot in WeCom's admin console too: that is Tencent's.\n\
         A running bridge stops reading WeCom at once; restart it (`ragon chat start`) to drop the adapter entirely."
    );
    0
}

/// Whether the user-level air gap is `on`: the environment, then the user's config file, never a
/// repository's (RAGON_CHAT §3).
pub fn user_airgapped(user_config: &Path) -> bool {
    let configs: Vec<(PathBuf, String)> = ragon_airgapped::with_old_home(user_config)
        .into_iter()
        .filter_map(|file| std::fs::read_to_string(&file).ok().map(|text| (file, text)))
        .collect();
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
        (Some("telegram" | "discord" | "kakao"), Some("setup" | "pair" | "users" | "off")) => 2,
        (Some("telegram" | "discord" | "kakao"), Some("remove")) => 3,
        (Some("wechat"), Some("setup" | "users" | "off")) => 2,
        (Some("wechat"), Some("remove")) => 3,
        (Some("wecom"), Some("setup" | "users" | "off")) => 2,
        (Some("wecom"), Some("add" | "remove")) => 3,
        (Some("wecom"), Some("group")) => match args.get(2).map(String::as_str) {
            Some("allow" | "folder") => return false,
            Some("disallow" | "remove") => 4,
            Some("members") => 6,
            Some("history" | "log") => 5,
            _ => 3,
        },
        (Some("kakao"), Some("relay")) => 3,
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
        (Some("start" | "serve"), None) | (Some("telegram" | "discord" | "wechat" | "wecom" | "kakao"), Some("setup")) | (Some("telegram" | "discord" | "matrix" | "signal" | "wecom"), Some("group"))
    ) || matches!(args, [a, b, c] if a == "kakao" && b == "relay" && c == "on")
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
    check_primary_role_in(args, Some(home), ragon_node_locator::this_service_home().as_deref(), browse)
}

/// [`check_primary_role`] with the node service's home given.
pub fn check_primary_role_in(
    args: &[String],
    home: Option<&Path>,
    service: Option<&Path>,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Result<(), String> {
    if !is_bridge_command(args) {
        return Ok(());
    }
    let node_home = matrix_node_home(args)?;
    let command = format!("ragon chat {}", args.join(" "));
    match ragon_node_locator::bridge_refusal(node_home.as_deref().or(home), service, &command, browse) {
        Some(refusal) => Err(refusal),
        None => Ok(()),
    }
}

/// The status of phone bridges on a secondary, before inspecting any local service.
pub fn secondary_status_line(
    args: &[String],
    home: &Path,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Option<String> {
    if args != ["status"] {
        return None;
    }
    let service = ragon_node_locator::this_service_home();
    let primary_id = [Some(home), service.as_deref()]
        .into_iter()
        .flatten()
        .find_map(|home| match ragon_node_locator::node_role(home) {
            ragon_node_locator::NodeRole::Secondary { primary_id } => Some(primary_id),
            _ => None,
        })?;
    let name = browse(&primary_id)
        .and_then(|raw| ragon_node_locator::clean_display_node_name(&raw))
        .unwrap_or_else(|| ragon_node_locator::short_node_id(&primary_id));
    Some(format!("Phone bridges run on the primary {name}."))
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
    if requires_messenger_groups(args)
        && !messenger_groups_enabled(&dirs.user_config_for(&environment))
    {
        eprintln!(
            "Enable messenger_groups under [features] to use WeCom or the shared KakaoTalk relay."
        );
        return 2;
    }
    let environment = match environment.for_command(args) {
        Ok(env) => env,
        Err(e) => { eprintln!("{e}"); return 2; }
    };
    let dir = dirs.dir_for(&environment);
    let secret_roots = dirs.secret_roots_for(&environment);
    if matches!(args.first().map(String::as_str), Some("wechat" | "kakao"))
        && args.get(1).is_some_and(|arg| arg == "group")
    {
        eprintln!("This messenger supports direct messages only.");
        return 2;
    }
    if let (Some(messenger), Some("group")) = (args.first().map(String::as_str), args.get(1).map(String::as_str))
        && crate::groups::MESSENGERS.contains(&messenger)
    {
        let _wecom_lock = if messenger == "wecom" {
            let lock = match wecom_lock(&dir) { Ok(lock) => lock, Err(code) => return code };
            if args.get(2).is_some_and(|arg| arg == "allow")
                && args.len() >= 4
                && !wecom_group_confirmed(&dir, |prompt| stdin_is_terminal().then(|| read_line(prompt, false)).flatten())
            {
                return 1;
            }
            lock
        } else {
            // The Admin page runs this without a terminal, for the owner it has checked.
            if !matrix_group_confirmed(args, stdin_is_terminal(), |prompt| read_line(prompt, false)) {
                eprintln!("The group was not allowed.");
                return 1;
            }
            None
        };
        let (code, line) = match args.get(2..).unwrap_or_default() {
            [folder, set, group, repo] if folder == "folder" && set == "set" => {
                let state = dirs.web_state_for(&environment);
                let open = |body: serde_json::Value| async move {
                    let port = ragon_web_server::cli::running_port(&state);
                    let cookie = ragon_web_server::ask_client::sign_in(&state, port).await?;
                    ragon_web_server::ask_client::web_json(port, &cookie, "/api/repos/open", Some(&body)).await
                };
                crate::groups::set_folder(&dir, messenger, group, repo, open).await
            }
            words => crate::groups::run_command(&dir, messenger, words),
        };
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
        Some("status") => {
            if let Some(line) = secondary_status_line(args, &environment.home, browse) {
                println!("{line}");
                return 0;
            }
            status(&environment, &dirs)
        }
        Some("telegram") => match args.get(1).map(String::as_str) {
            Some("serve") => crate::sidecar::run_cli(&args[2..], &environment, &dirs).await,
            Some("setup") => {
                telegram_setup(&dir, dirs.node_dir.as_deref(), dirs.is_supervised()).await
            }
            Some("pair") => {
                telegram_pair(&dir, &secret_roots, dirs.accounts_mode_for(&environment), dirs.is_supervised())
            }
            Some("users") => telegram_users(&dir, &secret_roots, dirs.is_supervised(), dirs.accounts_mode_for(&environment)),
            Some("remove") => match args.get(2) {
                Some(which) => telegram_remove(&dir, &secret_roots, which, dirs.is_supervised(), dirs.accounts_mode_for(&environment)),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => telegram_off(&dir, &secret_roots, dirs.accounts_mode_for(&environment)),
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("wechat") => match args.get(1).map(String::as_str) {
            Some("setup") => wechat_setup(&dir, &dirs.user_config_for(&environment)).await,
            Some("users") => wechat_users(&dir, dirs.accounts_mode_for(&environment)),
            Some("remove") => match args.get(2) {
                Some(which) => wechat_remove(&dir, which, dirs.accounts_mode_for(&environment)),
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
        Some("wecom") => match (args.get(1).map(String::as_str), args.get(2).map(String::as_str), args.get(3)) {
            (Some("setup"), _, _) => wecom_setup(&dir, &dirs.user_config_for(&environment)).await,
            (Some("users"), _, _) => wecom_users(&dir),
            (Some("add"), Some(who), _) => wecom_edit(&dir, who, true),
            (Some("remove"), Some(who), _) => wecom_edit(&dir, who, false),
            (Some("off"), _, _) => wecom_off(&dir),
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("discord") => match args.get(1).map(String::as_str) {
            Some("setup") => discord_setup(&dir, &dirs.user_config_for(&environment)).await,
            Some("pair") => discord_pair(&dir, dirs.accounts_mode_for(&environment)),
            Some("users") => discord_users(&dir, dirs.accounts_mode_for(&environment)),
            Some("remove") => match args.get(2) {
                Some(which) => discord_remove(&dir, which, dirs.accounts_mode_for(&environment)),
                None => {
                    eprintln!("{USAGE}");
                    2
                }
            },
            Some("off") => discord_off(&dir, dirs.accounts_mode_for(&environment)).await,
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("kakao") => match args.get(1).map(String::as_str) {
            Some("setup") => kakao_setup(&environment, &dirs),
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
            Some("relay") => match args.get(2).map(String::as_str) {
                Some("on") => kakao_relay_on(&dir, &environment, &dirs.user_config_for(&environment)).await,
                Some("off") => kakao_relay_off(&dir).await,
                Some("status") => {
                    println!("{}", crate::relay_client::status(&dir));
                    0
                }
                _ => {
                    eprintln!("{USAGE}");
                    2
                }
            },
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

/// `ragon chat kakao relay on` (KW14, SR-1): offered only without a relay box, after SR-3's sentence
/// and a typed `yes`.
async fn kakao_relay_on(dir: &Path, environment: &Environment, user_config: &Path) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat kakao relay on` asks for your consent at a terminal; run it in one.");
        return 1;
    }
    let text = crate::relay::read_settings(user_config, 1024 * 1024, false).unwrap_or_default();
    let endpoint = crate::relay_client::Endpoint::from_config(&text);
    let relay_box = crate::hooks::HooksConfig::load(&environment.home).is_some();
    let say = |line: &str| println!("{line}\n");
    let ask = |prompt: &str| read_line(prompt, false);
    kakao_consent(dir, endpoint.as_ref(), relay_box, &None, crate::relay_client::consent_language(&text), &say, &ask).await
}

/// The guarded consent step behind `kakao setup` and `kakao relay on`: with a relay box configured
/// the shared relay is refused before anything is asked; otherwise SR-3's sentence and a typed `yes`.
async fn kakao_consent(dir: &Path, endpoint: Option<&crate::relay_client::Endpoint>, relay_box: bool, tls: &crate::relay_client::Tls, lang: crate::lines::Lang, say: &(impl Fn(&str) + ?Sized), ask: &(impl Fn(&str) -> Option<String> + ?Sized)) -> i32 {
    match crate::relay_client::setup_in(dir, endpoint, relay_box, tls, lang, say, ask).await {
        Ok(url) => {
            println!("The shared relay is on. Paste this skill URL into the chatbot admin center (keep it private):\n{url}\nThen run `ragon chat kakao setup`, pair, and start the bridge.");
            0
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

async fn kakao_relay_off(dir: &Path) -> i32 {
    match crate::relay_client::off(dir, &None).await {
        Ok(None) => {
            println!("The shared relay is already off.");
            0
        }
        Ok(Some(true)) => {
            println!("The shared relay is off and its name is freed.");
            0
        }
        Ok(Some(false)) => {
            println!("The shared relay is off on this node. The relay could not be reached, so it frees the name itself after 30 days without a request.");
            0
        }
        Err(err) => {
            eprintln!("Could not turn off the shared relay: {err}");
            1
        }
    }
}

pub(super) async fn serve(environment: &Environment, sidecar: Option<MatrixSidecar>) -> i32 {
    serve_with_dirs(environment, &SupervisedDirs::default(), sidecar, telegram::API_ROOT).await
}

/// [`serve_with_dirs`] with no Matrix sidecar, against the Bot API at `telegram_api_root`: how a
/// test runs the whole bridge, the sidecar's type being this crate's own.
pub async fn serve_at(environment: &Environment, dirs: &SupervisedDirs, telegram_api_root: &str) -> i32 {
    serve_with_dirs(environment, dirs, None, telegram_api_root).await
}

const MATRIX_READY: &str = "matrix-ready";

async fn retry_start<T, E: std::fmt::Display, Attempt: std::future::Future<Output = Result<T, E>>>(
    name: &str,
    mut start: impl FnMut() -> Attempt,
    retryable: impl Fn(&E) -> bool,
) -> Option<T> {
    let mut delay = Duration::from_secs(1);
    loop {
        match start().await {
            Ok(adapter) => return Some(adapter),
            Err(err) if retryable(&err) => {
                eprintln!("ragon chat: {name} has not started ({err}); retrying in {}s.", delay.as_secs());
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(60));
            }
            Err(err) => {
                eprintln!("ragon chat: {name} did not start ({err}); check its setup and restart the bridge.");
                return None;
            }
        }
    }
}

async fn start_adapter<E: std::fmt::Display, Attempt: std::future::Future<Output = Result<(), E>>>(
    name: &'static str,
    started: mpsc::UnboundedSender<crate::hub::StartedAdapter>,
    inbound: mpsc::UnboundedSender<crate::hub::Inbound>,
    mut start: impl FnMut(mpsc::UnboundedSender<crate::hub::Inbound>, mpsc::UnboundedReceiver<crate::hub::Outbound>) -> Attempt,
    retryable: impl Fn(&E) -> bool,
) {
    let Some((sender, mut adapter_inbound)) = retry_start(name, || {
        let (sender, outbound) = mpsc::unbounded_channel();
        let (adapter_in, adapter_inbound) = mpsc::unbounded_channel();
        let attempt = start(adapter_in, outbound);
        async move { attempt.await.map(|()| (sender, adapter_inbound)) }
    }, retryable).await else { return };
    let (ready, registered) = tokio::sync::oneshot::channel();
    if started.send((name, sender, ready)).is_err() || registered.await.is_err() {
        return;
    }
    // The hub must know where to send an answer before it sees the first input.
    while let Some(message) = adapter_inbound.recv().await {
        if inbound.send(message).is_err() { break; }
    }
}

pub async fn serve_with_dirs(
    environment: &Environment,
    dirs: &SupervisedDirs,
    sidecar: Option<MatrixSidecar>,
    telegram_api_root: &str,
) -> i32 {
    let dir = sidecar.as_ref().map_or_else(|| dirs.dir_for(environment), |matrix| matrix.data_dir.clone());
    let matrix_config = MatrixConfig::load(&dir);
    let messenger_groups = messenger_groups_enabled(&dirs.user_config_for(environment));
    if sidecar.is_some() && matrix_config.is_none() && matches!(MatrixConfig::path(&dir).try_exists(), Ok(false)) {
        eprintln!("Matrix bridge is not configured");
        return crate::matrix_node::NOT_CONFIGURED;
    }
    let (telegram_config, discord_config, hooks_config, wechat_config, wecom_config, kakao_config) = if sidecar.is_some() {
        (None, None, None, None, None, None)
    } else {
        (
            dirs.load_telegram_for(environment),
            DiscordConfig::load(&dir),
            crate::hooks::HooksConfig::load(&environment.home),
            WechatConfig::load(&dir),
            if messenger_groups { WecomConfig::load(&dir) } else { None },
            crate::kakao::KakaoConfig::load(&dir),
        )
    };
    if telegram_config.is_none() && matrix_config.is_none() && discord_config.is_none() && hooks_config.is_none() && wechat_config.is_none() && wecom_config.is_none() && kakao_config.is_none() {
        eprintln!("No messenger is set up: run `ragon chat telegram setup`, `ragon chat discord setup`, `ragon chat wechat setup`, `ragon chat wecom setup`, `ragon chat kakao setup`, or `ragon-admin matrix start`.");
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
    let web_state = if supervised_node { dirs.web_state_for(environment) } else { ragon_web_server::auth::state_dir(&web_home) };
    let web_program = (sidecar.is_none() && !supervised_node).then(|| environment.ragon.clone());
    let state_for_users = web_state.clone();
    let ragon_for_users = web_program.clone();
    let events_for_users = events_tx.clone();
    let mut settings = hub_config_in(&user_config, &dir);
    settings.browser_home = Some(web_home.clone());
    settings.settings.desk_work = ragon_web_server::chat_settings::ChatSettings::load_for(
        Some(&web_home),
        None,
    )
    .desk_work;
    let airgapped_fn: std::sync::Arc<dyn Fn() -> bool + Send + Sync> = if supervised_node {
        let watch = crate::sidecar::AirgapWatch::new(dirs.node_dir.as_deref(), &environment.home);
        std::sync::Arc::new(move || watch.is_airgapped())
    } else {
        let cfg = user_config.clone();
        std::sync::Arc::new(move || user_airgapped(&cfg))
    };
    let hub_airgap = airgapped_fn.clone();
    let mut settings = settings;
    let mut kakao_images = false;
    if kakao_config.is_some() {
        let text = std::fs::read_to_string(&user_config).unwrap_or_default();
        kakao_images = kakao_images_enabled(&text);
        settings.kakao_image_delivery = kakao_images && hooks_config.as_ref().is_some_and(|hooks| hooks.media_origin.is_some());
        settings.adapter_answer.insert(crate::kakao::ADAPTER.to_string(), kakao_answer_bound(&text));
    }
    let groups_allowed = settings.messenger_groups;
    let mut hub = Hub::new(settings, agent, Box::new(move || (hub_airgap)()));
    if accounts {
        let codex_home = web_home;
        hub = hub.with_owner_account(Box::new(move || ragon_web_server::telegram_app::home_account(&codex_home)));
        let pairing_state = state_for_users.clone();
        hub = hub.with_node_pairing(Box::new(move |key, body| {
            let port = ragon_web_server::cli::running_port(&pairing_state);
            Box::pin(async move {
                let route = ragon_web_server::account::PAIRING_MESSENGER_PATH;
                ragon_web_server::ask_client::web_json(port, &format!("Bearer {key}"), route, Some(&body)).await
            })
        }));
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
            groups: groups_on(&text, "telegram_groups"),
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
            match telegram::start(api, dir.clone(), inbound_tx.clone(), out_rx, options, airgapped_fn.clone()).await {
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
    let retrying_messengers = (sidecar.is_none() && matrix_config.is_some()) || discord_config.is_some();
    let mut startup = tokio::task::JoinSet::new();
    let (started, started_adapters) = mpsc::unbounded_channel();
    let mut matrix_health = None;
    if let Some(config) = matrix_config {
        let groups = groups_on(&std::fs::read_to_string(&user_config).unwrap_or_default(), "matrix_groups");
        if let Some(sidecar) = &sidecar {
            // This process runs only Matrix. Its supervisor already retries failed starts.
            let (out_tx, out_rx) = mpsc::unbounded_channel();
            match sidecar.start(&config, inbound_tx.clone(), out_rx, accounts, groups).await {
                Ok(health) => {
                    matrix_health = Some(health);
                    hub.add_adapter("matrix", out_tx);
                    adapters += 1;
                    eprintln!("ragon chat: Matrix: answering as {}", config.user_id);
                }
                Err(err) => eprintln!("ragon chat: the Matrix homeserver is not answering ({err}); is `ragon-admin matrix start` done?"),
            }
        } else {
            let matrix_dir = dir.clone();
            let ready = dir.join(MATRIX_READY);
            let _ = std::fs::remove_file(&ready);
            startup.spawn(start_adapter("matrix", started.clone(), inbound_tx.clone(), move |to_hub, outbound| {
                let (config, matrix_dir, ready) = (config.clone(), matrix_dir.clone(), ready.clone());
                async move {
                    crate::matrix::start(&config, matrix_dir, to_hub, outbound, accounts, groups).await?;
                    let _ = store::write_private(&ready, "1");
                    eprintln!("ragon chat: Matrix: answering as {}", config.user_id);
                    Ok(())
                }
            }, |err: &crate::matrix::MatrixError| !matches!(err.errcode.as_str(), "M_FORBIDDEN" | "M_UNKNOWN_TOKEN" | "M_MISSING_TOKEN" | "M_UNTRUSTED")));
        }
    }
    if let Some(config) = discord_config {
        let api = discord::DiscordApi::new(discord::API_ROOT, &config.token);
        let text = std::fs::read_to_string(&user_config).unwrap_or_default();
        let options = discord::Options { accounts, ..discord_options(&text) };
        if options.front_url.is_none() && text.contains("discord_web_url") {
            eprintln!("ragon chat: Discord: `discord_web_url` is not a plain https:// address; no links are offered.");
        }
        let discord_dir = dir.clone();
        let airgapped = airgapped_fn.clone();
        store::GatewayStatus::Reconnecting.save(&dir);
        startup.spawn(start_adapter("discord", started.clone(), inbound_tx.clone(), move |to_hub, outbound| {
            let (api, discord_dir, options, airgapped) = (api.clone(), discord_dir.clone(), options.clone(), airgapped.clone());
            async move {
                while airgapped() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                match discord::start(api, discord_dir.clone(), to_hub, outbound, options, airgapped).await {
                    Ok(username) => {
                        eprintln!("ragon chat: Discord: answering as @{username}");
                        Ok(())
                    }
                    Err(err) => {
                        if matches!(err.status, 401 | 403) {
                            store::GatewayStatus::Stopped("bot token refused".to_string()).save(&discord_dir);
                        }
                        Err(err)
                    }
                }
            }
        }, |err: &discord::ApiError| !matches!(err.status, 401 | 403)));
    }
    // The hooks listener (spec §4): only when `ragon-admin remote hooks on` left a complete, private
    // setup; otherwise no socket is opened. It answers nothing unless the Kakao adapter is on.
    let mut hooks_handler = crate::hooks::refuse_all();
    let mut hooks_media = None;
    let mut kakao_transport = None;
    let relay_config = if messenger_groups && hooks_config.is_none() { crate::relay_client::ClientConfig::load(&dir) } else { None };
    let relay_configured = relay_config.is_some();
    let mut _relay_tunnel = None;
    if let Some(config) = kakao_config {
        if hooks_config.is_none() && relay_config.is_none() {
            eprintln!("ragon chat: KakaoTalk is set up but no way in is: run `ragon-admin remote hooks on` (own relay box) or `ragon chat kakao relay on`; no Kakao request can arrive.");
        } else {
            let (out_tx, out_rx) = mpsc::unbounded_channel();
            let options = crate::kakao::Options {
                accounts,
                images: kakao_images,
                airgapped: airgapped_fn.clone(),
                media_base: hooks_config.as_ref().and_then(|hooks| hooks.media_origin.clone()),
                ..crate::kakao::Options::new(&config)
            };
            let (tx, rx) = mpsc::channel(crate::kakao::INBOUND_CAPACITY);
            let adapter = crate::kakao::Kakao::new(dir.clone(), &config, tx, options);
            hooks_handler = adapter.handler();
            hooks_media = adapter.media();
            kakao_transport = Some((adapter, out_tx, out_rx, rx));
            if let Some(relay) = relay_config {
                _relay_tunnel = Some(crate::relay_client::run_watched(Some(dir.clone()), relay, hooks_handler.clone(), None));
            }
        }
    }
    let hooks_configured = hooks_config.is_some();
    if let Some(config) = hooks_config {
        let keep_bridge_running = inbound_tx.clone();
        startup.spawn(async move {
            if let Some(listener) = retry_start("hooks listener", || {
                crate::hooks::start_with_media(config.clone(), hooks_handler.clone(), hooks_media.clone())
            }, |_| true).await {
                eprintln!("ragon chat: hooks listener on {}", listener.address);
                std::future::pending::<()>().await;
                drop((listener, keep_bridge_running));
            }
        });
    }

    if let Some(config) = wechat_config {
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let bot = wechat_ilink::start(&config, dir.clone(), &mut hub, inbound_tx.clone(), accounts, chat_language(&text));
        adapters += 1;
        eprintln!("ragon chat: WeChat: answering as bot {bot}");
    }
    let mut kakao = None;
    if let Some(way_in) = kakao_way_in(hooks_configured, relay_configured)
        && let Some((adapter, out_tx, out_rx, rx)) = kakao_transport
    {
        tokio::spawn(adapter.run(out_rx));
        hub.add_adapter(crate::kakao::ADAPTER, out_tx);
        kakao = Some(rx);
        adapters += 1;
        eprintln!("ragon chat: KakaoTalk: configured for {}", way_in.describe());
    }
    if let Some(config) = wecom_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let bot = wecom::start(&config, wecom::WS_URL, dir.clone(), inbound_tx.clone(), out_rx, accounts, chat_language(&text), airgapped_fn.clone());
        hub.add_adapter("wecom", out_tx);
        adapters += 1;
        eprintln!("ragon chat: WeCom: answering as bot {bot}");
    }
    if adapters == 0 && !retrying_messengers {
        if !hooks_configured { return 1; }
        let _ = tokio::signal::ctrl_c().await;
        return 0;
    }
    let (hub, _) = answer_unnamed_members(hub, groups_allowed, &web_state, &events_tx);
    let target = WebTarget { state: web_state, ragon: web_program, key: None };
    tokio::spawn(crate::agent::run_link(target, commands, events_tx));
    drop(inbound_tx);
    drop(started);
    let exit_code = tokio::select! {
        Err(error) = crate::matrix_sidecar::health(matrix_health) => {
            eprintln!("Matrix bridge health listener: {error}");
            1
        }
        () = hub.run_with_kakao(inbound, events, kakao, Some(started_adapters)) => i32::from(adapters == 0 && !hooks_configured),
        _ = tokio::signal::ctrl_c() => 0,
    };
    if let Some(tg) = supervised_telegram {
        tg.stop();
    }
    exit_code
}

/// Gives `hub` the link that answers someone who is not a named member of an allowed group (GR-9),
/// when group use is on: without it the hub refuses them. The owner's link starts `ragon web`; this
/// one only waits for it. Returns the link's task, for a bridge that ends before the process does.
pub(crate) fn answer_unnamed_members(
    mut hub: Hub,
    groups_allowed: bool,
    web_state: &Path,
    events: &mpsc::UnboundedSender<serde_json::Value>,
) -> (Hub, Option<tokio::task::JoinHandle<()>>) {
    if !groups_allowed {
        return (hub, None);
    }
    let (answers, commands) = AgentHandle::channel();
    hub = hub.with_answers_link(answers);
    let target = WebTarget { state: web_state.to_path_buf(), ragon: None, key: None };
    let link = tokio::spawn(crate::agent::run_answers_link(target, commands, events.clone()));
    (hub, Some(link))
}

/// How KakaoTalk's requests reach a serving node.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum KakaoWayIn {
    /// The node's own hooks listener, which is up. Only this one also serves images.
    HooksListener,
    /// The shared relay's outbound tunnel; nothing is open on this node.
    SharedRelay,
}

impl KakaoWayIn {
    fn describe(self) -> &'static str {
        match self {
            Self::HooksListener => "the hooks listener",
            Self::SharedRelay => "the shared relay (outbound tunnel)",
        }
    }
}

/// The way in for KakaoTalk: the shared relay when it is configured (it is read only on a node
/// without a hooks setup), else the hooks listener if it started. With neither, the adapter stays
/// off: a bridge no request can reach must not look like one that is on.
fn kakao_way_in(hooks_listening: bool, relay_configured: bool) -> Option<KakaoWayIn> {
    if relay_configured {
        Some(KakaoWayIn::SharedRelay)
    } else {
        hooks_listening.then_some(KakaoWayIn::HooksListener)
    }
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

fn start(environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    let dir = dirs.dir_for(environment);
    let messenger_groups = messenger_groups_enabled(&dirs.user_config_for(environment));
    if dirs.load_telegram_for(environment).is_none()
        && MatrixConfig::load(&dir).is_none()
        && DiscordConfig::load(&dir).is_none()
        && WechatConfig::load(&dir).is_none()
        && (!messenger_groups || WecomConfig::load(&dir).is_none())
        && crate::kakao::KakaoConfig::load(&dir).is_none()
    {
        eprintln!(
            "No messenger is set up yet: run `ragon-admin matrix start` (private), `ragon chat telegram setup` (less private), `ragon chat discord setup` (least private) `ragon chat wechat setup` or `ragon chat wecom setup` (Tencent reads both) first."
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
    if !ragon_web_server::is_owner_home(&environment.codex_home, &environment.home) {
        eprintln!("Nothing was started: CODEX_HOME names another folder than your own .ragon, and the service belongs to your own. Run `ragon chat serve` to serve this folder.");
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

fn stop(environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    let result = if dirs.is_supervised() {
        crate::sidecar::control_sidecar(
            &environment.ragon,
            dirs.state_dir.as_deref(),
            "stop",
            crate::sidecar::SIDECAR_ID,
        )
    } else if ragon_web_server::is_owner_home(&environment.codex_home, &environment.home) {
        systemctl(&["disable", "--now", UNIT_NAME])
    } else {
        Err("Nothing was stopped: CODEX_HOME names another folder than your own .ragon, and the service belongs to your own. Run `ragon chat stop` without CODEX_HOME to stop that one.".to_string())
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
    let accounts = dirs.accounts_mode_for(environment);
    let running = if dirs.is_supervised() {
        dirs.state_dir
            .as_deref()
            .and_then(|state| crate::sidecar::sidecar_running_in_state(state, crate::sidecar::SIDECAR_ID))
            .unwrap_or(false)
    } else {
        ragon_safegit::programs::start("systemctl")
            .args(["--user", "is-active", "--quiet", UNIT_NAME])
            .status()
            .is_ok_and(|status| status.success())
    };
    println!("Bridge: {}", if running { "running" } else { "not running (`ragon chat start`)" });
    match dirs.load_telegram_for(environment) {
        Some(config) => {
            let paired = paired_count(&dir, "telegram", accounts, config.users.len());
            println!("Telegram: on (less private), {paired} paired user(s){}", if paired == 0 { "; pair one with `ragon pair telegram`" } else { "" });
        }
        None => println!("Telegram: off"),
    }
    match MatrixConfig::load(&dir) {
        Some(config) => {
            // Whole lines: Desktop translates them by their text (outsideMessages.ts).
            if running && dir.join(MATRIX_READY).is_file() {
                println!("Matrix: on (private), as {}, {} allowed user(s)", config.user_id, config.allowed.len());
            } else {
                println!("Matrix: configured, startup not confirmed (private), as {}, {} allowed user(s)", config.user_id, config.allowed.len());
            }
        }
        None => println!("Matrix: off (`ragon-admin matrix start`)"),
    }
    match DiscordConfig::load(&dir) {
        Some(config) => {
            let paired = paired_count(&dir, "discord", accounts, config.users.len());
            let gateway = store::GatewayStatus::load(&dir);
            let detail = format!(
                "{}, {paired} paired user(s), {} connection(s) in the last 24 hours{}",
                store::GatewayStatus::describe(gateway.as_ref(), running),
                DiscordState::load(&dir).identifies_today(store::now_secs()),
                if paired == 0 { "; pair one with `ragon pair discord`" } else { "" }
            );
            if running && matches!(gateway, Some(store::GatewayStatus::Connected)) {
                println!("Discord: on (least private), gateway {detail}");
            } else {
                println!("Discord: configured (least private), gateway {detail}");
            }
        }
        None => println!("Discord: off"),
    }
    let user_config = dirs.user_config_for(environment);
    let lang = crate::hooks::read_regular(&user_config, 1024 * 1024, false)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| chat_language(&text))
        .unwrap_or(wechat_ilink::Lang::En);
    for line in vendor_status_lines(&dir, lang) {
        println!("{line}");
    }
    match WecomConfig::load(&dir).filter(|_| messenger_groups_enabled(&user_config)) {
        Some(config) => {
            println!("WeCom: on (Tencent reads the messages), {} paired member(s), {} allowed group(s)", config.users.len(), crate::groups::Groups::load(&dir).wecom_count());
            if let Some(line) = wecom::health_line(&dir) {
                println!("WeCom: {line}");
            }
        }
        None => println!("WeCom: off (`ragon chat wecom setup`)"),
    }
    hooks_status_line(&environment.home)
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
            out.push(format!("KakaoTalk: configured (Kakao reads the messages), {} paired user(s)", config.users.len()));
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
struct TerminalIo<W> {
    out: W,
    qr: Option<tempfile::NamedTempFile>,
    qr_enabled: bool,
}

impl<W: std::io::Write> TerminalIo<W> {
    fn new(out: W, qr_enabled: bool) -> Self { Self { out, qr: None, qr_enabled } }

    fn write_qr(&mut self, content: &str) -> std::io::Result<()> {
        self.qr = None;
        let matrix = qrcodegen::QrCode::encode_text(content, qrcodegen::QrCodeEcc::Medium)
            .map_err(|_| std::io::ErrorKind::InvalidInput)?;
        const SCALE: i32 = 4;
        const BORDER: i32 = 4;
        let side = (matrix.size() + 2 * BORDER) * SCALE;
        let mut pixels = Vec::with_capacity((side * side) as usize);
        for y in 0..side {
            for x in 0..side {
                pixels.push(if matrix.get_module(x / SCALE - BORDER, y / SCALE - BORDER) { 0 } else { 255 });
            }
        }
        let mut file = tempfile::Builder::new().prefix("wechat-qr-").suffix(".png").tempfile()?;
        let mut encoder = png::Encoder::new(file.as_file_mut(), side as u32, side as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&pixels)?;
        writer.finish()?;
        writeln!(self.out, "QR PNG: {}", file.path().display())?;
        self.qr = Some(file);
        Ok(())
    }
}

impl<W: std::io::Write + Send> wechat_ilink::SetupIo for TerminalIo<W> {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String> {
        read_line(prompt, secret)
    }
    fn show_qr(&mut self, content: &str) {
        if self.qr_enabled && let Err(err) = self.write_qr(content) {
            eprintln!("Could not create the QR PNG: {err}");
        }
        match ragon_web_server::qr::terminal(content) {
            Some(code) => { let _ = writeln!(self.out, "{code}"); }
            None => { let _ = writeln!(self.out, "(The code is too long to draw here.)"); }
        }
        // The address is the login itself: it is printed only when there is no private picture to open.
        if self.qr.is_none() {
            let _ = writeln!(self.out, "If it does not scan, open this address on the phone: {content}");
        }
    }
}

async fn wechat_setup(dir: &Path, user_config: &Path) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat wechat setup` asks for your consent at a terminal; run it in one.");
        return 1;
    }
    let text = std::fs::read_to_string(user_config).unwrap_or_default();
    let lang = chat_language(&text).unwrap_or(wechat_ilink::Lang::En);
    match wechat_ilink::setup(dir, wechat_ilink::API_ROOT, &wechat_ilink::api_root, lang, wechat_ilink::SetupTiming::default(), &mut TerminalIo::new(std::io::stdout(), messenger_groups_enabled(user_config))).await {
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

fn wechat_users(dir: &Path, accounts: bool) -> i32 {
    match WechatConfig::load(dir) {
        // With accounts a user is paired only by a binding; `users` of wechat.json does not count there.
        Some(_) if accounts => {
            let users = crate::bindings::Bindings::load(dir).identities("wechat");
            if users.is_empty() {
                println!("No paired users: run `ragon chat wechat setup` again.");
            }
            users.iter().for_each(|user| println!("{user}"));
            0
        }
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

fn wechat_remove(dir: &Path, which: &str, accounts: bool) -> i32 {
    let _lock = match store::messenger_lock(dir) {
        Ok(lock) => lock,
        Err(err) => { eprintln!("Cannot lock WeChat settings: {err}"); return 1; }
    };
    let Some(mut config) = WechatConfig::load(dir) else {
        eprintln!("WeChat is off.");
        return 1;
    };
    if accounts {
        // The poller reads the bindings, not `users`, on a node with accounts: drop the binding.
        let mut bindings = match crate::bindings::Bindings::try_load(dir) {
            Ok(bindings) => bindings,
            Err(err) => { eprintln!("Could not read the pairings: {err}"); return 1; }
        };
        if !bindings.remove("wechat", which) {
            eprintln!("{which} is not paired.");
            return 1;
        }
        if let Err(err) = bindings.save(dir) {
            eprintln!("{err}");
            return 1;
        }
    }
    let before = config.users.len();
    config.users.retain(|user| user != which);
    if !accounts && config.users.len() == before {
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
    let _lock = match store::messenger_lock(dir) {
        Ok(lock) => lock,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(err) => { eprintln!("Cannot lock WeChat settings: {err}"); return 1; }
    };
    let mut failed = false;
    for path in [WechatConfig::path(dir), store::WechatState::path(dir)] {
        if let Err(err) = std::fs::remove_file(path) && err.kind() != std::io::ErrorKind::NotFound {
            eprintln!("Could not remove WeChat settings: {err}");
            failed = true;
        }
    }
    if let Err(err) = crate::bindings::drop_kind(dir, "wechat") {
        eprintln!("Could not revoke WeChat bindings: {err}");
        failed = true;
    }
    if failed { return 1; }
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
        groups: groups_on(text, "discord_groups"),
    }
}

/// Whether a messenger's bot serves groups: its own `[chat]` switch (`discord_groups`,
/// `telegram_groups`, `matrix_groups`), and only while `[features] messenger_groups` is on. Groups
/// on another messenger never keep a bot in a server or a group.
pub fn groups_on(text: &str, switch: &str) -> bool {
    let Ok(table) = text.parse::<toml::Table>() else { return false };
    let on = |section: &str, key: &str| table.get(section).and_then(|part| part.get(key)).and_then(toml::Value::as_bool) == Some(true);
    on("features", "messenger_groups") && on("chat", switch)
}

/// `[chat] discord_test_peer` (the test bot's id) and `discord_test_channel`: both, or no test peer.
fn discord_test_peer(text: &str) -> Option<discord::TestPeer> {
    let bot = chat_text(text, "discord_test_peer").filter(|id| discord::is_snowflake(id))?;
    let channel = chat_text(text, "discord_test_channel").filter(|id| discord::is_snowflake(id))?;
    Some(discord::TestPeer { bot, channel })
}

/// Whether the owner allows a WeCom group: WeCom is set up and `ask` (None without a terminal) brought a typed yes.
fn wecom_group_confirmed(dir: &Path, ask: impl FnOnce(&str) -> Option<String>) -> bool {
    if WecomConfig::load(dir).is_none() {
        eprintln!("Set up WeCom before allowing a group.");
        return false;
    }
    group_confirmed(ask)
}

/// Whether a group command for Matrix may run: at a terminal, `allow` needs the typed yes.
fn matrix_group_confirmed(args: &[String], terminal: bool, ask: impl FnOnce(&str) -> Option<String>) -> bool {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    !(terminal && matches!(words.as_slice(), ["matrix", "group", "allow", _, ..])) || group_confirmed(ask)
}

/// Whether the owner typed yes to who can read a group's answers (MESSENGER_GROUPS GR-5).
fn group_confirmed(ask: impl FnOnce(&str) -> Option<String>) -> bool {
    ask("Every member of the group can read the bot's answers. Type yes to allow the group: ").as_deref() == Some("yes")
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

/// The ids paired for one chat kind. With accounts a chat is paired only by its binding in
/// `bindings.json` (`telegram.json`/`discord.json` keep no `users` then); without accounts it is the
/// legacy list.
fn paired_ids(dir: &Path, kind: &str, accounts: bool, legacy: Vec<String>) -> Result<Vec<String>, String> {
    if !accounts {
        return Ok(legacy);
    }
    crate::bindings::Bindings::try_load(dir).map(|bindings| bindings.identities(kind)).map_err(|err| format!("Could not read the {kind} pairings: {err}"))
}

/// Drops one identity's binding (and the key with it); false when it was not bound.
fn unbind(dir: &Path, kind: &str, which: &str) -> Result<bool, String> {
    let mut bindings = crate::bindings::Bindings::try_load(dir).map_err(|err| format!("Could not read the pairings: {err}"))?;
    if !bindings.remove(kind, which) {
        return Ok(false);
    }
    bindings.save(dir).map_err(|err| err.to_string())?;
    Ok(true)
}

/// How many are paired for `status`: bindings with accounts, the legacy list without.
fn paired_count(dir: &Path, kind: &str, accounts: bool, legacy: usize) -> usize {
    if accounts { crate::bindings::Bindings::load(dir).identities(kind).len() } else { legacy }
}

fn telegram_users(dir: &Path, secret_roots: &[PathBuf], supervised: bool, accounts: bool) -> i32 {
    match load_telegram_for(dir, secret_roots, supervised) {
        Some(config) => {
            let legacy = config.users.iter().map(|user| user.to_string()).collect();
            let users = match paired_ids(dir, "telegram", accounts, legacy) {
                Ok(users) => users,
                Err(err) => {
                    eprintln!("{err}");
                    return 1;
                }
            };
            if users.is_empty() {
                println!("No paired users: `ragon pair telegram`.");
            }
            for user in users {
                println!("{user}");
            }
            0
        }
        None => {
            println!("Telegram is off.");
            0
        }
    }
}

fn telegram_remove(dir: &Path, secret_roots: &[PathBuf], which: &str, supervised: bool, accounts: bool) -> i32 {
    let Some(mut config) = load_telegram_for(dir, secret_roots, supervised) else {
        eprintln!("Telegram is off.");
        return 1;
    };
    let Ok(user) = which.parse::<i64>() else {
        eprintln!("A Telegram user id is a number, as `ragon chat telegram users` lists it.");
        return 2;
    };
    if accounts {
        return match unbind(dir, "telegram", &user.to_string()) {
            Ok(true) => {
                println!("{user} can no longer use the bot: this bridge dropped its binding and the key with it. The account's session list still shows the binding until it is revoked where you are signed in.");
                0
            }
            Ok(false) => {
                eprintln!("{user} is not paired.");
                1
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        };
    }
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

/// Drops one kind's bindings for an `off`. Without accounts `bindings.json` plays no part, so an
/// unreadable one only warns (the token is already gone and a re-run could never succeed); with
/// accounts a failure is returned so the user runs `off` again.
fn drop_bindings_for_off(dir: &Path, kind: &str, label: &str, accounts: bool) -> Result<(), ()> {
    if !accounts && let Err(err) = crate::bindings::Bindings::try_load(dir) {
        eprintln!("⚠️  bindings.json could not be read ({err}); it is not used on this node, so {label} is off anyway.");
        return Ok(());
    }
    match crate::bindings::drop_kind(dir, kind) {
        Ok(()) => Ok(()),
        Err(err) => {
            eprintln!("Could not drop the {label} bindings; run off again: {err}");
            Err(())
        }
    }
}

fn telegram_off(dir: &Path, secret_roots: &[PathBuf], accounts: bool) -> i32 {
    TelegramConfig::remove_all(dir, secret_roots);
    store::withdraw_pairing_codes(dir);
    // A binding's key is held only in bindings.json: dropping it cuts every Telegram chat off at once.
    if drop_bindings_for_off(dir, "telegram", "Telegram", accounts).is_err() {
        return 1;
    }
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
    let bytes = crate::hooks::read_file(&crate::hooks::folder(home).join(crate::hooks::SETTINGS_FILE), 4096, false)?;
    let value = ragon_web_server::admin::wire_json::value(&bytes)?;
    value.get("name").or_else(|| value.get("host"))?.as_str().map(str::to_string).filter(|host| valid_host(host))
}

const KAKAO_BLOCKS: &str = "In the chatbot admin center (https://chatbot.kakao.com), make one skill with that URL and three blocks that call it:\n\
1. Fallback (every message): callback on;\n\
2. Approve / Decline (the quick-reply texts `/approve <code>` and `/decline <code>`): callback on;\n\
3. Answer (the quick-reply text `/answer`): callback off.\n\
Deploy the bot (it takes up to 30 minutes), add the channel as a friend in KakaoTalk, then pair.";

fn kakao_setup(environment: &Environment, dirs: &SupervisedDirs) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat kakao setup` asks for your consent and the bot id at a terminal; run it in one.");
        return 1;
    }
    let hooks = crate::hooks::HooksConfig::load(&environment.home);
    let host = hooks_host(&environment.home);
    let dir = dirs.dir_for(environment);
    let relay = if hooks.is_none() && messenger_groups_enabled(&dirs.user_config_for(environment)) {
        crate::relay_client::ClientConfig::load(&dir)
    } else {
        None
    };
    let mut ask = |prompt: &str| read_line(prompt, false);
    let mut say = |line: &str| println!("{line}");
    let mut complain = |line: &str| eprintln!("{line}");
    if let Some(relay) = relay {
        kakao_setup_at(&dir, &relay.skill_url(), false, kakao_lang(), &mut ask, &mut say, &mut complain)
    } else {
        kakao_setup_with(&dir, hooks.as_ref(), host.as_deref(), kakao_lang(), &mut ask, &mut say, &mut complain)
    }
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
    let name = host.unwrap_or("<your hooks name>");
    let url = format!("https://{name}{}", hooks.skill_path());
    kakao_setup_at(dir, &url, host.is_none(), lang, ask, say, complain)
}

fn kakao_setup_at(
    dir: &Path,
    url: &str,
    unnamed_hooks: bool,
    lang: Lang,
    ask: &mut dyn FnMut(&str) -> Option<String>,
    say: &mut dyn FnMut(&str),
    complain: &mut dyn FnMut(&str),
) -> i32 {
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
    let _guard = match crate::kakao::setup_lock(dir) {
        Ok(lock) => lock,
        Err(err) => { complain(&format!("Could not lock the setup: {err}")); return 1; }
    };
    let mut config = crate::kakao::KakaoConfig::new(&bot_id);
    if let Some(previous) = crate::kakao::KakaoConfig::load(dir).filter(|previous| previous.bot_id == bot_id) {
        config.users = previous.users;
        config.callback_hosts = previous.callback_hosts;
    } else {
        if let Err(err) = crate::kakao::withdraw_pairing_codes(dir)
            .and_then(|()| crate::bindings::drop_kind(dir, crate::kakao::ADAPTER)) {
            complain(&format!("Could not clear previous Kakao pairings: {err}"));
            return 1;
        }
    }
    if let Err(err) = config.save(dir) {
        complain(&format!("Could not save the setup: {err}"));
        return 1;
    }
    say(&format!("\nKakaoTalk is on for bot {bot_id}. The skill URL to paste there (it holds a secret: keep it private):\n\n    {url}\n\n{KAKAO_BLOCKS}"));
    if unnamed_hooks {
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
    let users: Vec<String> = if accounts {
        match crate::bindings::Bindings::try_load(dir) {
            Ok(bindings) => bindings.identities(crate::kakao::ADAPTER),
            Err(err) => { eprintln!("Could not read the Kakao pairings: {err}"); return 1; }
        }
    } else {
        config.users.into_iter().collect()
    };
    if users.is_empty() {
        println!("No paired users: `ragon pair kakao`.");
    }
    for user in users {
        println!("{user}");
    }
    0
}

fn kakao_remove(dir: &Path, which: &str, accounts: bool) -> i32 {
    let Ok(_guard) = crate::kakao::setup_lock(dir) else { eprintln!("Could not lock the Kakao setup."); return 1; };
    let Some(mut config) = crate::kakao::KakaoConfig::load(dir) else {
        eprintln!("KakaoTalk is off.");
        return 1;
    };
    if !crate::kakao::valid_user_key(which) {
        eprintln!("That is not a KakaoTalk user key, as `ragon chat kakao users` lists them.");
        return 2;
    }
    let Some(next_revision) = config.pairing_revision.checked_add(1) else {
        eprintln!("The pairing revision is exhausted. Run setup again.");
        return 1;
    };
    config.pairing_revision = next_revision;
    if accounts {
        let mut bindings = match crate::bindings::Bindings::try_load(dir) {
            Ok(bindings) => bindings,
            Err(err) => { eprintln!("Could not read the pairings: {err}"); return 1; }
        };
        // Invalidate even a still-pending redemption for this identity.
        if let Err(err) = config.save(dir) { eprintln!("Could not update the setup: {err}"); return 1; }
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
    let Ok(_guard) = crate::kakao::setup_lock(dir) else { eprintln!("Could not lock the Kakao setup."); return 1; };
    let config = crate::kakao::already_removed(std::fs::remove_file(crate::kakao::KakaoConfig::path(dir)));
    let codes = crate::kakao::withdraw_pairing_codes(dir);
    let bindings = crate::bindings::drop_kind(dir, crate::kakao::ADAPTER);
    if let Err(err) = config.and(codes).and(bindings) {
        eprintln!("Could not finish removing Kakao; run off again: {err}");
        return 1;
    }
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

fn discord_users(dir: &Path, accounts: bool) -> i32 {
    match DiscordConfig::load(dir) {
        Some(config) => {
            let users = match paired_ids(dir, "discord", accounts, config.users.keys().cloned().collect()) {
                Ok(users) => users,
                Err(err) => {
                    eprintln!("{err}");
                    return 1;
                }
            };
            if users.is_empty() {
                println!("No paired users: `ragon pair discord`.");
            }
            for user in users {
                println!("{user}");
            }
            0
        }
        None => {
            println!("Discord is off.");
            0
        }
    }
}

fn discord_remove(dir: &Path, which: &str, accounts: bool) -> i32 {
    let Some(mut config) = DiscordConfig::load(dir) else {
        eprintln!("Discord is off.");
        return 1;
    };
    if !discord::is_snowflake(which) {
        eprintln!("A Discord user id is a number, as `ragon chat discord users` lists it.");
        return 2;
    }
    if accounts {
        return match unbind(dir, "discord", which) {
            Ok(true) => {
                println!("{which} can no longer use the bot: this bridge dropped its binding and the key with it. The account's session list still shows the binding until it is revoked where you are signed in.");
                0
            }
            Ok(false) => {
                eprintln!("{which} is not paired.");
                1
            }
            Err(err) => {
                eprintln!("{err}");
                1
            }
        };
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

async fn discord_off(dir: &Path, accounts: bool) -> i32 {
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
    if drop_bindings_for_off(dir, "discord", "Discord", accounts).is_err() {
        return 1;
    }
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
    fn kakao_comes_in_by_the_relay_when_configured_else_by_a_listener_that_is_up_else_not_at_all() {
        // A hooks setup whose listener did not start, and no relay: nothing may look on.
        assert_eq!(kakao_way_in(false, false), None);
        assert_eq!(kakao_way_in(true, false), Some(KakaoWayIn::HooksListener));
        assert_eq!(kakao_way_in(false, true), Some(KakaoWayIn::SharedRelay));
        // The two are never set up together; if they were, the relay is what was asked for.
        assert_eq!(kakao_way_in(true, true), Some(KakaoWayIn::SharedRelay));
        // The line in the bridge's log names the way that is used.
        assert!(KakaoWayIn::SharedRelay.describe().contains("shared relay"));
        assert!(KakaoWayIn::HooksListener.describe().contains("hooks listener"));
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
    #[test]
    fn kakao_cleanup_failures_return_an_error_and_block_bot_switch() {
        let dir = kakao_dir("cleanup-errors");
        assert_eq!(run_kakao_setup(&dir, true, None, Lang::En, &["yes", "original"]).0, 0);
        let bindings = dir.join("bindings.json");
        std::fs::create_dir(&bindings).unwrap();
        assert_ne!(run_kakao_setup(&dir, true, None, Lang::En, &["yes", "changed"]).0, 0);
        assert_ne!(crate::kakao::KakaoConfig::load(&dir).map(|config| config.bot_id), Some("changed".into()));
        assert_ne!(kakao_users(&dir, true), 0, "an unreadable store is unknown");
        assert_ne!(kakao_off(&dir), 0, "could not read or clear bindings");
        std::fs::remove_dir(bindings).unwrap();
        let config = crate::kakao::KakaoConfig::path(&dir);
        if config.is_file() { std::fs::remove_file(&config).unwrap(); }
        std::fs::create_dir(&config).unwrap();
        assert_ne!(kakao_off(&dir), 0, "the config could not be removed");
        std::fs::remove_dir(config).unwrap();
        assert_eq!(kakao_off(&dir), 0, "missing files are already gone");
        std::fs::remove_dir_all(dir).unwrap();
    }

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
        bindings.bind("kakao", "alice", crate::bindings::Binding { username: "ada".into(), key: "sk-1".into(), chat: "kakao:alice".into() });
        bindings.bind("telegram", "7", crate::bindings::Binding { username: "ada".into(), key: "sk-2".into(), chat: "telegram:7".into() });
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
        bindings.bind("kakao", "bob", crate::bindings::Binding { username: "ada".into(), key: "sk-1".into(), chat: "kakao:bob".into() });
        bindings.save(&dir).unwrap();
        assert_eq!(kakao_remove(&dir, "alice", true), 1, "alice has no binding");
        assert_eq!(kakao_remove(&dir, "bob", true), 0);
        assert!(crate::bindings::Bindings::load(&dir).is_empty());
        assert_eq!(kakao_users(&dir, true), 0);
        // Off deletes the setup, the codes and every kakao binding; other kinds stay.
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("kakao", "bob", crate::bindings::Binding { username: "ada".into(), key: "sk-1".into(), chat: "kakao:bob".into() });
        bindings.bind("matrix", "@a:b", crate::bindings::Binding { username: "ada".into(), key: "sk-2".into(), chat: "matrix:!r".into() });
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
    fn telegram_and_discord_users_remove_and_off_follow_the_bindings_with_accounts() {
        let dir = kakao_dir("tg-dc-accounts");
        // The legacy files are emptied by `drop_old_pairings`; the pairings live in bindings.json.
        TelegramConfig::new("1:tok".into()).save(&dir).unwrap();
        std::fs::write(DiscordConfig::path(&dir), r#"{"token":"discord-token-0123456789","users":{}}"#).unwrap();
        let bind = |bindings: &mut crate::bindings::Bindings, kind: &str, id: &str| {
            bindings.bind(kind, id, crate::bindings::Binding { username: "ada".into(), key: format!("sk-{kind}-{id}"), chat: format!("{kind}:{id}") });
        };
        let mut bindings = crate::bindings::Bindings::default();
        bind(&mut bindings, "telegram", "42");
        bind(&mut bindings, "discord", "77");
        bind(&mut bindings, "matrix", "@a:b");
        bindings.save(&dir).unwrap();
        let roots: Vec<PathBuf> = Vec::new();
        assert_eq!(paired_ids(&dir, "telegram", true, Vec::new()).unwrap(), vec!["42".to_string()]);
        assert_eq!(paired_ids(&dir, "discord", true, Vec::new()).unwrap(), vec!["77".to_string()]);
        assert_eq!(paired_count(&dir, "telegram", true, 0), 1);
        assert_eq!(telegram_users(&dir, &roots, false, true), 0);
        assert_eq!(telegram_remove(&dir, &roots, "43", false, true), 1, "not paired");
        assert_eq!(telegram_remove(&dir, &roots, "x", false, true), 2);
        assert_eq!(telegram_remove(&dir, &roots, "42", false, true), 0);
        assert!(crate::bindings::Bindings::load(&dir).get("telegram", "42").is_none());
        assert_eq!(discord_remove(&dir, "78", true), 1);
        assert_eq!(discord_remove(&dir, "77", true), 0);
        assert!(crate::bindings::Bindings::load(&dir).get("discord", "77").is_none());
        // Off drops every binding of its kind and leaves the other kinds.
        let mut bindings = crate::bindings::Bindings::load(&dir);
        bind(&mut bindings, "telegram", "50");
        bind(&mut bindings, "discord", "80");
        bindings.save(&dir).unwrap();
        assert_eq!(telegram_off(&dir, &roots, true), 0);
        let after = crate::bindings::Bindings::load(&dir);
        assert!(after.get("telegram", "50").is_none() && after.get("discord", "80").is_some() && after.get("matrix", "@a:b").is_some());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert_eq!(runtime.block_on(discord_off(&dir, true)), 0);
        let after = crate::bindings::Bindings::load(&dir);
        assert!(after.get("discord", "80").is_none() && after.get("matrix", "@a:b").is_some());
        // Without accounts the legacy list is still what counts.
        assert_eq!(paired_ids(&dir, "telegram", false, vec!["7".to_string()]).unwrap(), vec!["7".to_string()]);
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
[features]
desk_work = true
[chat]
approval_timeout_s = 81
"#).unwrap();
        let scoped = env.clone().for_command(&bridge).unwrap();
        assert_eq!(scoped.codex_home, node.join(".ragon"));
        assert_eq!(hub_config(&scoped).approval_timeout, Duration::from_secs(81));
        assert!(!hub_config(&scoped).settings.desk_work);
        std::fs::create_dir_all(&scoped.codex_home).unwrap();
        std::fs::write(scoped.codex_home.join("config.toml"), "[features]\ndesk_work = true\n").unwrap();
        assert!(hub_config(&scoped).settings.desk_work);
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
        #[cfg(windows)]
        crate::hooks::set_test_secret_acl(&secret);
        assert!(crate::hooks::HooksConfig::load(&node).is_some());
        std::fs::write(MatrixConfig::path(&data), "{}").unwrap();
        assert_eq!(tokio::time::timeout(Duration::from_secs(2), run_cli(&bridge, env)).await.unwrap(), 1);
    }

    #[test]
    fn wechat_remove_with_accounts_succeeds_for_a_binding_outside_the_local_users() {
        let dir = tempfile::tempdir().unwrap();
        let config = WechatConfig {
            bot_token: "fixture-token".into(),
            ilink_bot_id: "fixture-bot".into(),
            baseurl: "https://ilinkai.weixin.qq.com".into(),
            binder: "member".into(),
            consented: 1,
            users: Vec::new(),
        };
        config.save(dir.path()).unwrap();
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("wechat", "member", crate::bindings::Binding { username: "alice".into(), key: "fixture-key".into(), chat: "wechat:member".into() });
        bindings.save(dir.path()).unwrap();
        assert_eq!(wechat_remove(dir.path(), "member", true), 0);
        assert!(crate::bindings::Bindings::load(dir.path()).get("wechat", "member").is_none());
        assert_eq!(wechat_remove(dir.path(), "member", true), 1);
    }

    #[test]
    fn wecom_usage_lists_current_group_member_commands() {
        assert!(USAGE.contains("wecom group members add|remove <chatid> <userid>"));
        assert!(USAGE.contains("wecom group members list <chatid>"));
        assert!(!USAGE.contains("group name|unname"));
    }

    #[tokio::test]
    async fn relay_off_reports_a_local_cleanup_failure() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(kakao_relay_off(dir.path()).await, 0);
        let config_path = dir.path().join(crate::relay_client::CONFIG_FILE);
        std::fs::create_dir(&config_path).unwrap();
        assert_eq!(kakao_relay_off(dir.path()).await, 1);
        assert!(config_path.is_dir());
    }

    #[test]
    fn wechat_qr_png_requires_opt_in_and_is_removed_with_the_prompt() {
        let content = "fixture://pairing-code";
        let mut off = TerminalIo::new(Vec::new(), false);
        wechat_ilink::SetupIo::show_qr(&mut off, content);
        assert!(off.qr.is_none());
        assert!(String::from_utf8_lossy(&off.out).contains(content), "without the picture the address is the fallback");

        let path = {
            let mut on = TerminalIo::new(Vec::new(), true);
            wechat_ilink::SetupIo::show_qr(&mut on, content);
            let path = on.qr.as_ref().unwrap().path().to_path_buf();
            let bytes = std::fs::read(&path).unwrap();
            assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(!String::from_utf8_lossy(&on.out).contains(content));
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
            }
            path
        };
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn messenger_groups_switch_gates_cli_before_it_browses_or_prompts() {
        let home = tempfile::tempdir().unwrap();
        let environment = Environment {
            home: home.path().to_path_buf(),
            codex_home: home.path().join(".ragon"),
            ragon: home.path().join("ragon"),
            accounts: None,
        };
        let config = environment.user_config();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let no_browse = |_: &str| panic!("the synthetic fixture must stay offline");
        let commands = [
            vec!["wecom".to_string(), "users".to_string()],
            vec!["wecom".to_string(), "group".to_string(), "list".to_string()],
            vec!["kakao".to_string(), "relay".to_string(), "status".to_string()],
        ];
        for args in &commands {
            assert_eq!(run_cli_with_browse(args, environment.clone(), &no_browse).await, 2);
        }
        std::fs::write(&config, "[features]\nmessenger_groups = false\n").unwrap();
        for args in &commands {
            assert_eq!(run_cli_with_browse(args, environment.clone(), &no_browse).await, 2);
        }
        std::fs::write(&config, "[features]\nmessenger_groups = true\n").unwrap();
        for args in &commands {
            assert_eq!(run_cli_with_browse(args, environment.clone(), &no_browse).await, 0);
        }
    }

    #[test]
    fn wecom_setup_and_group_changes_require_the_primary() {
        let words = |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_string).collect() };
        assert!(is_bridge_command(&words("wecom setup")));
        assert!(!is_bridge_command(&words("wecom setup now")));
        assert!(!is_bridge_command(&words("wecom off")));
        assert!(is_bridge_command(&words("wecom group allow g1")));
        assert!(has_extra_words(&words("wecom off --yes")));
        assert!(!has_extra_words(&words("wecom add fixture_member")));
        assert!(has_extra_words(&words("wecom add fixture_member other_fixture")));
        assert!(!has_extra_words(&words("wecom group allow g1")));
        assert!(!has_extra_words(&words("wecom group history g1 20")));
        assert!(has_extra_words(&words("wecom group log g1 20 more")));
        assert!(!has_extra_words(&words("wecom group allow g1 Team Name")));
        assert!(!has_extra_words(&words("wecom group list")));
        assert!(has_extra_words(&words("wecom group list now")));
    }

    #[test]
    fn a_wecom_group_needs_the_setup_and_the_typed_yes() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        assert!(!wecom_group_confirmed(dir, |_| panic!("nothing is asked while WeCom is off")));
        WecomConfig { bot_id: "b".into(), secret: "s".into(), consented: 1, users: vec!["owner".into()], ..Default::default() }.save(dir).unwrap();
        for answer in [None, Some(""), Some("y"), Some("YES")] {
            assert!(!wecom_group_confirmed(dir, |_| answer.map(str::to_string)), "{answer:?}");
        }
        assert!(wecom_group_confirmed(dir, |prompt| prompt.contains("Every member of the group can read").then(|| "yes".to_string())));
    }

    #[test]
    fn a_matrix_group_is_allowed_at_a_terminal_only_after_a_typed_yes() {
        let words = |line: &str| line.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        let allow = words("matrix group allow !team:x Team");
        for answer in [None, Some(""), Some("y"), Some("YES")] {
            assert!(!matrix_group_confirmed(&allow, true, |_| answer.map(str::to_string)), "{answer:?}");
        }
        assert!(matrix_group_confirmed(&allow, true, |prompt| prompt.contains("Every member of the group can read").then(|| "yes".to_string())));
        // The Admin page runs the command without a terminal; the other group commands ask nothing.
        assert!(matrix_group_confirmed(&allow, false, |_| panic!("nobody is there to ask")));
        for line in ["matrix group list", "matrix group disallow !team:x", "telegram group allow -100"] {
            assert!(matrix_group_confirmed(&words(line), true, |_| panic!("{line} asks nothing")));
        }
    }

    #[tokio::test]
    async fn wechat_and_kakao_have_no_group_commands() {
        let home = tempfile::tempdir().unwrap();
        let environment = Environment { home: home.path().to_path_buf(), codex_home: home.path().join(".ragon"), ragon: home.path().join("ragon"), accounts: Some(false) };
        let config = environment.user_config();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "[features]\nmessenger_groups = true\n").unwrap();
        for line in ["wechat group allow g1", "kakao group allow g1", "kakao group list"] {
            let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            assert_eq!(run_cli_with_browse(&args, environment.clone(), &|_| panic!("no node is looked for")).await, 2, "{line}");
        }
        assert!(!environment.dir().join("groups.json").exists());
    }

    #[test]
    fn wecom_edits_change_only_the_named_list_and_refuse_odd_ids() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        use crate::groups::{Change, Groups};
        WecomConfig { bot_id: "b".into(), secret: "s".into(), consented: 1, users: vec!["owner".into()], ..Default::default() }.save(dir).unwrap();
        assert_eq!(wecom_edit(dir, "fixture_member", true), 0);
        assert_eq!(wecom_edit(dir, "fixture_member", true), 1);
        assert_eq!(wecom_edit(dir, "bad id", true), 1);
        let chat = wecom::group_key("g1");
        assert!(Groups::apply(dir, &Change::Allow { chat: &chat, name: "Team" }).unwrap());
        assert_eq!(wecom_edit(dir, "fixture_member", false), 0);
        assert!(Groups::load(dir).is_allowed(&chat));
        assert!(Groups::apply(dir, &Change::Allow { chat: "telegram:-5", name: "Other" }).unwrap());
        assert_eq!(wecom_off(dir), 0);
        assert!(WecomConfig::load(dir).is_none());
        assert!(!Groups::load(dir).is_allowed(&chat));
        assert!(Groups::load(dir).is_allowed("telegram:-5"), "another messenger's group stays");
        let _ = std::fs::remove_dir_all(dir);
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
    fn wechat_remove_and_users_follow_the_bindings_on_a_node_with_accounts() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-wechat-acc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        WechatConfig { bot_token: "t".into(), ilink_bot_id: "b@im.bot".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u@im.wechat".into(), consented: 1, users: vec!["u@im.wechat".into()] }.save(&dir).unwrap();
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("wechat", "u@im.wechat", crate::bindings::Binding { username: "ada".into(), key: "sk-1".into(), chat: "wechat:u".into() });
        bindings.save(&dir).unwrap();
        // The poller reads the bindings on such a node, so a removal that leaves the binding removes nobody.
        assert_eq!(wechat_remove(&dir, "u@im.wechat", true), 0);
        assert!(crate::bindings::Bindings::load(&dir).identities("wechat").is_empty(), "the binding is gone");
        assert_eq!(wechat_remove(&dir, "u@im.wechat", true), 1, "no longer paired");
        assert_eq!(wechat_users(&dir, true), 0);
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
    fn kakao_image_switch_requires_an_explicit_true_in_features() {
        assert!(kakao_images_enabled("[features]\nchat_kakao_images = true\n"));
        assert!(!kakao_images_enabled(""));
        assert!(!kakao_images_enabled("[features]\nchat_kakao_images = false\n"));
        assert!(!kakao_images_enabled("[chat]\nchat_kakao_images = true\n"));
        assert!(!kakao_images_enabled("[features]\nchat_kakao_images = 'true'\n"));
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
        assert_eq!(telegram_off(&dir, &[], false), 0);
        assert!(TelegramConfig::load(&dir).is_none());
        assert!(!store::take_pairing_code(&dir, &code));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn off_without_accounts_ignores_a_corrupt_bindings_file_and_with_accounts_reports_it() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-tg-off-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TelegramConfig::new("123:abc".to_string()).save(&dir).unwrap();
        std::fs::write(dir.join("bindings.json"), "{ not json").unwrap();
        assert_eq!(telegram_off(&dir, &[], true), 1, "with accounts the unreadable store is reported");
        TelegramConfig::new("123:abc".to_string()).save(&dir).unwrap();
        assert_eq!(telegram_off(&dir, &[], false), 0, "without accounts it is irrelevant");
        assert_eq!(telegram_off(&dir, &[], false), 0, "and a re-run still succeeds");
        assert!(TelegramConfig::load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn off_without_accounts_reports_a_readable_store_that_cannot_be_updated() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-tg-off-locked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        TelegramConfig::new("123:abc".to_string()).save(&dir).unwrap();
        let mut bindings = crate::bindings::Bindings::default();
        bindings.bind("telegram", "42", crate::bindings::Binding { username: "ada".into(), key: "sk-t-42".into(), chat: "telegram:42".into() });
        bindings.save(&dir).unwrap();
        // The store reads fine but the lock cannot be taken: a directory stands where the lock file goes.
        let _ = std::fs::remove_file(dir.join("bindings.lock"));
        std::fs::create_dir(dir.join("bindings.lock")).unwrap();
        assert_eq!(telegram_off(&dir, &[], false), 1, "a failed cleanup is not success");
        assert!(crate::bindings::Bindings::load(&dir).get("telegram", "42").is_some());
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
            (&["wecom", "setup"], "ragon chat wecom setup"),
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

    /// `allow` asks for a typed yes when stdin is a terminal, so the commands run in a child of
    /// this test binary with stdin closed: the test never reads the console.
    #[test]
    fn the_group_commands_run_through_the_audited_store_on_the_primary() {
        const CHILD: &str = "RAGON_CHAT_TEST_STDIN_CLOSED";
        if std::env::var_os(CHILD).is_some() {
            assert!(!stdin_is_terminal());
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(group_commands());
            return;
        }
        let test = std::thread::current().name().unwrap().to_string();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let (out, err) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success() && out.contains("1 passed"), "{out}\n{err}");
    }

    async fn group_commands() {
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
        // Matrix ids, as the bot's notice and the guide give them.
        assert_eq!(run(&["matrix", "group", "allow", "!room:node.tail.ts.net", "Team"]).await, 0);
        assert_eq!(run(&["matrix", "group", "members", "add", "!room:node.tail.ts.net", "@bo:node.tail.ts.net"]).await, 0);
        assert_eq!(crate::groups::Groups::load(&env.dir()).role("matrix:!room:node.tail.ts.net", "@bo:node.tail.ts.net", false), crate::groups::Role::Member);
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

    #[test]
    fn the_hooks_host_is_read_from_name_or_host_and_only_if_it_is_a_dns_name() {
        let home = std::env::temp_dir().join(format!("ragon-chat-hooks-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(hooks_host(&home), None, "no file, no host");
        let folder = crate::hooks::folder(&home);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(crate::hooks::SETTINGS_FILE);
        let host = |json: &str| {
            std::fs::write(&file, json).unwrap();
            hooks_host(&home)
        };
        assert_eq!(host(r#"{"host":"bot.example.com"}"#), Some("bot.example.com".to_string()));
        assert_eq!(host(r#"{"name":"a.example.org","host":"b.example.org"}"#), Some("a.example.org".to_string()), "name wins over host");
        assert_eq!(host(r#"{"name":5,"host":"b.example.org"}"#), None, "a name that is no string does not fall back");
        assert_eq!(host(r#"{"host":"localhost"}"#), None, "a bare label is no DNS name");
        assert_eq!(host(r#"{"host":"-bad.example.com"}"#), None);
        assert_eq!(host(r#"{"host":"1.2.3.4:80"}"#), None);
        for n in include_str!("../../remote-node/tests/fixtures/extension-numbers.txt").lines() {
            let text = format!(r#"{{"name":"a.example.org","future":{n}}}"#);
            assert_eq!(
                host(&text).as_deref(),
                (n != "1e400").then_some("a.example.org"),
                "{n}"
            );
        }
        assert_eq!(host("not json"), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn matrix_node_home_is_the_web_dir_beside_the_node_data_and_none_for_other_commands() {
        use crate::matrix_node::absolute;
        let words = |v: &[&str]| v.iter().map(|word| absolute(word)).collect::<Vec<_>>();
        assert_eq!(matrix_node_home(&words(&["telegram", "users"])), Ok(None));
        assert_eq!(
            matrix_node_home(&words(&["serve", "--matrix-node", "bridge", "8008", "/srv/node/matrix", "/srv/state"])),
            Ok(Some(PathBuf::from(absolute("/srv/node/web"))))
        );
        assert_eq!(
            matrix_node_home(&words(&["serve", "--matrix-sidecar", "8008", "/srv/node/matrix", "100.64.0.1"])),
            Ok(Some(PathBuf::from(absolute("/srv/node/web"))))
        );
        assert!(matrix_node_home(&words(&["serve", "--matrix-node", "bridge", "0", "/a/b", "/c"])).is_err());
        assert!(matrix_node_home(&words(&["serve", "--matrix-sidecar", "8008", "rel", "100.64.0.1"])).is_err());
        assert!(matrix_node_home(&words(&["serve", "--matrix-sidecar", "8008", "/", "100.64.0.1"])).is_err(), "a root data dir has no parent");
    }

    #[test]
    fn kw8_the_status_page_carries_the_vendor_warning_while_a_bridge_is_on_and_not_when_it_is_off() {
        use wechat_ilink::Lang;
        let held = tempfile::tempdir().unwrap();
        let dir = held.path();
        let off = vendor_status_lines(dir, Lang::En).join("\n");
        assert!(off.contains("KakaoTalk: off") && off.contains("WeChat: off"), "{off}");
        assert!(!off.contains("reads every message"), "no warning for a bridge that is off: {off}");

        let kakao = crate::kakao::KakaoConfig { bot_id: "b".into(), consented: 5, ..Default::default() };
        kakao.save(dir).unwrap();
        let wechat = WechatConfig { bot_token: "t".into(), ilink_bot_id: "i".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u".into(), consented: 5, users: vec!["u".into()] };
        wechat.save(dir).unwrap();
        let on = vendor_status_lines(dir, Lang::En);
        assert!(on.contains(&"KakaoTalk: Warning: KakaoTalk reads every message you and Ragon exchange.".to_string()), "{on:?}");
        assert!(on.contains(&"WeChat: Warning: Tencent reads every message you and Ragon exchange.".to_string()), "{on:?}");
        for lang in [Lang::Ko, Lang::Zh] {
            let text = vendor_status_lines(dir, lang).join("\n");
            assert!(text.contains(&crate::lines::render(&crate::lines::Line::VendorReadsKakao, lang)), "{text}");
            assert!(text.contains(&crate::lines::render(&crate::lines::Line::VendorReadsWeChat, lang)), "{text}");
            assert!(text.contains(&crate::lines::render(&crate::lines::Line::GroupsUnsupported, lang)), "{text}");
        }
        crate::kakao::KakaoConfig { consented: 0, ..kakao }.save(dir).unwrap();
        assert!(vendor_status_lines(dir, Lang::En).join("\n").contains("KakaoTalk: off"));
    }
}
