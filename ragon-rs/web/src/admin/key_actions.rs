//! The three key actions, `admin.key.mint`, `admin.key.list` and `admin.key.revoke` (row A17), run on
//! the primary itself: the accounts service makes and revokes the key, the [`super::Keys`] store keeps
//! the rules bound to it. The key is shown once, in the answer to the mint; the store holds only its hash.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::http::header;
use serde_json::Value;
use serde_json::json;

use super::Caller;
use super::MintError;
use super::RunAnswer;
use crate::server::Server;
use crate::server::header_str;
use crate::web_login;

fn failed(reason: &str) -> RunAnswer {
    RunAnswer::Failed { reason: reason.to_string() }
}

/// Runs one of the three actions for the signed-in admin.
pub async fn run(server: &Arc<Server>, caller: &Caller, headers: &HeaderMap, action: &str, inputs: &Value) -> RunAnswer {
    // A key never runs these (`noKey`), and with accounts off there is no key to make.
    let Some(token) = web_login::bearer(header_str(headers, header::AUTHORIZATION)).filter(|_| !caller.owner && caller.key.is_none()) else {
        return failed("Admin API keys need a signed-in admin account.");
    };
    let parts = server.admin.parts();
    match action {
        "admin.key.list" => {
            let keys: Vec<Value> = parts.keys.list(&caller.user_id).iter().map(|record| record.shown()).collect();
            RunAnswer::Done { result: json!({ "ok": true, "keys": keys }) }
        }
        "admin.key.mint" => {
            let name = inputs.get("name").and_then(Value::as_str).unwrap_or_default();
            let expires = inputs.get("expires").and_then(Value::as_str).unwrap_or_default();
            let actions: Vec<String> = inputs.get("actions").and_then(Value::as_array).map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let catalogue = &server.policy.admin_actions;
            if let Err(error) = parts.keys.check_mint(catalogue, &caller.user_id, name, &actions, expires) {
                return failed(&mint_error(&error));
            }
            let body = json!({ "name": name });
            let key = match server.login.as_user("POST", "/ragon/v1/users/me/keys", token, Some(&body)).await {
                Ok((200, answer)) => match answer.get("key").and_then(Value::as_str) {
                    Some(key) => key.to_string(),
                    None => return failed("The accounts service made no key."),
                },
                Ok((409, _)) => return failed("You already have a key of that name."),
                _ => return failed("The accounts service did not make the key."),
            };
            match parts.keys.record(catalogue, &caller.user_id, &caller.username, name, &crate::auth::sha256_hex(&key), &actions, expires) {
                Ok(record) => RunAnswer::Done { result: json!({ "ok": true, "name": record.name, "key": key, "actions": record.actions, "expires": record.expires }) },
                Err(error) => {
                    // No rules, no key: the accounts key goes again.
                    let _ = server.login.as_user("DELETE", &format!("/ragon/v1/users/me/keys/{name}"), token, None).await;
                    failed(&mint_error(&error))
                }
            }
        }
        "admin.key.revoke" => {
            let name = inputs.get("key").and_then(Value::as_str).unwrap_or_default();
            // The rules first: whatever the accounts service says next, the key no longer passes.
            match parts.keys.revoke(&caller.user_id, name) {
                Ok(true) => {}
                Ok(false) => return failed("No admin key of that name."),
                Err(error) => return failed(&format!("The key's rules could not be removed: {error}")),
            }
            match server.login.as_user("DELETE", &format!("/ragon/v1/users/me/keys/{name}"), token, None).await {
                Ok((200 | 404, _)) => RunAnswer::Done { result: json!({ "ok": true }) },
                _ => failed("The accounts service did not revoke the key; its rules are gone."),
            }
        }
        _ => failed("Not an admin key action."),
    }
}

fn mint_error(error: &MintError) -> String {
    match error {
        MintError::Name => "A key name is lower-case letters, digits and '-', up to 63.".to_string(),
        MintError::Taken => "A live key of that name exists.".to_string(),
        MintError::Actions(_) => "The set holds no action, or one the catalogue does not know.".to_string(),
        MintError::Forbidden(_) => "The set holds an action an API key may never run.".to_string(),
        MintError::Expiry => "The expiry is a duration of at most 90 days.".to_string(),
        MintError::Full => "Too many keys.".to_string(),
        MintError::Write(_) => "The key's rules could not be written, so no key was made.".to_string(),
    }
}
