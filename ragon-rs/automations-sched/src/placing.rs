//! The scheduler's side of a node-placed run (AU-1): it asks the node's own gate, which asks the
//! primary (`ask_primary`), where the run goes. Anything but a clear answer is `Unreachable`, so a
//! run that was not placed is never run (the engine waits, then skips it with a reason).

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

/// The real client: plain HTTP to the gate on this machine's loopback.
pub struct LoopbackGate {
    base: String,
}

impl LoopbackGate {
    pub fn new(port: u16) -> Self {
        Self { base: format!("http://127.0.0.1:{port}") }
    }
}

impl GateClient for LoopbackGate {
    fn post(&self, route: &str, body: &Value) -> Option<Value> {
        let client = reqwest::blocking::Client::builder()
            .timeout(ASK_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .ok()?;
        let response = client.post(format!("{}{route}", self.base)).header("content-type", "application/json").body(body.to_string()).send().ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        serde_json::from_str(&response.text().ok()?).ok()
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
