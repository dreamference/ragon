//! The [`ActionGate`] for submit, purchase, send, delete and grant (`BU17`, §§4.6, 7.1, 7.2).
//!
//! Before an acting tool dispatches input, the planned action is classified; a match asks the
//! user (or is denied by `policy.toml`) before any input event is sent. The gate also opens an
//! action window: for about three seconds after the action, the page's own unsafe requests
//! (POST, PUT, PATCH, DELETE, an authorization endpoint) are paused by DevTools request
//! interception, so nothing leaves the machine until the policy and the user have answered.
//! A denied request is cancelled with `Fetch.failRequest`. Prompts name the category, the
//! canonical origin, the method and target, and the form's field values with secrets masked.

use crate::act_tools::{ActionGate, PlannedAction};
use crate::config::{Access, ApprovalLifetime, BrowserConfig};
use crate::elicit::{ApprovalKey, ApprovalPrompt, ChoiceSet, NEEDS_APPROVAL_MESSAGE, Outcome};
use crate::mcp::{Call, ToolOutput};
use crate::origins::resolve_airgap_level;
use crate::policy::{CategoryPolicy, MutationPolicy};
use crate::read_tools::{
    ACTION_WINDOW, ACTION_WINDOW_QUIET, BrowserSession, HeldRequest, PumpEnd, ValidatedUrl,
    validate_navigation_url,
};
use crate::triggers::{
    Category, action_endpoint, action_fields, classify_action, classify_request, grant_app,
    tool_name,
};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Refusal when the policy forbids a category without asking (§7.4).
pub const BLOCKED_BY_POLICY_MESSAGE: &str = "not sent: blocked by browser policy";

/// Approvals that cover the requests of the action that was just approved.
#[derive(Default)]
struct WindowState {
    approved: Vec<(String, Category)>,
}

impl WindowState {
    fn covers(&self, origin: &str, category: Category) -> bool {
        self.approved.iter().any(|(approved_origin, approved)| {
            approved_origin == origin && (*approved == category || category == Category::Submit)
        })
    }
}

/// The production gate behind `ActDispatcher::with_action_gate` (`BU17`).
pub struct MutationGate {
    codex_home: PathBuf,
    requirements_file: PathBuf,
    airgap_reader: Box<dyn Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync>,
    window: Mutex<WindowState>,
    /// The action being gated and its page address, for prompts about its requests.
    current: Mutex<Option<(PlannedAction, String)>>,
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
        Self {
            codex_home,
            requirements_file,
            airgap_reader: Box::new(reader),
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
    ) -> Result<(), ToolOutput> {
        let Some((action, page_url)) = self.current.lock().unwrap().clone() else {
            return Err(Self::denied(NEEDS_APPROVAL_MESSAGE));
        };
        let policy = MutationPolicy::load(&self.codex_home, &self.requirements_file);
        if policy.for_category(category) == CategoryPolicy::Deny {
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
        let tiers = config.origin_access_tiers(&origin);
        let access = tiers
            .managed_origin_access
            .or(tiers.managed_default_access)
            .or(tiers.user_origin_access)
            .or(tiers.user_default_access);
        if access == Some(Access::Deny) {
            return Err(Self::denied(BLOCKED_BY_POLICY_MESSAGE));
        }
        if self.window.lock().unwrap().covers(&origin, category) {
            return Ok(());
        }
        let repeat: Option<ApprovalLifetime> = category
            .repeatable()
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
                self.window
                    .lock()
                    .unwrap()
                    .approved
                    .push((origin, category));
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
            state.approved.clear();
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
        self.window.lock().unwrap().approved.clear();
        *self.current.lock().unwrap() = Some((action.clone(), page_url.to_owned()));
        if let Some(category) = classify_action(action, page_url) {
            let (method, target) = action_endpoint(action, page_url);
            self.decide(call, category, &method, &target)?;
        }
        // Even an unclassified click can make the page POST; pause its requests.
        session
            .lock()
            .unwrap()
            .arm_request_window(session_id)
            .map_err(|err| ToolOutput::error(format!("could not pause requests: {err}")))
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
        self.decide(call, category, &request.method, &request.url)
    }

    fn action_finished(&self, session: &Mutex<BrowserSession>, _session_id: &str) {
        self.close_window(session);
    }
}
