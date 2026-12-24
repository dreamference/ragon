//! The primary's half of the member hop (ADMIN_UI §4.5, row A20): carry one action to another
//! node over the pairing as a signed envelope, find the node by its id for at most 60 seconds, and
//! turn the member's answer into a [`RunAnswer`]. The member's half is `serve-job`'s `admin-action`
//! and `admin-job` (`dreamference/node/node_serve.py`), which checks everything again.
//!
//! The signer (the account service, the key that signs sign-in tokens), the resolver (the node by
//! its id, never an old address) and the transport (SSH, forced command) are traits: the tests
//! mock them, and nothing here opens a connection of its own.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::seams::Boxed;
use super::seams::RunAnswer;
use super::seams::RunRequest;
use super::seams::Runner;

/// How long the node is looked for by its id before the action is given up (never queued).
pub const RESOLVE_FOR: Duration = Duration::from_secs(60);
/// How often the lookup repeats inside that time.
pub const RESOLVE_EVERY: Duration = Duration::from_secs(5);
/// The envelope's life (the member refuses a longer one).
pub const ENVELOPE_LIFE: u64 = 120;
/// The issuer the member expects in the token.
pub const ISSUER: &str = "ragon-primary";

/// Text for the page, in one place and keyed so the translation table can take it in one step.
pub fn text(key: &str, name: &str) -> String {
    match key {
        "hop.unreachable" => format!("{name} is off the network. The action was not sent."),
        "hop.no_pairing" => format!("Pair {name} from the primary first: ragon-admin node add {name}"),
        "hop.sign" => "The action could not be signed.".to_string(),
        "hop.transport" => format!("{name} did not answer the action."),
        "hop.garbled" => format!("{name} gave an answer that is not readable."),
        _ => key.to_string(),
    }
}

/// The primary's account service signing an action token (RS256, the sign-in key).
pub trait Signer: Send + Sync {
    /// Signs `claims`; `None` when the key cannot be used.
    fn sign(&self, claims: Value) -> Boxed<Option<String>>;
}

/// The time source (epoch seconds) and the pause between lookups.
pub trait Clock: Send + Sync {
    fn now(&self) -> u64;
    fn sleep(&self, how_long: Duration) -> Boxed<()>;
}

/// Where a node is now. `Ok(Some(address))` found, `Ok(None)` not on the network (yet),
/// `Err` the primary has no working pairing to it.
pub trait Resolver: Send + Sync {
    fn resolve(&self, node: &str) -> Boxed<Result<Option<String>, ()>>;
}

/// One call over the pairing: `operation` is the forced command's line (`admin-action`,
/// `admin-job start`), the envelope goes on standard input, and the answer is the member's line.
pub trait Transport: Send + Sync {
    fn call(&self, address: &str, operation: &str, envelope: &str) -> Boxed<Result<String, ()>>;
}

/// What a member answered.
#[derive(Debug, PartialEq)]
pub enum Reply {
    Result(Value),
    /// The member does not know the action: "This node runs <version>; update it to use this page".
    Update { summary: String },
    Refused { summary: String },
}

/// The hash the token carries for the exact request: the action and its inputs, canonical JSON
/// (sorted keys, no spaces), the same text the member recomputes.
pub fn inputs_hash(action: &str, inputs: &Value) -> String {
    let text = canonical(&json!({ "action": action, "inputs": inputs }));
    hex(&Sha256::digest(text.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical JSON as Python's `json.dumps(sort_keys=True, separators=(",", ":"), ensure_ascii=False)`.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::String((*k).clone()), canonical(&map[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// A refusal that is this request's own answer, with a status of its own ([`super::rest`]), and not a
/// node that failed: a conflict with a receipt, or a rollback without a confirmation that still holds.
pub(super) fn answers_as_refused(result: &Value) -> bool {
    matches!(
        result["refused"].as_str(),
        Some("intent_changed" | "conflict" | "confirmation_required" | "stale_confirmation" | "rollback_disabled")
    )
}

/// Reads the member's one answer line.
pub fn reply(line: &str) -> Option<Reply> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    value["ok"].as_bool()?;
    if value["ok"] == false
        && value["greyed"] == true
        && value["refused"] != "update_node"
        && value["reason"].as_str().is_some_and(|reason| !reason.trim().is_empty())
    {
        return Some(Reply::Result(value));
    }
    let summary = value["summary"].as_str().unwrap_or("").to_string();
    match value["refused"].as_str() {
        Some("update_node") => Some(Reply::Update { summary }),
        Some(_) if answers_as_refused(&value) => Some(Reply::Result(value)),
        Some(_) => Some(Reply::Refused { summary }),
        None => Some(Reply::Result(value)),
    }
}

/// A random single-use nonce.
pub(super) fn fresh_nonce() -> String {
    hex(&rand::random::<[u8; 16]>())
}

/// The runner that carries an action to a member.
pub struct Hop {
    pub signer: Arc<dyn Signer>,
    pub clock: Arc<dyn Clock>,
    pub resolver: Arc<dyn Resolver>,
    pub transport: Arc<dyn Transport>,
    /// The root ticket (§6.2 rule 2) for the action, when it needs one; it travels in the envelope.
    pub ticket: Option<String>,
    /// The nodes' display names, by id, for the text; the id when absent.
    pub names: Arc<dyn Fn(&str) -> String + Send + Sync>,
}

impl Hop {
    /// The envelope for one request: the signed token and everything the token binds.
    pub async fn envelope(&self, request: &RunRequest, nonce: &str) -> Option<String> {
        let now = self.clock.now();
        let ticket = self.ticket.clone().unwrap_or_default();
        let mut claims = json!({
            "iss": ISSUER,
            "sub": request.admin_id,
            "name": request.admin_name,
            "op": if request.job { "admin-job.start" } else { "admin-action" },
            "node": request.node,
            "act": request.action,
            "ih": inputs_hash(&request.action, &request.inputs),
            "th": if ticket.is_empty() { String::new() } else { hex(&Sha256::digest(ticket.as_bytes())) },
            "nonce": nonce,
            "iat": now,
            "exp": now + ENVELOPE_LIFE,
        });
        let mut body = json!({
            "token": Value::Null,
            "action": request.action,
            "inputs": request.inputs,
            "admin": { "id": request.admin_id, "username": request.admin_name },
            "ticket": ticket,
        });
        // Each request from Web binds the caller's request key: the same on every retry of one
        // request, while each envelope keeps its own single-use nonce. The member keeps a job
        // start's receipt and refuses any retargeted inline reuse of that key (§10.2).
        if !request.request_key.is_empty() {
            claims["rk"] = json!(request.request_key);
            body["requestKey"] = json!(request.request_key);
        }
        body["token"] = json!(self.signer.sign(claims).await?);
        Some(body.to_string())
    }

    /// Looks for the node by its id until `RESOLVE_FOR` has passed on the clock.
    pub async fn find(&self, node: &str) -> Result<Option<String>, ()> {
        let started = self.clock.now();
        loop {
            if let Some(address) = self.resolver.resolve(node).await? {
                return Ok(Some(address));
            }
            if self.clock.now().saturating_sub(started) >= RESOLVE_FOR.as_secs() {
                return Ok(None);
            }
            self.clock.sleep(RESOLVE_EVERY).await;
        }
    }

    async fn carry(&self, request: RunRequest) -> RunAnswer {
        let name = (self.names)(&request.node);
        let address = match tokio::time::timeout(RESOLVE_FOR, self.find(&request.node)).await {
            Ok(Ok(Some(address))) => address,
            Ok(Ok(None)) | Err(_) => return RunAnswer::Failed { reason: text("hop.unreachable", &name) },
            Ok(Err(())) => return RunAnswer::Failed { reason: text("hop.no_pairing", &name) },
        };
        let Some(envelope) = self.envelope(&request, &fresh_nonce()).await else {
            return RunAnswer::Failed { reason: text("hop.sign", &name) };
        };
        let operation = if request.job { "admin-job start" } else { "admin-action" };
        let Ok(line) = self.transport.call(&address, operation, &envelope).await else {
            return RunAnswer::Failed { reason: text("hop.transport", &name) };
        };
        match reply(&line) {
            None => RunAnswer::Failed { reason: text("hop.garbled", &name) },
            Some(Reply::Update { summary }) | Some(Reply::Refused { summary }) => RunAnswer::Failed { reason: summary },
            Some(Reply::Result(value))
                if value["ok"] == false && value["greyed"] == true
                    && value["reason"].as_str().is_some_and(|reason| !reason.trim().is_empty()) =>
            {
                RunAnswer::Done { result: value }
            }
            Some(Reply::Result(value)) if answers_as_refused(&value) => {
                RunAnswer::Done { result: value }
            }
            Some(Reply::Result(value)) if request.job => {
                match super::jobs::started_job(&value, &request.node, &request.action) {
                    Some(job) => RunAnswer::Started { job, member: true },
                    None => RunAnswer::Failed { reason: text("hop.garbled", &name) },
                }
            }
            Some(Reply::Result(value)) => RunAnswer::Done { result: value },
        }
    }
}

impl Runner for Hop {
    fn run(&self, request: RunRequest) -> Boxed<RunAnswer> {
        // The borrow of `self` ends with the future, which owns clones of the Arcs it needs.
        let hop = Hop {
            signer: self.signer.clone(),
            clock: self.clock.clone(),
            resolver: self.resolver.clone(),
            transport: self.transport.clone(),
            ticket: self.ticket.clone(),
            names: self.names.clone(),
        };
        Box::pin(async move { hop.carry(request).await })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    use super::*;

    /// The hash of the signed request against hand-written canonical text and digests that the
    /// Python member checks too (`tests/test_remote_admin_hop_wire.py`).
    #[test]
    fn inputs_hash_matches_the_shared_vectors() {
        let file: Value = serde_json::from_str(include_str!("../../../tests/fixtures/hop_hash_vectors.json")).unwrap();
        let vectors = file["vectors"].as_array().unwrap();
        assert!(!vectors.is_empty());
        for vector in vectors {
            let action = vector["action"].as_str().unwrap();
            let canonical_text = canonical(&json!({ "action": action, "inputs": vector["inputs"] }));
            assert_eq!(canonical_text, vector["canonical"].as_str().unwrap());
            assert_eq!(inputs_hash(action, &vector["inputs"]), vector["ih"].as_str().unwrap(), "{action}");
        }
    }

    struct Fake(AtomicU64);
    impl Clock for Fake {
        fn now(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
        fn sleep(&self, how_long: Duration) -> Boxed<()> {
            self.0.fetch_add(how_long.as_secs(), Ordering::SeqCst);
            Box::pin(async {})
        }
    }
    struct Absent;
    impl Resolver for Absent {
        fn resolve(&self, _node: &str) -> Boxed<Result<Option<String>, ()>> {
            Box::pin(async { Ok(None) })
        }
    }
    struct Here;
    impl Resolver for Here {
        fn resolve(&self, _node: &str) -> Boxed<Result<Option<String>, ()>> {
            Box::pin(async { Ok(Some("addr".to_string())) })
        }
    }
    struct Says(String, Mutex<Vec<(String, String)>>);
    impl Transport for Says {
        fn call(&self, _a: &str, operation: &str, envelope: &str) -> Boxed<Result<String, ()>> {
            self.1.lock().unwrap().push((operation.to_string(), envelope.to_string()));
            let line = self.0.clone();
            Box::pin(async move { Ok(line) })
        }
    }
    struct Sign;
    impl Signer for Sign {
        fn sign(&self, claims: Value) -> Boxed<Option<String>> {
            Box::pin(async move { Some(claims.to_string()) })
        }
    }

    fn request(job: bool) -> RunRequest {
        RunRequest {
            node: "member".into(),
            action: "status".into(),
            inputs: json!({"b": 1, "a": [true, "x"]}),
            risk: "read".into(),
            job,
            step_up: false,
            request_key: "ab".repeat(32),
            admin_id: "u1".into(),
            admin_name: "ann".into(),
        }
    }

    fn hop(resolver: Arc<dyn Resolver>, line: &str) -> (Hop, Arc<Fake>, Arc<Says>) {
        let clock = Arc::new(Fake(AtomicU64::new(1000)));
        let transport = Arc::new(Says(line.to_string(), Mutex::new(vec![])));
        let hop = Hop {
            signer: Arc::new(Sign),
            clock: clock.clone(),
            resolver,
            transport: transport.clone(),
            ticket: None,
            names: Arc::new(|id| id.to_string()),
        };
        (hop, clock, transport)
    }

    #[tokio::test]
    async fn an_unreachable_node_answers_after_sixty_seconds_and_sends_nothing() {
        let (hop, clock, transport) = hop(Arc::new(Absent), "{}");
        let answer = hop.run(request(false)).await;
        assert!(matches!(answer, RunAnswer::Failed { ref reason } if reason.contains("off the network")));
        assert_eq!(clock.now(), 1060);
        assert!(transport.1.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_result_comes_back_and_the_envelope_binds_the_request() {
        let (hop, _, transport) = hop(Arc::new(Here), r#"{"ok":true,"summary":"fine"}"#);
        let answer = hop.run(request(false)).await;
        assert!(matches!(answer, RunAnswer::Done { ref result } if result["summary"] == "fine"));
        let calls = transport.1.lock().unwrap();
        assert_eq!(calls[0].0, "admin-action");
        let sent: Value = serde_json::from_str(&calls[0].1).unwrap();
        assert_eq!(sent["action"], "status");
        // The hash is over canonical JSON with sorted keys (the member's `hop_hash`).
        assert_eq!(
            inputs_hash("status", &json!({"b": 1, "a": [true, "x"]})),
            hex(&Sha256::digest(br#"{"action":"status","inputs":{"a":[true,"x"],"b":1}}"#))
        );
    }

    #[tokio::test]
    async fn a_job_start_answers_the_job_id_and_an_old_node_answers_update() {
        let reply = r#"{"ok":true,"job":"0123456789abcdef","record":{"id":"0123456789abcdef","node":"other"}}"#;
        let (wrong_owner, _, _) = hop(Arc::new(Here), reply);
        assert!(matches!(wrong_owner.run(request(true)).await, RunAnswer::Failed { .. }));
        let (hop1, _, transport) = hop(Arc::new(Here), r#"{"ok":true,"job":"0123456789abcdef","record":{"node":"member","id":"0123456789abcdef","action":"status"}}"#);
        assert!(matches!(hop1.run(request(true)).await, RunAnswer::Started { ref job, member: true } if job == "0123456789abcdef"));
        assert_eq!(transport.1.lock().unwrap()[0].0, "admin-job start");
        // A receipt hit (the retry of a request that already started a job) carries no record.
        let (hit, _, _) = hop(Arc::new(Here), r#"{"ok":true,"job":"0123456789abcdef","node":"member","action":"status"}"#);
        assert!(matches!(hit.run(request(true)).await, RunAnswer::Started { ref job, member: true } if job == "0123456789abcdef"));
        // Every identity a reply supplies must agree, whichever shape it has.
        for reply in [
            r#"{"ok":true,"job":"0123456789abcdef","record":{"node":"member","id":"0123456789abcdef"}}"#,
            r#"{"ok":true,"job":"0123456789abcdef","record":{"node":"member","id":"0123456789abcdef","action":"other"}}"#,
            r#"{"ok":true,"job":"0123456789abcdef","node":"other","record":{"node":"member","id":"0123456789abcdef","action":"status"}}"#,
            r#"{"ok":true,"job":"0123456789abcdef","node":"member","record":null}"#,
            r#"{"ok":true,"job":"0123456789abcdef"}"#,
            r#"{"ok":true,"job":"0123456789abcdef","node":"member","action":"other"}"#,
        ] {
            let (garbled, _, _) = hop(Arc::new(Here), reply);
            assert!(matches!(garbled.run(request(true)).await, RunAnswer::Failed { .. }), "{reply}");
        }
        let (hop2, _, _) = hop(
            Arc::new(Here),
            r#"{"ok":false,"refused":"update_node","summary":"This node runs 0.9.1; update it to use this page."}"#,
        );
        assert!(matches!(hop2.run(request(false)).await, RunAnswer::Failed { ref reason } if reason.contains("update it")));
    }

    #[tokio::test]
    async fn a_job_start_preserves_the_members_grey_reason() {
        for platform in ["Windows", "macOS"] {
            let reason = format!("This node runs {platform}; long actions run as jobs, which need Linux for now.");
            let member = json!({ "ok": false, "greyed": true, "reason": reason });
            let (hop, _, transport) = hop(Arc::new(Here), &member.to_string());
            assert!(matches!(hop.run(request(true)).await, RunAnswer::Done { result } if result == member));
            assert_eq!(transport.1.lock().unwrap()[0].0, "admin-job start");
        }
        let (hop, _, _) = hop(Arc::new(Here), r#"{"ok":false,"greyed":true}"#);
        assert!(matches!(hop.run(request(true)).await, RunAnswer::Failed { reason } if reason.contains("not readable")));
    }

    #[tokio::test]
    async fn a_member_held_by_its_own_job_refuses_and_names_the_holder() {
        // The member's change lock (`NodeAdminHop.hop_exclusive`): its refusal is the answer, for an
        // action and a job start alike, so the primary lets its own lock go (`RunAnswer::Failed`).
        let line = r#"{"ok":false,"refused":"busy","summary":"bo is running server.stop on this node since 2026-12-04T10:00:00Z."}"#;
        for job in [false, true] {
            let (hop, _, transport) = hop(Arc::new(Here), line);
            let answer = hop.run(request(job)).await;
            assert!(matches!(answer, RunAnswer::Failed { ref reason } if reason.contains("bo is running server.stop")), "{job}");
            assert_eq!(transport.1.lock().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn the_ticket_travels_in_the_envelope_and_its_hash_is_signed() {
        let (mut h, _, _) = hop(Arc::new(Here), "{}");
        h.ticket = Some("ticket text".into());
        let sent: Value = serde_json::from_str(&h.envelope(&request(false), "n").await.unwrap()).unwrap();
        assert_eq!(sent["ticket"], "ticket text");
        let claims: Value = serde_json::from_str(sent["token"].as_str().unwrap()).unwrap();
        assert_eq!(claims["nonce"], "n");
        assert_eq!(claims["th"], hex(&Sha256::digest(b"ticket text")));
    }

    #[tokio::test]
    async fn both_operations_sign_the_account_in_the_envelope() {
        let (hop, _, _) = hop(Arc::new(Here), "{}");
        for (job, operation) in [(false, "admin-action"), (true, "admin-job.start")] {
            let raw = hop.envelope(&request(job), "nonce").await.unwrap();
            let sent: Value = serde_json::from_str(&raw).unwrap();
            let claims: Value = serde_json::from_str(sent["token"].as_str().unwrap()).unwrap();
            assert_eq!(claims["op"], operation);
            assert_eq!(claims["act"], sent["action"]);
            assert_eq!(claims["sub"], sent["admin"]["id"]);
            assert_eq!(claims["name"], sent["admin"]["username"]);
            // Both operations sign the caller's request key, the same as the body names.
            assert_eq!(claims["rk"], "ab".repeat(32));
            assert_eq!(sent["requestKey"], claims["rk"]);
        }
    }
}
