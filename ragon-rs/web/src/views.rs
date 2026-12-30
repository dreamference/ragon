//! One conversation on every messenger, behind `ragon web` (specs/DREAMFERENCE_RAGON_CHAT.md,
//! "Views"): `POST /api/views/<command>` for the phone bridges, over the account's store (`ragon-views`).
//!
//! The body is `{"messenger", "identity", "chat": "private", "topic"?, "args"?}`. With accounts on,
//! only a live binding key of the served account passes, and the messenger and the identity must be
//! the ones that key was made for: a bridge cannot call itself Matrix to be shown what the air gap
//! keeps on the machine. With accounts off, the bridges of this user are the owner's, and share one
//! store. A group is no view: nothing here answers one.
//!
//! Behind `[features] messenger_views` while the bridges still keep their own threads (#6411 to
//! #6413); without it every command answers as a path that does not exist.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use axum::Router;
use axum::extract::Query;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header;
use axum::response::IntoResponse;
use axum::response::Response;
use axum::routing::post;
use futures::SinkExt;
use ragon_views::Context;
use ragon_views::Note;
use ragon_views::Refusal;
use ragon_views::Store;
use ragon_views::View;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use crate::ask;
use crate::auth;
use crate::server::Server;

/// The bridges' commands; `guard` opens them to a binding key.
pub(crate) const PATH: &str = "/api/views/";
/// The messengers of the chat bridge; Signal has a bridge of its own.
const CHAT_KINDS: [&str; 6] = ["telegram", "discord", "matrix", "kakao", "wechat", "wecom"];
/// How long the app-server may take to start and to delete a thread.
const DELETE_TIMEOUT: Duration = Duration::from_secs(30);

/// The accounts' stores that were opened, by folder.
#[derive(Default)]
pub(crate) struct Stores(Mutex<HashMap<PathBuf, Arc<Store>>>);

impl Stores {
    fn open(&self, dir: PathBuf) -> std::io::Result<Arc<Store>> {
        let mut stores = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(store) = stores.get(&dir) {
            return Ok(store.clone());
        }
        let store = Arc::new(Store::open(&dir)?);
        stores.insert(dir, store.clone());
        Ok(store)
    }
}

/// What the user's configuration says here: whether views are on, and after how long a silence a
/// view goes home (`[chat] home_after_hours`; 0: never, absent or no number of hours: four).
fn settings(config: Option<&Path>) -> (bool, Option<u64>) {
    let text = config.and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
    let table = text.trim_start_matches('\u{feff}').parse::<toml::Table>().unwrap_or_default();
    let value = |section: &str, key: &str| table.get(section).and_then(|section| section.get(key)).cloned();
    let on = value("features", "messenger_views").and_then(|on| on.as_bool()).unwrap_or(false);
    let hours = value("chat", "home_after_hours")
        .and_then(|hours| hours.as_float().or_else(|| hours.as_integer().map(|hours| hours as f64)))
        .filter(|hours| (0.0..=1e6).contains(hours))
        .unwrap_or(4.0);
    (on, (hours > 0.0).then_some((hours * 3_600_000.0) as u64))
}

pub fn routes() -> Router<Arc<Server>> {
    Router::new().route("/api/views/{command}", post(command))
}

fn answer(status: StatusCode, value: Value) -> Response {
    (status, axum::Json(value)).into_response()
}

fn refusal(status: StatusCode, code: &str) -> Response {
    answer(status, json!({ "error": code }))
}

fn refused(reason: &Refusal) -> Response {
    let status = match reason {
        Refusal::Unknown | Refusal::NotFound => StatusCode::NOT_FOUND,
        Refusal::Bad(_) | Refusal::Unconfirmed => StatusCode::BAD_REQUEST,
        Refusal::Busy | Refusal::Permanent | Refusal::Topic => StatusCode::CONFLICT,
        Refusal::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let mut value = json!({ "error": reason.code() });
    match reason {
        Refusal::Bad(what) => value["what"] = json!(what),
        Refusal::Storage(error) => value["what"] = json!(error.to_string()),
        _ => {}
    }
    answer(status, value)
}

fn text<'a>(headers: &'a HeaderMap, name: header::HeaderName) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The account whose conversations `view` may open, as the name of its folder; or why none.
async fn account(server: &Server, headers: &HeaderMap, view: &View) -> Result<String, Response> {
    let folder = |account: &str| auth::sha256_hex(account)[..32].to_string();
    if server.served_account().is_some() || crate::app_session::accounts_on(server.config.user_config.as_deref()) {
        let denied = || refusal(StatusCode::UNAUTHORIZED, "binding_needed");
        let token = crate::web_login::bearer(text(headers, header::AUTHORIZATION)).ok_or_else(denied)?;
        let identity = server.verify_served(token).await.filter(crate::web_login::Identity::is_binding).ok_or_else(denied)?;
        // `verify_served` may answer from its cache; a pairing revoked meanwhile grants no view.
        if server.login.verify_live_binding(token).await.is_none_or(|live| live.user_id != identity.user_id) {
            return Err(denied());
        }
        // The key's name is made from what it was bound to (dreamference/accounts/accounts_bindings.py `key_name`).
        let bound = auth::sha256_hex(&format!("{}\0{}", view.messenger, view.identity));
        if identity.key_name != Some(format!("{}{}", crate::web_login::BINDING_KEY_PREFIX, &bound[..16])) {
            return Err(refusal(StatusCode::FORBIDDEN, "not_this_binding"));
        }
        return Ok(folder(&format!("account\0{}", identity.user_id)));
    }
    let kind = view.messenger.as_str();
    if server.bridge_session(headers) && CHAT_KINDS.contains(&kind) || server.bridge_device(headers).is_some() && kind == "signal" {
        return Ok(folder("this user"));
    }
    Err(refusal(StatusCode::UNAUTHORIZED, "bridge_needed"))
}

/// The private chat a request comes from. A group, or a chat that does not say what it is, is none.
fn view_of(body: &Value) -> Result<View, Response> {
    if body["chat"] != "private" {
        return Err(refusal(StatusCode::FORBIDDEN, "private_chats_only"));
    }
    let word = |key: &str| body[key].as_str().filter(|word| !word.is_empty() && word.len() <= 256).map(str::to_string);
    let (Some(messenger), Some(identity)) = (word("messenger"), word("identity")) else {
        return Err(refusal(StatusCode::BAD_REQUEST, "bad_request"));
    };
    let topic = word("topic");
    if topic.is_none() && !body["topic"].is_null() {
        return Err(refusal(StatusCode::BAD_REQUEST, "bad_request"));
    }
    Ok(View { messenger, identity, topic })
}

/// The folder a thread works in: an Ask folder, a checkout or the desk folder. None when this server
/// knows none; an error when it may not be used, or the air gap is on in the desk folder.
fn folder_of(server: &Server, thread: &str) -> Result<Option<PathBuf>, String> {
    let (home, config) = (&server.config.codex_home, server.config.user_config.as_deref());
    let settings = crate::chat_settings::ChatSettings::load_for(Some(home), config);
    let desk = crate::desk_phone::checked_thread(home, thread, settings.desk_folder.as_deref().filter(|_| settings.desk_work), config)?;
    Ok(desk.or_else(|| ask::folder_of(&server.ask_root(), thread)).or_else(|| crate::chat_repos::repo_thread_cwd(home, thread).map(PathBuf::from)))
}

/// Whether a thread's words must stay on this machine: the air gap is on for the user, the thread or
/// its folder, or one of them cannot be read.
fn sealed(server: &Server, thread: Option<&str>) -> bool {
    if crate::server::public_airgap_on() {
        return true;
    }
    let Some(thread) = thread else { return false };
    match folder_of(server, thread) {
        Ok(Some(folder)) => crate::desk_phone::sealed(Some(thread), &folder) || crate::server::thread_airgapped_on(Some(thread), Some(&folder)),
        Ok(None) | Err(_) => true,
    }
}

fn now() -> u64 {
    millis(SystemTime::now())
}

fn millis(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

async fn command(
    State(server): State<Arc<Server>>,
    axum::extract::Path(command): axum::extract::Path<String>,
    headers: HeaderMap,
    raw: axum::body::Bytes,
) -> Response {
    let (on, home_after) = settings(server.config.user_config.as_deref());
    if !on {
        return refusal(StatusCode::NOT_FOUND, "off");
    }
    let Ok(body) = serde_json::from_slice::<Value>(&raw) else { return refusal(StatusCode::BAD_REQUEST, "bad_request") };
    let view = match view_of(&body) {
        Ok(view) => view,
        Err(response) => return response,
    };
    let account = match account(&server, &headers, &view).await {
        Ok(account) => account,
        Err(response) => return response,
    };
    let args = body["args"].clone();
    // A task of its own: an erasure goes on to its end when the bridge hangs up in the middle.
    let done = tokio::spawn(async move {
        let dir = server.config.codex_home.join("chat").join("views").join(account);
        let store = match server.views.open(dir) {
            Ok(store) => store,
            Err(error) => return refused(&Refusal::Storage(error)),
        };
        let result = match command.as_str() {
            "forget" | "delete" => erase(&server, &store, &view, &command, &args, home_after).await,
            _ => {
                let (server, name) = (server.clone(), command.clone());
                blocking(move || {
                    let gap = |thread: Option<&str>| sealed(&server, thread);
                    let context = Context { now: now(), home_after, sealed: &gap };
                    if name == "notices" {
                        read_night(&server, &store, &context)?;
                    }
                    if name == "bind" && args["thread"].as_str().is_none_or(|thread| folder_of(&server, thread) == Ok(None)) {
                        return Err(Refusal::Bad("thread"));
                    }
                    store.command(&view, &name, &args, &context)
                })
                .await
            }
        };
        match result {
            Ok(found) if command == "file" => send_file(server, &found).await,
            Ok(value) => answer(StatusCode::OK, value),
            Err(reason) => refused(&reason),
        }
    });
    done.await.unwrap_or_else(|_| refusal(StatusCode::INTERNAL_SERVER_ERROR, "failed"))
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, Refusal> + Send + 'static) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|error| Err(Refusal::Storage(std::io::Error::other(error))))
}

/// Sends a session's file by the checks of `/api/ask/file`.
async fn send_file(server: Arc<Server>, found: &Value) -> Response {
    let query = ["thread", "name"].map(|key| (key.to_string(), found[key].as_str().unwrap_or_default().to_string()));
    crate::server::ask_file(State(server), Query(HashMap::from(query))).await
}

/// Night Shift's reports that nobody recorded yet, each with the time it was written. The first look
/// only notes where they stand: an old report is no news.
fn read_night(server: &Server, store: &Store, context: &Context) -> Result<(), Refusal> {
    let from = store.cursor("night")?;
    let night = crate::server::night_dir(server);
    let (reports, latest) = crate::night_phone::reports_after(&night, from.as_deref().unwrap_or_default());
    // A folder that is empty, or cannot be read now, never takes the place back.
    let latest = latest.or_else(|| from.clone()).unwrap_or_default();
    if from.as_deref() == Some(&latest) {
        return Ok(());
    }
    let note = |report: &Value| {
        let id = report["name"].as_str()?.to_string();
        let written = std::fs::metadata(night.join("reports").join(&id)).and_then(|file| file.modified()).map_or(context.now, millis);
        Some(Note { text: report["text"].as_str()?.to_string(), id, at: written })
    };
    let notes = if from.is_some() { reports.iter().filter_map(note).collect() } else { Vec::new() };
    store.add_notes("night", from.as_deref(), &latest, notes, context)
}

/// `/forget` and `/delete N`. The app-server's thread holds the same words, so it goes first; while it
/// stays, everything stays.
async fn erase(server: &Arc<Server>, store: &Arc<Store>, view: &View, command: &str, args: &Value, home_after: Option<u64>) -> Result<Value, Refusal> {
    let number = match command {
        "forget" => None,
        _ => Some(args["n"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or(Refusal::Bad("n"))?),
    };
    let confirmed = args["confirm"].as_str().unwrap_or_default().to_string();
    let (held, kept, view) = (server.clone(), store.clone(), view.clone());
    let erase = blocking(move || {
        let gap = |thread: Option<&str>| sealed(&held, thread);
        kept.erase_begin(&view, number, &confirmed, &Context { now: now(), home_after, sealed: &gap })
    })
    .await?;
    let done = match &erase.thread {
        Some(thread) => delete_thread(server, thread).await,
        None => true,
    };
    let (held, kept) = (server.clone(), store.clone());
    blocking(move || {
        let folder = erase.thread.as_deref().filter(|_| done).map(|thread| remove_folder(&held.ask_root(), thread));
        let ended = kept.erase_end(erase, done, &Context { now: now(), home_after, sealed: &|_| true });
        folder.transpose()?;
        ended
    })
    .await
}

/// Deletes a thread at the app-server. One it does not know is deleted.
async fn delete_thread(server: &Server, thread: &str) -> bool {
    let asked = tokio::time::timeout(DELETE_TIMEOUT, async {
        let (mut upstream, _) = server.app_server.connect().await.ok()?;
        let info = json!({ "clientInfo": { "name": "ragon-web-views", "title": null, "version": env!("CARGO_PKG_VERSION") } });
        crate::app_session::ask(&mut upstream, "ragon-web-views-1", "initialize", info).await?;
        upstream.send(Message::Text(json!({ "method": "initialized" }).to_string().into())).await.ok()?;
        let answer = crate::app_session::ask(&mut upstream, "ragon-web-views-2", "thread/delete", json!({ "threadId": thread })).await;
        let _ = upstream.close(None).await;
        answer
    });
    match asked.await.ok().flatten() {
        Some(answer) => match answer.get("error") {
            Some(error) => error["message"].as_str().is_some_and(|message| message.starts_with("thread not found")),
            None => true,
        },
        None => false,
    }
}

/// Removes an erased Ask thread's folder and its name, unless another thread works in the same folder
/// (a fork does). A checkout or the desk folder is no Ask folder and stays.
fn remove_folder(root: &Path, thread: &str) -> std::io::Result<()> {
    let Some(folder) = ask::folder_of(root, thread) else { return Ok(()) };
    let shared = std::fs::read_dir(root)?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name != thread && Some(name.as_str()) != folder.file_name().and_then(|own| own.to_str()))
        .any(|name| ask::folder_of(root, &name).as_deref() == Some(&folder));
    if !shared {
        std::fs::remove_dir_all(&folder)?;
    }
    std::fs::remove_file(root.join(thread))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_are_off_unless_named_and_the_silence_is_four_hours_unless_a_number_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(settings(Some(&path)), (false, Some(4 * 3_600_000)));
        for (text, expected) in [
            ("[features]\nmessenger_views = true\n", (true, Some(14_400_000))),
            ("[features]\nmessenger_views = 'true'\n[chat]\nhome_after_hours = 0\n", (false, None)),
            ("[features]\nmessenger_views = true\n[chat]\nhome_after_hours = 0.5\n", (true, Some(1_800_000))),
            ("[chat]\nhome_after_hours = -1\n", (false, Some(14_400_000))),
            ("[chat]\nhome_after_hours = nan\n", (false, Some(14_400_000))),
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(settings(Some(&path)), expected, "{text}");
        }
    }
}
