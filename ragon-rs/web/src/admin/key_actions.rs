//! The three key actions, `admin.key.mint`, `admin.key.list` and `admin.key.revoke` (row A17), run on
//! the primary itself: the accounts service makes and revokes the key, the [`super::Keys`] store keeps
//! the rules bound to it. The key is shown once, in the answer to the mint; the store holds only its hash.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::http::header;
use serde_json::Value;
use serde_json::json;

use super::Caller;
use super::KeyRecord;
use super::MintError;
use super::RunAnswer;
use crate::server::Server;
use crate::server::header_str;
use crate::web_login;

const ADMIN_KEYS: &str = "/internal/admin/keys";

async fn live_rules(server: &Server, caller: &Caller, token: &str) -> Option<Vec<KeyRecord>> {
    let parts = server.admin.parts();
    // Take the snapshot before the request so another mint's new rules cannot be pruned.
    let mut keys = parts.keys.list(&caller.user_id);
    let (200, body) = server.login.as_user("GET", ADMIN_KEYS, token, None).await.ok()? else {
        return None;
    };
    let hashes: Vec<&str> = body.get("hashes")?.as_array()?.iter().map(Value::as_str).collect::<Option<_>>()?;
    keys.retain(|record| {
        let live = hashes.contains(&record.key_hash.as_str());
        if !live {
            parts.keys.forget_hash(&record.key_hash);
        }
        live
    });
    Some(keys)
}

async fn revoke(server: &Server, token: &str, hash: &str) -> bool {
    let body = json!({ "hash": hash });
    matches!(server.login.as_user("DELETE", ADMIN_KEYS, token, Some(&body)).await, Ok((200 | 404, _)))
}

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
            let Some(keys) = live_rules(server, caller, token).await else {
                return failed("The accounts service did not list the admin keys.");
            };
            let keys: Vec<Value> = keys.iter().map(KeyRecord::shown).collect();
            RunAnswer::Done { result: json!({ "ok": true, "keys": keys, "fields": { "keys": keys } }) }
        }
        "admin.key.mint" => {
            let name = inputs.get("name").and_then(Value::as_str).unwrap_or_default();
            let expires = inputs.get("expires").and_then(Value::as_str).unwrap_or_default();
            let scope = match inputs.get("scope").map(|v| serde_json::from_value(v.clone())).transpose() {
                Ok(scope) => scope,
                Err(_) => return failed("Unknown Admin key scope."),
            };
            let actions: Vec<String> = inputs.get("actions").and_then(Value::as_array).map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_string)).collect()).unwrap_or_default();
            let catalogue = &server.policy.admin_actions;
            if live_rules(server, caller, token).await.is_none() {
                return failed("The accounts service did not list the admin keys.");
            }
            let life = match parts.keys.check_mint(catalogue, &caller.user_id, name, &actions, expires, scope) {
                Ok(life) => life,
                Err(error) => return failed(&mint_error(&error)),
            };
            let body = json!({ "name": name, "life": life });
            let key = match server.login.as_user("POST", ADMIN_KEYS, token, Some(&body)).await {
                Ok((200, answer)) => match answer.get("key").and_then(Value::as_str) {
                    Some(key) => key.to_string(),
                    None => return failed("The accounts service made no key."),
                },
                _ => return failed("The accounts service did not make the key."),
            };
            let hash = crate::auth::sha256_hex(&key);
            match parts.keys.record(catalogue, &caller.user_id, &caller.username, name, &hash, &actions, expires, scope) {
                Ok(record) => RunAnswer::Done { result: json!({ "ok": true, "name": record.name, "once": { "key": key }, "actions": record.actions, "scope": record.scope, "expires": record.expires }) },
                Err(error) => {
                    // No rules, no key: the accounts key goes again.
                    revoke(server, token, &hash).await;
                    failed(&mint_error(&error))
                }
            }
        }
        "admin.key.revoke" => {
            let name = inputs.get("key").and_then(Value::as_str).unwrap_or_default();
            let Some(record) = parts.keys.list(&caller.user_id).into_iter().find(|record| record.name == name) else {
                return failed("No admin key of that name.");
            };
            if !revoke(server, token, &record.key_hash).await {
                return failed("The accounts service did not revoke the admin key.");
            }
            match parts.keys.revoke(&caller.user_id, name, &record.key_hash) {
                Ok(_) => RunAnswer::Done { result: json!({ "ok": true }) },
                Err(error) => failed(&format!("The revoked key's rules could not be removed: {error}")),
            }
        }
        _ => failed("Not an admin key action."),
    }
}

pub(super) async fn live_for_caller(
    server: &Server,
    caller: &Caller,
    headers: &HeaderMap,
) -> Option<Vec<KeyRecord>> {
    let token = web_login::bearer(header_str(headers, header::AUTHORIZATION))
        .filter(|_| !caller.owner && caller.key.is_none())?;
    live_rules(server, caller, token).await
}

pub(super) async fn inventory_for_admin(
    server: &Server,
    caller: &Caller,
    headers: &HeaderMap,
) -> (Vec<Value>, bool) {
    if caller.owner {
        return (Vec::new(), false);
    }
    if caller.key.is_some() {
        // `admin.key.list` carries `noKey: true`; an Admin API key never reads admin key rules.
        return (Vec::new(), true);
    }
    let _ = live_for_caller(server, caller, headers).await;
    let catalogue = &server.policy.admin_actions;
    let valid_key_name = |name: &str| {
        !name.is_empty()
            && name.len() <= 63
            && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let valid_ident = |text: &str, max: usize| {
        !text.is_empty()
            && text.len() <= max
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let mut records = server.admin.parts().keys.list_all();
    records.sort_by(|a, b| a.username.cmp(&b.username).then(a.name.cmp(&b.name)));
    let mut out = Vec::with_capacity(records.len());
    for record in records {
        if !valid_key_name(&record.name) {
            continue;
        }
        let username = if valid_ident(&record.username, 32) {
            record.username.clone()
        } else {
            String::new()
        };
        let account_id = if valid_ident(&record.user_id, 64) {
            record.user_id.clone()
        } else {
            String::new()
        };
        let actions: Vec<String> = record
            .actions
            .iter()
            .filter(|act| catalogue.actions().contains_key(act.as_str()))
            .cloned()
            .collect();
        out.push(json!({
            "id": format!("{account_id}:{}", record.name),
            "key": record.name,
            "name": record.name,
            "accountId": account_id,
            "username": username,
            "actions": actions,
            "scope": record.display_scope(),
            "legacy": record.scope.is_none(),
            "created": record.created,
            "expires": record.expires,
            "lastUse": record.last_use,
            "status": "active",
            "revocable": !account_id.is_empty() && record.user_id == caller.user_id,
        }));
    }
    (out, false)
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

#[cfg(test)]
mod mint_error_tests {
    use super::*;

    #[test]
    fn every_mint_error_has_its_own_plain_sentence() {
        let all = [
            MintError::Name,
            MintError::Taken,
            MintError::Actions("x".into()),
            MintError::Forbidden("noKey".into()),
            MintError::Expiry,
            MintError::Full,
            MintError::Write("disk full /secret/path".into()),
        ];
        let messages: Vec<String> = all.iter().map(mint_error).collect();
        let mut unique = messages.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "{messages:?}");
        assert!(messages.iter().all(|m| m.ends_with('.')));
        // The payload of a failure (an action name, an OS error) never reaches the caller.
        assert!(messages.iter().all(|m| !m.contains("noKey") && !m.contains("/secret/path")));
        assert!(mint_error(&MintError::Expiry).contains("90 days"));
        assert!(mint_error(&MintError::Write(String::new())).contains("no key was made"));
    }
}
