//! Upstream's unattended permissions (A1, §0.2, §4.4 step 5).
//!
//! The runner does not compute a policy. It never sends `sandbox` or `sandboxPolicy`: the
//! app-server resolves the user's default for the run's folder, as for an interactive thread. It
//! sends `approvalPolicy: "never"` unless `requirements.toml` forbids it, and then sends none. The
//! only thing Ragon adds is the product-wide refusal of full access at `/airgapped on` (Q12).

use serde_json::Value;

/// Why a run is skipped at `/airgapped on` with full access (Q12).
pub const SKIP_FULL_ACCESS_AIRGAPPED: &str = "full access is off at /airgapped on";
/// Why a run is skipped when requirements switch automations off (row 2 of §1).
/// A heartbeat runs only on a shared, reachable app-server; a private one cannot see a live turn.
pub const SKIP_NO_LIVE_APP_SERVER: &str = "no live app-server";
pub const SKIP_FEATURE_OFF: &str = "automations are off by requirements";

/// Why a run is skipped on Windows where nothing would hold its commands.
pub const SKIP_WINDOWS_SANDBOX: &str = "scheduled automations need the elevated Windows sandbox: run install.ps1 again and accept the Administrator prompt, or choose it with [windows] sandbox = \"elevated\" in config.toml";

/// Whether the commands of a run on Windows are held as on Linux: the elevated sandbox is chosen for
/// the run's folder (`config/read`) and set up (`windowsSandbox/readiness`). The app-server calls the
/// other sandboxes ready too, but they leave a command its network or are no security boundary yet.
pub fn windows_sandbox_holds(config: &Value, readiness: &Value) -> bool {
    let elevated = match config.pointer("/config/windows/sandbox").and_then(Value::as_str) {
        Some(mode) => mode == "elevated",
        // The feature that chose it before `[windows] sandbox`.
        None => config.pointer("/config/features/elevated_windows_sandbox") == Some(&Value::Bool(true)),
    };
    elevated && readiness.get("status").and_then(Value::as_str) == Some("ready")
}

/// What `configRequirements/read` says that matters to a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Requirements {
    /// `allowedApprovalPolicies`: `None` when the requirements do not restrict them.
    pub allowed_approval_policies: Option<Vec<String>>,
    /// `allowedSandboxModes`: informational; the config code applies it, the runner never does.
    pub allowed_sandbox_modes: Option<Vec<String>>,
    /// `featureRequirements.in_app_local_automation`.
    pub in_app_local_automation: Option<bool>,
}

impl Requirements {
    /// Reads a `configRequirements/read` result (`{"requirements": {...} | null}`). Only a plain `null`
    /// says that there are none; an answer of any other shape allows nothing (#2655).
    pub fn from_response(result: &Value) -> Requirements {
        let req = match result.get("requirements") {
            Some(r) if r.is_object() => r,
            Some(Value::Null) => return Requirements::default(),
            _ => {
                return Requirements {
                    allowed_approval_policies: Some(Vec::new()),
                    allowed_sandbox_modes: Some(Vec::new()),
                    in_app_local_automation: Some(false),
                };
            }
        };
        // A restriction that cannot be read allows nothing: it is not the same as none.
        let list = |key: &str| {
            req.get(key).filter(|value| !value.is_null()).map(|value| {
                value
                    .as_array()
                    .and_then(|items| items.iter().map(|item| item.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>())
                    .unwrap_or_default()
            })
        };
        // Under either spelling, and on only when every one that is there is a real `true`.
        let features = req.get("featureRequirements").filter(|value| !value.is_null());
        let in_app_local_automation = match features {
            Some(features) if !features.is_object() => Some(false),
            _ => ["in_app_local_automation", "inAppLocalAutomation"]
                .iter()
                .filter_map(|key| features?.get(*key))
                .map(|value| value == &Value::Bool(true))
                .reduce(|one, other| one && other),
        };
        Requirements {
            allowed_approval_policies: list("allowedApprovalPolicies"),
            allowed_sandbox_modes: list("allowedSandboxModes"),
            in_app_local_automation,
        }
    }

    /// Whether `approval_policy = "never"` is allowed.
    pub fn allows_never(&self) -> bool {
        self.allowed_approval_policies
            .as_ref()
            .is_none_or(|list| list.iter().any(|p| p == "never"))
    }

    /// Whether requirements turn the scheduler off.
    pub fn automations_disabled(&self) -> bool {
        self.in_app_local_automation == Some(false)
    }
}

/// The approval policy the runner sends in `thread/start`: `never`, or none when forbidden.
pub fn approval_policy_param(req: &Requirements) -> Option<&'static str> {
    req.allows_never().then_some("never")
}

/// A sandbox mode (`config/read`'s `sandbox_mode`, kebab-case) is full access.
pub fn mode_is_full_access(mode: &str) -> bool {
    mode == "danger-full-access"
}

/// The sandbox of a `thread/start` response, as a line for the run record.
pub fn describe_sandbox(policy: &Value) -> String {
    let network = |on: Option<bool>| match on {
        Some(true) => " (network on)",
        _ => " (network off)",
    };
    match policy.get("type").and_then(Value::as_str) {
        Some("dangerFullAccess") => "danger-full-access".to_owned(),
        Some("readOnly") => format!(
            "read-only{}",
            network(policy.get("networkAccess").and_then(Value::as_bool))
        ),
        Some("workspaceWrite") => format!(
            "workspace-write{}",
            network(policy.get("networkAccess").and_then(Value::as_bool))
        ),
        Some("externalSandbox") => "external-sandbox".to_owned(),
        _ => policy.to_string(),
    }
}

/// A policy value (`"never"` or a structured one) as a line for the run record.
pub fn describe_approval(policy: &Value) -> String {
    policy
        .as_str()
        .map_or_else(|| policy.to_string(), str::to_owned)
}

/// Whether a thread's resolved sandbox is full access.
pub fn policy_is_full_access(policy: &Value) -> bool {
    policy.get("type").and_then(Value::as_str) == Some("dangerFullAccess")
}

/// Whether a resolved sandbox is one Ragon can hold without a network at `/airgapped on`:
/// read-only or workspace-write with the network off. Anything else (full access, an external sandbox, a profile the
/// legacy field cannot express, a missing field) is refused: the rule fails closed.
pub fn policy_is_contained(policy: &Value) -> bool {
    let network = policy.get("networkAccess");
    match policy.get("type").and_then(Value::as_str) {
        // A read-only sandbox has no network unless it says otherwise.
        Some("readOnly") => network.is_none() || network == Some(&Value::Bool(false)),
        // Workspace-write must say that its network is off: absent or `true` is refused.
        Some("workspaceWrite") => network == Some(&Value::Bool(false)),
        _ => false,
    }
}
