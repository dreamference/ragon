//! What the server may say to a browser, and about which targets (`BU13`, §5.2, §8.2).
//!
//! A DevTools connection controls every window of the profile it reaches (U18), so the
//! boundary is this code, not the browser's. Two rules are enforced at the transport, before a
//! byte is written and before an event is read by anyone else:
//!
//! 1. **A fixed method allowlist.** Only the methods listed here ever leave. Methods that read
//!    cookies, storage or other targets, evaluate script, or change browser-wide settings are
//!    absent, and so is anything new: an unknown method fails closed.
//! 2. **Owned targets only.** A command that names a target, or runs in a session, is sent only
//!    for a target the server created itself, or a pop-up opened by one of those. Events of any
//!    other target or session are dropped before the caller sees them.

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// The most targets the agent may own at once (§5.2): its tabs, pop-ups included.
pub const MAX_OWNED_TARGETS: usize = 3;

/// Every method the server sends to a browser it launched itself.
pub const ALLOWED_CDP_METHODS: &[&str] = &[
    "Accessibility.getFullAXTree",
    "Accessibility.getPartialAXTree",
    "Browser.cancelDownload",
    "Browser.close",
    "Browser.getVersion",
    "Browser.setDownloadBehavior",
    "Browser.setPermission",
    "DOM.describeNode",
    "DOM.focus",
    "DOM.getBoxModel",
    "DOM.getDocument",
    "DOM.scrollIntoViewIfNeeded",
    "Fetch.continueRequest",
    "Fetch.continueResponse",
    "Fetch.enable",
    "Fetch.failRequest",
    "Fetch.takeResponseBodyAsStream",
    "IO.close",
    "IO.read",
    "Input.dispatchKeyEvent",
    "Input.dispatchMouseEvent",
    "Input.insertText",
    "Log.enable",
    "Network.enable",
    "Page.captureScreenshot",
    "Page.enable",
    "Page.getFrameTree",
    "Page.getLayoutMetrics",
    "Page.getNavigationHistory",
    "Page.navigate",
    "Page.navigateToHistoryEntry",
    "Page.setInterceptFileChooserDialog",
    "Runtime.enable",
    "Runtime.runIfWaitingForDebugger",
    "Target.activateTarget",
    "Target.attachToTarget",
    "Target.autoAttachRelated",
    "Target.closeTarget",
    "Target.createTarget",
];

/// What only a browser the server owns may be told: browser-wide settings and the process.
pub const CLEAN_ONLY_CDP_METHODS: &[&str] = &[
    "Browser.close",
    "Browser.setDownloadBehavior",
    "Browser.setPermission",
];

/// Every method the server sends to the user's own browser: the list above without the
/// browser-wide ones. Downloads and permissions there are decided per target (§5.2).
pub const ATTACHED_ALLOWED_CDP_METHODS: &[&str] = &[
    "Accessibility.getFullAXTree",
    "Accessibility.getPartialAXTree",
    "Browser.cancelDownload",
    "Browser.getVersion",
    "DOM.describeNode",
    "DOM.focus",
    "DOM.getBoxModel",
    "DOM.getDocument",
    "DOM.scrollIntoViewIfNeeded",
    "Fetch.continueRequest",
    "Fetch.continueResponse",
    "Fetch.enable",
    "Fetch.failRequest",
    "Fetch.takeResponseBodyAsStream",
    "IO.close",
    "IO.read",
    "Input.dispatchKeyEvent",
    "Input.dispatchMouseEvent",
    "Input.insertText",
    "Log.enable",
    "Network.enable",
    "Page.captureScreenshot",
    "Page.enable",
    "Page.getFrameTree",
    "Page.getLayoutMetrics",
    "Page.getNavigationHistory",
    "Page.navigate",
    "Page.navigateToHistoryEntry",
    "Page.setInterceptFileChooserDialog",
    "Runtime.enable",
    "Runtime.runIfWaitingForDebugger",
    "Target.activateTarget",
    "Target.attachToTarget",
    "Target.autoAttachRelated",
    "Target.closeTarget",
    "Target.createTarget",
];

/// Whether `method` may be sent to a browser of this kind.
pub fn method_allowed(method: &str, attached: bool) -> bool {
    let list = if attached {
        ATTACHED_ALLOWED_CDP_METHODS
    } else {
        ALLOWED_CDP_METHODS
    };
    list.contains(&method)
}

/// Methods that act on the browser, not on one page's session: they carry no `sessionId`.
fn is_browser_level(method: &str) -> bool {
    method.starts_with("Target.") || method.starts_with("Browser.")
}

/// Why a command was refused before it was written.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// The method is not on the allowlist.
    Method(String),
    /// The command names a target the server does not own.
    ForeignTarget(String),
    /// The command runs in a session of a target the server does not own.
    ForeignSession(String),
    /// A page-level command carries no session, or a browser-level one carries a session.
    Envelope(String),
    /// The agent already owns the most targets it may.
    TabLimit,
    /// The first tab of a window must open a window of its own; later tabs join it.
    Window(String),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Method(method) => write!(f, "DevTools method {method} is not allowed"),
            Self::ForeignTarget(target) => {
                write!(f, "target {target} was not created by the agent")
            }
            Self::ForeignSession(session) => {
                write!(f, "session {session} does not belong to an agent target")
            }
            Self::Envelope(method) => write!(f, "{method} is sent with the wrong session scope"),
            Self::TabLimit => write!(
                f,
                "tab limit reached: at most {MAX_OWNED_TARGETS} agent tabs may be open"
            ),
            Self::Window(why) => f.write_str(why),
        }
    }
}

impl From<Refusal> for std::io::Error {
    fn from(refusal: Refusal) -> Self {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refused before sending: {refusal}"),
        )
    }
}

/// What the transport does with one incoming message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// Pass it on.
    Keep,
    /// Drop it: it is about something the agent does not own.
    Drop,
    /// Drop it and close this pop-up: the agent is at its tab limit.
    RefusePopup(String),
}

/// A command in flight whose reply changes what is owned.
#[derive(Clone, Debug)]
enum Pending {
    Create,
    Attach(String),
    Close(String),
}

/// The targets and sessions the agent owns, and the rules that keep it to them.
#[derive(Debug)]
pub struct TargetScope {
    attached: bool,
    /// Test-only: check and drop nothing, for tests of framing alone.
    #[cfg(test)]
    open: bool,
    targets: HashSet<String>,
    /// `sessionId` to the target it drives.
    sessions: HashMap<String, String>,
    pending: HashMap<u64, Pending>,
}

impl TargetScope {
    pub fn new(attached: bool) -> Self {
        Self {
            attached,
            #[cfg(test)]
            open: false,
            targets: HashSet::new(),
            sessions: HashMap::new(),
            pending: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn open_for_framing_tests() -> Self {
        Self {
            open: true,
            ..Self::new(false)
        }
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    /// Marks the browser as the user's own. One-way: a connection that is the user's browser
    /// never becomes a browser the server owns again.
    pub fn mark_attached(&mut self) {
        self.attached = true;
    }

    pub fn owned_count(&self) -> usize {
        self.targets.len()
    }

    pub fn owned_targets(&self) -> Vec<String> {
        let mut targets: Vec<String> = self.targets.iter().cloned().collect();
        targets.sort();
        targets
    }

    pub fn owns_target(&self, target_id: &str) -> bool {
        self.targets.contains(target_id)
    }

    pub fn owns_session(&self, session_id: &str) -> bool {
        self.sessions.contains_key(session_id)
    }

    #[cfg(test)]
    pub(crate) fn own_session(&mut self, session: &str, target: &str) {
        self.sessions.insert(session.to_owned(), target.to_owned());
    }

    /// Takes a target as the agent's own: one it created, or a pop-up of one of its tabs.
    pub fn own(&mut self, target_id: &str) {
        self.targets.insert(target_id.to_owned());
    }

    /// Whether a command may be written. Nothing is recorded: [`Self::sent`] does that.
    pub fn check(
        &self,
        method: &str,
        params: &Value,
        session_id: Option<&str>,
    ) -> Result<(), Refusal> {
        #[cfg(test)]
        if self.open {
            return Ok(());
        }
        if !method_allowed(method, self.attached) {
            return Err(Refusal::Method(method.to_owned()));
        }
        match (is_browser_level(method), session_id) {
            (true, Some(_)) => return Err(Refusal::Envelope(method.to_owned())),
            (false, None) => return Err(Refusal::Envelope(method.to_owned())),
            (false, Some(session)) => {
                if !self.owns_session(session) {
                    return Err(Refusal::ForeignSession(session.to_owned()));
                }
            }
            (true, None) => {}
        }
        match method {
            "Target.attachToTarget"
            | "Target.closeTarget"
            | "Target.activateTarget"
            | "Target.autoAttachRelated" => {
                let target = params.get("targetId").and_then(Value::as_str).unwrap_or("");
                if !self.owns_target(target) {
                    return Err(Refusal::ForeignTarget(target.to_owned()));
                }
            }
            "Target.createTarget" => {
                // A create in flight will own a target when its reply lands: count it now.
                let owned = self.targets.len() + self.pending_creates();
                if owned >= MAX_OWNED_TARGETS {
                    return Err(Refusal::TabLimit);
                }
                if self.attached {
                    let new_window = params.get("newWindow").and_then(Value::as_bool) == Some(true);
                    if owned == 0 && !new_window {
                        return Err(Refusal::Window(
                            "the agent's first tab opens a window of its own".to_owned(),
                        ));
                    }
                    if owned > 0 && new_window {
                        return Err(Refusal::Window(
                            "later agent tabs join the agent's window".to_owned(),
                        ));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn pending_creates(&self) -> usize {
        self.pending
            .values()
            .filter(|pending| matches!(pending, Pending::Create))
            .count()
    }

    /// Records a command that was written, so its reply can change what is owned.
    pub fn sent(&mut self, id: u64, method: &str, params: &Value) {
        let target = params.get("targetId").and_then(Value::as_str);
        let pending = match (method, target) {
            ("Target.createTarget", _) => Pending::Create,
            ("Target.attachToTarget", Some(target)) => Pending::Attach(target.to_owned()),
            ("Target.closeTarget", Some(target)) => Pending::Close(target.to_owned()),
            _ => return,
        };
        self.pending.insert(id, pending);
    }

    /// Looks at one incoming message and says whether to pass it on. A reply may add or remove
    /// an owned target; an event of anything not owned is dropped.
    pub fn admit(&mut self, message: &Value) -> Verdict {
        #[cfg(test)]
        if self.open {
            return Verdict::Keep;
        }
        if let Some(id) = message.get("id").and_then(Value::as_u64) {
            self.settle(id, message);
            return Verdict::Keep;
        }
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Verdict::Drop;
        };
        let envelope_session = message.get("sessionId").and_then(Value::as_str);
        if method.starts_with("Target.") {
            // The envelope's session, when there is one, is where the event was raised.
            if envelope_session.is_some_and(|session| !self.owns_session(session)) {
                return Verdict::Drop;
            }
            return self.admit_target_event(method, &message["params"]);
        }
        match envelope_session {
            Some(session) if self.owns_session(session) => Verdict::Keep,
            Some(_) => Verdict::Drop,
            // A browser-wide event names no target. In a browser the server owns they are all
            // its own; in the user's browser they may be about the user's windows.
            None if !self.attached && method.starts_with("Browser.") => Verdict::Keep,
            None => Verdict::Drop,
        }
    }

    fn settle(&mut self, id: u64, message: &Value) {
        let Some(pending) = self.pending.remove(&id) else {
            return;
        };
        if message.get("error").is_some() {
            // A close that fails names a target that is already gone.
            if let Pending::Close(target) = pending {
                self.forget(&target);
            }
            return;
        }
        let result = &message["result"];
        match pending {
            Pending::Create => {
                if let Some(target) = result.get("targetId").and_then(Value::as_str) {
                    self.targets.insert(target.to_owned());
                }
            }
            Pending::Attach(target) => {
                if let Some(session) = result.get("sessionId").and_then(Value::as_str) {
                    self.sessions.insert(session.to_owned(), target);
                }
            }
            Pending::Close(target) => self.forget(&target),
        }
    }

    fn forget(&mut self, target_id: &str) {
        self.targets.remove(target_id);
        self.sessions.retain(|_, target| target != target_id);
    }

    fn opener_is_owned(&self, info: &Value) -> bool {
        // A page's main frame has the same ID as its target.
        ["openerId", "openerFrameId"].iter().any(|key| {
            info.get(key)
                .and_then(Value::as_str)
                .is_some_and(|opener| self.owns_target(opener))
        })
    }

    fn admit_target_event(&mut self, method: &str, params: &Value) -> Verdict {
        if method == "Target.detachedFromTarget" {
            // A detach names the session, and in older browsers the target too.
            let session = params.get("sessionId").and_then(Value::as_str);
            let owned = session.is_some_and(|session| self.owns_session(session))
                || params
                    .get("targetId")
                    .and_then(Value::as_str)
                    .is_some_and(|target| self.owns_target(target));
            if let Some(session) = session.filter(|_| owned) {
                // The agent's tab is gone (the person closed its window): it is not owned now.
                if let Some(target) = self.sessions.remove(session) {
                    self.targets.remove(&target);
                }
            }
            if let Some(target) = params.get("targetId").and_then(Value::as_str) {
                if owned {
                    self.forget(target);
                }
            }
            return if owned { Verdict::Keep } else { Verdict::Drop };
        }
        let info = params.get("targetInfo").unwrap_or(params);
        let Some(target) = info
            .get("targetId")
            .or_else(|| params.get("targetId"))
            .and_then(Value::as_str)
        else {
            return Verdict::Drop;
        };
        // A worker of an owned page, attached by `Target.autoAttachRelated` at `/airgapped on`
        // in the browser the server owns: its session is owned so its requests can be gated,
        // but it is not a tab and never counts against the tab limit (`BU23`, §9.2 Layer 1).
        if method == "Target.attachedToTarget"
            && !self.attached
            && matches!(
                info.get("type").and_then(Value::as_str),
                Some("worker" | "shared_worker" | "service_worker")
            )
        {
            if let Some(session) = params.get("sessionId").and_then(Value::as_str) {
                self.sessions.insert(session.to_owned(), target.to_owned());
                return Verdict::Keep;
            }
            return Verdict::Drop;
        }
        match method {
            "Target.targetCreated" | "Target.attachedToTarget" | "Target.targetInfoChanged" => {
                if !self.owns_target(target) {
                    let is_page = info.get("type").and_then(Value::as_str) == Some("page");
                    // `Target.autoAttachRelated` is only ever sent for an owned target, so a
                    // page attached without a session of ours is a pop-up of an owned tab,
                    // even when `noopener` left `openerId` out. Created and changed events
                    // carry no such proof and still need the opener.
                    let related = method == "Target.attachedToTarget";
                    if !(is_page && (related || self.opener_is_owned(info))) {
                        return Verdict::Drop;
                    }
                    if self.targets.len() + self.pending_creates() >= MAX_OWNED_TARGETS {
                        return Verdict::RefusePopup(target.to_owned());
                    }
                    self.targets.insert(target.to_owned());
                }
                if method == "Target.attachedToTarget"
                    && let Some(session) = params.get("sessionId").and_then(Value::as_str)
                {
                    self.sessions.insert(session.to_owned(), target.to_owned());
                }
                Verdict::Keep
            }
            "Target.targetDestroyed" | "Target.targetCrashed" => {
                if !self.owns_target(target) {
                    return Verdict::Drop;
                }
                if method == "Target.targetDestroyed" {
                    self.forget(target);
                }
                Verdict::Keep
            }
            _ => Verdict::Drop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope_with_tab(attached: bool) -> TargetScope {
        let mut scope = TargetScope::new(attached);
        scope.own("T1");
        scope.sessions.insert("S1".to_owned(), "T1".to_owned());
        scope
    }

    #[test]
    fn the_lists_agree_and_hold_no_dangerous_method() {
        let mut union: Vec<&str> = ATTACHED_ALLOWED_CDP_METHODS
            .iter()
            .chain(CLEAN_ONLY_CDP_METHODS)
            .copied()
            .collect();
        union.sort_unstable();
        union.dedup();
        let mut all = ALLOWED_CDP_METHODS.to_vec();
        all.sort_unstable();
        assert_eq!(union, all);
        for method in CLEAN_ONLY_CDP_METHODS {
            assert!(!ATTACHED_ALLOWED_CDP_METHODS.contains(method), "{method}");
        }
        for method in [
            "Network.getCookies",
            "Network.getAllCookies",
            "Network.setCookie",
            "Storage.getCookies",
            "DOMStorage.getDOMStorageItems",
            "IndexedDB.requestDatabase",
            "Target.getTargets",
            "Target.setDiscoverTargets",
            "Target.setAutoAttach",
            "Target.getTargetInfo",
            "Target.detachFromTarget",
            "Runtime.evaluate",
            "Runtime.callFunctionOn",
            "DOM.setFileInputFiles",
            "Input.dispatchDragEvent",
            "Browser.grantPermissions",
            "Browser.getWindowForTarget",
            "Page.setDownloadBehavior",
            "Page.addScriptToEvaluateOnNewDocument",
            "Page.printToPDF",
            "Network.getResponseBody",
            "Emulation.setUserAgentOverride",
        ] {
            assert!(!ALLOWED_CDP_METHODS.contains(&method), "{method}");
            assert!(!method_allowed(method, true), "{method}");
            assert!(!method_allowed(method, false), "{method}");
        }
    }

    #[test]
    fn page_methods_need_an_owned_session_and_browser_methods_none() {
        let scope = scope_with_tab(true);
        assert!(scope.check("Page.enable", &json!({}), Some("S1")).is_ok());
        assert_eq!(
            scope.check("Page.enable", &json!({}), Some("USER")),
            Err(Refusal::ForeignSession("USER".to_owned()))
        );
        assert_eq!(
            scope.check("Page.enable", &json!({}), None),
            Err(Refusal::Envelope("Page.enable".to_owned()))
        );
        assert_eq!(
            scope.check("Target.closeTarget", &json!({"targetId": "T1"}), Some("S1")),
            Err(Refusal::Envelope("Target.closeTarget".to_owned()))
        );
    }

    #[test]
    fn a_foreign_target_is_never_attached_closed_or_activated() {
        let scope = scope_with_tab(true);
        for method in [
            "Target.attachToTarget",
            "Target.closeTarget",
            "Target.activateTarget",
        ] {
            assert!(
                scope
                    .check(method, &json!({"targetId": "T1"}), None)
                    .is_ok()
            );
            assert_eq!(
                scope.check(method, &json!({"targetId": "USER"}), None),
                Err(Refusal::ForeignTarget("USER".to_owned())),
                "{method}"
            );
            assert!(scope.check(method, &json!({}), None).is_err(), "{method}");
        }
    }

    #[test]
    fn a_reply_to_create_and_attach_makes_the_target_and_session_owned() {
        let mut scope = TargetScope::new(true);
        let create = json!({"newWindow": true, "url": "about:blank"});
        assert!(scope.check("Target.createTarget", &create, None).is_ok());
        scope.sent(1, "Target.createTarget", &create);
        assert_eq!(
            scope.admit(&json!({"id": 1, "result": {"targetId": "T9"}})),
            Verdict::Keep
        );
        assert!(scope.owns_target("T9"));
        scope.sent(2, "Target.attachToTarget", &json!({"targetId": "T9"}));
        scope.admit(&json!({"id": 2, "result": {"sessionId": "S9"}}));
        assert!(scope.owns_session("S9"));
        scope.sent(3, "Target.closeTarget", &json!({"targetId": "T9"}));
        scope.admit(&json!({"id": 3, "result": {"success": true}}));
        assert!(!scope.owns_target("T9") && !scope.owns_session("S9"));
    }

    #[test]
    fn a_failed_create_owns_nothing() {
        let mut scope = TargetScope::new(false);
        scope.sent(1, "Target.createTarget", &json!({}));
        scope.admit(&json!({"id": 1, "error": {"code": -32000}}));
        assert_eq!(scope.owned_count(), 0);
    }

    #[test]
    fn the_first_attached_tab_opens_a_window_and_later_tabs_join_it() {
        let mut scope = TargetScope::new(true);
        assert!(matches!(
            scope.check("Target.createTarget", &json!({"url": "about:blank"}), None),
            Err(Refusal::Window(_))
        ));
        scope.own("T1");
        assert!(matches!(
            scope.check("Target.createTarget", &json!({"newWindow": true}), None),
            Err(Refusal::Window(_))
        ));
        assert!(
            scope
                .check("Target.createTarget", &json!({"url": "about:blank"}), None)
                .is_ok()
        );
        // A browser the server launched has one window of its own.
        let clean = TargetScope::new(false);
        assert!(clean.check("Target.createTarget", &json!({}), None).is_ok());
    }

    #[test]
    fn the_tab_limit_holds_for_created_tabs() {
        let mut scope = TargetScope::new(false);
        for index in 0..MAX_OWNED_TARGETS {
            scope.own(&format!("T{index}"));
        }
        assert_eq!(
            scope.check("Target.createTarget", &json!({}), None),
            Err(Refusal::TabLimit)
        );
    }

    #[test]
    fn events_of_foreign_sessions_and_targets_are_dropped() {
        let mut scope = scope_with_tab(true);
        let event = |session: &str| json!({"method": "Page.frameNavigated", "sessionId": session, "params": {}});
        assert_eq!(scope.admit(&event("S1")), Verdict::Keep);
        assert_eq!(scope.admit(&event("USER")), Verdict::Drop);
        assert_eq!(
            scope.admit(&json!({"method": "Page.frameNavigated", "params": {}})),
            Verdict::Drop
        );
        assert_eq!(
            scope.admit(&json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": "USER", "type": "page"}}})),
            Verdict::Drop
        );
        assert_eq!(
            scope.admit(&json!({"method": "Target.targetInfoChanged", "params": {"targetInfo": {"targetId": "T1", "type": "page"}}})),
            Verdict::Keep
        );
        assert_eq!(
            scope.admit(
                &json!({"method": "Target.targetDestroyed", "params": {"targetId": "USER"}})
            ),
            Verdict::Drop
        );
    }

    #[test]
    fn a_popup_of_an_agent_tab_is_adopted_and_one_of_a_user_tab_is_not() {
        let mut scope = scope_with_tab(true);
        let created = |target: &str, opener: &str| {
            json!({"method": "Target.targetCreated", "params": {"targetInfo": {
                "targetId": target, "type": "page", "openerId": opener}}})
        };
        assert_eq!(scope.admit(&created("P1", "T1")), Verdict::Keep);
        assert!(scope.owns_target("P1"));
        assert_eq!(scope.admit(&created("P2", "USER")), Verdict::Drop);
        assert!(!scope.owns_target("P2"));
        // The opening frame of a page has the page's own ID.
        let by_frame = json!({"method": "Target.targetCreated", "params": {"targetInfo": {
            "targetId": "P3", "type": "page", "openerFrameId": "T1"}}});
        assert_eq!(scope.admit(&by_frame), Verdict::Keep);
        assert_eq!(scope.owned_count(), 3);
    }

    #[test]
    fn a_popup_over_the_tab_limit_is_refused_not_adopted() {
        let mut scope = scope_with_tab(true);
        scope.own("T2");
        scope.own("T3");
        let created = json!({"method": "Target.targetCreated", "params": {"targetInfo": {
            "targetId": "P1", "type": "page", "openerId": "T1"}}});
        assert_eq!(scope.admit(&created), Verdict::RefusePopup("P1".to_owned()));
        assert_eq!(scope.owned_count(), 3);
        assert!(!scope.owns_target("P1"));
    }

    #[test]
    fn a_detach_or_a_failed_close_frees_the_target_for_the_next_window() {
        let mut scope = scope_with_tab(true);
        let detach = json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "S1"}});
        assert_eq!(scope.admit(&detach), Verdict::Keep);
        assert!(!scope.owns_session("S1") && !scope.owns_target("T1"));
        assert!(
            scope
                .check("Target.createTarget", &json!({"newWindow": true}), None)
                .is_ok()
        );
        let mut scope = scope_with_tab(true);
        scope.sent(4, "Target.closeTarget", &json!({"targetId": "T1"}));
        scope.admit(&json!({"id": 4, "error": {"message": "No target with given id"}}));
        assert_eq!(scope.owned_count(), 0);
        // A detach of a session the agent never owned changes nothing.
        let mut scope = scope_with_tab(true);
        let foreign =
            json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "USER"}});
        assert_eq!(scope.admit(&foreign), Verdict::Drop);
        assert_eq!(scope.owned_count(), 1);
    }

    #[test]
    fn an_auto_attached_popup_session_becomes_owned_with_its_target() {
        let mut scope = scope_with_tab(true);
        let attached = json!({"method": "Target.attachedToTarget", "sessionId": "S1",
            "params": {"sessionId": "SP", "targetInfo": {
                "targetId": "P1", "type": "page", "openerId": "T1"}}});
        assert_eq!(scope.admit(&attached), Verdict::Keep);
        assert!(scope.owns_session("SP"));
        let foreign = json!({"method": "Target.attachedToTarget", "sessionId": "USER",
            "params": {"sessionId": "SX", "targetInfo": {"targetId": "U1", "type": "page"}}});
        assert_eq!(scope.admit(&foreign), Verdict::Drop);
        assert!(!scope.owns_session("SX"));
    }

    #[test]
    fn a_noopener_popup_attached_by_auto_attach_is_owned_up_to_the_cap() {
        let mut scope = scope_with_tab(false);
        let attached = |t: &str, sess: &str| {
            json!({"method": "Target.attachedToTarget", "params": {
                "sessionId": sess, "waitingForDebugger": true,
                "targetInfo": {"targetId": t, "type": "page"}}})
        };
        assert_eq!(scope.admit(&attached("P1", "SP1")), Verdict::Keep);
        assert!(scope.owns_target("P1") && scope.owns_session("SP1"));
        assert_eq!(scope.admit(&attached("P2", "SP2")), Verdict::Keep);
        assert_eq!(
            scope.admit(&attached("P3", "SP3")),
            Verdict::RefusePopup("P3".to_owned())
        );
        assert!(!scope.owns_target("P3") && !scope.owns_session("SP3"));
        // Created events still need an owned opener.
        let created = json!({"method": "Target.targetCreated", "params": {
            "targetInfo": {"targetId": "P4", "type": "page"}}});
        assert_eq!(TargetScope::new(false).admit(&created), Verdict::Drop);
    }

    #[test]
    fn a_popup_is_refused_when_in_flight_creates_fill_the_cap() {
        let mut scope = scope_with_tab(false);
        // Two creates are still in flight: with T1 that is the cap, so a pop-up has no room.
        for id in 1..=2 {
            scope.sent(id, "Target.createTarget", &json!({}));
        }
        let attached = json!({"method": "Target.attachedToTarget", "params": {
            "sessionId": "SP1", "waitingForDebugger": true,
            "targetInfo": {"targetId": "P1", "type": "page"}}});
        assert_eq!(
            scope.admit(&attached),
            Verdict::RefusePopup("P1".to_owned())
        );
        assert!(!scope.owns_target("P1") && !scope.owns_session("SP1"));
    }

    #[test]
    fn auto_attach_is_allowed_only_for_owned_targets_and_runif_only_in_owned_sessions() {
        let scope = scope_with_tab(false);
        assert!(
            scope
                .check("Target.autoAttachRelated", &json!({"targetId": "T1"}), None)
                .is_ok()
        );
        assert!(
            scope
                .check("Target.autoAttachRelated", &json!({"targetId": "U"}), None)
                .is_err()
        );
        assert!(
            scope
                .check("Runtime.runIfWaitingForDebugger", &json!({}), Some("S1"))
                .is_ok()
        );
        assert!(
            scope
                .check("Runtime.runIfWaitingForDebugger", &json!({}), Some("X"))
                .is_err()
        );
    }

    #[test]
    fn creates_in_flight_count_towards_the_cap_and_the_first_window() {
        let mut scope = TargetScope::new(false);
        for id in 1..=3 {
            assert!(scope.check("Target.createTarget", &json!({}), None).is_ok());
            scope.sent(id, "Target.createTarget", &json!({}));
        }
        assert_eq!(
            scope.check("Target.createTarget", &json!({}), None),
            Err(Refusal::TabLimit)
        );
        let mut attached = TargetScope::new(true);
        let first = json!({"newWindow": true});
        assert!(attached.check("Target.createTarget", &first, None).is_ok());
        attached.sent(1, "Target.createTarget", &first);
        // A second create now joins the window; a second new window is refused.
        assert!(attached.check("Target.createTarget", &first, None).is_err());
        assert!(
            attached
                .check("Target.createTarget", &json!({}), None)
                .is_ok()
        );
    }

    fn worker_attached(session: &str) -> Value {
        json!({"method": "Target.attachedToTarget", "params": {
            "sessionId": session, "waitingForDebugger": true,
            "targetInfo": {"targetId": "W1", "type": "worker", "url": "http://127.0.0.1/w.js"},
        }})
    }

    #[test]
    fn a_worker_of_the_clean_browser_is_gated_by_session_and_is_not_a_tab() {
        let mut scope = scope_with_tab(false);
        let before = scope.targets.len();
        assert!(matches!(scope.admit(&worker_attached("WS1")), Verdict::Keep));
        assert!(scope.owns_session("WS1"));
        assert!(!scope.owns_target("W1"), "a worker never counts as a tab");
        assert_eq!(scope.targets.len(), before);
        // Its requests pass the session check, its detach is kept and frees the session.
        assert!(scope.check("Fetch.enable", &json!({}), Some("WS1")).is_ok());
        let detach = json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "WS1"}});
        assert!(matches!(scope.admit(&detach), Verdict::Keep));
        assert!(!scope.owns_session("WS1"));
    }

    #[test]
    fn a_worker_attached_in_the_users_browser_is_dropped() {
        let mut scope = scope_with_tab(true);
        assert!(matches!(scope.admit(&worker_attached("WS1")), Verdict::Drop));
        assert!(!scope.owns_session("WS1"));
    }
}
