//! The desktop app's session with this `ragon web`: who may hold one, and what ends it.
//!
//! With accounts on (`[accounts] enabled`, [`accounts_on`]) the app needs a sign-in the accounts
//! service confirms now, to the account this server serves. A session belongs to that very sign-in
//! (the account and the `sid` of its token, which a refresh keeps and a new sign-in replaces) and
//! to the connection it was given on: the app keeps the sign-in's answer open for as long as it
//! runs, so its exit, a crash included, ends the session. A session that fails one check is
//! removed, so nothing brings an old cookie back.

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;
use std::time::Instant;

use axum::body::Body;
use axum::body::Bytes;
use futures::SinkExt;
use futures::StreamExt;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use crate::server::Server;

/// How long a session lasts at most; the app then signs itself in again.
const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);
/// How often an open sign-in looks whether its session still stands.
const BEAT: Duration = Duration::from_secs(1);
/// Every how many beats it writes a byte, so a connection that died unseen is noticed.
const BEATS_PER_BYTE: u32 = 5;
/// The node's switch for accounts (`dreamference/node/node_settings.py`).
const ACCOUNTS_VARIABLE: &str = "DREAMFERENCE_ACCOUNTS_ENABLED";
/// The claim of an access token that names its session: a number the accounts service never gives
/// twice (`dreamference/accounts/accounts_jwt.py`; vectors/access-token.json).
const SESSION_CLAIM: &str = "https://ragon.dev/auth";

/// The session `access_token` belongs to: the same through all its renewals. Read, not checked: only
/// the accounts service can say whether the token is good.
pub(crate) fn session_of(access_token: &str) -> Option<u64> {
    let claims: Value = serde_json::from_slice(&crate::telegram_app::base64url_decode(access_token.split('.').nth(1)?)?).ok()?;
    claims.get(SESSION_CLAIM)?.get("sid")?.as_u64()
}

/// Whether accounts are on, as the node reads it (`NodeSettings.accounts_enabled`): the variable
/// wins unless it is empty, then `[accounts] enabled`, and accounts are on when neither says so or
/// the configuration cannot be read.
fn accounts_mode(variable: Option<&str>, config: Option<&str>) -> bool {
    if let Some(value) = variable.map(str::trim).filter(|value| !value.is_empty()) {
        return matches!(value.to_lowercase().as_str(), "1" | "true" | "yes" | "on");
    }
    config
        .and_then(|text| toml::from_str::<toml::Table>(text).ok())
        .and_then(|table| table.get("accounts")?.get("enabled")?.as_bool())
        .unwrap_or(true)
}

/// [`accounts_mode`] of this process and of the user's configuration at `config`, read now.
pub fn accounts_on(config: Option<&Path>) -> bool {
    let text = config.and_then(|path| std::fs::read_to_string(path).ok());
    accounts_mode(std::env::var(ACCOUNTS_VARIABLE).ok().as_deref(), text.as_deref())
}

/// `[features] scheduled_view` in `<codex_home>/config.toml`, read now: the runs in the desktop
/// app's Scheduled, off unless it says `true` (desktop/electron/src/automations.ts
/// `scheduledViewEnabled` reads the same file). Not `Config::user_config`, which is the node's.
pub(crate) fn scheduled_view_on(codex_home: &Path) -> bool {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|table| table.get("features")?.get("scheduled_view")?.as_bool())
        .unwrap_or(false)
}

/// Whose session it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Holder {
    /// Accounts are off on this node, or it is a Mac that keeps none: whoever runs programs as this user.
    NoAccounts,
    /// One sign-in of one account.
    SignIn { user_id: String, sid: u64 },
}

/// The home's sign-in as it stands on disk (bound_sign_in.rs), with its access token. Only the
/// accounts service can say whether it is good ([`holder`]).
pub(crate) fn recorded_sign_in(codex_home: &Path) -> Option<(Holder, String)> {
    signed_in(&crate::bound_sign_in::read(codex_home)?.1)
}

/// [`recorded_sign_in`] when it belongs to the primary whose services answer on this machine: the only
/// one its token may be sent to here.
pub(crate) fn recorded_here(server: &Server) -> Option<(Holder, String)> {
    let codex_home = &server.config.codex_home;
    let (primary, document) = crate::bound_sign_in::read(codex_home)?;
    server.primary.here(codex_home)?.is(&primary).then(|| signed_in(&document))?
}

fn signed_in(document: &Value) -> Option<(Holder, String)> {
    let user_id = crate::bound_sign_in::text(document, "account_id")?;
    let token = crate::bound_sign_in::text(document, "access_token")?;
    let sid = session_of(&token)?;
    Some((Holder::SignIn { user_id, sid }, token))
}

/// How long the app-server may take to start and to renew the home's sign-in.
const RENEWAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Has the app-server renew the home's recorded sign-in, when it is one of the served account.
/// The refresh token in `auth.json` is Codex's: its processes share the file, look there for a
/// newer one before they spend it, and write the successor back. This server therefore never
/// presents it. True when the app-server answered; the file then says what there is.
pub(crate) async fn renew_recorded(server: &Server) -> bool {
    if !recorded_sign_in(&server.config.codex_home).is_some_and(|(holder, _)| serves(server, &holder)) {
        return false;
    }
    tokio::time::timeout(RENEWAL_TIMEOUT, async {
        let (mut upstream, _) = server.app_server.connect().await.ok()?;
        let info = json!({ "clientInfo": { "name": "ragon-web-sign-in", "title": null, "version": env!("CARGO_PKG_VERSION") } });
        ask(&mut upstream, "ragon-web-sign-in-1", "initialize", info).await?;
        upstream.send(Message::Text(json!({ "method": "initialized" }).to_string().into())).await.ok()?;
        let answer = ask(&mut upstream, "ragon-web-sign-in-2", "account/read", json!({ "refreshToken": true })).await?;
        let _ = upstream.close(None).await;
        answer.get("error").is_none().then_some(())
    })
    .await
    .ok()
    .flatten()
    .is_some()
}

/// One request to the app-server and its answer, skipping the notifications between.
pub(crate) async fn ask(upstream: &mut crate::app_server::Upstream, id: &str, method: &str, params: Value) -> Option<Value> {
    upstream.send(Message::Text(json!({ "id": id, "method": method, "params": params }).to_string().into())).await.ok()?;
    while let Some(Ok(frame)) = upstream.next().await {
        let Message::Text(text) = frame else { continue };
        let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
        if value.get("id").and_then(Value::as_str) == Some(id) && value.get("method").is_none() {
            return Some(value);
        }
    }
    None
}

/// Whether no account can hold the app's session: accounts are off, or this is a Mac without a
/// primary, which keeps none.
fn nobody_signs_in(server: &Server) -> bool {
    !accounts_on(server.config.user_config.as_deref()) || server.primary.alone_without_accounts()
}

/// Who the app is by this machine's own files; nothing is asked of the accounts service.
fn recorded_holder(server: &Server) -> Option<Holder> {
    if nobody_signs_in(server) {
        return Some(Holder::NoAccounts);
    }
    recorded_sign_in(&server.config.codex_home).map(|(holder, _)| holder).filter(|holder| serves(server, holder))
}

fn serves(server: &Server, holder: &Holder) -> bool {
    match holder {
        Holder::NoAccounts => true,
        Holder::SignIn { user_id, .. } => server.served_account().as_ref() == Some(user_id),
    }
}

/// Who may hold a session now: with accounts on, the app's sign-in when the accounts service
/// confirms it as a person's session of the account this server serves. A service that cannot be
/// reached confirms nobody.
async fn holder(server: &Server) -> Option<Holder> {
    if nobody_signs_in(server) {
        return Some(Holder::NoAccounts);
    }
    let (holder, token) = recorded_here(server)?;
    let identity = server.login.verify(&token).await?;
    let Holder::SignIn { user_id, .. } = &holder else { return None };
    (identity.key_name.is_none() && identity.user_id == *user_id && serves(server, &holder)).then_some(holder)
}

struct Session {
    holder: Holder,
    issued: Instant,
}

/// The sessions of one server, by the hash of their cookie.
pub(crate) struct AppSessions {
    sessions: Mutex<HashMap<String, Session>>,
    stopping: tokio::sync::watch::Sender<bool>,
}

impl AppSessions {
    pub(crate) fn new() -> AppSessions {
        AppSessions { sessions: Mutex::new(HashMap::new()), stopping: tokio::sync::watch::Sender::new(false) }
    }

    /// The live sessions: one past its lifetime is gone.
    fn live(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.retain(|_, session| session.issued.elapsed() < LIFETIME);
        sessions
    }

    /// Ends every open sign-in, which a graceful stop would otherwise wait for.
    pub(crate) fn stop(&self) {
        self.stopping.send_replace(true);
        self.live().clear();
    }
}

/// Whether the session under `key` stands, by a live check; one that does not is removed for good.
pub(crate) async fn admits(server: &Server, key: &str) -> bool {
    let Some(owner) = server.app_sessions.live().get(key).map(|session| session.holder.clone()) else { return false };
    let now = holder(server).await;
    let mut sessions = server.app_sessions.live();
    if now != Some(owner) {
        sessions.remove(key);
    }
    // Asked again: the app may have gone while the accounts service was answering.
    sessions.contains_key(key)
}

/// A new session under `key` for the app as it is signed in now, and the answer's body that keeps
/// it: the session ends when the body is dropped, and the body ends when the session does. None
/// when the app may have no session.
pub(crate) async fn open(server: &Arc<Server>, key: String) -> Option<Body> {
    let holder = holder(server).await?;
    server.app_sessions.live().insert(key.clone(), Session { holder, issued: Instant::now() });
    let stopping = server.app_sessions.stopping.subscribe();
    let held = Held { server: server.clone(), key, stopping, greeted: false };
    Some(Body::from_stream(futures::stream::unfold(held, Held::next)))
}

/// One open sign-in.
struct Held {
    server: Arc<Server>,
    key: String,
    stopping: tokio::sync::watch::Receiver<bool>,
    greeted: bool,
}

impl Held {
    async fn next(mut self) -> Option<(Result<Bytes, Infallible>, Held)> {
        if !self.greeted {
            self.greeted = true;
            return Some((Ok(Bytes::from_static(b"{\"state\":\"signed_in\"}\n")), self));
        }
        for _ in 0..BEATS_PER_BYTE {
            tokio::select! {
                _ = self.stopping.wait_for(|stopping| *stopping) => return None,
                () = tokio::time::sleep(BEAT) => {}
            }
            let owner = self.server.app_sessions.live().get(&self.key).map(|session| session.holder.clone())?;
            // The files alone: a sign-out or a change of account counts without a call in between.
            if recorded_holder(&self.server) != Some(owner) {
                return None;
            }
        }
        Some((Ok(Bytes::from_static(b"\n")), self))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.server.app_sessions.live().remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accounts_mode_is_the_nodes() {
        let off = "[accounts]\nenabled = false\n";
        for (variable, config, on) in [
            (None, None, true),
            (None, Some(""), true),
            (None, Some(off), false),
            (None, Some("[accounts]\nenabled = true\n"), true),
            (None, Some("[accounts]\nenabled = \"no\"\n"), true),
            (None, Some("accounts = 0"), true),
            (None, Some("[accounts\nenabled = false"), true),
            (Some(""), Some(off), false),
            (Some("  "), None, true),
            (Some("0"), None, false),
            (Some("nonsense"), None, false),
            (Some(" On "), Some(off), true),
            (Some("1"), Some(off), true),
            (Some("yes"), Some(off), true),
            (Some("TRUE"), Some(off), true),
        ] {
            assert_eq!(accounts_mode(variable, config), on, "{variable:?} {config:?}");
        }
    }
}
