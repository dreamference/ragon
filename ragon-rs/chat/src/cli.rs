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

const USAGE: &str = "Usage: ragon chat start | stop | status | serve | <messenger> group allow|disallow|list|members ... | telegram setup | telegram pair | telegram users | telegram remove <id> | telegram off | discord setup | discord pair | discord users | discord remove <id> | discord off | wechat setup | wechat users | wechat remove <id> | wechat off | wecom setup | wecom users | wecom add <userid> | wecom remove <userid> | wecom group allow <chatid> [name] | wecom group remove <chatid> | wecom group list | wecom group folder set <chatid> <path> | wecom group folder clear <chatid> | wecom group members add|remove <chatid> <userid> | wecom group members list <chatid> | wecom off | repos full-access on | repos full-access off";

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
            println!("WeCom is on, and your account is paired. Next: `ragon chat start`, then write to the bot in WeCom. To use it in a group: `ragon chat wecom group allow <chatid>`, then `ragon chat wecom group members add <chatid> <userid>` for each member who may start tasks there.");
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

/// The sentence the owner confirms before a group is allowed (MESSENGER_GROUPS GR-5).
pub const WECOM_GROUP_NOTICE: &str = "Every answer the bot gives in this group is visible to every member of it, and anyone in the group may tag the bot and get an answer (answers only: no files, no tools). Only you and the members you name may start tasks or approve. Tencent reads every message in the group that tags the bot. Type yes to allow this group.";

/// `wecom group allow|remove|list|members ...`: the hub's group model for WeCom chats
/// (`groups.json`, one `group-admin.log` line per change; GR-1, GR-2). `io` is the terminal that
/// asks the typed `yes`; `None` (no terminal) refuses `allow`.
pub fn wecom_group(dir: &Path, args: &[String], io: Option<&mut dyn wecom::SetupIo>) -> i32 {
    use crate::groups::Change;
    use crate::groups::Groups;
    if WecomConfig::load(dir).is_none() {
        println!("WeCom is off.");
        return 1;
    }
    let key = |id: &str| wecom::valid_id(id).then(|| wecom::group_key(id));
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let bad = || {
        eprintln!("That is not a WeCom id.");
        1
    };
    match words.as_slice() {
        ["list"] => {
            let groups = Groups::load(dir);
            let mine: Vec<&String> = groups.chats().filter(|chat| wecom::group_of(chat).is_some()).collect();
            if mine.is_empty() {
                println!("No allowed groups: `ragon chat wecom group allow <chatid> [name]`.");
            }
            for chat in mine {
                let group = groups.group(chat);
                let members: Vec<&str> = group.map(|g| g.members.iter().map(String::as_str).collect()).unwrap_or_default();
                println!("{} {} members: {}", wecom::group_of(chat).unwrap_or_default(), group.map(|g| g.name.as_str()).unwrap_or_default(), if members.is_empty() { "(none named)".to_string() } else { members.join(", ") });
            }
            0
        }
        ["allow", id, rest @ ..] if rest.len() <= 1 => {
            let Some(chat) = key(id) else { return bad() };
            let Some(io) = io else {
                eprintln!("`ragon chat wecom group allow` asks you to confirm at a terminal; run it in one.");
                return 1;
            };
            io.say(WECOM_GROUP_NOTICE);
            if io.ask("Type yes to allow this group: ", false).as_deref() != Some("yes") {
                io.say("The group stays off.");
                return 1;
            }
            match Groups::apply(dir, &Change::Allow { chat: &chat, name: rest.first().copied().unwrap_or(id) }) {
                Ok(true) => {
                    println!("{id}: allowed. Only you and the members you name start tasks there: `ragon chat wecom group members add {id} <userid>` (your own userid too, on a node without accounts).");
                    0
                }
                Ok(false) => {
                    eprintln!("{id} is already allowed.");
                    1
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        ["folder", "set", id, folder] => {
            let Some(chat) = key(id) else { return bad() };
            changed(Groups::apply(dir, &Change::SetFolder { chat: &chat, folder }), id, "folder set", "group or folder is invalid or unchanged")
        }
        ["folder", "clear", id] => {
            let Some(chat) = key(id) else { return bad() };
            changed(Groups::apply(dir, &Change::ClearFolder { chat: &chat }), id, "folder cleared", "no folder to clear")
        }
        ["remove", id] => {
            let Some(chat) = key(id) else { return bad() };
            changed(Groups::apply(dir, &Change::Disallow { chat: &chat }), id, "removed", "is not an allowed group")
        }
        ["members", "list", id] => {
            let Some(chat) = key(id) else { return bad() };
            match Groups::load(dir).group(&chat) {
                Some(group) => {
                    group.members.iter().for_each(|member| println!("{member}"));
                    0
                }
                None => {
                    eprintln!("{id} is not an allowed group.");
                    1
                }
            }
        }
        ["members", op @ ("add" | "remove"), id, user] => {
            let Some(chat) = key(id) else { return bad() };
            if !wecom::valid_id(user) {
                return bad();
            }
            if *op == "add" {
                changed(Groups::apply(dir, &Change::AddMember { chat: &chat, user }), user, "named", "is already named, or the group is not allowed")
            } else {
                changed(Groups::apply(dir, &Change::RemoveMember { chat: &chat, user }), user, "removed", "is not a named member of that group")
            }
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

fn changed(result: std::io::Result<bool>, who: &str, done: &str, not: &str) -> i32 {
    match result {
        Ok(true) => {
            println!("{who}: {done}.");
            0
        }
        Ok(false) => {
            eprintln!("{who} {not}.");
            1
        }
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// Adds or removes a paired member.
fn wecom_edit(dir: &Path, id: &str, add: bool) -> i32 {
    let Some(mut config) = WecomConfig::load(dir) else {
        eprintln!("WeCom is off.");
        return 1;
    };
    if !wecom::valid_id(id) {
        eprintln!("That is not a WeCom id.");
        return 1;
    }
    let (list, noun) = (&mut config.users, "member");
    let present = list.iter().any(|item| item == id);
    if add == present {
        eprintln!("{id} is {} {noun}.", if add { "already a" } else { "not a" });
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
    let mut failed = false;
    for chat in crate::groups::Groups::load(dir).chats().filter(|chat| wecom::group_of(chat).is_some()).cloned().collect::<Vec<_>>() {
        if let Err(err) = crate::groups::Groups::apply(dir, &crate::groups::Change::Disallow { chat: &chat }) {
            eprintln!("Could not disallow a WeCom group: {err}");
            failed = true;
        }
    }
    for path in [WecomConfig::path(dir), store::WecomState::path(dir)] {
        if let Err(err) = std::fs::remove_file(path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Could not remove WeCom settings: {err}");
                failed = true;
            }
        }
    }
    // Bindings of a node with accounts go too, so a later setup starts from nothing.
    if let Err(err) = crate::bindings::Bindings::revoke(dir, "wecom", None) {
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
        (Some("telegram" | "discord"), Some("setup" | "pair" | "users" | "off")) => 2,
        (Some("telegram" | "discord"), Some("remove")) => 3,
        (Some("wechat"), Some("setup" | "users" | "off")) => 2,
        (Some("wechat"), Some("remove")) => 3,
        (Some("wecom"), Some("setup" | "users" | "off")) => 2,
        (Some("wecom"), Some("add" | "remove")) => 3,
        (Some("wecom"), Some("group")) => match args.get(2).map(String::as_str) {
            Some("allow") => 5,
            Some("remove") => 4,
            Some("folder") => if args.get(3).map(String::as_str) == Some("clear") { 5 } else { 6 },
            Some("members") => match args.get(3).map(String::as_str) {
                Some("list") => 5,
                _ => 6,
            },
            _ => 3,
        },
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
        (Some("start" | "serve"), None) | (Some("telegram" | "discord" | "wechat" | "wecom"), Some("setup"))
            | (Some("telegram" | "discord" | "matrix" | "signal" | "wecom"), Some("group"))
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
        Some("status") => status(&dir),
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
            Some("group") => group_command(&dir, "telegram", &args[2..]),
            _ => {
                eprintln!("{USAGE}");
                2
            }
        },
        Some("wechat" | "kakao") if args.get(1).map(String::as_str) == Some("group") => {
            eprintln!("{}", crate::groups::NO_GROUP_LINE);
            1
        }
        Some("wechat") => match args.get(1).map(String::as_str) {
            Some("setup") => wechat_setup(&dir, &environment.user_config()).await,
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
        Some("wecom") => match (args.get(1).map(String::as_str), args.get(2).map(String::as_str), args.get(3)) {
            (Some("setup"), _, _) => wecom_setup(&dir, &environment.user_config()).await,
            (Some("users"), _, _) => wecom_users(&dir),
            (Some("add"), Some(who), _) => wecom_edit(&dir, who, true),
            (Some("remove"), Some(who), _) => wecom_edit(&dir, who, false),
            (Some("group"), _, _) => {
                let mut terminal = WecomTerminal;
                let io: Option<&mut dyn wecom::SetupIo> = if stdin_is_terminal() { Some(&mut terminal) } else { None };
                wecom_group(&dir, &args[2..], io)
            }
            (Some("off"), _, _) => wecom_off(&dir),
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
            Some("group") => group_command(&dir, "discord", &args[2..]),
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

const GROUP_USAGE: &str = "Usage: ragon chat <telegram|discord> group list | group folder <group> <absolute path> | group folder <group> --clear";

/// `ragon chat <messenger> group list` and `group folder <group> <path>|--clear` (GR-6): the one
/// folder the group's tasks run in, or none (answers only for everyone). The group must be allowed
/// already; a path must be absolute with no `..`. A change goes through [`Groups::apply`], so it
/// is one log line, and nothing else is written.
fn group_command(dir: &Path, messenger: &str, args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        ["list"] => {
            let prefix = format!("{messenger}:");
            for (chat, group) in crate::groups::Groups::load(dir).allowed() {
                if let Some(id) = chat.strip_prefix(&prefix) {
                    println!("{id}\t{}\t{}", group.name, group.folder.as_deref().unwrap_or("-"));
                }
            }
            0
        }
        ["folder", group, folder] => group_folder(dir, messenger, group, folder),
        _ => {
            eprintln!("{GROUP_USAGE}");
            2
        }
    }
}

fn group_folder(dir: &Path, messenger: &str, group: &str, folder: &str) -> i32 {
    // A group id is the messenger's own: no space, no control character, short.
    if group.is_empty() || group.len() > 128 || group.chars().any(|c| c.is_control() || c.is_whitespace()) {
        eprintln!("{GROUP_USAGE}");
        return 2;
    }
    let chat = format!("{messenger}:{group}");
    let clear = folder == "--clear";
    let change = if clear {
        crate::groups::Change::ClearFolder { chat: &chat }
    } else if crate::groups::valid_folder(folder.trim()) {
        crate::groups::Change::SetFolder { chat: &chat, folder }
    } else {
        eprintln!("The folder must be an absolute path with no `..` and no control character.");
        return 2;
    };
    if !crate::groups::Groups::load(dir).is_allowed(&chat) {
        eprintln!("That group is not allowed yet: allow it first.");
        return 1;
    }
    match crate::groups::Groups::apply(dir, &change) {
        Ok(true) if clear => {
            println!("The group has no folder now: everyone there gets answers only.");
            0
        }
        Ok(true) => {
            println!("The group's tasks run in {}.", folder.trim());
            0
        }
        Ok(false) => {
            println!("Nothing changed: the group already has that folder setting.");
            0
        }
        Err(err) => {
            eprintln!("Could not save the groups: {err}");
            1
        }
    }
}

async fn serve(environment: &Environment) -> i32 {
    let dir = environment.dir();
    let telegram_config = TelegramConfig::load(&dir);
    let matrix_config = MatrixConfig::load(&dir);
    let discord_config = DiscordConfig::load(&dir);
    let wechat_config = WechatConfig::load(&dir);
    let wecom_config = WecomConfig::load(&dir);
    if telegram_config.is_none() && matrix_config.is_none() && discord_config.is_none() && wechat_config.is_none() && wecom_config.is_none() {
        eprintln!("No messenger is set up: run `ragon chat telegram setup`, `ragon chat discord setup`, `ragon chat wechat setup`, `ragon chat wecom setup`, or `ragon-admin matrix start`.");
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
    let (wecom_input, wecom_messages) = mpsc::channel(64);
    let user_config = environment.user_config();
    let state_for_users = ragon_web_server::auth::state_dir(&environment.codex_home);
    let ragon_for_users = environment.ragon.clone();
    let events_for_users = events_tx.clone();
    let mut hub = Hub::new(hub_config(environment), agent, Box::new(move || user_airgapped(&user_config)));
    if accounts {
        let codex_home = environment.codex_home.clone();
        hub = hub.with_owner_account(Box::new(move || ragon_web_server::telegram_app::home_account(&codex_home)));
        hub = hub.with_user_links(Box::new(move |key| {
            let (handle, commands) = AgentHandle::channel();
            let target = WebTarget { state: state_for_users.clone(), ragon: Some(ragon_for_users.clone()), key: Some(key.to_string()), answers: false };
            tokio::spawn(crate::agent::run_link(target, commands, events_for_users.clone()));
            handle
        }));
    }
    // The answers-only link (`Hub::with_answers_link`, WebTarget.answers) is not opened here yet: the
    // profile cannot turn off every way the model reads a file or runs a command until the pinned
    // Codex's tool switches are verified end to end (GR9 review), so a stranger's tag starts nothing.
    let mut adapters = 0;
    if let Some(config) = telegram_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let api = telegram::TelegramApi::new(telegram::API_ROOT, &config.token);
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let defaults = telegram::Options::default();
        let options = telegram::Options {
            group_inbox: Some(hub.telegram_group_sender()),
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
    if let Some(config) = wechat_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let bot = wechat_ilink::start(&config, dir.clone(), inbound_tx.clone(), out_rx, accounts, chat_language(&text));
        hub.add_adapter("wechat", out_tx);
        adapters += 1;
        eprintln!("ragon chat: WeChat: answering as bot {bot}");
    }
    if let Some(config) = wecom_config {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let text = std::fs::read_to_string(environment.user_config()).unwrap_or_default();
        let bot = wecom::start(&config, wecom::WS_URL, dir.clone(), wecom_input.clone(), out_rx, accounts, chat_language(&text));
        hub.add_adapter("wecom", out_tx);
        adapters += 1;
        eprintln!("ragon chat: WeCom: answering as bot {bot}");
    }
    if adapters == 0 {
        return 1;
    }
    let target = WebTarget { state: ragon_web_server::auth::state_dir(&environment.codex_home), ragon: Some(environment.ragon.clone()), key: None, answers: false };
    tokio::spawn(crate::agent::run_link(target, commands, events_tx));
    drop(inbound_tx);
    drop(wecom_input);
    tokio::select! {
        () = hub.run_with_input(inbound, events, wecom_messages) => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    0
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
    TelegramConfig::load(dir).is_some() || MatrixConfig::load(dir).is_some() || DiscordConfig::load(dir).is_some() || WechatConfig::load(dir).is_some() || WecomConfig::load(dir).is_some()
}

fn start(environment: &Environment) -> i32 {
    let dir = environment.dir();
    if !a_messenger_is_set_up(&dir) {
        eprintln!(
            "No messenger is set up yet: run `ragon-admin matrix start` (private), `ragon chat telegram setup` (less private), `ragon chat discord setup` (least private) `ragon chat wechat setup` or `ragon chat wecom setup` (Tencent reads both) first."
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

fn status(dir: &Path) -> i32 {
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
    match WechatConfig::load(dir) {
        Some(config) => {
            println!("WeChat: on (Tencent reads the messages), {} paired user(s)", config.users.len());
            if let Some(line) = wechat_ilink::health_line(dir, wechat_ilink::Lang::En) {
                println!("WeChat: {line}");
            }
        }
        None => println!("WeChat: off (`ragon chat wechat setup`)"),
    }
    match WecomConfig::load(dir) {
        Some(config) => {
            println!("WeCom: on (Tencent reads the messages), {} paired member(s), {} allowed group(s)", config.users.len(), crate::groups::Groups::load(dir).chats().filter(|chat| wecom::group_of(chat).is_some()).count());
            if let Some(line) = wecom::health_line(dir) {
                println!("WeCom: {line}");
            }
        }
        None => println!("WeCom: off (`ragon chat wecom setup`)"),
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
struct TerminalIo<W> {
    out: W,
    qr: Option<tempfile::NamedTempFile>,
}

impl<W: std::io::Write> TerminalIo<W> {
    fn new(out: W) -> Self { Self { out, qr: None } }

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

impl<W: std::io::Write> wechat_ilink::SetupIo for TerminalIo<W> {
    fn say(&mut self, text: &str) {
        println!("{text}");
    }
    fn ask(&mut self, prompt: &str, secret: bool) -> Option<String> {
        read_line(prompt, secret)
    }
    fn show_qr(&mut self, content: &str) {
        if let Err(err) = self.write_qr(content) {
            eprintln!("Could not create the QR PNG: {err}");
        }
        match ragon_web_server::qr::terminal(content) {
            Some(code) => { let _ = writeln!(self.out, "{code}"); }
            None => { let _ = writeln!(self.out, "(The code is too long to draw here.)"); }
        }
        let _ = writeln!(self.out, "If it does not scan, open this address on the phone: {content}");
    }
}

async fn wechat_setup(dir: &Path, user_config: &Path) -> i32 {
    if !stdin_is_terminal() {
        eprintln!("`ragon chat wechat setup` asks for your consent at a terminal; run it in one.");
        return 1;
    }
    let text = std::fs::read_to_string(user_config).unwrap_or_default();
    let lang = chat_language(&text).unwrap_or(wechat_ilink::Lang::En);
    match wechat_ilink::setup(dir, wechat_ilink::API_ROOT, &wechat_ilink::api_root, lang, wechat_ilink::SetupTiming::default(), &mut TerminalIo::new(std::io::stdout())).await {
        wechat_ilink::SetupResult::Bound(_) => {
            println!("WeChat is on, and this account is paired. Next: `ragon chat start`, then write to the bot in WeChat. It works one to one only: WeChat's bot cannot be added to a group.");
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
    let users = if accounts {
        match crate::bindings::Bindings::checked(dir) {
            Ok(bindings) => bindings.identities("wechat"),
            Err(err) => { eprintln!("Cannot read WeChat pairings: {err}"); return 1; }
        }
    } else { config.users };
    for user in &users { println!("{user}"); }
    if users.is_empty() { println!("No paired WeChat users."); }
    0
}

fn wechat_remove(dir: &Path, which: &str, accounts: bool) -> i32 {
    let _lock = match store::messenger_lock(dir) {
        Ok(lock) => lock, Err(err) => { eprintln!("Cannot lock WeChat settings: {err}"); return 1; }
    };
    let Some(mut config) = WechatConfig::load_unchecked(dir) else {
        eprintln!("WeChat is off.");
        return 1;
    };
    if accounts {
        let bindings = match crate::bindings::Bindings::checked(dir) {
            Ok(bindings) => bindings,
            Err(err) => { eprintln!("Cannot read WeChat pairings: {err}"); return 1; }
        };
        if bindings.get("wechat", which).is_none() {
            eprintln!("{which} is not paired.");
            return 1;
        }
        if let Err(err) = crate::bindings::Bindings::revoke(dir, "wechat", Some(which)) {
            eprintln!("Cannot remove WeChat pairing: {err}");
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
        Ok(lock) => lock, Err(err) if err.kind() == std::io::ErrorKind::NotFound => return 0,
        Err(err) => { eprintln!("Cannot lock WeChat settings: {err}"); return 1; }
    };
    let mut failed = false;
    for path in [WechatConfig::path(dir), store::WechatState::path(dir)] {
        if let Err(err) = std::fs::remove_file(path) {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!("Could not remove WeChat settings: {err}");
                failed = true;
            }
        }
    }
    if let Err(err) = crate::bindings::Bindings::revoke(dir, "wechat", None) {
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
        groups: chat_flag(text, "discord_groups").unwrap_or(false),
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
    fn group_folder_sets_and_clears_the_folder_of_an_allowed_group_only() {
        use crate::groups::Change;
        use crate::groups::Groups;
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-group-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        // A group not allowed is refused, and nothing is written.
        assert_eq!(group_command(&dir, "telegram", &args(&["folder", "-100", "/srv/p"])), 1);
        assert!(!dir.join("groups.json").exists());
        assert!(Groups::apply(&dir, &Change::Allow { chat: "telegram:-100", name: "Room" }).unwrap());
        // A folder that is not absolute, climbs, or hides a control character is refused unchanged.
        for bad in ["relative", "/srv/../etc", "/srv/a\nb", ""] {
            assert_eq!(group_command(&dir, "telegram", &args(&["folder", "-100", bad])), 2, "{bad:?}");
        }
        assert_eq!(Groups::load(&dir).folder("telegram:-100"), None);
        // Wrong shapes and group ids that are not ids print the usage.
        for words in [&["folder"][..], &["folder", "-100"], &["folder", "-100", "/a", "/b"], &["folder", "a b", "/a"], &["folders", "-100", "/a"], &[]] {
            assert_eq!(group_command(&dir, "telegram", &args(words)), 2, "{words:?}");
        }
        assert_eq!(group_command(&dir, "telegram", &args(&["folder", "-100", "/srv/project"])), 0);
        assert_eq!(Groups::load(&dir).folder("telegram:-100"), Some("/srv/project"));
        // The same id on the other messenger is another group, not allowed.
        assert_eq!(group_command(&dir, "discord", &args(&["folder", "-100", "/srv/other"])), 1);
        assert_eq!(Groups::load(&dir).folder("discord:-100"), None);
        assert_eq!(group_command(&dir, "telegram", &args(&["list"])), 0);
        assert_eq!(group_command(&dir, "telegram", &args(&["folder", "-100", "--clear"])), 0);
        assert_eq!(Groups::load(&dir).folder("telegram:-100"), None);
        let log = std::fs::read_to_string(dir.join("group-admin.log")).unwrap();
        assert!(log.contains("folder-set") && log.contains("folder-clear"), "{log}");
        // It is a primary-only command like the other bridge setup steps.
        assert!(is_bridge_command(&args(&["telegram", "group", "folder", "-100", "/srv/p"])));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_unit_runs_the_bridge_after_the_web_server() {
        let text = unit_text(Path::new("/home/u/.local/bin/ragon"));
        assert!(text.contains("ExecStart=/home/u/.local/bin/ragon chat serve\n"));
        assert!(text.contains("After=ragon-web.service\n"));
    }

    #[test]
    fn wechat_setup_prints_a_private_png_of_the_displayed_code() {
        let content = "test-qr-content";
        let mut io = TerminalIo::new(Vec::new());
        wechat_ilink::SetupIo::show_qr(&mut io, content);
        let printed = String::from_utf8(io.out.clone()).unwrap();
        assert!(printed.contains(&ragon_web_server::qr::terminal(content).unwrap()));
        assert!(printed.contains(content));
        let path = Path::new(printed.lines().find_map(|line| line.strip_prefix("QR PNG: ")).unwrap());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(path).unwrap()) & 0o777, 0o600);
        let mut png = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap())).read_info().unwrap();
        let mut pixels = vec![0; png.output_buffer_size().unwrap()];
        let frame = png.next_frame(&mut pixels).unwrap();
        let qr = qrcodegen::QrCode::encode_text(content, qrcodegen::QrCodeEcc::Medium).unwrap();
        assert_eq!(frame.width, (qr.size() as u32 + 8) * 4);
        assert_eq!(frame.height, frame.width);
        for y in 0..frame.height {
            for x in 0..frame.width {
                assert_eq!(pixels[(y * frame.width + x) as usize] == 0, qr.get_module((x / 4) as i32 - 4, (y / 4) as i32 - 4));
            }
        }
        drop(io);
        assert!(!path.exists());
    }

    #[test]
    fn wecom_setup_and_group_administration_require_the_bridge() {
        let words = |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_string).collect() };
        assert!(is_bridge_command(&words("wecom setup")));
        assert!(!is_bridge_command(&words("wecom setup now")));
        assert!(!is_bridge_command(&words("wecom off")));
        assert!(is_bridge_command(&words("wecom group allow g1")));
        assert!(has_extra_words(&words("wecom off --yes")));
        assert!(!has_extra_words(&words("wecom add member1")));
        assert!(has_extra_words(&words("wecom add member1 member2")));
        assert!(!has_extra_words(&words("wecom group allow g1")));
        assert!(!has_extra_words(&words("wecom group allow g1 Team")), "the group's name");
        assert!(has_extra_words(&words("wecom group allow g1 Team more")));
        assert!(!has_extra_words(&words("wecom group members add g1 member2")));
        assert!(has_extra_words(&words("wecom group members add g1 member2 more")));
        assert!(!has_extra_words(&words("wecom group members list g1")));
        assert!(has_extra_words(&words("wecom group members list g1 more")));
        assert!(!has_extra_words(&words("wecom group list")));
        assert!(has_extra_words(&words("wecom group list now")));
    }

    struct Typed(Vec<&'static str>);
    impl wecom::SetupIo for Typed {
        fn say(&mut self, _text: &str) {}
        fn ask(&mut self, _prompt: &str, _secret: bool) -> Option<String> {
            (!self.0.is_empty()).then(|| self.0.remove(0).to_string())
        }
    }

    fn cmd(dir: &Path, line: &str, typed: Option<Vec<&'static str>>) -> i32 {
        let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        match typed {
            Some(words) => wecom_group(dir, &args, Some(&mut Typed(words))),
            None => wecom_group(dir, &args, None),
        }
    }

    #[test]
    fn wecom_off_reports_incomplete_revocation() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        std::fs::create_dir(WecomConfig::path(dir)).unwrap();
        assert_ne!(wecom_off(dir), 0);
        std::fs::remove_dir(WecomConfig::path(dir)).unwrap();
        std::fs::write(dir.join("bindings.json"), b"broken").unwrap();
        assert_ne!(wecom_off(dir), 0);
        assert_eq!(std::fs::read(dir.join("bindings.json")).unwrap(), b"broken");
    }

    #[test]
    fn wecom_settings_refuse_oversized_input() {
        let root = tempfile::tempdir().unwrap();
        let path = WecomConfig::path(root.path());
        let mut bytes = br#"{"enabled":true,"consented":1,"bot_id":"b","secret":"s"}"#.to_vec();
        bytes.resize(1024 * 1024 + 1, b' ');
        std::fs::write(path, bytes).unwrap();
        assert!(WecomConfig::load(root.path()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn wecom_revoke_leaves_a_linked_bindings_file_untouched() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("elsewhere");
        let text = br#"{"bindings":{"wecom:member":{}}}"#;
        std::fs::write(&outside, text).unwrap();
        std::os::unix::fs::symlink(&outside, root.path().join("bindings.json")).unwrap();
        assert_ne!(wecom_off(root.path()), 0);
        assert_eq!(std::fs::read(outside).unwrap(), text);
    }

    #[test]
    fn wecom_edits_change_only_the_paired_list_and_refuse_odd_ids() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-wecom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        WecomConfig { bot_id: "b".into(), secret: "s".into(), bot_name: String::new(), consented: 1, users: vec!["owner".into()] }.save(&dir).unwrap();
        assert_eq!(wecom_edit(&dir, "member2", true), 0);
        assert_eq!(wecom_edit(&dir, "member2", true), 1, "twice is refused");
        assert_eq!(wecom_edit(&dir, "bad id", true), 1);
        let config = WecomConfig::load(&dir).unwrap();
        assert_eq!(config.users, vec!["owner".to_string(), "member2".to_string()]);
        assert_eq!(wecom_edit(&dir, "member2", false), 0);
        assert_eq!(wecom_edit(&dir, "nobody", false), 1);
        assert_eq!(wecom_off(&dir), 0);
        assert!(WecomConfig::load(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn wechat_and_kakao_have_no_group_commands_and_say_why() {
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-nogroup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for line in ["wechat group allow g1", "kakao group allow g1", "kakao group list"] {
            let env = Environment { codex_home: dir.clone(), home: dir.clone(), ragon: PathBuf::from("ragon"), accounts: Some(false) };
            let args: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            assert_eq!(run_cli(&args, env).await, 1, "{line}");
        }
        assert!(!crate::groups::Groups::load(&dir).is_allowed("wechat:g1"));
        assert!(crate::groups::NO_GROUP_LINE.contains("one to one only"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wecom_group_commands_need_the_typed_yes_log_each_change_and_leave_with_off() {
        use crate::groups::Groups;
        let dir = std::env::temp_dir().join(format!("ragon-chat-cli-wecom-group-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(cmd(&dir, "list", None), 1, "WeCom off: nothing changes");
        WecomConfig { bot_id: "b".into(), secret: "s".into(), bot_name: String::new(), consented: 1, users: vec!["owner".into()] }.save(&dir).unwrap();
        // Without a terminal, or without the typed yes, the group stays off (GR-5).
        assert_eq!(cmd(&dir, "allow g1", None), 1);
        assert_eq!(cmd(&dir, "allow g1", Some(vec!["y"])), 1);
        assert_eq!(cmd(&dir, "allow g1", Some(vec![])), 1);
        assert!(!Groups::load(&dir).is_allowed("wecom:~g1"));
        assert_eq!(cmd(&dir, "allow ~bad", Some(vec!["yes"])), 1, "an id with the group marker is no id");
        assert_eq!(cmd(&dir, "allow g1 Team", Some(vec!["yes"])), 0);
        assert_eq!(cmd(&dir, "allow g1", Some(vec!["yes"])), 1, "twice is refused");
        assert!(Groups::load(&dir).is_allowed("wecom:~g1"));
        assert_ne!(cmd(&dir, "folder set unknown /w", None), 0);
        assert_ne!(cmd(&dir, "folder set g1 relative", None), 0);
        assert_eq!(Groups::load(&dir).folder("wecom:~g1"), None);
        assert_eq!(cmd(&dir, "folder set g1 /w", None), 0);
        assert_eq!(Groups::load(&dir).folder("wecom:~g1"), Some("/w"));
        assert_eq!(cmd(&dir, "folder clear g1", None), 0);

        assert_eq!(cmd(&dir, "members add g1 member2", None), 0);
        assert_eq!(cmd(&dir, "members add g1 member2", None), 1);
        assert_eq!(cmd(&dir, "members add nope member2", None), 1, "an unknown group has no members");
        assert!(Groups::load(&dir).group("wecom:~g1").unwrap().members.contains("member2"));
        assert_eq!(cmd(&dir, "members remove g1 member2", None), 0);
        assert_eq!(cmd(&dir, "bogus", None), 2);
        let log = std::fs::read_to_string(dir.join("group-admin.log")).unwrap();
        assert_eq!(log.lines().count(), 5, "one line for each policy change: {log}");
        assert!(!log.contains("Team"), "no free text in the log");
        // Turning WeCom off takes its groups with it, and no other messenger's.
        Groups::apply(&dir, &crate::groups::Change::Allow { chat: "telegram:-5", name: "t" }).unwrap();
        assert_eq!(wecom_off(&dir), 0);
        assert!(!Groups::load(&dir).is_allowed("wecom:~g1"));
        assert!(Groups::load(&dir).is_allowed("telegram:-5"));
        let _ = std::fs::remove_dir_all(&dir);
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
        fn with_empty_node(check: impl FnOnce(&Path)) {
            let storage = tempfile::tempdir().unwrap();
            check(storage.path());
        }
        with_empty_node(|dir| {
            assert!(!a_messenger_is_set_up(dir));
            WechatConfig { bot_token: "t".into(), ilink_bot_id: "b@im.bot".into(), baseurl: "https://ilinkai.weixin.qq.com".into(), binder: "u@im.wechat".into(), consented: 1, users: vec![] }.save(dir).unwrap();
            // Starting another fixture in this process must leave the configured node intact.
            with_empty_node(|other| assert!(!a_messenger_is_set_up(other)));
            assert!(a_messenger_is_set_up(dir));
        });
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
            (&["wecom", "setup"], "ragon chat wecom setup"),
            (&["telegram", "group", "allow", "-100"], "ragon chat telegram group allow -100"),
            (&["wecom", "group", "allow", "room"], "ragon chat wecom group allow room"),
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
}
