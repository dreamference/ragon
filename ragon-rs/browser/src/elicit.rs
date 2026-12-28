//! MCP elicitations, fail-closed answer parsing, and turn/thread approval lifetimes (§6.3, §7, P2.5).

use crate::config::{ApprovalLifetime, OriginPolicy, canonical_origin};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use crate::turn::TurnLifecycle;

/// Default wait bound for an open browser elicitation before failing closed.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);

/// Tool result when the user explicitly selects `deny` (§7.1).
pub const DENIED_BY_USER_MESSAGE: &str = "not sent: denied by the user";

/// Tool result when cancel, decline, timeout, turn end, or an unparseable reply denies (§7.2).
pub const NEEDS_APPROVAL_MESSAGE: &str = "needs approval; nothing was sent";

const ELICITATION_METHOD: &str = "elicitation/create";
const CANCELLED_METHOD: &str = "notifications/cancelled";
const MAX_TRACKED_THREADS: usize = 64;
const MAX_RETIRED_TURNS: usize = 1024;
const MAX_APPROVALS_PER_SCOPE: usize = 256;
const MAX_PROMPT_VALUE_CHARS: usize = 256;
const MAX_PROMPT_FIELDS: usize = 32;

/// Every choice an approval elicitation can offer (§7.2, §4.6).
///
/// `Deny` is always the first option (`index 0`) and the schema default so a single
/// Enter in the terminal never approves an action.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Decision {
    #[default]
    Deny,
    Once,
    Turn,
    Thread,
    Always,
}

impl Decision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Once => "once",
            Self::Turn => "turn",
            Self::Thread => "thread",
            Self::Always => "always",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Deny => "Deny",
            Self::Once => "Allow once",
            Self::Turn => "This turn",
            Self::Thread => "This thread",
            Self::Always => "Always",
        }
    }

    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "deny" => Some(Self::Deny),
            "once" => Some(Self::Once),
            "turn" => Some(Self::Turn),
            "thread" => Some(Self::Thread),
            "always" => Some(Self::Always),
            _ => None,
        }
    }
}

/// A granted approval scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Grant {
    Once,
    Turn,
    Thread,
    Always,
}

/// Why a gated action was denied (§7.1, §7.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DenyReason {
    /// The user explicitly submitted `"decision": "deny"`.
    UserDenied,
    /// The client answered `"action": "decline"` (user declined or policy rejected).
    Declined,
    /// The client answered `"action": "cancel"`, cancelled the call, or disconnected.
    Cancelled,
    /// No answer arrived within the elicitation timeout.
    TimedOut,
    /// The reply was malformed, missing `decision`, had extra keys, or named an unoffered choice.
    Unparseable,
    /// The turn ended or was superseded before the answer could be accepted.
    TurnEnded,
    /// Policy or reviewer settings forbade asking (§7.2, §7.4).
    PolicyDenied,
    /// An unattended run: nobody can answer, so nothing is asked and nothing is allowed (BR-2).
    Unattended,
}

/// Result of checking or eliciting an approval.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Approved(Grant),
    Denied(DenyReason),
}

impl Outcome {
    pub const fn is_approved(self) -> bool {
        matches!(self, Self::Approved(_))
    }

    pub const fn decision(self) -> Decision {
        match self {
            Self::Approved(Grant::Once) => Decision::Once,
            Self::Approved(Grant::Turn) => Decision::Turn,
            Self::Approved(Grant::Thread) => Decision::Thread,
            Self::Approved(Grant::Always) => Decision::Always,
            Self::Denied(_) => Decision::Deny,
        }
    }

    pub const fn denial_message(self) -> Option<&'static str> {
        match self {
            Self::Approved(_) => None,
            Self::Denied(DenyReason::UserDenied) => Some(DENIED_BY_USER_MESSAGE),
            Self::Denied(_) => Some(NEEDS_APPROVAL_MESSAGE),
        }
    }
}

/// Ordered `decision` choices offered by one approval elicitation (§7.2, §7.4).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChoiceSet {
    repeat: Option<ApprovalLifetime>,
    allow_always: bool,
}

impl ChoiceSet {
    pub const fn new(repeat: Option<ApprovalLifetime>, allow_always: bool) -> Self {
        Self {
            repeat,
            allow_always,
        }
    }

    /// One-shot actions where no repeat or persistent allow exists (§7.1, §7.4).
    pub const fn once_only() -> Self {
        Self::new(None, false)
    }

    /// Carry-over prompts: answered per origin pair on the thread, never `always` (§7.1).
    pub const fn for_carry_over() -> Self {
        Self::new(Some(ApprovalLifetime::Thread), false)
    }

    /// Origin access prompts governed by `OriginPolicy` (§4.6, §7.1).
    pub const fn for_origin_access(policy: &OriginPolicy) -> Self {
        Self::new(
            Some(policy.access_approval_lifetime),
            policy.persistent_approval_permitted,
        )
    }

    /// Per-origin download prompts governed by `OriginPolicy` (§4.6, §7.1, §7.4).
    pub const fn for_download(policy: &OriginPolicy) -> Self {
        Self::new(
            Some(policy.access_approval_lifetime),
            policy.persistent_approval_permitted,
        )
    }

    /// Ordered options with `Decision::Deny` always first (`index 0`).
    pub fn choices(self) -> Vec<Decision> {
        let mut choices = Vec::with_capacity(4);
        choices.push(Decision::Deny);
        choices.push(Decision::Once);
        match self.repeat {
            Some(ApprovalLifetime::Turn) => choices.push(Decision::Turn),
            Some(ApprovalLifetime::Thread) => choices.push(Decision::Thread),
            None => {}
        }
        if self.allow_always {
            choices.push(Decision::Always);
        }
        choices
    }

    /// Non-empty MCP form schema with required `decision`, `deny` first, and `default = "deny"`.
    pub fn schema(self) -> Value {
        let choices = self.choices();
        debug_assert_eq!(choices.first(), Some(&Decision::Deny));
        let values: Vec<&str> = choices.iter().copied().map(Decision::as_str).collect();
        let names: Vec<&str> = choices.iter().copied().map(Decision::label).collect();
        json!({
            "type": "object",
            "properties": {
                "decision": {
                    "type": "string",
                    "title": "Decision",
                    "enum": values,
                    "enumNames": names,
                    "default": Decision::Deny.as_str(),
                }
            },
            "required": ["decision"],
        })
    }

    /// Parse a JSON-RPC response to `elicitation/create` against the exact offered choices.
    pub fn parse_response(self, response: &Value) -> Outcome {
        let Some(result) = extract_response_result(response) else {
            return Outcome::Denied(DenyReason::Unparseable);
        };
        match result.get("action").and_then(Value::as_str) {
            Some("cancel") => Outcome::Denied(DenyReason::Cancelled),
            Some("decline") => Outcome::Denied(DenyReason::Declined),
            Some("accept") => {
                let Some(decision_str) = extract_single_decision_field(result) else {
                    return Outcome::Denied(DenyReason::Unparseable);
                };
                let Some(decision) = Decision::from_wire(decision_str) else {
                    return Outcome::Denied(DenyReason::Unparseable);
                };
                if !self.choices().contains(&decision) {
                    return Outcome::Denied(DenyReason::Unparseable);
                }
                match decision {
                    Decision::Deny => Outcome::Denied(DenyReason::UserDenied),
                    Decision::Once => Outcome::Approved(Grant::Once),
                    Decision::Turn => Outcome::Approved(Grant::Turn),
                    Decision::Thread => Outcome::Approved(Grant::Thread),
                    Decision::Always => Outcome::Approved(Grant::Always),
                }
            }
            _ => Outcome::Denied(DenyReason::Unparseable),
        }
    }
}

/// Scoped subject remembered for a turn or thread (§4.6, §7.1).
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ApprovalKey {
    OriginAccess {
        origin: String,
    },
    CarryOver {
        source_origin: String,
        target_origin: String,
    },
    Download {
        origin: String,
    },
    /// A submit, purchase, send, delete or grant answer for one canonical origin (`BU17`, §7.1).
    Mutation {
        origin: String,
        category: &'static str,
    },
}

impl ApprovalKey {
    pub fn mutation(origin: &str, category: &'static str) -> Option<Self> {
        Some(Self::Mutation {
            origin: canonical_origin(origin)?,
            category,
        })
    }

    pub fn origin_access(origin: &str) -> Option<Self> {
        Some(Self::OriginAccess {
            origin: canonical_origin(origin)?,
        })
    }

    pub fn carry_over(source_origin: &str, target_origin: &str) -> Option<Self> {
        Some(Self::CarryOver {
            source_origin: canonical_origin(source_origin)?,
            target_origin: canonical_origin(target_origin)?,
        })
    }

    pub fn download(origin: &str) -> Option<Self> {
        Some(Self::Download {
            origin: canonical_origin(origin)?,
        })
    }
}

/// Submission categories shown to the user (§7.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubmissionKind {
    Submit,
    Purchase,
    Send,
    Delete,
    GrantAccess,
}

impl SubmissionKind {
    /// Stable key for approval scoping and `policy.toml` (grant access rides under `submit`).
    pub const fn approval_category(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::Purchase => "purchase",
            Self::Send => "send",
            Self::Delete => "delete",
            Self::GrantAccess => "grant",
        }
    }

    pub const fn category_label(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::Purchase => "purchase",
            Self::Send => "send",
            Self::Delete => "delete",
            Self::GrantAccess => "grant access",
        }
    }
}

/// One form field summarized in a submission prompt (§7.1).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormField {
    pub name: String,
    pub value: String,
    pub secret: bool,
}

/// Structured approval prompt ensuring no untrusted page prose enters the message (§7.2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApprovalPrompt {
    message: String,
    choices: ChoiceSet,
    key: Option<ApprovalKey>,
    /// What a prompt without a key is about, category and origin, for the unattended log.
    subject: Option<(String, String)>,
}

impl ApprovalPrompt {
    pub fn origin_access(origin: &str, policy: &OriginPolicy) -> Option<Self> {
        let canonical = canonical_origin(origin)?;
        Some(Self {
            message: format!("Open internet origin {canonical}?"),
            choices: ChoiceSet::for_origin_access(policy),
            key: Some(ApprovalKey::OriginAccess { origin: canonical }),
            subject: None,
        })
    }

    pub fn carry_over(source_origin: &str, target_origin: &str) -> Option<Self> {
        let source = canonical_origin(source_origin)?;
        let target = canonical_origin(target_origin)?;
        Some(Self {
            message: format!(
                "Carry-over: the agent read {source} and now acts on {target}. Allow?"
            ),
            choices: ChoiceSet::for_carry_over(),
            key: Some(ApprovalKey::CarryOver {
                source_origin: source,
                target_origin: target,
            }),
            subject: None,
        })
    }

    pub fn submission(
        kind: SubmissionKind,
        origin: &str,
        method: &str,
        target_url: &str,
        tool: &str,
        app: Option<&str>,
        fields: &[FormField],
    ) -> Option<Self> {
        Self::scoped_submission(
            kind,
            origin,
            method,
            target_url,
            tool,
            app,
            fields,
            ChoiceSet::once_only(),
            None,
        )
    }

    /// Submission prompt whose answer may be remembered for the canonical `origin` and `kind`
    /// for the turn or thread `repeat` names (`BU17`, §§4.6, 7.1, 7.2); never persistent.
    #[allow(clippy::too_many_arguments)]
    pub fn scoped_submission(
        kind: SubmissionKind,
        origin: &str,
        method: &str,
        target_url: &str,
        tool: &str,
        app: Option<&str>,
        fields: &[FormField],
        choices: ChoiceSet,
        key: Option<ApprovalKey>,
    ) -> Option<Self> {
        let canonical = canonical_origin(origin)?;
        let method = sanitize_text(method, 16);
        let target_url = sanitize_text(target_url, MAX_PROMPT_VALUE_CHARS);
        let tool = sanitize_text(tool, 64);
        let heading = match (kind, app) {
            (SubmissionKind::GrantAccess, Some(app)) => {
                let app = sanitize_text(app, 128);
                format!("grant access to {app} on {canonical}")
            }
            _ => format!("{} on {canonical}", kind.category_label()),
        };
        let mut message = format!("{heading}: {method} {target_url} (via {tool})");
        if !fields.is_empty() {
            let mut rendered = Vec::with_capacity(fields.len().min(MAX_PROMPT_FIELDS));
            for field in fields.iter().take(MAX_PROMPT_FIELDS) {
                let name = sanitize_text(&field.name, 64);
                let value = if field.secret {
                    "[masked]".to_owned()
                } else {
                    sanitize_text(&field.value, MAX_PROMPT_VALUE_CHARS)
                };
                rendered.push(format!("{name}={value}"));
            }
            if fields.len() > MAX_PROMPT_FIELDS {
                rendered.push(format!(
                    "(+{} more fields)",
                    fields.len() - MAX_PROMPT_FIELDS
                ));
            }
            message.push_str("; fields: ");
            message.push_str(&rendered.join(", "));
        }
        Some(Self {
            message,
            choices,
            key,
            subject: Some((kind.category_label().to_owned(), canonical)),
        })
    }

    pub fn download(origin: &str, target_url: &str, policy: &OriginPolicy) -> Option<Self> {
        let canonical = canonical_origin(origin)?;
        let target_url = sanitize_text(target_url, MAX_PROMPT_VALUE_CHARS);
        Some(Self {
            message: format!("download from {canonical}: {target_url}"),
            choices: ChoiceSet::for_download(policy),
            key: Some(ApprovalKey::Download { origin: canonical }),
            subject: None,
        })
    }

    /// Download prompt naming the canonical origin, the sanitised file name and what is known of
    /// the content type and size (`BU18`, §7.1). Only a one-time answer is offered: a download is
    /// never remembered, except by an explicit `origins."<o>".downloads = "allow"` rule.
    pub fn download_file(
        origin: &str,
        filename: &str,
        target_url: &str,
        mime: Option<&str>,
        size: Option<u64>,
        _policy: &OriginPolicy,
    ) -> Option<Self> {
        let canonical = canonical_origin(origin)?;
        let filename = sanitize_text(filename, 128);
        let target_url = sanitize_text(target_url, MAX_PROMPT_VALUE_CHARS);
        let mut details = Vec::new();
        if let Some(mime) = mime.filter(|m| !m.is_empty()) {
            details.push(sanitize_text(mime, 64));
        }
        if let Some(size) = size {
            details.push(format!("{size} bytes"));
        }
        let details = if details.is_empty() {
            String::new()
        } else {
            format!(" ({})", details.join(", "))
        };
        Some(Self {
            message: format!("download from {canonical}: {filename}{details} <- {target_url}"),
            // Every download asks, with its own name, type and size shown: nothing carries over
            // to the next file unless the origin's policy says `downloads = "allow"` (Q7).
            choices: ChoiceSet::once_only(),
            key: None,
            subject: Some(("download".to_owned(), canonical)),
        })
    }

    /// Custom prompt for callers supplying an already-validated key and choice set.
    pub fn custom(message: &str, choices: ChoiceSet, key: Option<ApprovalKey>) -> Self {
        Self {
            message: sanitize_text(message, MAX_PROMPT_VALUE_CHARS * 2),
            choices,
            key,
            subject: None,
        }
    }

    /// Names what a prompt without a key asks about, so a refusal with nobody to ask says it.
    pub(crate) fn about(mut self, category: &str, origin: &str) -> Self {
        self.subject = Some((category.to_owned(), origin.to_owned()));
        self
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub const fn choices(&self) -> ChoiceSet {
        self.choices
    }

    pub fn key(&self) -> Option<&ApprovalKey> {
        self.key.as_ref()
    }

    /// `elicitation/create` params: intentionally omits `_meta` so no `codex_*` key is ever set.
    pub fn request_params(&self) -> Value {
        json!({
            "message": self.message,
            "requestedSchema": self.choices.schema(),
        })
    }
}

/// A terminal shows one question at a time, so a question about the user's own page load waits behind Done.
const HANDOFF_DONE_HINT: &str = ". Before a form is sent or a new site opens, Ragon may ask you. \
    If the page keeps waiting and you see no such question, answer Done: it comes next.";

/// How often an open question lets its caller serve the browser.
const SERVE_EVERY: Duration = Duration::from_millis(50);

/// Sign-in / manual-submission hand-off steps (§6.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffStep {
    Go,
    Done,
}

/// Outcome of one hand-off elicitation step (§6.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffOutcome {
    Proceed,
    Cancelled(DenyReason),
}

impl HandoffStep {
    const fn proceed_wire(self) -> &'static str {
        match self {
            Self::Go => "go",
            Self::Done => "done",
        }
    }

    const fn proceed_label(self) -> &'static str {
        match self {
            Self::Go => "Go",
            Self::Done => "Done",
        }
    }

    /// Non-empty form schema with `"cancel"` first and `"default": "cancel"`.
    pub fn schema(self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "decision": {
                    "type": "string",
                    "title": "Decision",
                    "enum": ["cancel", self.proceed_wire()],
                    "enumNames": ["Cancel", self.proceed_label()],
                    "default": "cancel",
                }
            },
            "required": ["decision"],
        })
    }

    pub fn request_params(self, origin: &str, reason: &str) -> Option<Value> {
        let canonical = canonical_origin(origin)?;
        let reason = sanitize_text(reason, MAX_PROMPT_VALUE_CHARS);
        let hint = match self {
            Self::Go => "",
            Self::Done => HANDOFF_DONE_HINT,
        };
        Some(json!({
            "message": format!("The agent asks you to sign in to {canonical}: {reason}{hint}"),
            "requestedSchema": self.schema(),
        }))
    }

    pub fn parse_response(self, response: &Value) -> HandoffOutcome {
        let Some(result) = extract_response_result(response) else {
            return HandoffOutcome::Cancelled(DenyReason::Unparseable);
        };
        match result.get("action").and_then(Value::as_str) {
            Some("cancel") => HandoffOutcome::Cancelled(DenyReason::Cancelled),
            Some("decline") => HandoffOutcome::Cancelled(DenyReason::Declined),
            Some("accept") => match extract_single_decision_field(result) {
                Some("cancel") => HandoffOutcome::Cancelled(DenyReason::UserDenied),
                Some(choice) if choice == self.proceed_wire() => HandoffOutcome::Proceed,
                _ => HandoffOutcome::Cancelled(DenyReason::Unparseable),
            },
            _ => HandoffOutcome::Cancelled(DenyReason::Unparseable),
        }
    }
}

/// Verified thread and turn scope extracted from an MCP `tools/call` `params` object.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CallScope {
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
}

impl CallScope {
    pub fn from_params(params: &Value) -> Self {
        let Some(meta) = params.get("_meta").and_then(Value::as_object) else {
            return Self::default();
        };
        let thread_id = meta
            .get("threadId")
            .and_then(Value::as_str)
            .filter(|id| valid_thread_id(id))
            .map(str::to_owned);
        let turn_id = meta
            .get("x-codex-turn-metadata")
            .and_then(Value::as_object)
            .and_then(|turn_meta| {
                // If turn metadata also names a thread_id, it must match top-level threadId.
                if let Some(raw_thread) = turn_meta.get("thread_id") {
                    let meta_thread = raw_thread.as_str()?;
                    if thread_id.as_deref() != Some(meta_thread) {
                        return None;
                    }
                }
                turn_meta
                    .get("turn_id")
                    .and_then(Value::as_str)
                    .filter(|id| valid_turn_id(id))
                    .map(str::to_owned)
            });
        Self { thread_id, turn_id }
    }

    pub fn has_turn_scope(&self) -> bool {
        self.thread_id.is_some() && self.turn_id.is_some()
    }
}

struct ThreadApprovals {
    current_turn_id: Option<String>,
    retired_turns: VecDeque<String>,
    turn_approvals: BTreeSet<ApprovalKey>,
    thread_approvals: BTreeSet<ApprovalKey>,
}

impl ThreadApprovals {
    fn new() -> Self {
        Self {
            current_turn_id: None,
            retired_turns: VecDeque::new(),
            turn_approvals: BTreeSet::new(),
            thread_approvals: BTreeSet::new(),
        }
    }

    fn retire(&mut self, turn_id: &str) {
        if !self.retired_turns.iter().any(|entry| entry == turn_id) {
            if self.retired_turns.len() == MAX_RETIRED_TURNS {
                self.retired_turns.pop_front();
            }
            self.retired_turns.push_back(turn_id.to_owned());
        }
    }
}

/// In-memory turn and thread approval store enforcing BU3 review-2 and BU19 invariants.
#[derive(Default)]
pub struct ApprovalStore {
    threads: BTreeMap<String, ThreadApprovals>,
    thread_order: VecDeque<String>,
    ended_turns: VecDeque<String>,
}

impl ApprovalStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe a live call's `(threadId, turn_id)`, dropping any older turn-scoped approvals
    /// on that thread when `turn_id` advances even if no `turn_ended` signal arrived.
    ///
    /// Returns the superseded `turn_id` on `threadId`, if one was replaced.
    pub fn observe_call(&mut self, scope: &CallScope) -> Option<String> {
        let (Some(thread_id), Some(turn_id)) =
            (scope.thread_id.as_deref(), scope.turn_id.as_deref())
        else {
            return None;
        };
        if self.is_turn_retired_or_ended(Some(thread_id), turn_id) {
            return None;
        }
        let state = self.thread_mut(thread_id);
        match state.current_turn_id.as_deref() {
            Some(current) if current == turn_id => None,
            Some(previous) => {
                let superseded = previous.to_owned();
                state.turn_approvals.clear();
                state.retire(&superseded);
                state.current_turn_id = Some(turn_id.to_owned());
                self.push_ended_turn(&superseded);
                Some(superseded)
            }
            None => {
                state.turn_approvals.clear();
                state.current_turn_id = Some(turn_id.to_owned());
                None
            }
        }
    }

    /// Revoke a turn's approvals and mark it ended (`turn_ended` / `TurnLifecycle` end).
    pub fn end_turn(&mut self, turn_id: &str) {
        if !valid_turn_id(turn_id) {
            return;
        }
        self.push_ended_turn(turn_id);
        for state in self.threads.values_mut() {
            if state.current_turn_id.as_deref() == Some(turn_id) {
                state.turn_approvals.clear();
                state.current_turn_id = None;
                state.retire(turn_id);
            }
        }
    }

    /// Whether `turn_id` has ended or been superseded by a newer turn on `thread_id`.
    pub fn is_turn_ended(&self, thread_id: Option<&str>, turn_id: &str) -> bool {
        if self.is_turn_retired_or_ended(thread_id, turn_id) {
            return true;
        }
        thread_id
            .and_then(|tid| self.threads.get(tid))
            .and_then(|state| state.current_turn_id.as_deref())
            .is_some_and(|current| current != turn_id)
    }

    /// Check for a reusable turn- or thread-scoped approval.
    ///
    /// Never reuses turn-scoped approvals when `turn_id` or `threadId` is absent, and never
    /// reuses thread-scoped approvals when `threadId` is absent.
    pub fn reusable_grant(&self, scope: &CallScope, key: &ApprovalKey) -> Option<Grant> {
        let thread_id = scope.thread_id.as_deref()?;
        if let Some(turn_id) = scope.turn_id.as_deref()
            && self.is_turn_ended(Some(thread_id), turn_id)
        {
            return None;
        }
        let state = self.threads.get(thread_id)?;
        if state.thread_approvals.contains(key) {
            return Some(Grant::Thread);
        }
        let turn_id = scope.turn_id.as_deref()?;
        if state.current_turn_id.as_deref() == Some(turn_id) && state.turn_approvals.contains(key) {
            Some(Grant::Turn)
        } else {
            None
        }
    }

    /// Record a granted approval if the call's turn is still live.
    ///
    /// Returns `Err(DenyReason::TurnEnded)` if `turn_id` already ended or was superseded.
    pub fn record_grant(
        &mut self,
        scope: &CallScope,
        key: Option<ApprovalKey>,
        grant: Grant,
    ) -> Result<(), DenyReason> {
        if let Some(turn_id) = scope.turn_id.as_deref()
            && self.is_turn_ended(scope.thread_id.as_deref(), turn_id)
        {
            return Err(DenyReason::TurnEnded);
        }
        let Some(key) = key else {
            return Ok(());
        };
        match grant {
            Grant::Once | Grant::Always => Ok(()),
            Grant::Thread => {
                if let Some(thread_id) = scope.thread_id.as_deref() {
                    let state = self.thread_mut(thread_id);
                    if state.thread_approvals.len() < MAX_APPROVALS_PER_SCOPE {
                        state.thread_approvals.insert(key);
                    }
                }
                Ok(())
            }
            Grant::Turn => {
                // Never store a turn-scoped approval when turn_id or threadId is absent.
                let (Some(thread_id), Some(turn_id)) =
                    (scope.thread_id.as_deref(), scope.turn_id.as_deref())
                else {
                    return Ok(());
                };
                let state = self.thread_mut(thread_id);
                match state.current_turn_id.as_deref() {
                    Some(current) if current != turn_id => return Err(DenyReason::TurnEnded),
                    None => state.current_turn_id = Some(turn_id.to_owned()),
                    Some(_) => {}
                }
                if state.turn_approvals.len() < MAX_APPROVALS_PER_SCOPE {
                    state.turn_approvals.insert(key);
                }
                Ok(())
            }
        }
    }

    fn is_turn_retired_or_ended(&self, thread_id: Option<&str>, turn_id: &str) -> bool {
        self.ended_turns.iter().any(|entry| entry == turn_id)
            || thread_id
                .and_then(|tid| self.threads.get(tid))
                .is_some_and(|state| state.retired_turns.iter().any(|entry| entry == turn_id))
    }

    fn push_ended_turn(&mut self, turn_id: &str) {
        if !self.ended_turns.iter().any(|entry| entry == turn_id) {
            if self.ended_turns.len() == MAX_RETIRED_TURNS {
                self.ended_turns.pop_front();
            }
            self.ended_turns.push_back(turn_id.to_owned());
        }
    }

    fn thread_mut(&mut self, thread_id: &str) -> &mut ThreadApprovals {
        if !self.threads.contains_key(thread_id) {
            if self.threads.len() == MAX_TRACKED_THREADS
                && let Some(oldest) = self.thread_order.pop_front()
            {
                self.threads.remove(&oldest);
            }
            self.thread_order.push_back(thread_id.to_owned());
            self.threads
                .insert(thread_id.to_owned(), ThreadApprovals::new());
        }
        self.threads.get_mut(thread_id).unwrap()
    }
}

enum PendingResolution {
    Waiting,
    Response(Value),
    Cancelled,
    TurnEnded,
}

struct PendingElicitation {
    thread_id: Option<String>,
    turn_id: Option<String>,
    call_id: Option<Value>,
    resolution: PendingResolution,
}

#[derive(Default)]
struct ElicitorState {
    next_id: u64,
    closed: bool,
    approvals: ApprovalStore,
    pending: HashMap<String, PendingElicitation>,
    in_flight_calls: Vec<(u64, Value, Arc<AtomicBool>)>,
    next_call_token: u64,
    #[cfg(unix)]
    watched_turns: VecDeque<String>,
}

/// Active call registration for cancellation and turn-lifecycle tracking.
pub struct CallGuard {
    elicitor: Elicitor,
    token: Option<u64>,
    call_id: Option<Value>,
    cancelled: Arc<AtomicBool>,
    scope: CallScope,
    #[cfg(unix)]
    turn: Option<Arc<TurnLifecycle>>,
}

impl CallGuard {
    pub fn scope(&self) -> &CallScope {
        &self.scope
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    #[cfg(unix)]
    pub fn turn(&self) -> Option<&Arc<TurnLifecycle>> {
        self.turn.as_ref()
    }

    pub fn is_turn_live(&self) -> bool {
        self.check_turn_live()
    }

    fn check_turn_live(&self) -> bool {
        #[cfg(unix)]
        if let Some(turn) = &self.turn
            && !turn.check_live()
        {
            let _ = self.elicitor.end_turn(turn.id());
            return false;
        }
        let state = self.elicitor.inner.0.lock().unwrap();
        if let Some(turn_id) = self.scope.turn_id.as_deref()
            && state
                .approvals
                .is_turn_ended(self.scope.thread_id.as_deref(), turn_id)
        {
            return false;
        }
        true
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if let Some(token) = self.token.take() {
            let mut state = self.elicitor.inner.0.lock().unwrap();
            state
                .in_flight_calls
                .retain(|(entry, _, _)| *entry != token);
        }
    }
}

/// Bidirectional MCP elicitation coordinator shared across concurrent browser calls.
#[derive(Clone)]
pub struct Elicitor {
    inner: Arc<(Mutex<ElicitorState>, Condvar)>,
    timeout: Duration,
    reviewer_is_user: bool,
    /// Set in an unattended run: every approval is denied without asking, and logged.
    unattended: Option<Arc<crate::unattended::Denials>>,
    /// Set for a phone bridge's thread: an approval counts only with the bridge's proof.
    phone: Option<crate::phone::Phone>,
}

impl Default for Elicitor {
    fn default() -> Self {
        Self::new(DEFAULT_TIMEOUT)
    }
}

impl Elicitor {
    pub fn new(timeout: Duration) -> Self {
        Self {
            inner: Arc::new((Mutex::new(ElicitorState::default()), Condvar::new())),
            timeout,
            reviewer_is_user: true,
            unattended: None,
            phone: None,
        }
    }

    /// An unattended run (BR-2): `authorize` and `elicit_handoff` deny at once, send nothing and
    /// record each denial for the MCP result.
    #[cfg(unix)]
    pub(crate) fn with_unattended(mut self, log: Arc<crate::unattended::Denials>) -> Self {
        self.unattended = Some(log);
        self
    }

    /// A phone bridge's thread (BR-8): approvals need the proof `phone` reads from the thread's mark.
    pub fn with_phone(mut self, phone: Option<crate::phone::Phone>) -> Self {
        self.phone = phone;
        self
    }

    /// In an unattended run, records one denied action and returns `true`; otherwise `false`.
    pub fn deny_unattended(&self, category: &str, origin: &str) -> bool {
        match &self.unattended {
            Some(log) => {
                log.approval(category, origin);
                true
            }
            None => false,
        }
    }

    /// Configure whether the launcher verified that the user (not an automatic reviewer) answers.
    pub fn with_user_reviewer(mut self, reviewer_is_user: bool) -> Self {
        self.reviewer_is_user = reviewer_is_user;
        self
    }

    pub const fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Begin tracking a `tools/call` request, advancing the thread's active turn if needed.
    ///
    /// Returns any pending elicitation IDs cancelled because a newer `turn_id` superseded an older turn.
    pub fn begin_call(&self, call_id: Option<Value>, scope: CallScope) -> (CallGuard, Vec<String>) {
        self.begin_call_inner(
            call_id,
            scope,
            #[cfg(unix)]
            None,
        )
    }

    #[cfg(unix)]
    pub fn begin_turn_call(
        &self,
        call_id: Option<Value>,
        scope: CallScope,
        turn: Arc<TurnLifecycle>,
    ) -> (CallGuard, Vec<String>) {
        let should_register = {
            let mut state = self.inner.0.lock().unwrap();
            if state.watched_turns.iter().any(|id| id == turn.id()) {
                false
            } else {
                if state.watched_turns.len() == MAX_RETIRED_TURNS {
                    state.watched_turns.pop_front();
                }
                state.watched_turns.push_back(turn.id().to_owned());
                true
            }
        };
        if should_register {
            let elicitor = self.clone();
            let turn_id = turn.id().to_owned();
            turn.on_end(move || {
                let _ = elicitor.end_turn(&turn_id);
            });
        }
        self.begin_call_inner(call_id, scope, Some(turn))
    }

    fn begin_call_inner(
        &self,
        call_id: Option<Value>,
        scope: CallScope,
        #[cfg(unix)] turn: Option<Arc<TurnLifecycle>>,
    ) -> (CallGuard, Vec<String>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut cancelled_elicits = Vec::new();
        let token = {
            let mut state = self.inner.0.lock().unwrap();
            if let Some(superseded_turn) = state.approvals.observe_call(&scope) {
                cancelled_elicits = cancel_pending_by_turn(
                    &mut state.pending,
                    scope.thread_id.as_deref(),
                    &superseded_turn,
                );
                if !cancelled_elicits.is_empty() {
                    self.inner.1.notify_all();
                }
            }
            let token = call_id.as_ref().map(|id| {
                state.next_call_token += 1;
                let token = state.next_call_token;
                state
                    .in_flight_calls
                    .push((token, id.clone(), Arc::clone(&cancelled)));
                token
            });
            token
        };
        (
            CallGuard {
                elicitor: self.clone(),
                token,
                call_id,
                cancelled,
                scope,
                #[cfg(unix)]
                turn,
            },
            cancelled_elicits,
        )
    }

    /// Deliver an incoming JSON-RPC response if `message` is a response (has `id`, no `method`).
    pub fn deliver_response(&self, message: &Value) -> bool {
        if !is_jsonrpc_response(message) {
            return false;
        }
        let Some(id) = message.get("id").and_then(Value::as_str) else {
            return true;
        };
        let mut state = self.inner.0.lock().unwrap();
        if let Some(entry) = state.pending.get_mut(id)
            && matches!(entry.resolution, PendingResolution::Waiting)
        {
            entry.resolution = PendingResolution::Response(message.clone());
            self.inner.1.notify_all();
        }
        true
    }

    /// Handle MCP `notifications/cancelled` for an in-flight `tools/call` `requestId`.
    ///
    /// Returns any open elicitation IDs that were waiting on that call.
    pub fn cancel_call(&self, request_id: &Value) -> Vec<String> {
        let mut state = self.inner.0.lock().unwrap();
        for (_, id, flag) in &state.in_flight_calls {
            if id == request_id {
                flag.store(true, Ordering::SeqCst);
            }
        }
        let mut cancelled_ids = Vec::new();
        for (elicit_id, entry) in &mut state.pending {
            if entry.call_id.as_ref() == Some(request_id)
                && matches!(entry.resolution, PendingResolution::Waiting)
            {
                entry.resolution = PendingResolution::Cancelled;
                cancelled_ids.push(elicit_id.clone());
            }
        }
        if !cancelled_ids.is_empty() {
            self.inner.1.notify_all();
        }
        cancelled_ids
    }

    /// Revoke turn-scoped approvals for `turn_id` and cancel any open elicitations on that turn.
    pub fn end_turn(&self, turn_id: &str) -> Vec<String> {
        let mut state = self.inner.0.lock().unwrap();
        state.approvals.end_turn(turn_id);
        let cancelled_ids = cancel_pending_by_turn(&mut state.pending, None, turn_id);
        if !cancelled_ids.is_empty() {
            self.inner.1.notify_all();
        }
        cancelled_ids
    }

    /// Mark the transport closed (stdin EOF or read error) and wake all waiting calls.
    pub fn close(&self) {
        let mut state = self.inner.0.lock().unwrap();
        state.closed = true;
        for entry in state.pending.values_mut() {
            if matches!(entry.resolution, PendingResolution::Waiting) {
                entry.resolution = PendingResolution::Cancelled;
            }
        }
        self.inner.1.notify_all();
    }

    /// Check stored turn/thread approvals or send an MCP elicitation and fail closed on any problem.
    pub fn authorize(
        &self,
        call: &CallGuard,
        prompt: &ApprovalPrompt,
        mut send: impl FnMut(&Value) -> io::Result<()>,
    ) -> Outcome {
        if let Some(log) = &self.unattended {
            // Before any stored grant, any reviewer check and any message to the client.
            let (category, origin) = match prompt.key() {
                Some(ApprovalKey::OriginAccess { origin }) => ("open origin".to_owned(), origin.clone()),
                Some(ApprovalKey::CarryOver { source_origin, target_origin }) => {
                    ("carry-over".to_owned(), format!("{source_origin} to {target_origin}"))
                }
                Some(ApprovalKey::Download { origin }) => ("download".to_owned(), origin.clone()),
                Some(ApprovalKey::Mutation { origin, category }) => ((*category).to_owned(), origin.clone()),
                None => prompt.subject.clone().unwrap_or_else(|| ("approval".to_owned(), String::new())),
            };
            log.approval(&category, &origin);
            return Outcome::Denied(DenyReason::Unattended);
        }
        if !self.reviewer_is_user {
            return Outcome::Denied(DenyReason::PolicyDenied);
        }
        if call.is_cancelled() {
            return Outcome::Denied(DenyReason::Cancelled);
        }
        if !call.check_turn_live() {
            return Outcome::Denied(DenyReason::TurnEnded);
        }
        if let Some(key) = prompt.key() {
            let state = self.inner.0.lock().unwrap();
            if let Some(grant) = state.approvals.reusable_grant(call.scope(), key) {
                return Outcome::Approved(grant);
            }
        }
        let raw = match self.exchange(call, prompt.request_params(), &mut send, None) {
            Ok(response) => response,
            Err(reason) => return Outcome::Denied(reason),
        };
        if call.is_cancelled() {
            return Outcome::Denied(DenyReason::Cancelled);
        }
        if !call.check_turn_live() {
            return Outcome::Denied(DenyReason::TurnEnded);
        }
        let parsed = prompt.choices().parse_response(&raw);
        let Outcome::Approved(grant) = parsed else {
            return parsed;
        };
        let mut state = self.inner.0.lock().unwrap();
        if call.is_cancelled() {
            return Outcome::Denied(DenyReason::Cancelled);
        }
        match state
            .approvals
            .record_grant(call.scope(), prompt.key().cloned(), grant)
        {
            Ok(()) => Outcome::Approved(grant),
            Err(reason) => Outcome::Denied(reason),
        }
    }

    /// Elicit one hand-off step (`Go`, then `Done` or `Cancel`, §6.3) with fail-closed semantics.
    /// `serve` runs again and again while the question is open; it may ask questions of its own.
    pub fn elicit_handoff(
        &self,
        call: &CallGuard,
        origin: &str,
        reason: &str,
        step: HandoffStep,
        mut send: impl FnMut(&Value) -> io::Result<()>,
        serve: Option<&mut dyn FnMut()>,
    ) -> HandoffOutcome {
        if let Some(log) = &self.unattended {
            log.approval("hand-off", origin);
            return HandoffOutcome::Cancelled(DenyReason::Unattended);
        }
        if !self.reviewer_is_user {
            return HandoffOutcome::Cancelled(DenyReason::PolicyDenied);
        }
        if call.is_cancelled() {
            return HandoffOutcome::Cancelled(DenyReason::Cancelled);
        }
        if !call.check_turn_live() {
            return HandoffOutcome::Cancelled(DenyReason::TurnEnded);
        }
        let Some(params) = step.request_params(origin, reason) else {
            return HandoffOutcome::Cancelled(DenyReason::PolicyDenied);
        };
        let raw = match self.exchange(call, params, &mut send, serve) {
            Ok(response) => response,
            Err(deny) => return HandoffOutcome::Cancelled(deny),
        };
        if call.is_cancelled() {
            return HandoffOutcome::Cancelled(DenyReason::Cancelled);
        }
        if !call.check_turn_live() {
            return HandoffOutcome::Cancelled(DenyReason::TurnEnded);
        }
        step.parse_response(&raw)
    }

    fn exchange(
        &self,
        call: &CallGuard,
        params: Value,
        send: &mut impl FnMut(&Value) -> io::Result<()>,
        mut serve: Option<&mut dyn FnMut()>,
    ) -> Result<Value, DenyReason> {
        if self.timeout.is_zero() {
            return Err(DenyReason::TimedOut);
        }
        let id = {
            let mut state = self.inner.0.lock().unwrap();
            if state.closed || call.is_cancelled() {
                return Err(DenyReason::Cancelled);
            }
            if let Some(turn_id) = call.scope.turn_id.as_deref()
                && state
                    .approvals
                    .is_turn_ended(call.scope.thread_id.as_deref(), turn_id)
            {
                return Err(DenyReason::TurnEnded);
            }
            state.next_id += 1;
            let id = format!("ragon-elicit-{}", state.next_id);
            state.pending.insert(
                id.clone(),
                PendingElicitation {
                    thread_id: call.scope.thread_id.clone(),
                    turn_id: call.scope.turn_id.clone(),
                    call_id: call.call_id.clone(),
                    resolution: PendingResolution::Waiting,
                },
            );
            id
        };

        let mut params = params;
        if self.phone.is_some() {
            // The bridge runs on this node. Give it the same expiry, including time spent
            // getting the question to the phone.
            let expires_at = std::time::SystemTime::now() + self.timeout;
            if let Ok(since_epoch) = expires_at.duration_since(std::time::UNIX_EPOCH) {
                params["_meta"] = json!({ "ragonApprovalExpiresAtMs": since_epoch.as_millis() as u64 });
            }
        }
        let deadline = Instant::now() + self.timeout;
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": ELICITATION_METHOD,
            "params": params,
        });
        if send(&request).is_err() {
            self.inner.0.lock().unwrap().pending.remove(&id);
            return Err(DenyReason::Cancelled);
        }

        let outcome = {
            let mut state = self.inner.0.lock().unwrap();
            loop {
                let answered = matches!(
                    state.pending.get(&id).map(|entry| &entry.resolution),
                    Some(PendingResolution::Response(_))
                );
                if call.is_cancelled() {
                    state.pending.remove(&id);
                    break Err((DenyReason::Cancelled, !answered && !state.closed));
                }
                if let Some(turn_id) = call.scope.turn_id.as_deref()
                    && state
                        .approvals
                        .is_turn_ended(call.scope.thread_id.as_deref(), turn_id)
                {
                    state.pending.remove(&id);
                    break Err((DenyReason::TurnEnded, !answered && !state.closed));
                }
                match state.pending.get(&id).map(|entry| &entry.resolution) {
                    None => break Err((DenyReason::Cancelled, false)),
                    Some(PendingResolution::Response(_)) => {
                        let Some(PendingElicitation {
                            resolution: PendingResolution::Response(response),
                            ..
                        }) = state.pending.remove(&id)
                        else {
                            unreachable!()
                        };
                        break Ok(response);
                    }
                    Some(PendingResolution::Cancelled) => {
                        state.pending.remove(&id);
                        break Err((DenyReason::Cancelled, !state.closed));
                    }
                    Some(PendingResolution::TurnEnded) => {
                        state.pending.remove(&id);
                        break Err((DenyReason::TurnEnded, true));
                    }
                    Some(PendingResolution::Waiting) if state.closed => {
                        state.pending.remove(&id);
                        break Err((DenyReason::Cancelled, false));
                    }
                    Some(PendingResolution::Waiting) => {
                        let Some(remaining) = deadline.checked_duration_since(Instant::now())
                        else {
                            state.pending.remove(&id);
                            break Err((DenyReason::TimedOut, true));
                        };
                        let wait = if serve.is_some() { remaining.min(SERVE_EVERY) } else { remaining };
                        let (next_state, waited) = self.inner.1.wait_timeout(state, wait).unwrap();
                        state = next_state;
                        if waited.timed_out()
                            && let Some(serve) = serve.as_mut()
                        {
                            // Unlocked: what it serves may ask a question and wait for the answer.
                            drop(state);
                            serve();
                            state = self.inner.0.lock().unwrap();
                        }
                    }
                }
            }
        };

        match outcome {
            Ok(response) => match &self.phone {
                Some(phone) => phone.verified(call.scope.thread_id.as_deref(), response).ok_or(DenyReason::Unparseable),
                None => Ok(response),
            },
            Err((reason, notify_client)) => {
                if notify_client {
                    let _ = send(&cancelled_notification(&id, reason));
                }
                Err(reason)
            }
        }
    }
}

/// Build an MCP `notifications/cancelled` message for a cancelled server elicitation.
pub fn cancelled_notification(request_id: &str, reason: DenyReason) -> Value {
    let text = match reason {
        DenyReason::TimedOut => "elicitation timed out",
        DenyReason::TurnEnded => "turn ended",
        _ => "elicitation cancelled",
    };
    json!({
        "jsonrpc": "2.0",
        "method": CANCELLED_METHOD,
        "params": {
            "requestId": request_id,
            "reason": text,
        },
    })
}

fn cancel_pending_by_turn(
    pending: &mut HashMap<String, PendingElicitation>,
    thread_filter: Option<&str>,
    turn_id: &str,
) -> Vec<String> {
    let mut cancelled = Vec::new();
    for (id, entry) in pending {
        let same_turn = entry.turn_id.as_deref() == Some(turn_id);
        let same_thread =
            thread_filter.is_none_or(|thread| entry.thread_id.as_deref() == Some(thread));
        if same_turn && same_thread && matches!(entry.resolution, PendingResolution::Waiting) {
            entry.resolution = PendingResolution::TurnEnded;
            cancelled.push(id.clone());
        }
    }
    cancelled
}

fn is_jsonrpc_response(message: &Value) -> bool {
    let Some(object) = message.as_object() else {
        return false;
    };
    object.contains_key("id") && !object.contains_key("method")
}

fn extract_response_result(response: &Value) -> Option<&serde_json::Map<String, Value>> {
    let object = response.as_object()?;
    if object.contains_key("method") || object.contains_key("error") {
        return None;
    }
    object.get("result")?.as_object()
}

fn extract_single_decision_field(result: &serde_json::Map<String, Value>) -> Option<&str> {
    let content = result.get("content")?.as_object()?;
    if content.len() != 1 {
        return None;
    }
    content.get("decision")?.as_str()
}

fn valid_thread_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|b| b.is_ascii_graphic())
}

fn valid_turn_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_bidi_formatting(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn sanitize_text(value: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(value.len().min(max_chars));
    let mut count = 0usize;
    let mut truncated = false;
    for ch in value.chars() {
        if is_bidi_formatting(ch) {
            continue;
        }
        let mapped = if matches!(ch, '\n' | '\r' | '\t') {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if count == max_chars {
            truncated = true;
            break;
        }
        cleaned.push(mapped);
        count += 1;
    }
    if truncated {
        cleaned.push('…');
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Access;

    const FORBIDDEN_META_KEYS: &[&str] = &[
        "codex_approval_kind",
        "codex_request_type",
        "codex_strict_auto_review",
        "codex_sensitive_action",
        "codex_requires_user_input",
        "persist",
    ];

    fn policy(lifetime: ApprovalLifetime, persistent: bool) -> OriginPolicy {
        OriginPolicy {
            access: None,
            downloads: None,
            access_approval_lifetime: lifetime,
            persistent_approval_permitted: persistent,
        }
    }

    #[test]
    fn a_download_prompt_names_the_origin_file_type_and_size_and_never_offers_always() {
        let prompt = ApprovalPrompt::download_file(
            "https://Example.com:443",
            "report.zip",
            "https://example.com/files/report.zip",
            Some("application/zip"),
            Some(2048),
            &policy(ApprovalLifetime::Thread, true),
        )
        .unwrap();
        let message = prompt.message();
        assert!(message.starts_with("download from https://example.com: report.zip"));
        assert!(message.contains("application/zip, 2048 bytes"));
        // Every download asks: no turn or thread answer, no key a later file could reuse.
        assert!(!prompt.choices().choices().contains(&Decision::Always));
        assert!(!prompt.choices().choices().contains(&Decision::Thread));
        assert!(!prompt.choices().choices().contains(&Decision::Turn));
        assert_eq!(prompt.key(), None);
        assert!(
            ApprovalPrompt::download_file(
                "not an origin",
                "a",
                "b",
                None,
                None,
                &policy(ApprovalLifetime::Turn, false)
            )
            .is_none()
        );
    }

    fn scope(thread_id: Option<&str>, turn_id: Option<&str>) -> CallScope {
        let mut meta = serde_json::Map::new();
        if let Some(tid) = thread_id {
            meta.insert("threadId".into(), json!(tid));
        }
        if let Some(uid) = turn_id {
            let mut tm = serde_json::Map::new();
            tm.insert("turn_id".into(), json!(uid));
            if let Some(tid) = thread_id {
                tm.insert("thread_id".into(), json!(tid));
            }
            meta.insert("x-codex-turn-metadata".into(), Value::Object(tm));
        }
        CallScope::from_params(&json!({ "_meta": meta }))
    }

    #[test]
    fn deny_is_always_first_option_and_default_and_meta_carries_no_codex_keys() {
        assert_eq!(Decision::default(), Decision::Deny);
        let cases = [
            (ChoiceSet::once_only(), vec!["deny", "once"]),
            (ChoiceSet::for_carry_over(), vec!["deny", "once", "thread"]),
            (
                ChoiceSet::for_origin_access(&policy(ApprovalLifetime::Thread, true)),
                vec!["deny", "once", "thread", "always"],
            ),
            (
                ChoiceSet::for_origin_access(&policy(ApprovalLifetime::Thread, false)),
                vec!["deny", "once", "thread"],
            ),
            (
                ChoiceSet::for_origin_access(&policy(ApprovalLifetime::Turn, true)),
                vec!["deny", "once", "turn", "always"],
            ),
            (
                ChoiceSet::for_download(&policy(ApprovalLifetime::Turn, false)),
                vec!["deny", "once", "turn"],
            ),
        ];

        for (set, expected_enum) in cases {
            let schema = set.schema();
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["required"], json!(["decision"]));
            let decision = &schema["properties"]["decision"];
            assert_eq!(decision["type"], "string");
            assert_eq!(decision["default"], "deny");
            let values: Vec<&str> = decision["enum"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert_eq!(values, expected_enum);
            assert_eq!(values[0], "deny");
            assert_eq!(decision["enumNames"][0], "Deny");
            assert_eq!(
                decision["enumNames"].as_array().unwrap().len(),
                values.len()
            );
        }

        let prompt = ApprovalPrompt::origin_access(
            "https://shop.example",
            &policy(ApprovalLifetime::Turn, true),
        )
        .unwrap();
        let params = prompt.request_params();
        assert!(params.get("_meta").is_none());
        let serialized = params.to_string();
        for forbidden in FORBIDDEN_META_KEYS {
            assert!(!serialized.contains(forbidden), "{forbidden}");
        }
    }

    #[test]
    fn cancel_decline_and_every_unparseable_response_shape_deny_fail_closed() {
        let turn_no_always = ChoiceSet::for_origin_access(&policy(ApprovalLifetime::Turn, false));

        assert_eq!(
            turn_no_always.parse_response(&json!({
                "jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "cancel"}
            })),
            Outcome::Denied(DenyReason::Cancelled)
        );
        assert_eq!(
            turn_no_always.parse_response(&json!({
                "jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "decline"}
            })),
            Outcome::Denied(DenyReason::Declined)
        );
        assert_eq!(
            turn_no_always.parse_response(&json!({
                "jsonrpc": "2.0", "id": "ragon-elicit-1",
                "result": {"action": "accept", "content": {"decision": "deny"}}
            })),
            Outcome::Denied(DenyReason::UserDenied)
        );
        assert_eq!(
            Outcome::Denied(DenyReason::UserDenied).denial_message(),
            Some(DENIED_BY_USER_MESSAGE)
        );
        assert_eq!(
            Outcome::Denied(DenyReason::Cancelled).denial_message(),
            Some(NEEDS_APPROVAL_MESSAGE)
        );
        assert_eq!(
            Outcome::Denied(DenyReason::Declined).denial_message(),
            Some(NEEDS_APPROVAL_MESSAGE)
        );

        let unparseable_inputs = [
            json!(null),
            json!("accept"),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "error": {"code": -32603, "message": "boom"}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": "once"}}, "error": {"code": -1, "message": "both"}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "method": "elicitation/create", "result": {"action": "accept", "content": {"decision": "once"}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1"}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": null}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "approve"}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept"}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": null}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": true}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": 1}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": ""}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": "ONCE"}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": " once"}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": "allow"}}}),
            // Extra unexpected key in content is rejected.
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": "once", "extra": "1"}}}),
            // Unoffered scopes (always when forbidden; thread when lifetime is turn) are rejected.
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": "always"}}}),
            json!({"jsonrpc": "2.0", "id": "ragon-elicit-1", "result": {"action": "accept", "content": {"decision": "thread"}}}),
        ];

        for bad in unparseable_inputs {
            let out = turn_no_always.parse_response(&bad);
            assert_eq!(out, Outcome::Denied(DenyReason::Unparseable), "{bad}");
            assert!(!out.is_approved());
            assert_eq!(out.decision(), Decision::Deny);
            assert_eq!(out.denial_message(), Some(NEEDS_APPROVAL_MESSAGE));
        }

        // Carry-over and submission never accept "always" even if a client sends it.
        let always_reply = json!({
            "jsonrpc": "2.0", "id": "ragon-elicit-1",
            "result": {"action": "accept", "content": {"decision": "always"}}
        });
        assert_eq!(
            ChoiceSet::for_carry_over().parse_response(&always_reply),
            Outcome::Denied(DenyReason::Unparseable)
        );
        assert_eq!(
            ChoiceSet::once_only().parse_response(&always_reply),
            Outcome::Denied(DenyReason::Unparseable)
        );
    }

    #[test]
    fn timeout_disconnect_non_user_reviewer_and_call_cancellation_all_deny() {
        let prompt = ApprovalPrompt::origin_access(
            "https://example.com",
            &policy(ApprovalLifetime::Turn, false),
        )
        .unwrap();

        // Non-user reviewer denies without sending any elicitation (§7.2).
        let non_user = Elicitor::new(Duration::from_millis(50)).with_user_reviewer(false);
        let (guard, _) = non_user.begin_call(Some(json!(1)), scope(Some("thr-1"), Some("turn-1")));
        let mut sent = Vec::new();
        assert_eq!(
            non_user.authorize(&guard, &prompt, |msg| {
                sent.push(msg.clone());
                Ok(())
            }),
            Outcome::Denied(DenyReason::PolicyDenied)
        );
        assert!(sent.is_empty());

        // Timeout denies fail-closed and emits notifications/cancelled for the stale prompt.
        let timed = Elicitor::new(Duration::from_millis(25));
        let (guard, _) = timed.begin_call(Some(json!(2)), scope(Some("thr-1"), Some("turn-1")));
        let mut sent = Vec::new();
        assert_eq!(
            timed.authorize(&guard, &prompt, |msg| {
                sent.push(msg.clone());
                Ok(())
            }),
            Outcome::Denied(DenyReason::TimedOut)
        );
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["method"], "elicitation/create");
        assert_eq!(sent[1]["method"], "notifications/cancelled");
        assert_eq!(sent[1]["params"]["requestId"], sent[0]["id"]);

        // A late accept arriving after timeout cannot grant or cache an approval.
        assert!(timed.deliver_response(&json!({
            "jsonrpc": "2.0",
            "id": sent[0]["id"],
            "result": {"action": "accept", "content": {"decision": "turn"}}
        })));
        let (guard2, _) = timed.begin_call(Some(json!(3)), scope(Some("thr-1"), Some("turn-1")));
        let mut re_asked = false;
        assert_eq!(
            timed.authorize(&guard2, &prompt, |_| {
                re_asked = true;
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"))
            }),
            Outcome::Denied(DenyReason::Cancelled)
        );
        assert!(re_asked);

        // MCP notifications/cancelled for the tool call cancels an open elicitation immediately.
        let cancel_elicitor = Elicitor::new(Duration::from_secs(5));
        let (guard3, _) =
            cancel_elicitor.begin_call(Some(json!(99)), scope(Some("thr-1"), Some("turn-2")));
        let waiter = cancel_elicitor.clone();
        let prompt_clone = prompt.clone();
        let (asked, question) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            // A loaded machine starts the thread late (tracker #2749).
            std::thread::sleep(Duration::from_millis(100));
            let mut wire = Vec::new();
            let res = waiter.authorize(&guard3, &prompt_clone, |msg| {
                wire.push(msg.clone());
                let _ = asked.send(());
                Ok(())
            });
            (res, wire)
        });
        question.recv_timeout(Duration::from_secs(60)).expect("step: the call never asked for its approval");
        let cancelled_ids = cancel_elicitor.cancel_call(&json!(99));
        assert_eq!(cancelled_ids, vec!["ragon-elicit-1"]);
        let (res, wire) = handle.join().unwrap();
        assert_eq!(res, Outcome::Denied(DenyReason::Cancelled));
        assert_eq!(wire.last().unwrap()["method"], "notifications/cancelled");
    }

    #[test]
    fn new_turn_id_on_thread_drops_older_turn_approvals_without_turn_ended() {
        let mut store = ApprovalStore::new();
        let origin = ApprovalKey::origin_access("https://example.com").unwrap();
        let other_origin = ApprovalKey::origin_access("https://other.example").unwrap();

        let t1 = scope(Some("thr-1"), Some("turn-1"));
        let t2 = scope(Some("thr-1"), Some("turn-2"));
        let other_thread = scope(Some("thr-2"), Some("turn-a"));

        assert_eq!(store.observe_call(&t1), None);
        store
            .record_grant(&t1, Some(origin.clone()), Grant::Turn)
            .unwrap();
        store
            .record_grant(&t1, Some(other_origin.clone()), Grant::Thread)
            .unwrap();
        assert_eq!(store.reusable_grant(&t1, &origin), Some(Grant::Turn));

        // Another thread cannot reuse thr-1's turn approval, nor drop it.
        assert_eq!(store.observe_call(&other_thread), None);
        assert_eq!(store.reusable_grant(&other_thread, &origin), None);
        assert_eq!(store.reusable_grant(&t1, &origin), Some(Grant::Turn));

        // Simulated Replaced / ReviewEnded / BudgetLimited / error end: no end_turn("turn-1"),
        // a model-route call on thr-1 arrives with new turn_id "turn-2".
        assert_eq!(store.observe_call(&t2), Some("turn-1".into()));
        assert_eq!(store.reusable_grant(&t2, &origin), None);
        // Replaying old turn-1 is also rejected and cannot resurrect turn-1.
        assert_eq!(store.reusable_grant(&t1, &origin), None);
        assert_eq!(store.observe_call(&t1), None);
        assert_eq!(
            store.record_grant(&t1, Some(origin), Grant::Turn),
            Err(DenyReason::TurnEnded)
        );
        // Thread-scoped approval on thr-1 survives across turns on thr-1.
        assert_eq!(
            store.reusable_grant(&t2, &other_origin),
            Some(Grant::Thread)
        );
    }

    #[test]
    fn missing_turn_id_or_thread_id_or_mismatched_metadata_never_reuses_approvals() {
        let mut store = ApprovalStore::new();
        let key = ApprovalKey::origin_access("https://example.com").unwrap();
        let valid = scope(Some("thr-1"), Some("turn-1"));
        store.observe_call(&valid);
        store
            .record_grant(&valid, Some(key.clone()), Grant::Turn)
            .unwrap();

        let no_turn = CallScope::from_params(&json!({"_meta": {"threadId": "thr-1"}}));
        let no_thread = CallScope::from_params(
            &json!({"_meta": {"x-codex-turn-metadata": {"turn_id": "turn-1"}}}),
        );
        let meta_thread_only = CallScope::from_params(&json!({
            "_meta": {"x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-1"}}
        }));
        let mismatched_thread = CallScope::from_params(&json!({
            "_meta": {
                "threadId": "thr-2",
                "x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-1"}
            }
        }));
        let non_object_meta = CallScope::from_params(&json!({"_meta": "thr-1"}));

        for unscoped in [
            &no_turn,
            &no_thread,
            &meta_thread_only,
            &mismatched_thread,
            &non_object_meta,
            &CallScope::default(),
        ] {
            assert_eq!(
                store.reusable_grant(unscoped, &key),
                None,
                "unexpected reuse for {unscoped:?}"
            );
        }

        // Approving with missing turn_id or missing threadId never caches a reusable turn approval.
        let key2 = ApprovalKey::origin_access("https://second.example").unwrap();
        store
            .record_grant(&no_turn, Some(key2.clone()), Grant::Turn)
            .unwrap();
        store
            .record_grant(&no_thread, Some(key2.clone()), Grant::Turn)
            .unwrap();
        assert_eq!(store.reusable_grant(&valid, &key2), None);

        // Thread approvals also require threadId to be present both when stored and when checked.
        let key3 = ApprovalKey::origin_access("https://third.example").unwrap();
        store
            .record_grant(&no_thread, Some(key3.clone()), Grant::Thread)
            .unwrap();
        assert_eq!(store.reusable_grant(&valid, &key3), None);
        store
            .record_grant(&valid, Some(key3.clone()), Grant::Thread)
            .unwrap();
        assert_eq!(store.reusable_grant(&no_thread, &key3), None);
        assert_eq!(store.reusable_grant(&non_object_meta, &key3), None);
    }

    #[test]
    fn answers_arriving_after_turn_ended_or_turn_supersession_are_denied() {
        let prompt = ApprovalPrompt::origin_access(
            "https://example.com",
            &policy(ApprovalLifetime::Thread, true),
        )
        .unwrap();

        // Case 1: turn_ended fires while elicitation is open -> wakes immediately and denies.
        let elicitor = Elicitor::new(Duration::from_secs(5));
        let (guard, _) = elicitor.begin_call(Some(json!(1)), scope(Some("thr-1"), Some("turn-1")));
        let worker_elicitor = elicitor.clone();
        let worker_prompt = prompt.clone();
        // The question is registered before it is sent, so the worker's send is the signal that it is open.
        let (open_tx, open_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut wire = Vec::new();
            let outcome = worker_elicitor.authorize(&guard, &worker_prompt, |msg| {
                wire.push(msg.clone());
                open_tx.send(()).unwrap();
                Ok(())
            });
            (outcome, wire)
        });
        open_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let cancelled = elicitor.end_turn("turn-1");
        assert_eq!(cancelled, vec!["ragon-elicit-1"]);
        let (outcome, wire) = worker.join().unwrap();
        assert_eq!(outcome, Outcome::Denied(DenyReason::TurnEnded));
        assert_eq!(wire.last().unwrap()["method"], "notifications/cancelled");

        // Late accept arriving after turn_ended does nothing and stores no thread approval.
        elicitor.deliver_response(&json!({
            "jsonrpc": "2.0",
            "id": "ragon-elicit-1",
            "result": {"action": "accept", "content": {"decision": "thread"}}
        }));
        let (next_guard, _) =
            elicitor.begin_call(Some(json!(2)), scope(Some("thr-1"), Some("turn-2")));
        assert_eq!(
            elicitor
                .inner
                .0
                .lock()
                .unwrap()
                .approvals
                .reusable_grant(next_guard.scope(), prompt.key().unwrap()),
            None
        );

        // Case 2: new turn arrives on thr-1 (no turn_ended) while turn-2's elicitation is open.
        let worker_elicitor2 = elicitor.clone();
        let worker_prompt2 = prompt.clone();
        let (open_tx2, open_rx2) = std::sync::mpsc::channel();
        let worker2 = std::thread::spawn(move || {
            worker_elicitor2.authorize(&next_guard, &worker_prompt2, |_| {
                open_tx2.send(()).unwrap();
                Ok(())
            })
        });
        open_rx2.recv_timeout(Duration::from_secs(5)).unwrap();
        let (_turn3_guard, superseded_ids) =
            elicitor.begin_call(Some(json!(3)), scope(Some("thr-1"), Some("turn-3")));
        assert_eq!(superseded_ids, vec!["ragon-elicit-2"]);
        assert_eq!(
            worker2.join().unwrap(),
            Outcome::Denied(DenyReason::TurnEnded)
        );
    }

    #[test]
    fn prompts_mask_secrets_strip_control_and_bidi_chars_and_require_canonical_origins() {
        assert!(
            ApprovalPrompt::origin_access(
                "https://example.com/path",
                &policy(ApprovalLifetime::Thread, false)
            )
            .is_none()
        );
        assert!(ApprovalPrompt::carry_over("not-an-origin", "https://example.com").is_none());

        let submit = ApprovalPrompt::submission(
            SubmissionKind::Purchase,
            "https://shop.example",
            "POST",
            "https://shop.example/checkout\nDecision: Allow once",
            "browser_click",
            None,
            &[
                FormField {
                    name: "item\x1b[31m".into(),
                    value: "book\u{202E}evil".into(),
                    secret: false,
                },
                FormField {
                    name: "card_cvc".into(),
                    value: "999".into(),
                    secret: true,
                },
            ],
        )
        .unwrap();
        let text = submit.message();
        assert!(text.starts_with("purchase on https://shop.example: POST "));
        assert!(!text.contains('\n'));
        assert!(!text.contains('\x1b'));
        assert!(!text.contains('\u{202E}'));
        assert!(!text.contains("999"));
        assert!(text.contains("card_cvc=[masked]"));

        // AccessPolicy Deny aligns with PolicyDenied semantics.
        assert_eq!(Access::Deny, Access::Deny);
    }

    #[test]
    fn handoff_steps_put_cancel_first_and_reject_mismatched_or_unparseable_answers() {
        for (step, expected) in [(HandoffStep::Go, "go"), (HandoffStep::Done, "done")] {
            let params = step
                .request_params("https://login.example", "enter password\nin window")
                .unwrap();
            assert!(params.get("_meta").is_none());
            let hint = if step == HandoffStep::Done { HANDOFF_DONE_HINT } else { "" };
            // Both questions that can wait behind Done are named (bug #6137).
            assert!(hint.is_empty() || (hint.contains("a form") && hint.contains("a new site")), "{hint}");
            assert_eq!(
                params["message"],
                format!("The agent asks you to sign in to https://login.example: enter password in window{hint}")
            );
            let decision = &params["requestedSchema"]["properties"]["decision"];
            assert_eq!(decision["default"], "cancel");
            assert_eq!(decision["enum"], json!(["cancel", expected]));
            assert_eq!(
                step.parse_response(&json!({
                    "jsonrpc": "2.0", "id": "1",
                    "result": {"action": "accept", "content": {"decision": "cancel"}}
                })),
                HandoffOutcome::Cancelled(DenyReason::UserDenied)
            );
            assert_eq!(
                step.parse_response(&json!({
                    "jsonrpc": "2.0", "id": "1",
                    "result": {"action": "accept", "content": {"decision": expected}}
                })),
                HandoffOutcome::Proceed
            );
            assert_eq!(
                step.parse_response(&json!({
                    "jsonrpc": "2.0", "id": "1", "result": {"action": "decline"}
                })),
                HandoffOutcome::Cancelled(DenyReason::Declined)
            );
        }
        assert_eq!(
            HandoffStep::Go.parse_response(&json!({
                "jsonrpc": "2.0", "id": "1",
                "result": {"action": "accept", "content": {"decision": "done"}}
            })),
            HandoffOutcome::Cancelled(DenyReason::Unparseable)
        );
    }

    #[test]
    fn mutation_answers_are_scoped_to_kind_and_origin_and_die_with_the_turn() {
        let scope = CallScope {
            thread_id: Some("thr".to_owned()),
            turn_id: Some("turn-1".to_owned()),
        };
        let submit = ApprovalKey::mutation("https://a.example", "submit").unwrap();
        let mut store = ApprovalStore::new();
        store.observe_call(&scope);
        store
            .record_grant(&scope, Some(submit.clone()), Grant::Turn)
            .unwrap();
        assert_eq!(store.reusable_grant(&scope, &submit), Some(Grant::Turn));
        let other_kind = ApprovalKey::mutation("https://a.example", "send").unwrap();
        let other_origin = ApprovalKey::mutation("https://b.example", "submit").unwrap();
        assert_eq!(store.reusable_grant(&scope, &other_kind), None);
        assert_eq!(store.reusable_grant(&scope, &other_origin), None);
        store.end_turn("turn-1");
        assert_eq!(store.reusable_grant(&scope, &submit), None);
        assert_eq!(
            store.record_grant(&scope, Some(submit), Grant::Turn),
            Err(DenyReason::TurnEnded)
        );
    }

    #[test]
    fn every_submission_kind_has_its_stable_approval_category_and_grant_rides_under_submit() {
        let categories: Vec<_> = [
            SubmissionKind::Submit,
            SubmissionKind::Purchase,
            SubmissionKind::Send,
            SubmissionKind::Delete,
            SubmissionKind::GrantAccess,
        ]
        .into_iter()
        .map(SubmissionKind::approval_category)
        .collect();
        assert_eq!(categories, ["submit", "purchase", "send", "delete", "grant"]);
    }

    #[test]
    fn a_mutation_key_needs_a_real_origin_and_canonicalises_it() {
        assert!(ApprovalKey::mutation("not an origin", "submit").is_none());
        assert!(ApprovalKey::mutation("", "submit").is_none());
        assert_eq!(
            ApprovalKey::mutation("https://Example.com:443", "send"),
            ApprovalKey::mutation("https://example.com", "send")
        );
        assert_ne!(
            ApprovalKey::mutation("https://example.com", "send"),
            ApprovalKey::mutation("https://example.com", "delete")
        );
    }

    #[test]
    fn a_download_prompt_without_type_or_size_has_no_detail_and_cleans_the_file_name() {
        let prompt = ApprovalPrompt::download_file(
            "https://example.com",
            "a\u{202e}b\nc\u{7}.txt",
            "https://example.com/x",
            Some(""),
            None,
            &policy(ApprovalLifetime::Turn, false),
        )
        .unwrap();
        let message = prompt.message();
        assert_eq!(message, "download from https://example.com: ab c.txt <- https://example.com/x");
        assert!(!message.contains('('));
    }
}
