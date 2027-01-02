//! `ragon login`, `ragon login status`, `ragon sessions`, `ragon logout --all` and the auth line of
//! `ragon doctor` (specs/DREAMFERENCE_AUTH.md §11). The launcher handles the password forms, the
//! status and the sessions; `--device-auth`, `--with-api-key` and a plain `logout` go to Codex,
//! which this module only tells the issuer.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use base64::Engine;
use serde_json::{Value, json};

use super::strings::{self, Key, Lang};
#[path = "login.rs"]
mod login;
pub(crate) use login::{Login, NOT_A_KEY, is_ragon_key, reached};

use super::{Info, pin, prove::{Candidate, Proven}, store};

/// The OAuth client id the launcher sends; the primary records and counts it.
pub(super) const CLIENT_ID: &str = "ragon-cli";

pub(super) enum TokenRefusal {
    PasswordChangeRequired,
    WrongCredentials,
    /// Not accepted, and the server takes no password for this many seconds. It is its answer both
    /// to a wrong password and to any password typed inside the pause, so it tells neither apart.
    Paused(u64),
    RefusedInWords(String),
    /// The server signed the account in; this computer did not store it.
    NotStored(String),
    Other(String),
}

/// The words of [`TokenRefusal::Paused`]. The window reads the seconds from them (`account.ts`).
pub(super) fn paused_line(seconds: u64) -> String {
    strings::fmt_in(Lang::En, Key::SignInPaused, &[&format!("{seconds} s")])
}

impl TokenRefusal {
    fn message(self) -> String {
        match self {
            Self::PasswordChangeRequired => PASSWORD_CHANGE_LINE.to_string(),
            Self::WrongCredentials => "Wrong username or password.".to_string(),
            Self::Paused(seconds) => paused_line(seconds),
            Self::RefusedInWords(text) | Self::NotStored(text) | Self::Other(text) => text,
        }
    }
}

/// What a command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    Device,
    Key,
    Bind,
    Form,
    Look,
    Logout,
    /// The two-choice prompt.
    Screen,
    /// A password grant (or account creation) with the username given; no password on the line.
    Password {
        /// The account name.
        username: String,
        /// Create the account instead of signing in.
        create: bool,
        /// Read the password from stdin without a prompt.
        stdin: bool,
    },
    /// `--create` alone: the create form.
    CreateScreen,
    /// `ragon login status [--all]`.
    Status,
    /// `ragon login status --json`: what the desktop app's account window shows, as one JSON line.
    StatusJson,
    /// `ragon sessions [--revoke <id>]`.
    Sessions {
        /// The session to revoke, if one was named.
        revoke: Option<String>,
    },
    /// `ragon logout --all`.
    LogoutAll,
    /// Hand the arguments to Codex with the issuer set.
    Forward(Vec<String>),
}

const LOGIN_USAGE: &str = "\
usage: ragon login [--create] [--username <name> [--password-stdin]]
       ragon login --device-auth
       ragon login --with-api-key
       ragon login status [--json]
       ragon login sessions [--revoke <id>]
       ragon login --primary <name or address> [--fingerprint <fp>] [--replace [--replaces <id>]]

Signs in to your node. Without arguments it asks how.

Options:
  --create                Create an account instead of signing in
  --username <name>       The account; its password is asked for
  --password-stdin        Read the password from standard input (needs --username)
  --device-auth           Show a one-time code to approve on another device
  --with-api-key          Read an sk-ragon- key from standard input
  --primary <choice>      Sign in at this primary: its name, or its address where discovery is blocked
  --fingerprint <fp>      Confirm this primary's authority
  --replace               Agree to replace the current sign-in
  --replaces <id>         Only while that is the sign-in at the primary with this id
  --look --json           Inspect the presented primary
  --form-stdin --json     Read a sign-in or account creation form

Commands:
  status    Who is signed in here; --json is for programs
  sessions  The machines signed in as you; --revoke signs one of them out";

const LOGOUT_USAGE: &str = "\
usage: ragon logout [--all]

Signs this machine out of your node.

Options:
  --all  Sign out every machine that is signed in as you; API keys stay";

const SESSIONS_USAGE: &str = "\
usage: ragon sessions [--revoke <id>]

Lists the machines signed in as you, with the last use of each.

Options:
  --revoke <id>  Sign that machine out";

/// The usage text of `login`, `logout` or `sessions` when `args` ask for it. The launcher prints it
/// before it looks for a node, so it is there without one.
pub fn help(which: &str, args: &[String]) -> Option<&'static str> {
    args.iter().any(|arg| arg == "--help" || arg == "-h").then_some(match which {
        "login" => LOGIN_USAGE,
        "logout" => LOGOUT_USAGE,
        _ => SESSIONS_USAGE,
    })
}

/// Reads the arguments after `login` (`logout` for `logout_args`).
///
/// # Errors
/// A usage message for a flag combination the forms do not take.
pub fn parse_login(args: &[String]) -> Result<Cmd, String> {
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    match args.first().map(String::as_str) {
        Some("status") if args.len() == 2 && has("--json") => return Ok(Cmd::StatusJson),
        Some("status") if args.len() == 1 => return Ok(Cmd::Status),
        Some("status") => return Err("usage: ragon login status [--json]".into()),
        Some("sessions") => return parse_sessions(&args[1..]),
        _ => {}
    }
    if args.len() == 1 {
        match args[0].as_str() {
            "--device-auth" => return Ok(Cmd::Device),
            "--with-api-key" => return Ok(Cmd::Key),
            _ => {}
        }
    }
    let mut username = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--username" => username = Some(iter.next().ok_or("--username needs a name")?.clone()),
            "--password-stdin" | "--create" => {}
            other if other.starts_with("--username=") => username = Some(other["--username=".len()..].to_string()),
            other => return Err(format!("unknown argument `{other}` for ragon login")),
        }
    }
    let (create, stdin) = (has("--create"), has("--password-stdin"));
    match username {
        Some(username) => Ok(Cmd::Password { username, create, stdin }),
        None if stdin => Err("--password-stdin needs --username <name>".to_string()),
        None if create => Ok(Cmd::CreateScreen),
        None => Ok(Cmd::Screen),
    }
}

/// Reads the arguments after `sessions`.
///
/// # Errors
/// A usage message.
pub fn parse_sessions(args: &[String]) -> Result<Cmd, String> {
    match args {
        [] => Ok(Cmd::Sessions { revoke: None }),
        [flag, id] if flag == "--revoke" => Ok(Cmd::Sessions { revoke: Some(id.clone()) }),
        [flag] if flag.starts_with("--revoke=") => Ok(Cmd::Sessions { revoke: Some(flag["--revoke=".len()..].to_string()) }),
        _ => Err("usage: ragon sessions [--revoke <id>]".to_string()),
    }
}

/// Reads the arguments after `logout`: `--all` is the launcher's, everything else Codex's.
pub fn parse_logout(args: &[String]) -> Cmd {
    if args.iter().any(|arg| arg == "--all") {
        return Cmd::LogoutAll;
    }
    let mut forward = vec!["logout".to_string()];
    forward.extend(args.iter().cloned());
    Cmd::Forward(forward)
}

/// The arguments Codex's `login` gets for a forwarded form: `--device-auth` names the issuer.
pub fn with_issuer(mut args: Vec<String>, gate: &str) -> Vec<String> {
    if args.iter().any(|arg| arg == "--device-auth") && !args.iter().any(|arg| arg.starts_with("--experimental_issuer")) {
        args.push("--experimental_issuer".to_string());
        args.push(gate.trim_end_matches('/').to_string());
    }
    args
}

/// What running a command came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The exit status when nothing is forwarded.
    pub code: i32,
    /// Arguments to hand to Codex, issuer included, when the launcher's part is done.
    pub forward: Option<Vec<String>>,
    /// Whether this computer is signed in or bound to the primary that was just asked.
    pub(crate) bound: bool,
}

impl Outcome {
    pub(crate) fn done(code: i32) -> Self {
        Self { code, forward: None, bound: false }
    }
}

/// The model a node serves its Claude clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeModel {
    pub id: String,
    /// Its context in tokens, when the node says it.
    pub window: Option<u64>,
}

/// What a node says when a Claude client asks for its model ([`Primary::claude_model`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    Model(ClaudeModel),
    /// The key is not accepted.
    Refused,
    /// The node answers, but not as Claude's API: its switch is off, or it is older.
    NotServed,
    Failed(String),
}

/// Reads the answer to `GET /v1/models` with Claude's version header; the first entry is the
/// node's default model.
pub fn probe_answer(status: u16, body: &str) -> Probe {
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    match status {
        200 => {}
        401 => return Probe::Refused,
        404 => return Probe::NotServed,
        _ => {
            let said = json.pointer("/error/message").and_then(Value::as_str).map(|text| format!(": {text}")).unwrap_or_default();
            return Probe::Failed(format!("it answered {status}{said}"));
        }
    }
    let first = json.pointer("/data/0").unwrap_or(&Value::Null);
    match first["id"].as_str() {
        Some(id) if first["type"] == "model" => Probe::Model(ClaudeModel { id: id.to_string(), window: first["max_input_tokens"].as_u64() }),
        _ => Probe::NotServed,
    }
}

/// A connection to the node's gate: where to ask, whom to trust and which entry is ours.
pub struct Primary {
    /// The gate's base URL, without a trailing slash.
    pub gate: String,
    /// What `/ragon/v1/info` said, when the gate has one.
    pub info: Option<Info>,
    /// An endpoint without a known Ragon identity explicitly answered 404 for its info route.
    pub(super) info_not_found: bool,
    /// The node id tied to this client's pin, or this machine's id for loopback.
    pub(super) verified_node_id: Option<String>,
    home: PathBuf,
    client: reqwest::Client,
    pub(super) candidate: Option<Candidate>,
    pub(super) proof: Option<Proven>,
    pub(super) previous: Option<store::Primary>,
    agreed: bool,
}

/// This machine's node id, when it is a node.
fn own_node_id() -> Option<String> {
    ragon_node_locator::node_id_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

/// The system whose folders are read for the id that every account may read, and where they start.
fn system() -> (&'static str, PathBuf) {
    #[cfg(test)]
    if let Some(given) = TEST_SYSTEM.lock().unwrap().clone() {
        return given;
    }
    (std::env::consts::OS, PathBuf::from("/"))
}

/// What [`system`] answers in a test.
#[cfg(test)]
pub(crate) static TEST_SYSTEM: std::sync::Mutex<Option<(&'static str, PathBuf)>> = std::sync::Mutex::new(None);

/// The id of this machine's node from its public Linux Avahi service file or macOS daemon id file.
/// Returns `None` when no public id is available. Windows has no public fallback, so
/// only accounts permitted by the node-id ACL can read it via [`own_node_id`].
fn public_node_id() -> Option<String> {
    let (os, root) = system();
    let read = |path: &str| std::fs::read_to_string(root.join(path.trim_start_matches('/'))).ok();
    let id = match os {
        "linux" => advertised_node_id(&read("/etc/avahi/services/ragon-node.service")?)?.to_string(),
        "macos" => read(&format!("{}/node-id", ragon_supervisor::macos_launchd::COMMON_DIR))?.trim().to_string(),
        _ => return None,
    };
    ragon_supervisor::followed_primary::is_node_id(&id).then_some(id)
}

/// The `node` record of the node's own block in an Avahi service file (dreamference/node/node_service_file.py
/// writes it): the forge's block beside it is not the node's.
fn advertised_node_id(text: &str) -> Option<&str> {
    let block = text.split("<service>").skip(1).find(|block| block.contains("<type>_ragon-node._tcp</type>"))?;
    let block = block.split("</service>").next()?;
    block.split("<txt-record>node=").nth(1)?.split("</txt-record>").next()
}

/// Whether the node with the id `gate_id` is this machine's. Only its id says so: a gate on localhost
/// may be another machine's behind a tunnel, and an installed service need not be the one that answers.
fn is_this_machine(gate_id: &str) -> bool {
    [own_node_id, public_node_id].iter().any(|id| id().as_deref() == Some(gate_id))
}

fn http_error(error: reqwest::Error) -> anyhow::Error {
    anyhow::anyhow!("could not reach the accounts server: {error}")
}

/// Asks the gate who it is, pins its CA at first contact and builds the client Codex's own trust
/// would give: the pinned CA only.
///
/// # Errors
/// The client cannot be built or the node's certificate changed since it was pinned.
pub async fn connect(gate: &str, codex_home: &Path) -> anyhow::Result<Primary> {
    let asked = gate.trim_end_matches('/');
    let mut gate = asked.to_owned();
    let route = crate::destination::require_direct(&gate, codex_home)?;
    let bound = crate::proxy::overlay_binding().filter(|bound| bound.covers(&gate));
    if crate::proxy::is_overlay_host(&gate) && bound.is_none() { bail!("{}", super::NO_PIN_OVERLAY); }
    let builder = route.apply(reqwest::Client::builder()).no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(super::start_timeout(&gate));
    let client = match bound { Some(binding) => binding.apply(builder), None => builder }.build()?;
    let previous = store::primary(codex_home)?;
    let mut info = None;
    let mut info_not_found = false;
    let mut answered_plain = false;
    let mut requires_tls = gate.starts_with("https://");
    // A known primary over TLS is asked once, by its proof.
    let response = if requires_tls && previous.is_some() { None } else { client.get(format!("{gate}/ragon/v1/info")).send().await.ok() };
    if let Some(response) = response {
        let status = response.status();
        let body = super::document_text(response).await.unwrap_or_default();
        info_not_found = status.as_u16() == 404 && previous.is_none() && pin::trusted_at(codex_home, &super::node_label(&gate))?.is_none();
        if status.is_success() { info = super::parse_info(&body); }
        if !requires_tls && (info.as_ref().is_some_and(|i| i.accounts) || super::https_required(status.as_u16(), &body)) {
            requires_tls = true;
            answered_plain = true;
            gate = gate.replacen("http://", "https://", 1);
        }
    }
    // With a record, "no accounts" too counts only from the primary that proved itself.
    if !requires_tls && previous.is_some() {
        requires_tls = true;
        gate = gate.replacen("http://", "https://", 1);
    }
    let mut proof = None;
    let mut candidate = None;
    let mut verified_node_id = None;
    let mut public_client = client;
    if requires_tls && !info_not_found {
        let found = Candidate::discover(codex_home, &gate).await.map_err(|error| {
            // It answered over plain http just now and has no TLS: no sign-in goes there, and waiting changes nothing.
            if !answered_plain || !error.is::<super::prove::Away>() { return error; }
            let name = info.as_ref().map_or_else(|| super::node_label(asked), |info| info.node_name.clone());
            anyhow::anyhow!(https_only_line(&name, asked))
        })?;
        public_client = found.public_client();
        info = Some(found.info().clone());
        verified_node_id = Some(found.info().node_id.clone());
        proof = match &previous {
            Some(binding) if found.matches(binding) => Some(found.clone().prove(binding.clone())?),
            None => found.clone().confirm(std::env::var("RAGON_CLUSTER_FINGERPRINT").ok().as_deref()).ok(),
            _ => None,
        };
        candidate = Some(found);
    }
    Ok(Primary { gate, info, info_not_found, verified_node_id, home: codex_home.into(), client: public_client, candidate, proof, previous, agreed: false })
}

/// `ragon login status --json`: one JSON line the desktop app's account window is drawn from
/// (docs/dev/desktop.md, "Accounts"), never an error: an unreachable gate fills `error`.
///
/// `text` is the string table in `lang`, placeholders unfilled, keyed by the [`Key`] names.
/// `accounts` is the gate's info, `setup` and `local` its `GET /ragon/v1/setup` (`false` when the
/// gate has none); with accounts off, `local` is whether the gate is this machine's own. `signedIn` whether the stored entry holds a session, `user` and `role` its own claims (read offline, as `ragon
/// doctor` does), `apiKey` whether the bearer is a key rather than a session,
/// `apiKeyId` which key ([`key_mark`]) and `primaryId` the primary's own id, `null` while it does not answer.
/// A 404 for the info route on an endpoint without a known Ragon identity also confirms reachability,
/// with accounts off and no primary id.
pub async fn status_json(gate: &str, codex_home: &Path, lang: Lang) -> Value {
    match connect(gate, codex_home).await {
        Ok(primary) => status_doc(&primary, lang).await,
        Err(error) => offline_status(codex_home, super::node_label(gate), &error, lang),
    }
}

/// The status document of a primary that could not be asked; `replaced` names one whose
/// certificate changed, with the fingerprint the answer to the question repeats.
fn status_error(node: String, error: &anyhow::Error, lang: Lang) -> Value {
    let mut doc = status_base(lang);
    doc["node"] = Value::String(node);
    doc["error"] = Value::String(format!("{error:#}"));
    if let Some(replaced) = error.downcast_ref::<pin::Replaced>() {
        doc["replaced"] = json!({ "name": replaced.host, "certificate": replaced.fingerprint(), "fingerprint": super::prove::short_fingerprint(&replaced.fingerprint()) });
    }
    doc
}

pub(crate) fn offline_status(home: &Path, node: String, error: &anyhow::Error, lang: Lang) -> Value {
    let mut doc = status_error(node, error, lang);
    fill_binding_status(&mut doc, home);
    doc
}

fn fill_binding_status(doc: &mut Value, home: &Path) {
    let Ok(Some(record)) = store::primary(home) else { return };
    doc["primary"] = json!(record.primary_name);
    doc["primaryId"] = json!(record.primary_id);
    doc["fingerprint"] = json!(super::prove::short_fingerprint(&record.authority_sha256));
    if super::prove::environment_key().ok() != Some(None) { return }
    if let Ok(Some(status)) = store::status(home) {
        doc["signedIn"] = json!(status.primary.kind == Some(store::Kind::Account));
        doc["apiKey"] = json!(status.primary.kind == Some(store::Kind::Key));
        doc["apiKeyId"] = json!(status.primary.key_mark);
        doc["user"] = json!(status.user);
        doc["role"] = json!(status.role);
    }
}

fn status_base(lang: Lang) -> Value {
    let text: serde_json::Map<String, Value> =
        Key::ALL.iter().map(|key| (format!("{key:?}"), Value::String(strings::text(lang, *key).to_string()))).collect();
    json!({
        "lang": lang.code(), "text": text, "reachable": false, "accounts": false, "setup": false, "local": false,
        "node": null, "primary": null, "company": false, "passwordLogin": false, "signedIn": false, "user": null, "role": null, "apiKey": false, "primaryId": null, "apiKeyId": null, "error": null, "replaced": null, "firstTrust": null, "fingerprint": null,
    })
}

/// Which API key it is without telling the key: the start of a SHA-256, so the desktop window can see
/// that another key is in use than before.
fn key_mark(key: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::new().chain_update(b"ragon api key\0").chain_update(key.as_bytes()).finalize();
    digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

/// [`status_json`] for a gate already reached.
pub async fn status_doc(primary: &Primary, lang: Lang) -> Value {
    let mut doc = status_base(lang);
    doc["node"] = Value::String(primary.node_name());
    doc["primary"] = Value::String(primary.primary_name());
    doc["reachable"] = Value::Bool(primary.info.is_some() || primary.info_not_found);
    if let Some(info) = &primary.info {
        doc["accounts"] = Value::Bool(info.accounts);
        doc["primaryId"] = Value::String(info.primary_id.clone());
    }
    if doc["accounts"] == Value::Bool(true)
        && let Some(setup) = primary.setup().await
    {
        doc["setup"] = Value::Bool(setup.open);
        doc["local"] = Value::Bool(setup.local);
        doc["company"] = Value::Bool(setup.company);
        doc["passwordLogin"] = Value::Bool(setup.password_login);
    } else if let Some(info) = &primary.info
        && !info.accounts
    {
        // With accounts off the gate has no setup page: the primary is this machine when it
        // names this machine's own id and follows no other, whichever account asks.
        doc["local"] = Value::Bool(info.follows.is_none() && is_this_machine(&info.node_id));
    }
    fill_binding_status(&mut doc, &primary.home);
    if let Some(candidate) = &primary.candidate {
        let identity = candidate.description();
        match &primary.previous {
            None => doc["firstTrust"] = identity,
            Some(bound) if !candidate.matches(bound) => {
                if let Err(error) = candidate.clone().prove(bound.clone()) {
                    doc["error"] = json!(error.to_string());
                    if !candidate.door_unavailable(bound) { doc["replaced"] = identity; }
                }
                return doc;
            }
            _ => {}
        }
    }
    if !doc["reachable"].as_bool().unwrap_or(false) { return doc }
    let entry = primary.entry();
    let session = entry.as_ref().and_then(|e| e.pointer("/tokens/access_token")).and_then(Value::as_str).is_some_and(|t| !t.is_empty());
    if session && let Some((user, role)) = entry.as_ref().and_then(claims_of) {
        doc["user"] = Value::String(user);
        doc["role"] = Value::String(role);
    }
    doc["signedIn"] = Value::Bool(session);
    let key = if session { None } else { primary.bearer() };
    doc["apiKey"] = Value::Bool(key.is_some());
    doc["apiKeyId"] = key.map_or(Value::Null, |key| Value::String(key_mark(&key)));
    doc
}

async fn get_text(client: &reqwest::Client, url: &str) -> Option<String> {
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.text().await.ok()
}

impl Primary {
    /// The key of this primary's entry in `auth.json`.
    pub fn primary_id(&self) -> String {
        self.info.as_ref().map_or_else(|| super::node_label(&self.gate), |info| info.primary_id.clone())
    }

    /// The primary's display name.
    pub fn primary_name(&self) -> String {
        self.info.as_ref().map_or_else(|| super::node_label(&self.gate), |info| info.primary_name.clone())
    }

    /// The node's display name.
    pub fn node_name(&self) -> String {
        self.info.as_ref().map_or_else(|| super::node_label(&self.gate), |info| info.node_name.clone())
    }

    pub(super) fn confirm_start(&mut self, home: &Path, interactive: bool, unattended: bool) -> anyhow::Result<&Proven> {
        let candidate = self.candidate.clone().context("The primary did not present its identity.")?;
        let proof = if let Some(previous) = &self.previous {
            let proof = candidate.prove(previous.clone())?;
            if !unattended { proof.remember_authority(home)?; }
            proof
        } else {
            let fingerprint = std::env::var("RAGON_CLUSTER_FINGERPRINT").ok();
            let confirmed = candidate.clone().confirm(fingerprint.as_deref());
            let proof = match confirmed {
                Ok(proof) => proof,
                Err(_) if interactive && !unattended && fingerprint.is_none() => {
                    let mut line = String::new();
                    eprint!("{} [y/N] ", strings::fmt(Key::TrustAsk, &[&candidate.info().primary_name, &candidate.fingerprint()]));
                    std::io::stderr().flush()?;
                    std::io::stdin().read_line(&mut line)?;
                    anyhow::ensure!(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"), strings::t(Key::NothingChanged));
                    let fp = candidate.fingerprint();
                    candidate.confirm(Some(&fp))?
                }
                Err(error) => return Err(error.context("To confirm the primary, use ragon login --fingerprint or set RAGON_CLUSTER_FINGERPRINT.")),
            };
            if !unattended { proof.bind(home, None, false)?; }
            proof
        };
        Ok(self.proof.insert(proof))
    }

    pub(super) fn proven(&self) -> anyhow::Result<&Proven> {
        self.proof.as_ref().context("Sign in at this primary to confirm its authority.")
    }

    /// Why the stored sign-in is not used here: this computer knows a primary, and the one asked did
    /// not prove itself as that.
    fn unproven(&self) -> Option<anyhow::Error> {
        let (bound, candidate) = (self.previous.as_ref()?, self.candidate.as_ref()?);
        if self.proof.is_some() { return None; }
        candidate.clone().prove(bound.clone()).err()
    }

    fn entry(&self) -> Option<Value> {
        self.proof.as_ref()?.entry(&self.home)
    }

    fn bearer(&self) -> Option<String> {
        self.proof.as_ref()?.bearer(&self.home)
    }

    /// The key stored for this primary by `ragon login --with-api-key`, when there is no session.
    pub fn stored_key(&self) -> Option<String> {
        let entry = self.entry()?;
        let text = |pointer: &str| entry.pointer(pointer).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
        if text("/tokens/access_token").is_some() { None } else { text("/OPENAI_API_KEY") }
    }

    /// The signed-in user's access token, renewed when the gate no longer takes it.
    pub async fn session_token(&self) -> Option<String> {
        let response = self.authed(reqwest::Method::GET, "/ragon/v1/users/me").await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        self.entry()?.pointer("/tokens/access_token")?.as_str().filter(|v| !v.is_empty()).map(str::to_string)
    }

    /// Makes a key of the signed-in user's; `None` when a live key has that name already.
    ///
    /// # Errors
    /// The gate cannot be reached or refuses.
    pub async fn new_key(&self, name: &str) -> anyhow::Result<Option<String>> {
        let response = self.authed_json(reqwest::Method::POST, "/ragon/v1/users/me/keys", Some(json!({ "name": name }))).await?;
        let status = response.status().as_u16();
        let json: Value = response.json().await.unwrap_or(Value::Null);
        if status == 409 {
            return Ok(None);
        }
        match json.get("key").and_then(Value::as_str) {
            Some(key) if status == 200 => Ok(Some(key.to_string())),
            _ => bail!("{} did not make a key: it answered {status}.", self.primary_name()),
        }
    }

    /// Asks the node for its model with KEY, as a Claude client does. The node lists its model for
    /// any key, so an empty message, which it checks the key of and then turns down, asks about KEY.
    ///
    /// # Errors
    /// The gate cannot be reached.
    pub async fn claude_model(&self, key: &str) -> anyhow::Result<Probe> {
        let ask = |request: reqwest::RequestBuilder| request.bearer_auth(key).header("anthropic-version", "2023-06-01").send();
        let response = ask(self.proven()?.request(reqwest::Method::GET, "/v1/models")?).await.map_err(http_error)?;
        let status = response.status().as_u16();
        let found = probe_answer(status, &response.text().await.unwrap_or_default());
        if !matches!(found, Probe::Model(_)) {
            return Ok(found);
        }
        let empty = self.proven()?.request(reqwest::Method::POST, "/v1/messages")?.json(&json!({}));
        let refused = ask(empty).await.map_err(http_error)?.status() == reqwest::StatusCode::UNAUTHORIZED;
        Ok(if refused { Probe::Refused } else { found })
    }

    /// The primary's update script; `None` when it refuses to hand one out.
    ///
    /// # Errors
    /// The gate cannot be reached, or answers anything else.
    pub async fn update_script(&self, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let name = self.primary_name();
        let response = self.client.get(format!("{}{path}", self.gate)).send().await.with_context(|| format!("could not reach {name}"))?;
        match response.status().as_u16() {
            200 => Ok(Some(response.bytes().await.with_context(|| format!("{name} did not finish its answer"))?.to_vec())),
            403 => Ok(None),
            status => bail!("{name} has no update script: it answered {status}."),
        }
    }

    /// The file with the CA this connection trusts, for a client that needs it too.
    pub fn ca_file(&self) -> Option<PathBuf> {
        self.proof.as_ref()?.ca_file(&self.home).ok()
    }

    async fn refresh(&self) -> bool {
        match self.proof.as_ref() {
            Some(proof) => proof.refresh(&self.home).await,
            None => false,
        }
    }

    /// A request with this machine's bearer; one refresh and retry when the gate says it expired.
    async fn authed(&self, method: reqwest::Method, path: &str) -> anyhow::Result<reqwest::Response> {
        self.authed_json(method, path, None).await
    }

    /// [`Primary::authed`] with a JSON body.
    async fn authed_json(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> anyhow::Result<reqwest::Response> {
        let Some(bearer) = self.bearer() else { bail!("not signed in") };
        let send = |bearer: String| -> anyhow::Result<_> {
            let request = self.proven()?.request(method.clone(), path)?.bearer_auth(bearer);
            Ok(match &body { Some(body) => request.json(body), None => request }.send())
        };
        let response = send(bearer)?.await.map_err(http_error)?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED && self.refresh().await
            && let Some(bearer) = self.bearer()
        {
            return send(bearer)?.await.map_err(http_error);
        }
        Ok(response)
    }

    async fn token_request(&self, path: &str, body: Value) -> anyhow::Result<Result<Value, TokenRefusal>> {
        // A password never goes to another machine over plain HTTP (AUTH §6).
        if super::plain_to_another_machine(&self.gate) {
            return Ok(Err(TokenRefusal::Other(https_only_line(&self.primary_name(), &self.gate))));
        }
        let response = self.proven()?.request(reqwest::Method::POST, path)?.json(&body).send().await.map_err(http_error)?;
        let status = response.status();
        let pause = response.headers().get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()?.trim().parse::<u64>().ok()).filter(|seconds| *seconds > 0);
        let text = response.text().await.unwrap_or_default();
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() && json.get("access_token").is_some() {
            return Ok(Ok(json));
        }
        let code = json.get("error").and_then(Value::as_str).unwrap_or("");
        if status.as_u16() == 400 && code == "password_change_required" && path == "/oauth/token" {
            return Ok(Err(TokenRefusal::PasswordChangeRequired));
        }
        if path == "/oauth/token" && matches!(status.as_u16(), 400 | 401) && code == "invalid_grant" {
            return Ok(Err(pause.map_or(TokenRefusal::WrongCredentials, TokenRefusal::Paused)));
        }
        if status.as_u16() == 400 && code == "invalid_request" && path == "/oauth/token" && body.get("new_password").is_some() {
            let description = json.get("error_description").and_then(Value::as_str).filter(|text| !text.is_empty())
                .unwrap_or("The accounts server refused the new password.");
            return Ok(Err(TokenRefusal::RefusedInWords(description.to_string())));
        }
        Ok(Err(TokenRefusal::Other(match (status.as_u16(), code) {
            (_, "password_change_required") => PASSWORD_CHANGE_LINE.to_string(),
            (409, _) => "That username is taken.".to_string(),
            (400 | 422, _) if path.contains("/users") => "Usernames are 1-32 letters, digits, '.', '_' or '-'.".to_string(),
            (400 | 401, _) if body.get("new_password").is_none() => "Wrong username or password.".to_string(),
            (403, _) if super::https_required(403, &text) => https_only_line(&self.primary_name(), &self.gate),
            (code, _) => format!("{} answered {code}.", self.primary_name()),
        })))
    }

    /// Signs in with the password grant and stores the entry.
    ///
    /// # Errors
    /// The accounts server is unreachable or the entry cannot be written; a refusal is `Ok(Err(text))`.
    pub async fn sign_in(&self, username: &str, password: &str) -> anyhow::Result<Result<(), String>> {
        Ok(self.password_sign_in(username, password, false, None).await?.map_err(TokenRefusal::message))
    }

    /// Desktop password grants use the browser's source restriction and failure counter.
    /// The issued credential keeps the launcher's client id.
    pub(super) async fn password_sign_in(
        &self, username: &str, password: &str, desktop: bool, new_password: Option<&str>,
    ) -> anyhow::Result<Result<(), TokenRefusal>> {
        let mut body = json!({
            "grant_type": "password", "username": username, "password": password,
            "client_id": CLIENT_ID, "machine": machine_name(),
        });
        if desktop {
            body["surface"] = json!("desktop");
        }
        if let Some(new_password) = new_password {
            body["new_password"] = json!(new_password);
        }
        self.store(self.token_request("/oauth/token", body).await?).await
    }

    /// Creates the account and stores the entry.
    ///
    /// # Errors
    /// As [`Primary::sign_in`].
    pub async fn create_account(&self, username: &str, password: &str) -> anyhow::Result<Result<(), String>> {
        self.create_account_for(username, password, false).await
    }

    pub(super) async fn create_account_for(&self, username: &str, password: &str, desktop: bool) -> anyhow::Result<Result<(), String>> {
        let mut body = json!({ "username": username, "password": password, "client_id": CLIENT_ID, "machine": machine_name() });
        if desktop { body["surface"] = json!("desktop"); }
        // An account that would then not be stored is not created either.
        if !self.agreed && self.entry().is_some() && self.identity().is_none_or(|(user, _)| user != username) {
            return Ok(Err(strings::fmt(Key::OtherAccount, &[&self.primary_name()])));
        }
        Ok(self.store(self.token_request("/ragon/v1/users", body).await?).await?.map_err(TokenRefusal::message))
    }

    async fn store(&self, tokens: Result<Value, TokenRefusal>) -> anyhow::Result<Result<(), TokenRefusal>> {
        let tokens = match tokens {
            Ok(tokens) => tokens,
            Err(text) => return Ok(Err(text)),
        };
        let text = |key: &str| tokens.get(key).and_then(Value::as_str).unwrap_or_default();
        let entry = super::token_entry(text("id_token"), text("access_token"), text("refresh_token"));
        let peer = self.proven()?;
        Ok(if peer.save(&self.home, self.previous.as_ref(), &entry, self.agreed).await? {
            Ok(())
        } else {
            Err(TokenRefusal::NotStored(strings::fmt(Key::OtherAccount, &[&self.primary_name()])))
        })
    }

    /// What the gate's `GET /ragon/v1/setup` says: whether the node still needs its first account
    /// and whether this caller is on the node itself. `None` when the gate has no such page.
    pub async fn setup(&self) -> Option<super::Setup> {
        let text = get_text(&self.client, &format!("{}/ragon/v1/setup", self.gate)).await?;
        super::parse_setup(&text)
    }

    /// The username and role in the id token of this primary's stored entry.
    pub fn identity(&self) -> Option<(String, String)> {
        claims_of(&self.entry()?)
    }

    /// What the gate says of this machine's bearer, after one refresh when it was refused.
    async fn me(&self) -> Me {
        let Ok(response) = self.authed(reqwest::Method::GET, "/ragon/v1/users/me").await else { return Me::Unreachable };
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            // A secondary whose primary is down answers 401 "authentication server unreachable".
            let body = response.json::<Value>().await.unwrap_or(Value::Null);
            let down = body.pointer("/error/message").and_then(Value::as_str) == Some("authentication server unreachable");
            return if down { Me::Unreachable } else { Me::Refused };
        }
        if !response.status().is_success() {
            return Me::Unreachable;
        }
        let Ok(json) = response.json::<Value>().await else { return Me::Unreachable };
        let field = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_string);
        field("username").map_or(Me::Unreachable, |user| Me::Known(user, field("role").unwrap_or_else(|| "user".to_string())))
    }
}

/// [`Primary::me`]'s answer.
enum Me {
    /// The bearer is good: the username and role.
    Known(String, String),
    /// The bearer was refused and could not be refreshed: the session is over.
    Refused,
    /// No answer.
    Unreachable,
}

pub(crate) fn machine_name() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// `(username, role)` from an entry's id token, without asking the gate. The account service signs the
/// role as the plan type (accounts_jwt.py); there is no top-level `role` claim.
pub fn claims_of(entry: &Value) -> Option<(String, String)> {
    let token = entry.pointer("/tokens/id_token")?.as_str()?;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let name = ["preferred_username", "username", "sub"].iter().find_map(|k| claims.get(*k)?.as_str())?;
    let role = claims.pointer("/https:~1~1api.openai.com~1auth/chatgpt_plan_type").and_then(Value::as_str).unwrap_or("user");
    Some((name.to_string(), role.to_string()))
}

/// The sign-in this computer keeps, told without asking the primary; `None` when it knows no primary.
pub(super) fn stored_line(home: &Path) -> Option<String> {
    let bound = store::primary(home).ok()??;
    if super::prove::environment_key().ok() != Some(None) { return Some("Using API key".to_string()); }
    let stored = store::status(home).ok().flatten();
    Some(match (bound.kind, stored.and_then(|status| Some((status.user?, status.role?)))) {
        (None, _) => "Not signed in. Run ragon login.".to_string(),
        (Some(store::Kind::Key), _) => format!("Using API key at {}", bound.primary_name),
        (Some(store::Kind::Account), Some((user, role))) => format!("Signed in as {user} ({role}) at {}", bound.primary_name),
        (Some(store::Kind::Account), None) => format!("Signed in at {}", bound.primary_name),
    })
}

/// `ragon login status`: the line and the exit status.
pub async fn status_line(primary: &Primary) -> (String, i32) {
    if let Some(error) = primary.unproven() {
        return (format!("{}\n{error:#}", stored_line(&primary.home).unwrap_or_default()), 1);
    }
    let entry = primary.entry();
    let key_only = entry.as_ref().map_or(true, |e| e.pointer("/tokens/access_token").and_then(Value::as_str).is_none_or(str::is_empty))
        && primary.bearer().is_some();
    if entry.is_none() && primary.bearer().is_none() {
        let line = if primary.info.as_ref().is_some_and(|info| !info.accounts) {
            strings::t(Key::NoAccounts)
        } else {
            "Not signed in. Run ragon login."
        };
        return (line.to_string(), 1);
    }
    let me = primary.me().await;
    let offline = entry.as_ref().and_then(claims_of);
    let node = primary.node_name();
    let mut suffix = String::new();
    if primary.primary_name() != node {
        suffix = format!(" (accounts kept by {})", primary.primary_name());
    }
    if matches!(me, Me::Refused) {
        if key_only {
            return (format!("API key refused at {node}{suffix}. Run ragon login."), 1);
        }
        // Neither the launcher nor Codex can refresh it: saying "signed in" would be wrong (G3).
        return (format!("Session expired at {node}{suffix}. Run ragon login."), 1);
    }
    let live = match me {
        Me::Known(user, role) => Some((user, role)),
        Me::Refused | Me::Unreachable => None,
    };
    let reachable = live.is_some();
    let who = live.or(offline);
    let line = match (who, key_only) {
        (Some((user, _)), true) => format!("Using API key as {user}"),
        (None, true) => "Using API key".to_string(),
        (Some((user, role)), false) => format!("Signed in as {user} ({role}) at {node}{suffix}"),
        (None, false) => format!("Signed in at {node}{suffix}"),
    };
    let line = if reachable { line } else { format!("{line} (authentication server unreachable)") };
    (line, 0)
}

/// The auth line of `ragon doctor`, read from the entry alone.
pub fn doctor_line(codex_home: &Path, primary_name: Option<&str>) -> String {
    let saved = store::status(codex_home).ok().flatten();
    let who = saved.as_ref().and_then(|s| Some((s.user.as_ref()?, s.role.as_ref()?)));
    match (who, primary_name) {
        (Some((user, role)), Some(name)) => format!("signed in as {user} ({role}) at {name}"),
        (Some((user, role)), None) => format!("signed in as {user} ({role})"),
        (None, _) if saved.is_some() => "signed in with an API key".to_string(),
        _ => "not signed in (run ragon login)".to_string(),
    }
}

/// Reads one line; a terminal's password is read without echo.
///
/// # Errors
/// The input ends.
pub fn read_line(input: &mut dyn BufRead) -> anyhow::Result<String> {
    let mut line = String::new();
    if input.read_line(&mut line)? == 0 {
        bail!("input ended");
    }
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

#[cfg(unix)]
fn with_echo_off<T>(body: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    // SAFETY: termios calls on stdin with a zeroed struct the call fills; the old state is restored.
    unsafe {
        let mut old: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &raw mut old) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut quiet = old;
        quiet.c_lflag &= !libc::ECHO;
        if libc::tcsetattr(0, libc::TCSANOW, &raw const quiet) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = body();
        if libc::tcsetattr(0, libc::TCSANOW, &raw const old) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        result
    }
}

#[cfg(windows)]
fn with_echo_off<T>(body: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };

    // SAFETY: the mode word is initialized, and the standard input handle is checked before use.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        if handle == 0 || handle == INVALID_HANDLE_VALUE {
            bail!("Cannot hide password input on this terminal.");
        }
        let mut mode = 0;
        if GetConsoleMode(handle, &mut mode) == 0
            || SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let result = body();
        if SetConsoleMode(handle, mode) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        result
    }
}

#[cfg(not(any(unix, windows)))]
fn with_echo_off<T>(_body: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    bail!("Cannot hide password input on this terminal.")
}

fn prompt(out: &mut dyn Write, input: &mut dyn BufRead, label: &str, secret: bool, tty: bool) -> anyhow::Result<String> {
    write!(out, "{label}")?;
    out.flush()?;
    let line = if secret && tty { with_echo_off(|| read_line(input)) } else { read_line(input) };
    if secret && tty {
        writeln!(out)?;
    }
    line
}

/// Where the commands run: the gate, the home, the input and the output; `tty` says whether the
/// password may be asked for with a prompt.
pub struct Io<'a> {
    /// The input the forms and `--password-stdin` read.
    pub input: &'a mut dyn BufRead,
    /// Where lines go.
    pub out: &'a mut dyn Write,
    /// Whether stdin is a terminal.
    pub tty: bool,
}

async fn finish_sign_in(primary: &Primary, result: anyhow::Result<Result<(), String>>, io: &mut Io<'_>, created: bool) -> anyhow::Result<i32> {
    match result? {
        Ok(()) => {
            let (line, _) = status_line(primary).await;
            writeln!(io.out, "{line}")?;
            if created && primary.entry().as_ref().and_then(claims_of).is_some_and(|(_, role)| role == "admin") {
                writeln!(
                    io.out,
                    "You are the first user of {} and its admin. Others can create accounts at the login screen; /users manages them.",
                    primary.primary_name()
                )?;
            }
            Ok(0)
        }
        Err(text) => {
            writeln!(io.out, "{text}")?;
            Ok(1)
        }
    }
}

async fn terminal_password_sign_in(
    primary: &Primary,
    username: &str,
    password: &str,
    interactive: bool,
    io: &mut Io<'_>,
) -> anyhow::Result<Result<(), String>> {
    if password.is_empty()
        && !primary.info.as_ref().is_some_and(|info| {
            crate::host_is_local(&primary.gate) && is_this_machine(&info.node_id)
        })
    {
        return Ok(Err(REMOTE_EMPTY_PASSWORD.into()));
    }
    let result = primary.password_sign_in(username, password, false, None).await?;
    if !matches!(result, Err(TokenRefusal::PasswordChangeRequired)) {
        return Ok(result.map_err(TokenRefusal::message));
    }
    if !interactive {
        return Ok(Err("Run ragon login in a terminal without --password-stdin to choose a new password.".into()));
    }
    let replacement = loop {
        let first = prompt(io.out, io.input, "New password: ", true, io.tty)?;
        let second = prompt(io.out, io.input, "Confirm new password: ", true, io.tty)?;
        if first == second {
            break first;
        }
        writeln!(io.out, "The passwords do not match. Try again.")?;
    };
    Ok(primary.password_sign_in(username, password, false, Some(&replacement)).await?.map_err(|why| {
        match why {
            TokenRefusal::RefusedInWords(_) => "The accounts server refused the new password. Choose a different one and try again.".into(),
            other => other.message(),
        }
    }))
}

async fn account_form(primary: &Primary, io: &mut Io<'_>, create: bool) -> anyhow::Result<i32> {
    let username = prompt(io.out, io.input, "Username: ", false, io.tty)?;
    account_form_for(primary, io, &username, create).await
}

async fn account_form_for(primary: &Primary, io: &mut Io<'_>, username: &str, create: bool) -> anyhow::Result<i32> {
    let password = prompt(io.out, io.input, "Password: ", true, io.tty)?;
    if create {
        let again = prompt(io.out, io.input, "Confirm password: ", true, io.tty)?;
        if again != password {
            writeln!(io.out, "The passwords do not match.")?;
            return Ok(1);
        }
        if password.is_empty() {
            let answer = prompt(io.out, io.input, "Continue without a password? [y/N] ", false, io.tty)?;
            if !answer.trim().eq_ignore_ascii_case("y") {
                return Ok(1);
            }
        }
        let result = primary.create_account(username, &password).await;
        return finish_sign_in(primary, result, io, true).await;
    }
    let result = terminal_password_sign_in(primary, username, &password, io.tty, io).await;
    finish_sign_in(primary, result, io, false).await
}

/// Runs a launcher-handled `login` command.
///
/// # Errors
/// The accounts server cannot be reached or the home cannot be written.
pub async fn run_login(primary: &Primary, cmd: Cmd, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    if asks_for_a_password(&cmd) && super::plain_to_another_machine(&primary.gate) {
        // Said before anything is typed: the password would cross the network in the clear.
        writeln!(io.out, "{}", https_only_line(&primary.primary_name(), &primary.gate))?;
        return Ok(Outcome::done(1));
    }
    let code = match cmd {
        Cmd::Screen => {
            writeln!(io.out, "Sign in to {}", primary.node_name())?;
            if primary.primary_name() != primary.node_name() {
                writeln!(io.out, "(accounts kept by {})", primary.primary_name())?;
            }
            if super::client_password_first() {
                writeln!(io.out, "{}", strings::t(Key::OtherSignInWaysLine))?;
                let username = prompt(io.out, io.input, "Username: ", false, io.tty)?;
                if !username.is_empty() && username != "\x1b" {
                    return Ok(Outcome::done(account_form_for(primary, io, &username, false).await?));
                }
            }
            let setup = primary.setup().await;
            let create = setup.as_ref().is_none_or(|setup| setup.create_account);
            let company = setup.as_ref().is_some_and(|setup| setup.company);
            writeln!(io.out, "  1. Sign in to {}", primary.primary_name())?;
            if create {
                writeln!(io.out, "  2. Create an account on {}", primary.primary_name())?;
            }
            writeln!(io.out, "  3. Sign in with a device code (ragon login --device-auth)")?;
            writeln!(io.out, "  4. Provide your own API key (ragon login --with-api-key)")?;
            if company {
                writeln!(io.out, "  5. {}", strings::t(Key::CompanySignIn))?;
            }
            let choices = match (create, company) {
                (true, false) => "1-4",
                (true, true) => "1-5",
                (false, false) => "1, 3 or 4",
                (false, true) => "1, 3, 4 or 5",
            };
            let choice = prompt(io.out, io.input, &format!("Choose {choices}: "), false, io.tty)?;
            match choice.trim() {
                "1" => account_form(primary, io, false).await?,
                "2" if create => account_form(primary, io, true).await?,
                "3" => return login::device(primary, io).await.map(Outcome::done),
                "4" => return login::key(primary, io).await.map(Outcome::done),
                "5" if company => return login::device(primary, io).await.map(Outcome::done),
                _ => {
                    writeln!(io.out, "Choose one of the listed sign-in methods.")?;
                    1
                }
            }
        }
        Cmd::CreateScreen => account_form(primary, io, true).await?,
        Cmd::Password { username, create, stdin } => {
            let password = if stdin { read_line(io.input)? } else { prompt(io.out, io.input, "Password: ", true, io.tty)? };
            let result = if create {
                primary.create_account(&username, &password).await
            } else {
                terminal_password_sign_in(primary, &username, &password, io.tty && !stdin, io).await
            };
            finish_sign_in(primary, result, io, create).await?
        }
        Cmd::Status => {
            let (line, code) = status_line(primary).await;
            writeln!(io.out, "{line}")?;
            // The line of an unproven primary names its certificate already.
            if primary.unproven().is_none() && let Some(candidate) = &primary.candidate {
                writeln!(io.out, "{}", candidate.fingerprint())?;
            }
            code
        }
        Cmd::StatusJson => {
            writeln!(io.out, "{}", status_doc(primary, Lang::detect()).await)?;
            0
        }
        Cmd::Device => login::device(primary, io).await?,
        Cmd::Key => login::key(primary, io).await?,
        Cmd::Look | Cmd::Form | Cmd::Bind | Cmd::Logout => bail!("Unexpected sign-in operation."),
        Cmd::Sessions { revoke } => sessions(primary, revoke.as_deref(), io).await?,
        Cmd::LogoutAll => logout_all(primary, io).await?,
        Cmd::Forward(args) => return Ok(Outcome { code: 0, forward: Some(with_issuer(args, &primary.gate)), bound: false }),
    };
    Ok(Outcome::done(code))
}

/// Lists the user's sessions, or revokes one by the numeric id the list prints.
async fn sessions(primary: &Primary, revoke: Option<&str>, io: &mut Io<'_>) -> anyhow::Result<i32> {
    if let Some(error) = primary.unproven() { return Err(error); }
    if primary.bearer().is_none() {
        writeln!(io.out, "Not signed in. Run ragon login.")?;
        return Ok(1);
    }
    if let Some(id) = revoke {
        // `..` would fold the URL into the account's own, which DELETE removes.
        if !super::slash::session_id_ok(id) {
            writeln!(io.out, "{id} is not a session id.")?;
            return Ok(1);
        }
        let response = primary.authed(reqwest::Method::DELETE, &format!("/ragon/v1/users/me/sessions/{id}")).await?;
        if response.status().is_success() {
            writeln!(io.out, "Revoked session {id}.")?;
            return Ok(0);
        }
        writeln!(io.out, "Could not revoke {id}: {} answered {}.", primary.primary_name(), response.status().as_u16())?;
        return Ok(1);
    }
    let response = primary.authed(reqwest::Method::GET, "/ragon/v1/users/me/sessions").await?;
    if !response.status().is_success() {
        writeln!(io.out, "Could not list sessions: {} answered {}.", primary.primary_name(), response.status().as_u16())?;
        return Ok(1);
    }
    let doc: Value = response.json().await.unwrap_or(Value::Null);
    // The accounts service's shape (accounts_store.py `sessions`, accounts_oauth.py `session_list`):
    // {"sessions": [{"id": <integer>, "client_id", "machine", "created", "last_use": <number|null>, "current"}]}.
    let sessions = doc.get("sessions").and_then(Value::as_array).cloned().or_else(|| doc.as_array().cloned()).unwrap_or_default();
    for item in sessions {
        writeln!(io.out, "{}", super::slash::session_line(&item))?;
    }
    Ok(0)
}

/// `ragon logout --all`: revokes every session of the user, then the normal logout is Codex's.
async fn logout_all(primary: &Primary, io: &mut Io<'_>) -> anyhow::Result<i32> {
    if let Some(error) = primary.unproven() { return Err(error); }
    if primary.bearer().is_some() {
        let response = primary.authed(reqwest::Method::DELETE, "/ragon/v1/users/me/sessions").await?;
        if response.status().is_success() {
            writeln!(io.out, "Revoked every session of this account on every machine; API keys are kept.")?;
        } else if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            writeln!(io.out, "Could not revoke the sessions: {} answered {}.", primary.primary_name(), response.status().as_u16())?;
            return Ok(1);
        }
    }
    Ok(0)
}

/// A logout ends the sign-in it found; one that another program made meanwhile stays.
fn signed_in_meanwhile(io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    writeln!(io.out, "Another sign-in was made meanwhile and is still there. To end it too, run ragon logout again.")?;
    Ok(Outcome::done(1))
}

/// Runs a whole `login`/`logout`/`sessions` command: parse, connect, run.
///
/// `which` is `"login"`, `"logout"` or `"sessions"`; `args` follow it.
///
/// # Errors
/// A usage message is printed and answered as status 2; connection and file errors come back.
pub async fn run(which: &str, args: &[String], gate: &str, codex_home: &Path, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    if which == "login" {
        return match Login::parse(args) {
            Ok(login) => login.run(gate, codex_home, io).await,
            Err(usage) => {
                writeln!(io.out, "{usage}")?;
                Ok(Outcome::done(2))
            }
        };
    }
    // `ragon sync` is Unix only, so a Windows device has no pairing to restore.
    #[cfg(not(unix))]
    let pair_sync: Option<&str> = None;
    #[cfg(unix)]
    let pair_sync = if which == "logout" {
        ragon_sync::config::DeviceFile::load(codex_home).map(|device| {
            if device.local {
                "To pair sync again, run `ragon sync enable`."
            } else {
                "To pair sync again, run `ragon web pair` on your node, then `ragon sync enable` on this device."
            }
        })
    } else {
        None
    };
    if which == "logout" && args.is_empty() {
        if let Some(record) = store::primary(codex_home)? {
            // The primary ends the session too when it answers; signing out here never waits on it.
            let session = login::session_to_end(gate, codex_home, &record).await;
            let removed = store::sign_out(codex_home, &record)?;
            let ended = match session {
                Some(request) => request.send().await.is_ok_and(|answer| answer.status().is_success()),
                None => record.kind != Some(store::Kind::Account),
            };
            if !removed && store::primary(codex_home)?.is_some() {
                return signed_in_meanwhile(io);
            }
            writeln!(io.out, "Signed out.")?;
            if !ended {
                writeln!(io.out, "{}", strings::fmt(Key::FormerSessionStays, &[&record.primary_name]))?;
            }
        } else {
            if !store::sign_out_unbound(codex_home)? && store::primary(codex_home)?.is_some() {
                return signed_in_meanwhile(io);
            }
            writeln!(io.out, "Signed out.")?;
        }
        if let Some(hint) = pair_sync { writeln!(io.out, "{hint}")?; }
        return Ok(Outcome::done(0));
    }
    let cmd = match which {
        "login" => parse_login(args),
        "logout" => Ok(parse_logout(args)),
        _ => parse_sessions(args),
    };
    let cmd = match cmd {
        Ok(cmd) => cmd,
        Err(usage) => {
            writeln!(io.out, "{usage}")?;
            return Ok(Outcome::done(2));
        }
    };
    if let Cmd::StatusJson = cmd {
        writeln!(io.out, "{}", status_json(gate, codex_home, Lang::detect()).await)?;
        return Ok(Outcome::done(0));
    }
    let primary = connect(gate, codex_home).await?;
    if let Cmd::LogoutAll = cmd {
        let code = logout_all(&primary, io).await?;
        if code == 0 && let Some(bound) = &primary.previous && store::sign_out(codex_home, bound)?
            && let Some(hint) = pair_sync
        {
            writeln!(io.out, "{hint}")?;
        }
        return Ok(Outcome::done(code));
    }
    run_login(&primary, cmd, io).await
}

/// The chat kind of the Signal bridge, which `ragon signal setup` pairs (not a chat bridge's bot).
pub const SIGNAL_KIND: &str = "signal";

/// The exit status of `ragon pair signal` against a node without accounts: the bridge pairs with
/// `ragon web` by a device cookie, as before.
pub const PAIR_NO_ACCOUNTS: i32 = 3;

/// `ragon pair signal --identity +NUMBER --remove`, what `ragon signal remove` and a failed setup run:
/// ends the signed-in user's binding of that Signal account, which also revokes its key.
/// An owner-named binding requires accounts to be enabled before removal.
#[cfg(any(unix, windows))]
async fn unbind_signal(identity: &str, owner: Option<&str>, gate: &str, codex_home: &Path, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    let by_hand = match owner {
        Some(owner) => format!("Sign in as {owner} and remove Signal {identity} on the Account page under Bindings."),
        None => format!("Signal {identity} may still be bound to your account: remove it on the Account page under Bindings."),
    };
    if super::gate_accounts_lenient(gate).await == Some(false) {
        if let Some(owner) = owner {
            writeln!(
                io.out,
                "Accounts are disabled. On the node, set [accounts] enabled = true in \
                 ~/.config/dreamference/config.toml, run `ragon-admin server start`, then sign in as {owner} and retry `ragon signal remove`. \
                 A non-empty DREAMFERENCE_ACCOUNTS_ENABLED in the server start environment overrides the file. Set it to 1 there to enable accounts. \
                 After removal, you can restore the previous setting and run `ragon-admin server start` again."
            )?;
            return Ok(Outcome::done(1));
        }
        return Ok(Outcome::done(0));
    }
    let primary = connect(gate, codex_home).await?;
    let Some(mut bearer) = primary.bearer() else {
        writeln!(io.out, "Not signed in. {by_hand}")?;
        return Ok(Outcome::done(1));
    };
    let proven = primary.proven()?;
    let get_owner = |token: &str| -> anyhow::Result<_> {
        Ok(proven.request(reqwest::Method::GET, "/ragon/v1/users/me")?.bearer_auth(token).send())
    };
    if let Some(owner) = owner {
        let mut response = get_owner(&bearer)?.await.map_err(http_error)?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED
            && primary.refresh().await
            && let Some(refreshed) = primary.bearer()
        {
            bearer = refreshed;
            response = get_owner(&bearer)?.await.map_err(http_error)?;
        }
        let verified = response.status().is_success()
            && response.json::<Value>().await.ok()
                .is_some_and(|user| user["username"].as_str() == Some(owner));
        if !verified {
            writeln!(io.out, "{by_hand}")?;
            return Ok(Outcome::done(1));
        }
    }
    // A login in another process must not swap the credential after the owner check.
    let request = async |method, path: &str| {
        if owner.is_some() {
            Ok(proven.request(method, path)?.bearer_auth(&bearer).send().await.map_err(http_error)?)
        } else {
            primary.authed_json(method, path, None).await
        }
    };
    let mut query = reqwest::Url::parse(proven.gate())?;
    let removal = async {
        const PAGE_BYTES: usize = 16 * 1024 * 1024;
        let mut after = None::<String>;
        loop {
            query.set_query(Some("limit=1000"));
            if let Some(after) = &after {
                query.query_pairs_mut().append_pair("after", after);
            }
            let path = format!("/ragon/v1/bindings?{}", query.query().unwrap_or_default());
            let response = request(reqwest::Method::GET, &path).await?;
            let status = response.status();
            let doc: Option<Value> = if status.is_success() {
                super::read_capped(response, PAGE_BYTES).await.ok().flatten()
                    .and_then(|body| serde_json::from_slice(&body).ok())
            } else {
                None
            };
            let Some(bindings) = doc.as_ref().and_then(|doc| doc.get("bindings")?.as_array()) else {
                writeln!(io.out, "{} answered {}. {by_hand}", primary.primary_name(), status.as_u16())?;
                return Ok(Outcome::done(1));
            };
            let next = match doc.as_ref().and_then(|doc| doc.get("next")) {
                None => None, // A gate without pagination also omits next.
                Some(Value::String(next)) if !next.is_empty() && !bindings.is_empty() && after.as_ref() != Some(next) => Some(next),
                _ => {
                    writeln!(io.out, "{by_hand}")?;
                    return Ok(Outcome::done(1));
                }
            };
            for binding in bindings.iter().filter(|b| b["chat_kind"] == SIGNAL_KIND && b["chat_identity"] == identity) {
                let Some(id) = binding["id"].as_str().map(str::to_string).or_else(|| binding["id"].as_u64().map(|id| id.to_string())) else {
                    writeln!(io.out, "{by_hand}")?;
                    return Ok(Outcome::done(1));
                };
                let response = request(reqwest::Method::DELETE, &format!("/ragon/v1/bindings/{id}")).await?;
                if !response.status().is_success() && response.status().as_u16() != 404 {
                    writeln!(io.out, "{} answered {}. {by_hand}", primary.primary_name(), response.status().as_u16())?;
                    return Ok(Outcome::done(1));
                }
            }
            let Some(next) = next else { return Ok(Outcome::done(0)) };
            after = Some(next.clone());
        }
    };
    match tokio::time::timeout(super::start_timeout(proven.gate()), removal).await {
        Ok(outcome) => outcome,
        Err(_) => {
            writeln!(io.out, "{by_hand}")?;
            Ok(Outcome::done(1))
        }
    }
}

/// `ragon pair signal --identity +NUMBER --out FILE`, what `ragon signal setup` runs once the QR
/// link is done (AUTH §14.1): the signed-in user gives the password again, the primary mints a
/// pairing code for that user, and this machine redeems it at once with the node's service key for
/// the Signal account. The binding (`{username, key, identity}`) goes to FILE (created private:
/// [`create_secret_file`]; never stdout, so the prompts stay on the terminal and the key in no pipe or log), from which setup
/// hands it to the bridge. Exit [`PAIR_NO_ACCOUNTS`] when the node has no accounts.
///
/// # Errors
/// The accounts server cannot be reached or FILE cannot be written.
#[cfg(any(unix, windows))]
async fn pair_signal(args: &[String], resolve_gate: impl std::future::Future<Output = anyhow::Result<String>>, codex_home: &Path, profile: Option<&Path>, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--remove")
        && let Some(identity) = flag("--identity")
    {
        let owner = flag("--owner");
        if args.iter().any(|arg| arg == "--owner") && owner.as_ref().is_none_or(|owner| owner.is_empty() || owner.starts_with("--")) {
            writeln!(io.out, "Provide the Ragon account name after --owner.")?;
            return Ok(Outcome::done(2));
        }
        return unbind_signal(&identity, owner.as_deref(), &resolve_gate.await?, codex_home, io).await;
    }
    let (Some(identity), Some(out)) = (flag("--identity"), flag("--out")) else {
        writeln!(io.out, "Usage: ragon pair signal --identity +NUMBER --out FILE (ragon signal setup runs it), or --remove to end the binding")?;
        return Ok(Outcome::done(2));
    };
    let gate = &resolve_gate.await?;
    if super::gate_accounts_lenient(gate).await == Some(false) {
        writeln!(io.out, "This node has no accounts, so the Signal bridge pairs with ragon web as before.")?;
        return Ok(Outcome::done(PAIR_NO_ACCOUNTS));
    }
    let primary = connect(gate, codex_home).await?;
    let Some((username, _)) = primary.entry().as_ref().and_then(claims_of).filter(|_| primary.bearer().is_some()) else {
        writeln!(io.out, "Not signed in. Run ragon login, then ragon signal setup: a Signal bridge is bound to your account.")?;
        return Ok(Outcome::done(1));
    };
    // A person who signs in only with the company account has no password to give: the live session
    // of this machine is the proof (enterprise sign-in §3, ruling 8). Anyone else re-enters it.
    let methods = sign_in_methods(&primary).await;
    let check_at_pairing = methods["signal_pairing_password"].as_bool() == Some(true);
    let company_only = methods["password"].as_bool() == Some(false) && methods["company"].is_object();
    let mut request = json!({ "chat_kind": SIGNAL_KIND });
    if company_only {
        writeln!(io.out, "Your company sign-in is live on this machine, so no password is asked.")?;
    } else {
        let password = prompt(io.out, io.input, &format!("Password for {username} (to bind Signal {identity} to it): "), true, io.tty)?;
        if check_at_pairing {
            if super::plain_to_another_machine(&primary.gate) {
                writeln!(io.out, "{}", https_only_line(&primary.primary_name(), &primary.gate))?;
                return Ok(Outcome::done(1));
            }
            request["password"] = Value::String(password);
        } else if let Err(text) = primary.sign_in(&username, &password).await? {
            writeln!(io.out, "{text}")?;
            return Ok(Outcome::done(1));
        }
    }
    // The user's command reads the user's key only (in the user's profile, wherever CODEX_HOME
    // is); the machine store is the supervised bridge's (ragon_chat::bindings::supervised_service_key).
    let Some(service_key) = user_service_key(profile) else {
        writeln!(io.out, "This machine has no node service key (RAGON_API_KEY or ~/.config/dreamference/service-key), so it cannot redeem a binding: ask the primary node administrator to configure the service key for this profile, then rerun `ragon signal setup`.")?;
        return Ok(Outcome::done(1));
    };
    let response = primary.authed_json(reqwest::Method::POST, "/ragon/v1/bindings", Some(request)).await?;
    let status = response.status();
    let doc: Value = response.json().await.unwrap_or(Value::Null);
    let Some(code) = doc.get("code").and_then(Value::as_str).filter(|_| status.is_success()) else {
        let detail = check_at_pairing.then(|| doc["error"]["message"].as_str()).flatten();
        if let Some(detail) = detail {
            writeln!(io.out, "Could not get a pairing code: {detail}")?;
        } else {
            writeln!(io.out, "Could not get a pairing code: {} answered {}.", primary.primary_name(), status.as_u16())?;
        }
        return Ok(Outcome::done(1));
    };
    // The private file first: a file that cannot be made private never costs a redeemed key.
    let mut file = create_secret_file(Path::new(&out)).with_context(|| format!("could not create {out}"))?;
    let redeemer = ragon_chat::bindings::Primary { gate: primary.gate.clone(), node: primary.node_name(), service_key, ca_pem: Some(primary.proven()?.pem().to_vec()), node_id: primary.verified_node_id.clone() };
    let bound = match redeemer.redeem(code, SIGNAL_KIND, &identity).await {
        Ok(bound) => bound,
        Err(refused) => {
            drop(file);
            let _ = std::fs::remove_file(&out);
            writeln!(io.out, "{} did not bind Signal {identity} to {username} ({refused:?}): is the service key current?", primary.primary_name())?;
            return Ok(Outcome::done(1));
        }
    };
    let binding = json!({ "username": bound.username, "key": bound.key, "identity": identity }).to_string();
    if let Err(err) = file.write_all(binding.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&out);
        return Err(err).with_context(|| format!(
            "could not write {out}; sign in as {} and remove Signal {identity} on the Account page under Bindings",
            bound.username,
        ));
    }
    writeln!(io.out, "Signal {identity} is bound to {} on {}.", bound.username, primary.node_name())?;
    Ok(Outcome::done(0))
}

/// The signed-in account's methods and Signal pairing capability, if the primary reports them.
#[cfg(any(unix, windows))]
async fn sign_in_methods(primary: &Primary) -> Value {
    let Ok(response) = primary.authed(reqwest::Method::GET, "/ragon/v1/users/me/sign-in-methods").await else { return Value::Null };
    if !response.status().is_success() {
        return Value::Null;
    }
    response.json().await.unwrap_or(Value::Null)
}

/// Creates FILE for a secret, refusing one that exists: mode `0600` on Unix. On Windows the create
/// call itself carries the secret's security descriptor: a protected DACL (nothing inherited from the
/// folder) that gives full control to this account's token SID and SYSTEM only, so the file never
/// exists with the folder's default permissions, not even before a byte is written.
///
/// # Errors
/// FILE exists or cannot be created, or (Windows) the descriptor cannot be built, or FILE's volume
/// keeps no file permissions (FAT, exFAT: the descriptor would be dropped), in which case the
/// new file is removed again.
pub fn create_secret_file(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(windows)]
    {
        secret_dacl::create(path)
    }
    #[cfg(not(windows))]
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path)
    }
}

/// `FILE_PERSISTENT_ACLS`, in a volume's file-system flags: it keeps a file's DACL.
pub const FILE_PERSISTENT_ACLS: u32 = 0x0000_0008;

/// Whether a volume with the file-system FLAGS (`GetVolumeInformationByHandleW`) keeps the DACL a
/// secret file is created with; FAT and exFAT accept the descriptor and drop it.
#[must_use]
pub fn volume_keeps_acls(flags: u32) -> bool {
    flags & FILE_PERSISTENT_ACLS != 0
}

/// The protected DACL [`create_secret_file`] gives a secret on Windows, at creation.
#[cfg(windows)]
mod secret_dacl {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;

    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_READ_ATTRIBUTES, GetVolumeInformationByHandleW};

    /// Full control for `sid` and SYSTEM, nothing inherited.
    pub fn sddl(sid: &str) -> String {
        format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)")
    }

    /// Creates PATH (never opening one that exists), unshared, with the secret descriptor for the
    /// token's own user.
    pub fn create(path: &Path) -> std::io::Result<std::fs::File> {
        let sid = ragon_supervisor::windows_service::current_user_sid()?;
        let sddl: Vec<u16> = sddl(&sid).encode_utf16().chain(Some(0)).collect();
        let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if name[..name.len() - 1].contains(&0) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path holds a NUL"));
        }
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: both strings are NUL-terminated; the descriptor the conversion allocates is read by
        // CreateFileW (which copies it into the new file) and freed with LocalFree after it; the
        // handle CreateFileW returns is owned by the File made from it and by nothing else;
        // GetVolumeInformationByHandleW reads that open handle and writes `flags` only.
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &raw mut descriptor, std::ptr::null_mut()) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(u32::MAX),
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateFileW(name.as_ptr(), GENERIC_WRITE | FILE_READ_ATTRIBUTES, 0, &raw const attributes, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, 0);
            let result = if handle == INVALID_HANDLE_VALUE {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(std::fs::File::from_raw_handle(handle as _))
            };
            let _ = LocalFree(descriptor);
            let file = result?;
            // A volume that keeps no DACL took the descriptor and dropped it: the file is open to
            // whoever can read the folder. It is removed, before any secret is asked for.
            let mut flags = 0u32;
            let read = GetVolumeInformationByHandleW(
                file.as_raw_handle() as _,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut flags,
                std::ptr::null_mut(),
                0,
            ) != 0;
            if read && super::volume_keeps_acls(flags) {
                return Ok(file);
            }
            let why = if read { "its volume keeps no file permissions (FAT or exFAT?)".to_string() } else { format!("its volume cannot be asked ({})", std::io::Error::last_os_error()) };
            drop(file);
            let _ = std::fs::remove_file(path);
            Err(std::io::Error::new(std::io::ErrorKind::Unsupported, format!("{} would not stay private: {why}; choose --out on an NTFS volume", path.display())))
        }
    }
}

/// The `login` commands that prompt for a password.
fn asks_for_a_password(cmd: &Cmd) -> bool {
    matches!(cmd, Cmd::Screen | Cmd::CreateScreen | Cmd::Password { .. })
}

/// What a sign-in says when the account's password must be changed first (AUTH §5.4); the
/// desktop's sign-in tells it from a wrong password by this text ([`super::signin_rpc`]).
pub const PASSWORD_CHANGE_LINE: &str = "Your password must be changed first: sign in on the node's web page or ask its admin.";

const REMOTE_EMPTY_PASSWORD: &str = "An empty password works only on the node itself. Choose a new one there, or ask an administrator for a one-time password.";

/// The words every [`https_only_line`] carries, for telling it from a wrong password.
pub const HTTPS_ONLY_MARK: &str = " takes sign-in over https only";

/// What a sign-in refused over plain HTTP (403 `https_required`, AUTH §6) prints, instead of the
/// bare status: the gate is reached at a plain address, which a discovered node no longer is.
pub fn https_only_line(primary: &str, gate: &str) -> String {
    format!(
        "{primary} takes sign-in over https only, and this machine reached it over plain http ({gate}). \
         If vllm_host or DREAMFERENCE_VLLM_HOST names that address, remove it so ragon finds the node by name; \
         otherwise check that the node's .local name resolves here."
    )
}

/// What `ragon pair <kind>` says against a node without accounts: the 0.9.7 way to pair.
pub fn no_accounts_pair_line(kind: &str) -> String {
    match kind {
        "wecom" => "This node has no accounts. Run `ragon chat wecom add <userid>` on the machine running the bridge.".to_string(),
        "matrix" => "This node has no accounts, so Matrix needs no pairing: the accounts `ragon-admin matrix add-user` makes can talk to the bot.".to_string(),
        _ => format!("This node has no accounts, so {kind} pairs as before: run `ragon chat {kind} pair` on the machine the bridge runs on and send the bot the /pair line it prints."),
    }
}

/// What `ragon pair signal` says on a platform that cannot create the binding file private.
const SIGNAL_UNSUPPORTED: &str = "`ragon pair signal` is not available on this platform: it cannot create the binding file private.";

/// `ragon pair <chat kind>`: asks the primary for a pairing code for this signed-in user and
/// prints it, and leaves the chat bridge what it needs to redeem it: the gate, the node's name and
/// the primary's CA, in the chat folder (`<codex_home>/chat`).
///
/// # Errors
/// The accounts server cannot be reached or the chat folder cannot be written.
pub async fn run_pair(args: &[String], gate: &str, codex_home: &Path, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    run_pair_for_platform(args, gate, codex_home, user_profile().as_deref(), io, cfg!(any(unix, windows))).await
}

/// Discover the primary only after the pairing command line has been validated.
pub(crate) async fn run_pair_at_primary(args: &[String], codex_home: &Path, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
    run_pair_with_primary(args, crate::node::resolve_host(false), codex_home, user_profile().as_deref(), io, cfg!(any(unix, windows))).await
}

/// The signed-in user's profile (`HOME`, else `USERPROFILE`), where the user's service key lives
/// (`.config/dreamference/service-key`). Never derived from CODEX_HOME, which may be anywhere.
pub fn user_profile() -> Option<PathBuf> {
    ragon_node_locator::home_dir()
}

/// The user's service key: `RAGON_API_KEY`, else the key in PROFILE (none without a profile).
fn user_service_key(profile: Option<&Path>) -> Option<String> {
    match profile {
        Some(profile) => ragon_chat::bindings::service_key(profile),
        None => std::env::var("RAGON_API_KEY").ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()),
    }
}

/// The folder of the Matrix bridge a node supervises (`sidecars/bridge-matrix.json`).
const MATRIX_SIDECAR_ID: &str = "bridge-matrix";

/// The port of that bridge's `/status` where its card names none (`sidecars/bridge-matrix.json`).
const MATRIX_HEALTH_PORT: u16 = 6168;

/// The node on this machine: its folder, with the bridges' folders in it, and its supervisor's state folder.
struct PairNode {
    root: PathBuf,
    state: PathBuf,
}

impl PairNode {
    fn at(root: PathBuf) -> Self {
        Self { state: root.join("node"), root }
    }
}

/// The node on this machine whose supervisor runs the bridge called LABEL.
fn pair_node(label: &str) -> Result<Option<PairNode>, String> {
    if let Some(dir) = std::env::var_os("RAGON_NODE_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(Some(PairNode::at(PathBuf::from(dir))));
    }
    #[cfg(windows)]
    {
        let default = std::env::var_os("ProgramData")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("Ragon");
        let marker = default.join("node-id").try_exists();
        if matches!(marker, Ok(true)) {
            return Ok(Some(PairNode::at(default)));
        }
        let unclear = format!("Could not identify the supervised {label} bridge. Check the Ragon node setup from an elevated prompt and retry.");
        match ragon_supervisor::installed_node::find() {
            // The bridges' folders lie beside the service's state folder, not in it.
            Ok(Some(node)) => {
                let root = node.state.parent().map_or_else(|| node.state.clone(), Path::to_path_buf);
                return Ok(Some(PairNode { root, state: node.state }));
            }
            Ok(None) if matches!(marker, Ok(false)) => {}
            _ => return Err(unclear),
        }
    }
    #[cfg(not(windows))]
    let _ = label;
    Ok(None)
}

/// Whether the Matrix bridge in DIR is set up: by its `matrix.json`, as the bridge itself tells. Its
/// folder says nothing: the install makes one for every sidecar, closed to other accounts.
///
/// # Errors
/// It cannot be told, or what is there is no bridge's setup.
fn matrix_bridge_set_up(dir: &Path) -> std::io::Result<bool> {
    match dir.join("matrix.json").metadata() {
        Ok(file) if file.is_file() => Ok(true),
        Ok(_) => Err(std::io::Error::other("matrix.json is not a file")),
        // Windows says "not found" also below something that is not a folder.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => match dir.metadata() {
            Ok(found) if !found.is_dir() => Err(std::io::Error::other("its folder is not a folder")),
            _ => Ok(false),
        },
        Err(err) => Err(err),
    }
}

/// Why the Matrix bridge of a node is not the one to pair with, as its supervisor and the bridge itself
/// say outside its folder, which an install closes to everybody but the service and an elevated
/// administrator. `None`: it may be that bridge, or nothing is known of it.
fn matrix_bridge_not_in_use(state: &Path) -> Option<&'static str> {
    let cards = std::fs::read(state.join(ragon_supervisor::sidecar_run::STATE)).ok()
        .and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    let card = cards.as_ref().and_then(Value::as_array)
        .and_then(|cards| cards.iter().find(|card| card["id"] == MATRIX_SIDECAR_ID))
        .unwrap_or(&Value::Null);
    if card["enabled"] == false {
        return Some("switched off");
    }
    let held = card["reason"].as_str().is_some_and(|why| why.starts_with(ragon_supervisor::fleet::AWAITING_SETUP));
    // After its first look the bridge stays up and waits for its setup: then only it says so.
    let port = card["port"].as_u64().and_then(|port| u16::try_from(port).ok()).unwrap_or(MATRIX_HEALTH_PORT);
    let waits = ragon_supervisor::sidecar_run::detail_at(port)
        .map_or(held, |detail| detail == ragon_chat::matrix::AWAITING_SETUP);
    waits.then_some("not set up")
}

/// [`run_pair`] with the user's profile ([`user_profile`]) and the Signal private-writer
/// capability flag given, so tests choose where the user's key is and, on any platform, can
/// exercise the refusal on a platform without a writer ([`create_secret_file`]: Unix and Windows).
///
/// # Errors
/// The accounts server cannot be reached or the chat folder cannot be written.
pub async fn run_pair_for_platform(
    args: &[String],
    gate: &str,
    codex_home: &Path,
    profile: Option<&Path>,
    io: &mut Io<'_>,
    signal_supported: bool,
) -> anyhow::Result<Outcome> {
    run_pair_with_primary(args, async { Ok(gate.to_string()) }, codex_home, profile, io, signal_supported).await
}

async fn run_pair_with_primary(
    args: &[String],
    resolve_gate: impl std::future::Future<Output = anyhow::Result<String>>,
    codex_home: &Path,
    profile: Option<&Path>,
    io: &mut Io<'_>,
    signal_supported: bool,
) -> anyhow::Result<Outcome> {
    if args.first().is_some_and(|kind| kind == SIGNAL_KIND) {
        if !signal_supported {
            writeln!(io.out, "{SIGNAL_UNSUPPORTED}")?;
            return Ok(Outcome::done(2));
        }
        #[cfg(any(unix, windows))]
        {
            return pair_signal(&args[1..], resolve_gate, codex_home, profile, io).await;
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (resolve_gate, codex_home, profile);
            writeln!(io.out, "{SIGNAL_UNSUPPORTED}")?;
            return Ok(Outcome::done(2));
        }
    }
    let wecom = profile.is_some_and(|home| {
        ragon_chat::cli::messenger_groups_enabled(&home.join(".config/dreamference/config.toml"))
    });
    let kinds: Vec<_> = ragon_chat::bindings::KINDS.into_iter()
        .filter(|kind| *kind != "wecom" || wecom)
        .collect();
    let kind = match args {
        [kind] if kinds.contains(&kind.as_str()) => kind.as_str(),
        _ => {
            writeln!(io.out, "Usage: ragon pair <{}>", kinds.join("|"))?;
            return Ok(Outcome::done(2));
        }
    };
    let gate = &resolve_gate.await?;
    let primary = connect(gate, codex_home).await?;
    if primary.bearer().is_none() {
        // A node without accounts (0.9.8's default) pairs phones as 0.9.7 did, on the bridge's machine.
        if super::gate_accounts_lenient(gate).await == Some(false) {
            writeln!(io.out, "{}", no_accounts_pair_line(kind))?;
            return Ok(Outcome::done(1));
        }
        writeln!(io.out, "Not signed in. Run ragon login, then ragon pair {kind}.")?;
        return Ok(Outcome::done(1));
    }
    let response = primary.authed_json(reqwest::Method::POST, "/ragon/v1/bindings", Some(json!({ "chat_kind": kind }))).await?;
    let status = response.status();
    let doc: Value = response.json().await.unwrap_or(Value::Null);
    let Some(code) = doc.get("code").and_then(Value::as_str).filter(|_| status.is_success()) else {
        writeln!(io.out, "Could not get a pairing code: {} answered {}.", primary.primary_name(), status.as_u16())?;
        return Ok(Outcome::done(1));
    };
    let minutes = doc.get("expires_in").and_then(Value::as_u64).map_or(60, |secs| secs.div_ceil(60));
    let authority = primary.proof.as_ref().map(|peer| peer.pem()).map(|pem| ragon_chat::bindings::Authority { pem, node_id: primary.verified_node_id.as_deref() });
    let chat = codex_home.join("chat");
    let node_name = primary.node_name();
    let matrix_local = if kind == "matrix" {
        Some(ragon_chat::bindings::PrimaryWrite::prepare(&chat, &primary.gate, &node_name, authority)?)
    } else {
        ragon_chat::bindings::write_primary(&chat, &primary.gate, &node_name, authority)?;
        None
    };
    let mut node_service_root = None;
    let mut _matrix_node_lock = None;
    let supervised = match kind {
        "telegram" => Some((ragon_chat::sidecar::SIDECAR_ID, "Telegram")),
        "matrix" => Some((MATRIX_SIDECAR_ID, "Matrix")),
        _ => None,
    };
    if let Some((id, label)) = supervised {
        let node = match pair_node(label) {
            Ok(node) => node,
            Err(why) => {
                writeln!(io.out, "{why}")?;
                return Ok(Outcome::done(1));
            }
        };
        if let Some(PairNode { root, state }) = node {
            let dir = root.join(id);
            // The bot to pair with may be another machine's: a Matrix bridge nobody set up here is left alone.
            let set_up = if kind == "matrix" { matrix_bridge_set_up(&dir) } else { Ok(true) };
            let prepared = match set_up {
                // If this profile and the sidecar share a folder, the staged local write does both.
                Ok(true) if matrix_local.is_some() && dir.canonicalize().is_ok_and(|dir| {
                    chat.canonicalize().is_ok_and(|chat| chat == dir)
                }) => Ok(()),
                Ok(true) if matrix_local.is_some() => {
                    ragon_chat::bindings::PrimaryWrite::prepare(&dir, &primary.gate, &node_name, authority)
                        .and_then(ragon_chat::bindings::PrimaryWrite::commit_and_hold)
                        .map(|lock| _matrix_node_lock = Some(lock))
                }
                Ok(true) => ragon_chat::bindings::write_primary(&dir, &primary.gate, &node_name, authority),
                Ok(false) => Ok(()),
                Err(why) if kind == "matrix" && why.kind() == std::io::ErrorKind::PermissionDenied => match matrix_bridge_not_in_use(&state) {
                    Some(how) => {
                        writeln!(io.out, "Note: this node's own Matrix bridge is {how}, so the code is for the bot of another machine.")?;
                        Ok(())
                    }
                    None => Err(why),
                },
                Err(why) => Err(why),
            };
            if let Err(why) = prepared {
                writeln!(io.out, "Could not prepare the supervised {label} bridge ({why}). Check the node setup{} and retry.",
                    if cfg!(windows) { " from an elevated prompt" } else { "" })?;
                return Ok(Outcome::done(1));
            }
            // Only Telegram's bridge reads the node's own key places.
            if kind == "telegram" {
                node_service_root = Some(root);
            }
        }
    }
    if let Some(local) = matrix_local {
        local.commit()?;
    }
    writeln!(io.out, "Pairing code for {kind}: {code}")?;
    writeln!(io.out, "Send it to the {kind} bot as a message (or /pair {code}); it works once, for {minutes} minutes.")?;
    // The supervised bridge's key places (the node's roots, its own folder), then the user's key in
    // PROFILE, never CODEX_HOME's parent. Without a profile its own folder stands in for the home,
    // so nothing outside the node's and the bridge's places is read.
    let has_service_key = match &node_service_root {
        Some(root) => {
            let dir = root.join(ragon_chat::sidecar::SIDECAR_ID);
            ragon_chat::bindings::supervised_service_key(&dir, std::slice::from_ref(root), profile.unwrap_or(&dir)).is_some()
        }
        None => user_service_key(profile).is_some(),
    };
    if !has_service_key {
        writeln!(io.out, "Note: this machine has no service key (RAGON_API_KEY or ~/.config/dreamference/service-key); the bridge cannot redeem codes without it.")?;
    }
    Ok(Outcome::done(0))
}

#[cfg(test)]
mod empty_password_tests {
    use super::*;

    #[test]
    async fn remote_empty_password_stops_before_a_grant_for_any_username() {
        let home = tempfile::tempdir().unwrap();
        let primary = Primary {
            gate: "https://node.example.invalid".into(),
            info: None,
            info_not_found: false,
            verified_node_id: None,
            home: home.path().to_path_buf(),
            client: reqwest::Client::new(),
            candidate: None,
            proof: None,
            previous: None,
            agreed: false,
        };
        for username in ["t-legacy", "t-unknown"] {
            let mut out = Vec::new();
            let mut io = Io { input: &mut b"\n"[..].as_ref(), out: &mut out, tty: false };
            let result = run_login(&primary, Cmd::Password { username: username.into(), create: false, stdin: true }, &mut io).await;
            assert_eq!(result.ok().map(|outcome| outcome.code), Some(1), "the refusal must precede the request, which needs proof");
            assert_eq!(String::from_utf8(out).unwrap().trim(), "An empty password works only on the node itself. Choose a new one there, or ask an administrator for a one-time password.");
        }
    }
}
