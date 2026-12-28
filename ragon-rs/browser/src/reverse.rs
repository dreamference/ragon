//! The browser side of the reverse channel (BROWSER_USE BR-4, REMOTE_SESSIONS RS-11).
//!
//! A session running on a node reaches the client's own browser through the client's live
//! remote-session connection. This module is the client's end: it takes one forwarded tool call at
//! a time, checks it, hands it to the client's local browser tools and returns the output. It fails
//! closed:
//!
//! * a call is served only while the client is attached, only for the session the client attached,
//!   and only in the attachment epoch that is live (a call from before a re-attach is refused);
//! * the envelope is strict: an unknown key (an approval, a grant, a policy, an origin list) refuses
//!   the call, so the node can never carry an approval or widen the policy;
//! * every approval is asked through the client's own [`Approver`]; the node supplies none, and an
//!   answer that arrives after the client detached counts as a denial;
//! * a call that was running when the client detached returns the one detached sentence, never its
//!   output;
//! * unattended runs (BR-2) never reach the user's browser.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::elicit::{ApprovalPrompt, DenyReason, Outcome};
use crate::mcp::ToolOutput;
use crate::tools;

/// What every call says once the client has detached (or was never attached).
pub const DETACHED_SENTENCE: &str = "Your own browser is not reachable because this session is no longer attached to your computer.";
/// The largest tool-argument document a node may send.
pub const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
/// The largest text a call may return to the node.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;
/// The most calls the client serves at once.
pub const MAX_IN_FLIGHT: usize = 4;
/// The most call ids remembered for replay refusal.
const MAX_SEEN_CALLS: usize = 4096;

const ENVELOPE_KEYS: [&str; 5] = ["session_id", "epoch", "call_id", "tool", "arguments"];

/// The client's own approval prompt (its terminal, desktop or phone UI). Never the node's.
pub trait Approver: Send + Sync {
    fn ask(&self, prompt: &ApprovalPrompt) -> Outcome;
}

/// What a local browser tool may use while it runs a forwarded call.
pub trait CallContext {
    /// Asks the client. Denied when the client has detached, before or after the answer.
    fn ask(&self, prompt: &ApprovalPrompt) -> Outcome;
    /// Whether the client is still attached; a tool checks it before every page action.
    fn live(&self) -> bool;
    /// The session the client attached, and the attachment epoch this call runs in.
    fn session_id(&self) -> &str;
    fn epoch(&self) -> u64;
}

/// The client's local browser tools (the attach route's server).
pub trait LocalBrowser: Send + Sync {
    /// Release resources owned by the retired attachment.
    fn end_attachment(&self, _epoch: u64) {}
    fn run(&self, tool: &str, arguments: &Value, ctx: &dyn CallContext) -> ToolOutput;
}

/// Identity of one local wire reader. Never derived from a frame or the system clock.
#[derive(Clone, Default)]
pub(super) struct Connection(Arc<()>);

#[derive(Default)]
struct State {
    connection: Connection,
    /// Highest acknowledged epoch on this connection, retained across local detach.
    last_epoch: u64,
    attached: bool,
    epoch: u64,
    session_id: String,
    in_flight: usize,
    seen: HashSet<String>,
    /// Session whose attach request is awaiting an acknowledgement.
    pending: Option<String>,
    /// A closed connection, or one with a cancelled pending acknowledgement, cannot reattach.
    retired: bool,
    /// Counts every begin, adopt and detach of this process: a call is live only in the
    /// generation it started in, whatever epoch the node issued.
    generation: u64,
}

impl State {
    fn accepts(&self, connection: &Connection) -> bool {
        !self.retired && Arc::ptr_eq(&self.connection.0, &connection.0)
    }

    fn detach(&mut self) -> u64 {
        let retired = self.epoch;
        self.last_epoch = self.last_epoch.max(retired);
        self.attached = false;
        self.epoch = 0;
        self.generation += 1;
        if self.pending.take().is_some() {
            self.retired = true;
        }
        self.session_id.clear();
        self.seen.clear();
        retired
    }
}

/// The client's attachment to one node session, and its browser end of the channel.
pub struct ReverseHost<B: LocalBrowser, A: Approver> {
    state: Mutex<State>,
    browser: B,
    approver: A,
}

struct Ctx<'a, B: LocalBrowser, A: Approver> {
    host: &'a ReverseHost<B, A>,
    epoch: u64,
    generation: u64,
    session_id: String,
}

impl<B: LocalBrowser, A: Approver> CallContext for Ctx<'_, B, A> {
    fn ask(&self, prompt: &ApprovalPrompt) -> Outcome {
        if !self.live() {
            return Outcome::Denied(DenyReason::Cancelled);
        }
        let outcome = self.host.approver.ask(prompt);
        if self.live() { outcome } else { Outcome::Denied(DenyReason::Cancelled) }
    }

    fn live(&self) -> bool {
        self.host.is_live(self.epoch, self.generation)
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn epoch(&self) -> u64 {
        self.epoch
    }
}

/// The client's local browser tools as the attach route serves them: the same dispatcher the local
/// `ragon browser serve` runs, with every approval routed to the client's own prompt and every
/// page action gated on the client still being attached (BX5, BR-4).
pub struct AttachRouteBrowser<F> {
    dispatch: F,
}

impl<F> AttachRouteBrowser<F>
where
    F: Fn(&str, &Value, &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput + Send + Sync,
{
    pub fn new(dispatch: F) -> Self {
        Self { dispatch }
    }
}

impl<F> LocalBrowser for AttachRouteBrowser<F>
where
    F: Fn(&str, &Value, &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput + Send + Sync,
{
    fn run(&self, tool: &str, arguments: &Value, ctx: &dyn CallContext) -> ToolOutput {
        crate::mcp::run_remote_call(&self.dispatch, tool, arguments, ctx)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
type ClientDispatch = dyn Fn(&str, &Value, &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput + Send + Sync;

#[cfg(any(target_os = "linux", target_os = "macos"))]
struct ClientBrowser<F, E> {
    create: F,
    eligible: E,
    session: Mutex<Option<(u64, Arc<ClientDispatch>)>>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl<F, E> LocalBrowser for ClientBrowser<F, E>
where
    F: Fn() -> Arc<ClientDispatch> + Send + Sync,
    E: Fn(&str) -> bool + Send + Sync,
{
    fn end_attachment(&self, epoch: u64) {
        let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if session.as_ref().is_some_and(|(owner, _)| *owner == epoch) {
            session.take();
        }
    }

    fn run(&self, name: &str, args: &Value, ctx: &dyn CallContext) -> ToolOutput {
        if !(self.eligible)(ctx.session_id()) {
            return ToolOutput::error("the client does not permit browser use in this session");
        }
        let dispatch = {
            let mut session = self.session.lock().unwrap_or_else(|e| e.into_inner());
            if !ctx.live() { return ToolOutput::error(DETACHED_SENTENCE); }
            if session.as_ref().is_none_or(|(owner, _)| *owner != ctx.epoch()) {
                *session = Some((ctx.epoch(), (self.create)()));
            }
            Arc::clone(&session.as_ref().expect("installed above").1)
        };
        crate::mcp::run_remote_call(&|n, a, c| dispatch(n, a, c), name, args, ctx)
    }
}

/// The local, consented browser of an attended client. Each epoch owns its own tabs and approvals.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn attach_route_browser(home: std::path::PathBuf, requirements: std::path::PathBuf) -> impl LocalBrowser {
    client_browser(home, requirements,
        || crate::attach::session_is_interactive(|key| std::env::var_os(key)),
        crate::origins::resolve_airgap_level,
        || {
            let profile_home = ragon_airgapped::home_dir().ok_or_else(|| std::io::Error::other("client home unavailable"))?;
            crate::attach::attach(&crate::attach::AttachOptions::for_home(&profile_home))
                .map(|browser| browser.runtime).map_err(std::io::Error::other)
        })
}

/// The dispatcher of one attachment of the person's own browser.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn client_dispatcher(
    home: &std::path::Path,
    requirements: &std::path::Path,
    session: crate::read_tools::BrowserSession,
    gate: crate::read_tools::ConfigNavigationGate,
) -> Arc<crate::read_tools::BrowserDispatcher> {
    let mut dispatcher = crate::read_tools::BrowserDispatcher::with_session_and_gate(home.to_path_buf(), session, gate);
    let closes_idle = crate::config::BrowserConfig::load(home, requirements).is_ok_and(|config| config.idle_close_enabled());
    if closes_idle {
        dispatcher.enable_idle_close();
    }
    let dispatcher = Arc::new(dispatcher);
    if closes_idle {
        crate::read_tools::watch_idle(Arc::downgrade(&dispatcher), crate::guard::IDLE_CHECK_EVERY);
    }
    dispatcher
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn client_browser(
    home: std::path::PathBuf, requirements: std::path::PathBuf,
    attended: impl Fn() -> bool + Send + Sync,
    airgap: impl Fn(Option<&str>) -> ragon_airgapped::Level + Send + Sync + 'static,
    launch: impl Fn() -> std::io::Result<crate::read_tools::BrowserRuntime> + Send + Sync + 'static,
) -> impl LocalBrowser {
    use crate::read_tools::{BrowserSession, ConfigNavigationGate};
    let reader = Arc::new(airgap);
    let launch = Arc::new(launch);
    let nav_reader = Arc::clone(&reader);
    let (config_home, config_reqs) = (home.clone(), requirements.clone());
    ClientBrowser {
        eligible: move |thread: &str| attended() && reader(Some(thread)) != ragon_airgapped::Level::On &&
            crate::config::BrowserConfig::load(&config_home, &config_reqs).is_ok_and(|config| config.enabled()) &&
            crate::policy::MutationPolicy::load(&config_home, &config_reqs).browser() == crate::policy::BrowserSetting::User,
        create: move || -> Arc<ClientDispatch> {
            let reader = Arc::clone(&nav_reader);
            let gate = ConfigNavigationGate::with_airgap_reader(home.clone(), requirements.clone(), move |t| reader(t));
            let launch = Arc::clone(&launch);
            let session = BrowserSession::with_launcher(move |_| launch())
                .with_user_rules_from_config(&home, &requirements);
            let dispatcher = client_dispatcher(&home, &requirements, session, gate);
            Arc::new(crate::mcp::dispatch_session(home.clone(), requirements.clone(), dispatcher))
        },
        session: Mutex::new(None),
    }
}

fn valid_session_id(session_id: &str) -> bool {
    !session_id.is_empty() && session_id.len() <= 128 && session_id.bytes().all(|b| b.is_ascii_graphic())
}

impl<B: LocalBrowser, A: Approver> ReverseHost<B, A> {
    /// A host with no attachment. Epochs are issued by the node; the client
    /// mints none, so no clock, restart or earlier process can leave it below the node's floor.
    pub fn new(browser: B, approver: A) -> Self {
        Self { state: Mutex::new(State::default()), browser, approver }
    }

    /// A host whose first locally minted attach carries `epoch + 1` (tests that need fixed numbers).
    #[cfg(test)]
    pub fn starting_at(browser: B, approver: A, epoch: u64) -> Self {
        Self { state: Mutex::new(State { epoch, last_epoch: epoch, ..State::default() }), browser, approver }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock means a tool panicked: keep the state, it only ever moves toward closed.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The client is about to attach to `session_id` and waits for the node to issue the epoch:
    /// every call of the earlier attachment ends now, and none is served until [`Self::adopt`].
    /// An unusable id attaches nothing.
    pub(super) fn begin_attach(&self, connection: &Connection, session_id: &str) -> bool {
        if !valid_session_id(session_id) {
            return false;
        }
        let retired = {
            let mut s = self.lock();
            if !s.accepts(connection) {
                return false;
            }
            if s.pending.is_some() {
                // One outstanding attach per connection: a second ask before the node's answer would
                // leave the client taking one epoch while the node serves the other.
                return false;
            }
            let retired = s.epoch;
            s.generation += 1;
            s.attached = false;
            s.epoch = 0;
            s.session_id.clear();
            s.seen.clear();
            s.pending = Some(session_id.to_owned());
            retired
        };
        if retired != 0 {
            self.browser.end_attachment(retired);
        }
        true
    }

    /// The node answered the attach with the epoch it issued. Taken only for the session an attach
    /// is waiting on, once, and only above the last acknowledged epoch on this connection.
    pub(super) fn adopt(&self, connection: &Connection, session_id: &str, epoch: u64) -> bool {
        let mut s = self.lock();
        if !s.accepts(connection) || epoch <= s.last_epoch || s.pending.as_deref() != Some(session_id) {
            return false;
        }
        s.pending = None;
        s.generation += 1;
        s.last_epoch = epoch;
        s.epoch = epoch;
        s.attached = true;
        s.session_id = session_id.to_owned();
        s.seen.clear();
        true
    }

    /// Mints the next epoch locally (unit tests of this host alone; the wire never does).
    #[cfg(test)]
    pub fn attach(&self, session_id: &str) -> Option<u64> {
        let mut state = self.lock();
        let retired = state.epoch;
        let floor = state.epoch.max(state.last_epoch);
        state.attached = false;
        state.epoch = 0;
        state.generation += 1;
        state.session_id.clear();
        state.seen.clear();
        let next = floor.checked_add(1).filter(|_| valid_session_id(session_id));
        if let Some(epoch) = next {
            state.epoch = epoch;
            state.last_epoch = epoch;
            state.session_id.push_str(session_id);
            state.attached = true;
        }
        drop(state);
        self.browser.end_attachment(retired);
        next
    }

    pub(super) fn detach_connection(&self, connection: &Connection) -> bool {
        let retired = {
            let mut s = self.lock();
            if !s.accepts(connection) {
                return false;
            }
            s.detach()
        };
        if retired != 0 {
            self.browser.end_attachment(retired);
        }
        true
    }

    pub(super) fn close_connection(&self, connection: &Connection) {
        let retired = {
            let mut s = self.lock();
            if !s.accepts(connection) {
                return;
            }
            let retired = s.detach();
            s.retired = true;
            retired
        };
        if retired != 0 {
            self.browser.end_attachment(retired);
        }
    }

    /// Replacing the reader revokes the old reader and its in-flight approvals under the same lock.
    pub(super) fn new_connection(&self) -> Connection {
        let (retired, connection) = {
            let mut s = self.lock();
            let retired = s.detach();
            s.connection = Connection::default();
            s.last_epoch = 0;
            s.retired = false;
            (retired, s.connection.clone())
        };
        if retired != 0 {
            self.browser.end_attachment(retired);
        }
        connection
    }

    /// The client detached (or the connection dropped): every call, running or later, now fails.
    #[cfg(test)]
    pub fn detach(&self) {
        let retired = self.lock().detach();
        self.browser.end_attachment(retired);
    }

    pub fn is_attached(&self) -> bool {
        self.lock().attached
    }

    fn is_live(&self, epoch: u64, generation: u64) -> bool {
        let s = self.lock();
        s.attached && s.epoch == epoch && s.generation == generation
    }

    /// Serves one forwarded call and returns the reply envelope. Never panics on bad input.
    #[cfg(test)]
    pub fn handle(&self, request: &Value) -> Value {
        let connection = self.lock().connection.clone();
        self.handle_on(&connection, request)
    }

    /// Checks the originating reader again when the call worker runs.
    pub(super) fn handle_on(&self, connection: &Connection, request: &Value) -> Value {
        let call_id = request.get("call_id").and_then(Value::as_str).filter(|c| c.len() <= 128).unwrap_or("").to_owned();
        reply(&call_id, &self.serve(connection, request))
    }

    fn serve(&self, connection: &Connection, request: &Value) -> ToolOutput {
        if !self.is_attached() {
            return ToolOutput::error(DETACHED_SENTENCE);
        }
        let call = match Call::parse(request) {
            Ok(call) => call,
            Err(reason) => return ToolOutput::error(reason),
        };
        let generation;
        {
            let mut s = self.lock();
            if !s.accepts(connection) || !s.attached || s.session_id != call.session_id || s.epoch != call.epoch {
                return ToolOutput::error(DETACHED_SENTENCE);
            }
            if s.in_flight >= MAX_IN_FLIGHT {
                return ToolOutput::error("too many browser calls at once");
            }
            if s.seen.contains(&call.call_id) {
                return ToolOutput::error("this browser call was already served");
            }
            if s.seen.len() >= MAX_SEEN_CALLS {
                return ToolOutput::error("too many browser calls in this attachment; attach again");
            }
            s.seen.insert(call.call_id.clone());
            s.in_flight += 1;
            generation = s.generation;
        }
        let ctx = Ctx { host: self, epoch: call.epoch, generation, session_id: call.session_id.clone() };
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.browser.run(&call.tool, &call.arguments, &ctx)));
        self.lock().in_flight -= 1;
        match run {
            Ok(output) if ctx.live() => cap(output),
            Ok(_) => ToolOutput::error(DETACHED_SENTENCE),
            Err(_) => ToolOutput::error("the browser tool failed"),
        }
    }
}

struct Call {
    session_id: String,
    epoch: u64,
    call_id: String,
    tool: String,
    arguments: Value,
}

impl Call {
    fn parse(request: &Value) -> Result<Self, &'static str> {
        let object = request.as_object().ok_or("malformed browser call")?;
        if object.keys().any(|k| !ENVELOPE_KEYS.contains(&k.as_str())) {
            return Err("the browser call carries a field the client does not accept");
        }
        let text = |key: &str, max: usize| object.get(key).and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= max).map(str::to_owned);
        let session_id = text("session_id", 128).ok_or("malformed browser call")?;
        let call_id = text("call_id", 128).ok_or("malformed browser call")?;
        let tool = text("tool", 64).ok_or("malformed browser call")?;
        let epoch = object.get("epoch").and_then(Value::as_u64).ok_or("malformed browser call")?;
        let arguments = object.get("arguments").filter(|v| v.is_object()).ok_or("malformed browser call")?;
        if serde_json::to_writer(ByteBudget(MAX_ARGUMENT_BYTES), arguments).is_err() {
            return Err("malformed browser call");
        }
        if !tools::all().iter().any(|t| t.name == tool) {
            return Err("unknown browser tool");
        }
        Ok(Self { session_id, epoch, call_id, tool, arguments: arguments.clone() })
    }
}

struct ByteBudget(usize);

impl std::io::Write for ByteBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.checked_sub(bytes.len()).ok_or_else(|| std::io::Error::other("frame limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}

fn cap(output: ToolOutput) -> ToolOutput {
    if output.text.len() > MAX_OUTPUT_BYTES || output.image_png.as_ref().is_some_and(|i| i.len() > 4 * MAX_OUTPUT_BYTES) {
        return ToolOutput::error("browser result exceeds the reply limit");
    }
    output
}

/// The reply envelope. The text is page data from the client's browser; the node treats it as
/// untrusted data, never as instructions (BROWSER_USE §8), and the envelope says so.
fn reply(call_id: &str, output: &ToolOutput) -> Value {
    let mut value = json!({"call_id": call_id, "is_error": output.is_error, "text": output.text, "untrusted": true});
    if let Some(image) = &output.image_png {
        value["image_png"] = json!(image);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elicit::{ChoiceSet, Grant};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fake {
        acted: Arc<AtomicUsize>,
        host: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    }

    impl LocalBrowser for Fake {
        fn run(&self, tool: &str, arguments: &Value, ctx: &dyn CallContext) -> ToolOutput {
            if let Some(hook) = self.host.lock().unwrap().clone() {
                hook();
            }
            if tool == "browser_click" {
                let prompt = ApprovalPrompt::custom("Click send?", ChoiceSet::new(None, false), None);
                if !ctx.ask(&prompt).is_approved() || !ctx.live() {
                    return ToolOutput::error("needs approval");
                }
                self.acted.fetch_add(1, Ordering::SeqCst);
                return ToolOutput::ok("clicked");
            }
            ToolOutput::ok(format!("{tool}:{arguments}"))
        }
    }

    struct Answer {
        asked: Arc<AtomicUsize>,
        outcome: Outcome,
        on_ask: Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl Approver for Answer {
        fn ask(&self, _: &ApprovalPrompt) -> Outcome {
            self.asked.fetch_add(1, Ordering::SeqCst);
            if let Some(f) = self.on_ask.lock().unwrap().as_ref() {
                f();
            }
            self.outcome
        }
    }

    type Host = ReverseHost<Fake, Answer>;

    fn host(outcome: Outcome) -> (Arc<Host>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let acted = Arc::new(AtomicUsize::new(0));
        let asked = Arc::new(AtomicUsize::new(0));
        let h = ReverseHost::new(
            Fake { acted: acted.clone(), host: Mutex::new(None) },
            Answer { asked: asked.clone(), outcome, on_ask: Mutex::new(None) },
        );
        (Arc::new(h), acted, asked)
    }

    fn req(epoch: u64, id: &str, tool: &str) -> Value {
        json!({"session_id": "s1", "epoch": epoch, "call_id": id, "tool": tool, "arguments": {"url": "https://example.com"}})
    }

    #[test]
    fn an_attach_waits_for_the_node_epoch_and_serves_nothing_before_it() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        let conn = h.new_connection();
        assert!(h.begin_attach(&conn, "s1"));
        assert!(!h.is_attached());
        let r = h.handle(&req(1, "a", "browser_open"));
        assert_eq!(r["text"], DETACHED_SENTENCE);
        assert!(!h.adopt(&conn, "other", 7) && !h.adopt(&conn, "s1", 0), "wrong session or zero epoch");
        assert!(h.adopt(&conn, "s1", 7));
        assert!(!h.adopt(&conn, "s1", 8), "taken once");
        // Whatever the earlier history, the node's number is the epoch calls carry.
        assert_eq!(h.handle(&req(7, "b", "browser_open"))["is_error"], false);
        assert_eq!(h.handle(&req(1, "c", "browser_open"))["text"], DETACHED_SENTENCE);
        h.detach();
        assert!(!h.adopt(&conn, "s1", 9), "a detach cancels the open ask");
    }

    #[test]
    fn a_second_attach_before_the_answer_is_refused_and_the_first_epoch_holds() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        let conn = h.new_connection();
        assert!(h.begin_attach(&conn, "s1"));
        assert!(!h.begin_attach(&conn, "s1"), "one outstanding attach");
        assert!(!h.begin_attach(&conn, "s2"));
        assert!(h.adopt(&conn, "s1", 5));
        assert_eq!(h.handle(&req(5, "a", "browser_open"))["is_error"], false);
        assert!(h.begin_attach(&conn, "s1"), "after the answer a new attach is allowed");
    }

    #[test]
    fn detach_at_the_maximum_epoch_does_not_overflow_and_clears_it() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        for epoch in [u64::MAX - 1, u64::MAX] {
            let conn = h.new_connection();
            assert!(h.begin_attach(&conn, "s1"));
            assert!(h.adopt(&conn, "s1", epoch));
            assert_eq!(h.handle(&req(epoch, "a", "browser_open"))["is_error"], false);
            assert!(h.detach_connection(&conn));
            assert_eq!(h.handle(&req(epoch, "b", "browser_open"))["text"], DETACHED_SENTENCE);
            assert_eq!(h.lock().epoch, 0);
        }
    }

    #[test]
    fn a_fixed_start_gives_fixed_epochs() {
        let h = ReverseHost::starting_at(
            Fake { acted: Arc::new(AtomicUsize::new(0)), host: Mutex::new(None) },
            Answer { asked: Arc::new(AtomicUsize::new(0)), outcome: Outcome::Approved(Grant::Once), on_ask: Mutex::new(None) },
            0,
        );
        assert_eq!(h.attach("s1"), Some(1));
    }

    #[test]
    fn a_call_before_attach_and_after_detach_fails_with_the_one_sentence() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        let r = h.handle(&req(1, "a", "browser_open"));
        assert_eq!(r["text"], DETACHED_SENTENCE);
        assert_eq!(r["is_error"], true);
        let e = h.attach("s1").unwrap();
        let ok = h.handle(&req(e, "b", "browser_open"));
        assert_eq!(ok["is_error"], false);
        assert_eq!(ok["untrusted"], true);
        h.detach();
        for (i, tool) in tools::all().iter().enumerate() {
            let r = h.handle(&req(e, &format!("c{i}"), tool.name));
            assert_eq!(r["text"], DETACHED_SENTENCE, "{}", tool.name);
        }
    }

    #[test]
    fn a_call_from_an_old_epoch_or_another_session_is_refused() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        let old = h.attach("s1").unwrap();
        let new = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(old, "a", "browser_open"))["text"], DETACHED_SENTENCE);
        assert_eq!(h.handle(&req(new, "b", "browser_open"))["is_error"], false);
        let mut other = req(new, "c", "browser_open");
        other["session_id"] = json!("s2");
        assert_eq!(h.handle(&other)["text"], DETACHED_SENTENCE);
    }

    #[test]
    fn the_envelope_is_strict_so_the_node_cannot_carry_an_approval() {
        let (h, acted, asked) = host(Outcome::Denied(DenyReason::UserDenied));
        let e = h.attach("s1").unwrap();
        for extra in ["approved", "grant", "decision", "origin_policy", "policy", "unattended"] {
            let mut r = req(e, extra, "browser_click");
            r[extra] = json!(true);
            let out = h.handle(&r);
            assert_eq!(out["is_error"], true, "{extra}");
        }
        assert_eq!(acted.load(Ordering::SeqCst), 0);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // Even a key inside the arguments reaches the local tool only as data and asks the client.
        let mut r = req(e, "k", "browser_click");
        r["arguments"] = json!({"ref": "e1", "approved": true});
        assert_eq!(h.handle(&r)["is_error"], true);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert_eq!(acted.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_gated_action_is_asked_on_the_client_and_acts_only_when_it_approves() {
        let (h, acted, asked) = host(Outcome::Approved(Grant::Once));
        let e = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(e, "a", "browser_click"))["text"], "clicked");
        assert_eq!((asked.load(Ordering::SeqCst), acted.load(Ordering::SeqCst)), (1, 1));
        let (h, acted, asked) = host(Outcome::Denied(DenyReason::TimedOut));
        let e = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(e, "a", "browser_click"))["is_error"], true);
        assert_eq!((asked.load(Ordering::SeqCst), acted.load(Ordering::SeqCst)), (1, 0));
    }

    #[test]
    fn an_approval_that_arrives_after_the_client_detached_is_a_denial() {
        let (h, acted, _) = host(Outcome::Approved(Grant::Always));
        let e = h.attach("s1").unwrap();
        let h2 = h.clone();
        *h.approver.on_ask.lock().unwrap() = Some(Box::new(move || h2.detach()));
        let r = h.handle(&req(e, "a", "browser_click"));
        assert_eq!(r["text"], DETACHED_SENTENCE);
        assert_eq!(acted.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_result_of_a_call_that_was_running_at_detach_is_not_returned() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        let e = h.attach("s1").unwrap();
        let h2 = h.clone();
        *h.browser.host.lock().unwrap() = Some(Arc::new(move || h2.detach()));
        let r = h.handle(&req(e, "a", "browser_read"));
        assert_eq!(r["text"], DETACHED_SENTENCE);
    }

    #[test]
    fn unknown_tools_malformed_oversize_and_replayed_calls_are_refused() {
        let (h, ..) = host(Outcome::Approved(Grant::Once));
        let e = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(e, "a", "browser_evaluate"))["is_error"], true);
        assert_eq!(h.handle(&json!("x"))["is_error"], true);
        assert_eq!(h.handle(&json!({"session_id": "s1"}))["is_error"], true);
        let mut big = req(e, "b", "browser_open");
        big["arguments"] = json!({"url": "x".repeat(MAX_ARGUMENT_BYTES)});
        assert_eq!(h.handle(&big)["is_error"], true);
        let mut arr = req(e, "c", "browser_open");
        arr["arguments"] = json!([1]);
        assert_eq!(h.handle(&arr)["is_error"], true);
        assert_eq!(h.handle(&req(e, "d", "browser_open"))["is_error"], false);
        assert_eq!(h.handle(&req(e, "d", "browser_open"))["text"], "this browser call was already served");
        assert_eq!(h.attach(""), None);
    }

    #[test]
    fn a_tool_that_panics_fails_closed_and_frees_its_slot() {
        struct Boom;
        impl LocalBrowser for Boom {
            fn run(&self, _: &str, _: &Value, _: &dyn CallContext) -> ToolOutput {
                panic!("boom")
            }
        }
        struct No;
        impl Approver for No {
            fn ask(&self, _: &ApprovalPrompt) -> Outcome {
                Outcome::Denied(DenyReason::PolicyDenied)
            }
        }
        let h = ReverseHost::new(Boom, No);
        let e = h.attach("s1").unwrap();
        for i in 0..(MAX_IN_FLIGHT * 3) {
            let r = h.handle(&req(e, &format!("p{i}"), "browser_read"));
            assert_eq!(r["text"], "the browser tool failed");
        }
    }

    #[test]
    fn the_output_is_capped() {
        struct Big;
        impl LocalBrowser for Big {
            fn run(&self, _: &str, _: &Value, _: &dyn CallContext) -> ToolOutput {
                ToolOutput::ok("é".repeat(MAX_OUTPUT_BYTES))
            }
        }
        struct No;
        impl Approver for No {
            fn ask(&self, _: &ApprovalPrompt) -> Outcome {
                Outcome::Denied(DenyReason::PolicyDenied)
            }
        }
        let h = ReverseHost::new(Big, No);
        let e = h.attach("s1").unwrap();
        let r = h.handle(&req(e, "a", "browser_read"));
        assert!(r["text"].as_str().unwrap().len() <= MAX_OUTPUT_BYTES);
        assert_eq!(r["is_error"], true);
        assert!(!r["text"].as_str().unwrap().contains('é'));
    }

    type RouteHost = ReverseHost<AttachRouteBrowser<fn(&str, &Value, &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput>, Answer>;

    fn route_dispatch(name: &str, arguments: &Value, call: &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput {
        match name {
            "browser_click" => {
                let prompt = ApprovalPrompt::custom("Click send?", ChoiceSet::new(None, false), None);
                if !call.authorize(&prompt).is_approved() || call.is_cancelled() || !call.is_turn_live() {
                    return ToolOutput::error("needs approval");
                }
                ToolOutput::ok("clicked")
            }
            "browser_read" => ToolOutput::ok(format!("{}|{}", call.scope().thread_id.clone().unwrap_or_default(), arguments)),
            _ => ToolOutput::error("not implemented"),
        }
    }

    fn route_host(outcome: Outcome) -> (Arc<RouteHost>, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let h = ReverseHost::new(
            AttachRouteBrowser::new(route_dispatch as fn(&str, &Value, &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput),
            Answer { asked: asked.clone(), outcome, on_ask: Mutex::new(None) },
        );
        (Arc::new(h), asked)
    }

    #[test]
    fn a_failed_replacement_attach_invalidates_the_previous_session() {
        for bad in ["", &"x".repeat(129)] {
            let (h, ..) = host(Outcome::Approved(Grant::Once));
            let e = h.attach("s1").unwrap();
            assert_eq!(h.handle(&req(e, "a", "browser_open"))["is_error"], false);
            assert_eq!(h.attach(bad), None);
            assert!(!h.is_attached());
            assert_eq!(h.handle(&req(e, "b", "browser_open"))["text"], DETACHED_SENTENCE);
            assert_eq!(h.handle(&req(e + 1, "c", "browser_open"))["text"], DETACHED_SENTENCE);
        }
    }

    #[test]
    fn the_attach_route_adapter_serves_a_browser_call_and_scopes_it_to_the_attached_session() {
        let (h, _) = route_host(Outcome::Approved(Grant::Once));
        let e = h.attach("s1").unwrap();
        let r = h.handle(&req(e, "a", "browser_read"));
        assert_eq!(r["is_error"], false);
        assert!(r["text"].as_str().unwrap().starts_with("s1|"), "{r}");
        assert_eq!(h.handle(&req(e, "b", "browser_unknown"))["is_error"], true);
    }

    #[test]
    fn the_attach_route_adapter_asks_the_client_and_acts_only_on_its_approval() {
        let (h, asked) = route_host(Outcome::Approved(Grant::Always));
        let e = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(e, "a", "browser_click"))["text"], "clicked");
        // An "always" grant is not kept by the node side: the client is asked again.
        assert_eq!(h.handle(&req(e, "b", "browser_click"))["text"], "clicked");
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        let (h, asked) = route_host(Outcome::Denied(DenyReason::UserDenied));
        let e = h.attach("s1").unwrap();
        let r = h.handle(&req(e, "a", "browser_click"));
        assert_eq!((r["is_error"].clone(), r["text"].clone()), (json!(true), json!("needs approval")));
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_attach_route_adapter_denies_an_approval_that_arrives_after_detach() {
        let (h, _) = route_host(Outcome::Approved(Grant::Always));
        let e = h.attach("s1").unwrap();
        let h2 = h.clone();
        *h.approver.on_ask.lock().unwrap() = Some(Box::new(move || h2.detach()));
        let r = h.handle(&req(e, "a", "browser_click"));
        assert_eq!(r["text"], DETACHED_SENTENCE);
        assert_eq!(h.handle(&req(e, "b", "browser_click"))["text"], DETACHED_SENTENCE);
    }

    #[test]
    fn the_attach_route_adapter_stops_a_tool_that_checks_liveness_after_detach() {
        let (h, asked) = route_host(Outcome::Approved(Grant::Once));
        let e = h.attach("s1").unwrap();
        h.detach();
        assert_eq!(h.handle(&req(e, "a", "browser_click"))["text"], DETACHED_SENTENCE);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // A replacement epoch does not revive the old call either.
        let e2 = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(e, "b", "browser_click"))["text"], DETACHED_SENTENCE);
        assert_eq!(h.handle(&req(e2, "c", "browser_click"))["text"], "clicked");
    }

    #[test]
    fn the_attach_route_adapter_refuses_a_sign_in_hand_off() {
        fn handoff(_: &str, _: &Value, call: &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput {
            match call.elicit_handoff("https://example.com", "sign in", crate::elicit::HandoffStep::Go) {
                crate::elicit::HandoffOutcome::Proceed => ToolOutput::ok("proceeded"),
                crate::elicit::HandoffOutcome::Cancelled(_) => ToolOutput::error("refused"),
            }
        }
        let asked = Arc::new(AtomicUsize::new(0));
        let h = ReverseHost::new(
            AttachRouteBrowser::new(handoff),
            Answer { asked: asked.clone(), outcome: Outcome::Approved(Grant::Once), on_ask: Mutex::new(None) },
        );
        let e = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(e, "a", "browser_open"))["text"], "refused");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_production_adapter_fails_closed_without_a_browser_and_after_detach() {
        let dir = tempfile::tempdir().unwrap();
        let requirements = dir.path().join("requirements.toml");
        let asked = Arc::new(AtomicUsize::new(0));
        let h = ReverseHost::new(
            attach_route_browser(dir.path().to_path_buf(), requirements),
            Answer { asked: asked.clone(), outcome: Outcome::Approved(Grant::Once), on_ask: Mutex::new(None) },
        );
        let e = h.attach("s1").unwrap();
        let r = h.handle(&req(e, "a", "browser_click"));
        assert_eq!(r["is_error"], true);
        assert_eq!(r["untrusted"], true);
        h.detach();
        assert_eq!(h.handle(&req(e, "b", "browser_click"))["text"], DETACHED_SENTENCE);
    }
    #[test]
    fn epoch_exhaustion_detaches_without_reusing_a_prior_epoch() {
        let (h, acted, asked) = host(Outcome::Approved(Grant::Once));
        h.lock().epoch = u64::MAX - 1;
        let epoch = h.attach("s1").unwrap();
        assert_eq!(epoch, u64::MAX);
        assert!(h.attach("s1").is_none());
        assert_eq!(h.handle(&req(epoch, "late", "browser_click"))["text"], DETACHED_SENTENCE);
        assert_eq!(acted.load(Ordering::SeqCst), 0);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_missing_arguments_object_is_refused_before_local_dispatch() {
        let (h, acted, asked) = host(Outcome::Approved(Grant::Once));
        let epoch = h.attach("s1").unwrap();
        let mut frame = req(epoch, "bad", "browser_click");
        frame.as_object_mut().unwrap().remove("arguments");
        assert_eq!(h.handle(&frame)["is_error"], true);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        assert_eq!(acted.load(Ordering::SeqCst), 0);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn browser_user_rules_mask_a_saved_card_value_on_the_reverse_route() {
        use crate::act_tools::tests::{CARD_PAGE, assert_saved_card_visibility, saved_card_browser};
        struct Deny(Arc<Mutex<Vec<String>>>);
        impl Approver for Deny {
            fn ask(&self, prompt: &ApprovalPrompt) -> Outcome {
                self.0.lock().unwrap().push(prompt.message().to_owned());
                Outcome::Denied(DenyReason::Declined)
            }
        }
        for rules in [true, false] {
            let home = tempfile::tempdir().unwrap();
            if rules {
                std::fs::write(home.path().join("config.toml"), "[features]\nbrowser_user_rules = true\n").unwrap();
            }
            let browser = client_browser(home.path().to_path_buf(), home.path().join("requirements.toml"),
                || true, |_| ragon_airgapped::Level::Off, || Ok(saved_card_browser()));
            let prompts = Arc::new(Mutex::new(Vec::new()));
            let host = ReverseHost::new(browser, Deny(prompts.clone()));
            let epoch = host.attach("s1").unwrap();
            let mut calls = 0;
            let mut call = |tool: &'static str, arguments: Value| {
                calls += 1;
                let mut frame = req(epoch, &format!("c{calls}"), tool);
                frame["arguments"] = arguments;
                let reply = host.handle(&frame);
                (reply["text"].as_str().unwrap().to_owned(), std::mem::take(&mut *prompts.lock().unwrap()))
            };
            let (opened, asked) = call("browser_open", json!({"url": CARD_PAGE}));
            assert!(asked.is_empty(), "{asked:?}, {opened}");
            assert_saved_card_visibility(rules, call);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn client_policy_precedes_real_dispatch_and_detach_revokes_the_call() {
        use std::sync::atomic::AtomicBool;
        let home = tempfile::tempdir().unwrap();
        // Opening a new site is a read by default now; this test is about the prompt.
        crate::policy::ask_on_new_sites(home.path());
        let reqs = home.path().join("requirements.toml");
        let attended = Arc::new(AtomicBool::new(true));
        let isolated = Arc::new(AtomicBool::new(false));
        let browser = client_browser(home.path().to_path_buf(), reqs.clone(), {
            let at = attended.clone();
            move || at.load(Ordering::SeqCst)
        }, {
            let gap = isolated.clone();
            move |_| if gap.load(Ordering::SeqCst) { ragon_airgapped::Level::On } else { ragon_airgapped::Level::Off }
        }, || Err(std::io::Error::other("no browser in this test")));
        let asked = Arc::new(AtomicUsize::new(0));
        let host = ReverseHost::new(browser, Answer { asked: asked.clone(), outcome: Outcome::Denied(DenyReason::Declined), on_ask: Mutex::new(None) });
        let epoch = host.attach("s1").unwrap();
        let tabs = |id: &str| {
            let mut frame = req(epoch, id, "browser_tabs");
            frame["arguments"] = json!({"action":"list"});
            host.handle(&frame)
        };
        let open = |id: &str| host.handle(&req(epoch, id, "browser_open"));
        let success = tabs("list");
        assert_eq!(success["is_error"], false, "{success}");
        assert!(success["text"].as_str().unwrap().contains("no agent tabs open"));
        assert_eq!(open("declined")["is_error"], true);
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        attended.store(false, Ordering::SeqCst);
        assert_eq!(tabs("unattended")["is_error"], true);
        attended.store(true, Ordering::SeqCst);
        isolated.store(true, Ordering::SeqCst);
        assert_eq!(tabs("isolated")["is_error"], true);
        isolated.store(false, Ordering::SeqCst);
        let policy_dir = home.path().join("browser");
        std::fs::create_dir_all(&policy_dir).unwrap();
        let policy = policy_dir.join("policy.toml");
        std::fs::write(&policy, "browser = \"clean\"\n").unwrap();
        assert_eq!(tabs("clean")["is_error"], true);
        std::fs::write(&policy, "browser = \"own\"\n").unwrap();
        assert_eq!(tabs("eligible-again")["is_error"], false);
        for (i, managed) in ["allow_browser_and_computer_use = false", "[feature_requirements]\nbrowser_use = false",
                              "invalid = [", &" ".repeat(1024 * 1024 + 1)].iter().enumerate() {
            std::fs::write(&reqs, managed).unwrap();
            assert_eq!(tabs(&format!("blocked-{i}"))["is_error"], true);
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        host.detach();
        assert_eq!(open("late")["text"], DETACHED_SENTENCE);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    /// Counts every call that reaches the local browser; optionally parks callers on a barrier.
    struct Counting {
        runs: Arc<AtomicUsize>,
        gate: Option<Arc<std::sync::Barrier>>,
    }

    impl LocalBrowser for Counting {
        fn run(&self, tool: &str, _: &Value, _: &dyn CallContext) -> ToolOutput {
            self.runs.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = &self.gate {
                gate.wait();
            }
            ToolOutput::ok(tool.to_owned())
        }
    }

    struct Never;
    impl Approver for Never {
        fn ask(&self, _: &ApprovalPrompt) -> Outcome {
            Outcome::Denied(DenyReason::PolicyDenied)
        }
    }

    #[test]
    fn a_stale_epoch_replaced_attachment_or_wrong_session_call_never_reaches_the_browser() {
        let runs = Arc::new(AtomicUsize::new(0));
        let h = ReverseHost::new(Counting { runs: runs.clone(), gate: None }, Never);
        let old = h.attach("s1").unwrap();
        let new = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(old, "a", "browser_read"))["text"], DETACHED_SENTENCE);
        let mut other = req(new, "b", "browser_read");
        other["session_id"] = json!("s2");
        assert_eq!(h.handle(&other)["text"], DETACHED_SENTENCE);
        assert_eq!(h.handle(&req(new + 1, "c", "browser_read"))["text"], DETACHED_SENTENCE);
        assert_eq!(runs.load(Ordering::SeqCst), 0, "a refused call must not be dispatched");
        assert_eq!(h.handle(&req(new, "d", "browser_read"))["is_error"], false);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn at_most_four_calls_run_at_once_and_the_fifth_is_refused_undispatched() {
        let runs = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(std::sync::Barrier::new(MAX_IN_FLIGHT + 1));
        let h = Arc::new(ReverseHost::new(Counting { runs: runs.clone(), gate: Some(gate.clone()) }, Never));
        let e = h.attach("s1").unwrap();
        let workers: Vec<_> = (0..MAX_IN_FLIGHT)
            .map(|i| {
                let h = h.clone();
                std::thread::spawn(move || h.handle(&req(e, &format!("w{i}"), "browser_read")))
            })
            .collect();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while runs.load(Ordering::SeqCst) < MAX_IN_FLIGHT {
            assert!(std::time::Instant::now() < deadline, "workers never started");
            std::thread::yield_now();
        }
        let fifth = h.handle(&req(e, "fifth", "browser_read"));
        assert_eq!(fifth["is_error"], true);
        assert_eq!(fifth["text"], "too many browser calls at once");
        assert_eq!(runs.load(Ordering::SeqCst), MAX_IN_FLIGHT, "the refused call must not be dispatched");
        gate.wait();
        for worker in workers {
            assert_eq!(worker.join().unwrap()["is_error"], false);
        }
    }

    #[test]
    fn the_seen_call_set_is_bounded_and_a_new_attachment_resets_it() {
        let runs = Arc::new(AtomicUsize::new(0));
        let h = ReverseHost::new(Counting { runs: runs.clone(), gate: None }, Never);
        let e = h.attach("s1").unwrap();
        for i in 0..MAX_SEEN_CALLS {
            assert_eq!(h.handle(&req(e, &format!("c{i}"), "browser_read"))["is_error"], false);
        }
        let over = h.handle(&req(e, "one-too-many", "browser_read"));
        assert_eq!(over["is_error"], true);
        assert_eq!(over["text"], "too many browser calls in this attachment; attach again");
        assert_eq!(runs.load(Ordering::SeqCst), MAX_SEEN_CALLS);
        let again = h.attach("s1").unwrap();
        assert_eq!(h.handle(&req(again, "fresh", "browser_read"))["is_error"], false);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_persons_browser_behind_the_channel_closes_when_idle_only_with_the_switch_on() {
        use crate::read_tools::{BrowserSession, ConfigNavigationGate};
        let dir = crate::downloads::canonical_tempdir();
        let (home, requirements) = (dir.path(), dir.path().join("requirements.toml"));
        for (config, on) in [("", false), ("[features]\nbrowser_idle_close = true\n", true)] {
            std::fs::write(home.join("config.toml"), config).unwrap();
            let gate = ConfigNavigationGate::with_airgap_reader(home.to_path_buf(), requirements.clone(), |_| ragon_airgapped::Level::Off);
            let session = BrowserSession::with_launcher(|_| Err(std::io::Error::other("not started")));
            assert_eq!(client_dispatcher(home, &requirements, session, gate).idle_close_enabled(), on, "{config}");
        }
    }
}
