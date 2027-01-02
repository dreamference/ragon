//! The app-server request `account/ragon/signIn` (specs/DREAMFERENCE_AUTH.md §5.8): the password
//! grant or the account creation at the issuer, the entry written into the active primary's slot
//! of `auth.json`, and the answer the desktop app shows. The handler in the app-server (patch
//! 0042) makes one call into [`sign_in`], reloads its `AuthManager` and sends `account/updated`.

use std::path::Path;

use super::commands::{HTTPS_ONLY_MARK, PASSWORD_CHANGE_LINE, TokenRefusal, connect, paused_line};
use super::strings::{self, Key};

/// JSON-RPC code: the username or password was wrong.
pub const WRONG_CREDENTIALS: i64 = -32001;
/// JSON-RPC code: the name is taken or invalid (`create` only).
pub const NAME_TAKEN: i64 = -32002;
/// JSON-RPC code: the accounts server could not be reached.
pub const UNREACHABLE: i64 = -32003;
/// JSON-RPC code: the node refused the request with an explanation.
pub const REFUSED_IN_WORDS: i64 = -32004;
/// JSON-RPC code: the node accepted the current password and requires a replacement.
pub const PASSWORD_CHANGE_REQUIRED: i64 = -32005;
/// JSON-RPC code: not accepted, and sign-in is paused for the seconds the message names. It does
/// not say whether the password was right.
pub const SIGN_IN_PAUSED: i64 = -32006;

/// A refusal, with the code the app-server sends and the screen's own text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// One of the codes above.
    pub code: i64,
    /// The text the screens show.
    pub message: String,
}

/// Who is signed in after a success.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    /// The username as the primary recorded it.
    pub username: String,
    /// `admin` or `user`.
    pub role: String,
    /// Always false here: a grant succeeds only after any required replacement (§5.4).
    pub must_change_password: bool,
    /// The gate this app-server used for the sign-in.
    pub issuer: String,
    /// The gate's verified node id, when this connection could establish it.
    pub node_id: Option<String>,
}

/// The issuer this process talks to: the variable the launcher sets for Codex, else `RAGON_ISSUER`.
pub fn issuer() -> Option<String> {
    [super::ISSUER_ENV, "RAGON_ISSUER"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .find(|value| !value.is_empty())
}

fn refusal(code: i64, message: impl Into<String>) -> Refusal {
    Refusal { code, message: message.into() }
}

/// Signs in (`create` false) or creates the account (`create` true), username and password as
/// typed, and stores the entry.
///
/// # Errors
/// A [`Refusal`] with the code the app-server answers with.
pub async fn sign_in(codex_home: &Path, create: bool, username: &str, password: &str) -> Result<SignedIn, Refusal> {
    sign_in_with_replacement(codex_home, create, username, password, None).await
}

/// Runs the account grant, passing a replacement password when the node requires one.
///
/// # Errors
/// A [`Refusal`] with the code the app-server answers with.
pub async fn sign_in_with_replacement(
    codex_home: &Path, create: bool, username: &str, password: &str, new_password: Option<&str>,
) -> Result<SignedIn, Refusal> {
    // A run with a key of its own signs nobody in and leaves the stored sign-in alone.
    match super::prove::environment_key() {
        Ok(None) => {}
        Ok(Some(_)) => return Err(refusal(REFUSED_IN_WORDS, strings::t(Key::EnvironmentKeySet))),
        Err(error) => return Err(refusal(REFUSED_IN_WORDS, format!("{error:#}"))),
    }
    let Some(gate) = issuer() else { return Err(refusal(UNREACHABLE, "No accounts server is set.")) };
    let primary = connect(&gate, codex_home).await.map_err(|error| refusal(UNREACHABLE, format!("{error:#}")))?;
    submit(&primary, create, username, password, new_password).await
}

pub(super) async fn submit(primary: &super::commands::Primary, create: bool, username: &str, password: &str, new_password: Option<&str>) -> Result<SignedIn, Refusal> {
    if !primary.setup().await.is_some_and(|setup| setup.password_login) {
        return Err(refusal(UNREACHABLE, "Password sign-in is unavailable on this connection."));
    }
    let done = if create {
        primary.create_account_for(username, password, true).await.map(|result| result.map_err(TokenRefusal::Other))
    } else {
        primary.password_sign_in(username, password, true, new_password).await
    };
    match done {
        Err(error) => Err(refusal(UNREACHABLE, format!("{error:#}"))),
        Ok(Err(TokenRefusal::RefusedInWords(text) | TokenRefusal::NotStored(text))) => Err(refusal(REFUSED_IN_WORDS, text)),
        Ok(Err(TokenRefusal::Other(text))) if text.contains(" answered ") => Err(refusal(UNREACHABLE, text)),
        Ok(Err(TokenRefusal::Other(text))) if create && text == strings::fmt(Key::OtherAccount, &[&primary.primary_name()]) => Err(refusal(REFUSED_IN_WORDS, text)),
        Ok(Err(TokenRefusal::Other(text))) if text == PASSWORD_CHANGE_LINE || text.contains(HTTPS_ONLY_MARK) => Err(refusal(REFUSED_IN_WORDS, text)),
        Ok(Err(TokenRefusal::Other(text))) if create && (text.starts_with("That username") || text.starts_with("Usernames are")) => Err(refusal(NAME_TAKEN, text)),
        Ok(Err(TokenRefusal::Other(text))) if !create && new_password.is_some() => Err(refusal(REFUSED_IN_WORDS, text)),
        Ok(Err(TokenRefusal::Other(text))) => Err(refusal(WRONG_CREDENTIALS, text)),
        Ok(Err(TokenRefusal::WrongCredentials)) => Err(refusal(WRONG_CREDENTIALS, "Wrong username or password.")),
        Ok(Err(TokenRefusal::Paused(seconds))) => Err(refusal(SIGN_IN_PAUSED, paused_line(seconds))),
        Ok(Err(TokenRefusal::PasswordChangeRequired)) => {
            Err(refusal(PASSWORD_CHANGE_REQUIRED, "Choose a new password to sign in."))
        }
        Ok(Ok(())) => {
            let (username, role) = primary.identity().unwrap_or_else(|| (username.to_string(), "user".to_string()));
            Ok(SignedIn { username, role, must_change_password: false, issuer: primary.gate.clone(), node_id: primary.verified_node_id.clone() })
        }
    }
}
