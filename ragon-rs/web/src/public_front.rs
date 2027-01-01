//! The internet front the startup wiring serves (PUBLIC_WEB PW6, PW8; audit row 74): the sign-in of
//! `public_signin` over the node's real accounts service, in front of the LAN router
//! (`public::public_with_apps`) for a signed-in session only, with the routes that connect an App.
//!
//! - `LiveAccounts` is the `public_signin::Accounts` of the node: the password grant, revoke, refresh
//!   and password change of the accounts service on loopback (`web_login::Login`, AUTH §5.4). Only
//!   the account this `ragon web` serves (`Server::served_account`) may sign in from the internet:
//!   another account's correct password is refused like a wrong one and its fresh tokens are queued
//!   for revoke like an ended session's (tracked and retried, PW-30).
//! - Every grant names the internet client's address (`X-Ragon-Peer`), so the accounts service
//!   counts it against that address's persistent limits (PW-43), never as the node itself, and
//!   names the session's machine [`PUBLIC_MACHINE`], which a password change at the primary revokes.
//! - An account that must change its password (AUTH §9) is refused from the internet like a wrong
//!   password: the grant answers no tokens until the new password is set, which is done on the LAN.
//! - The per-account internet bar (PW-6) is the node's list [`DENIED`] in the public page's store
//!   (`ragon-admin web public deny|allow <user>`): no list bars nobody (the spec's default); a list
//!   that cannot be read bars everyone (fail closed). It is read for every request and for every
//!   open socket's check, so `deny` ends the account's internet sessions at their next request and
//!   closes their sockets within `public_signin::UPSTREAM_CHECK_SECS` (PW-31).
//! - A live session is asked of the primary on every request (`/oauth/userinfo`, and a refresh when
//!   the access token has run out), with no cached answer: a reset, a password change, a removal or
//!   a revoke at the primary ends it (PW-31) before the request is dispatched; a primary that cannot
//!   be asked refuses the request without ending the session. An open socket is asked the same way
//!   before each message and every `UPSTREAM_CHECK_SECS` while idle, and closes when it fails.
//! - `SessionAuth` hands the LAN router the session that `public_signin`'s layer verified, with the
//!   node-held access token (PW-29); a request without one never reaches it.

use std::io;
use std::net::IpAddr;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::Request;
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use crate::apps_connect::ConnectState;
use crate::apps_connect::LiveService;
use crate::public::PublicAuth;
use crate::public::VerifiedSession;
use crate::public_limits::name_key;
use crate::public_session::Tokens;
use crate::public_signin::Accounts;
use crate::public_signin::Grant;
use crate::public_signin::Granted;
use crate::public_signin::PasswordChange;
use crate::public_signin::PublicSession;
use crate::public_signin::Service;
use crate::public_signin::Standing;
use crate::public_signin::Upstream;
use crate::server::Server;
use crate::web_login::CLIENT_ID;

/// The machine name of every session the internet sign-in opens at the primary: a password change
/// there revokes these (`dreamference/accounts/accounts_store.py` `PUBLIC_WEB_MACHINE`).
pub const PUBLIC_MACHINE: &str = "public-web";
/// The per-account internet bar, in the public page's store (`PublicWebStore.DENIED`).
pub const DENIED: &str = "denied.json";
const MAX_DENIED: u64 = 64 * 1024;

/// The bar list of `home`'s public page.
pub fn denied_path(home: &Path) -> PathBuf {
    home.join(crate::public_wiring::STORE).join(DENIED)
}

/// Whether the list at `path` bars `account` from the internet (PW-6): false with no list, None
/// when a list exists but cannot be read or understood (fail closed: nobody signs in).
pub fn barred_in(path: &Path, account: &str) -> Option<bool> {
    #[derive(Deserialize)]
    struct Record {
        denied: Vec<String>,
    }
    match crate::public_cert::read_input(path, true, MAX_DENIED) {
        Ok((bytes, _)) => {
            let record: Record = serde_json::from_slice(&bytes).ok()?;
            let key = name_key(account);
            Some(record.denied.iter().any(|name| name_key(name) == key))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// The node's accounts service as the internet sign-in needs it.
pub struct LiveAccounts {
    server: Arc<Server>,
    denied: PathBuf,
}

impl LiveAccounts {
    pub fn new(server: Arc<Server>, denied: PathBuf) -> Self {
        Self { server, denied }
    }

    /// The token set of a password grant counted against `addr`, or why there is none.
    async fn password_grant(&self, addr: IpAddr, account: &str, password: &str) -> Result<Tokens, Grant> {
        let fields = [
            ("grant_type", "password"),
            ("username", account),
            ("password", password),
            ("client_id", CLIENT_ID),
            ("machine", PUBLIC_MACHINE),
        ];
        match self.server.login.token_from(&addr.to_string(), &fields).await {
            Ok((200, body, _)) => tokens_of(&body).ok_or(Grant::Unavailable),
            // A wrong password, an unknown name, a must-change account, a limit of the primary:
            // not told apart.
            Ok((400 | 401 | 403 | 429, _, _)) => Err(Grant::Denied),
            Ok(_) | Err(_) => Err(Grant::Unavailable),
        }
    }

    async fn revoke_tokens(&self, tokens: &Tokens) -> bool {
        let fields = [("token", tokens.refresh.as_str()), ("client_id", CLIENT_ID)];
        let body = crate::web_login::form_encode(&fields);
        matches!(
            crate::web_login::call(&self.server.config.accounts_addr, "POST", "/oauth/revoke", &[], Some(("application/x-www-form-urlencoded", body.as_str()))).await,
            Ok((200, _))
        )
    }

    /// A refresh of the session's tokens: the new set, or the session's end at the primary.
    async fn refresh(&self, tokens: &Tokens) -> Upstream {
        let fields = [("grant_type", "refresh_token"), ("refresh_token", tokens.refresh.as_str()), ("client_id", CLIENT_ID)];
        match self.server.login.token(&fields).await {
            Ok((200, body)) => tokens_of(&body).map_or(Upstream::Unknown, Upstream::Renewed),
            Ok((400 | 401 | 403, _)) => Upstream::Ended,
            Ok(_) | Err(_) => Upstream::Unknown,
        }
    }
}

fn tokens_of(body: &Value) -> Option<Tokens> {
    let text = |key: &str| body.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
    Some(Tokens { access: text("access_token")?, refresh: text("refresh_token")? })
}

impl Accounts for LiveAccounts {
    fn standing(&self, account: &str) -> Option<Standing> {
        if account.is_empty() {
            return None;
        }
        // The epoch stays 0: a password change ends the session through the primary (`check`).
        let barred = barred_in(&self.denied, account)?;
        Some(Standing { barred, epoch: 0 })
    }

    fn grant<'a>(&'a self, addr: IpAddr, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant> {
        Box::pin(async move {
            let tokens = match self.password_grant(addr, account, password).await {
                Ok(tokens) => tokens,
                Err(grant) => return grant,
            };
            // Only the account this server serves; another's tokens are revoked (tracked).
            match self.server.verify_served(&tokens.access).await {
                Some(identity) => Grant::Granted(Granted { tokens, role: identity.role, must_change: false }),
                None => Grant::Refused(tokens),
            }
        })
    }

    fn report_sessions<'a>(&'a self, refresh: &'a str, count: usize) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let Some(config) = &self.server.config.user_config else { return };
            let Ok(key) = std::fs::read_to_string(config.with_file_name("service-key")) else { return };
            crate::web_login::report_sessions(&self.server.config.accounts_addr, key.trim(), refresh, count).await;
        })
    }

    fn dummy_grant<'a>(&'a self, _password: &'a str) -> BoxFuture<'a, ()> {
        // The accounts service checks unknown names against its own dummy record; the listener's
        // answer floor (`public_signin::DEFAULT_FLOOR_MS`) evens out the rest.
        Box::pin(async {})
    }

    fn change_password<'a>(&'a self, addr: IpAddr, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, PasswordChange> {
        Box::pin(async move {
            let Ok(tokens) = self.password_grant(addr, account, old).await else {
                return PasswordChange { changed: false, leftover: None };
            };
            let body = json!({ "current": old, "new": new });
            let changed = matches!(
                self.server.login.as_user("POST", "/ragon/v1/users/me/password", &tokens.access, Some(&body)).await,
                Ok((200 | 204, _))
            );
            // The check's own session is revoked by the listener, tracked like any ended session.
            PasswordChange { changed, leftover: Some(tokens) }
        })
    }

    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.revoke_tokens(&tokens).await })
    }

    fn check<'a>(&'a self, tokens: &'a Tokens) -> BoxFuture<'a, Upstream> {
        Box::pin(async move {
            match self.server.login.as_user("GET", "/oauth/userinfo", &tokens.access, None).await {
                Ok((200, _)) => Upstream::Alive,
                // Run out or ended: a refresh tells which.
                Ok((401, _)) => self.refresh(tokens).await,
                Ok(_) | Err(_) => Upstream::Unknown,
            }
        })
    }
}

/// The verified internet session of a request, for the LAN router (`public::public_with_apps`).
pub struct SessionAuth {
    service: Arc<Service>,
}

impl SessionAuth {
    pub fn new(service: Arc<Service>) -> Self {
        Self { service }
    }
}

impl PublicAuth for SessionAuth {
    fn verified_session(&self, request: &Request) -> Option<VerifiedSession> {
        let PublicSession(view) = request.extensions().get::<PublicSession>()?;
        let sessions = self.service.sessions();
        VerifiedSession::new(&view.key, sessions.access_token(&view.key)?)
    }

    fn socket(&self, request: &Request) -> Option<crate::public::PublicSocket> {
        let PublicSession(view) = request.extensions().get::<PublicSession>()?;
        self.service.open_socket(view)
    }
}

/// The sign-in service over `accounts` within `limits`, with the shipped lifetimes and answer floor.
pub fn service(accounts: Arc<dyn Accounts>, limits: crate::public_limits::Config) -> Result<Arc<Service>, String> {
    Service::new(
        accounts,
        limits,
        crate::public_session::Config::default(),
        crate::public_signin::Config::default(),
        crate::public_signin::system_clock(),
        Arc::new(crate::public_signin::SystemTiming::new()),
    )
}

/// What the startup wiring serves on TLS: the sign-in in front of the LAN router of `server`. Err
/// when the server has no accounts service (a Windows node whose forwarder could not start) or the
/// service cannot be built: the wiring then serves `public::deny_router` (fail closed). The limits are
/// those of the node's setting; `public_wiring::start` refuses a setting that cannot be read.
pub fn front(server: Arc<Server>, home: &Path) -> Result<crate::public_wiring::Front, String> {
    front_with(server, home, &format!("127.0.0.1:{}", crate::sidecars::GOOGLE_PORT), Arc::new(crate::server::public_airgap_on))
}

/// `front` with the Google service at `google` and its own answer to whether `/airgapped` is on.
pub fn front_with(server: Arc<Server>, home: &Path, google: &str, airgap: crate::apps_connect::Airgap) -> Result<crate::public_wiring::Front, String> {
    if server.config.accounts_addr.is_empty() {
        return Err("the accounts service is off on this node".into());
    }
    let limits = crate::public_wiring::read_settings(&home.join(crate::public_wiring::SETTINGS)).ok().flatten().map(|set| set.limits).unwrap_or_default();
    let service = service(Arc::new(LiveAccounts::new(server.clone(), denied_path(home))), limits)?;
    service.keep_in(&home.join(crate::public_wiring::STORE))?;
    let connect = ConnectState::new(Arc::new(LiveService::new(&server.config.accounts_addr, google)), airgap);
    let app = crate::public::public_with_apps(server.clone(), connect, Arc::new(SessionAuth::new(service.clone())));
    Ok(crate::public_wiring::Front::signin(service, app).while_primary(server))
}
