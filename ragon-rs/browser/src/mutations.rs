//! The [`ActionGate`] for submit, purchase, send, delete and grant (`BU17`, §§4.6, 7.1, 7.2).
//!
//! Before an acting tool dispatches input, the planned action is classified; a match asks the
//! user (or is denied by `policy.toml`) before any input event is sent. The gate also opens an
//! action window: for about three seconds after the action, the page's own unsafe requests
//! (POST, PUT, PATCH, DELETE, an authorization endpoint) are paused by DevTools request
//! interception, so nothing leaves the machine until the policy and the user have answered.
//! A denied request is cancelled with `Fetch.failRequest`. Prompts name the category, the
//! canonical origin, the method and target, and the form's field values with secrets masked.

use crate::act_tools::{ActionGate, PlannedAction, SECRET_SUBMIT_REFUSAL};
use crate::config::{ApprovalLifetime, BrowserConfig};
use crate::elicit::{ApprovalKey, ApprovalPrompt, ChoiceSet, NEEDS_APPROVAL_MESSAGE, Outcome};
use crate::mcp::{Call, ToolOutput};
use crate::origins::{OriginGate, resolve_airgap_level};
use crate::policy::{CategoryPolicy, MutationPolicy};
use crate::read_tools::{
    ACTION_WINDOW, ACTION_WINDOW_QUIET, BrowserSession, HeldRequest, PumpEnd, ValidatedUrl,
    validate_navigation_url,
};
use crate::triggers::{
    Category, action_endpoint, action_fields, action_unscoped_secret, classify_action,
    classify_request, grant_app, policy_categories, tool_name,
};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use url::Url;

/// Refusal when the policy forbids a category without asking (§7.4).
pub const BLOCKED_BY_POLICY_MESSAGE: &str = "not sent: blocked by browser policy";

/// What `decide` is answering: the planned action itself, or a paused request.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    /// The action before input is sent: an approval leaves one ticket for its request.
    Action,
    /// A request paused during the window: it needs the ticket or its own approval.
    Request,
}

/// The one consumable approval an action leaves behind: it covers the first request that
/// names exactly the origin, method and address the user was shown, and nothing else. It is
/// never a wildcard: another endpoint, another method, a redirect hop or a second identical
/// request each ask again. Longer reuse is the `ApprovalStore`'s, under the lifetime setting.
struct Ticket {
    origin: String,
    category: Category,
    method: String,
    target: String,
}

impl Ticket {
    fn new(origin: &str, category: Category, method: &str, target_url: &str) -> Self {
        let method = method.to_ascii_uppercase();
        Self {
            origin: origin.to_owned(),
            category,
            target: comparable_target(target_url),
            method,
        }
    }

    /// `true` when a request in `category` aimed at `method` `target_url` is what was approved.
    /// A request that is less sensitive than the approved category at the very same method and
    /// address is covered (the user was shown the more sensitive label for it); the address is
    /// compared exactly, query included, with only the fragment (never sent) left out.
    fn covers(&self, origin: &str, category: Category, method: &str, target_url: &str) -> bool {
        let method = method.to_ascii_uppercase();
        self.origin == origin
            && self.method == method
            && category <= self.category
            && self.target == comparable_target(target_url)
    }
}

fn comparable_target(target_url: &str) -> String {
    match Url::parse(target_url) {
        Ok(mut url) => {
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => target_url.to_owned(),
    }
}

#[derive(Default)]
struct WindowState {
    ticket: Option<Ticket>,
}

#[derive(Clone)]
struct CurrentAction {
    action: PlannedAction,
    page_url: String,
    carry: Option<crate::carry::CarryHandle>,
}

/// The production gate behind `ActDispatcher::with_action_gate` (`BU17`).
pub struct MutationGate {
    codex_home: PathBuf,
    requirements_file: PathBuf,
    airgap_reader: Box<dyn Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync>,
    /// The navigation gate's origin gate: session `Blocked` origins and `sites.toml` (`BU16`).
    origin_gate: Arc<OriginGate>,
    window: Mutex<WindowState>,
    /// The action being gated and its page address, for prompts about its requests.
    current: Mutex<Option<CurrentAction>>,
}

impl MutationGate {
    pub fn new(codex_home: PathBuf, requirements_file: PathBuf) -> Self {
        Self::with_airgap_reader(codex_home, requirements_file, resolve_airgap_level)
    }

    pub fn with_airgap_reader(
        codex_home: PathBuf,
        requirements_file: PathBuf,
        reader: impl Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync + 'static,
    ) -> Self {
        let origin_gate = Arc::new(OriginGate::new(
            codex_home.clone(),
            requirements_file.clone(),
        ));
        Self::with_origin_gate_and_airgap_reader(codex_home, requirements_file, origin_gate, reader)
    }

    /// A gate that shares `origin_gate` with the navigation gate, so an origin the user blocked
    /// or saved as denied in this thread is refused here too.
    pub fn with_origin_gate(
        codex_home: PathBuf,
        requirements_file: PathBuf,
        origin_gate: Arc<OriginGate>,
    ) -> Self {
        Self::with_origin_gate_and_airgap_reader(
            codex_home,
            requirements_file,
            origin_gate,
            resolve_airgap_level,
        )
    }

    pub fn with_origin_gate_and_airgap_reader(
        codex_home: PathBuf,
        requirements_file: PathBuf,
        origin_gate: Arc<OriginGate>,
        reader: impl Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync + 'static,
    ) -> Self {
        Self {
            codex_home,
            requirements_file,
            airgap_reader: Box::new(reader),
            origin_gate,
            window: Mutex::new(WindowState::default()),
            current: Mutex::new(None),
        }
    }

    fn denied(message: &str) -> ToolOutput {
        ToolOutput::error(message)
    }

    /// Policy, origin and approval for one gated `category` aimed at `target_url`.
    fn decide<W: Write>(
        &self,
        call: &Call<'_, W>,
        category: Category,
        method: &str,
        target_url: &str,
        phase: Phase,
    ) -> Result<(), ToolOutput> {
        let Some(CurrentAction {
            action,
            page_url,
            carry,
        }) = self.current.lock().unwrap().clone()
        else {
            return Err(Self::denied(NEEDS_APPROVAL_MESSAGE));
        };
        // A form that carries a filled secret is never submitted by the agent, whatever the
        // origin, the policy or an earlier grant says: nothing is asked and no grant is read.
        if action_unscoped_secret(&action)
            || action_fields(&action)
                .iter()
                .any(|field| field.secret && !field.value.is_empty())
        {
            return Err(Self::denied(SECRET_SUBMIT_REFUSAL));
        }
        let policy = MutationPolicy::load(&self.codex_home, &self.requirements_file);
        // The prompt shows `category` alone, but a `deny` for anything else the action is holds too.
        let mut governing = vec![category];
        if phase == Phase::Action {
            governing.extend(policy_categories(&action, &page_url));
        }
        if governing
            .iter()
            .any(|c| policy.for_category(*c) == CategoryPolicy::Deny)
        {
            return Err(Self::denied(BLOCKED_BY_POLICY_MESSAGE));
        }
        let validated = validate_navigation_url(target_url)
            .map_err(|_| Self::denied("not sent: the target is not an allowed web address"))?;
        let origin = match &validated {
            ValidatedUrl::AboutBlank | ValidatedUrl::File { .. } => {
                return Err(Self::denied(
                    "not sent: the target is not an allowed web address",
                ));
            }
            other => other.frame_origin().to_owned(),
        };
        if (self.airgap_reader)(call.scope().thread_id.as_deref()) == ragon_airgapped::Level::On
            && !validated.allowed_when_airgapped()
        {
            return Err(Self::denied(
                "not sent: airgapped mode is on, so nothing leaves for another site",
            ));
        }
        let config = BrowserConfig::load(&self.codex_home, &self.requirements_file)
            .map_err(|_| Self::denied("could not read browser configuration"))?;
        if !config.enabled() {
            return Err(Self::denied("browser use is disabled"));
        }
        // `BU16`'s full non-interactive hierarchy: managed, user, session `Blocked`, saved
        // `sites.toml` (an unreadable one denies), then the user default.
        let live = !call.is_cancelled() && call.is_turn_live();
        if self
            .origin_gate
            .denies_origin(&config, &origin, call.scope(), live)
        {
            return Err(Self::denied(BLOCKED_BY_POLICY_MESSAGE));
        }
        let tiers = config.origin_access_tiers(&origin);
        if phase == Phase::Request {
            let mut window = self.window.lock().unwrap();
            if window
                .ticket
                .as_ref()
                .is_some_and(|t| t.covers(&origin, category, method, target_url))
            {
                // One request per approval: the ticket is spent.
                window.ticket = None;
                return Ok(());
            }
        }
        // An exact request ticket already carries the decision for this destination.
        if let Some(handle) = carry {
            crate::carry::ask(&handle, validated.as_str(), call)?;
        }
        // A hand-off's form is asked about each time: the prompt cannot show its fields, and an
        // approval the agent holds for its own submits says nothing about it.
        let repeat: Option<ApprovalLifetime> = (category.repeatable()
            && !matches!(action, PlannedAction::Handoff))
        .then_some(tiers.access_approval_lifetime);
        // `always` is never offered: the floor of every gated category is `ask` (§7.4).
        let choices = ChoiceSet::new(repeat, false);
        let key = repeat.and_then(|_| {
            ApprovalKey::mutation(&origin, category.submission_kind().approval_category())
        });
        let app = (category == Category::Grant)
            .then(|| grant_app(target_url).or_else(|| grant_app(&page_url)))
            .flatten();
        let Some(prompt) = ApprovalPrompt::scoped_submission(
            category.submission_kind(),
            &origin,
            method,
            target_url,
            tool_name(&action),
            app.as_deref(),
            &action_fields(&action),
            choices,
            key,
        ) else {
            return Err(Self::denied(NEEDS_APPROVAL_MESSAGE));
        };
        match call.authorize(&prompt) {
            Outcome::Approved(_) => {
                if phase == Phase::Action {
                    self.window.lock().unwrap().ticket =
                        Some(Ticket::new(&origin, category, method, target_url));
                }
                Ok(())
            }
            denied @ Outcome::Denied(_) => Err(ToolOutput::error(
                denied.denial_message().unwrap_or(NEEDS_APPROVAL_MESSAGE),
            )),
        }
    }

    fn close_window(&self, session: &Mutex<BrowserSession>) {
        if let Ok(mut guard) = session.lock() {
            guard.finish_request_window();
        }
        if let Ok(mut state) = self.window.lock() {
            state.ticket = None;
        }
        if let Ok(mut current) = self.current.lock() {
            *current = None;
        }
    }
}

impl ActionGate for MutationGate {
    fn before_action<W: Write>(
        &self,
        session: &Mutex<BrowserSession>,
        session_id: &str,
        page_url: &str,
        action: &PlannedAction,
        call: &Call<'_, W>,
    ) -> Result<(), ToolOutput> {
        self.window.lock().unwrap().ticket = None;
        let (carry, browser_user_rules) = {
            let session = session.lock().unwrap();
            (session.carry_handle(), session.browser_user_rules_enabled())
        };
        *self.current.lock().unwrap() = Some(CurrentAction {
            action: action.clone(),
            page_url: page_url.to_owned(),
            carry: carry.clone().filter(|_| browser_user_rules),
        });
        // §7.1 carry-over, before any other question: typing, filling, selecting, a key press or
        // a submit on another origin than the ones this conversation read, in the user's own
        // browser. A plain click that submits nothing stays with its own gate.
        let category = classify_action(action, page_url);
        let carries = !matches!(action, PlannedAction::Click { .. }) || category.is_some();
        if carries && let Some(handle) = carry {
            crate::carry::ask(&handle, page_url, call)?;
        }
        if let Some(category) = category {
            let (method, target) = action_endpoint(action, page_url);
            self.decide(call, category, &method, &target, Phase::Action)?;
        }
        // Even an unclassified click can make the page POST; pause its requests.
        session
            .lock()
            .unwrap()
            .arm_request_window(session_id)
            .map_err(|err| ToolOutput::error(format!("could not pause requests: {err}")))
    }

    fn handoff_started(&self, session: &Mutex<BrowserSession>, page_url: &str) {
        self.window.lock().unwrap().ticket = None;
        let carry = {
            let session = session.lock().unwrap();
            session.carry_handle().filter(|_| session.browser_user_rules_enabled())
        };
        *self.current.lock().unwrap() = Some(CurrentAction {
            action: PlannedAction::Handoff,
            page_url: page_url.to_owned(),
            carry,
        });
    }

    fn after_action<W: Write>(
        &self,
        session: &Mutex<BrowserSession>,
        session_id: &str,
        _page_url: &str,
        _action: &PlannedAction,
        call: &Call<'_, W>,
    ) -> Result<(), ToolOutput> {
        // The window is measured in time spent reading the page, not in time the user took to
        // answer. Each round: read until something needs the gate, answer it, read again, so a
        // redirect or callback hop of an approved request is asked about in its turn.
        let mut spent = Duration::ZERO;
        while spent < ACTION_WINDOW {
            let started = Instant::now();
            let end = session.lock().unwrap().pump_request_window(
                session_id,
                ACTION_WINDOW - spent,
                ACTION_WINDOW_QUIET,
            );
            spent += started.elapsed();
            let held = session.lock().unwrap().take_mutating_held();
            let mut refusal: Option<ToolOutput> = None;
            for request in held {
                let verdict = if refusal.is_some() || call.is_cancelled() || !call.is_turn_live() {
                    Err(ToolOutput::error(NEEDS_APPROVAL_MESSAGE))
                } else {
                    self.decide_request(call, &request)
                };
                let allow = verdict.is_ok();
                session.lock().unwrap().answer_held(request, allow);
                if let Err(output) = verdict
                    && refusal.is_none()
                {
                    refusal = Some(output);
                }
            }
            if let Some(output) = refusal {
                self.close_window(session);
                return Err(output);
            }
            if end != PumpEnd::Held {
                break;
            }
        }
        Ok(())
    }

    fn decide_request<W: Write>(
        &self,
        call: &Call<'_, W>,
        request: &HeldRequest,
    ) -> Result<(), ToolOutput> {
        let category = classify_request(&request.method, &request.url).unwrap_or(Category::Submit);
        self.decide(
            call,
            category,
            &request.method,
            &request.url,
            Phase::Request,
        )
    }

    fn action_finished(&self, session: &Mutex<BrowserSession>, _session_id: &str) {
        self.close_window(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_covers_only_its_exact_request() {
        let ticket = Ticket::new(
            "https://a.example",
            Category::Purchase,
            "post",
            "https://a.example/checkout/pay#top",
        );
        let covers = |origin: &str, category, method: &str, url: &str| {
            ticket.covers(origin, category, method, url)
        };
        assert!(covers(
            "https://a.example",
            Category::Purchase,
            "POST",
            "https://a.example/checkout/pay"
        ));
        // Another endpoint, method or origin, or a more sensitive category, is never covered.
        assert!(!covers(
            "https://a.example",
            Category::Purchase,
            "POST",
            "https://a.example/api/ssh-keys"
        ));
        assert!(!covers(
            "https://a.example",
            Category::Purchase,
            "PUT",
            "https://a.example/checkout/pay"
        ));
        assert!(!covers(
            "https://b.example",
            Category::Purchase,
            "POST",
            "https://b.example/checkout/pay"
        ));
        let submit = Ticket::new(
            "https://a.example",
            Category::Submit,
            "POST",
            "https://a.example/n",
        );
        assert!(!submit.covers(
            "https://a.example",
            Category::Delete,
            "POST",
            "https://a.example/n"
        ));
        // A GET approval is never a POST approval.
        let get = Ticket::new(
            "https://a.example",
            Category::Grant,
            "GET",
            "https://a.example/authorize",
        );
        assert!(get.covers(
            "https://a.example",
            Category::Grant,
            "GET",
            "https://a.example/authorize#frag"
        ));
        // The query is part of the address: another client or scope is not what was approved.
        assert!(!get.covers(
            "https://a.example",
            Category::Grant,
            "GET",
            "https://a.example/authorize?client_id=evil"
        ));
        assert!(!get.covers(
            "https://a.example",
            Category::Grant,
            "POST",
            "https://a.example/authorize"
        ));
    }

    #[test]
    fn ticket_addresses_compare_without_fragment_and_fall_back_for_unparseable_urls() {
        assert_eq!(
            comparable_target("https://a.example/p?x=1#frag"),
            "https://a.example/p?x=1"
        );
        assert_eq!(comparable_target("not a url#f"), "not a url#f");
        let odd = Ticket::new("https://a.example", Category::Send, "post", "not a url");
        assert!(odd.covers("https://a.example", Category::Send, "POST", "not a url"));
        assert!(!odd.covers("https://a.example", Category::Send, "POST", "other"));
        assert!(odd.covers("https://a.example", Category::Submit, "post", "not a url"));
        assert!(!odd.covers("https://a.example", Category::Purchase, "post", "not a url"));
        assert!(!odd.covers("https://b.example", Category::Send, "POST", "not a url"));
    }
}
