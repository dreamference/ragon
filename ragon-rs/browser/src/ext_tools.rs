//! The browser tools over the Firefox extension route (BX1b, requirement BR-1).
//!
//! The attach route's handlers are written against DevTools. This module is the same tool
//! surface behind a small transport trait ([`ExtTransport`], implemented by the loopback
//! `ExtensionLink` and by the broker client in `ext_broker`), so nothing on the attach route
//! changes. Everything that makes the tools safe stays in the server and is checked here, never
//! in the extension: the origin gate before every navigation and after every action, the
//! untrusted frame around all page-derived text, secret fields, refs that must come from the
//! tab's own last snapshot, the airgap switch, and an approval before an action the server cannot
//! classify. The extension protocol has no request hold and no form metadata, so a click is asked
//! about unless it only toggles a control; typing never submits.
//!
//! Tools the nine extension commands cannot carry (`browser_back`, `browser_select`,
//! `browser_press`, `browser_screenshot`, `browser_console`, `browser_handoff`) answer with a
//! fixed refusal. Nothing falls back to another browser.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::elicit::{ApprovalPrompt, ChoiceSet};
use crate::ext_bridge::{Answer, Command, ExtensionLink, LinkError, url_allowed};
use crate::mcp::{Call, ToolOutput};
use crate::origins::validate_navigation_url;
use crate::read_tools::{
    CONTINUED_MARKER, MAX_AGENT_TABS, NavigationGate, clamp_wait_duration, frame_untrusted_page,
    origin_for_url,
};

/// What every extension call is bounded by.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Characters standing in for the attach route's 8,000-token read cap (four per token).
const READ_MAX_CHARS: usize = 32_000;
const SNAPSHOT_MAX_CHARS: usize = 32_000;
const MAX_ELEMENTS: usize = 500;

pub const UNSUPPORTED: &str = "is not available on the extension route; nothing was sent";
pub const LINK_GONE: &str = "the link to your Firefox ended; no tool will use another browser in this conversation. Run `ragon browser pair` and start a new conversation";
pub const AIRGAPPED: &str =
    "the extension route uses your own browser and is unavailable under /airgapped on";
const IDLE_CLOSED: &str = "[the agent's window in your Firefox was closed after ten minutes without use; browser_open opens a new one]";
pub const NEED_PAGE: &str = "no page is open: use browser_open first";
pub const STALE: &str = "the page changed; take a snapshot";
pub const SECRET_REFUSAL: &str =
    "that field holds a secret (password, code or card): the agent does not type into it";
pub const SUBMIT_REFUSAL: &str =
    "browser_type with submit is not available on the extension route; click the button instead";

/// One link to an extension, however it is reached.
pub trait ExtTransport: Send {
    fn call(
        &mut self,
        thread: &str,
        command: &Command,
        deadline: Instant,
    ) -> Result<Answer, LinkError>;
    fn take_events(&mut self) -> Vec<Value>;
    fn is_open(&self) -> bool;
}

impl ExtTransport for ExtensionLink {
    fn call(
        &mut self,
        thread: &str,
        command: &Command,
        deadline: Instant,
    ) -> Result<Answer, LinkError> {
        ExtensionLink::call(self, thread, command, deadline)
    }
    fn take_events(&mut self) -> Vec<Value> {
        ExtensionLink::take_events(self)
    }
    fn is_open(&self) -> bool {
        ExtensionLink::is_open(self)
    }
}

#[derive(Default)]
struct ThreadState {
    scope_open: bool,
    tabs: Vec<u64>,
    active: Option<usize>,
    /// The origin of the active tab's last page that the gate let through.
    approved_origin: Option<String>,
    /// Ref -> (kind, secret) of the active tab's last snapshot.
    refs: HashMap<String, (String, bool)>,
    /// The idle close took the window; the next answer says so.
    idle_closed: bool,
    /// Every origin whose page text this thread has read. Never cleared by an answer: each
    /// source stays a source for every later destination (§7.1).
    read_origins: BTreeSet<String>,
    /// The (source, destination) pairs the person has approved in this thread. A pair is asked
    /// once; an approval for one destination says nothing of another source or destination.
    approved_pairs: BTreeSet<(String, String)>,
    lost: bool,
}

impl ThreadState {
    // Refuse the new page instead of evicting an origin needed for a later approval.
    fn remember_origin(&mut self, origin: String) -> Result<(), ToolOutput> {
        // A blank page holds no site's data, and no question could name it.
        if origin == "about:blank" {
            return Ok(());
        }
        self.room_for(&origin)?;
        self.read_origins.insert(origin);
        Ok(())
    }

    fn room_for(&self, origin: &str) -> Result<(), ToolOutput> {
        if !self.read_origins.contains(origin) && self.read_origins.len() >= 64 {
            return Err(ToolOutput::error("browser origin history limit reached"));
        }
        Ok(())
    }

    fn lose_window(&mut self) {
        self.scope_open = false;
        self.tabs.clear();
        self.active = None;
        self.forget_page();
    }

    fn adopt_tab(&mut self, tab: u64) -> bool {
        if self.scope_open && !self.tabs.contains(&tab) {
            if self.tabs.len() >= MAX_AGENT_TABS {
                return false;
            }
            self.tabs.push(tab);
            self.active.get_or_insert(0);
        }
        true
    }

    /// Makes the tabs those the extension lists: it adopts pop-ups, and the person closes tabs.
    fn follow_tabs(&mut self, result: &Value) {
        let Some(listed) = result.get("tabs").and_then(Value::as_array) else {
            return;
        };
        let ids: Vec<u64> = listed.iter().filter_map(|t| t.get("id").and_then(Value::as_u64)).collect();
        let active = self.active.and_then(|i| self.tabs.get(i).copied());
        self.tabs.retain(|tab| ids.contains(tab));
        for id in ids {
            if self.tabs.len() < MAX_AGENT_TABS && !self.tabs.contains(&id) {
                self.tabs.push(id);
            }
        }
        self.active = active.and_then(|tab| self.tabs.iter().position(|t| *t == tab));
        if self.active.is_none() {
            self.forget_page();
            self.active = self.tabs.len().checked_sub(1);
        }
        self.scope_open = true;
    }

    fn forget_page(&mut self) {
        self.approved_origin = None;
        self.refs.clear();
    }
}

struct Snap {
    url: String,
    title: String,
    text: String,
    elements: Vec<(String, String, String, bool)>,
}

/// Puts a thread's state back when the call ends, on every path.
struct Held<'a> {
    owner: &'a Mutex<HashMap<String, ThreadState>>,
    busy: &'a Mutex<std::collections::HashSet<String>>,
    thread: String,
    state: Option<ThreadState>,
}

impl std::ops::Deref for Held<'_> {
    type Target = ThreadState;
    fn deref(&self) -> &ThreadState {
        self.state.as_ref().expect("held state")
    }
}
impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut ThreadState {
        self.state.as_mut().expect("held state")
    }
}
impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            lock(self.owner).insert(self.thread.clone(), state);
        }
        lock(self.busy).remove(&self.thread);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

type AirgapReader = Box<dyn Fn(Option<&str>) -> bool + Send + Sync>;

pub struct ExtensionDispatcher<T: ExtTransport> {
    transport: Mutex<T>,
    threads: Mutex<HashMap<String, ThreadState>>,
    busy: Mutex<std::collections::HashSet<String>>,
    /// Conversations told of a closed window while another's call was running: a call of theirs
    /// may have held the state then, so the next one asks the extension again.
    recheck: Mutex<std::collections::HashSet<String>>,
    airgapped: AirgapReader,
    settle: Duration,
    poll: Duration,
}

fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str(CONTINUED_MARKER);
    out
}

/// The element kinds a snapshot may name: HTML tags and input types. The page chooses the
/// attribute, so anything else (a made-up type, a sentence) is shown as "element".
const KINDS: &[&str] = &[
    "a",
    "button",
    "input",
    "select",
    "textarea",
    "summary",
    "checkbox",
    "radio",
    "submit",
    "reset",
    "image",
    "text",
    "search",
    "email",
    "tel",
    "url",
    "number",
    "date",
    "datetime-local",
    "month",
    "week",
    "time",
    "color",
    "range",
    "file",
    "hidden",
    "password",
];

fn plain_kind(kind: &str) -> String {
    if KINDS.contains(&kind) {
        kind.to_owned()
    } else {
        "element".to_owned()
    }
}

fn valid_ref(r: &str) -> bool {
    r.len() >= 2 && r.len() <= 7 && r.starts_with('e') && r[1..].bytes().all(|b| b.is_ascii_digit())
}

fn parse_snapshot(result: &Value) -> Option<Snap> {
    let url = result.get("url")?.as_str()?.to_owned();
    let title = result
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let text = result
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut elements = Vec::new();
    for e in result
        .get("elements")?
        .as_array()?
        .iter()
        .take(MAX_ELEMENTS)
    {
        let r = e.get("ref")?.as_str()?;
        if !valid_ref(r) {
            return None;
        }
        let kind = plain_kind(e.get("kind").and_then(Value::as_str).unwrap_or(""));
        let name = e
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let secret = e.get("secret").and_then(Value::as_bool).unwrap_or(false);
        elements.push((r.to_owned(), kind, name, secret));
    }
    Some(Snap {
        url,
        title,
        text,
        elements,
    })
}

impl<T: ExtTransport> ExtensionDispatcher<T> {
    pub fn new(
        transport: T,
        airgapped: impl Fn(Option<&str>) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            transport: Mutex::new(transport),
            threads: Mutex::new(HashMap::new()),
            busy: Mutex::new(Default::default()),
            recheck: Mutex::new(Default::default()),
            airgapped: Box::new(airgapped),
            settle: Duration::from_millis(300),
            poll: Duration::from_millis(500),
        }
    }

    pub fn set_timing(&mut self, settle: Duration, poll: Duration) {
        self.settle = settle;
        self.poll = poll;
    }

    /// Whether the transport is still open (a call in flight counts as open).
    pub fn is_open(&self) -> bool {
        match self.transport.try_lock() {
            Ok(t) => t.is_open(),
            Err(_) => true,
        }
    }

    /// Takes the conversation's state for one call. A second call of the same conversation while
    /// one is running is refused, so two calls never work on copies of the same state.
    fn hold(&self, thread: &str) -> Result<Held<'_>, ToolOutput> {
        if !lock(&self.busy).insert(thread.to_owned()) {
            return Err(ToolOutput::error(
                "another browser call of this conversation is still running; wait for it",
            ));
        }
        let state = lock(&self.threads).remove(thread).unwrap_or_default();
        Ok(Held {
            owner: &self.threads,
            busy: &self.busy,
            thread: thread.to_owned(),
            state: Some(state),
        })
    }

    /// Asks for the conversation's tabs. An extension that refuses has no window for it.
    fn fetch_tabs(&self, st: &mut ThreadState, thread: &str) -> Result<Vec<Value>, ToolOutput> {
        // One retry per tab that could have left the window: the extension drops one at a time.
        for _ in 0..=MAX_AGENT_TABS {
            if st.lost {
                return Err(ToolOutput::error(LINK_GONE));
            }
            let mut transport = lock(&self.transport);
            if (self.airgapped)(Some(thread)) {
                return Err(ToolOutput::error(AIRGAPPED));
            }
            let result = transport.call(thread, &Command::Tabs, Instant::now() + CALL_TIMEOUT);
            // What came with the reply is older than it: applied first, the reply has the last word.
            let events = transport.take_events();
            drop(transport);
            self.apply_events(st, thread, &events);
            match result {
                Ok(answer) if answer.untrusted => {
                    st.follow_tabs(&answer.result);
                    return Ok(answer
                        .result
                        .get("tabs")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default());
                }
                Err(LinkError::Refused(why)) if why != "no scope for thread" => {}
                Err(LinkError::Refused(_)) => break,
                Err(LinkError::BadCommand(why)) => {
                    return Err(ToolOutput::error(format!("not sent: {why}")));
                }
                _ => {
                    st.lost = true;
                    return Err(ToolOutput::error(LINK_GONE));
                }
            }
        }
        st.lose_window();
        Ok(Vec::new())
    }

    fn reconcile(&self, st: &mut ThreadState, thread: &str) {
        let _ = self.fetch_tabs(st, thread);
    }

    /// Takes in what the extension reported beside a reply.
    fn apply_events(&self, st: &mut ThreadState, thread: &str, events: &[Value]) {
        for event in events {
            let target = event.get("thread").and_then(Value::as_str);
            match (
                event.get("event").and_then(Value::as_str),
                event.get("tab").and_then(Value::as_u64),
            ) {
                (Some("window_closed"), _) => match target {
                    // Another conversation's window: its state is at rest.
                    Some(other) if other != thread => {
                        lock(&self.recheck).insert(other.to_owned());
                        if let Some(state) = lock(&self.threads).get_mut(other) {
                            state.lose_window();
                        }
                    }
                    _ => st.lose_window(),
                },
                (Some("popup_adopted"), Some(id)) => match target {
                    Some(other) if other != thread => {
                        lock(&self.recheck).insert(other.to_owned());
                        if let Some(state) = lock(&self.threads).get_mut(other) {
                            state.adopt_tab(id);
                        }
                    }
                    _ if !st.adopt_tab(id) => {
                        lock(&self.recheck).insert(thread.to_owned());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn send(
        &self,
        st: &mut ThreadState,
        thread: &str,
        command: &Command,
    ) -> Result<Answer, ToolOutput> {
        if st.lost {
            return Err(ToolOutput::error(LINK_GONE));
        }
        let mut transport = lock(&self.transport);
        if (self.airgapped)(Some(thread)) {
            return Err(ToolOutput::error(AIRGAPPED));
        }
        let result = transport.call(thread, command, Instant::now() + CALL_TIMEOUT);
        let events = transport.take_events();
        drop(transport);
        self.apply_events(st, thread, &events);
        match result {
            Ok(answer) => Ok(answer),
            Err(LinkError::Refused(why)) => {
                // What was refused may be gone. The refused command is not sent again here.
                self.reconcile(st, thread);
                Err(ToolOutput::error(format!(
                    "the extension refused the action; its reason follows\n{}",
                    frame_untrusted_page("about:blank", &why)
                )))
            }
            Err(LinkError::BadCommand(why)) => Err(ToolOutput::error(format!("not sent: {why}"))),
            Err(_) => {
                st.lost = true;
                Err(ToolOutput::error(LINK_GONE))
            }
        }
    }

    fn begin<W: Write>(&self, name: &str, call: &Call<'_, W>) -> Result<String, ToolOutput> {
        if call.is_cancelled() {
            return Err(ToolOutput::error("browser call cancelled"));
        }
        if let Some(turn) = call.turn()
            && !turn.is_active()
        {
            return Err(ToolOutput::error("browser call cancelled: turn ended"));
        }
        let Some(thread) = call.scope().thread_id.clone() else {
            return Err(ToolOutput::error(format!(
                "{name} needs a live conversation"
            )));
        };
        if (self.airgapped)(Some(&thread)) {
            return Err(ToolOutput::error(AIRGAPPED));
        }
        Ok(thread)
    }

    pub fn dispatch<G: NavigationGate, W: Write>(
        &self,
        gate: &G,
        name: &str,
        arguments: &Value,
        call: &Call<'_, W>,
    ) -> Option<ToolOutput> {
        if !matches!(
            name,
            "browser_open"
                | "browser_back"
                | "browser_snapshot"
                | "browser_find"
                | "browser_read"
                | "browser_click"
                | "browser_type"
                | "browser_fill_form"
                | "browser_select"
                | "browser_press"
                | "browser_wait_for"
                | "browser_tabs"
                | "browser_screenshot"
                | "browser_console"
                | "browser_handoff"
                | "browser_close"
        ) {
            return None;
        }
        let thread = match self.begin(name, call) {
            Ok(t) => t,
            Err(e) => return Some(e),
        };
        let mut st = match self.hold(&thread) {
            Ok(h) => h,
            Err(e) => return Some(e),
        };
        let idle_closed = std::mem::take(&mut st.idle_closed);
        if lock(&self.recheck).remove(&thread) && st.scope_open {
            self.reconcile(&mut st, &thread);
        }
        let mut output = match name {
            "browser_open" => self.open(&mut st, gate, &thread, arguments, call),
            "browser_snapshot" => self.snapshot_tool(&mut st, gate, &thread, arguments, call),
            "browser_find" => self.find(&mut st, gate, &thread, arguments, call),
            "browser_read" => self.read(&mut st, gate, &thread, call),
            "browser_wait_for" => self.wait_for(&mut st, gate, &thread, arguments, call),
            "browser_tabs" => self.tabs(&mut st, gate, &thread, arguments, call),
            "browser_click" => self.click(&mut st, gate, &thread, arguments, call),
            "browser_type" => self.type_text(&mut st, gate, &thread, arguments, call),
            "browser_fill_form" => self.fill_form(&mut st, gate, &thread, arguments, call),
            "browser_close" => self.close(&mut st, &thread),
            other => ToolOutput::error(format!("{other} {UNSUPPORTED}")),
        };
        if idle_closed {
            output.text.push_str("\n\n");
            output.text.push_str(IDLE_CLOSED);
        }
        Some(output)
    }

    /// The idle close (§5.2): every conversation's own window goes, the person's Firefox stays.
    /// What a conversation read stays on record. Returns whether a window was closed.
    pub(crate) fn close_idle(&self) -> bool {
        let threads: Vec<String> = lock(&self.threads)
            .iter()
            .filter(|(_, state)| state.scope_open && !state.lost)
            .map(|(thread, _)| thread.clone())
            .collect();
        let mut closed = false;
        for thread in threads {
            // A conversation with a call running is not idle.
            let Ok(mut state) = self.hold(&thread) else { continue };
            if !self.close(&mut state, &thread).is_error {
                state.idle_closed = true;
                closed = true;
            }
        }
        closed
    }

    fn blank(&self, st: &mut ThreadState, thread: &str) {
        if let Some(tab) = st.active.and_then(|i| st.tabs.get(i)).copied() {
            let _ = self.send(
                st,
                thread,
                &Command::Navigate {
                    tab,
                    url: "about:blank".into(),
                },
            );
        }
        st.forget_page();
    }

    /// Takes the active tab's snapshot and applies the origin gate to the page it shows.
    fn take_snapshot<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        call: &Call<'_, W>,
    ) -> Result<Snap, ToolOutput> {
        let Some(tab) = st.active.and_then(|i| st.tabs.get(i)).copied() else {
            return Err(ToolOutput::error(NEED_PAGE));
        };
        let answer = self.send(st, thread, &Command::Snapshot { tab })?;
        if st.active.is_none() {
            return Err(ToolOutput::error(NEED_PAGE)); // the window was closed meanwhile
        }
        if !answer.untrusted {
            st.lost = true;
            return Err(ToolOutput::error(LINK_GONE));
        }
        let Some(snap) = parse_snapshot(&answer.result) else {
            st.lost = true;
            return Err(ToolOutput::error(LINK_GONE));
        };
        let target = match validate_navigation_url(&snap.url) {
            Ok(t) if url_allowed(t.as_str()) => t,
            _ => {
                self.blank(st, thread);
                return Err(ToolOutput::error(
                    "the page moved to an address the agent may not use; the tab was blanked and nothing was read",
                ));
            }
        };
        let origin = origin_for_url(&snap.url);
        if st.approved_origin.as_deref() != Some(origin.as_str()) {
            if let Err(denied) = gate.check_navigation(&target, call) {
                self.blank(st, thread);
                return Err(denied);
            }
            st.approved_origin = Some(origin.clone());
        }
        st.remember_origin(origin)?;
        st.refs = snap
            .elements
            .iter()
            .map(|(r, k, _, s)| (r.clone(), (k.clone(), *s)))
            .collect();
        Ok(snap)
    }

    fn render(snap: &Snap, max_chars: usize) -> String {
        let mut body = format!("title: {}\nurl: {}\n\nelements:\n", snap.title, snap.url);
        for (r, kind, name, secret) in &snap.elements {
            if *secret {
                body.push_str(&format!(
                    "[{r}] {kind} (secret field: not read, not typed into)\n"
                ));
            } else {
                body.push_str(&format!("[{r}] {kind} \"{name}\"\n"));
            }
        }
        body.push_str("\ntext:\n");
        body.push_str(&snap.text);
        cap(&body, max_chars)
    }

    fn framed(snap: &Snap, body: &str) -> ToolOutput {
        ToolOutput::ok(frame_untrusted_page(&origin_for_url(&snap.url), body))
    }

    /// Sends what opens `url`: the new tab's or window's id, and whether the window is new.
    fn load(
        &self,
        st: &mut ThreadState,
        thread: &str,
        new_tab: bool,
        url: String,
    ) -> Result<(Option<u64>, bool), ToolOutput> {
        if !st.scope_open {
            self.send(st, thread, &Command::OpenScope { url: Some(url) })
                .map(|a| {
                    let first = a
                        .result
                        .get("tabs")
                        .and_then(Value::as_array)
                        .and_then(|t| t.first())
                        .and_then(Value::as_u64);
                    (first, true)
                })
        } else if new_tab || st.tabs.is_empty() {
            self.send(st, thread, &Command::OpenTab { url })
                .map(|a| (a.result.get("tab").and_then(Value::as_u64), false))
        } else if let Some(tab) = st.active.and_then(|i| st.tabs.get(i)).copied() {
            self.send(st, thread, &Command::Navigate { tab, url })
                .map(|_| (Some(tab), false))
        } else {
            Err(ToolOutput::error(NEED_PAGE))
        }
    }

    fn open<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let Some(raw) = args.get("url").and_then(Value::as_str) else {
            return ToolOutput::error("browser_open requires string argument `url`");
        };
        let new_tab = args
            .get("new_tab")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let target = match validate_navigation_url(raw) {
            Ok(t) => t,
            Err(e) => return ToolOutput::error(e.to_string()),
        };
        if !url_allowed(target.as_str()) {
            return ToolOutput::error(format!("that address {UNSUPPORTED}"));
        }
        // A tab or the window may have gone without word: ask before refusing on the count.
        if new_tab && st.tabs.len() >= MAX_AGENT_TABS {
            self.reconcile(st, thread);
        }
        if new_tab && st.tabs.len() >= MAX_AGENT_TABS {
            return ToolOutput::error(format!(
                "tab limit reached: at most {MAX_AGENT_TABS} agent tabs may be open"
            ));
        }
        if let Err(denied) = gate.check_navigation(&target, call) {
            return denied;
        }
        let target_origin = origin_for_url(target.as_str());
        // §7.1 carry-over: navigating with a query string on another origin than the ones read
        // asks about the pair first, for a new tab as for the current one, whatever the access rule.
        if target
            .as_str()
            .split('#')
            .next()
            .is_some_and(|u| u.contains('?'))
            && let Err(e) = Self::carry_over_to(st, &target_origin, call)
        {
            return e;
        }
        let url = target.as_str().to_owned();
        let had_window = st.scope_open;
        let navigated = st.scope_open && !new_tab && st.active.is_some_and(|i| i < st.tabs.len());
        let mut step = self.load(st, thread, new_tab, url.clone());
        // A refusal that showed the window or last agent tab gone did nothing: open anew.
        if step.is_err()
            && ((had_window && !st.scope_open)
                || (navigated && st.scope_open && st.tabs.is_empty() && !st.lost))
        {
            step = self.load(st, thread, new_tab, url);
        }
        let (tab, fresh_scope) = match step {
            Ok(v) => v,
            Err(e) => return e,
        };
        let Some(tab) = tab else {
            st.lost = true;
            return ToolOutput::error(LINK_GONE);
        };
        if fresh_scope {
            st.scope_open = true;
            st.tabs = vec![tab];
            st.active = Some(0);
        } else if new_tab || st.tabs.is_empty() {
            st.tabs.push(tab);
            st.active = Some(st.tabs.len() - 1);
        }
        st.forget_page();
        st.approved_origin = Some(origin_for_url(target.as_str()));
        std::thread::sleep(self.settle);
        match self.take_snapshot(st, gate, thread, call) {
            Ok(snap) => Self::framed(&snap, &Self::render(&snap, SNAPSHOT_MAX_CHARS)),
            Err(e) => e,
        }
    }

    fn snapshot_tool<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let max = args
            .get("max_tokens")
            .and_then(Value::as_u64)
            .map_or(SNAPSHOT_MAX_CHARS, |t| {
                (t as usize)
                    .saturating_mul(4)
                    .clamp(256, SNAPSHOT_MAX_CHARS)
            });
        match self.take_snapshot(st, gate, thread, call) {
            Ok(snap) => Self::framed(&snap, &Self::render(&snap, max)),
            Err(e) => e,
        }
    }

    fn find<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let Some(needle) = args
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        else {
            return ToolOutput::error("browser_find requires non-empty string argument `text`");
        };
        let snap = match self.take_snapshot(st, gate, thread, call) {
            Ok(s) => s,
            Err(e) => return e,
        };
        let needle = needle.to_lowercase();
        let mut body = String::new();
        for (r, kind, name, secret) in &snap.elements {
            if !*secret && name.to_lowercase().contains(&needle) {
                body.push_str(&format!("[{r}] {kind} \"{name}\"\n"));
            }
        }
        for line in snap
            .text
            .lines()
            .filter(|l| l.to_lowercase().contains(&needle))
            .take(20)
        {
            body.push_str(&format!("text: {}\n", line.trim()));
        }
        if body.is_empty() {
            body.push_str("no match");
        }
        Self::framed(&snap, &cap(&body, SNAPSHOT_MAX_CHARS))
    }

    fn read<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        match self.take_snapshot(st, gate, thread, call) {
            Ok(snap) => Self::framed(
                &snap,
                &cap(
                    &format!("# {}\n\n{}", snap.title, snap.text),
                    READ_MAX_CHARS,
                ),
            ),
            Err(e) => e,
        }
    }

    fn wait_for<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let text = args
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty());
        let gone = args
            .get("gone")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty());
        let seconds = args.get("seconds").and_then(Value::as_f64);
        if text.is_none() && gone.is_none() && seconds.is_none() {
            return ToolOutput::error("browser_wait_for requires `text`, `gone`, or `seconds`");
        }
        let duration = match clamp_wait_duration(seconds) {
            Ok(d) => d,
            Err(e) => return ToolOutput::error(e.to_string()),
        };
        let end = Instant::now() + duration;
        if text.is_none() && gone.is_none() {
            std::thread::sleep(duration);
        }
        loop {
            if call.is_cancelled() {
                return ToolOutput::error("browser call cancelled");
            }
            let snap = match self.take_snapshot(st, gate, thread, call) {
                Ok(s) => s,
                Err(e) => return e,
            };
            let has = |needle: &str| {
                snap.text.contains(needle)
                    || snap
                        .elements
                        .iter()
                        .any(|(_, _, n, s)| !*s && n.contains(needle))
            };
            let done = match (text, gone) {
                (None, None) => true,
                (t, g) => t.is_none_or(has) && g.is_none_or(|g| !has(g)),
            };
            if done {
                return Self::framed(&snap, &Self::render(&snap, SNAPSHOT_MAX_CHARS));
            }
            if Instant::now() >= end {
                return ToolOutput::error("timed out waiting for the page");
            }
            std::thread::sleep(self.poll);
        }
    }

    fn tabs<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let Some(action) = args.get("action").and_then(Value::as_str) else {
            return ToolOutput::error("browser_tabs requires string argument `action`");
        };
        let index = args
            .get("index")
            .and_then(Value::as_u64)
            .map(|i| i as usize);
        match action {
            "list" => {
                if !st.scope_open {
                    return ToolOutput::ok("no tabs are open");
                }
                let listed = match self.fetch_tabs(st, thread) {
                    Ok(t) => t,
                    Err(e) => return e,
                };
                if st.tabs.is_empty() {
                    return ToolOutput::ok("no tabs are open");
                }
                let mut body = String::new();
                for (i, id) in st.tabs.clone().into_iter().enumerate() {
                    let entry = listed
                        .iter()
                        .find(|t| t.get("id").and_then(Value::as_u64) == Some(id));
                    let title = entry
                        .and_then(|t| t.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let url = entry
                        .and_then(|t| t.get("url"))
                        .and_then(Value::as_str)
                        .unwrap_or("(no address)");
                    let mark = if st.active == Some(i) { "*" } else { " " };
                    // The tab may have moved (a redirect, a script) since the gate looked at it:
                    // its title and address are shown only while the gate, as it stands now, lets
                    // that origin through without a question (a once-only grant or a changed
                    // policy no longer does). Otherwise nothing of it is returned.
                    let shown = entry.is_none()
                        || validate_navigation_url(url).is_ok_and(|t| {
                            url_allowed(t.as_str()) && gate.permits_without_asking(&t, call)
                        });
                    if shown {
                        // what is displayed has been read: its origin joins the carry-over sources (§7.1)
                        if entry.is_some() {
                            if let Err(e) = st.remember_origin(origin_for_url(url)) {
                                return e;
                            }
                        }
                        body.push_str(&format!("{mark} {i}: {title} ({url})\n"));
                    } else {
                        body.push_str(&format!("{mark} {i}: (withheld: this tab is on an address the agent has not been let to see)\n"));
                    }
                }
                ToolOutput::ok(frame_untrusted_page(
                    "about:blank",
                    &cap(&body, SNAPSHOT_MAX_CHARS),
                ))
            }
            "new" => {
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("about:blank");
                self.open(
                    st,
                    gate,
                    thread,
                    &json!({"url": url, "new_tab": true}),
                    call,
                )
            }
            "select" | "close" => {
                if index.is_some_and(|i| i >= st.tabs.len() && i < MAX_AGENT_TABS) && st.scope_open
                {
                    self.reconcile(st, thread);
                }
                let Some(i) = index.filter(|i| *i < st.tabs.len()) else {
                    return ToolOutput::error("no such tab index");
                };
                if action == "select" {
                    st.active = Some(i);
                    st.forget_page();
                    return ToolOutput::ok(format!("tab {i} is active; take a snapshot"));
                }
                let tab = st.tabs[i];
                if let Err(e) = self.send(st, thread, &Command::CloseTab { tab }) {
                    // Refused because the person had closed it: the list has followed.
                    return if st.lost || st.tabs.contains(&tab) {
                        e
                    } else {
                        ToolOutput::ok(format!("tab {i} closed"))
                    };
                }
                // By its id: the window's end may have come with the reply and emptied the list.
                if let Some(at) = st.tabs.iter().position(|t| *t == tab) {
                    st.tabs.remove(at);
                    st.active = match st.active {
                        Some(a) if a == at => st.tabs.len().checked_sub(1),
                        Some(a) if a > at => Some(a - 1),
                        other => other,
                    };
                }
                st.forget_page();
                if st.tabs.is_empty() && st.scope_open {
                    self.reconcile(st, thread);
                }
                ToolOutput::ok(format!("tab {i} closed"))
            }
            _ => ToolOutput::error("browser_tabs `action` must be list, new, select or close"),
        }
    }

    fn close(&self, st: &mut ThreadState, thread: &str) -> ToolOutput {
        if st.scope_open
            && let Err(e) = self.send(st, thread, &Command::CloseScope)
            && st.scope_open
        {
            return e;
        }
        st.lose_window();
        ToolOutput::ok("the agent's window is closed")
    }

    /// The target of an action must be a ref of the active tab's last snapshot.
    fn target(st: &ThreadState, r: &str) -> Result<(String, bool), ToolOutput> {
        st.refs
            .get(r)
            .cloned()
            .ok_or_else(|| ToolOutput::error(STALE))
    }

    /// Carry-over (§7.1): reading one origin and acting on another asks first.
    fn carry_over<W: Write>(st: &mut ThreadState, call: &Call<'_, W>) -> Result<(), ToolOutput> {
        let Some(here) = st.approved_origin.clone() else {
            return Err(ToolOutput::error(STALE));
        };
        Self::carry_over_to(st, &here, call)
    }

    /// The question for acting on `here`, whichever origin the thread read before.
    fn carry_over_to<W: Write>(
        st: &mut ThreadState,
        here: &str,
        call: &Call<'_, W>,
    ) -> Result<(), ToolOutput> {
        let here = here.to_owned();
        // Asking about a site is not reading it: a snapshot or the tab list records what is read.
        st.room_for(&here)?;
        let sources: Vec<String> = st
            .read_origins
            .iter()
            .filter(|o| **o != here)
            .cloned()
            .collect();
        for source in sources {
            if st.approved_pairs.contains(&(source.clone(), here.clone())) {
                continue;
            }
            let Some(prompt) = ApprovalPrompt::carry_over(&source, &here) else {
                return Err(ToolOutput::error(
                    "not sent: the origins could not be named",
                ));
            };
            let outcome = call.authorize(&prompt);
            if !outcome.is_approved() {
                return Err(ToolOutput::denied(outcome));
            }
            st.approved_pairs.insert((source, here.clone()));
        }
        Ok(())
    }

    fn click<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let Some(r) = args
            .get("ref")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
        else {
            return ToolOutput::error("browser_click requires non-empty string argument `ref`");
        };
        if !valid_ref(r) {
            return ToolOutput::error(STALE);
        }
        let (kind, secret) = match Self::target(st, r) {
            Ok(t) => t,
            Err(e) => return e,
        };
        let Some(tab) = st.active.and_then(|i| st.tabs.get(i)).copied() else {
            return ToolOutput::error(NEED_PAGE);
        };
        if kind == "file" {
            return ToolOutput::error("file inputs are not automated");
        }
        if secret {
            return ToolOutput::error(SECRET_REFUSAL);
        }
        if let Err(e) = Self::carry_over(st, call) {
            return e;
        }
        // The server cannot see form membership or hold the request the click causes, and the
        // element's kind is the page's own claim, so every click is asked about.
        let origin = st.approved_origin.clone().unwrap_or_default();
        let message = format!(
            "Click a {kind} on {origin} in your Firefox? The page's own text is not shown here."
        );
        let prompt = ApprovalPrompt::custom(&message, ChoiceSet::once_only(), None).about("click", &origin);
        let outcome = call.authorize(&prompt);
        if !outcome.is_approved() {
            return ToolOutput::denied(outcome);
        }
        if call.is_cancelled() {
            return ToolOutput::error("browser call cancelled");
        }
        if let Err(e) = self.send(
            st,
            thread,
            &Command::Click {
                tab,
                element: r.to_owned(),
            },
        ) {
            return e;
        }
        self.after_action(st, gate, thread, call)
    }

    fn after_action<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        std::thread::sleep(self.settle);
        match self.take_snapshot(st, gate, thread, call) {
            Ok(snap) => Self::framed(&snap, &Self::render(&snap, SNAPSHOT_MAX_CHARS)),
            Err(e) => e,
        }
    }

    fn type_text<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let Some(r) = args
            .get("ref")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
        else {
            return ToolOutput::error("browser_type requires non-empty string argument `ref`");
        };
        let Some(text) = args.get("text").and_then(Value::as_str) else {
            return ToolOutput::error("browser_type requires string argument `text`");
        };
        if args.get("submit").and_then(Value::as_bool) == Some(true) {
            return ToolOutput::error(SUBMIT_REFUSAL);
        }
        match self.type_one(st, thread, r, text, call) {
            Ok(()) => self.after_action(st, gate, thread, call),
            Err(e) => e,
        }
    }

    fn check_typable(st: &ThreadState, r: &str) -> Result<u64, ToolOutput> {
        if !valid_ref(r) {
            return Err(ToolOutput::error(STALE));
        }
        let (kind, secret) = Self::target(st, r)?;
        let Some(tab) = st.active.and_then(|i| st.tabs.get(i)).copied() else {
            return Err(ToolOutput::error(NEED_PAGE));
        };
        if secret {
            return Err(ToolOutput::error(SECRET_REFUSAL));
        }
        if matches!(kind.as_str(), "file" | "hidden" | "password") {
            return Err(ToolOutput::error(format!(
                "{kind} fields are not typed into"
            )));
        }
        Ok(tab)
    }

    fn type_one<W: Write>(
        &self,
        st: &mut ThreadState,
        thread: &str,
        r: &str,
        text: &str,
        call: &Call<'_, W>,
    ) -> Result<(), ToolOutput> {
        let tab = Self::check_typable(st, r)?;
        Self::carry_over(st, call)?;
        if call.is_cancelled() {
            return Err(ToolOutput::error("browser call cancelled"));
        }
        self.send(
            st,
            thread,
            &Command::Type {
                tab,
                element: r.to_owned(),
                text: text.to_owned(),
            },
        )
        .map(|_| ())
    }

    fn fill_form<G: NavigationGate, W: Write>(
        &self,
        st: &mut ThreadState,
        gate: &G,
        thread: &str,
        args: &Value,
        call: &Call<'_, W>,
    ) -> ToolOutput {
        let Some(fields) = args
            .get("fields")
            .and_then(Value::as_array)
            .filter(|f| !f.is_empty() && f.len() <= 50)
        else {
            return ToolOutput::error(
                "browser_fill_form requires `fields`: 1 to 50 entries of ref and value",
            );
        };
        let mut plan = Vec::new();
        for f in fields {
            let (Some(r), Some(v)) = (
                f.get("ref").and_then(Value::as_str),
                f.get("value").and_then(Value::as_str),
            ) else {
                return ToolOutput::error("every field needs string `ref` and `value`");
            };
            if let Err(e) = Self::check_typable(st, r) {
                return e; // nothing is typed unless every field passes
            }
            plan.push((r.to_owned(), v.to_owned()));
        }
        for (r, v) in &plan {
            if let Err(e) = self.type_one(st, thread, r, v, call) {
                return e;
            }
        }
        self.after_action(st, gate, thread, call)
    }
}

#[cfg(test)]
pub(crate) mod tests;
