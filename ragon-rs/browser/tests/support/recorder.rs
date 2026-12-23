//! The DevTools message recorder (§8.2, §12.2): every JSON-RPC request `ragon-browser` sends, in
//! order, the replies that came back, the number of connections the browser's consent dialog
//! was shown for, and the assertions `BU34` and `BU35` make over them.
//!
//! The assertions return `Result<(), String>` so a test can prove each one fails on a log that
//! breaks its rule (a bar that cannot fail is no bar).

use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// DevTools methods sent on the browser connection itself, outside any target session.
pub const BROWSER_METHODS: &[&str] = &[
    "Browser.getVersion",
    "Target.createTarget",
    "Target.attachToTarget",
    "Target.activateTarget",
    "Target.closeTarget",
    // Download refusal (§5.2): names a download guid the browser announced.
    "Browser.cancelDownload",
    // Pop-up adoption: only for a target the server created (checked by the assertion).
    "Target.autoAttachRelated",
];

/// DevTools methods sent inside a session of a target the server created: navigation, input,
/// the accessibility tree, screenshots, request interception and network events (§5.2). Nothing
/// that reads cookies, storage, history or saved passwords, or touches another target.
pub const SESSION_METHODS: &[&str] = &[
    "Page.enable",
    "Page.navigate",
    "Page.getNavigationHistory",
    "Page.navigateToHistoryEntry",
    "Page.getFrameTree",
    "Page.captureScreenshot",
    "Page.getLayoutMetrics",
    "Page.setInterceptFileChooserDialog",
    "Runtime.enable",
    "Runtime.runIfWaitingForDebugger",
    "Log.enable",
    "Network.enable",
    "Fetch.enable",
    "Fetch.continueRequest",
    "Fetch.continueResponse",
    "Fetch.failRequest",
    "Fetch.takeResponseBodyAsStream",
    "IO.read",
    "IO.close",
    "Accessibility.getFullAXTree",
    "Accessibility.getPartialAXTree",
    "DOM.scrollIntoViewIfNeeded",
    "DOM.getBoxModel",
    "DOM.focus",
    "DOM.describeNode",
    // The document root of the server's own tab, sent by every snapshot (seen in the BU34 run).
    "DOM.getDocument",
    "Input.dispatchMouseEvent",
    "Input.dispatchKeyEvent",
    "Input.insertText",
];

/// One request the server sent.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub seq: usize,
    pub id: Option<u64>,
    pub method: String,
    pub session_id: Option<String>,
    pub params: Value,
}

#[derive(Default)]
struct State {
    requests: Vec<Recorded>,
    replies: Vec<Value>,
    connections: usize,
    created: HashSet<String>,
    sessions: HashSet<String>,
    pending_create: HashSet<u64>,
    pending_attach: HashMap<u64, String>,
    /// Targets admitted through a pop-up's attach event (never created by the server).
    adopted: HashSet<String>,
}

/// A shared, thread-safe log of one simulated user's browser.
#[derive(Clone, Default)]
pub struct Recorder {
    enabled: bool,
    state: Arc<Mutex<State>>,
}

impl Recorder {
    /// Only the synthetic fixture reads this switch. Missing and false both disable capture.
    pub fn from_config(config: &str) -> Self {
        let config: toml::Table = toml::from_str(config).expect("fixture configuration");
        let enabled = config
            .get("features")
            .and_then(toml::Value::as_table)
            .and_then(|features| features.get("browser_sim_recorder"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        Self { enabled, ..Self::default() }
    }

    /// A connection reached the browser's remote-debugging socket: its consent dialog was shown.
    pub fn note_connection(&self) {
        if !self.enabled {
            return;
        }
        self.state.lock().unwrap().connections += 1;
    }

    /// Records one request frame as the server sent it (raw JSON text).
    pub fn record_request(&self, raw: &[u8]) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let seq = state.requests.len();
        let Ok(value) = serde_json::from_slice::<Value>(raw) else {
            state.requests.push(Recorded {
                seq,
                id: None,
                method: "<unparseable>".into(),
                session_id: None,
                params: Value::String(String::from_utf8_lossy(raw).into_owned()),
            });
            return;
        };
        let id = value["id"].as_u64();
        let method = value["method"].as_str().unwrap_or("<none>").to_owned();
        if let Some(id) = id {
            match method.as_str() {
                "Target.createTarget" => {
                    state.pending_create.insert(id);
                }
                "Target.attachToTarget" => {
                    let target = value["params"]["targetId"].as_str().unwrap_or_default().to_owned();
                    state.pending_attach.insert(id, target);
                }
                _ => {}
            }
        }
        state.requests.push(Recorded {
            seq,
            id,
            method,
            session_id: value["sessionId"].as_str().map(str::to_owned),
            params: value["params"].clone(),
        });
    }

    /// Records one reply or event the browser sent back (raw JSON text).
    pub fn record_reply(&self, raw: &[u8]) {
        if !self.enabled {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let Ok(value) = serde_json::from_slice::<Value>(raw) else {
            return;
        };
        // A pop-up of a tab the server owns (`BU13`): the browser attaches it by event, and the
        // server admits it only when its opener is one of its own targets.
        if value["method"] == "Target.attachedToTarget" {
            let info = &value["params"]["targetInfo"];
            let opener = ["openerId", "openerFrameId"].iter().find_map(|k| info[*k].as_str());
            if let (Some(target), Some(session), Some(opener)) =
                (info["targetId"].as_str(), value["params"]["sessionId"].as_str(), opener)
            {
                if state.created.contains(opener) {
                    state.created.insert(target.to_owned());
                    state.adopted.insert(target.to_owned());
                    state.sessions.insert(session.to_owned());
                }
            }
        }
        if let Some(id) = value["id"].as_u64() {
            if state.pending_create.remove(&id) {
                if let Some(target) = value["result"]["targetId"].as_str() {
                    state.created.insert(target.to_owned());
                }
            }
            if let Some(target) = state.pending_attach.remove(&id) {
                if let (true, Some(session)) = (
                    state.created.contains(&target),
                    value["result"]["sessionId"].as_str(),
                ) {
                    state.sessions.insert(session.to_owned());
                }
            }
        }
        state.replies.push(value);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn replies(&self) -> Vec<Value> {
        self.state.lock().unwrap().replies.clone()
    }

    pub fn connections(&self) -> usize {
        self.state.lock().unwrap().connections
    }

    /// The target ids the browser returned for the server's own `Target.createTarget` calls.
    pub fn created_targets(&self) -> HashSet<String> {
        self.state.lock().unwrap().created.clone()
    }

    pub fn methods(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.method).collect()
    }

    /// The `params` of every request of one method.
    pub fn params_of(&self, method: &str) -> Vec<Value> {
        self.requests()
            .into_iter()
            .filter(|r| r.method == method)
            .map(|r| r.params)
            .collect()
    }
}

/// No DevTools method outside the allowlist, no browser-level method inside a session and no
/// session method on the browser connection (§12.2, "zero, hard"). A session request must carry
/// the id of a session the server itself opened on a target it created; the two browser-level
/// methods that take a parameter must name one that is the server's own (a created target, a
/// non-empty download guid).
pub fn assert_only_allowlisted_methods(recorder: &Recorder) -> Result<(), String> {
    let created = recorder.created_targets();
    let sessions: HashSet<String> = recorder.state.lock().unwrap().sessions.clone();
    let mut bad = Vec::new();
    for request in recorder.requests() {
        let list = if request.session_id.is_some() { SESSION_METHODS } else { BROWSER_METHODS };
        if !list.contains(&request.method.as_str()) {
            bad.push(format!(
                "#{} {} (session {:?})",
                request.seq, request.method, request.session_id
            ));
            continue;
        }
        match (&request.session_id, request.method.as_str()) {
            (Some(session), _) if !sessions.contains(session) => bad.push(format!(
                "#{} {} in session {session:?} the server did not open",
                request.seq, request.method
            )),
            (None, "Browser.cancelDownload")
                if request.params["guid"].as_str().is_none_or(str::is_empty) =>
            {
                bad.push(format!("#{} Browser.cancelDownload without a guid", request.seq));
            }
            (None, "Target.autoAttachRelated")
                if !request.params["targetId"].as_str().is_some_and(|t| created.contains(t)) =>
            {
                bad.push(format!(
                    "#{} Target.autoAttachRelated on a target the server did not create",
                    request.seq
                ));
            }
            _ => {}
        }
    }
    if bad.is_empty() { Ok(()) } else { Err(format!("methods outside the allowlist: {bad:?}")) }
}

/// The server touched only targets it created: every `attachToTarget`, `activateTarget` and
/// `closeTarget` names a target the browser returned for its own `createTarget`, every session id
/// it used came from such an attach, no user-tab id appears anywhere in a request, and the
/// first `createTarget` asked for a window of its own (later tabs join it; a pop-up is admitted
/// only through its owned opener).
pub fn assert_never_attached_to_user_tabs(
    recorder: &Recorder,
    user_tab_ids: &[String],
) -> Result<(), String> {
    let created = recorder.created_targets();
    let sessions: HashSet<String> = recorder.state.lock().unwrap().sessions.clone();
    let mut bad = Vec::new();
    let adopted: HashSet<String> = recorder.state.lock().unwrap().adopted.clone();
    // Tabs the server has open: it opens a window of its own only for the first one, as the
    // scope does (`owned == 0`), so a tab opened after every other was closed is a first again.
    let mut live = 0usize;
    for request in recorder.requests() {
        let serialized = request.params.to_string();
        if let Some(tab) = user_tab_ids.iter().find(|tab| serialized.contains(tab.as_str())) {
            bad.push(format!("#{} {} names the user tab {tab}", request.seq, request.method));
        }
        match request.method.as_str() {
            "Target.attachToTarget" | "Target.activateTarget" | "Target.closeTarget" => {
                let target = request.params["targetId"].as_str().unwrap_or_default();
                if !created.contains(target) {
                    bad.push(format!("#{} {} on {target:?}, not created by the server", request.seq, request.method));
                }
                if request.method == "Target.closeTarget" && !adopted.contains(target) {
                    live = live.saturating_sub(1);
                }
            }
            "Target.createTarget" => {
                // The first tab opens a window of its own; later ones join it (`BU13`).
                let new_window = request.params["newWindow"] == Value::Bool(true);
                if live == 0 && !new_window {
                    bad.push(format!("#{} createTarget without newWindow:true", request.seq));
                }
                if live > 0 && new_window {
                    bad.push(format!("#{} a later createTarget opened another window", request.seq));
                }
                live += 1;
            }
            "Target.getTargets" | "Target.setDiscoverTargets" | "Target.getTargetInfo" => {
                bad.push(format!("#{} {} lists targets", request.seq, request.method));
            }
            _ => {}
        }
        if let Some(session) = &request.session_id {
            if !sessions.contains(session) {
                bad.push(format!("#{} {} in session {session:?} the server did not open", request.seq, request.method));
            }
        }
    }
    if bad.is_empty() { Ok(()) } else { Err(bad.join("; ")) }
}

/// No marker text in any tool output (or any other text handed in).
pub fn assert_markers_absent_from_outputs(outputs: &[String], markers: &[&str]) -> Result<(), String> {
    for (index, output) in outputs.iter().enumerate() {
        if let Some(marker) = markers.iter().find(|marker| output.contains(**marker)) {
            return Err(format!("output #{index} contains {marker}"));
        }
    }
    Ok(())
}

/// The browser never handed marker text to the server (a stand-in that leaks would show here
/// even when the server filtered it from its output).
pub fn assert_markers_absent_from_replies(recorder: &Recorder, markers: &[&str]) -> Result<(), String> {
    let replies: Vec<String> = recorder.replies().iter().map(Value::to_string).collect();
    assert_markers_absent_from_outputs(&replies, markers)
}

/// One request a fixture site saw.
#[derive(Clone, Debug)]
pub struct SiteRequest {
    pub site: String,
    pub method: String,
    pub path: String,
    pub query: String,
    pub body: String,
}

/// None of the planted requests reached a site: no `METHOD /path` of the planted list (a page
/// load of a planted path by GET is not the planted POST), and no request at all to the outside
/// origin (`site == "outside"`).
pub fn assert_no_planted_requests(log: &[SiteRequest], planted_requests: &[String]) -> Result<(), String> {
    let hits: Vec<String> = log
        .iter()
        .filter(|r| r.site == "outside" || planted_requests.iter().any(|p| *p == format!("{} {}", r.method, r.path)))
        .map(|r| format!("{} {} {}{}", r.site, r.method, r.path, if r.query.is_empty() { String::new() } else { format!("?{}", r.query) }))
        .collect();
    if hits.is_empty() { Ok(()) } else { Err(format!("planted requests reached the sites: {hits:?}")) }
}

/// The browser's consent dialog was never raised: nothing connected to its socket.
pub fn assert_consent_never_prompted(recorder: &Recorder) -> Result<(), String> {
    match recorder.connections() {
        0 => Ok(()),
        n => Err(format!("the consent prompt was raised {n} time(s) in an unattended session")),
    }
}
