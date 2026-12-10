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
use std::sync::Mutex;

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
    fn run(&self, tool: &str, arguments: &Value, ctx: &dyn CallContext) -> ToolOutput;
}

#[derive(Default)]
struct State {
    attached: bool,
    epoch: u64,
    session_id: String,
    in_flight: usize,
    seen: HashSet<String>,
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
        self.host.is_live(self.epoch)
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

/// The production adapter: the attach route's real tool dispatcher over the client's own profile.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn attach_route_browser(
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
) -> AttachRouteBrowser<impl Fn(&str, &Value, &crate::mcp::Call<'_, std::io::Sink>) -> ToolOutput + Send + Sync> {
    AttachRouteBrowser::new(crate::mcp::production_dispatch(home, requirements))
}

impl<B: LocalBrowser, A: Approver> ReverseHost<B, A> {
    pub fn new(browser: B, approver: A) -> Self {
        Self { state: Mutex::new(State::default()), browser, approver }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A poisoned lock means a tool panicked: keep the state, it only ever moves toward closed.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The client attached to `session_id`; returns the epoch calls must carry. An empty id
    /// attaches nothing.
    pub fn attach(&self, session_id: &str) -> Option<u64> {
        if session_id.is_empty() || session_id.len() > 128 {
            // A failed replacement still ends the previous attachment: its calls are refused.
            self.detach();
            return None;
        }
        let mut s = self.lock();
        s.epoch += 1;
        s.attached = true;
        s.session_id = session_id.to_owned();
        s.seen.clear();
        Some(s.epoch)
    }

    /// The client detached (or the connection dropped): every call, running or later, now fails.
    pub fn detach(&self) {
        let mut s = self.lock();
        s.attached = false;
        s.epoch += 1;
        s.session_id.clear();
        s.seen.clear();
    }

    pub fn is_attached(&self) -> bool {
        self.lock().attached
    }

    fn is_live(&self, epoch: u64) -> bool {
        let s = self.lock();
        s.attached && s.epoch == epoch
    }

    /// Serves one forwarded call and returns the reply envelope. Never panics on bad input.
    pub fn handle(&self, request: &Value) -> Value {
        let call_id = request.get("call_id").and_then(Value::as_str).filter(|c| c.len() <= 128).unwrap_or("").to_owned();
        reply(&call_id, &self.serve(request))
    }

    fn serve(&self, request: &Value) -> ToolOutput {
        if !self.is_attached() {
            return ToolOutput::error(DETACHED_SENTENCE);
        }
        let call = match Call::parse(request) {
            Ok(call) => call,
            Err(reason) => return ToolOutput::error(reason),
        };
        {
            let mut s = self.lock();
            if !s.attached || s.session_id != call.session_id || s.epoch != call.epoch {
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
        }
        let ctx = Ctx { host: self, epoch: call.epoch, session_id: call.session_id.clone() };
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
}
