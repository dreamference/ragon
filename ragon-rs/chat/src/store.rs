//! What the bridge keeps (RAGON_CHAT §6), in `~/.ragon/chat/` (0700):
//!
//! - `telegram.json`: the bot token, when the user consented, and the paired Telegram user ids;
//! - `matrix.json`: written by `ragon-admin matrix` (the homeserver, the bot's account and
//!   token, the allow-list); the bridge only reads it;
//! - `matrix-state.json`: the bridge's own Matrix state (`next_batch`, the room per user);
//! - `discord.json`: the Discord bot token, when the user consented, the application id, and the
//!   paired Discord user ids with their DM channels (specs/DREAMFERENCE_RAGON_DISCORD.md §5);
//! - `discord-state.json`: the Gateway session to resume, and the identifies of the last day;
//! - `discord/pairing/`: pending Discord pairing codes, apart from Telegram's;
//! - `wechat.json`, `wechat-state.json`: WeChat's iLink binding with the consent, and its poll state;
//! - `wecom.json`, `wecom-state.json`: WeCom's bot id and secret with the consent, the paired members and the allowed groups, and the connection's status;
//! - `threads.json`: which thread each chat is on, and its recent threads;
//! - `pairing/`: pending Telegram pairing codes, under their SHA-256 (the web crate's functions).
//!
//! Every file is replaced whole through a temporary file (`write_private`). Everything here is
//! readable by a command the agent runs; §6 says what that means for each.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;

pub use ragon_web_server::auth::private_dir;
pub use ragon_web_server::auth::write_private;

/// The folder: `<codex home>/chat`.
pub fn chat_dir(codex_home: &Path) -> PathBuf {
    codex_home.join("chat")
}

fn read_json(path: &Path) -> Value {
    std::fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or(Value::Null)
}

/// Open one regular settings file without following its final symlink. Limit the
/// read itself so a growing file cannot outrun a prior metadata check.
pub(crate) fn read_settings(path: &Path) -> std::io::Result<Value> {
    use std::io::{Error, ErrorKind, Read};
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::new(ErrorKind::InvalidData, "expected a regular settings file"));
    }
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::new(ErrorKind::InvalidData, "settings file exceeds its limit"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// Serialize opt-out, recipient removal and completion of an in-flight pairing.
pub(crate) fn messenger_lock(dir: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY).open(dir)?
    };
    #[cfg(not(unix))]
    let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(dir.join("wechat.lock"))?;
    file.lock()?;
    Ok(file)
}

/// Publish the completed private file in the same directory.
pub(crate) fn save_settings(path: &Path, value: &Value) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    private_dir(dir)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    if bytes.len() > 1024 * 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "settings file exceeds its limit"));
    }
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged.write_all(&bytes)?;
    staged.persist(path)?;
    Ok(())
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// One lock for `threads.json` in this process. The hub, the Telegram poller and its renderer each
/// load, change and save it, and `write_private` stages every write of a file in the same temporary
/// file: unlocked, two writers could lose each other's change or interleave their bytes.
static THREADS_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn threads_file() -> std::sync::MutexGuard<'static, ()> {
    THREADS_FILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `telegram.json`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TelegramConfig {
    pub token: String,
    /// When the user typed `yes` to the privacy warning (seconds since the epoch).
    pub consented: u64,
    /// Paired Telegram user ids.
    pub users: Vec<i64>,
}

impl TelegramConfig {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("telegram.json")
    }

    /// The configuration, when Telegram is set up.
    pub fn load(dir: &Path) -> Option<TelegramConfig> {
        let value = read_json(&Self::path(dir));
        let token = value.get("token")?.as_str()?.to_string();
        if token.is_empty() {
            return None;
        }
        Some(TelegramConfig {
            token,
            consented: value.get("consented").and_then(Value::as_u64).unwrap_or(0),
            users: value.get("users").and_then(Value::as_array).map(|users| users.iter().filter_map(Value::as_i64).collect()).unwrap_or_default(),
        })
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({ "token": self.token, "consented": self.consented, "users": self.users });
        write_private(&Self::path(dir), &serde_json::to_string_pretty(&text).unwrap_or_default())
    }

    pub fn new(token: String) -> TelegramConfig {
        TelegramConfig { token, consented: now_secs(), users: Vec::new() }
    }
}

/// One lock for `wechat-state.json` in this process (see `WechatState::update`).
static WECHAT_STATE_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `wechat.json` (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §6.1), 0600: what iLink's
/// binding returned, and the consent. `"enabled": true` is what the egress audit's declared
/// exception keys on; `ragon chat wechat off` deletes the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WechatConfig {
    pub bot_token: String,
    pub ilink_bot_id: String,
    /// The API root iLink returned; always an `https://` Tencent name (`wechat_ilink::api_root`).
    pub baseurl: String,
    /// The `ilink_user_id` of the person who scanned the code.
    pub binder: String,
    /// When the user typed `yes` to the consent (seconds since the epoch).
    pub consented: u64,
    /// Paired `ilink_user_id`s (the binder, at setup).
    pub users: Vec<String>,
}

impl WechatConfig {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("wechat.json")
    }

    /// The configuration, when WeChat is set up. Fails closed: no consent time, no token, no
    /// binder, or a base URL outside Tencent's names is "not set up".
    pub fn load(dir: &Path) -> Option<WechatConfig> {
        Self::load_unchecked(dir).filter(|config| crate::wechat_ilink::api_root(&config.baseurl).as_deref() == Some(config.baseurl.as_str()))
    }

    /// The same without the base URL check: for a running poller, whose client was built from a
    /// checked `load` and which only asks whether WeChat is still on and who is paired (tests build
    /// it against a loopback stand-in).
    pub fn load_unchecked(dir: &Path) -> Option<WechatConfig> {
        let value = read_settings(&Self::path(dir)).ok()?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        let config = WechatConfig {
            bot_token: text("bot_token")?,
            ilink_bot_id: text("ilink_bot_id")?,
            baseurl: text("baseurl")?,
            binder: text("ilink_user_id")?,
            consented: value.get("consented").and_then(Value::as_u64).filter(|at| *at > 0)?,
            users: value.get("users").and_then(Value::as_array).map(|users| users.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        };
        (value.get("enabled") == Some(&Value::Bool(true))).then_some(config)
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({
            "enabled": true,
            "bot_token": self.bot_token,
            "ilink_bot_id": self.ilink_bot_id,
            "baseurl": self.baseurl,
            "ilink_user_id": self.binder,
            "consented": self.consented,
            "users": self.users,
        });
        save_settings(&Self::path(dir), &text)
    }
}

/// `wechat-state.json`: the long poll's cursor, when the one-hour pause (`errcode -14`) ends, and
/// whether the server refused this client version, for `ragon chat status`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WechatState {
    pub cursor: String,
    pub paused_until: u64,
    pub version_refused: bool,
}

impl WechatState {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("wechat-state.json")
    }

    pub fn load(dir: &Path) -> WechatState {
        let value = match read_settings(&Self::path(dir)) {
            Ok(value) if value.is_object() => value,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            _ => return Self { paused_until: u64::MAX, ..Default::default() },
        };
        WechatState {
            cursor: value.get("cursor").and_then(Value::as_str).unwrap_or_default().to_string(),
            paused_until: value.get("paused_until").and_then(Value::as_u64).unwrap_or(0),
            version_refused: value.get("version_refused") == Some(&Value::Bool(true)),
        }
    }

    /// Changes the state under this process's lock, on what the file holds now: the poller, the
    /// renderer and `ragon chat status` all touch it, and a snapshot taken before a 35-second
    /// poll must not undo what another writer saved meanwhile.
    pub fn update(dir: &Path, change: impl FnOnce(&mut WechatState)) {
        let _guard = WECHAT_STATE_FILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut state = Self::load(dir);
        let before = state.clone();
        change(&mut state);
        if state != before {
            state.save(dir);
        }
    }

    pub fn save(&self, dir: &Path) {
        let text = json!({ "cursor": self.cursor, "paused_until": self.paused_until, "version_refused": self.version_refused });
        let _ = save_settings(&Self::path(dir), &text);
    }
}

/// `wecom.json` (specs/DREAMFERENCE_RAGON_MESSENGERS_KAKAO_WECHAT.md §7), 0600: the intelligent bot's
/// BotID and Secret, the consent, the members who may use it and the groups the owner allowed.
/// `"enabled": true` is what the egress audit's declared exception keys on; `ragon chat wecom off`
/// deletes the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WecomConfig {
    pub bot_id: String,
    pub secret: String,
    /// The bot's name as members @-mention it in a group (empty: not set, and then no group message
    /// counts as a tag, fail closed). Bounded and printable, see `valid_bot_name`.
    pub bot_name: String,
    /// When the user typed `yes` to the consent (seconds since the epoch).
    pub consented: u64,
    /// Paired WeCom `userid`s: they may talk to the bot one to one. Groups and their named
    /// members are the hub's group model (`groups.json`, MESSENGER_GROUPS), not this file's.
    pub users: Vec<String>,
}

/// Whether `name` can be the bot's @-name: 1 to 64 characters, no control characters, no leading or
/// trailing space, and no `@`. Spaces inside are allowed (WeCom names have them).
pub fn valid_bot_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=64).contains(&n) && name.trim() == name && !name.contains('@') && !name.chars().any(char::is_control)
}

impl WecomConfig {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("wecom.json")
    }

    /// The configuration, when WeCom is set up. Fails closed: no consent time, no BotID or no secret
    /// is "not set up".
    pub fn load(dir: &Path) -> Option<WecomConfig> {
        let value = read_settings(&Self::path(dir)).ok()?;
        let text = |key: &str| value.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        let list = |key: &str| value.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let config = WecomConfig {
            bot_id: text("bot_id")?,
            secret: text("secret")?,
            bot_name: text("bot_name").filter(|name| valid_bot_name(name)).unwrap_or_default(),
            consented: value.get("consented").and_then(Value::as_u64).filter(|at| *at > 0)?,
            users: list("users"),
        };
        (value.get("enabled") == Some(&Value::Bool(true))).then_some(config)
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({
            "enabled": true,
            "bot_id": self.bot_id,
            "secret": self.secret,
            "bot_name": self.bot_name,
            "consented": self.consented,
            "users": self.users,
        });
        save_settings(&Self::path(dir), &text)
    }
}

/// `wecom-state.json`: how the one connection stands, for `ragon chat status`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WecomState {
    /// Another connection with the same bot took this one over (the first is not fought back).
    pub kicked: bool,
    /// WeCom refused the BotID or the Secret.
    pub refused: bool,
}

impl WecomState {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("wecom-state.json")
    }

    pub fn load(dir: &Path) -> WecomState {
        let value = read_settings(&Self::path(dir)).unwrap_or_default();
        WecomState { kicked: value.get("kicked") == Some(&Value::Bool(true)), refused: value.get("refused") == Some(&Value::Bool(true)) }
    }

    pub fn save(&self, dir: &Path) {
        let text = json!({ "kicked": self.kicked, "refused": self.refused });
        let _ = save_settings(&Self::path(dir), &text);
    }
}

/// `matrix.json`, as `ragon-admin matrix` writes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MatrixConfig {
    /// Where the bridge reaches the homeserver: the loopback proxy, `http://127.0.0.1:6167`.
    pub homeserver: String,
    pub server_name: String,
    /// The only certificate authority trusted for an `https://` homeserver (PEM path); empty: the
    /// system's roots.
    pub ca_file: String,
    /// The bot's account, `@ragon:<server name>`.
    pub user_id: String,
    pub access_token: String,
    /// The users who may talk to the bot.
    pub allowed: Vec<String>,
}

impl MatrixConfig {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("matrix.json")
    }

    pub fn load(dir: &Path) -> Option<MatrixConfig> {
        let value = read_json(&Self::path(dir));
        let field = |name: &str| value.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
        let config = MatrixConfig {
            homeserver: field("homeserver"),
            server_name: field("server_name"),
            ca_file: field("ca_file"),
            user_id: field("user_id"),
            access_token: field("access_token"),
            allowed: value
                .get("allowed")
                .and_then(Value::as_array)
                .map(|users| users.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default(),
        };
        (!config.homeserver.is_empty() && !config.access_token.is_empty() && !config.user_id.is_empty()).then_some(config)
    }
}

/// `matrix-state.json`: the bridge's own Matrix state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MatrixState {
    pub next_batch: Option<String>,
    /// The direct room the bridge opened for each allowed user.
    pub rooms: BTreeMap<String, String>,
}

impl MatrixState {
    const LIMIT: usize = 1024 * 1024;

    pub fn path(dir: &Path) -> PathBuf {
        dir.join("matrix-state.json")
    }

    pub fn load(dir: &Path) -> MatrixState {
        use std::io::Read;
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let Ok(file) = options.open(Self::path(dir)) else { return Self::default() };
        if !file.metadata().is_ok_and(|m| m.is_file()) { return Self::default(); }
        let mut bytes = Vec::new();
        if file.take(Self::LIMIT as u64 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > Self::LIMIT { return Self::default(); }
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        MatrixState {
            next_batch: value.get("next_batch").and_then(Value::as_str).map(str::to_string),
            rooms: value
                .get("rooms")
                .and_then(Value::as_object)
                .map(|rooms| rooms.iter().filter_map(|(user, room)| Some((user.clone(), room.as_str()?.to_string()))).collect())
                .unwrap_or_default(),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let bytes = serde_json::to_vec(&json!({ "next_batch": self.next_batch, "rooms": self.rooms }))?;
        if bytes.len() > Self::LIMIT { return Err(std::io::Error::other("Matrix state too large")); }
        ragon_web_server::auth::private_dir(dir)?;
        let temp = dir.join(format!("matrix-state-{}.tmp", ragon_web_server::auth::random_hex(16)));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        let result = result.and_then(|_| std::fs::rename(&temp, Self::path(dir)));
        if result.is_err() { let _ = std::fs::remove_file(temp); }
        result
    }
}

/// `discord.json` (DISCORD §5).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiscordConfig {
    pub token: String,
    /// When the user typed `yes` to the privacy warning (seconds since the epoch).
    pub consented: u64,
    /// The bot's application id (`GET /applications/@me`): the commands and the interaction
    /// follow-ups are under it.
    pub application_id: String,
    /// Paired Discord user ids (snowflakes, kept as text), each with the DM channel it paired in.
    pub users: BTreeMap<String, String>,
}

impl DiscordConfig {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("discord.json")
    }

    /// The configuration, when Discord is set up.
    pub fn load(dir: &Path) -> Option<DiscordConfig> {
        let value = read_json(&Self::path(dir));
        let token = value.get("token")?.as_str()?.to_string();
        if token.is_empty() {
            return None;
        }
        Some(DiscordConfig {
            token,
            consented: value.get("consented").and_then(Value::as_u64).unwrap_or(0),
            application_id: value.get("application_id").and_then(Value::as_str).unwrap_or_default().to_string(),
            users: value
                .get("users")
                .and_then(Value::as_object)
                .map(|users| users.iter().filter_map(|(user, channel)| Some((user.clone(), channel.as_str()?.to_string()))).collect())
                .unwrap_or_default(),
        })
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({ "token": self.token, "consented": self.consented, "application_id": self.application_id, "users": self.users });
        write_private(&Self::path(dir), &serde_json::to_string_pretty(&text).unwrap_or_default())
    }

    pub fn new(token: String, application_id: String) -> DiscordConfig {
        DiscordConfig { token, consented: now_secs(), application_id, users: BTreeMap::new() }
    }

    /// The paired user whose DM `channel` is, if any.
    pub fn user_of_channel(&self, channel: &str) -> Option<&str> {
        self.users.iter().find(|(_, dm)| dm.as_str() == channel).map(|(user, _)| user.as_str())
    }
}

/// `discord-gateway.json`: what the Gateway is doing now, written by the Gateway as it changes
/// and read by `ragon chat status`. It is the Gateway's own state, not a count.
#[derive(Clone, Debug, PartialEq)]
pub enum GatewayStatus {
    /// Identified or resumed; events are flowing.
    Connected,
    /// Not connected; the Gateway is trying again.
    Reconnecting,
    /// The Gateway ended and will not retry: the reason says why.
    Stopped(String),
    /// The Gateway stopped at the user's identify limit.
    IdentifyLimit(String),
}

impl GatewayStatus {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("discord-gateway.json")
    }

    pub fn load(dir: &Path) -> Option<GatewayStatus> {
        let value = read_json(&Self::path(dir));
        let reason = || value.get("reason").and_then(Value::as_str).unwrap_or_default().to_string();
        match value.get("state").and_then(Value::as_str)? {
            "connected" => Some(GatewayStatus::Connected),
            "reconnecting" => Some(GatewayStatus::Reconnecting),
            "stopped" => Some(GatewayStatus::Stopped(reason())),
            "identify_limit" => Some(GatewayStatus::IdentifyLimit(reason())),
            _ => None,
        }
    }

    pub fn save(&self, dir: &Path) {
        let (state, reason) = match self {
            GatewayStatus::Connected => ("connected", ""),
            GatewayStatus::Reconnecting => ("reconnecting", ""),
            GatewayStatus::Stopped(reason) => ("stopped", reason.as_str()),
            GatewayStatus::IdentifyLimit(reason) => ("identify_limit", reason.as_str()),
        };
        let _ = write_private(&Self::path(dir), &json!({ "state": state, "reason": reason }).to_string());
    }

    /// The line `ragon chat status` prints; `bridge_running` false means the file is old.
    pub fn describe(status: Option<&GatewayStatus>, bridge_running: bool) -> String {
        match status {
            _ if !bridge_running => "stopped (the bridge is not running)".to_string(),
            Some(GatewayStatus::Connected) => "connected".to_string(),
            Some(GatewayStatus::Reconnecting) => "reconnecting".to_string(),
            Some(GatewayStatus::Stopped(reason)) => format!("stopped: {reason}"),
            Some(GatewayStatus::IdentifyLimit(reason)) => format!("stopped by the identify limit: {reason}"),
            None => "not connected yet".to_string(),
        }
    }
}

/// `discord-state.json`: the Gateway session to resume, and when the bridge identified (DISCORD
/// §3.1: Discord allows 1,000 identifies a day; the bridge stops past `discord_identify_limit`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiscordState {
    pub session_id: Option<String>,
    pub seq: Option<u64>,
    pub resume_url: Option<String>,
    /// Seconds since the epoch of each identify in the last 24 hours.
    pub identifies: Vec<u64>,
}

impl DiscordState {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("discord-state.json")
    }

    pub fn load(dir: &Path) -> DiscordState {
        let value = read_json(&Self::path(dir));
        DiscordState {
            session_id: value.get("session_id").and_then(Value::as_str).map(str::to_string),
            seq: value.get("seq").and_then(Value::as_u64),
            resume_url: value.get("resume_url").and_then(Value::as_str).map(str::to_string),
            identifies: value.get("identifies").and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = json!({ "session_id": self.session_id, "seq": self.seq, "resume_url": self.resume_url, "identifies": self.identifies });
        write_private(&Self::path(dir), &text.to_string())
    }

    /// Identifies in the 24 hours before `now`, dropping older ones.
    pub fn identifies_today(&mut self, now: u64) -> usize {
        self.identifies.retain(|at| now.saturating_sub(*at) < 24 * 60 * 60);
        self.identifies.len()
    }
}

/// Where pending Discord pairing codes live: their own folder, so a Telegram code cannot pair a
/// Discord account, nor the other way round.
pub fn discord_pairing_dir(dir: &Path) -> PathBuf {
    dir.join("discord")
}

pub fn issue_discord_pairing_code(dir: &Path) -> std::io::Result<String> {
    private_dir(dir)?;
    private_dir(&discord_pairing_dir(dir))?;
    ragon_web_server::auth::issue_pairing_code(&discord_pairing_dir(dir))
}

pub fn take_discord_pairing_code(dir: &Path, code: &str) -> bool {
    ragon_web_server::auth::take_pairing_code(&discord_pairing_dir(dir), code)
}

pub fn withdraw_discord_pairing_codes(dir: &Path) {
    ragon_web_server::auth::withdraw_pairing_codes(&discord_pairing_dir(dir))
}

/// A thread a chat started.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadRef {
    pub id: String,
    pub name: String,
}

/// One chat's threads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatThreads {
    pub current: Option<String>,
    /// Newest first.
    pub recent: Vec<ThreadRef>,
    /// When the conversation last moved, milliseconds since the epoch: the user's last message or
    /// the last answer (RAGON_CHAT §16.2). None in a file from before, taken as long ago.
    pub last_ms: Option<u64>,
    /// On a Telegram chat (`telegram:<chat id>`), the topic the user used last: the most recent
    /// message the user sent or the bot answered in that chat.
    pub last_topic: Option<i64>,
}

/// `threads.json`: chat key (`telegram:<chat id>`, `matrix:<room id>`) → its threads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Threads {
    pub chats: BTreeMap<String, ChatThreads>,
}

impl Threads {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("threads.json")
    }

    pub fn load(dir: &Path) -> Threads {
        let value = read_json(&Self::path(dir));
        let chats = value
            .get("chats")
            .and_then(Value::as_object)
            .map(|chats| {
                chats
                    .iter()
                    .map(|(key, chat)| {
                        let recent = chat
                            .get("recent")
                            .and_then(Value::as_array)
                            .map(|list| {
                                list.iter()
                                    .filter_map(|entry| {
                                        Some(ThreadRef {
                                            id: entry.get("id")?.as_str()?.to_string(),
                                            name: entry.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let current = chat.get("current").and_then(Value::as_str).map(str::to_string);
                        let last_ms = chat.get("last").and_then(Value::as_u64);
                        let last_topic = chat.get("last_topic").and_then(Value::as_i64);
                        (key.clone(), ChatThreads { current, recent, last_ms, last_topic })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Threads { chats }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let _file = threads_file();
        self.write(dir)
    }

    /// Loads `threads.json`, changes it and saves it, under the file's lock.
    pub fn update(dir: &Path, change: impl FnOnce(&mut Threads)) -> std::io::Result<()> {
        let _file = threads_file();
        let mut threads = Threads::load(dir);
        change(&mut threads);
        threads.write(dir)
    }

    /// The hub's save: its threads, keeping the `last_topic` the Telegram adapter wrote since
    /// (the only field the adapter writes), and making `touched`, when it is a Telegram topic, the
    /// chat's last topic. Under the file's lock.
    pub fn save_keeping_topics(&mut self, dir: &Path, touched: Option<&str>) -> std::io::Result<()> {
        let _file = threads_file();
        for (key, disk) in Threads::load(dir).chats {
            if disk.last_topic.is_some() || self.chats.contains_key(&key) {
                self.chats.entry(key).or_default().last_topic = disk.last_topic;
            }
        }
        if let Some((chat_id, Some(topic))) = touched.and_then(crate::telegram::target) {
            self.set_last_topic(chat_id, Some(topic));
        }
        self.write(dir)
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        let chats: serde_json::Map<String, Value> = self
            .chats
            .iter()
            .map(|(key, chat)| {
                let recent: Vec<Value> = chat.recent.iter().map(|t| json!({ "id": t.id, "name": t.name })).collect();
                let mut entry = json!({ "current": chat.current, "recent": recent, "last": chat.last_ms });
                if let Some(topic) = chat.last_topic {
                    entry["last_topic"] = json!(topic);
                }
                (key.clone(), entry)
            })
            .collect();
        write_private(&Self::path(dir), &serde_json::to_string_pretty(&json!({ "chats": chats })).unwrap_or_default())
    }

    /// Records a new thread as the chat's current one, keeping the newest `keep`.
    pub fn started(&mut self, chat: &str, thread: ThreadRef, keep: usize) {
        let entry = self.chats.entry(chat.to_string()).or_default();
        entry.current = Some(thread.id.clone());
        entry.recent.retain(|t| t.id != thread.id);
        entry.recent.insert(0, thread);
        entry.recent.truncate(keep);
        if let Some((chat_id, Some(topic))) = crate::telegram::target(chat) {
            self.chats.entry(format!("telegram:{chat_id}")).or_default().last_topic = Some(topic);
        }
    }

    /// The topic most recently used in a Telegram chat (`telegram:<chat id>`), or the topic entry
    /// with the newest `last_ms` in a `threads.json` from before `last_topic`.
    pub fn last_topic(&self, chat_id: i64) -> Option<i64> {
        let base = format!("telegram:{chat_id}");
        if let Some(chat) = self.chats.get(&base) {
            return chat.last_topic;
        }
        let prefix = format!("{base}/");
        self.chats
            .iter()
            .filter_map(|(key, chat)| Some((key.strip_prefix(&prefix)?.parse::<i64>().ok()?, chat.last_ms?)))
            .max_by_key(|(_, ms)| *ms)
            .map(|(topic, _)| topic)
    }

    /// Remembers the topic most recently used in a Telegram chat (`telegram:<chat id>`).
    pub fn set_last_topic(&mut self, chat_id: i64, topic: Option<i64>) {
        self.chats.entry(format!("telegram:{chat_id}")).or_default().last_topic = topic;
    }

    /// The chat that started `thread`, if any.
    pub fn chat_of(&self, thread: &str) -> Option<&str> {
        self.chats.iter().find(|(_, chat)| chat.recent.iter().any(|t| t.id == thread)).map(|(key, _)| key.as_str())
    }
}

/// The topic most recently used in a Telegram chat, read from `threads.json`.
pub fn last_topic(dir: &Path, chat_id: i64) -> Option<i64> {
    Threads::load(dir).last_topic(chat_id)
}

/// Remembers the topic most recently used in a Telegram chat in `threads.json`.
pub fn set_last_topic(dir: &Path, chat_id: i64, topic: Option<i64>) {
    let _ = Threads::update(dir, |threads| threads.set_last_topic(chat_id, topic));
}

/// One lock for `repo-topics.json` in this process.
static REPO_TOPICS_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn repo_topics_file() -> std::sync::MutexGuard<'static, ()> {
    REPO_TOPICS_FILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Path to `repo-topics.json`, which maps `(chat_id, repo_name) → topic_id`.
pub fn repo_topics_path(dir: &Path) -> PathBuf {
    dir.join("repo-topics.json")
}

/// Loads `repo-topics.json` as a map `"<chat_id>:<repo>" → topic_id`.
pub fn load_repo_topics(dir: &Path) -> BTreeMap<String, i64> {
    let value = read_json(&repo_topics_path(dir));
    let obj = value
        .get("topics")
        .and_then(Value::as_object)
        .or_else(|| value.as_object());
    let Some(obj) = obj else {
        return BTreeMap::new();
    };
    obj.iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_i64()?)))
        .collect()
}

/// Looks up the forum topic id for `(chat_id, repo)` in `repo-topics.json`.
pub fn repo_topic(dir: &Path, chat_id: i64, repo: &str) -> Option<i64> {
    let _guard = repo_topics_file();
    let key = format!("{chat_id}:{repo}");
    load_repo_topics(dir).get(&key).copied()
}

/// Records the forum topic id for `(chat_id, repo)` in `repo-topics.json`.
pub fn set_repo_topic(dir: &Path, chat_id: i64, repo: &str, topic_id: i64) {
    let _guard = repo_topics_file();
    let mut map = load_repo_topics(dir);
    let prefix = format!("{chat_id}:");
    map.retain(|k, &mut v| !(k.starts_with(&prefix) && v == topic_id));
    map.insert(format!("{chat_id}:{repo}"), topic_id);
    let text = serde_json::to_string_pretty(&json!({ "topics": map })).unwrap_or_default();
    let _ = write_private(&repo_topics_path(dir), &text);
}

/// Looks up the repository name for `(chat_id, topic_id)` in `repo-topics.json`.
pub fn repo_for_topic(dir: &Path, chat_id: i64, topic_id: i64) -> Option<String> {
    let _guard = repo_topics_file();
    let prefix = format!("{chat_id}:");
    load_repo_topics(dir)
        .into_iter()
        .find_map(|(k, v)| (v == topic_id).then(|| k.strip_prefix(&prefix).map(str::to_string)).flatten())
}

/// Whether `topic_id` in `chat_id` is a repository topic in `repo-topics.json`.
pub fn is_repo_topic(dir: &Path, chat_id: i64, topic_id: i64) -> bool {
    repo_for_topic(dir, chat_id, topic_id).is_some()
}

/// Pending Telegram pairing codes live in `<chat dir>/pairing/`, under their hash, ten minutes, one
/// use: the web crate's own functions, pointed at this folder.
pub fn issue_pairing_code(dir: &Path) -> std::io::Result<String> {
    ragon_web_server::auth::issue_pairing_code(dir)
}

pub fn take_pairing_code(dir: &Path, code: &str) -> bool {
    ragon_web_server::auth::take_pairing_code(dir, code)
}

pub fn withdraw_pairing_codes(dir: &Path) {
    ragon_web_server::auth::withdraw_pairing_codes(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-chat-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn telegram_round_trips_privately() {
        let dir = scratch("telegram");
        assert_eq!(TelegramConfig::load(&dir), None);
        let mut config = TelegramConfig::new("123:abc".to_string());
        config.users.push(42);
        config.save(&dir).unwrap();
        assert_eq!(TelegramConfig::load(&dir), Some(config));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(TelegramConfig::path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn discord_round_trips_privately_and_pairs_apart_from_telegram() {
        let dir = scratch("discord");
        assert_eq!(DiscordConfig::load(&dir), None);
        let mut config = DiscordConfig::new("bot-token".to_string(), "1100".to_string());
        config.users.insert("4242".to_string(), "7777".to_string());
        config.save(&dir).unwrap();
        let loaded = DiscordConfig::load(&dir).unwrap();
        assert_eq!(loaded, config);
        assert_eq!(loaded.user_of_channel("7777"), Some("4242"));
        assert_eq!(loaded.user_of_channel("4242"), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(DiscordConfig::path(&dir)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let telegram_code = issue_pairing_code(&dir).unwrap();
        assert!(!take_discord_pairing_code(&dir, &telegram_code));
        let code = issue_discord_pairing_code(&dir).unwrap();
        assert!(!take_pairing_code(&dir, &code));
        assert!(take_discord_pairing_code(&dir, &code));
        assert!(!take_discord_pairing_code(&dir, &code));
        let mut state = DiscordState { identifies: vec![10, 90_000, 100_000], ..DiscordState::default() };
        assert_eq!(state.identifies_today(100_100), 2);
        state.session_id = Some("s".to_string());
        state.save(&dir).unwrap();
        assert_eq!(DiscordState::load(&dir), state);
    }

    #[test]
    fn threads_keep_the_newest_and_know_their_chat() {
        let dir = scratch("threads");
        let mut threads = Threads::load(&dir);
        for n in 0..12 {
            threads.started("telegram:7", ThreadRef { id: format!("t{n}"), name: format!("q{n}") }, 10);
        }
        threads.save(&dir).unwrap();
        let threads = Threads::load(&dir);
        let chat = &threads.chats["telegram:7"];
        assert_eq!(chat.current.as_deref(), Some("t11"));
        assert_eq!(chat.recent.len(), 10);
        assert_eq!(chat.recent[0].id, "t11");
        assert_eq!(threads.chat_of("t5"), Some("telegram:7"));
        assert_eq!(threads.chat_of("t0"), None);
    }

    #[test]
    fn threads_remember_the_last_telegram_topic_in_threads_json() {
        let dir = scratch("last-topic");
        assert_eq!(last_topic(&dir, 111), None);
        set_last_topic(&dir, 111, Some(5));
        assert_eq!(last_topic(&dir, 111), Some(5));
        let mut threads = Threads::load(&dir);
        threads.started("telegram:111/9", ThreadRef { id: "t1".into(), name: "q1".into() }, 10);
        threads.save(&dir).unwrap();
        assert_eq!(last_topic(&dir, 111), Some(9));
        set_last_topic(&dir, 111, None);
        assert_eq!(last_topic(&dir, 111), None);
    }

    #[test]
    fn concurrent_writers_of_threads_json_lose_no_change() {
        let dir = scratch("threads-lock");
        let writers: Vec<_> = (0..8)
            .map(|writer| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for topic in 0..25 {
                        set_last_topic(&dir, writer, Some(topic));
                        let mut hub = Threads::default();
                        hub.started(&format!("matrix:{writer}"), ThreadRef { id: format!("t{writer}"), name: "q".into() }, 10);
                        hub.save_keeping_topics(&dir, None).unwrap();
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let threads = Threads::load(&dir);
        for writer in 0..8 {
            assert_eq!(threads.last_topic(writer), Some(24), "telegram:{writer}");
        }
    }

    #[test]
    fn pairing_codes_are_one_use_and_kept_as_hashes() {
        let dir = scratch("pairing");
        let code = issue_pairing_code(&dir).unwrap();
        let listing: Vec<String> =
            std::fs::read_dir(dir.join("pairing")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(listing.iter().all(|name| !name.contains(&code)));
        assert!(take_pairing_code(&dir, &code));
        assert!(!take_pairing_code(&dir, &code));
    }

    #[test]
    fn matrix_needs_a_homeserver_a_user_and_a_token() {
        let dir = scratch("matrix");
        write_private(&MatrixConfig::path(&dir), r#"{"homeserver":"http://127.0.0.1:6167","user_id":"@ragon:x","access_token":"t","allowed":["@owner:x"]}"#).unwrap();
        let config = MatrixConfig::load(&dir).unwrap();
        assert_eq!(config.allowed, vec!["@owner:x".to_string()]);
        write_private(&MatrixConfig::path(&dir), r#"{"homeserver":"http://127.0.0.1:6167"}"#).unwrap();
        assert_eq!(MatrixConfig::load(&dir), None);
        let mut state = MatrixState { next_batch: Some("s1".to_string()), ..Default::default() };
        state.rooms.insert("@owner:x".to_string(), "!r:x".to_string());
        state.save(&dir).unwrap();
        assert_eq!(MatrixState::load(&dir), state);
    }
}
