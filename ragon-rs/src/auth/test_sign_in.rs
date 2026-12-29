//! A signed-in home for tests: the record, its credential and the authorities that a sign-in leaves.

use super::{pin, store};
use base64::Engine as _;
use serde_json::{Value, json};
use std::path::Path;

/// The entry of an account of the primary `id`, whose bearer is `access`.
pub(crate) fn account_entry(id: &str, access: &str, refresh: &str) -> Value {
    let claims = json!({
        "sub": "test-user",
        "https://ragon.dev/auth": {"org": id},
        "https://api.openai.com/auth": {"chatgpt_account_id": "test-account"},
    });
    let part = |value: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string());
    super::token_entry(&format!("{}.{}.sig", part(&json!({"alg": "none"})), part(&claims)), access, refresh)
}

/// Binds `home` to the primary `id` under the authority `pem`, with `entry` as its credential.
pub(crate) fn sign_in(home: &Path, id: &str, pem: &str, entry: Option<&Value>) {
    let previous = store::primary(home).unwrap();
    let next = store::Primary {
        primary_id: id.into(),
        primary_name: id.into(),
        authority_sha256: pin::fingerprint(pem),
        machine_sha256: None,
        kind: None,
        generation: None,
        key_mark: None,
    };
    match entry {
        Some(entry) => store::replace(home, previous.as_ref(), next, entry, true),
        None => store::bind(home, previous.as_ref(), next, true),
    }
    .unwrap();
    for file in [home.join("authorities").join(format!("{}.pem", pin::fingerprint(pem))), pin::path(home, id)] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, pem).unwrap();
    }
}
