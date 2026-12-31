//! The Discord adapter (RAGON_DISCORD §3): like Telegram, the less private messenger, for users
//! who typed `yes` to everything passing through Discord's servers unencrypted.
//!
//! It is an outbound client only: the Gateway ([`crate::discord_gateway`]) brings the events, the
//! REST API takes the answers, and no port is opened. It answers in its own DM with a paired user
//! and nowhere else (pairing is `/pair <code>` with a code `ragon chat discord pair` wrote), leaves
//! every server it is added to, and renders the hub's output: a status line with a Stop button and
//! Discord's typing indicator while a turn runs, the final answer as Discord Markdown split under
//! 2,000 characters, approvals as buttons, repo notices with a link button to `ragon web`. Every
//! message it sends pings nobody (`allowed_mentions` empty) and shows no embed. The token travels
//! in a header only, and an interaction's token in a URL, so no error is shown with its URL.
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use reqwest::Method;
use serde_json::Value;
use serde_json::json;
use tokio::sync::Mutex;
use tokio::sync::mpsc;
use crate::attachments::Media;
use crate::blocks;
use crate::hub::AIRGAP_LINE;
use crate::hub::HELP;
use crate::hub::Inbound;
use crate::hub::Outbound;
use crate::hub::airgap_pause;
use crate::hub::airgap_withheld;
use crate::render;
use crate::repo_notice::AppThreadId;
use crate::repo_notice::RepoName;
use crate::telegram::REPLY_LIMIT;
use crate::telegram::approval_callback;
use crate::telegram::json_up_to;

pub const API_ROOT: &str = "https://discord.com/api/v10";
/// Discord's limit is 2,000 characters; this leaves room for a reopened code fence.
pub const MESSAGE_LIMIT: usize = 1900;
/// An approval's text, at most (the buttons carry the choice).
const APPROVAL_TEXT_LIMIT: usize = 1000;
/// The most message parts a long approval may take before no buttons are offered.
const APPROVAL_PARTS_LIMIT: usize = 4;
/// The largest attachment the bridge downloads.
pub const DOWNLOAD_LIMIT: u64 = 20 * 1024 * 1024;
/// Where attachments may come from: Discord's own CDN, fetched without the token.
const DOWNLOAD_PREFIXES: [&str; 2] = ["https://cdn.discordapp.com/", "https://media.discordapp.net/"];
/// `SUPPRESS_EMBEDS`: no link preview fetched for anything the bot sends.
const SUPPRESS_EMBEDS: u64 = 1 << 2;
/// `EPHEMERAL`: an interaction answer only the person who pressed sees.
const EPHEMERAL: u64 = 1 << 6;
/// Discord's typing indicator lasts 10 seconds.
const TYPING_EVERY: Duration = Duration::from_secs(8);
/// A command's "thinking…" answer is removed when nothing used it this long.
const PENDING_UNUSED: Duration = Duration::from_secs(30);
/// An interaction token is valid for 15 minutes.
const INTERACTION_VALID: Duration = Duration::from_secs(14 * 60);
const PAIRING_ATTEMPTS: u32 = 10;
const UNPAIRED_REPLY_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// `BOT_DM`: the only context the bridge answers in.
const BOT_DM: u64 = 1;
const STOP_ID: &str = "stop";
const OVERSIZED: &str = "Discord's reply is larger than the bridge reads";

/// A REST error, without the request's URL (an interaction's token is in it).
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub description: String,
    /// The HTTP status, 0 when no answer came.
    pub status: u16,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.description)
    }
}

#[derive(Clone)]
pub struct DiscordApi {
    root: String,
    token: String,
    http: reqwest::Client,
    /// Attachments are fetched by a client that follows no redirect.
    files: reqwest::Client,
    download_prefixes: Vec<String>,
}

impl DiscordApi {
    /// `root` is `https://discord.com/api/v10`, or a test's stand-in.
    pub fn new(root: &str, token: &str) -> DiscordApi {
        let files = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        DiscordApi {
            root: root.trim_end_matches('/').to_string(),
            token: token.to_string(),
            http: reqwest::Client::new(),
            files,
            download_prefixes: DOWNLOAD_PREFIXES.iter().map(|p| p.to_string()).collect(),
        }
    }

    /// Attachments allowed from these prefixes instead of Discord's CDN (tests).
    pub fn with_download_prefixes(mut self, prefixes: Vec<String>) -> DiscordApi {
        self.download_prefixes = prefixes;
        self
    }

    /// The token, for the Gateway's identify and resume.
    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    /// A REST call. A rate limit (429) is waited out and retried, up to three times.
    pub async fn request(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value, ApiError> {
        let withheld = || ApiError { description: "withheld".to_string(), status: 0 };
        self.request_while(method, path, body, || true).await.unwrap_or_else(|| Err(withheld()))
    }

    /// [`DiscordApi::request`], asking `open` right before every attempt: `None` when it said no, and
    /// nothing was sent since. The waits for a rate limit can add up to three minutes.
    async fn request_while(&self, method: Method, path: &str, body: Option<Value>, open: impl Fn() -> bool) -> Option<Result<Value, ApiError>> {
        let failed = |err: reqwest::Error| ApiError { description: err.without_url().to_string(), status: 0 };
        for attempt in 0..4 {
            if !open() {
                return None;
            }
            let mut request = self
                .http
                .request(method.clone(), format!("{}{path}", self.root))
                .header("Authorization", format!("Bot {}", self.token))
                .timeout(Duration::from_secs(30));
            if let Some(body) = &body {
                request = request.json(body);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(err) => return Some(Err(failed(err))),
            };
            let status = response.status().as_u16();
            let Some(value) = json_up_to(response, REPLY_LIMIT).await else {
                return Some(Err(ApiError { description: OVERSIZED.to_string(), status }));
            };
            if (200..300).contains(&status) {
                return Some(Ok(value));
            }
            let wait = value.get("retry_after").and_then(Value::as_f64).unwrap_or(1.0);
            if status == 429 && attempt < 3 && wait <= 60.0 {
                tokio::time::sleep(Duration::from_secs_f64(wait.max(0.0))).await;
                continue;
            }
            let message = value.get("message").and_then(Value::as_str).unwrap_or("Discord refused the request");
            return Some(Err(ApiError { description: format!("{message} (HTTP {status})"), status }));
        }
        Some(Err(ApiError { description: "Discord kept rate-limiting the request".to_string(), status: 429 }))
    }

    /// Sends a message into a channel.
    pub async fn send(&self, channel: &str, body: Value) -> Result<Value, ApiError> {
        self.request(Method::POST, &format!("/channels/{channel}/messages"), Some(body)).await
    }

    /// Sends a file into a channel (multipart, `payload_json` and `files[0]`).
    pub async fn upload(&self, channel: &str, name: &str, bytes: &[u8]) -> Result<Value, ApiError> {
        let failed = |err: reqwest::Error| ApiError { description: err.without_url().to_string(), status: 0 };
        let boundary = format!("ragon{:016x}", boundary_seed());
        let safe: String = name.chars().map(|c| if c == '"' || c.is_control() { '_' } else { c }).collect();
        let payload = json!({ "allowed_mentions": { "parse": [] }, "flags": SUPPRESS_EMBEDS, "attachments": [{ "id": 0, "filename": safe }] });
        let mut body = Vec::with_capacity(bytes.len() + 512);
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{payload}\r\n").as_bytes());
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{safe}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let response = self
            .http
            .post(format!("{}/channels/{channel}/messages", self.root))
            .header("Authorization", format!("Bot {}", self.token))
            .header("Content-Type", format!("multipart/form-data; boundary={boundary}"))
            .body(body)
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(failed)?;
        let status = response.status().as_u16();
        let Some(value) = json_up_to(response, REPLY_LIMIT).await else {
            return Err(ApiError { description: OVERSIZED.to_string(), status });
        };
        if (200..300).contains(&status) {
            return Ok(value);
        }
        let message = value.get("message").and_then(Value::as_str).unwrap_or("Discord refused the file");
        Err(ApiError { description: format!("{message} (HTTP {status})"), status })
    }

    /// Downloads an attachment the user sent: only from Discord's CDN, without the token, at most
    /// [`DOWNLOAD_LIMIT`] bytes.
    pub async fn download(&self, url: &str) -> Result<Vec<u8>, ApiError> {
        let failed = |description: String| ApiError { description, status: 0 };
        if !self.download_prefixes.iter().any(|prefix| url.starts_with(prefix.as_str())) {
            return Err(failed("the file is not on Discord's CDN".to_string()));
        }
        let mut response = self.files.get(url).timeout(Duration::from_secs(120)).send().await.map_err(|err| failed(err.without_url().to_string()))?;
        if !response.status().is_success() {
            return Err(failed(format!("Discord refused the download (HTTP {})", response.status().as_u16())));
        }
        if response.content_length().is_some_and(|length| length > DOWNLOAD_LIMIT) {
            return Err(failed("the file is larger than the bridge downloads".to_string()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| failed(err.without_url().to_string()))? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > DOWNLOAD_LIMIT {
                return Err(failed("the file is larger than the bridge downloads".to_string()));
            }
        }
        Ok(bytes)
    }

    /// Guild registration and acknowledgements have no response payload to consume.
    async fn guild_request(&self, method: Method, path: &str, body: Value) -> bool {
        self.http.request(method, format!("{}{path}", self.root))
            .header("Authorization", format!("Bot {}", self.token))
            .timeout(Duration::from_secs(10))
            .json(&body)
            .send().await.is_ok_and(|response| response.status().is_success())
    }

    /// Answers an interaction (within Discord's 3 seconds).
    async fn answer(&self, id: &str, token: &str, body: Value) -> Result<Value, ApiError> {
        self.request(Method::POST, &format!("/interactions/{id}/{token}/callback"), Some(body)).await
    }
}

/// A multipart boundary that differs between requests.
fn boundary_seed() -> u64 {
    use std::hash::BuildHasher;
    std::collections::hash_map::RandomState::new().hash_one(Instant::now())
}

/// What setup and the adapter refuse or warn about in `GET /applications/@me` (§3.2): an
/// Interactions Endpoint URL would take the interactions off the Gateway, and webhook events
/// would send events to a URL; a public bot can be added by anyone (a warning: it leaves).
pub fn check_application(app: &Value) -> Result<Vec<String>, String> {
    if app.get("interactions_endpoint_url").and_then(Value::as_str).is_some_and(|url| !url.trim().is_empty()) {
        return Err("the application has an Interactions Endpoint URL; clear it in the Developer Portal (General Information) so interactions come over the Gateway".to_string());
    }
    if app.get("event_webhooks_status").and_then(Value::as_u64) == Some(2) {
        return Err("the application has webhook events on; switch them off in the Developer Portal (Webhooks)".to_string());
    }
    let mut warnings = Vec::new();
    if app.get("bot_public") == Some(&Value::Bool(true)) {
        warnings.push("Public Bot is on: anyone can add the bot to a server (it leaves at once). Switch it off in the Developer Portal (Bot).".to_string());
    }
    Ok(warnings)
}

/// The slash commands, each for the bot's DM alone (`contexts: [BOT_DM]`); `/app` only when a
/// front is set.
pub fn commands(front: bool) -> Value {
    Value::Array(command_list(front))
}

fn command_list(front: bool) -> Vec<Value> {
    let command = |name: &str, description: &str, option: Option<(&str, &str, u64, bool)>| {
        let mut command = json!({ "name": name, "description": description, "type": 1, "integration_types": [0, 1], "contexts": [BOT_DM] });
        if let Some((option, description, kind, required)) = option {
            command["options"] = json!([{ "name": option, "description": description, "type": kind, "required": required }]);
        }
        command
    };
    let mut list = vec![
        command("new", "Start a new conversation", None),
        command("stop", "Stop the running answer", None),
        command("threads", "List recent conversations", None),
        command("use", "Continue a listed conversation", Some(("n", "Its number in /threads", 4, true))),
        command("status", "What the machine is doing", None),
        command("push", "Push this conversation's branch, after you confirm", None),
        command("merge", "Merge its branch into the default branch, after you confirm", None),
        command("night", "Queue a task for Night Shift", Some(("task", "What to do overnight", 3, true))),
        command("auto", "Manage scheduled automations", Some(("args", "list, or show|pause|resume|run <id>", 3, true))),
        command("help", "What this bot does", None),
        command("pair", "Pair with a code from `ragon chat discord pair`", Some(("code", "The pairing code", 3, true))),
    ];
    if front {
        list.push(command("app", "Open Ragon in the browser", None));
    }
    list
}

/// The commands of a server with an allowed channel, registered for that server alone: only `/stop`.
/// Pairing and the other commands stay in the bot's direct messages.
fn guild_commands() -> Value {
    let mut list = command_list(false);
    list.retain(|command| command["name"] == "stop");
    for command in list.iter_mut().filter_map(Value::as_object_mut) {
        command.remove("integration_types");
        command.remove("contexts");
    }
    Value::Array(list)
}

/// The link that installs the bot to the owner's own account (user install, no server; D3).
pub fn install_url(application_id: &str) -> String {
    format!("https://discord.com/oauth2/authorize?client_id={application_id}&integration_type=1&scope=applications.commands")
}

/// A slash command as the text the hub reads (`/use 2`, `/night …`).
fn command_text(data: &Value) -> Option<String> {
    let name = data.get("name").and_then(Value::as_str)?;
    let mut text = format!("/{name}");
    for option in data.get("options").and_then(Value::as_array).into_iter().flatten() {
        let value = match option.get("value") {
            Some(Value::String(value)) => value.trim().to_string(),
            Some(Value::Number(value)) => value.to_string(),
            _ => continue,
        };
        if !value.is_empty() {
            text.push(' ');
            text.push_str(&value);
        }
    }
    Some(text)
}

/// A message body: no mention pings anyone, no link is previewed.
fn message(content: &str) -> Value {
    json!({ "content": content, "allowed_mentions": { "parse": [] }, "flags": SUPPRESS_EMBEDS })
}

fn link_button(label: &str, url: &str) -> Value {
    json!({ "type": 2, "style": 5, "label": label, "url": url })
}

fn row(buttons: Vec<Value>) -> Value {
    json!({ "type": 1, "components": buttons })
}

/// A plain text message with buttons under it.
fn with_buttons(content: &str, buttons: Vec<Value>) -> Value {
    let mut body = message(content);
    if !buttons.is_empty() {
        body["components"] = json!([row(buttons)]);
    }
    body
}

/// Markdown to Discord's Markdown, through blocks.rs's parser: everything the model wrote that
/// Discord would read as markup is escaped, so only the structure the parser found is styled.
pub fn to_discord(markdown: &str) -> String {
    blocks::to_blocks(markdown).iter().map(block).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn block(value: &Value) -> String {
    let text = value.get("text").cloned().unwrap_or_default();
    match value.get("type").and_then(Value::as_str).unwrap_or_default() {
        "heading" => {
            let size = value.get("size").and_then(Value::as_u64).unwrap_or(1).clamp(1, 3) as usize;
            format!("{} {}", "#".repeat(size), rich(&text).replace('\n', " "))
        }
        "pre" => {
            // Only a plain language name: a backtick or a space in it would end or change the fence.
            let language: String = value.get("language").and_then(Value::as_str).unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '#')).take(20).collect();
            format!("```{language}\n{}\n```", fenced(text.as_str().unwrap_or_default()))
        }
        "divider" => "──────────".to_string(),
        "table" => table(value),
        "blockquote" => {
            let inner = value.get("blocks").and_then(Value::as_array).map(|blocks| blocks.iter().map(block).collect::<Vec<_>>().join("\n\n")).unwrap_or_default();
            inner.lines().map(|line| if line.is_empty() { ">".to_string() } else { format!("> {line}") }).collect::<Vec<_>>().join("\n")
        }
        "list" => {
            let items = value.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut lines = Vec::new();
            for item in &items {
                let marker = match item.get("value").and_then(Value::as_u64) {
                    Some(number) => format!("{number}."),
                    None => "-".to_string(),
                };
                let body = item.get("blocks").and_then(Value::as_array).map(|blocks| blocks.iter().map(block).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                let pad = " ".repeat(marker.chars().count() + 1);
                for (n, line) in body.lines().enumerate() {
                    lines.push(match n {
                        0 => format!("{marker} {line}"),
                        _ if line.is_empty() => String::new(),
                        _ => format!("{pad}{line}"),
                    });
                }
                if body.is_empty() {
                    lines.push(marker);
                }
            }
            lines.join("\n")
        }
        _ => line_starts(&rich(&text)),
    }
}

/// Code inside a fence: a fence in the code cannot close the block.
fn fenced(code: &str) -> String {
    code.replace("```", "`\u{200b}``")
}

/// A table as a padded text block (Discord draws none).
fn table(value: &Value) -> String {
    let rows: Vec<Vec<String>> = value
        .get("cells")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().map(|row| row.as_array().map(|cells| cells.iter().map(|cell| plain(cell.get("text").unwrap_or(&Value::Null)).replace('\n', " ")).collect()).unwrap_or_default()).collect())
        .unwrap_or_default();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns).map(|c| rows.iter().filter_map(|row| row.get(c)).map(|cell| cell.chars().count()).max().unwrap_or(0)).collect();
    let mut lines = Vec::new();
    for (n, row) in rows.iter().enumerate() {
        let cells: Vec<String> = (0..columns).map(|c| {
            let cell = row.get(c).map(String::as_str).unwrap_or_default();
            format!("{cell}{}", " ".repeat(widths[c].saturating_sub(cell.chars().count())))
        }).collect();
        lines.push(cells.join(" | ").trim_end().to_string());
        if n == 0 {
            lines.push(widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("-+-"));
        }
    }
    format!("```\n{}\n```", fenced(&lines.join("\n")))
}

/// Rich text's characters with no styling (inside a code block).
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(plain).collect(),
        Value::Object(object) => {
            let text = plain(object.get("text").unwrap_or(&Value::Null));
            match object.get("url").and_then(Value::as_str) {
                Some(url) if object.get("type").and_then(Value::as_str) == Some("url") => format!("{text} ({url})"),
                _ => text,
            }
        }
        _ => String::new(),
    }
}

/// Rich text (blocks.rs's `RichText`) as Discord Markdown.
fn rich(value: &Value) -> String {
    match value {
        Value::String(text) => escape(text),
        Value::Array(parts) => parts.iter().map(rich).collect(),
        Value::Object(object) => {
            let inner = object.get("text").unwrap_or(&Value::Null);
            match object.get("type").and_then(Value::as_str).unwrap_or_default() {
                "bold" => format!("**{}**", rich(inner)),
                "italic" => format!("*{}*", rich(inner)),
                "strikethrough" => format!("~~{}~~", rich(inner)),
                "code" => code_span(&plain(inner)),
                "url" => {
                    let url = object.get("url").and_then(Value::as_str).unwrap_or_default();
                    if url.contains(['<', '>']) {
                        format!("{} ({})", rich(inner), escape(url))
                    } else {
                        format!("{} (<{url}>)", rich(inner))
                    }
                }
                _ => rich(inner),
            }
        }
        _ => String::new(),
    }
}

fn code_span(code: &str) -> String {
    let code = code.replace('\n', " ");
    if code.contains('`') { format!("`` {} ``", code.replace("``", "`\u{200b}`")) } else { format!("`{code}`") }
}

/// Plain text with every character Discord reads as markup escaped, a mass mention broken, and a
/// bare address wrapped in `<…>` (no preview, nothing escaped inside it).
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while !rest.is_empty() {
        let next_url = ["https://", "http://"].iter().filter_map(|scheme| rest.find(scheme)).min();
        let (before, url) = match next_url {
            Some(at) => (&rest[..at], Some(at)),
            None => (rest, None),
        };
        for c in before.chars() {
            if matches!(c, '\\' | '*' | '_' | '~' | '`' | '|' | '<' | '>' | '[' | ']' | '#') {
                out.push('\\');
            }
            out.push(c);
        }
        let Some(at) = url else { break };
        let tail = &rest[at..];
        let end = tail.find(|c: char| c.is_whitespace() || c == '<' || c == '>').unwrap_or(tail.len());
        let mut address = &tail[..end];
        while let Some(stripped) = address.strip_suffix(['.', ',', ';', ':', '!', '?', ')', '\'', '"']) {
            address = stripped;
        }
        if address.len() <= "https://".len() {
            out.push_str(&tail[..1]);
            rest = &tail[1..];
            continue;
        }
        out.push('<');
        out.push_str(address);
        out.push('>');
        rest = &tail[address.len()..];
    }
    out.replace("@everyone", "@\u{200b}everyone").replace("@here", "@\u{200b}here")
}

/// A paragraph's lines that Discord would read as a list item or a quote are escaped.
fn line_starts(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.starts_with(['-', '+']) {
                return format!("\\{line}");
            }
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            if digits > 0 && line[digits..].starts_with(". ") {
                return format!("{}\\{}", &line[..digits], &line[digits..]);
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Text cut to `limit` characters, with an ellipsis.
fn cut(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(limit.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The chat key of a Discord DM channel.
pub fn chat_key(channel: &str) -> String {
    format!("discord:{channel}")
}

/// A command's deferred answer waiting for the hub's reply (§3.4).
#[derive(Clone)]
struct PendingAnswer {
    token: String,
    at: Instant,
}

type Pending = Arc<Mutex<HashMap<String, PendingAnswer>>>;

struct GuildCommands {
    channels: Vec<String>,
    registered: Option<bool>,
}

/// The events the Gateway passes on: DMs, interactions and server joins.
pub struct Events {
    api: DiscordApi,
    dir: PathBuf,
    hub: mpsc::UnboundedSender<Inbound>,
    pending: Pending,
    front_url: Option<String>,
    /// The one server the bot stays in, when the owner shares one with it (D3's fallback).
    home_server: Option<String>,
    wrong_codes: u32,
    /// When each stranger was last told the bot is private.
    strangers: HashMap<String, Instant>,
    /// Whether the node has accounts: then a DM pairs to a signed-in user through `ragon pair`;
    /// without, through `ragon chat discord pair`'s local code as in 0.9.7.
    accounts: bool,
    /// The release gate's test peer, when the node's config names one: see [`TestPeer`].
    test_peer: Option<TestPeer>,
    /// The bot's own user id when guild channels are on (MESSENGER_GROUPS GR5): the id a tag
    /// names. `None`: servers are left and every server message is ignored, as in 0.9.10.
    groups_as: Option<String>,
    /// The application the server commands are registered for (not always the bot's own id).
    application: String,
    // Discord limits guilds to 500 channels. Keep a bounded snapshot so changes to
    // the local allow list also update registrations while the gateway stays open.
    guilds: HashMap<String, GuildCommands>,
}

/// The release gate's E11 (scripts/auth_e2e.sh): a test bot plays the phone. Discord lets no bot DM
/// another bot and no bot press a button, so this one bot, and only in this one channel of the home
/// server, is read like a DM: its messages mention the bridge (`<@bridge> text`, so the privileged
/// message-content intent stays off), and a message whose text is a button's id presses that button.
/// Off unless `[chat] discord_test_peer` and `discord_test_channel` are both set with a home server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestPeer {
    /// The test bot's user id.
    pub bot: String,
    /// The home server's channel it writes in.
    pub channel: String,
}

impl Events {
    pub fn new(api: DiscordApi, dir: PathBuf, hub: mpsc::UnboundedSender<Inbound>, front_url: Option<String>) -> Events {
        Events { api, dir, hub, pending: Pending::default(), front_url, home_server: None, wrong_codes: 0, strangers: HashMap::new(), accounts: true, test_peer: None, groups_as: None, application: String::new(), guilds: HashMap::new() }
    }

    /// Sets whether the node has accounts (default: yes).
    #[must_use]
    pub fn with_accounts(mut self, accounts: bool) -> Events {
        self.accounts = accounts;
        self
    }

    /// Turns guild channels on (MESSENGER_GROUPS GR5): `bot` is the bot's own user id, which a
    /// mention or a reply must name to be a tag. The bot then stays in every server it joins, silent
    /// until the owner allows a channel (GR-1), and reads only the messages that tag it.
    #[must_use]
    pub fn with_groups(mut self, bot: Option<String>, application: &str) -> Events {
        self.groups_as = bot.filter(|id| is_snowflake(id));
        self.application = application.to_string();
        self
    }

    /// What a stranger is told: how to pair on a node with accounts, 0.9.7's line without.
    fn unpaired_reply(&self) -> String {
        if self.accounts { crate::bindings::instruction_in(&self.dir, "discord") } else { crate::telegram::LEGACY_UNPAIRED_REPLY.to_string() }
    }

    pub fn with_home_server(mut self, home_server: Option<String>) -> Events {
        self.home_server = home_server;
        self
    }

    /// Reads the release gate's test peer (only with a home server; see [`TestPeer`]).
    #[must_use]
    pub fn with_test_peer(mut self, test_peer: Option<TestPeer>) -> Events {
        self.test_peer = test_peer;
        self
    }

    /// Whether a message is the test peer's, in its channel of the home server.
    fn from_test_peer(&self, data: &Value) -> bool {
        let (Some(peer), Some(home)) = (&self.test_peer, &self.home_server) else { return false };
        data.get("guild_id").and_then(Value::as_str) == Some(home.as_str())
            && data.get("channel_id").and_then(Value::as_str) == Some(peer.channel.as_str())
            && data.pointer("/author/id").and_then(Value::as_str) == Some(peer.bot.as_str())
            && data.pointer("/author/bot") == Some(&Value::Bool(true))
    }

    fn with_pending(mut self, pending: Pending) -> Events {
        self.pending = pending;
        self
    }

    pub async fn run(mut self, mut events: mpsc::UnboundedReceiver<(String, Value)>) {
        let mut refresh = tokio::time::interval(Duration::from_secs(60));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                item = events.recv() => match item {
                    Some((name, data)) => self.handle(&name, &data).await,
                    None => break,
                },
                _ = refresh.tick(), if self.groups_as.is_some() => {
                    let groups = crate::groups::Groups::load(&self.dir);
                    for guild in self.guilds.keys().cloned().collect::<Vec<_>>() {
                        self.register_guild(&guild, &groups).await;
                    }
                }
            }
        }
    }

    async fn register_guild(&mut self, guild: &str, groups: &crate::groups::Groups) {
        if self.groups_as.is_none() || !is_snowflake(&self.application) {
            return;
        }
        let Some(state) = self.guilds.get_mut(guild) else { return };
        let enabled = state.channels.iter().any(|id| groups.is_allowed(&chat_key(id)));
        if state.registered == Some(enabled) {
            return;
        }
        let body = if enabled { guild_commands() } else { json!([]) };
        let path = format!("/applications/{}/guilds/{guild}/commands", self.application);
        if self.api.guild_request(Method::PUT, &path, body).await {
            state.registered = Some(enabled);
        }
    }

    pub async fn handle(&mut self, name: &str, data: &Value) {
        match name {
            "MESSAGE_CREATE" => self.on_message(data).await,
            "INTERACTION_CREATE" => self.on_interaction(data).await,
            // An edit is never a new message (GR5): a stranger could edit a tag into a message after the
            // owner saw it, or an old one into a tag. A delete changes nothing the bridge holds.
            "MESSAGE_UPDATE" | "MESSAGE_DELETE" => {}
            "GUILD_CREATE" if self.groups_as.is_some() => {
                let Some(guild) = data["id"].as_str().filter(|id| is_snowflake(id)) else { return };
                let Some(channels) = data["channels"].as_array() else { return };
                if !self.guilds.contains_key(guild) && self.guilds.len() >= 256 { return; }
                let ids = if channels.len() <= 500 {
                    channels.iter().filter_map(|ch| ch["id"].as_str().filter(|id| is_snowflake(id)).map(str::to_owned)).collect()
                } else { Vec::new() };
                self.guilds.insert(guild.to_owned(), GuildCommands { channels: ids, registered: None });
                self.register_guild(guild, &crate::groups::Groups::load(&self.dir)).await;
            }
            "GUILD_DELETE" => {
                if let Some(id) = data["id"].as_str() { self.guilds.remove(id); }
            }
            "CHANNEL_CREATE" | "CHANNEL_DELETE" if self.groups_as.is_some() => {
                let (Some(guild), Some(id)) = (data["guild_id"].as_str(), data["id"].as_str().filter(|id| is_snowflake(id))) else { return };
                if let Some(state) = self.guilds.get_mut(guild) {
                    state.channels.retain(|ch| ch != id);
                    if name == "CHANNEL_CREATE" && state.channels.len() < 500 {
                        state.channels.push(id.to_owned());
                    }
                    self.register_guild(guild, &crate::groups::Groups::load(&self.dir)).await;
                }
            }
            "GUILD_CREATE" => {
                // DM-only: every server the bot is added to is left at once (§1), but the owner's own.
                if let Some(id) = data.get("id").and_then(Value::as_str).filter(|id| is_snowflake(id))
                    && self.home_server.as_deref() != Some(id)
                    && self.groups_as.is_none()
                {
                    match self.api.request(Method::DELETE, &format!("/users/@me/guilds/{id}"), None).await {
                        Ok(_) => eprintln!("ragon chat: Discord: left server {id}"),
                        Err(err) => eprintln!("ragon chat: Discord: could not leave server {id} ({err})"),
                    }
                }
            }
            _ => {}
        }
    }

    fn paired(&self, user: &str, channel: &str) -> bool {
        if !self.accounts {
            return crate::store::DiscordConfig::load(&self.dir).is_some_and(|config| config.users.get(user).is_some_and(|dm| dm == channel));
        }
        crate::bindings::Bindings::load(&self.dir).get("discord", user).is_some_and(|b| b.chat == format!("discord:{channel}"))
    }

    fn is_known(&self, user: &str) -> bool {
        if !self.accounts {
            return crate::store::DiscordConfig::load(&self.dir).is_some_and(|config| config.users.contains_key(user));
        }
        crate::bindings::Bindings::load(&self.dir).get("discord", user).is_some()
    }

    async fn on_message(&mut self, data: &Value) {
        // A DM has no server; a bot (this one included) and a system message are never read, but
        // the release gate's test peer in its channel.
        let test_peer = self.from_test_peer(data);
        if !test_peer && self.groups_as.is_some() && data.get("guild_id").is_some_and(|id| !id.is_null()) {
            self.on_group_message(data);
            return;
        }
        if !test_peer && (data.get("guild_id").is_some_and(|id| !id.is_null()) || data.pointer("/author/bot") == Some(&Value::Bool(true)) || data.pointer("/author/system") == Some(&Value::Bool(true))) {
            return;
        }
        if !matches!(data.get("type").and_then(Value::as_u64), Some(0 | 19)) {
            return;
        }
        let (Some(user), Some(channel)) = (data.pointer("/author/id").and_then(Value::as_str), data.get("channel_id").and_then(Value::as_str)) else { return };
        if !is_snowflake(user) || !is_snowflake(channel) {
            return;
        }
        let mut text = data.get("content").and_then(Value::as_str).unwrap_or_default().trim().to_string();
        if test_peer {
            text = strip_mention(&text).to_string();
        }
        if let Some(code) = text.strip_prefix("/pair").filter(|rest| rest.is_empty() || rest.starts_with(' ')) {
            // Each gate run pairs the test peer to that run's new test user: the last run's binding goes.
            if test_peer && self.accounts {
                let mut bindings = crate::bindings::Bindings::load(&self.dir);
                if bindings.remove("discord", user) && bindings.save(&self.dir).is_err() {
                    eprintln!("ragon chat: Discord: could not drop the test peer's last pairing");
                }
            }
            let reply = self.pair(user, channel, code.trim()).await;
            let _ = self.api.send(channel, message(&escape(&reply))).await;
            return;
        }
        if !self.paired(user, channel) {
            self.tell_stranger(user, channel).await;
            return;
        }
        let key = chat_key(channel);
        // The test peer cannot press a button: a message that is a button's id presses it.
        if test_peer {
            if text == STOP_ID {
                let _ = self.hub.send(Inbound::Stop { chat: key });
                return;
            }
            if let Some((approval, choice)) = approval_callback(&text) {
                if !crate::hub::is_node_pair_nonce(&approval) {
                    let _ = self.hub.send(Inbound::Answer { chat: key, approval, choice });
                }
                return;
            }
        }
        if !self.first_delivery(data) {
            return;
        }
        let mut dropped = Vec::new();
        if data.get("sticker_items").and_then(Value::as_array).is_some_and(|items| !items.is_empty()) {
            dropped.push("a sticker".to_string());
        }
        if data.get("poll").is_some_and(|poll| !poll.is_null()) {
            dropped.push("a poll".to_string());
        }
        if data.get("message_snapshots").and_then(Value::as_array).is_some_and(|items| !items.is_empty()) {
            dropped.push("a forwarded message".to_string());
        }
        let files = data.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
        if files.is_empty() && dropped.is_empty() {
            if !text.is_empty() {
                let _ = self.hub.send(Inbound::Text { chat: key, text });
            }
            return;
        }
        let mut attachments = Vec::new();
        for file in &files {
            let name = file.get("filename").and_then(Value::as_str).unwrap_or("file").to_string();
            let mime = file.get("content_type").and_then(Value::as_str).unwrap_or("application/octet-stream").to_string();
            if file.get("size").and_then(Value::as_u64).is_some_and(|size| size > DOWNLOAD_LIMIT) {
                dropped.push(format!("{name} (over {} MB)", DOWNLOAD_LIMIT / 1024 / 1024));
                continue;
            }
            let Some(url) = file.get("url").and_then(Value::as_str) else { continue };
            match self.api.download(url).await {
                Ok(bytes) => attachments.push(Media { name, mime, bytes }),
                Err(err) => {
                    let _ = self.api.send(channel, message(&escape(&format!("I couldn't download {name} from Discord ({err}); send it again.")))).await;
                }
            }
        }
        let _ = self.hub.send(Inbound::Media { chat: key, text, attachments, dropped });
    }

    /// A message in a server channel (MESSENGER_GROUPS GR3, GR5). Only a tag reaches the hub: a
    /// mention of the bot's user, or a reply to a message of the bot's own. The hub decides whether the
    /// channel is allowed and what role the sender has; nothing here stores or answers.
    ///
    /// What is never read, so a stranger cannot put words in another member's mouth or the model's:
    /// a forwarded message's text (it is somebody else's), the text of the message a reply answers,
    /// files, stickers and polls, a role or `@everyone` ping as a tag, and an edit (see `handle`).
    fn on_group_message(&self, data: &Value) {
        let Some(bot) = self.groups_as.as_deref() else { return };
        if data.get("webhook_id").is_some_and(|id| !id.is_null()) || data.pointer("/author/bot") == Some(&Value::Bool(true)) || data.pointer("/author/system") == Some(&Value::Bool(true)) {
            return;
        }
        if !matches!(data.get("type").and_then(Value::as_u64), Some(0 | 19)) {
            return;
        }
        let (Some(user), Some(channel), Some(guild)) = (
            data.pointer("/author/id").and_then(Value::as_str),
            data.get("channel_id").and_then(Value::as_str),
            data.get("guild_id").and_then(Value::as_str),
        ) else {
            return;
        };
        if !is_snowflake(user) || !is_snowflake(channel) || !is_snowflake(guild) || user == bot {
            return;
        }
        let content = data.get("content").and_then(Value::as_str).unwrap_or_default();
        // A forwarded message has no words of its own: nothing is read from it, and it is no tag.
        let forwarded = data.get("message_snapshots").and_then(Value::as_array).is_some_and(|items| !items.is_empty());
        let mentioned = data.get("mentions").and_then(Value::as_array).is_some_and(|users| users.iter().any(|u| u.get("id").and_then(Value::as_str) == Some(bot)));
        // A reply counts when the message it answers is the bot's own and was delivered with it; one
        // whose original is missing (deleted, or not sent) is no tag.
        let replied = data.get("type").and_then(Value::as_u64) == Some(19) && data.pointer("/referenced_message/author/id").and_then(Value::as_str) == Some(bot);
        if forwarded || !(mentioned || replied) {
            return;
        }
        let mut text = strip_bot_mentions(content, bot);
        if text.is_empty() {
            return;
        }
        let mut left_out = Vec::new();
        if data.get("attachments").and_then(Value::as_array).is_some_and(|items| !items.is_empty()) {
            left_out.push("attachments");
        }
        if data.get("sticker_items").and_then(Value::as_array).is_some_and(|items| !items.is_empty()) {
            left_out.push("a sticker");
        }
        if data.get("poll").is_some_and(|poll| !poll.is_null()) {
            left_out.push("a poll");
        }
        text = text.chars().take(GROUP_TEXT_LIMIT).collect();
        if !left_out.is_empty() {
            text.push_str(&format!("\n\n[left out, not read: {}]", left_out.join(", ")));
        }
        if self.first_delivery(data) {
            let _ = self.hub.send(Inbound::Group { chat: chat_key(channel), sender: user.to_string(), tagged: true, text });
        }
    }

    /// False for a message the bridge has taken before: a resumed Gateway replays them.
    fn first_delivery(&self, data: &Value) -> bool {
        data["id"].as_str().is_none_or(|id| crate::store::accept_discord_message(&self.dir, id))
    }

    async fn on_guild_interaction(&self, id: &str, token: &str, data: &Value) {
        let Some(sender) = data.pointer("/member/user/id").and_then(Value::as_str).filter(|s| is_snowflake(s)) else { return };
        let Some(channel) = data["channel_id"].as_str().filter(|s| is_snowflake(s)) else { return };
        let Some(guild) = data["guild_id"].as_str().and_then(|id| self.guilds.get(id)) else { return };
        if !guild.channels.iter().any(|id| id == channel) {
            return;
        }
        let chat = chat_key(channel);
        if !crate::groups::Groups::load(&self.dir).is_allowed(&chat) { return; }
        // `/stop`, the Stop button, and the buttons of an approval; the hub decides who may use them.
        let pressed = data.pointer("/data/custom_id").and_then(Value::as_str).unwrap_or_default();
        let answer = crate::telegram::approval_callback(pressed).filter(|_| data["type"].as_u64() == Some(3));
        let (stop, ack) = match data["type"].as_u64() {
            Some(2) => (data.pointer("/data/name").and_then(Value::as_str) == Some("stop"), json!({ "type": 4, "data": { "content": "Received.", "flags": EPHEMERAL } })),
            Some(3) => (pressed == STOP_ID, json!({ "type": 6 })),
            _ => return,
        };
        let sender = sender.to_owned();
        let inbound = match answer {
            Some((approval, choice)) => Inbound::GroupAnswer { chat, sender, approval, choice },
            None if stop => Inbound::GroupStop { chat, sender },
            None => return,
        };
        let callback = format!("/interactions/{id}/{token}/callback");
        if self.api.guild_request(Method::POST, &callback, ack).await {
            let _ = self.hub.send(inbound);
        }
    }

    async fn tell_stranger(&mut self, user: &str, channel: &str) {
        if self.accounts {
            // Once a day per chat, kept on disk like Telegram's and Matrix's: a restart does not ask again.
            if !crate::bindings::hint_due(&self.dir, &chat_key(channel), crate::store::now_secs()) {
                return;
            }
        } else {
            let now = Instant::now();
            if self.strangers.get(user).is_some_and(|at| now.duration_since(*at) < UNPAIRED_REPLY_EVERY) {
                return;
            }
            self.strangers.insert(user.to_string(), now);
        }
        let _ = self.api.send(channel, message(&self.unpaired_reply())).await;
    }

    async fn on_interaction(&mut self, data: &Value) {
        // Both go into a callback path: an id is digits, a token is URL-safe text.
        let token = data.get("token").and_then(Value::as_str).filter(|token| !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')));
        let (Some(id), Some(token)) = (data.get("id").and_then(Value::as_str).filter(|id| is_snowflake(id)), token) else { return };
        let ephemeral = |text: &str| json!({ "type": 4, "data": { "content": escape(text), "flags": EPHEMERAL, "allowed_mentions": { "parse": [] } } });
        if self.groups_as.is_some() && data["guild_id"].as_str().is_some_and(is_snowflake) {
            if data["context"].as_u64() == Some(0) && token.len() <= 512 {
                self.on_guild_interaction(id, token, data).await;
            }
            return;
        }
        // Only the bot's own DM: no server, no other person's DM.
        let in_dm = data.get("context").and_then(Value::as_u64) == Some(BOT_DM) && data.get("guild_id").is_none_or(Value::is_null);
        let user = data.pointer("/user/id").and_then(Value::as_str).filter(|user| is_snowflake(user));
        let channel = data.get("channel_id").and_then(Value::as_str).or_else(|| data.pointer("/channel/id").and_then(Value::as_str)).filter(|channel| is_snowflake(channel));
        let (Some(user), Some(channel), true) = (user, channel, in_dm) else {
            let _ = self.api.answer(id, token, ephemeral(&self.unpaired_reply())).await;
            return;
        };
        let kind = data.get("type").and_then(Value::as_u64).unwrap_or_default();
        let command = data.get("data").cloned().unwrap_or_default();
        if kind == 2 && command.get("name").and_then(Value::as_str) == Some("pair") {
            let code = command_text(&command).unwrap_or_default();
            let reply = self.pair(user, channel, code.trim_start_matches("/pair").trim()).await;
            let _ = self.api.answer(id, token, ephemeral(&reply)).await;
            return;
        }
        if !self.paired(user, channel) {
            let _ = self.api.answer(id, token, ephemeral(&self.unpaired_reply())).await;
            return;
        }
        let key = chat_key(channel);
        match kind {
            2 => {
                let Some(text) = command_text(&command) else { return };
                if text == "/app" {
                    let body = match &self.front_url {
                        Some(front) => json!({ "type": 4, "data": with_buttons("Ragon on your own network:", vec![link_button("Open Ragon", front)]) }),
                        None => ephemeral("No address is set for the app: `[chat] discord_web_url` in the machine's config."),
                    };
                    let _ = self.api.answer(id, token, body).await;
                    return;
                }
                // "Thinking…" now; the hub's first reply replaces it (§3.4).
                if self.api.answer(id, token, json!({ "type": 5 })).await.is_ok() {
                    self.pending.lock().await.insert(key.clone(), PendingAnswer { token: token.to_string(), at: Instant::now() });
                }
                let _ = self.hub.send(Inbound::Text { chat: key, text });
            }
            3 => {
                let custom_id = command.get("custom_id").and_then(Value::as_str).unwrap_or_default();
                // The press is acknowledged by disabling the message's buttons (link buttons stay).
                let components = data.pointer("/message/components").cloned().map(disable_buttons).unwrap_or_else(|| json!([]));
                let _ = self.api.answer(id, token, json!({ "type": 7, "data": { "components": components } })).await;
                if custom_id == STOP_ID {
                    let _ = self.hub.send(Inbound::Stop { chat: key });
                } else if let Some((approval, choice)) = approval_callback(custom_id) {
                    let _ = self.hub.send(Inbound::answer_from(key, user.to_string(), approval, choice));
                }
            }
            _ => {}
        }
    }

    /// `/pair <code>`, typed or as a command: the reply to show.
    async fn pair(&mut self, user: &str, channel: &str, code: &str) -> String {
        if self.is_known(user) && !(self.accounts && crate::bindings::forget_revoked(&self.dir, &crate::bindings::home_of(&self.dir), "discord", user).await) {
            return "This Discord account is already paired.".to_string();
        }
        if !self.accounts {
            return self.pair_locally(user, channel, code);
        }
        let wrong = crate::bindings::instruction_in(&self.dir, "discord");
        if code.is_empty() || self.wrong_codes >= PAIRING_ATTEMPTS {
            return wrong;
        }
        let home = crate::bindings::home_of(&self.dir);
        match crate::bindings::pair(&self.dir, &home, "discord", code, user, &format!("discord:{channel}")).await {
            Ok((_, line)) => {
                self.wrong_codes = 0;
                self.strangers.remove(user);
                format!("{line}. Send a message to start.\n\n{HELP}")
            }
            Err(crate::bindings::Refused::Invalid) => {
                self.wrong_codes += 1;
                wrong
            }
            Err(crate::bindings::Refused::Unreachable) => crate::bindings::CODE_NOT_CHECKED.to_string(),
        }
    }

    /// 0.9.7's pairing, on a node without accounts: a code from `ragon chat discord pair` adds the
    /// user and their DM channel to discord.json's `users`.
    fn pair_locally(&mut self, user: &str, channel: &str, code: &str) -> String {
        if !code.is_empty() && crate::store::take_discord_pairing_code(&self.dir, code) {
            self.wrong_codes = 0;
            let Some(mut config) = crate::store::DiscordConfig::load(&self.dir) else {
                return "Pairing failed: the bridge is not set up.".to_string();
            };
            config.users.insert(user.to_string(), channel.to_string());
            if config.save(&self.dir).is_err() {
                return "Pairing failed: the bridge could not save it.".to_string();
            }
            self.strangers.remove(user);
            return format!("Paired. Send a message to start.\n\n{HELP}");
        }
        self.wrong_codes += 1;
        if self.wrong_codes >= PAIRING_ATTEMPTS {
            crate::store::withdraw_discord_pairing_codes(&self.dir);
            self.wrong_codes = 0;
        }
        "That code is not valid. Run `ragon chat discord pair` on the machine for a new one.".to_string()
    }
}

/// A tagged message is cut at this many characters on its way to the hub (GR-12).
pub const GROUP_TEXT_LIMIT: usize = 8000;

/// The text with every mention of the bot (`<@id>`, `<@!id>`) taken out, trimmed.
fn strip_bot_mentions(text: &str, bot: &str) -> String {
    text.replace(&format!("<@{bot}>"), " ").replace(&format!("<@!{bot}>"), " ").trim().to_string()
}

/// A message's text without the leading user mention (`<@id>` or `<@!id>`) the test peer starts with.
fn strip_mention(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("<@") else { return text };
    let rest = rest.strip_prefix('!').unwrap_or(rest);
    match rest.split_once('>') {
        Some((id, after)) if is_snowflake(id) => after.trim_start(),
        _ => text,
    }
}

/// A message's component rows with every button that is not a link disabled.
fn disable_buttons(mut rows: Value) -> Value {
    for row in rows.as_array_mut().into_iter().flatten() {
        for button in row.get_mut("components").and_then(Value::as_array_mut).into_iter().flatten() {
            if button.get("style").and_then(Value::as_u64) != Some(5) {
                button["disabled"] = json!(true);
            }
        }
    }
    rows
}

/// A Discord id: digits only, so it can go into a path.
pub fn is_snowflake(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}

/// A running turn's status line (§3.7).
struct TurnStatus {
    message: Option<String>,
    started: Instant,
    edited: Instant,
    typed: Instant,
}

/// Renders the hub's output into DMs.
pub struct Renderer {
    api: DiscordApi,
    application_id: String,
    front_url: Option<String>,
    status_interval: Duration,
    pending: Pending,
    turns: HashMap<String, TurnStatus>,
    /// Each open approval's channel and message.
    approvals: HashMap<String, (String, String)>,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The chats told that the air gap holds something back, until it is seen off.
    gap_told: HashSet<String>,
    unshown: crate::hub::Unshown,
}

impl Renderer {
    pub fn new(api: DiscordApi, application_id: &str) -> Renderer {
        Renderer {
            api,
            application_id: application_id.to_string(),
            front_url: None,
            status_interval: Duration::from_secs(15),
            pending: Pending::default(),
            turns: HashMap::new(),
            approvals: HashMap::new(),
            airgapped: Arc::new(|| false),
            gap_told: HashSet::new(),
            unshown: crate::hub::Unshown::default(),
        }
    }

    /// The hub that hears of an approval the chat was not shown.
    pub fn with_hub(mut self, hub: &mpsc::UnboundedSender<Inbound>) -> Renderer {
        self.unshown = crate::hub::Unshown::to(hub);
        self
    }

    pub fn with_front_url(mut self, front_url: Option<String>) -> Renderer {
        self.front_url = front_url;
        self
    }

    pub fn with_status_interval(mut self, interval: Duration) -> Renderer {
        self.status_interval = interval;
        self
    }

    /// Reads the user's air gap level: with it on, no part of a conversation is sent.
    pub fn with_airgapped(mut self, airgapped: Arc<dyn Fn() -> bool + Send + Sync>) -> Renderer {
        self.airgapped = airgapped;
        self
    }

    /// A request that carries a conversation: `None` when the air gap is on, read before every
    /// attempt, so also after a rate limit was waited out.
    async fn conversation(&self, method: Method, path: &str, body: Option<Value>) -> Option<Result<Value, ApiError>> {
        self.api.request_while(method, path, body, || !(self.airgapped)()).await
    }

    /// [`DiscordApi::send`] as a [`Renderer::conversation`].
    async fn post(&self, channel: &str, body: Value) -> Option<Result<Value, ApiError>> {
        self.conversation(Method::POST, &format!("/channels/{channel}/messages"), Some(body)).await
    }

    fn with_pending(mut self, pending: Pending) -> Renderer {
        self.pending = pending;
        self
    }

    pub async fn run(mut self, mut outbound: mpsc::UnboundedReceiver<Outbound>) {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                out = outbound.recv() => match out {
                    Some(out) => self.render(out).await,
                    None => return,
                },
                _ = tick.tick() => self.tick().await,
            }
        }
    }

    /// Typing renewed and the status line's time updated; unused "thinking…" answers removed.
    pub async fn tick(&mut self) {
        let now = Instant::now();
        let chats: Vec<String> = self.turns.keys().cloned().collect();
        for chat in chats {
            let channel = chat.trim_start_matches("discord:").to_string();
            let Some(turn) = self.turns.get_mut(&chat) else { continue };
            let typing = now.duration_since(turn.typed) >= TYPING_EVERY;
            if typing {
                turn.typed = now;
            }
            let status = turn.message.clone().filter(|_| now.duration_since(turn.edited) >= self.status_interval);
            if status.is_some() {
                turn.edited = now;
            }
            let started = turn.started;
            if typing {
                let _ = self.conversation(Method::POST, &format!("/channels/{channel}/typing"), None).await;
            }
            if let Some(id) = status {
                let body = Renderer::status_body(&self.front_url, &format!("Working on it… {}", elapsed(now.duration_since(started))));
                let _ = self.conversation(Method::PATCH, &format!("/channels/{channel}/messages/{id}"), Some(body)).await;
            }
        }
        let stale: Vec<(String, String)> = {
            let mut pending = self.pending.lock().await;
            let stale: Vec<(String, String)> = pending.iter().filter(|(_, p)| now.duration_since(p.at) >= PENDING_UNUSED).map(|(k, p)| (k.clone(), p.token.clone())).collect();
            for (key, _) in &stale {
                pending.remove(key);
            }
            stale
        };
        for (_, token) in stale {
            let _ = self.api.request(Method::DELETE, &format!("/webhooks/{}/{token}/messages/@original", self.application_id), None).await;
        }
    }

    fn status_body(front_url: &Option<String>, text: &str) -> Value {
        let mut buttons = vec![json!({ "type": 2, "style": 4, "label": "Stop", "custom_id": STOP_ID })];
        if let Some(front) = front_url {
            buttons.push(link_button("Open Ragon", front));
        }
        with_buttons(text, buttons)
    }

    async fn end_turn(&mut self, chat: &str, channel: &str) {
        if let Some(turn) = self.turns.remove(chat)
            && let Some(id) = turn.message
        {
            let _ = self.api.request(Method::DELETE, &format!("/channels/{channel}/messages/{id}"), None).await;
        }
    }

    /// Sends a part of a conversation, as the waiting command's answer when there is one. `None`:
    /// withheld by the air gap.
    async fn send(&self, chat: &str, channel: &str, body: Value) -> Option<Result<Value, ApiError>> {
        self.send_while(chat, channel, body, || !(self.airgapped)()).await
    }

    /// Sends one of the bridge's own lines about the air gap, which is what a paused chat gets.
    async fn say(&self, chat: &str, channel: &str, text: &str) {
        for part in render::split(&escape(text), MESSAGE_LIMIT) {
            let _ = self.send_while(chat, channel, message(&part), || true).await;
        }
    }

    async fn send_while(&self, chat: &str, channel: &str, body: Value, open: impl Fn() -> bool) -> Option<Result<Value, ApiError>> {
        let pending = self.pending.lock().await.remove(chat);
        // The command's "thinking…" answer, when one waits and is still valid.
        if let Some(pending) = pending.filter(|pending| pending.at.elapsed() < INTERACTION_VALID) {
            let path = format!("/webhooks/{}/{}/messages/@original", self.application_id, pending.token);
            match self.api.request_while(Method::PATCH, &path, Some(body.clone()), &open).await {
                Some(Ok(sent)) => return Some(Ok(sent)),
                Some(Err(_)) => {}
                None => {
                    // It still waits: the line about the air gap answers it.
                    self.pending.lock().await.entry(chat.to_string()).or_insert(pending);
                    return None;
                }
            }
        }
        self.api.request_while(Method::POST, &format!("/channels/{channel}/messages"), Some(body), open).await
    }

    fn open_url(&self, repo: &RepoName, app_thread: Option<&AppThreadId>, approval: bool) -> Option<String> {
        let front = self.front_url.as_deref()?;
        match app_thread {
            Some(tid) => ragon_web_server::telegram_app::open_thread_url(front, tid.as_str(), approval),
            None => ragon_web_server::telegram_app::open_repo_url(front, repo.as_str()),
        }
        .filter(|url| url.len() <= 512)
    }

    /// The text of an approval's card. A question longer than the card allows is sent whole, in
    /// parts, before the card, and the buttons are offered only when every part arrived: the
    /// owner never answers on a body whose tail they did not see. `Some(None)` offers no buttons;
    /// `None`: withheld by the air gap.
    async fn approval_card(&self, chat: &str, channel: &str, text: &str) -> Option<Option<String>> {
        let card = to_discord(text);
        // The card as it is sent: a mark that Discord would take for markup has a backslash before it.
        if card.chars().count() <= APPROVAL_TEXT_LIMIT {
            return Some(Some(card));
        }
        let parts = render::split(&card, MESSAGE_LIMIT);
        if parts.len() > APPROVAL_PARTS_LIMIT {
            eprintln!("ragon chat: an approval is too long to show in full; no buttons offered");
            return Some(None);
        }
        for part in parts {
            if self.send(chat, channel, message(&part)).await?.is_err() {
                eprintln!("ragon chat: Discord refused the full approval text; no buttons offered");
                return Some(None);
            }
        }
        Some(Some("Answer the request shown above:".to_string()))
    }

    pub async fn render(&mut self, out: Outbound) {
        let chat = out.chat().to_string();
        let Some(channel) = chat.strip_prefix("discord:").filter(|channel| is_snowflake(channel)).map(str::to_string) else { return };
        if !(self.airgapped)() {
            self.gap_told.clear();
        }
        let withheld = airgap_withheld("discord");
        // The hub says this line too when it stops the running answer: the chat gets it once.
        if matches!(&out, Outbound::Notice { text, .. } if *text == withheld) && !self.gap_told.insert(chat.clone()) {
            return;
        }
        let line = match &out {
            Outbound::Message { .. } | Outbound::File { .. } | Outbound::Approval { .. } | Outbound::NodePairApproval { .. } => Some(withheld),
            Outbound::Notice { .. } | Outbound::RepoNotice { .. } | Outbound::RepoTypedRefusal { .. } => Some(airgap_pause("discord")),
            _ => None,
        };
        let approval = if let Outbound::Approval { id, .. } = &out { Some(id.clone()) } else { None };
        let delivered = self.deliver(out, &chat, &channel).await;
        if let Some(approval) = approval.filter(|id| !self.approvals.contains_key(id)) {
            self.unshown.tell(&chat, &approval);
        }
        if delivered.is_none()
            && let Some(line) = line
            && self.gap_told.insert(chat.clone())
        {
            self.say(&chat, &channel, &line).await;
        }
    }

    /// Sends one output; `None` when the air gap is on and it, or the rest of it, was withheld.
    async fn deliver(&mut self, out: Outbound, chat: &str, channel: &str) -> Option<()> {
        if let Outbound::NodePairApproval { identity, .. } = &out {
            let Ok(dm) = self.conversation(Method::GET, &format!("/channels/{channel}"), None).await? else { return Some(()) };
            let Some(recipients) = dm["recipients"].as_array() else { return Some(()) };
            if dm["type"] != 1 || recipients.len() != 1 || recipients[0]["id"] != *identity {
                return Some(());
            }
        }
        let out = out.as_node_pair_button();
        match out {
            Outbound::Draft { .. } => {
                if self.turns.contains_key(chat) {
                    return Some(());
                }
                let now = Instant::now();
                let _ = self.conversation(Method::POST, &format!("/channels/{channel}/typing"), None).await?;
                let sent = self.post(channel, Renderer::status_body(&self.front_url, "Working on it…")).await?;
                let message = sent.ok().and_then(|sent| sent.get("id").and_then(Value::as_str).map(str::to_string));
                self.turns.insert(chat.to_string(), TurnStatus { message, started: now, edited: now, typed: now });
            }
            Outbound::Message { markdown, .. } | Outbound::Report { markdown, .. } => {
                self.end_turn(chat, channel).await;
                let text = to_discord(&markdown);
                let mut missed = false;
                for part in render::split(&text, MESSAGE_LIMIT) {
                    if let Err(err) = self.send(chat, channel, message(&part)).await? {
                        eprintln!("ragon chat: Discord refused an answer: {err}");
                        missed = true;
                    }
                }
                if missed {
                    let _ = self.send(chat, channel, message(crate::hub::INCOMPLETE_ANSWER)).await?;
                }
            }
            Outbound::Notice { text, .. } if text.starts_with(AIRGAP_LINE) => self.say(chat, channel, &text).await,
            Outbound::Notice { text, .. } => {
                for part in render::split(&escape(&text), MESSAGE_LIMIT) {
                    let _ = self.send(chat, channel, message(&part)).await?;
                }
            }
            Outbound::RepoNotice { notice, .. } => {
                let buttons = self.open_url(&notice.repo, notice.app_thread.as_ref(), notice.is_approval()).map(|url| vec![link_button("Open", &url)]).unwrap_or_default();
                let _ = self.post(channel, with_buttons(&escape(&notice.text()), buttons)).await?;
            }
            Outbound::RepoTypedRefusal { repo, .. } => {
                let buttons = self.open_url(&repo, None, false).map(|url| vec![link_button("Open", &url)]).unwrap_or_default();
                let _ = self.send(chat, channel, with_buttons("Repo work happens in the app.", buttons)).await?;
            }
            Outbound::NodePairApproval { .. } => {}
            Outbound::Approval { options, .. } if !crate::offer::can_be_offered("discord", &options) => {}
            Outbound::Approval { id, text, options, .. } => {
                let (text, labels) = crate::offer::on_buttons("discord", &text, &options);
                let Some(card) = self.approval_card(chat, channel, &text).await? else { return Some(()) };
                let mut body = message(&card);
                body["components"] = approval_rows(&id, &labels);
                match self.post(channel, body).await? {
                    Ok(sent) => {
                        if let Some(message) = sent.get("id").and_then(Value::as_str) {
                            self.approvals.insert(id, (channel.to_string(), message.to_string()));
                        }
                    }
                    Err(err) => eprintln!("ragon chat: Discord refused an approval ({err})"),
                }
            }
            Outbound::ApprovalClosed { id, outcome, .. } => {
                if let Some((channel, message)) = self.approvals.remove(&id) {
                    let body = json!({ "components": [row(vec![json!({ "type": 2, "style": 2, "label": cut(&outcome, 80), "custom_id": format!("done:{id}"), "disabled": true })])] });
                    let _ = self.api.request(Method::PATCH, &format!("/channels/{channel}/messages/{message}"), Some(body)).await;
                }
            }
            Outbound::File { name, bytes, .. } => {
                if (self.airgapped)() {
                    return None;
                }
                if let Err(err) = self.api.upload(channel, &name, &bytes).await {
                    let _ = self.post(channel, message(&escape(&format!("Discord refused the file {name} ({err})")))).await?;
                }
            }
            Outbound::ThreadNamed { .. } => {}
            Outbound::WecomCallback { .. } => {},
            Outbound::TurnEnded { .. } => self.end_turn(chat, channel).await,
        }
        Some(())
    }
}

/// An approval's buttons: the first answer green, the last (decline) red, five to a row.
fn approval_rows(id: &str, options: &[String]) -> Value {
    let last = options.len().saturating_sub(1);
    let buttons: Vec<Value> = options
        .iter()
        .enumerate()
        .take(25)
        .map(|(n, label)| {
            let style = match n {
                0 => 3,
                _ if n == last => 4,
                _ => 2,
            };
            json!({ "type": 2, "style": style, "label": cut(label, 80), "custom_id": format!("a:{id}:{n}") })
        })
        .collect();
    Value::Array(buttons.chunks(5).map(|chunk| row(chunk.to_vec())).collect())
}

/// "42 s", "3 min 05 s".
fn elapsed(duration: Duration) -> String {
    let seconds = duration.as_secs();
    if seconds < 60 { format!("{seconds} s") } else { format!("{} min {:02} s", seconds / 60, seconds % 60) }
}

/// The user's choices for Discord (`[chat] discord_web_url`, `discord_status_interval_s`,
/// `discord_identify_limit`).
#[derive(Clone, Debug)]
pub struct Options {
    /// `ragon web`'s `https://` front on the owner's network; none: no `/app`, no link buttons.
    pub front_url: Option<String>,
    pub status_interval: Duration,
    /// Identifies in 24 hours before the adapter stops (Discord resets the token at 1,000).
    pub identify_limit: usize,
    /// `[chat] discord_home_server`: a server shared with the bot only so it can be messaged, which
    /// it does not leave; messages in it are still ignored.
    pub home_server: Option<String>,
    /// Whether the node has accounts (default yes); without, 0.9.7's local pairing.
    pub accounts: bool,
    /// `[chat] discord_test_peer` and `discord_test_channel`: the release gate's test bot, read only
    /// with a home server (see [`TestPeer`]).
    pub test_peer: Option<TestPeer>,
    /// `[features] messenger_groups` and `[chat] discord_groups`, both true (MESSENGER_GROUPS GR5): the
    /// bot stays in servers and reads the messages that tag it in the channels the owner allows. Off
    /// by default.
    pub groups: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options { front_url: None, status_interval: Duration::from_secs(15), identify_limit: 100, home_server: None, accounts: true, test_peer: None, groups: false }
    }
}

/// Checks the token and the application, registers the commands, and starts the Gateway, the
/// event handler and the renderer. Returns the bot's user name.
pub async fn start(
    api: DiscordApi,
    dir: PathBuf,
    hub: mpsc::UnboundedSender<Inbound>,
    outbound: mpsc::UnboundedReceiver<Outbound>,
    options: Options,
    airgapped: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<String, ApiError> {
    let can_send = || !airgapped();
    let paused = || ApiError { description: "air gap is on".to_string(), status: 0 };
    let me = api.request_while(Method::GET, "/users/@me", None, can_send).await.ok_or_else(paused)??;
    let app = api.request_while(Method::GET, "/applications/@me", None, can_send).await.ok_or_else(paused)??;
    for warning in check_application(&app).map_err(|description| ApiError { description, status: 0 })? {
        eprintln!("ragon chat: Discord: {warning}");
    }
    let application_id = app.get("id").and_then(Value::as_str).filter(|id| is_snowflake(id)).unwrap_or_default().to_string();
    if let Err(err) = api.request_while(Method::PUT, &format!("/applications/{application_id}/commands"), Some(commands(options.front_url.is_some())), can_send).await.ok_or_else(paused)? {
        eprintln!("ragon chat: Discord: the commands were not registered ({err})");
    }
    let pending = Pending::default();
    tokio::spawn(
        Renderer::new(api.clone(), &application_id)
            .with_front_url(options.front_url.clone())
            .with_status_interval(options.status_interval)
            .with_pending(pending.clone())
            .with_airgapped(airgapped)
            .with_hub(&hub)
            .run(outbound),
    );
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    // The test peer's server messages need the server-messages intent; nothing else does.
    let test_peer = options.test_peer.clone().filter(|_| options.home_server.is_some());
    let intents = if options.groups {
        crate::discord_gateway::INTENTS_WITH_GUILD_MESSAGES
    } else if test_peer.is_some() {
        crate::discord_gateway::INTENTS_WITH_TEST_PEER
    } else {
        crate::discord_gateway::INTENTS
    };
    let bot_id = me.get("id").and_then(Value::as_str).filter(|id| is_snowflake(id)).map(str::to_string).filter(|_| options.groups);
    if test_peer.is_some() {
        eprintln!("ragon chat: Discord: the release gate's test peer is on");
    }
    tokio::spawn(
        Events::new(api.clone(), dir.clone(), hub, options.front_url.clone())
            .with_home_server(options.home_server.clone())
            .with_accounts(options.accounts)
            .with_test_peer(test_peer)
            .with_groups(bot_id, &application_id)
            .with_pending(pending)
            .run(events_rx),
    );
    tokio::spawn(crate::discord_gateway::run_with_intents(api, dir, events_tx, options.identify_limit, intents));
    Ok(me.get("username").and_then(Value::as_str).unwrap_or_default().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_peers_leading_mention_is_dropped() {
        assert_eq!(strip_mention("<@123> hi"), "hi");
        assert_eq!(strip_mention("<@!123>  /pair 42"), "/pair 42");
        assert_eq!(strip_mention("<@12a> hi"), "<@12a> hi");
        assert_eq!(strip_mention("hi <@123>"), "hi <@123>");
        assert_eq!(strip_mention("<@123"), "<@123");
    }

    #[test]
    fn markdown_becomes_discord_markdown_with_the_rest_escaped() {
        assert_eq!(to_discord("**bold** and *it* and `x*y`"), "**bold** and *it* and `x*y`");
        assert_eq!(to_discord("a_b *c* 2*3"), "a\\_b *c* 2\\*3");
        assert_eq!(to_discord("# Title\n\ntext"), "# Title\n\ntext");
        assert_eq!(to_discord("#### Deep"), "### Deep");
        assert_eq!(to_discord("```rust\nlet a = 1;\n```"), "```rust\nlet a = 1;\n```");
        assert_eq!(to_discord("- one\n- two"), "- one\n- two");
        assert_eq!(to_discord("1. one\n2. two"), "1. one\n2. two");
        assert_eq!(to_discord("> quoted"), "> quoted");
        assert_eq!(to_discord("see [docs](https://example.org/a_b)"), "see docs (<https://example.org/a_b>)");
        assert_eq!(to_discord("see https://example.org/a_b."), "see <https://example.org/a_b>.");
        assert_eq!(to_discord("[x](javascript:alert(1))"), "x (javascript:alert(1))");
        assert_eq!(to_discord("hi @everyone and @here <@123>"), "hi @\u{200b}everyone and @\u{200b}here \\<@123\\>");
        assert_eq!(to_discord("| a | bb |\n|---|---|\n| ccc | d |"), "```\na   | bb\n----+---\nccc | d\n```");
    }

    #[test]
    fn a_fence_inside_code_cannot_close_the_block() {
        assert_eq!(fenced("a\n```\n@everyone"), "a\n`\u{200b}``\n@everyone");
        let text = to_discord("````` @everyone\nx\n```");
        let opening = text.lines().next().unwrap_or_default();
        assert!(opening.starts_with("```") && opening[3..].chars().all(|c| c.is_ascii_alphanumeric()), "{text}");
        let table = to_discord("| a |\n|---|\n| ``` b |");
        assert!(table.starts_with("```\n") && !table[3..table.len() - 3].contains("```"), "{table}");
    }

    #[test]
    fn the_application_is_checked_before_anything_is_trusted() {
        assert!(check_application(&json!({ "interactions_endpoint_url": "https://example.org/i" })).is_err());
        assert!(check_application(&json!({ "event_webhooks_status": 2 })).is_err());
        assert_eq!(check_application(&json!({ "bot_public": false, "interactions_endpoint_url": null, "event_webhooks_status": 1 })), Ok(vec![]));
        assert_eq!(check_application(&json!({ "bot_public": true })).map(|w| w.len()), Ok(1));
    }

    #[test]
    fn every_command_is_for_the_bots_dm_only() {
        for front in [false, true] {
            let commands = commands(front);
            let names: Vec<&str> = commands.as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
            assert_eq!(names.contains(&"app"), front);
            assert!(names.contains(&"push") && names.contains(&"merge") && names.contains(&"auto"));
            assert!(commands.as_array().unwrap().iter().all(|c| c["contexts"] == json!([1])));
        }
        assert_eq!(command_text(&json!({ "name": "use", "options": [{ "name": "n", "type": 4, "value": 2 }] })), Some("/use 2".to_string()));
        assert_eq!(command_text(&json!({ "name": "night", "options": [{ "name": "task", "type": 3, "value": " tidy up " }] })), Some("/night tidy up".to_string()));
        assert_eq!(command_text(&json!({ "name": "auto", "options": [{ "name": "args", "type": 3, "value": " list " }] })), Some("/auto list".to_string()));
    }

    #[test]
    fn approval_buttons_are_colored_and_rowed() {
        let options: Vec<String> = (0..7).map(|n| format!("choice {n}")).collect();
        let rows = approval_rows("ab12", &options);
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["components"][0]["style"], 3);
        assert_eq!(rows[0]["components"][1]["style"], 2);
        assert_eq!(rows[1]["components"][1]["style"], 4);
        assert_eq!(rows[1]["components"][1]["custom_id"], "a:ab12:6");
        assert_eq!(approval_callback("a:ab12:6"), Some(("ab12".to_string(), 6)));
    }

    #[test]
    fn snowflakes_only_go_into_paths() {
        assert!(is_snowflake("123456789012345678"));
        assert!(!is_snowflake("12/../34"));
        assert!(!is_snowflake(""));
    }
}
