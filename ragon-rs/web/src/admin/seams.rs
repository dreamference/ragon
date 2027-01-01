//! The parts of an admin request that other rows own, as traits with the strictest default, so
//! this row's routes refuse or say "not available yet" until the owning row plugs its part in:
//! the runner and the member hop (A18, A20), step-up (A15), admin API keys (A17), the node list
//! (A4) and the account directory (A16).

use std::future::Future;
use std::pin::Pin;

use serde_json::Value;

use super::keys::KeyRecord;
use super::keys::MintError;
use super::registry::Scope;
use crate::policy::AdminCatalogue;

pub type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// One action to run, after every check of the primary.
#[derive(Clone, Debug)]
pub struct RunRequest {
    pub node: String,
    pub action: String,
    pub inputs: Value,
    /// The resolved risk.
    pub risk: String,
    /// Runs as a job in its own unit (a long action, or one that cuts the admin's connection).
    pub job: bool,
    /// Whether the authenticated caller proved step-up for this request.
    pub step_up: bool,
    /// Digest of the authenticated caller and the run nonce.
    pub request_key: String,
    pub admin_id: String,
    pub admin_name: String,
}

/// What the runner did.
#[derive(Clone, Debug)]
pub enum RunAnswer {
    /// A job started: its id. The node's change lock stays until [`super::Admin::finished`].
    Started { job: String, member: bool },
    /// The action ran: its result envelope (ADMIN_UI §4.3).
    Done { result: Value },
    /// The action failed: a line for people, with no input values.
    Failed { reason: String },
    /// Every place for requests to that member stayed taken: nothing was sent, try again.
    Busy,
    /// Nothing is connected to run actions yet.
    Unavailable,
}

/// Result of checking the primary's durable job receipt store for a request key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DurableReceipt {
    /// No durable receipt or reservation exists for this request key.
    None,
    /// A durable receipt matches this exact `(node, action, inputs)` and names `job`.
    Replay(String),
    /// The request key is already bound or reserved for different inputs, action, or node.
    Conflict,
}

/// A receipt read that tells a changed input apart from no job.
pub enum Receipt {
    /// No job is bound to the request.
    Miss,
    /// It already started this job.
    Job(String),
    /// Its ID already names other inputs.
    IntentChanged,
}

/// Carries an action to its node and runs it (the primary's runner and the member hop).
pub trait Runner: Send + Sync {
    /// Finds the job a durable receipt on the primary binds this request to (its node and its
    /// action) after a lost reply or a Web restart, and restores a member binding the index lost.
    fn local_receipt(&self, _request: &RunRequest) -> Boxed<Option<String>> {
        Box::pin(async { None })
    }

    /// [`Runner::local_receipt`] for the page's `run`, which answers a changed input before the
    /// step-up and leaves every other mismatch to the reservation.
    fn checked_receipt(&self, request: &RunRequest) -> Boxed<Receipt> {
        let fut = self.local_receipt(request);
        Box::pin(async move { fut.await.map_or(Receipt::Miss, Receipt::Job) })
    }

    /// Checks durable job receipts while distinguishing a clean miss from an intent/target conflict.
    fn durable_receipt(&self, request: &RunRequest) -> Boxed<DurableReceipt> {
        let fut = self.local_receipt(request);
        Box::pin(async move {
            match fut.await {
                Some(job) => DurableReceipt::Replay(job),
                None => DurableReceipt::None,
            }
        })
    }

    /// Reconciles an in-memory cached job answer against durable receipt and index state.
    fn reconcile_cached_job(&self, _request: &RunRequest, _job: &str) -> Boxed<Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }

    /// Verifies that an inline request's key is not reserved for or bound to a queued job start.
    fn allow_inline(&self, _request: &RunRequest) -> Boxed<Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// Target-local inventory from the installed Admin runner.
    fn availability(&self, _node: String) -> Boxed<Option<Value>> {
        Box::pin(async { None })
    }

    /// Live picker values of `list` on this node (the node's own `choices` operation); `None`
    /// when this runner holds no such source (a member, or no runner), which the pick answers
    /// as an empty list.
    fn choices(&self, _node: String, _list: String) -> Boxed<Option<Vec<String>>> {
        Box::pin(async { None })
    }

    /// [`Runner::choices`] of any node of the group, a paired member's asked of that member in
    /// the name of `admin` (user id, user name). A list that could not be read is an error and
    /// never an empty list.
    fn read_choices(&self, node: String, list: String, _admin: (String, String)) -> Boxed<Result<Option<Vec<String>>, ChoicesError>> {
        let values = self.choices(node, list);
        Box::pin(async move { Ok(values.await) })
    }

    fn run(&self, request: RunRequest) -> Boxed<RunAnswer>;
}

/// Why a node's pick list could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChoicesError {
    /// Every place for a read of a member stayed taken; nothing was sent.
    Busy,
    /// What the node, or the way to it, said.
    Failed(String),
}

/// The runner of a primary that has none connected.
pub struct NoRunner;

impl Runner for NoRunner {
    fn run(&self, _request: RunRequest) -> Boxed<RunAnswer> {
        Box::pin(async { RunAnswer::Unavailable })
    }
}

/// Why a step-up was not accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepUpFail {
    Invalid,
    Locked,
}

/// Step-up tokens (row A15): single use, two minutes, bound to the user, the action, the hash of
/// the inputs and the node.
pub trait StepUp: Send + Sync {
    /// Whether the account has a password a step-up can check (an empty one proves nothing).
    fn has_password(&self, user_id: &str) -> bool;
    /// Notes what the live profile said about the account's password (default: nothing kept).
    fn note_password(&self, _user_id: &str, _has_password: bool) {}
    /// A token for exactly this request, once the accounts service accepted the password.
    fn mint(&self, _user_id: &str, _action: &str, _inputs_hash: &str, _node: &str) -> Option<String> {
        None
    }
    /// Uses a token for exactly this request.
    fn consume(&self, user_id: &str, action: &str, inputs_hash: &str, node: &str, token: &str) -> Result<(), StepUpFail>;
}

/// One node of the group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: String,
    pub name: String,
}

/// The nodes the primary may carry an action to.
pub trait Fleet: Send + Sync {
    fn nodes(&self) -> Vec<NodeInfo>;

    /// Identity of the node serving this request, when known.
    fn local_node_id(&self) -> Option<String> {
        None
    }

    /// Whether an empty inventory prevents this Web home from opening Admin.
    fn requires_node_identity(&self) -> bool {
        false
    }

    /// Whether this serving node has the primary role. A fleet list alone cannot establish that.
    fn serves_primary(&self) -> bool {
        false
    }

    /// One exact execution or selected node. Missing and duplicate records both deny.
    fn reviewed_node(&self, id: &str) -> Option<NodeInfo> {
        let mut matches = self.nodes().into_iter().filter(|node| node.id == id);
        let node = matches.next()?;
        matches.next().is_none().then_some(node)
    }

    /// Complete inventory for authorizing a node picker. Fallible providers must report read failures.
    fn complete_nodes(&self) -> Option<Vec<NodeInfo>> {
        Some(self.nodes())
    }

    fn primary(&self) -> Option<String> {
        None
    }

    /// Sorted distinct IDs from the authoritative tag store. A failed read denies the selector.
    fn tagged_nodes(&self, tag: &str, fallback: &std::path::Path) -> Option<Vec<String>> {
        super::ask_actions::read_tagged_nodes(fallback, tag)
    }

    /// Exact execution order from the last local update; unavailable on a remote runner.
    fn rollback_nodes(&self, _target: &str) -> Option<Vec<String>> {
        None
    }

    /// Opaque revision digest of a member's inventory identity and metadata, bound into fleet reviews.
    fn node_revision(&self, node: &NodeInfo) -> Option<String> {
        Some(crate::auth::sha256_hex(&serde_json::json!([node.id, node.name]).to_string()))
    }
}

/// A primary that knows only itself.
pub struct SoleNode(pub NodeInfo);

impl Fleet for SoleNode {
    fn local_node_id(&self) -> Option<String> {
        Some(self.0.id.clone())
    }

    fn nodes(&self) -> Vec<NodeInfo> {
        vec![self.0.clone()]
    }

    fn primary(&self) -> Option<String> {
        Some(self.0.id.clone())
    }
}

/// Admin API keys (row A17): which actions a key was minted for. A record is bound to the key's
/// value (`key_hash`, the SHA-256 of it), never to its name alone.
pub trait Keys: Send + Sync {
    fn allows(&self, key_name: &str, user_id: &str, key_hash: &str, action: &str) -> bool;
    /// A live, explicitly scoped grant for this exact credential and action.
    fn scoped_grant(&self, _name: &str, _user_id: &str, _key_hash: &str, _action: &str) -> Option<Scope> {
        None
    }
    /// Whether a key of this form could be minted now.
    fn check_mint(&self, _catalogue: &AdminCatalogue, _user_id: &str, _name: &str, _actions: &[String], _expires: &str, _scope: Option<Scope>) -> Result<u64, MintError> {
        Err(MintError::Full)
    }
    /// Keeps the rules of a key the accounts service just made.
    #[allow(clippy::too_many_arguments)]
    fn record(&self, _catalogue: &AdminCatalogue, _user_id: &str, _username: &str, _name: &str, _key_hash: &str, _actions: &[String], _expires: &str, _scope: Option<Scope>) -> Result<KeyRecord, MintError> {
        Err(MintError::Full)
    }
    /// The live keys of one admin.
    fn list(&self, _user_id: &str) -> Vec<KeyRecord> {
        Vec::new()
    }
    /// Every live admin API key across all admins (metadata only; never a raw key).
    fn list_all(&self) -> Vec<KeyRecord> {
        Vec::new()
    }
    /// Drops a key's rules when bound to this exact hash.
    fn revoke(&self, _user_id: &str, _name: &str, _key_hash: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Drops the record bound to the key whose value hashes to `key_hash`.
    fn forget_hash(&self, _key_hash: &str) {}
}

/// No key may run anything yet.
pub struct NoKeys;

impl Keys for NoKeys {
    fn allows(&self, _key_name: &str, _user_id: &str, _key_hash: &str, _action: &str) -> bool {
        false
    }
}

/// What only the primary knows about the people an action names (ADMIN_UI §3.5).
pub trait Directory: Send + Sync {
    /// The role of a user, None when the primary cannot say.
    fn role_of(&self, username: &str) -> Option<String>;
}

/// A primary that cannot say: every role is unknown.
pub struct NoDirectory;

impl Directory for NoDirectory {
    fn role_of(&self, _username: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod gap_tests {
    use super::*;

    fn node(id: &str, name: &str) -> NodeInfo {
        NodeInfo { id: id.into(), name: name.into() }
    }

    #[test]
    fn a_sole_node_fleet_knows_only_itself() {
        let fleet = SoleNode(node("n1", "one"));
        assert_eq!(fleet.nodes().len(), 1);
        assert_eq!(fleet.nodes()[0].id, "n1");
        assert_eq!(fleet.primary().as_deref(), Some("n1"));
        assert_eq!(fleet.tagged_nodes("any", std::path::Path::new("")), Some(Vec::new()));
    }

    #[test]
    fn node_revision_follows_id_and_name_only() {
        let fleet = SoleNode(node("n1", "one"));
        let a = fleet.node_revision(&node("n1", "one"));
        assert_eq!(a, fleet.node_revision(&node("n1", "one")));
        assert_ne!(a, fleet.node_revision(&node("n1", "two")));
        assert_ne!(a, fleet.node_revision(&node("n2", "one")));
        assert_eq!(a.as_deref().map(str::len), Some(64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> RunRequest {
        RunRequest {
            node: "n".to_string(),
            action: "a".to_string(),
            inputs: serde_json::json!({}),
            risk: "read".to_string(),
            job: false,
            step_up: false,
            request_key: "k".to_string(),
            admin_id: "id".to_string(),
            admin_name: "name".to_string(),
        }
    }

    #[tokio::test]
    async fn a_primary_without_a_runner_refuses_and_remembers_nothing() {
        let runner = NoRunner;
        let request = request();
        assert!(matches!(runner.run(request.clone()).await, RunAnswer::Unavailable));
        assert!(runner.local_receipt(&request).await.is_none());
        assert!(matches!(runner.checked_receipt(&request).await, Receipt::Miss));
        assert_eq!(runner.durable_receipt(&request).await, DurableReceipt::None);
        assert!(runner.reconcile_cached_job(&request, "j").await.is_ok());
        assert!(runner.allow_inline(&request).await.is_ok());
        assert!(runner.availability("n".to_string()).await.is_none());
        assert!(runner.choices("n".to_string(), "list".to_string()).await.is_none());
    }

    struct Replaying;

    impl Runner for Replaying {
        fn local_receipt(&self, _request: &RunRequest) -> Boxed<Option<String>> {
            Box::pin(async { Some("job-7".to_string()) })
        }

        fn run(&self, _request: RunRequest) -> Boxed<RunAnswer> {
            Box::pin(async { RunAnswer::Unavailable })
        }
    }

    #[tokio::test]
    async fn a_local_receipt_becomes_a_replay_or_a_bound_job() {
        let request = request();
        assert_eq!(Replaying.durable_receipt(&request).await, DurableReceipt::Replay("job-7".to_string()));
        assert!(matches!(Replaying.checked_receipt(&request).await, Receipt::Job(job) if job == "job-7"));
    }

    #[test]
    fn the_strictest_defaults_allow_nothing() {
        assert!(!NoKeys.allows("k", "u", "h", "a"));
        assert!(NoKeys.scoped_grant("k", "u", "h", "a").is_none());
        assert!(NoKeys.list("u").is_empty());
        assert!(NoKeys.list_all().is_empty());
        assert_eq!(NoKeys.revoke("u", "k", "h"), Ok(false));
        assert!(NoDirectory.role_of("anyone").is_none());
    }

    #[test]
    fn a_sole_node_knows_only_itself_and_revisions_follow_the_identity() {
        let node = NodeInfo { id: "n1".to_string(), name: "One".to_string() };
        let fleet = SoleNode(node.clone());
        assert_eq!(fleet.nodes(), vec![node.clone()]);
        assert_eq!(fleet.primary().as_deref(), Some("n1"));
        assert_eq!(fleet.tagged_nodes("any", std::path::Path::new("")), Some(Vec::new()));
        let same = fleet.node_revision(&node);
        assert_eq!(same, fleet.node_revision(&node.clone()));
        let renamed = NodeInfo { name: "Two".to_string(), ..node.clone() };
        assert_ne!(same, fleet.node_revision(&renamed));
        let moved = NodeInfo { id: "n2".to_string(), ..node };
        assert_ne!(same, fleet.node_revision(&moved));
    }
}
#[cfg(test)]
mod default_tests {
    use super::*;

    struct Hit(Option<String>);

    impl Runner for Hit {
        fn local_receipt(&self, _request: &RunRequest) -> Boxed<Option<String>> {
            let job = self.0.clone();
            Box::pin(async move { job })
        }
        fn run(&self, _request: RunRequest) -> Boxed<RunAnswer> {
            Box::pin(async { RunAnswer::Unavailable })
        }
    }

    fn request() -> RunRequest {
        RunRequest {
            node: "n1".into(),
            action: "a".into(),
            inputs: Value::Null,
            risk: "low".into(),
            job: false,
            step_up: false,
            request_key: "k".into(),
            admin_id: "u1".into(),
            admin_name: "ann".into(),
        }
    }

    fn block<T>(fut: Boxed<T>) -> T {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(fut)
    }

    #[test]
    fn a_runner_with_a_receipt_replays_it_through_both_wrappers() {
        let runner = Hit(Some("job1".into()));
        assert_eq!(block(runner.durable_receipt(&request())), DurableReceipt::Replay("job1".into()));
        assert!(matches!(block(runner.checked_receipt(&request())), Receipt::Job(job) if job == "job1"));
    }

    #[test]
    fn a_runner_without_a_receipt_misses_through_both_wrappers() {
        let runner = Hit(None);
        assert_eq!(block(runner.durable_receipt(&request())), DurableReceipt::None);
        assert!(matches!(block(runner.checked_receipt(&request())), Receipt::Miss));
    }

    #[test]
    fn runner_defaults_are_the_strictest_open_answers() {
        let runner = NoRunner;
        assert!(block(runner.reconcile_cached_job(&request(), "j")).is_ok());
        assert!(block(runner.allow_inline(&request())).is_ok());
        assert!(block(runner.availability("n1".into())).is_none());
        assert!(block(runner.choices("n1".into(), "l".into())).is_none());
        assert!(matches!(block(runner.run(request())), RunAnswer::Unavailable));
    }

    #[test]
    fn no_keys_allows_nothing_and_cannot_mint() {
        let keys = NoKeys;
        assert!(!keys.allows("k", "u1", "h", "a"));
        assert!(keys.scoped_grant("k", "u1", "h", "a").is_none());
        assert!(keys.list("u1").is_empty());
        assert!(keys.list_all().is_empty());
        assert_eq!(keys.revoke("u1", "k", "h"), Ok(false));
    }

    #[test]
    fn sole_node_knows_only_itself_and_revisions_follow_identity() {
        let me = NodeInfo { id: "n1".into(), name: "one".into() };
        let fleet = SoleNode(me.clone());
        assert_eq!(fleet.nodes(), vec![me.clone()]);
        assert_eq!(fleet.primary().as_deref(), Some("n1"));
        let absent = std::path::Path::new("no-such-dir/admin-fleet-tags.json");
        assert_eq!(fleet.tagged_nodes("t", absent), Some(vec![]), "an absent tag file tags no node");
        let renamed = NodeInfo { id: "n1".into(), name: "uno".into() };
        assert_eq!(fleet.node_revision(&me), fleet.node_revision(&me.clone()));
        assert_ne!(fleet.node_revision(&me), fleet.node_revision(&renamed));
    }

    #[test]
    fn no_directory_cannot_say_a_role() {
        assert_eq!(NoDirectory.role_of("ann"), None);
    }
}

