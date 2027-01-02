//! The launcher's half of the account system (specs/DREAMFERENCE_AUTH.md §5.1, §5.7, §6, §11, §15).
//!
//! At every start, once the node is resolved, [`start`] asks the node's gate who it is
//! (`/ragon/v1/info`), checks it against the primary this user signed in to (`primary.json`) and
//! sets the environment every Codex process inherits. Everything here degrades to
//! a no-op against a node that has no gate yet (plain HTTP, no `/ragon/v1/info`): such a node is
//! served as before.

pub mod commands;
pub mod local;
pub mod pin;
pub mod prove;
pub mod screen;
pub mod signin_rpc;
pub mod slash;
pub mod strings;
#[cfg(test)]
pub(crate) mod test_sign_in;
pub use ragon_primary_store as store;

pub use local::{NOT_SIGNED_IN, bearer, bearer_from_text, child_env, ragon_home};

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use ragon_remote_node::primary_trust::{self, Trust};

/// Where Codex's device and password logins go.
pub const ISSUER_ENV: &str = "CODEX_APP_SERVER_LOGIN_ISSUER";
/// The refresh URL (`<gate>/oauth/token`).
pub const REFRESH_ENV: &str = "CODEX_REFRESH_TOKEN_URL_OVERRIDE";
/// The revoke URL (`<gate>/oauth/revoke`).
pub const REVOKE_ENV: &str = "CODEX_REVOKE_TOKEN_URL_OVERRIDE";
/// The CA file Codex's HTTP clients trust for the node.
pub const CA_ENV: &str = "CODEX_CA_CERTIFICATE";
/// Codex's own API key variable; it overrides the stored entry.
pub const API_KEY_ENV: &str = "CODEX_API_KEY";
/// Where `codex cloud` sends its task requests (`<gate>/backend-api`), never the vendor's default.
/// Codex loads saved credentials only for the vendor's own hosts on port 443
/// (`cloud-tasks/src/util.rs`), so with the gate here the account token never leaves the node.
pub const CLOUD_TASKS_ENV: &str = "CODEX_CLOUD_TASKS_BASE_URL";
/// The host of the HTTPS gate whose CA is pinned: the one primary Codex's remote control may reach
/// besides the vendor's hosts and loopback (patch 0007; REMOTE_SESSIONS §7.4, D3). Never set for a
/// plain `http` gate, so plain http to another machine stays refused.
pub const PRIMARY_HOST_ENV: &str = "RAGON_PRIMARY_HOST";

/// The account id of a token entry: the id token's `chatgpt_account_id` claim, `null` when it has
/// none. Codex refreshes an entry only when its `tokens.account_id` is set (its guarded reload
/// compares it), so every writer of a token entry takes it from here.
pub fn account_id(id_token: &str) -> serde_json::Value {
    screen::claims(id_token)["https://api.openai.com/auth"]["chatgpt_account_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map_or(serde_json::Value::Null, |id| serde_json::Value::String(id.to_string()))
}

/// A token entry of `auth.json`, as Codex's own browser login writes one.
pub fn token_entry(id_token: &str, access_token: &str, refresh_token: &str) -> serde_json::Value {
    serde_json::json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {
            "id_token": id_token,
            "access_token": access_token,
            "refresh_token": refresh_token,
            "account_id": account_id(id_token),
        },
        "last_refresh": chrono::Utc::now().to_rfc3339(),
    })
}

/// Fills a token entry's missing `account_id` from its id token (entries written by 0.9.9-rc.1 to
/// rc.3 have `null`); whether it changed.
pub fn fill_account_id(entry: &mut serde_json::Value) -> bool {
    let Some(tokens) = entry.get_mut("tokens").and_then(serde_json::Value::as_object_mut) else { return false };
    if tokens.get("account_id").and_then(serde_json::Value::as_str).is_some_and(|id| !id.is_empty()) {
        return false;
    }
    let id = account_id(tokens.get("id_token").and_then(serde_json::Value::as_str).unwrap_or_default());
    if id.is_null() {
        return false;
    }
    tokens.insert("account_id".into(), id);
    true
}

/// What `GET /ragon/v1/info` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Info {
    /// The node's own id: the folder name of its pinned CA.
    pub node_id: String,
    /// The node's display name.
    pub node_name: String,
    /// The primary's id: the key of the `auth.json` entry.
    pub primary_id: String,
    /// The primary's display name.
    pub primary_name: String,
    /// Whether the gate advertises an accounts service (`"accounts": true`; 0.9.9 or later).
    pub accounts: bool,
    /// On a node of a cluster, the id of the primary it follows (0.9.12 or later).
    pub follows: Option<String>,
}

/// Who answers at an address, before anything else is sent there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub node_id: String,
    pub name: String,
    /// The primary it follows, when it is a node of a cluster.
    pub follows: Option<String>,
    /// Whether it says that it is the primary of its own accounts.
    pub own_primary: bool,
    /// Whether it has accounts ([`Info::accounts`]).
    pub accounts: bool,
}

/// What a machine says when it is asked who it is ([`ask_who`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Holder(Holder),
    /// It has no such document, or one without an id: an older node, or another program's server.
    NoId,
    /// It would not say. Ragon's own gate gives the document to everybody.
    Refused,
    /// It does not answer, or it was not asked.
    Silent,
}

/// The [`Holder`] at `host` when it says who it is ([`ask_who`]).
pub async fn who_answers(host: &str, codex_home: &Path) -> Option<Holder> {
    match ask_who(host, codex_home).await {
        Answer::Holder(holder) => Some(holder),
        Answer::NoId | Answer::Refused | Answer::Silent => None,
    }
}

/// Asks the machine at `host` who it is (`/ragon/v1/info`; over TLS not verified yet, else plain, as
/// the document is public): only to turn away from a machine, never to trust one. An address on the
/// VPN, or the overlay name of the remembered node, is not asked: a node proves itself there instead
/// ([`prove_overlay`]).
pub async fn ask_who(host: &str, codex_home: &Path) -> Answer {
    let host = host.trim().trim_end_matches('/');
    let remembered = ragon_node_locator::remembered_at(&codex_home.join(ragon_node_locator::NODE_FILE));
    if crate::proxy::parsed_host(host).is_some_and(|name| ragon_node_locator::is_overlay_name(&name, remembered.as_ref())) {
        return Answer::Silent;
    }
    let Ok(route) = crate::destination::require_direct(host, codex_home) else { return Answer::Silent };
    let client = route
        .apply(reqwest::Client::builder())
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(1))
        .timeout(Duration::from_secs(3))
        .build();
    let Ok(client) = client else { return Answer::Silent };
    let mut answer = Answer::Silent;
    let door = ragon_node_locator::door_of(host).map(|door| ragon_node_locator::info_urls(&door)).unwrap_or_default();
    let urls = ragon_node_locator::info_urls(host).into_iter().map(|url| (url, false));
    for (url, at_door) in urls.chain(door.into_iter().map(|url| (url, true))) {
        // The door speaks for a model port that is closed to the network, never against one that answers.
        if at_door && answer != Answer::Silent {
            break;
        }
        let Ok(response) = client.get(url).send().await else { continue };
        let status = response.status();
        if !status.is_success() {
            // A server with TLS may answer the plain request with an error of its own: its first word counts.
            if answer == Answer::Silent {
                answer = if status == reqwest::StatusCode::NOT_FOUND { Answer::NoId } else { Answer::Refused };
            }
            continue;
        }
        let Some(text) = document_text(response).await else { continue };
        let Some(info) = parse_info(&text) else {
            answer = Answer::NoId;
            continue;
        };
        let own_primary = serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|json| json["primary_id"] == info.node_id.as_str());
        return Answer::Holder(Holder { node_id: info.node_id, name: info.node_name, follows: info.follows, own_primary, accounts: info.accounts });
    }
    answer
}

/// Reads the info document; `None` when it is not one (an older node answers something else).
pub fn parse_info(text: &str) -> Option<Info> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let field = |key: &str| json.get(key).and_then(serde_json::Value::as_str).filter(|v| !v.is_empty());
    let node_id = field("node_id")?;
    let primary_id = field("primary_id").unwrap_or(node_id);
    Some(Info {
        node_id: node_id.to_string(),
        node_name: field("node_name").or_else(|| field("name")).unwrap_or(node_id).to_string(),
        primary_id: primary_id.to_string(),
        primary_name: field("primary_name").unwrap_or(primary_id).to_string(),
        accounts: json.get("accounts").is_some_and(|v| v.as_bool().unwrap_or(!v.is_null())),
        follows: ragon_node_locator::followed(node_id, field("primary_id"), json.get("follows").map(|said| said.as_str().unwrap_or_default())).map(str::to_string),
    })
}

/// What `GET /ragon/v1/setup` says (§8.6): whether the node still has no account, and whether
/// this caller is on the node itself and so may make the first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    /// The node has no account yet.
    pub open: bool,
    /// The caller is on the node (the gate saw a local peer).
    pub local: bool,
    /// The accounts service allows passwords on this connection.
    pub password_login: bool,
    /// Company sign-in can be started here (the mode is on and the provider is set up).
    pub company: bool,
    /// A password account can be created from this connection.
    pub create_account: bool,
}

/// Reads the setup document; `None` when it is not one (an older node has no such route).
pub fn parse_setup(text: &str) -> Option<Setup> {
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    let open = json.get("setup")?.as_bool()?;
    let flag = |name: &str| json.get(name).and_then(serde_json::Value::as_bool).unwrap_or(false);
    let local = flag("local");
    Some(Setup {
        open,
        local,
        company: flag("company"),
        password_login: json.get("password_login").and_then(serde_json::Value::as_bool).unwrap_or(local),
        create_account: json.get("create_account").and_then(serde_json::Value::as_bool).unwrap_or(!open || local),
    })
}

/// What an interactive start does on a node with accounts (§8.6): `Create` opens the sign-in
/// screen at the first account's form, `Elsewhere` says where that account is made and runs
/// without sign-in, `SignIn` is the usual screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstRun {
    SignIn,
    Create,
    Elsewhere,
}

/// The decision of [`FirstRun`]: only an interactive start asks, so unattended callers (`exec`,
/// Night Shift, SWE-bench, CI) behave as before whatever the node says.
pub fn first_run(interactive: bool, setup: Option<&Setup>) -> FirstRun {
    match setup {
        Some(setup) if interactive && setup.open => {
            if setup.local {
                FirstRun::Create
            } else {
                FirstRun::Elsewhere
            }
        }
        _ => FirstRun::SignIn,
    }
}

/// The provider's display name: the gate's host name, without scheme or port.
pub fn node_label(gate: &str) -> String {
    let rest = gate.split_once("://").map_or(gate, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = if host.starts_with('[') { host.split(']').next().map_or(host, |h| &h[1..]) } else { host.split(':').next().unwrap_or(host) };
    if host.is_empty() { crate::PROVIDER.to_string() } else { host.to_string() }
}

/// The key Codex gets as `CODEX_API_KEY`: `RAGON_API_KEY`, else `OPENAI_API_KEY`; an empty value
/// counts as unset.
pub fn api_key(ragon: Option<&str>, openai: Option<&str>) -> Option<String> {
    [ragon, openai].into_iter().flatten().map(str::trim).find(|key| !key.is_empty()).map(str::to_string)
}

/// The `User-Agent` suffix Codex appends to its own: `ragon/<version>`.
pub fn user_agent_suffix() -> String {
    format!("ragon/{}", env!("CARGO_PKG_VERSION"))
}

/// The environment every Codex process gets for this node, as name and value.
pub fn codex_env(gate: &str, ca: Option<&Path>, ragon_key: Option<&str>, openai_key: Option<&str>) -> Vec<(&'static str, String)> {
    // An any-address gate (`0.0.0.0`, `::`) is written as loopback, as in the config file.
    let gate = crate::reachable_gate(gate);
    let gate = gate.trim_end_matches('/');
    let mut env = vec![
        (ISSUER_ENV, gate.to_string()),
        (REFRESH_ENV, format!("{gate}/oauth/token")),
        (REVOKE_ENV, format!("{gate}/oauth/revoke")),
        (CLOUD_TASKS_ENV, format!("{gate}/backend-api")),
    ];
    if let Some(ca) = ca {
        env.push((CA_ENV, ca.to_string_lossy().into_owned()));
        // Parsed as Codex parses its `chatgpt_base_url`, so the two hosts compare equal (IPv6 in brackets).
        if let Some(host) = reqwest::Url::parse(gate).ok().filter(|url| url.scheme() == "https").and_then(|url| url.host_str().map(str::to_string)) {
            env.push((PRIMARY_HOST_ENV, host));
        }
    }
    if let Some(key) = api_key(ragon_key, openai_key) {
        env.push((API_KEY_ENV, key));
    }
    env
}

/// The pinned CA's path when the gate is HTTPS and its CA is pinned; used by the tests as the
/// decision point of [`start`].
pub fn wants_pin(gate: &str) -> bool {
    gate.starts_with("https://")
}

/// The client that asks a gate its public questions: bound to the proven overlay node (pin only, its
/// addresses) when the gate is at the overlay name, else lenient about the certificate when the gate is
/// HTTPS, as the first contact needs.
fn gate_client(gate: &str) -> anyhow::Result<reqwest::Client> {
    let home = ragon_node_locator::codex_home().context("missing client home")?;
    let route = crate::destination::require_direct(gate, &home)?;
    if crate::proxy::overlay_binding().is_some_and(|bound| bound.covers(gate)) {
        return Ok(crate::proxy::direct_client(start_timeout(gate))?);
    }
    Ok(route.apply(reqwest::Client::builder()).no_proxy().danger_accept_invalid_certs(wants_pin(gate)).redirect(reqwest::redirect::Policy::none()).timeout(start_timeout(gate)).build()?)
}

/// The most a gate's document (its info, setup or CA) may be: each is a few KiB.
const DOCUMENT_MAX: usize = 1 << 20;

/// The body of `response`, counted as it arrives; `None` when it crosses `max` bytes, and nothing
/// after that is read or kept. A length header is not trusted, and a chunked answer has none.
pub(crate) async fn read_capped(mut response: reqwest::Response, max: usize) -> reqwest::Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    while let Some(piece) = response.chunk().await? {
        if piece.len() > max - body.len() {
            return Ok(None);
        }
        body.extend_from_slice(&piece);
    }
    Ok(Some(body))
}

/// The text of a gate's document; `None` when it breaks off or is larger than [`DOCUMENT_MAX`].
async fn document_text(response: reqwest::Response) -> Option<String> {
    let body = read_capped(response, DOCUMENT_MAX).await.ok().flatten()?;
    Some(String::from_utf8_lossy(&body).into_owned())
}

async fn fetch(client: &reqwest::Client, url: &str) -> Option<String> {
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    document_text(response).await
}

/// [`fetch`] over a client that checks the certificate ([`crate::proxy::trusting`]): a machine that turned
/// out to be another than the primary meant is an error, so no caller takes it for one that is silent and
/// goes on over a weaker way.
///
/// # Errors
/// [`primary_trust::check`] refused it. Nothing was sent to it.
async fn fetch_proven(client: &reqwest::Client, url: &str) -> anyhow::Result<Option<String>> {
    match client.get(url).send().await {
        Ok(response) if response.status().is_success() => Ok(document_text(response).await),
        Ok(_) => Ok(None),
        Err(error) => match primary_trust::refusal(&error) {
            Some(why) => bail!(
                "{} answers, but {why}. No password or key was sent to it. It may be a former primary; ask the \
                 person who runs the primary.",
                node_label(url)
            ),
            None => Ok(None),
        },
    }
}

/// The gate's info document (`<gate>/ragon/v1/info`) over `client`; `None` when it does not answer
/// one. With a verifying client (`proxy::direct_client`) the node names itself under its pinned CA.
pub async fn fetch_info(client: &reqwest::Client, gate: &str) -> Option<Info> {
    fetch(client, &format!("{gate}/ragon/v1/info")).await.as_deref().and_then(parse_info)
}

/// Allow slow local DNS during start without extending the deadline for a numeric address.
pub(crate) fn start_timeout(gate: &str) -> Duration {
    if reqwest::Url::parse(gate).is_ok_and(|url| url.domain().is_some()) {
        Duration::from_secs(15)
    } else {
        Duration::from_secs(5)
    }
}

/// The one line printed against a gate with no accounts service (spec §7, §15).
pub fn no_accounts_line(gate: &str) -> String {
    format!("node {} has no accounts yet (0.9.8 or older); running without sign-in", node_label(gate))
}

/// What a gate's info says of accounts, telling "no" from "no answer": `Some(true)` when it
/// advertises an accounts service, `Some(false)` when it answered successfully without one (an info
/// without the field), `None` for every other answer: refused, timed out, any error status (a 4xx
/// such as a proxy's 403 or 404, a 5xx). The chat bridge acts on a definite answer only and fails
/// closed (AUTH §14.1).
pub async fn gate_accounts(gate: &str) -> Option<bool> {
    let gate = gate.trim_end_matches('/');
    let client = gate_client(gate).ok()?;
    let response = client.get(format!("{gate}/ragon/v1/info")).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = document_text(response).await?;
    Some(parse_info(&text).is_some_and(|info| info.accounts))
}

/// What a gate says of accounts for the CLI's own pair command, where an older node's error answer
/// (a 404) is a definite "no accounts": `Some(false)` for any non-5xx error answer that is not the
/// plain-HTTP refusal. The chat bridge must not use this (see [`gate_accounts`]).
pub async fn gate_accounts_lenient(gate: &str) -> Option<bool> {
    let gate = gate.trim_end_matches('/');
    let client = gate_client(gate).ok()?;
    let response = client.get(format!("{gate}/ragon/v1/info")).send().await.ok()?;
    let status = response.status();
    if status.is_server_error() {
        return None;
    }
    let text = document_text(response).await?;
    if !status.is_success() {
        return if https_required(status.as_u16(), &text) { None } else { Some(false) };
    }
    Some(parse_info(&text).is_some_and(|info| info.accounts))
}

/// Whether a gate runs in account mode: its info says it has an accounts service. A 404, a refused
/// connection or an info without the field mean no (a 0.9.8 gate or a plain model server).
pub async fn gate_has_accounts(gate: &str) -> bool {
    plain_accounts(gate).await.0 == PlainAnswer::Accounts
}

/// What a gate reached over plain HTTP says of accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlainAnswer {
    /// Its info advertises an accounts service.
    Accounts,
    /// It refuses plain HTTP from this machine (403 `https_required`, spec §6): a 0.9.9 gate.
    HttpsRequired,
    /// Anything else: a 404 or an info without accounts (0.9.8 or older), no answer.
    NoAccounts,
}

/// Reads a plain gate's answer to `GET /ragon/v1/info`; see [`PlainAnswer`].
pub fn plain_answer(status: u16, body: &str) -> PlainAnswer {
    plain_info(status, body).0
}

fn plain_info(status: u16, body: &str) -> (PlainAnswer, Option<Info>) {
    if https_required(status, body) {
        (PlainAnswer::HttpsRequired, None)
    } else if let Some(info) = (200..300).contains(&status).then(|| parse_info(body)).flatten().filter(|info| info.accounts) {
        (PlainAnswer::Accounts, Some(info))
    } else {
        (PlainAnswer::NoAccounts, None)
    }
}

async fn plain_accounts(gate: &str) -> (PlainAnswer, Option<Info>) {
    let gate = gate.trim_end_matches('/');
    let Ok(client) = gate_client(gate) else {
        return (PlainAnswer::NoAccounts, None);
    };
    let Ok(response) = client.get(format!("{gate}/ragon/v1/info")).send().await else {
        return (PlainAnswer::NoAccounts, None);
    };
    let status = response.status().as_u16();
    plain_info(status, &response.text().await.unwrap_or_default())
}

/// The gate's refusal of a request over plain HTTP from another machine (spec §6): `403` with
/// `{"error": {"code": "https_required", …}}`.
pub fn https_required(status: u16, body: &str) -> bool {
    status == 403
        && serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .is_some_and(|json| json.pointer("/error/code").and_then(serde_json::Value::as_str) == Some("https_required"))
}

/// The line printed when the gate refuses plain HTTP and this session could not move to HTTPS: it
/// runs without sign-in, and says why (instead of [`no_accounts_line`], which would be untrue).
pub fn https_required_line(gate: &str) -> String {
    HTTPS_FALLBACK.get().cloned().unwrap_or_else(|| {
        format!(
            "node {} signs in over https only and this machine reaches it over plain http ({gate}); running without sign-in",
            node_label(gate)
        )
    })
}

/// Why [`secure_gate`] kept a node with accounts on plain HTTP, said once by [`start`].
static HTTPS_FALLBACK: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Why [`secure_gate`] kept a node with accounts on plain HTTP in this process, if it did.
pub fn https_fallback() -> Option<&'static str> {
    HTTPS_FALLBACK.get().map(String::as_str)
}

/// A host label (`dgx-a`): what a node's name must be before `<name>.local` is built from it.
pub fn is_host_label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The HTTPS gate of a node reached at `http_host` (spec §5.1): the same port; the host as it is
/// when it is a name, `<node_name>.local` when it is an address, because the node's certificate
/// names `<name>.local` and its host name, never an address (§6). `None` when `http_host` is not
/// a plain-HTTP URL or the name is not a host label.
pub fn https_gate_for(http_host: &str, node_name: &str) -> Option<String> {
    let url = reqwest::Url::parse(http_host.trim()).ok()?;
    if url.scheme() != "http" {
        return None;
    }
    let port = url.port_or_known_default()?;
    let host = url.host_str()?;
    let is_address = host.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().is_ok();
    let name = if is_address {
        if !is_host_label(node_name) {
            return None;
        }
        format!("{node_name}.local")
    } else {
        host.to_string()
    };
    Some(format!("https://{name}:{port}"))
}

/// What [`secure_gate`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Secured {
    /// Use the host as it is: already HTTPS, on this machine, or a node without accounts.
    AsIs,
    /// The node has accounts: use this HTTPS gate. Its CA is pinned and trusted by this process's
    /// direct clients (`proxy::direct_client`); [`start`] hands it to Codex.
    Https(String),
}

/// After a new pin of the primary's CA (first contact, or again after the node was set up again):
/// on Linux, one line naming `ragon node remote trust-ca` when the system store does not hold
/// exactly that CA, or still holds an older primary's (A11). Only for the primary itself: a
/// secondary's CA is not the one `trust-ca` installs.
pub(crate) fn hint_trust_ca(info: &Info, pem: &Path) {
    if info.node_id != info.primary_id {
        return;
    }
    if let Some(store) = crate::remote_join::system_store()
        && let Some(hint) = crate::remote_join::trust_ca_hint(&store, &info.node_id, pem)
    {
        eprintln!("{hint}");
    }
}

/// What every client does with the certificate a primary presents at `gate` ([`pin::meet`]): it is
/// remembered once the primary is `confirmed`, and one that changed stops with [`pin::Replaced`], which the
/// terminal, the desktop app and the editor extension each turn into their one question. Returns the pin,
/// or the file beside it with the authority shown there, when that was proven at the door before. Before
/// the confirmation nothing is written, and `None` says that nothing is held of it: what it presents may
/// then be trusted for public pages by this process alone.
pub(crate) async fn meet(codex_home: &Path, gate: &str, info: &Info, presented: &str, confirmed: bool) -> anyhow::Result<Option<PathBuf>> {
    let host = node_label(gate);
    of_another_cluster(codex_home, gate, info, presented).await?;
    if !confirmed {
        return match pin::look(codex_home, gate, &host, &info.node_id, presented)? {
            Some(pin::Outcome::Changed) => {
                let former = pin::trusted_at(codex_home, &host)?.filter(|id| *id != info.node_id);
                let cluster = cluster_of(codex_home, gate, info, presented).await;
                Err(pin::Replaced { cluster, ..replaced(host, info, former, presented) }.into())
            }
            Some(pin::Outcome::Known(path)) => {
                let bytes = pin::read_file(&path).map_err(anyhow::Error::msg)?.context("The pinned authority disappeared. Try again.")?;
                if !pin::same(&String::from_utf8_lossy(&bytes), presented) {
                    let door = Door { gate: gate.into(), info: info.clone(), presented: presented.into() };
                    door.confirm_renewal(codex_home).await?;
                }
                pin::refresh_known(codex_home, &info.node_id, &path, presented)?;
                Ok(Some(path))
            }
            Some(pin::Outcome::Pinned(path)) => Ok(Some(path)),
            None => Ok(None),
        };
    }
    if let Some(kept) = pin::meet_beside(codex_home, gate, &host, &info.node_id, presented)? {
        return Ok(Some(kept));
    }
    let former = pin::trusted_at(codex_home, &host)?.filter(|id| *id != info.node_id);
    match pin::meet(codex_home, &host, &info.node_id, presented)? {
        pin::Outcome::Changed => {
            let cluster = cluster_of(codex_home, gate, info, presented).await;
            Err(pin::Replaced { cluster, ..replaced(host, info, former, presented) }.into())
        }
        pin::Outcome::Pinned(path) => {
            pin::import_into_trust_store(presented, &info.node_id);
            hint_trust_ca(info, &path);
            Ok(Some(path))
        }
        pin::Outcome::Known(path) => Ok(Some(path)),
    }
}

/// The authority of the cluster of the machine at `gate`, not its door, whose own is `own`: what its door
/// shows, when the machine proves by its own key that this is its cluster's ([`Door::vouched_by`]). `None`
/// without that proof, or with a door that does not answer. Nothing is written, and only public documents
/// are asked for.
async fn cluster_of(codex_home: &Path, gate: &str, info: &Info, own: &str) -> Option<String> {
    if pin::is_door(gate) {
        return None;
    }
    let door = door_shown(gate, codex_home, &info.node_name).await?;
    let proven = door.info.node_id == info.node_id && !pin::same(&door.presented, own) && door.vouched_by(own).await;
    proven.then_some(door.presented)
}

/// Asks the door when nothing held says that the machine at `gate` and the other primary trusted at its
/// name are of one cluster (tracker #2559). Without an answer there they are two clusters of one name.
///
/// # Errors
/// They are of one: the question of [`meet`] ([`pin::Replaced`]). Or the store cannot be read.
async fn of_another_cluster(codex_home: &Path, gate: &str, info: &Info, own: &str) -> anyhow::Result<()> {
    let host = node_label(gate);
    if !pin::seems_another_cluster(codex_home, &host, &info.node_id, own)? {
        return Ok(());
    }
    let Some(cluster) = cluster_of(codex_home, gate, info, own).await else { return Ok(()) };
    if pin::is_known_at(codex_home, &host, &cluster)? {
        let former = pin::trusted_at(codex_home, &host)?;
        return Err(pin::Replaced { cluster: Some(cluster), ..replaced(host, info, former, own) }.into());
    }
    Ok(())
}

/// A primary whose authority cannot be asked for now is known by the one held for it, if any: not when it
/// took another one's place at its name, which is the question of [`meet`] all the same.
///
/// # Errors
/// That question ([`pin::Replaced`]), or the store cannot be read.
async fn not_shown(codex_home: &Path, gate: &str, info: &Info) -> anyhow::Result<()> {
    let file = pin::path_at(codex_home, &info.node_id, gate);
    let held = pin::read_file(&file).map_err(|why| anyhow::anyhow!("{}: {why}", file.display()))?;
    let Some(held) = held.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()) else { return Ok(()) };
    let host = node_label(gate);
    let former = pin::trusted_at(codex_home, &host)?;
    if pin::replaces(codex_home, former.as_deref(), &info.node_id, &held)? {
        return Err(replaced(host, info, former, &held).into());
    }
    of_another_cluster(codex_home, gate, info, &held).await
}

/// Whether [`meet`] would ask the user about `presented` as an authority that is new at this name. Another
/// node of the authority known there is a question of [`meet`] only once it proved its id. Nothing is written.
fn is_question(codex_home: &Path, gate: &str, info: &Info, presented: &str) -> anyhow::Result<bool> {
    if pin::known_beside(codex_home, gate, &info.node_id, presented)?.is_some() {
        return Ok(false);
    }
    match pin::held(codex_home, &info.node_id)? {
        Some(held) => Ok(!pin::same_authority(&held, presented)),
        None => {
            let host = node_label(gate);
            Ok(pin::replaces(codex_home, pin::trusted_at(codex_home, &host)?.as_deref(), &info.node_id, presented)? && !pin::is_known_at(codex_home, &host, presented)?)
        }
    }
}

fn replaced(host: String, info: &Info, former: Option<String>, presented: &str) -> pin::Replaced {
    pin::Replaced { host, node_id: info.node_id.clone(), node_name: info.node_name.clone(), former, presented: presented.to_string(), cluster: None }
}

/// The user trusts the primary that replaced another: its certificate is pinned, this user's trust
/// store gets it, and a remembered node that was the old one is the new one from now on.
///
/// # Errors
/// The store cannot be written.
pub fn trust_replaced(codex_home: &Path, replaced: &pin::Replaced) -> anyhow::Result<()> {
    replaced.trust(codex_home)?;
    pin::import_into_trust_store(&replaced.presented, &replaced.node_id);
    if let Some(cluster) = &replaced.cluster {
        pin::import_into_trust_store(cluster, &format!("{}-door", replaced.node_id));
    }
    if let Some(former) = &replaced.former {
        crate::node::follow_replaced(codex_home, former, &replaced.node_id, &replaced.node_name)?;
    }
    Ok(())
}

/// After a node's id, the name that the cluster's authority puts in that one machine's certificate
/// (`NODE_SUFFIX` in dreamference/node/cluster_tls.py).
const NODE_SUFFIX: &str = ".node.ragon.internal";

/// A primary met at its door ([`ragon_node_locator::door_of`]): the name it was reached by under the
/// authority it presents, and under no other. Whether it is the one paired is for [`Door::pinned`].
pub(crate) struct Door {
    pub(crate) gate: String,
    pub(crate) info: Info,
    presented: String,
}

impl Door {
    /// Verify the primary's name at the door and the machine's independent confirmation of the door.
    async fn attested_machine(&self, primary_id: &str) -> anyhow::Result<String> {
        anyhow::ensure!(self.info.node_id == primary_id && self.info.primary_id == primary_id && self.info.follows.is_none(),
            "The cluster does not confirm this primary.");
        let own = self.machine_at_door().await.context("Cannot check the primary at its cluster door.")?;
        self.vouching_machine(&own).await.context("The primary did not confirm this cluster authority. Sign in again to confirm its identity.")
    }

    async fn machine_at_door(&self) -> Option<String> {
        let name = format!("{}{NODE_SUFFIX}", self.info.node_id.to_ascii_lowercase());
        let client = self.named(&name, &self.presented, true).await?;
        fetch(&client, &format!("https://{name}/ragon/v1/machine-ca.pem")).await
            .filter(|pem| pin::is_certificate(pem))
    }

    /// A client that trusts what the door presents and nothing else: no authority of the system, and no
    /// other machine of that authority than the one this door says it is.
    pub(crate) fn client(&self, codex_home: &Path, timeout: Duration) -> anyhow::Result<reqwest::Client> {
        let route = crate::destination::require_direct(&self.gate, codex_home)?;
        reqwest::Certificate::from_pem(self.presented.as_bytes())?;
        pin::check_authority_dates(&self.presented)?;
        let builder = route.apply(reqwest::Client::builder()).no_proxy().redirect(reqwest::redirect::Policy::none());
        Ok(crate::proxy::trusting(builder, &self.trust(&self.presented, pin::shows_door(&self.gate))).timeout(timeout).build()?)
    }

    /// The primary this door says it is, under `authority` alone.
    fn trust(&self, authority: &str, at_door: bool) -> Trust {
        Trust { pem: authority.as_bytes().to_vec(), node: Some(self.info.node_id.clone()), at_door, system: false, any_name: false }
    }

    async fn confirm_renewal(&self, home: &Path) -> anyhow::Result<()> {
        let client = self.client(home, Duration::from_secs(5))?;
        let verified = fetch_info(&client, &self.gate).await.context("The primary could not prove the renewed authority.")?;
        let shown = fetch(&client, &format!("{}/ragon/v1/ca.pem", self.gate)).await;
        anyhow::ensure!(verified.node_id == self.info.node_id && verified.primary_id == self.info.primary_id
            && shown.is_some_and(|pem| pin::same(&pem, &self.presented)),
            "The primary changed its identity during the connection. Try again.");
        Ok(())
    }

    /// Whether this is the machine it says it is, by the pin held for that one, which is returned;
    /// `Some(None)` when none is held (first contact), `None` when it does not prove it, or when it took
    /// the place of another primary at its name ([`pin::replaces`]). A pin that is
    /// the cluster's authority itself was proven when the door was reached by name under it alone
    /// ([`door`]); any other only by [`Door::vouched_by`]. An ended machine pin is refreshed only
    /// after its successor proves the association.
    ///
    /// # Errors
    /// The pin, or the record of its name, cannot be read.
    pub(crate) async fn pinned(&self, codex_home: &Path) -> anyhow::Result<Option<Option<String>>> {
        let trusted = pin::trusted_at(codex_home, &node_label(&self.gate))?;
        if pin::replaces(codex_home, trusted.as_deref(), &self.info.node_id, &self.presented)? {
            return Ok(None);
        }
        let Some(held) = pin::held(codex_home, &self.info.node_id)? else { return Ok(Some(None)) };
        if !pin::same(&held, &self.presented) && pin::same_authority(&held, &self.presented) {
            self.confirm_renewal(codex_home).await?;
            return Ok(Some(Some(held)));
        }
        if pin::same(&held, &self.presented) {
            return Ok(pin::check_authority_dates(&held).is_ok().then_some(Some(held)));
        }
        let Some(machine) = self.vouching_machine(&held).await else { return Ok(None) };
        if !pin::same(&held, &machine) {
            let file = pin::path(codex_home, &self.info.node_id);
            pin::refresh_known(codex_home, &self.info.node_id, &file, &machine)?;
        }
        Ok(Some(Some(machine)))
    }

    /// Keeps the authority of this door, proven by the pin `held`, beside that pin. Returns its file.
    fn keep(&self, codex_home: &Path, held: &str) -> anyhow::Result<PathBuf> {
        if !pin::same(held, &self.presented) && pin::same_authority(held, &self.presented) {
            let file = pin::path(codex_home, &self.info.node_id);
            pin::refresh_known(codex_home, &self.info.node_id, &file, &self.presented)?;
            return Ok(file);
        }
        let (path, news) = pin::keep_door(codex_home, &node_label(&self.gate), &self.info.node_id, held, &self.presented)?;
        if news && !pin::same(held, &self.presented) {
            // Under a name of its own: the copy of the pin in that store stays too.
            pin::import_into_trust_store(&self.presented, &format!("{}-door", self.info.node_id));
        }
        Ok(path)
    }

    /// Keeps the authority of the machine itself beside the pin `held` when that is the cluster's: a
    /// client that first met the primary here knows it by that one at the model port and over the VPN
    /// (tracker #2321). The door is asked for it by its node id, which the cluster's authority put in this
    /// one machine's certificate: another member, or a former primary, has only its own. Then the
    /// machine proves that it has that key and belongs to this cluster ([`Door::vouched_by`]). Without
    /// both nothing is kept.
    ///
    /// # Errors
    /// As [`pin::keep_machine`].
    async fn keep_machine(&self, codex_home: &Path, held: &str) -> anyhow::Result<()> {
        if !pin::same(held, &self.presented) {
            return Ok(());
        }
        let by_id = format!("{}{NODE_SUFFIX}", self.info.node_id.to_ascii_lowercase());
        let Some(client) = self.named(&by_id, held, true).await else { return Ok(()) };
        let own = fetch(&client, &format!("https://{by_id}/ragon/v1/machine-ca.pem")).await;
        let Some(own) = own.filter(|pem| pin::is_certificate(pem) && !pin::same(pem, held)) else { return Ok(()) };
        let kept = pin::read_file(&pin::of_machine(codex_home, &self.info.node_id)).ok().flatten();
        let Some(own) = self.vouching_machine(&own).await else { return Ok(()) };
        if kept.is_some_and(|kept| pin::same(&String::from_utf8_lossy(&kept), &own)) {
            return Ok(());
        }
        pin::keep_machine(codex_home, &node_label(&self.gate), &self.info.node_id, held, &own).map(drop)
    }

    /// Whether the machine that `held` is the authority of says itself that the presented one is its
    /// cluster's. A door shows the model port's own certificate for the name `localhost`
    /// (`ClusterTls.door_server_context` in dreamference/node/cluster_tls.py): only who holds that key
    /// gets through this handshake, and what it answers there is that machine's word.
    async fn vouched_by(&self, held: &str) -> bool {
        self.vouching_machine(held).await.is_some()
    }

    async fn vouching_machine(&self, held: &str) -> Option<String> {
        // The cluster can show us a candidate successor. It cannot vouch for the machine pin:
        // the successor must match that pin and the machine must confirm the cluster at localhost.
        let authority = if pin::check_authority_dates(held).is_ok() {
            held.to_string()
        } else {
            self.machine_at_door().await.filter(|pem| !pin::same(held, pem) && pin::same_authority(held, pem))?
        };
        let client = self.named("localhost", &authority, false).await?;
        let named = fetch_info(&client, "https://localhost").await.is_some_and(|info| info.node_id == self.info.node_id);
        let vouched = named && fetch(&client, "https://localhost/ragon/v1/ca.pem").await.is_some_and(|pem| pin::fingerprint(&pem) == pin::fingerprint(&self.presented));
        vouched.then_some(authority)
    }

    /// A client that reaches this door by the name `asked` and trusts `authority` alone; `at_door` for a name
    /// at which the primary shows its cluster's certificate.
    async fn named(&self, asked: &str, authority: &str, at_door: bool) -> Option<reqwest::Client> {
        pin::check_authority_dates(authority).ok()?;
        let name = node_label(&self.gate);
        let port = reqwest::Url::parse(&self.gate).ok()?.port_or_known_default()?;
        let lookup = tokio::net::lookup_host((name.as_str(), port));
        let addresses: Vec<std::net::SocketAddr> = tokio::time::timeout(Duration::from_secs(15), lookup).await.ok()?.ok()?.collect();
        crate::proxy::trusting(reqwest::Client::builder(), &self.trust(authority, at_door))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(asked, &addresses)
            .timeout(Duration::from_secs(5))
            .build()
            .ok()
    }
}

/// The primary at the door of the machine at `host`, whose model port does not answer from here
/// (tracker #2047). `None` when no primary speaks there: its server is stopped, the machine follows
/// another, is older than the door, has another program at that port, or somebody in between shows a
/// certificate that is not of the authority presented, whoever else vouches for it. Only public
/// documents are asked for, always over TLS, and nothing is remembered.
///
/// # Errors
/// A machine of that authority answers whose certificate is not that of the primary it says it is
/// ([`fetch_proven`]); under another authority than the one held, the question of [`pin::Replaced`].
pub(crate) async fn door(host: &str, codex_home: &Path, node_name: &str) -> anyhow::Result<Option<Door>> {
    let Some(door) = door_shown(host, codex_home, node_name).await else { return Ok(None) };
    let Ok(client) = door.client(codex_home, Duration::from_secs(15)) else { return Ok(None) };
    let by_name = match fetch_proven(&client, &format!("{}/ragon/v1/info", door.gate)).await {
        // Under another authority than the one this computer holds the person is asked, as ever.
        Err(_) if is_question(codex_home, &door.gate, &door.info, &door.presented)? => {
            let name = node_label(&door.gate);
            let former = pin::trusted_at(codex_home, &name)?.filter(|id| *id != door.info.node_id);
            return Err(replaced(name, &door.info, former, &door.presented).into());
        }
        answer => answer?.as_deref().and_then(parse_info),
    };
    Ok(by_name.is_some_and(|by_name| by_name.node_id == door.info.node_id).then_some(door))
}

/// What the door of `host` says of itself, for [`door`] to check.
async fn door_shown(host: &str, codex_home: &Path, node_name: &str) -> Option<Door> {
    if crate::proxy::is_overlay_host(host) {
        return None;
    }
    let at = ragon_node_locator::door_of(host)?;
    let route = crate::destination::require_direct(&at, codex_home).ok()?;
    let lenient = route
        .apply(reqwest::Client::builder())
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let info = fetch_info(&lenient, &at).await.filter(|info| info.follows.is_none())?;
    let presented = fetch(&lenient, &format!("{at}/ragon/v1/ca.pem")).await.filter(|pem| pin::is_certificate(pem))?;
    // The name is found as for the model port's gate, with the door's port, which https has unwritten.
    let named = |name: &str| https_gate_for(&host.trim().replacen("https://", "http://", 1), name);
    let gate = named(node_name).or_else(|| named(&info.node_name)).and_then(|gate| ragon_node_locator::door_of(&gate))?;
    Some(Door { gate, info, presented })
}

/// The HTTPS gate of the node at `host` at its door, trusted by this process's direct clients under the
/// cluster's authority alone; `None` when there is no [`door`]. A client that holds no pin of the primary
/// trusts that authority for this process only, as at any first contact ([`meet`]). One that does asks for the proof of
/// [`Door::pinned`] every time, and keeps the authority beside its pin ([`pin::keep_door`]), which stays
/// as it is: with the model port open again it still fits.
///
/// # Errors
/// Another primary, or one that does not prove to be the one remembered ([`pin::Replaced`]); as [`door`].
pub(crate) async fn door_gate(host: &str, codex_home: &Path, node_id: &str, node_name: &str) -> anyhow::Result<Option<String>> {
    let Some(door) = door(host, codex_home, node_name).await? else { return Ok(None) };
    let name = node_label(&door.gate);
    let advert_pinned = !node_id.is_empty() && pin::path(codex_home, node_id).is_file();
    if !answers_as_advertised(node_id, advert_pinned, &door.info.node_id) {
        return Err(replaced(name, &door.info, Some(node_id.to_string()), &door.presented).into());
    }
    let Some(held) = door.pinned(codex_home).await? else {
        let former = pin::trusted_at(codex_home, &name)?.filter(|id| *id != door.info.node_id);
        return Err(replaced(name, &door.info, former, &door.presented).into());
    };
    match held {
        Some(held) => {
            door.keep(codex_home, &held)?;
            let current = pin::held(codex_home, &door.info.node_id)?.unwrap_or(held);
            door.keep_machine(codex_home, &current).await?;
        }
        // Not confirmed yet: only this process trusts it, for public pages.
        None => drop(meet(codex_home, &door.gate, &door.info, &door.presented, false).await?),
    }
    crate::proxy::trust_door_ca(door.presented.as_bytes(), &door.info.node_id, &door.gate);
    Ok(Some(door.gate))
}

/// [`meet`] for an address that somebody typed or saved, which can be the door itself: [`door_gate`] is on
/// the way from the model port's address only. A client that knows the primary by its model port is shown
/// the cluster's authority there (tracker #2059): before that is a question, the machine is asked for the
/// proof of [`Door::pinned`], and its authority is kept beside the pin.
///
/// # Errors
/// As [`meet`]; without that proof nothing is written. Nor is it for a machine whose certificate is not
/// that of the primary it says it is ([`fetch_proven`]), which is no question either: that primary is
/// another machine.
pub(crate) async fn meet_at(codex_home: &Path, gate: &str, info: &Info, presented: &str, confirmed: bool) -> anyhow::Result<Option<PathBuf>> {
    pin::check_authority_dates(presented)?;
    let door = Door { gate: gate.to_string(), info: info.clone(), presented: presented.to_string() };
    if let Ok(client) = door.client(codex_home, Duration::from_secs(5))
        && let Err(error) = fetch_proven(&client, &format!("{gate}/ragon/v1/info")).await
        && !is_question(codex_home, gate, info, presented)?
    {
        return Err(error);
    }
    let refused = match meet(codex_home, gate, info, presented, confirmed).await {
        Err(error) if error.is::<pin::Replaced>() && pin::is_door(gate) => error,
        met => {
            let kept = met?;
            if pin::is_door(gate)
                && let Some(held) = pin::held(codex_home, &info.node_id)?
            {
                door.keep_machine(codex_home, &held).await?;
            }
            return Ok(kept);
        }
    };
    let Ok(client) = door.client(codex_home, Duration::from_secs(15)) else { return Err(refused) };
    let by_name = fetch_info(&client, gate).await;
    if by_name.is_none_or(|by_name| by_name.node_id != info.node_id) {
        return Err(refused);
    }
    // Another primary at a remembered name stays a question, whatever it proves.
    let Some(Some(held)) = door.pinned(codex_home).await? else { return Err(refused) };
    door.keep(codex_home, &held).map(Some)
}

/// Moves a discovered node with accounts from plain HTTP to its HTTPS gate (AUTH §5.1, §6): the
/// advertisement carries an address and a port and no scheme, and the gate refuses sign-in, tokens
/// and keys over plain HTTP from another machine. `node_id` and `node_name` are the
/// advertisement's.
///
/// The node's info and CA are fetched over TLS at the same address without verification, as
/// [`start`] does at first contact; the gate is then asked again by name, trusting only that CA,
/// and this process trusts the CA only once that works. A node pinned before is never used over plain HTTP
/// again (a stored token would cross the network in the clear): while it does not answer (not up
/// yet) its HTTPS gate is used with the pinned CA, and the model wait says so; at its overlay name
/// it is refused instead ([`when_unanswered`]). A node never pinned
/// whose HTTPS gate cannot be reached by name falls back to plain HTTP without sign-in, and
/// [`start`] says why. A node whose model port is closed to the network is used at its door
/// ([`door_gate`]).
///
/// # Errors
/// A pinned node that answers but not by name, or whose CA changed ([`pin::Replaced`]).
pub async fn secure_gate(host: &str, codex_home: &Path, node_id: &str, node_name: &str) -> anyhow::Result<Secured> {
    secure_gate_at(host, codex_home, node_id, node_name, false).await
}

/// [`secure_gate`], where `overlay` says that `host` is the node's overlay name (the host itself
/// says so too, [`at_overlay_host`]): any peer of the network may hold that name, so a refusal
/// there never advises dropping the pin ([`not_the_pinned_node_line`]), and a pinned node that does
/// not answer there is refused ([`when_unanswered`]; specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §5).
///
/// # Errors
/// As [`secure_gate`].
pub async fn secure_gate_at(host: &str, codex_home: &Path, node_id: &str, node_name: &str, overlay: bool) -> anyhow::Result<Secured> {
    let host = host.trim().trim_end_matches('/');
    let route = crate::destination::require_direct(host, codex_home)?;
    let overlay = at_overlay_host(host, overlay);
    if crate::proxy::is_overlay_host(host) {
        // The destination rule (§16.4.1): a host on the overlay is reached under the pin, which
        // `node::overlay_session` has proved and bound, or not at all. Before any connection, any
        // first-use pin and any plain request.
        return match crate::proxy::overlay_binding() {
            Some(bound) if bound.covers(host) => Ok(Secured::Https(format!("https://{}", host.split_once("://").map_or(host, |(_, rest)| rest)))),
            _ => bail!("{NO_PIN_OVERLAY}"),
        };
    }
    let Some(tls) = ragon_node_locator::over_tls(host).filter(|_| !crate::host_is_local(host)) else {
        return Ok(Secured::AsIs);
    };
    let pin_of = |id: &str| Some(pin::path(codex_home, id)).filter(|path| !id.is_empty() && path.is_file());
    let lenient = route.apply(reqwest::Client::builder())
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .context("could not build the HTTP client")?;
    let Some(info) = fetch(&lenient, &format!("{tls}/ragon/v1/info")).await.as_deref().and_then(parse_info) else {
        // Its model port may be closed to the network (tracker #2047).
        if !overlay && let Some(gate) = door_gate(host, codex_home, node_id, node_name).await? {
            return Ok(Secured::Https(gate));
        }
        // An older node (no TLS on its port), or one that is not up yet.
        // A pinned node stays on HTTPS whatever the advert says: a name that gives no gate, or a pin
        // that cannot be read, is a refusal, never plain HTTP.
        return match when_unanswered(host, node_name, overlay, pin_of(node_id).is_some(), https_gate_for(host, node_name)) {
            Unanswered::AsIs => Ok(Secured::AsIs),
            Unanswered::Refuse(line) => bail!("{line}"),
            Unanswered::Gate(gate) => match pin::read_file(&pin::path_at(codex_home, node_id, &gate)) {
                Ok(Some(pem)) => {
                    pin::check_authority_dates(&String::from_utf8_lossy(&pem))?;
                    crate::destination::require_direct(&gate, codex_home)?;
                    crate::proxy::trust_node_ca(&pem, Some(node_id), &gate);
                    Ok(Secured::Https(gate))
                }
                _ => bail!("{}", no_downgrade_line(node_name, Some(&gate))),
            },
        };
    };
    let advert_pinned = pin_of(node_id).is_some();
    let another = !answers_as_advertised(node_id, advert_pinned, &info.node_id);
    if another && overlay {
        bail!("{}", not_the_pinned_node_line(node_name, host, overlay, true));
    }
    let pinned = advert_pinned || pin_of(&info.node_id).is_some();
    if !info.accounts && !pinned {
        return Ok(Secured::AsIs);
    }
    let presented = fetch(&lenient, &format!("{tls}/ragon/v1/ca.pem")).await.filter(|pem| pin::is_certificate(pem));
    // The gate's name comes from the advert (what the browse found), not from the answer of a
    // machine not verified yet; the answer's name only when the advert has none usable.
    let gate = https_gate_for(host, node_name).or_else(|| https_gate_for(host, &info.node_name));
    let reached = match (&presented, &gate) {
        (Some(pem), Some(gate)) => answers_by_name(gate, pem, codex_home, &info.node_id).await?,
        _ => false,
    };
    let (Some(presented), Some(gate), true) = (presented, gate.clone(), reached) else {
        if another {
            bail!("{}", not_the_pinned_node_line(node_name, host, overlay, true));
        }
        if pinned {
            bail!("{}", no_downgrade_line(&info.node_name, gate.as_deref()));
        }
        let _ = HTTPS_FALLBACK.set(fallback_line(&info.node_name, gate.as_deref()));
        return Ok(Secured::AsIs);
    };
    if another {
        // The remembered node's address answers as another node: never followed without a yes.
        let cluster = cluster_of(codex_home, &gate, &info, &presented).await;
        return Err(pin::Replaced { cluster, ..replaced(node_label(&gate), &info, Some(node_id.to_string()), &presented) }.into());
    }
    if let Err(error) = meet(codex_home, &gate, &info, &presented, false).await {
        if overlay && error.is::<pin::Replaced>() {
            bail!("{}", not_the_pinned_node_line(&info.node_name, host, overlay, false));
        }
        // First met at its door while the model port was closed: the pin is the door's authority.
        if error.is::<pin::Replaced>() && let Ok(Some(gate)) = door_gate(host, codex_home, &info.node_id, node_name).await {
            return Ok(Secured::Https(gate));
        }
        return Err(error);
    }
    crate::proxy::trust_node_ca(presented.as_bytes(), Some(&info.node_id), &gate);
    Ok(Secured::Https(gate))
}

/// The CA the readiness wait and Codex trust for an HTTPS `gate` before the first request to it
/// (AUTH §6): the pin of the node id the gate names, else, on a node's own machine, the pin of its
/// own id, else that machine's own CA (`~/.local/share/dreamference/tls/ca.pem`, made by its gate).
/// When a loopback gate has not answered and this account has neither, use its pin for that name.
/// [`secure_gate`] trusts the pin only for a node it moves from plain HTTP to HTTPS, so a host
/// configured as HTTPS was asked with no node CA and the wait never ended (0.9.9).
///
/// A gate that answers is met here ([`meet_at`]), before the wait, which could otherwise never end at a
/// name the user typed: the CA of one that nobody confirmed yet is trusted by this process alone and
/// kept nowhere. On this machine's own gate its own CA is enough. The connection must still verify
/// against the CA chosen. Returns the path of a CA that is held, also handed to Codex
/// (`CODEX_CA_CERTIFICATE`); [`start`] sets the one that was proven.
///
/// # Errors
/// The gate presents another CA than the one remembered ([`pin::Replaced`]): said before the wait,
/// which would only end at its limit.
pub async fn trust_pinned_ca(gate: &str, codex_home: &Path) -> anyhow::Result<Option<PathBuf>> {
    let gate = gate.trim().trim_end_matches('/');
    if !wants_pin(gate) {
        return Ok(None);
    }
    // At the proven overlay name the CA is the one the proof used: nothing is asked of the name
    // again, with the system resolver or without a certificate check (REMOTE_ACCESS §16.4.1).
    if let Some(bound) = crate::proxy::overlay_binding().filter(|bound| bound.covers(gate)) {
        crate::proxy::trust_node_ca(&bound.ca_pem, Some(&bound.node_id), gate);
        // SAFETY: as below, before the Codex session spawns threads of its own.
        unsafe {
            std::env::set_var(CA_ENV, &bound.ca_path);
        }
        return Ok(Some(bound.ca_path));
    }
    if crate::proxy::is_overlay_host(gate) {
        // Not proven: nothing is asked and no pin is taken; [`start`] refuses it.
        return Ok(None);
    }
    let pin_of = |id: &str| Some(pin::path_at(codex_home, id, gate)).filter(|path| !id.trim().is_empty() && path.is_file());
    let Ok(route) = crate::destination::require_direct(gate, codex_home) else { return Ok(None) };
    let (named, presented) = match route.apply(reqwest::Client::builder()).redirect(reqwest::redirect::Policy::none()).no_proxy().danger_accept_invalid_certs(true).timeout(Duration::from_secs(3)).build() {
        Ok(lenient) => match fetch(&lenient, &format!("{gate}/ragon/v1/info")).await.as_deref().and_then(parse_info) {
            Some(info) => (Some(info), fetch(&lenient, &format!("{gate}/ragon/v1/ca.pem")).await.filter(|pem| pin::is_certificate(pem))),
            None => (None, None),
        },
        Err(_) => (None, None),
    };
    let own_id = ragon_node_locator::node_id_file().and_then(|file| std::fs::read_to_string(file).ok()).map(|id| id.trim().to_string());
    let own_ca = || {
        own_id.as_ref()?;
        Some(ragon_node_locator::home_dir()?.join(".local/share/dreamference/tls/ca.pem")).filter(|path| path.is_file())
    };
    // This machine's own CA and pin only for a gate that is this machine, or that does not answer
    // yet (the gate starts with the server); a gate naming another node gets that node's pin only.
    let named_id = named.as_ref().map(|info| info.node_id.clone());
    let own = named_id.is_none() || named_id == own_id;
    let met = match (&named, &presented) {
        (Some(info), Some(pem)) if !own || pin_of(&info.node_id).is_some() => {
            let held = meet_at(codex_home, gate, info, pem, false).await?;
            if held.is_none() {
                match pin::shows_door(gate) {
                    true => crate::proxy::trust_door_ca(pem.as_bytes(), &info.node_id, gate),
                    false => crate::proxy::trust_node_ca(pem.as_bytes(), Some(&info.node_id), gate),
                }
                return Ok(None);
            }
            held
        }
        (Some(info), None) => {
            not_shown(codex_home, gate, info).await?;
            None
        }
        _ => None,
    };
    let path = met
        .or_else(|| named_id.as_deref().and_then(pin_of))
        .or_else(|| own_id.as_deref().filter(|_| own).and_then(pin_of))
        .or_else(|| own_ca().filter(|_| own));
    let local = |host: &str| {
        host.eq_ignore_ascii_case("localhost")
            || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback())
    };
    let (path, node_id) = if let Some(path) = path {
        (path, named_id.or(own_id))
    } else if named_id.is_none() && reqwest::Url::parse(gate).ok().and_then(|url| url.host_str().map(local)) == Some(true) {
        let Some((id, path)) = paired_primary(gate, codex_home)? else { return Ok(None) };
        (path, Some(id))
    } else {
        return Ok(None);
    };
    let Some(pem) = std::fs::read(&path).ok().filter(|pem| reqwest::Certificate::from_pem(pem).is_ok()) else { return Ok(None) };
    pin::check_authority_dates(&String::from_utf8_lossy(&pem))?;
    match &node_id {
        Some(id) if pin::is_of_door(&path) => crate::proxy::trust_door_ca(&pem, id, gate),
        _ => crate::proxy::trust_node_ca(&pem, node_id.as_deref(), gate),
    }
    // SAFETY: called from the launcher's start-up path before the Codex session spawns threads of
    // its own, as [`start`] does for the same variable.
    unsafe {
        std::env::set_var(CA_ENV, &path);
    }
    Ok(Some(path))
}

/// The id of the primary that issued `token` (its `org` claim); `None` for anybody else's.
pub(crate) fn primary_of(token: &str) -> Option<String> {
    slash::claims(token)?["https://ragon.dev/auth"]["org"].as_str().map(str::to_string)
}

/// The primary this computer has paired with at `gate`, and the file of its pinned CA: what
/// `exec-server --remote` trusts for that address, and nothing else. Nothing is asked of the network
/// and nothing is pinned or written: a primary met for the first time is paired through `ragon`'s own
/// start, never by an executor (#2761), and one that is away, or whose name has no address, still has
/// its pin (#2685). The id is the one last trusted at the name ([`pin::trusted_at`]).
///
/// # Errors
/// The record of the name or the pin cannot be read.
pub fn paired_primary(gate: &str, codex_home: &Path) -> anyhow::Result<Option<(String, PathBuf)>> {
    let gate = gate.trim().trim_end_matches('/');
    if !wants_pin(gate) {
        return Ok(None);
    }
    let Some(id) = pin::trusted_at(codex_home, &node_label(gate))?.filter(|id| !id.trim().is_empty()) else { return Ok(None) };
    let path = pin::path_at(codex_home, &id, gate);
    let Some(pem) = pin::read_file(&path).map_err(|why| anyhow::anyhow!("{}: {why}", path.display()))? else { return Ok(None) };
    Ok(reqwest::Certificate::from_pem(&pem).is_ok().then_some((id, path)))
}

/// Whether `host` is a node's overlay name: the caller says so (`said`), or the host itself is one
/// by the locator's own test (prefix, node id, domain; case and a trailing dot do not matter). The
/// host's own test covers a node remembered by its overlay name as an address (`login --primary
/// ragon-<id>.<domain>:8000`), whose remote is empty.
pub fn at_overlay_host(host: &str, said: bool) -> bool {
    said || reqwest::Url::parse(host.trim())
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|name| ragon_node_locator::node_peer(&name).is_some())
}

/// What [`secure_gate_at`] does with a node that gave no answer over TLS at `host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// Use the host as it is (a node never pinned here: an older node, or one not up yet).
    AsIs,
    /// Use this HTTPS gate with the pinned CA (the node is not up yet).
    Gate(String),
    /// Refuse with this line.
    Refuse(String),
}

/// A node never pinned here is used as it is. A pinned node keeps its HTTPS gate on the LAN, but at
/// its overlay name (`overlay`) it is refused: any peer of the network may hold the name, and one
/// that withholds this answer would meet the next client at the gate with its own CA. Its
/// certificate never names the overlay name anyway, so that gate carries no session.
pub fn when_unanswered(host: &str, node_name: &str, overlay: bool, pinned: bool, gate: Option<String>) -> Unanswered {
    if !pinned {
        return Unanswered::AsIs;
    }
    if overlay {
        return Unanswered::Refuse(format!(
            "Not used: {host} did not answer over https as node {node_name}; another peer of the network may hold \
             the name. Ragon does not use plain http for it."
        ));
    }
    match gate {
        Some(gate) => Unanswered::Gate(gate),
        None => Unanswered::Refuse(no_downgrade_line(node_name, None)),
    }
}

/// Refuses a pinned node whose machine at `host` did not answer with the pinned identity: it
/// answered as another node (`another_node`), or presented another CA. On the LAN that is most
/// often a node set up again. At the node's overlay name (`overlay`) any peer of the network may
/// hold the name, so the refusal never advises dropping the pin there: with the pin gone, the next
/// session would pin that peer's CA and sign in to it without a question (REMOTE_ACCESS §5).
pub fn not_the_pinned_node_line(node_name: &str, host: &str, overlay: bool, another_node: bool) -> String {
    if overlay {
        let what = if another_node { "answers as another node" } else { "presents another certificate than the one pinned for it" };
        return format!(
            "Not used: the machine at {host} {what}. It did not prove it is node {node_name}; \
             another peer of the network may hold the name."
        );
    }
    if another_node {
        format!(
            "The certificate of {node_name} has changed: the machine at {host} answers as another node. \
             If the node was set up again, run ragon login."
        )
    } else {
        format!("The certificate of {node_name} has changed. If the node was set up again, run ragon login.")
    }
}

/// §16.4.3: what a client says when it would reach its node over the VPN without the node's pin.
pub const NO_PIN_OVERLAY: &str = "This computer cannot check your node's identity over the VPN yet. Start Ragon once on your node's home \
    network, or ask the node's owner for a new join file (ragon node remote join --bundle-file <file>).";

/// What [`prove_overlay_node`] found out about the machine behind an overlay name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayProof {
    /// It answered at the overlay name itself under the CA pinned for the id, and says that id: it
    /// holds the node's key and its certificate names the overlay name. Carries the node's name.
    Proven(String),
    /// No CA is pinned for the id (the node has no accounts, or this machine never met its gate on the
    /// LAN): nothing is sent to the overlay name, whatever its source (REMOTE_ACCESS §16.4.3).
    NoPin,
    /// A CA is pinned, the machine holds its key and says the id, but the certificate does not name
    /// the overlay name: a node that was not updated for 0.9.10 (§16.4.1, version skew).
    Outdated,
    /// The overlay name has no address: the node is off, or its peer was removed.
    Unresolved,
    /// The name resolves but the node did not give its info under the pin (nothing answered, a status such
    /// as 503, or a silent model port and another certificate at port 443): not an accusation, and never a reason to try another way.
    NoAnswer(String),
    /// A CA is pinned and the machine did not prove it holds it; the text says what happened.
    Failed(String),
}

/// Where an overlay name's addresses come from: the system's resolver, which is NetBird's DNS while
/// the overlay is up. Tests replace it with a fixed answer, and one that fails the test when it is
/// asked proves that nothing was resolved (REMOTE_ACCESS §16.6, T9).
pub type Resolver<'a> = &'a (dyn Fn(&str, u16) -> Vec<std::net::SocketAddr> + Sync);

/// The system resolver as a [`Resolver`].
pub fn system_resolver(name: &str, port: u16) -> Vec<std::net::SocketAddr> {
    std::net::ToSocketAddrs::to_socket_addrs(&(name, port)).map(Iterator::collect).unwrap_or_default()
}

/// An overlay node that passed the proof, with what the session needs to talk to it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvenOverlay {
    /// The node's own name, as its info document gives it.
    pub node_name: String,
    /// What the session holds to reach and check the node: the overlay name, the addresses it was
    /// proven at and the pinned CA.
    pub binding: crate::proxy::OverlayBinding,
    /// The port it proved itself at: the model port, or its door's.
    pub port: u16,
    /// On a node of a cluster, the id of the primary it follows.
    pub follows: Option<String>,
}

/// Checks that the machine at `overlay`:`port` is the node `node_id` before the launcher sends it
/// anything (REMOTE_ACCESS §16.4.1). Possible only where this machine holds the node's pin, taken on
/// the LAN or from the join bundle, never over the overlay: without a pin nothing is resolved or
/// sent. The overlay name goes to the addresses `resolver` gave, the pin is the only root (built-in
/// roots off), redirects are off, and the node's info is read at `https://<overlay>:<port>`: the
/// certificate must chain to the pin and name the overlay name, and the id it reports must be
/// `node_id`. Nothing from the answer is trusted before that, and nothing is cached: every start
/// proves again. Where nobody answers at `port`, the same proof is asked for at the machine's door:
/// a primary may have closed its model port to the network (tracker #2186), and for this name its
/// door shows the model port's certificate. A machine that answers at `port` and fails the proof is
/// refused there, and its door is not asked. Another certificate at the door after that silence is
/// refused as no answer: nothing is sent there or kept, and the next try proves again.
pub async fn prove_overlay(resolver: Resolver<'_>, overlay: &str, port: u16, codex_home: &Path, node_id: &str) -> Result<ProvenOverlay, OverlayProof> {
    use crate::remote_attach::Refusal;
    let pin = held_pin(codex_home, node_id).map_err(|refusal| match refusal {
        Refusal::PinNotOneCertificate => OverlayProof::Failed(format!("{overlay} cannot be checked: {refusal}")),
        // None, or a file that is not read (a pipe, too large): there is no identity to check against.
        _ => OverlayProof::NoPin,
    })?;
    prove_overlay_under(resolver, overlay, port, node_id, &pin).await
}

/// The CA held for the machine of `node_id` ([`pin::of_machine`]), read under the rules of
/// [`crate::remote_attach::load_pin`].
fn held_pin(codex_home: &Path, node_id: &str) -> Result<crate::remote_attach::Pin, crate::remote_attach::Refusal> {
    crate::remote_attach::load_machine_pin(crate::remote_attach::Host::current()?, codex_home, node_id)
}

/// [`prove_overlay`] under the `pin` of `node_id` its caller has read: the file is not read again, so
/// the CA that is proven is the CA the caller checked.
pub(crate) async fn prove_overlay_under(resolver: Resolver<'_>, overlay: &str, port: u16, node_id: &str, pin: &crate::remote_attach::Pin) -> Result<ProvenOverlay, OverlayProof> {
    let failed = |why: String| OverlayProof::Failed(format!("{overlay} {why}"));
    let addresses = resolver(overlay, port);
    if addresses.is_empty() {
        return Err(OverlayProof::Unresolved);
    }
    let mut binding = crate::proxy::OverlayBinding { node_id: node_id.to_string(), name: overlay.to_string(), addresses, ca_pem: pin.pem.clone().into_bytes(), ca_path: pin.ca_path.clone() };
    if reqwest::Certificate::from_pem(&binding.ca_pem).is_err() {
        return Err(failed(format!("cannot be checked: the CA pinned for node {node_id} cannot be read")));
    }
    let client = |binding: &crate::proxy::OverlayBinding, lenient_name: bool| {
        let builder = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3));
        binding.apply_named(builder, lenient_name).build().map_err(|_| failed("cannot be checked: no HTTP client".to_string()))
    };
    let info_at = |port: u16| format!("https://{overlay}:{port}/ragon/v1/info");
    let mut port = port;
    let mut answer = probe(&client(&binding, false)?, &info_at(port)).await;
    let mut model_port_silent = false;
    if matches!(answer, Probe::Silent) && port != ragon_node_locator::DOOR_PORT {
        let addresses = resolver(overlay, ragon_node_locator::DOOR_PORT);
        if !addresses.is_empty() {
            port = ragon_node_locator::DOOR_PORT;
            model_port_silent = true;
            binding.addresses = addresses;
            answer = probe(&client(&binding, false)?, &info_at(port)).await;
        }
    }
    match answer {
        Probe::Body(text) => match parse_info(&text) {
            Some(info) if info.node_id == node_id => Ok(ProvenOverlay { node_name: info.node_name, binding, port, follows: info.follows }),
            Some(info) => Err(failed(format!("answers as node {}, not {node_id}", info.node_id))),
            None => Err(failed("answers, but not with a node's info".to_string())),
        },
        // A gate that answered under the pin but not with its info: busy (503 and the like) or an
        // older gate; the proof is not made, and that is not an accusation.
        Probe::Status(status) if (300..400).contains(&status) => Err(failed("answers with a redirect, which is not followed".to_string())),
        Probe::Status(status) if model_port_silent => Err(OverlayProof::NoAnswer(format!("answered {status} on port {port} and did not answer"))),
        Probe::Status(status) => Err(OverlayProof::NoAnswer(format!("answered {status}"))),
        Probe::TooLarge => Err(failed("answers with far more than a node's info".to_string())),
        // When the door was asked too (the model port was silent), say so: the refusal then names both ports.
        Probe::Silent if model_port_silent => Err(OverlayProof::NoAnswer(format!("did not answer on port {} or", ragon_node_locator::DOOR_PORT))),
        Probe::Silent => Err(OverlayProof::NoAnswer("did not answer".to_string())),
        Probe::Certificate => {
            // Held the node's key but not the overlay name in its certificate: not updated yet (T17).
            let named = matches!(probe(&client(&binding, true)?, &info_at(port)).await, Probe::Body(text) if parse_info(&text).is_some_and(|info| info.node_id == node_id));
            // The node's gate is silent, and what is at port 443 may be a door from before #2186 or another web
            // server of that machine: it is not used and was sent nothing, and it accuses nobody.
            if !named && model_port_silent {
                return Err(OverlayProof::NoAnswer(NOT_AT_THE_DOOR.to_string()));
            }
            Err(if named { OverlayProof::Outdated } else { failed(format!("does not present a certificate of the CA pinned for node {node_id}. If the node was set up anew, confirm it with ragon login --replace on the home network, or import a new join file.")) })
        }
    }
}

/// What a node did whose model port is silent, when the certificate at port 443 of its VPN name is not of
/// its pin (tracker #2401): "the node ... on port 8000".
const NOT_AT_THE_DOOR: &str = "did not prove itself at port 443 and did not answer";

/// What asking for a document at the overlay name came to.
enum Probe {
    /// Answered 200 with this body.
    Body(String),
    /// Answered 200 with a body larger than [`DOCUMENT_MAX`].
    TooLarge,
    /// Answered, with this status (busy, not found).
    Status(u16),
    /// The connection or the TLS handshake failed on the certificate or the protocol: another CA, a
    /// name the certificate does not carry, or a listener that does not speak TLS.
    Certificate,
    /// Nothing answered in time, or the connection was refused.
    Silent,
}

async fn probe(client: &reqwest::Client, url: &str) -> Probe {
    match client.get(url).send().await {
        Ok(response) if response.status().is_success() => match read_capped(response, DOCUMENT_MAX).await {
            Ok(Some(body)) => Probe::Body(String::from_utf8_lossy(&body).into_owned()),
            Ok(None) => Probe::TooLarge,
            Err(_) => Probe::Silent,
        },
        Ok(response) => Probe::Status(response.status().as_u16()),
        Err(error) if error.is_timeout() => Probe::Silent,
        Err(error) => {
            let mut text = error.to_string().to_ascii_lowercase();
            let mut source = std::error::Error::source(&error);
            while let Some(inner) = source {
                text.push(' ');
                text.push_str(&inner.to_string().to_ascii_lowercase());
                source = inner.source();
            }
            let refused = text.contains("connection refused") || text.contains("unreachable") || text.contains("connection reset");
            if !refused && ["certificate", "tls", "handshake", "invalid peer", "unknownissuer", "corrupt", "alert", "eof", "token supplied", "badly formatted", "record overflow", "wrong version number", "packet length too long"].iter().any(|word| text.contains(word)) {
                Probe::Certificate
            } else {
                Probe::Silent
            }
        }
    }
}

/// [`prove_overlay`] with the system's resolver, as the proof of an overlay name.
pub async fn prove_overlay_node(overlay: &str, port: u16, codex_home: &Path, node_id: &str) -> OverlayProof {
    match prove_overlay(&system_resolver, overlay, port, codex_home, node_id).await {
        Ok(proven) => OverlayProof::Proven(proven.node_name),
        Err(other) => other,
    }
}

/// Whether the machine that answered at an advertised address may stand for the advertised node:
/// once the advertised id is pinned, only an answer with that same id may (the answer comes over
/// TLS not verified yet, so the machine chooses the id it reports; another id would be pinned and
/// trusted afresh).
pub fn answers_as_advertised(advert_id: &str, advert_pinned: bool, answered_id: &str) -> bool {
    !advert_pinned || advert_id == answered_id
}

/// A gate that would carry credentials in the clear: plain HTTP to another machine. Sign-in and
/// account creation are refused before anything is typed or sent (the gate refuses them too, but
/// only after the password crossed the network).
pub fn plain_to_another_machine(gate: &str) -> bool {
    let gate = gate.trim();
    gate.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://")) && !crate::host_is_local(gate)
}

/// What a plain-HTTP answer about accounts counts for: a gate with accounts answers plain HTTP
/// only on its own machine (§6), so "accounts" from another machine over plain HTTP is not the
/// node's answer and gets no sign-in form.
pub fn plain_answer_counted(gate: &str, answer: PlainAnswer) -> PlainAnswer {
    match answer {
        PlainAnswer::Accounts if plain_to_another_machine(gate) => PlainAnswer::HttpsRequired,
        other => other,
    }
}

/// Why a node with accounts stays on plain HTTP this session (said by [`start`]).
pub fn fallback_line(node_name: &str, gate: Option<&str>) -> String {
    match gate {
        Some(gate) => format!(
            "node {node_name} has accounts and signs in only at {gate}, which does not answer from this machine \
             (does {} resolve here?); running without sign-in over plain http",
            node_label(gate)
        ),
        None => format!("node {node_name} has accounts and signs in over https only; running without sign-in over plain http"),
    }
}

/// Refuses plain HTTP to a node this machine has pinned (and so may hold a token for).
pub fn no_downgrade_line(node_name: &str, gate: Option<&str>) -> String {
    let at = gate.map(|gate| format!(" at {gate}")).unwrap_or_default();
    let name = gate.map_or_else(|| format!("{node_name}.local"), node_label);
    format!(
        "Node {node_name} has accounts and this machine signed in to it over https before, but its https gate{at} \
         does not answer from here (does {name} resolve?). Ragon does not use plain http for it."
    )
}

/// Whether the HTTPS gate answers its info by name, trusting the presented CA beside the system's: the
/// name resolves here and the certificate names it.
///
/// # Errors
/// As [`fetch_proven`], for the primary `node_id` that it says it is.
async fn answers_by_name(gate: &str, pem: &str, home: &Path, node_id: &str) -> anyhow::Result<bool> {
    let Ok(route) = crate::destination::require_direct(gate, home) else { return Ok(false) };
    if reqwest::Certificate::from_pem(pem.as_bytes()).is_err() {
        return Ok(false);
    }
    pin::check_authority_dates(pem)?;
    let builder = route.apply(reqwest::Client::builder()).no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(15));
    let trust = Trust { pem: pem.as_bytes().to_vec(), node: Some(node_id.to_string()), at_door: pin::shows_door(gate), system: true, any_name: false };
    let Ok(client) = crate::proxy::trusting(builder, &trust).build() else { return Ok(false) };
    Ok(fetch_proven(&client, &format!("{gate}/ragon/v1/info")).await?.as_deref().and_then(parse_info).is_some())
}

// This feature uses the user configuration tier shared with node settings.
pub(crate) fn node_pairing_v2() -> bool {
    ragon_airgapped::user_config_file().is_some_and(|config| ragon_web_server::primary_only::node_pairing_v2(&config))
}

/// Whether the user's own `config.toml` turns NAME on under `[features]`; a workspace cannot.
pub(crate) fn user_feature(name: &str) -> bool {
    ragon_airgapped::user_config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
        .and_then(|config| config.get("features")?.as_table()?.get(name)?.as_bool())
        .unwrap_or(false)
}

fn client_password_first() -> bool {
    !ragon_node_locator::is_node() && node_pairing_v2()
}

/// Does everything the launcher owes the account system at a start. See the module comment.
/// `interactive` is a start a person sits at: only then is a node with no account yet asked about
/// its first (§8.6).
///
/// # Errors
/// A CA that changed since it was remembered stops the launcher ([`pin::Replaced`]).
pub async fn start(gate: &str, codex_home: &Path, interactive: bool) -> anyhow::Result<bool> {
    Ok(start_session(gate, codex_home, interactive).await?.1)
}

/// Discard credentials and session identity inherited across a process boundary.
pub(crate) fn begin_session() {
    store::reset_session();
    // The launcher establishes the environment before handing control to Codex.
    unsafe {
        std::env::set_var(store::SESSION_ENV, store::SIGNED_OUT);
        for name in [API_KEY_ENV, "CODEX_ACCESS_TOKEN", PRIMARY_HOST_ENV] {
            std::env::remove_var(name);
        }
    }
}

/// Configure one Codex process and return the actual origin for its provider.
pub(crate) async fn start_session(gate: &str, home: &Path, interactive: bool) -> anyhow::Result<(String, bool)> {
    begin_session();
    prove::set_session(home, None);
    let mut primary = commands::connect(gate, home).await?;
    let mut accounts = primary.info.as_ref().is_some_and(|i| i.accounts);
    let unattended = prove::environment_key()?;
    let mut ca = None;
    let mut session = store::SIGNED_OUT.to_owned();
    let mut key = None;
    if primary.candidate.is_some() {
        let peer = primary.confirm_start(home, interactive, unattended.is_some())?;
        peer.configure_tls()?;
        // Confirmed: from now on this computer knows it, as after a sign-in. A run with a key of its own keeps nothing.
        if unattended.is_none() && store::primary(home)?.is_some()
            && let Err(error) = peer.remember(home).await
        {
            eprintln!("{error:#}");
        }
        ca = Some(peer.ca_file(home)?);
        if accounts {
            if let Some(value) = unattended {
                key = Some(value);
            } else {
                session = peer.binding().session_context(home)?;
            }
        }
    } else if accounts {
        bail!("The primary must prove its identity over HTTPS before sign-in.");
    } else if primary.info_not_found && primary.previous.is_none()
        && crate::configured_vllm_host().is_some()
    {
        key = std::env::var("OPENAI_API_KEY").ok().filter(|s| !s.trim().is_empty() && !s.trim().starts_with("sk-ragon-"));
    } else if primary.info.is_none() && primary.previous.is_some() {
        bail!("Waiting for the confirmed primary. Sign in at another primary with ragon login --primary.");
    }
    prove::set_session(home, primary.proof.clone());
    let gate = primary.proof.as_ref().map_or(primary.gate.as_str(), prove::Proven::gate).to_owned();
    let setup = if accounts && interactive { primary.setup().await } else { None };
    let first = first_run(interactive, setup.as_ref());
    if first == FirstRun::Elsewhere {
        eprintln!("{}", strings::fmt(strings::Key::FirstAccountElsewhere, &[&primary.primary_name()]));
        accounts = false;
    }
    screen::set_node(screen::Node {
        gate: gate.clone(), node_name: primary.node_name(), primary_name: primary.primary_name(),
        primary_id: primary.info.as_ref().map(|i| i.primary_id.clone()).unwrap_or_default(),
        ca: ca.clone(), codex_home: home.to_owned(), upgrade: screen::used_before(home),
        first: first == FirstRun::Create, client_password_first: accounts && interactive && client_password_first(),
        hide_create_account: setup.as_ref().is_some_and(|setup| !setup.create_account),
        company: setup.as_ref().is_some_and(|setup| setup.company),
    });
    unsafe {
        std::env::set_var(store::SESSION_ENV, session);
        for (name, value) in codex_env(&gate, ca.as_deref(), None, key.as_deref()) {
            std::env::set_var(name, value);
        }
    }
    if let Ok(mut suffix) = codex_login::default_client::USER_AGENT_SUFFIX.lock() {
        *suffix = Some(user_agent_suffix());
    }
    Ok((gate, accounts))
}

#[cfg(test)]
mod codex_env_tests {
    use super::*;

    #[test]
    fn codex_env_points_cloud_tasks_at_the_gate_never_the_vendor() {
        for gate in ["https://box.local:8000/", "http://box:8000"] {
            let env = codex_env(gate, None, None, None);
            let cloud: Vec<&str> = env.iter().filter(|(n, _)| *n == CLOUD_TASKS_ENV).map(|(_, v)| v.as_str()).collect();
            assert_eq!(cloud, vec![format!("{}/backend-api", gate.trim_end_matches('/')).as_str()]);
            assert!(env.iter().all(|(_, v)| !v.contains("chatgpt.com") && !v.contains("openai.com")), "{env:?}");
        }
    }

    #[test]
    fn codex_env_writes_an_any_address_gate_as_loopback() {
        let env = codex_env("http://0.0.0.0:8000/", None, None, None);
        let cloud: Vec<&str> = env.iter().filter(|(n, _)| *n == CLOUD_TASKS_ENV).map(|(_, v)| v.as_str()).collect();
        assert_eq!(cloud, vec!["http://127.0.0.1:8000/backend-api"]);
        let issuer: Vec<&str> = env.iter().filter(|(n, _)| *n == ISSUER_ENV).map(|(_, v)| v.as_str()).collect();
        assert_eq!(issuer, vec!["http://127.0.0.1:8000"]);
    }

    #[test]
    fn only_a_pinned_https_gate_names_the_primary_host_for_remote_control() {
        let ca = Path::new("/x/nodes/n/ca.pem");
        let host = |gate: &str, ca: Option<&Path>| -> Vec<String> {
            codex_env(gate, ca, None, None).into_iter().filter(|(n, _)| *n == PRIMARY_HOST_ENV).map(|(_, v)| v).collect()
        };
        assert_eq!(host("https://Box.Local:8000/", Some(ca)), vec!["box.local"]);
        assert_eq!(host("https://[2001:db8::1]:8000", Some(ca)), vec!["[2001:db8::1]"]);
        assert_eq!(host("https://192.0.2.5:8000", Some(ca)), vec!["192.0.2.5"]);
        // No pin, or plain http to another machine: nothing beyond Codex's own rule.
        assert!(host("https://box.local:8000", None).is_empty());
        assert!(host("http://box.local:8000", Some(ca)).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    async fn another_local_accounts_wait_uses_the_pin_of_its_unavailable_primary() {
        let home = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let gate = format!("https://localhost:{port}");
        let primary = "primary-id";
        let pem = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap().cert.pem();
        assert_eq!(trust_pinned_ca(&gate, home.path()).await.unwrap(), None);
        pin::meet(home.path(), "localhost", primary, &pem).unwrap();

        let ca = trust_pinned_ca(&gate, home.path()).await.unwrap();

        assert_eq!(ca, Some(pin::path_at(home.path(), primary, &gate)));
        assert_eq!(crate::proxy::trust_at(&gate).unwrap().pem, pem.as_bytes());
    }

    /// Tracker #1868: as `a_saved_address_with_a_path_is_asked_below_it` of the scheduler.
    #[test]
    async fn a_machine_is_asked_who_it_is_below_the_path_of_its_address_and_gets_no_password() {
        use wiremock::matchers::{method, path};
        let server = wiremock::MockServer::start().await;
        // Tracker #1873: a node older than `follows` names its primary; one that says nobody has none.
        let said = |text: &str| parse_info(text).and_then(|info| info.follows);
        assert_eq!(said(r#"{"node_id": "b", "primary_id": "a"}"#).as_deref(), Some("a"));
        for nobody in [r#""""#, "null"] {
            let text = format!(r#"{{"node_id": "b", "primary_id": "a", "follows": {nobody}}}"#);
            assert_eq!(said(&text), None, "{text}");
        }
        let info = serde_json::json!({"node_id": "secondary-id", "follows": "primary-id"});
        wiremock::Mock::given(method("GET"))
            .and(path("/team/ragon/v1/info"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(info))
            .mount(&server)
            .await;
        let (home, at) = (tempfile::tempdir().unwrap(), server.address());
        for host in [format!("http://{at}/team"), format!("HTTP://{at}/team/?a#b"), format!("http://user:password@{at}/team")] {
            let who = who_answers(&host, home.path()).await;
            assert_eq!(who.and_then(|who| who.follows).as_deref(), Some("primary-id"), "{host}");
        }
        let asked = server.received_requests().await.unwrap();
        assert!(asked.len() == 3 && asked.iter().all(|request| !request.headers.contains_key("authorization")), "{asked:?}");
    }

    /// Tracker #1907: as the scheduler, also under a domain that is not the overlay's own.
    #[test]
    async fn the_overlay_name_of_the_remembered_node_is_not_asked_who_it_is() {
        let server = wiremock::MockServer::start().await;
        let info = serde_json::json!({"node_id": "primary-id"});
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(info))
            .mount(&server)
            .await;
        let home = tempfile::tempdir().unwrap();
        // A name that this machine resolves stands for the overlay name.
        let host = format!("http://localhost:{}", server.address().port());
        for (remote, answer) in [("box.vpn.example", true), ("localhost", false)] {
            let node = serde_json::json!({"node": "primary-id", "address": "192.0.2.10", "remote": remote});
            std::fs::write(home.path().join(ragon_node_locator::NODE_FILE), node.to_string()).unwrap();
            assert_eq!(who_answers(&host, home.path()).await.is_some(), answer, "{remote}");
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[test]
    fn client_onboarding_switch_is_on_until_the_user_turns_it_off() {
        let config = ragon_airgapped::user_config_file().unwrap();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let previous_dir = std::env::current_dir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::env::set_current_dir(workspace.path()).unwrap();
        let write_setting = |path: &Path, setting| {
            std::fs::write(path, format!("[features]\nnode_pairing_v2 = {setting}\n")).unwrap();
        };
        let _ = std::fs::remove_file(&config);
        write_setting(Path::new("dreamference.toml"), "false");
        assert!(node_pairing_v2(), "on with no user file; a workspace cannot turn it off");

        let custom = workspace.path().join("custom.toml");
        write_setting(&custom, "false");
        // The launcher test macro runs this case in a private process.
        unsafe { std::env::set_var("DREAMFERENCE_CONFIG_PATH", &custom) };
        assert!(node_pairing_v2(), "a custom configuration cannot turn it off");

        for (setting, enabled) in [("false", false), ("true", true), (r#""true""#, false), (r#""false""#, false)] {
            write_setting(&config, setting);
            assert_eq!(node_pairing_v2(), enabled, "{setting}");
        }
        for (text, enabled) in [
            ("", true),
            ("[features]\nother = true\n", true),
            ("features = { node_pairing_v2 = false }\n", false),
            ("features.node_pairing_v2 = false\n", false),
            ("features = 1\n", false),
            ("[features]\nnode_pairing_v2 = true\n[", false),
        ] {
            std::fs::write(&config, text).unwrap();
            assert_eq!(node_pairing_v2(), enabled, "{text:?}");
        }
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        assert!(!node_pairing_v2(), "what cannot be read may hold the opt-out");
        std::fs::remove_dir(&config).unwrap();
        std::env::set_current_dir(previous_dir).unwrap();
    }

    /// R-1: an overlay session reaches [`secure_gate`]'s refusals, and a user who dropped the pin
    /// on their advice would have the next session pin the CA of whichever peer holds the name.
    #[test]
    fn an_overlay_host_that_is_not_the_pinned_node_is_never_told_to_drop_the_pin() {
        let host = "http://ragon-11111111-aaaa.netbird.selfhosted:8000";
        for another_node in [true, false] {
            let text = not_the_pinned_node_line("spark-1", host, true, another_node);
            assert!(!text.contains("reset-pin") && !text.contains("set up again"), "{text}");
            assert!(text.contains("did not prove it is node spark-1"), "{text}");
            assert!(text.contains("another peer of the network may hold the name"), "{text}");
        }
        // The LAN refusals keep their words.
        assert_eq!(
            not_the_pinned_node_line("spark-1", "http://192.0.2.7:8000", false, true),
            "The certificate of spark-1 has changed: the machine at http://192.0.2.7:8000 answers as another node. \
             If the node was set up again, run ragon login."
        );
        assert_eq!(
            not_the_pinned_node_line("spark-1", "http://192.0.2.7:8000", false, false),
            "The certificate of spark-1 has changed. If the node was set up again, run ragon login."
        );
    }

    /// R-3(b): `login --primary ragon-<id>.<domain>:8000` (or `http://…`) remembers the overlay name as an
    /// address with no remote, so the caller's flag is false: the host itself says it.
    #[test]
    fn an_overlay_name_given_as_an_address_is_an_overlay_host() {
        for host in [
            "http://ragon-11111111-aaaa.netbird.selfhosted:8000",
            "HTTP://RAGON-11111111-AAAA.NETBIRD.SELFHOSTED:8000",
            "http://ragon-11111111-aaaa.netbird.selfhosted.:8000",
        ] {
            assert!(at_overlay_host(host, false), "{host}");
        }
        for host in ["http://192.0.2.7:8000", "http://spark-1.local:8000"] {
            assert!(!at_overlay_host(host, false), "{host}");
            assert!(at_overlay_host(host, true), "the caller's flag still counts: {host}");
        }
    }

    /// R-3(a): a peer holding a pinned node's overlay name withholds the first probe. The overlay
    /// gate it would get must not be handed out: the next client there would meet the peer's CA
    /// and print the reset-pin advice (commands.rs `connect`, `start`).
    #[test]
    fn a_pinned_node_silent_at_its_overlay_name_is_refused_without_reset_advice() {
        let overlay = "http://ragon-11111111-aaaa.netbird.selfhosted:8000";
        let gate = || Some("https://ragon-11111111-aaaa.netbird.selfhosted:8000".to_string());
        let Unanswered::Refuse(text) = when_unanswered(overlay, "spark-1", true, true, gate()) else {
            panic!("a pinned node silent at its overlay name was not refused");
        };
        assert!(!text.contains("reset-pin") && !text.contains("set up again"), "{text}");
        assert!(text.contains("did not answer over https as node spark-1"), "{text}");
        assert!(text.contains("another peer of the network may hold the name"), "{text}");
        assert!(text.contains("Ragon does not use plain http for it"), "{text}");
        // On the LAN a pinned node that is not up yet keeps its gate.
        let lan = "http://192.0.2.7:8000";
        let lan_gate = Some("https://spark-1.local:8000".to_string());
        assert_eq!(
            when_unanswered(lan, "spark-1", false, true, lan_gate.clone()),
            Unanswered::Gate(lan_gate.unwrap())
        );
        assert_eq!(
            when_unanswered(lan, "spark-1", false, true, None),
            Unanswered::Refuse(no_downgrade_line("spark-1", None))
        );
        // A node never pinned here is used as it is, at the overlay name too.
        assert_eq!(when_unanswered(overlay, "spark-1", true, false, gate()), Unanswered::AsIs);
        assert_eq!(when_unanswered(lan, "spark-1", false, false, None), Unanswered::AsIs);
    }
}
