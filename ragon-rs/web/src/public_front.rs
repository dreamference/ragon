//! The internet front the startup wiring serves (PUBLIC_WEB PW6, PW8; audit row 74): the sign-in of
//! `public_signin` over the node's real accounts service, in front of the LAN router
//! (`public::public_inner`) for a signed-in session only.
//!
//! - `LiveAccounts` is the `public_signin::Accounts` of the node: the password grant, revoke and
//!   password change of the accounts service on loopback (`web_login::Login`, AUTH §5.4). Only the
//!   account this `ragon web` serves (`Server::served_account`) may sign in from the internet:
//!   another account's correct password is refused like a wrong one and its fresh session revoked,
//!   so one person's threads are never served to another (AUTH §16 "own user only").
//! - An account that must change its password (AUTH §9) is refused from the internet like a wrong
//!   password: the grant answers no tokens until the new password is set, which is done on the LAN.
//! - The accounts service has no per-account internet bar (`ragon-admin web public deny`, PW-6) and
//!   no password epoch yet: `standing` is "not barred, epoch 0" for every name, and the grant
//!   decides. Until those exist, a password change on the LAN does not end internet sessions before
//!   their lifetime (the session's access token stops at the primary when its session is revoked).
//! - `SessionAuth` hands the LAN router the session that `public_signin`'s layer verified, with the
//!   node-held access token (PW-29); a request without one never reaches it.

use std::sync::Arc;

use axum::extract::Request;
use futures::future::BoxFuture;
use serde_json::Value;
use serde_json::json;

use crate::public::PublicAuth;
use crate::public::VerifiedSession;
use crate::public_session::Tokens;
use crate::public_signin::Accounts;
use crate::public_signin::Grant;
use crate::public_signin::Granted;
use crate::public_signin::PublicSession;
use crate::public_signin::Service;
use crate::public_signin::Standing;
use crate::server::Server;
use crate::web_login::CLIENT_ID;

/// The node's accounts service as the internet sign-in needs it.
pub struct LiveAccounts {
    server: Arc<Server>,
}

impl LiveAccounts {
    pub fn new(server: Arc<Server>) -> Self {
        Self { server }
    }

    /// The token set of a password grant, or why there is none.
    async fn password_grant(&self, account: &str, password: &str) -> Result<Tokens, Grant> {
        let fields = [("grant_type", "password"), ("username", account), ("password", password), ("client_id", CLIENT_ID)];
        match self.server.login.token(&fields).await {
            Ok((200, body)) => {
                let text = |key: &str| body.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
                match (text("access_token"), text("refresh_token")) {
                    (Some(access), Some(refresh)) => Ok(Tokens { access, refresh }),
                    _ => Err(Grant::Unavailable),
                }
            }
            // A wrong password, an unknown name, a must-change account: not told apart.
            Ok((400 | 401 | 403, _)) => Err(Grant::Denied),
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
}

impl Accounts for LiveAccounts {
    fn standing(&self, account: &str) -> Option<Standing> {
        // No store of internet bars or password epochs exists yet (module doc): the grant decides.
        (!account.is_empty()).then_some(Standing { barred: false, epoch: 0 })
    }

    fn grant<'a>(&'a self, account: &'a str, password: &'a str) -> BoxFuture<'a, Grant> {
        Box::pin(async move {
            let tokens = match self.password_grant(account, password).await {
                Ok(tokens) => tokens,
                Err(grant) => return grant,
            };
            // Only the account this server serves; another's session is ended at once.
            match self.server.verify_served(&tokens.access).await {
                Some(identity) => Grant::Granted(Granted { tokens, role: identity.role, must_change: false }),
                None => {
                    self.revoke_tokens(&tokens).await;
                    Grant::Denied
                }
            }
        })
    }

    fn dummy_grant<'a>(&'a self, _password: &'a str) -> BoxFuture<'a, ()> {
        // The accounts service checks unknown names against its own dummy record; the listener's
        // answer floor (`public_signin::DEFAULT_FLOOR_MS`) evens out the rest.
        Box::pin(async {})
    }

    fn change_password<'a>(&'a self, account: &'a str, old: &'a str, new: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let Ok(tokens) = self.password_grant(account, old).await else { return false };
            let body = json!({ "current": old, "new": new });
            let changed = matches!(
                self.server.login.as_user("POST", "/ragon/v1/users/me/password", &tokens.access, Some(&body)).await,
                Ok((200 | 204, _))
            );
            self.revoke_tokens(&tokens).await;
            changed
        })
    }

    fn revoke<'a>(&'a self, tokens: Tokens) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.revoke_tokens(&tokens).await })
    }
}

/// The verified internet session of a request, for the LAN router (`public::public_inner`).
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
}

/// The sign-in service over `accounts` with the shipped limits, lifetimes and answer floor.
pub fn service(accounts: Arc<dyn Accounts>) -> Result<Arc<Service>, String> {
    Service::new(
        accounts,
        crate::public_limits::Config::default(),
        crate::public_session::Config::default(),
        crate::public_signin::Config::default(),
        crate::public_signin::system_clock(),
        Arc::new(crate::public_signin::SystemTiming::new()),
    )
}

/// What the startup wiring serves on TLS: the sign-in in front of the LAN router of `server`. Err
/// when the server has no accounts service (a Windows node whose forwarder could not start) or the
/// service cannot be built: the wiring then serves `public::deny_router` (fail closed).
pub fn front(server: Arc<Server>) -> Result<crate::public_wiring::Front, String> {
    if server.config.accounts_addr.is_empty() {
        return Err("the accounts service is off on this node".into());
    }
    let service = service(Arc::new(LiveAccounts::new(server.clone())))?;
    let app = crate::public::public_inner(server, Arc::new(SessionAuth::new(service.clone())));
    Ok(crate::public_wiring::Front::signin(service, app))
}
