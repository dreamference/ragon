//! The account slash commands and the status line's Account item (specs/DREAMFERENCE_AUTH.md §8.4,
//! §11, §12, §13, §15).
//!
//! Patch `0039` adds `/whoami`, `/password`, `/apikey`, `/sessions`, `/users` and `/delete-account`
//! to the TUI with one dispatch arm into [`command`]. Everything that decides what is asked or how
//! an answer reads is pure ([`plan`], [`render`], [`account_from_entry`]); only [`command`] touches
//! the file, the environment and the network.

use std::time::Duration;

use super::strings::{self, Key};

use base64::Engine;
use serde_json::{Value, json};

/// What the stored sign-in says about the signed-in user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The username (the `email` claim holds it, spec §5.3).
    pub user: String,
    /// `user` or `admin`.
    pub role: String,
    /// The node's name (the `primary_name` claim), when the token has one.
    pub node: Option<String>,
}

/// One request to the gate.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The HTTP method.
    pub method: &'static str,
    /// The path under the gate's base URL.
    pub path: String,
    /// The JSON body, when there is one.
    pub body: Option<Value>,
}

/// What a command comes to: an answer without the network, or a request for the gate.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// Lines to show now.
    Say(Vec<String>),
    /// A request to send.
    Ask(Request),
}

pub(super) fn claims(token: &str) -> Option<Value> {
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    serde_json::from_slice(&payload).ok()
}

/// The signed-in account of a stored credential. `None` when nobody is signed in with a token.
pub fn account_from_entry(entry: &Value) -> Option<Account> {
    let claims = claims(entry.pointer("/tokens/id_token")?.as_str()?)?;
    let text = |value: Option<&Value>| value.and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
    Some(Account {
        user: text(claims.get("email"))?,
        role: text(claims.pointer("/https:~1~1api.openai.com~1auth/chatgpt_plan_type")).unwrap_or_else(|| "user".to_string()),
        node: text(claims.pointer("/https:~1~1ragon.dev~1auth/primary_name")),
    })
}

/// The status line's Account item: `<username> @ <node name>`; `None` when nobody is signed in.
pub fn item(account: Option<&Account>) -> Option<String> {
    let account = account?;
    Some(match &account.node {
        Some(node) => format!("{} @ {node}", account.user),
        None => account.user.clone(),
    })
}

/// The account this session started with; none after it was replaced elsewhere.
fn read_account() -> Option<Account> {
    account_from_entry(&super::store::session_read(&super::ragon_home()?).ok()??)
}

/// The Account item for the status line.
pub fn status_item() -> Option<String> {
    item(read_account().as_ref())
}

/// "Signed in as <user> (<role>) at <node>".
pub fn whoami(account: Option<&Account>, api_key: bool) -> String {
    match (account, api_key) {
        (Some(account), _) => match &account.node {
            Some(node) => strings::fmt(Key::SignedInAsAt, &[&account.user, &account.role, &node]),
            None => strings::fmt(Key::SignedInAs, &[&account.user, &account.role]),
        },
        (None, true) => strings::t(Key::UsingApiKey).to_string(),
        (None, false) => strings::t(Key::NotSignedIn).to_string(),
    }
}

fn usage(text: &str) -> Plan {
    Plan::Say(vec![strings::fmt(Key::Usage, &[&text])])
}

/// The first word of `args` and what follows the one blank after it, untouched: a password keeps every blank.
fn word(args: &str) -> (&str, &str) {
    let args = args.trim_start();
    args.split_once(char::is_whitespace).unwrap_or((args, ""))
}

/// Stands for arguments whose blanks at the ends are lost; no key types it.
const CUT: &str = "\0";

/// The arguments of `/{cmd}` as they were typed. Codex cuts the blanks at both ends of `prepared`, and a
/// password may have them, so they are read from the composer's own text. A line that is no longer there
/// (queued) or differs (a long paste) is not sent: the password in it may have been changed.
pub fn as_typed(cmd: &str, composer: &str, prepared: String) -> String {
    if !matches!(cmd, "users" | "password") {
        return prepared;
    }
    match composer.strip_prefix('/').and_then(|line| line.strip_prefix(cmd)) {
        Some(args) if args.trim() == prepared => args.to_string(),
        _ => CUT.to_string(),
    }
}

/// `name` as the last part of a URL: the service reads `~1` and `~2` as the names `.` and `..`, which a
/// URL library folds away (`keys/..` became the account itself).
fn url_name(name: &str) -> &str {
    match name {
        "." => "~1",
        ".." => "~2",
        name => name,
    }
}

/// Whether `id` can be a session's: a name of letters, digits, `-`, `_` and `.`, not of dots alone.
pub fn session_id_ok(id: &str) -> bool {
    name_ok(id) && !id.chars().all(|c| c == '.')
}

fn name_ok(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn ask(method: &'static str, path: String, body: Option<Value>) -> Plan {
    Plan::Ask(Request { method, path, body })
}

/// Decides what a command does. `user` is the signed-in username, when known.
pub fn plan(cmd: &str, args: &str, user: Option<&str>) -> Plan {
    let words: Vec<&str> = args.split_whitespace().collect();
    match (cmd, words.as_slice()) {
        ("users" | "password", [CUT]) => Plan::Say(vec![strings::fmt(Key::TypeWholeLine, &[cmd])]),
        // Another blank would belong to one of the two passwords, and nothing says to which.
        ("password", [current, new]) if args.trim_start().chars().filter(|c| c.is_whitespace()).count() == 1 => ask("POST", "/ragon/v1/users/me/password".into(), Some(json!({"current": current, "new": new}))),
        ("password", _) => usage("/password <current> <new>  (no other blanks; an empty password: ragon login)"),
        ("apikey", [] | ["list"]) => ask("GET", "/ragon/v1/users/me/keys".into(), None),
        ("apikey", ["new"]) => ask("POST", "/ragon/v1/users/me/keys".into(), Some(json!({}))),
        ("apikey", ["new", name]) if name_ok(name) => ask("POST", "/ragon/v1/users/me/keys".into(), Some(json!({"name": name}))),
        ("apikey", ["revoke", name]) if name_ok(name) => ask("DELETE", format!("/ragon/v1/users/me/keys/{}", url_name(name)), None),
        ("apikey", _) => usage("/apikey [new [name] | revoke <name>]"),
        ("sessions", []) => ask("GET", "/ragon/v1/users/me/sessions".into(), None),
        ("sessions", ["revoke", "--all"]) => ask("DELETE", "/ragon/v1/users/me/sessions".into(), None),
        ("sessions", ["revoke", id]) if session_id_ok(id) => ask("DELETE", format!("/ragon/v1/users/me/sessions/{id}"), None),
        ("sessions", _) => usage("/sessions [revoke <id> | revoke --all]"),
        ("users", []) => ask("GET", "/ragon/v1/users".into(), None),
        // The gate asks for the admin's own password again on each of these (spec §5.6). The name goes in the
        // body: in the URL an account called `me` or `..` would be the caller's own (tracker #3634).
        ("users", [action @ ("reset" | "promote" | "demote" | "remove"), name, ..]) if name_ok(name) && !word(word(args).1).1.is_empty() => {
            ask("POST", format!("/ragon/v1/users/named/{action}"), Some(json!({"username": name, "password": word(word(args).1).1})))
        }
        ("users", _) => usage("/users [reset|promote|demote|remove <name> <your password>]"),
        ("delete-account", [name]) if Some(*name) == user => ask("DELETE", "/ragon/v1/users/me".into(), None),
        ("delete-account", _) => usage("/delete-account <your username>  (the name confirms it)"),
        _ => Plan::Say(vec![format!("/{cmd} is not an account command.")]),
    }
}

fn terminal_text(value: &str) -> String {
    value.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { c }).collect()
}

fn label(row: &Value, fields: &[&str]) -> String {
    fields.iter().find_map(|field| match row.get(field)? {
        Value::String(value) => Some(terminal_text(value)),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }).unwrap_or_else(|| "-".into())
}

fn last_use(row: &Value) -> String {
    row.get("last_use").or_else(|| row.get("last_used")).and_then(Value::as_f64)
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds.floor() as i64, 0))
        .map_or_else(|| "never".into(), |date| date.format("%Y-%m-%d %H:%M:%S UTC").to_string())
}

pub(super) fn session_line(row: &Value) -> String {
    let id = label(row, &["id"]);
    if row.get("chat_kind").is_some() {
        return format!("binding {id}  {}  {}", label(row, &["chat_kind"]), label(row, &["chat_identity"]));
    }
    let mark = if row.get("current").and_then(Value::as_bool) == Some(true) { "  (this session)" } else { "" };
    format!("session {id}  {}  {}  last used {}{mark}", label(row, &["machine"]), label(row, &["client_id", "client"]), last_use(row))
}

fn list_field(cmd: &str) -> Option<&'static str> {
    match cmd { "sessions" => Some("sessions"), "users" => Some("users"), "apikey" => Some("keys"), _ => None }
}

fn list_lines(cmd: &str, rows: &[Value]) -> Vec<String> {
    if rows.is_empty() { return vec![strings::t(Key::NothingToShow).to_string()]; }
    rows.iter().map(|row| match cmd {
        "sessions" => session_line(row),
        "users" => {
            let name = label(row, &["username", "name"]);
            let role = label(row, &["role"]);
            let mut line = format!("name={name}  role={role}");
            if row.get("last_use").is_some() { line.push_str(&format!("  last used {}", last_use(row))); }
            line
        }
        _ => format!("key {}  last used {}", label(row, &["name"]), last_use(row)),
    }).collect()
}

fn describe(value: &Value) -> String {
    match value {
        Value::Object(map) => map
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| format!("{k}={}", v.as_str().map_or_else(|| v.to_string(), str::to_string)))
            .collect::<Vec<_>>()
            .join("  "),
        other => other.as_str().map_or_else(|| other.to_string(), str::to_string),
    }
}

/// The lines for the gate's answer to a request made for `cmd`.
pub fn render(cmd: &str, status: u16, body: &str) -> Vec<String> {
    let json: Option<Value> = serde_json::from_str(body).ok();
    let message = json
        .as_ref()
        .and_then(|v| v.pointer("/error/message").or_else(|| v.get("error")).or_else(|| v.get("message")))
        .and_then(Value::as_str)
        .map(terminal_text);
    // `/users` also answers 403 for a wrong password, which its own message says.
    let code = json.as_ref().and_then(|v| v.pointer("/error/code")).and_then(Value::as_str);
    match status {
        200..=299 => {}
        401 => return vec![strings::t(Key::SessionEnded).to_string()],
        403 if cmd == "users" && code.is_none_or(|code| code == "forbidden") => return vec![strings::t(Key::NeedsAdmin).to_string()],
        _ => return vec![format!("/{cmd}: {}", message.unwrap_or_else(|| strings::fmt(Key::NodeAnswered, &[&status.to_string()])))],
    }
    if let (Some(field), Some(value)) = (list_field(cmd), &json)
        && let Some(rows) = value.get(field).or_else(|| value.is_array().then_some(value))
    {
        return list_lines(cmd, rows.as_array().map(Vec::as_slice).unwrap_or_default());
    }
    let mut lines = match json {
        Some(Value::Array(items)) if items.is_empty() => vec![strings::t(Key::NothingToShow).to_string()],
        Some(Value::Array(items)) => items.iter().map(describe).collect(),
        Some(Value::Object(map)) => match (map.get("key").and_then(Value::as_str), message) {
            (Some(key), _) => vec![strings::fmt(Key::NewApiKey, &[key])],
            (None, Some(message)) => vec![message],
            (None, None) => vec![describe(&Value::Object(map))],
        },
        _ => vec![strings::t(Key::Done).to_string()],
    };
    if lines.iter().all(String::is_empty) {
        lines = vec![strings::t(Key::Done).to_string()];
    }
    lines
}

fn send(gate: &str, request: &Request) -> Result<(u16, String), String> {
    let silent = || "the node did not answer".to_string();
    let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|e| e.to_string())?;
    let home = super::ragon_home().ok_or_else(silent)?;
    // Only the primary that this session proved gets a credential.
    let peer = super::prove::session(&home, gate).ok_or_else(silent)?;
    let (path, body) = (request.path.clone(), request.body.clone());
    // Its own thread and runtime: the TUI calls in from inside Codex's runtime, which cannot block.
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let ask = async || {
                let mut call = peer.request(method.clone(), &path).map_err(|e| e.to_string())?.timeout(Duration::from_secs(10));
                if let Some(bearer) = peer.bearer(&home) {
                    call = call.bearer_auth(bearer);
                }
                if let Some(body) = &body {
                    call = call.json(body);
                }
                call.send().await.map_err(|_| silent())
            };
            let mut response = ask().await?;
            // The access token lasts an hour, the session until the sign-out: renew it once.
            if response.status() == reqwest::StatusCode::UNAUTHORIZED && peer.refresh(&home).await {
                response = ask().await?;
            }
            let status = response.status().as_u16();
            Ok((status, response.text().await.unwrap_or_default()))
        })
    })
    .join()
    .map_err(|_| "the request failed".to_string())?
}

/// Runs one account command (`cmd` is the slash command's name, `args` the rest of the line) and
/// returns the lines to show.
pub fn command(cmd: &str, args: &str) -> Vec<String> {
    let account = read_account();
    let api_key = std::env::var_os(super::API_KEY_ENV).is_some_and(|v| !v.is_empty());
    if cmd == "whoami" && (account.is_some() || !api_key) {
        return vec![whoami(account.as_ref(), api_key)];
    }
    let request = match cmd {
        "whoami" => Request { method: "GET", path: "/ragon/v1/users/me".into(), body: None },
        _ => match plan(cmd, args, account.as_ref().map(|a| a.user.as_str())) {
            Plan::Say(lines) => return lines,
            Plan::Ask(request) => request,
        },
    };
    let Some(gate) = std::env::var(super::ISSUER_ENV).ok().filter(|g| !g.is_empty()) else {
        return vec![strings::t(Key::NoAccounts).to_string()];
    };
    match send(&gate, &request) {
        Ok((200..=299, body)) if request.method == "GET" && list_field(cmd).is_some() => {
            let doc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let rows = doc.get(list_field(cmd).unwrap()).unwrap_or(&doc).as_array();
            list_lines(cmd, rows.map(Vec::as_slice).unwrap_or_default())
        }
        Ok((status, body)) => render(cmd, status, &body),
        Err(error) => vec![format!("/{cmd}: {error}")],
    }
}
