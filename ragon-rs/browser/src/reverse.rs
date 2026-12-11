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
}

/// The client's local browser tools (the attach route's server).
pub trait LocalBrowser: Send + Sync {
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

    fn detach(&mut self) {
        self.attached = false;
        self.epoch = 0;
        self.generation += 1;
        if self.pending.take().is_some() {
            self.retired = true;
        }
        self.session_id.clear();
        self.seen.clear();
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
        Self { state: Mutex::new(State { epoch, ..State::default() }), browser, approver }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock means a tool panicked: keep the state, it only ever moves toward closed.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The client is about to attach to `session_id` and waits for the node to issue the epoch:
    /// every call of the earlier attachment ends now, and none is served until [`Self::adopt`].
    /// An unusable id attaches nothing.
    pub(super) fn begin_attach(&self, connection: &Connection, session_id: &str) -> bool {
        if session_id.is_empty() || session_id.len() > 128 {
            return false;
        }
        let mut s = self.lock();
        if !s.accepts(connection) {
            return false;
        }
        if s.pending.is_some() {
            // One outstanding attach per connection: a second ask before the node's answer would
            // leave the client taking one epoch while the node serves the other.
            return false;
        }
        s.generation += 1;
        s.attached = false;
        s.session_id.clear();
        s.seen.clear();
        s.pending = Some(session_id.to_owned());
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
        if session_id.is_empty() || session_id.len() > 128 {
            return None;
        }
        let mut s = self.lock();
        s.epoch += 1;
        s.generation += 1;
        s.attached = true;
        s.session_id = session_id.to_owned();
        s.seen.clear();
        Some(s.epoch)
    }

    pub(super) fn detach_connection(&self, connection: &Connection) -> bool {
        let mut s = self.lock();
        if !s.accepts(connection) {
            return false;
        }
        s.detach();
        true
    }

    pub(super) fn close_connection(&self, connection: &Connection) {
        let mut s = self.lock();
        if s.accepts(connection) {
            s.detach();
            s.retired = true;
        }
    }

    /// Replacing the reader revokes the old reader and its in-flight approvals under the same lock.
    pub(super) fn new_connection(&self) -> Connection {
        let mut s = self.lock();
        s.detach();
        s.connection = Connection::default();
        s.last_epoch = 0;
        s.retired = false;
        s.connection.clone()
    }

    #[cfg(test)]
    pub fn detach(&self) {
        self.lock().detach();
    }

    pub fn is_attached(&self) -> bool {
        self.lock().attached
    }

    fn is_live(&self, epoch: u64, generation: u64) -> bool {
        let s = self.lock();
        s.attached && s.epoch == epoch && s.generation == generation
    }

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
        let ctx = Ctx { host: self, epoch: call.epoch, generation };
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
        let arguments = object.get("arguments").cloned().unwrap_or_else(|| json!({}));
        if !arguments.is_object() || arguments.to_string().len() > MAX_ARGUMENT_BYTES {
            return Err("malformed browser call");
        }
        if !tools::all().iter().any(|t| t.name == tool) {
            return Err("unknown browser tool");
        }
        Ok(Self { session_id, epoch, call_id, tool, arguments })
    }
}

fn cap(mut output: ToolOutput) -> ToolOutput {
    if output.text.len() > MAX_OUTPUT_BYTES {
        let mut end = MAX_OUTPUT_BYTES;
        while !output.text.is_char_boundary(end) {
            end -= 1;
        }
        output.text.truncate(end);
        output.text.push_str("\n[output cut]");
    }
    if output.image_png.as_ref().is_some_and(|i| i.len() > 4 * MAX_OUTPUT_BYTES) {
        output.image_png = None;
        output.text.push_str("\n[image dropped: too large]");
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
        assert!(r["text"].as_str().unwrap().len() <= MAX_OUTPUT_BYTES + 16);
    }
}
