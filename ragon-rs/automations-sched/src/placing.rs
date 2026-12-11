//! The scheduler's side of a node-placed run (AU-1): it asks the node's own gate, which asks the
//! primary (`ask_primary`), where the run goes. Anything but a clear answer is `Unreachable`, so a
//! run that was not placed is never run (the engine waits, then skips it with a reason).

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ragon_automations::{AutomationFile, Sidecar};
use serde_json::{Value, json};

use crate::engine::PlaceOutcome;

/// The gate's route the scheduler asks (loopback only) and the one it reports its inventory to.
pub const ASK_ROUTE: &str = "/ragon/v1/automations/ask";
pub const INVENTORY_ROUTE: &str = "/ragon/v1/automations/inventory";
const ASK_TIMEOUT: Duration = Duration::from_secs(5);
const REASON_LIMIT: usize = 200;

/// Posts a JSON document to the node's gate; `None` for any failure (down, not 200, not JSON).
pub trait GateClient: Send + Sync {
    fn post(&self, route: &str, body: &Value) -> Option<Value>;
}

const ANSWER_LIMIT: usize = 4096;
const ACCOUNT_FILE_LIMIT: usize = 256 * 1024;

fn read_file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    read_limited(file, limit)
}

fn read_limited(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("placement input too large"));
    }
    Ok(bytes)
}

/// Same account selection as the web service. An unreadable or malformed binding refuses placement.
fn served_account(root: &Path) -> Option<String> {
    let account = match read_file(&root.join("web/served-account.json"), ACCOUNT_FILE_LIMIT) {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok()?.get("user_id")?.clone(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let bytes = read_file(&root.join("auth.json"), ACCOUNT_FILE_LIMIT).ok()?;
            let auth: Value = serde_json::from_slice(&bytes).ok()?;
            let active = auth.get("active")?.as_str()?;
            auth.get("entries")?.get(active)?.get("tokens")?.get("account_id")?.clone()
        }
        Err(_) => return None,
    };
    let account = match account {
        Value::String(account) => account,
        Value::Number(number) if number.is_u64() => number.to_string(),
        _ => return None,
    };
    (!account.is_empty() && account.len() <= 96).then_some(account)
}

/// The gate certificate includes localhost. Resolve it directly to loopback and trust only this
/// node's CA, so a proxy or different listener cannot receive the prompt.
struct LoopbackGate {
    port: u16,
    ca: PathBuf,
}

impl GateClient for LoopbackGate {
    fn post(&self, route: &str, body: &Value) -> Option<Value> {
        let pem = read_file(&self.ca, 32 * 1024).ok()?;
        let client = reqwest::blocking::Client::builder()
            .timeout(ASK_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .tls_built_in_root_certs(false)
            .add_root_certificate(reqwest::Certificate::from_pem(&pem).ok()?)
            .resolve("localhost", SocketAddr::from((Ipv4Addr::LOCALHOST, self.port)))
            .build().ok()?;
        let request = body.to_string();
        if request.len() > 36 * 1024 {
            return None;
        }
        let response = client.post(format!("https://localhost:{}{route}", self.port))
            .header("content-type", "application/json").body(request).send().ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        serde_json::from_slice(&read_limited(response, ANSWER_LIMIT).ok()?).ok()
    }
}

pub(crate) struct ServicePrimary {
    root: PathBuf,
    machine: String,
    gate: Arc<dyn GateClient>,
}

impl ServicePrimary {
    pub(crate) fn new(home: &Path, root: &Path, machine: String, port: u16) -> Self {
        let gate = LoopbackGate { port, ca: home.join(".local/share/dreamference/tls/ca.pem") };
        Self { root: root.into(), machine, gate: Arc::new(gate) }
    }
}

impl crate::host::Primary for ServicePrimary {
    fn place(&self, file: &AutomationFile, sidecar: &Sidecar, run_id: &str) -> PlaceOutcome {
        let Some(account) = served_account(&self.root) else { return PlaceOutcome::Unreachable };
        PrimaryLink::new(self.gate.clone(), account, &self.machine).place(file, sidecar, run_id)
    }
}

/// This node's link to its primary through its own gate.
#[derive(Clone)]
pub struct PrimaryLink {
    gate: Arc<dyn GateClient>,
    account: String,
    machine: String,
}

impl PrimaryLink {
    /// `account` is the account the automations on this machine belong to; `machine` is this
    /// scheduler's machine name (the origin the receiving node records).
    pub fn new(gate: Arc<dyn GateClient>, account: impl Into<String>, machine: impl Into<String>) -> Self {
        Self { gate, account: account.into(), machine: machine.into() }
    }

    /// The run's request: what the primary needs to choose a node and what a node needs to run it.
    /// The repositories asked for are the automation's folders; a node that does not list every
    /// one of them is never chosen.
    pub fn request(&self, file: &AutomationFile, sidecar: &Sidecar, run_id: &str) -> Option<Value> {
        let mut payload = json!({
            "id": file.id, "kind": file.kind, "name": file.name, "prompt": file.prompt,
            "status": file.status, "rrule": file.rrule, "cwds": file.cwds, "model": file.model,
            "reasoning_effort": file.reasoning_effort, "target_thread_id": file.target_thread_id,
            "destination": file.destination, "extra": file.extra,
        });
        let object = payload.as_object_mut()?;
        object.insert("sidecar".into(), serde_json::to_value(sidecar).ok()?);
        object.insert("run_id".into(), json!(run_id));
        object.insert("from".into(), json!(self.machine));
        Some(json!({
            "automation": file.id, "run": run_id, "repos": file.cwds, "model": file.model,
            "account": self.account, "payload": payload,
        }))
    }

    /// Where the run goes. Every doubt is `Unreachable`; `Local` only on the primary's clear word.
    pub fn place(&self, file: &AutomationFile, sidecar: &Sidecar, run_id: &str) -> PlaceOutcome {
        let Some(request) = self.request(file, sidecar, run_id) else { return PlaceOutcome::Unreachable };
        let Some(answer) = self.gate.post(ASK_ROUTE, &request) else { return PlaceOutcome::Unreachable };
        match (answer.get("outcome").and_then(Value::as_str), answer.get("node").and_then(Value::as_str), answer.get("reason").and_then(Value::as_str)) {
            (Some("local"), _, _) => PlaceOutcome::Local,
            (Some("placed"), Some(node), _) if !node.is_empty() => PlaceOutcome::Placed(node.to_owned()),
            (Some("refused"), _, Some(reason)) if !reason.is_empty() => PlaceOutcome::Refused(reason.chars().take(REASON_LIMIT).collect()),
            _ => PlaceOutcome::Unreachable,
        }
    }

    /// Reports the repositories this node holds; the gate writes them into its `placement.json`.
    pub fn report_inventory(&self, repos: &[String]) -> bool {
        self.gate.post(INVENTORY_ROUTE, &json!({ "repos": repos })).is_some_and(|answer| answer.get("ok") == Some(&Value::Bool(true)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_account_binding_never_falls_back_to_another_account() {
        let root = tempfile::tempdir().unwrap();
        let web = root.path().join("web");
        std::fs::create_dir(&web).unwrap();
        let auth = br#"{"active":"key","entries":{"key":{"tokens":{"account_id":"fallback"}}}}"#;
        std::fs::write(root.path().join("auth.json"), auth).unwrap();
        assert_eq!(served_account(root.path()).as_deref(), Some("fallback"));
        let binding = web.join("served-account.json");
        let mut oversized = br#"{"user_id":"account-1"}"#.to_vec();
        oversized.resize(ACCOUNT_FILE_LIMIT + 1, b' ');
        std::fs::write(&binding, oversized).unwrap();
        assert_eq!(served_account(root.path()), None);
        std::fs::write(&binding, "{}").unwrap();
        assert_eq!(served_account(root.path()), None);
        #[cfg(unix)]
        {
            std::fs::remove_file(&binding).unwrap();
            let target = root.path().join("other.json");
            std::fs::write(&target, br#"{"user_id":"other"}"#).unwrap();
            std::os::unix::fs::symlink(target, binding).unwrap();
            assert_eq!(served_account(root.path()), None);
        }
    }
}
