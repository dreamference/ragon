//! The client's wiring of the reverse channel (BROWSER_USE BR-4, REMOTE_SESSIONS RS-11).
//!
//! [`ReverseClient`] sits between the client's remote-session connection and a [`ReverseHost`]:
//! it turns the client's own attach, detach and connection-drop events into the frames the router
//! carries (`ragon/browser/attach`, `ragon/browser/detach`), and answers the node's
//! `ragon/browser/call` server requests through the host. It fails closed:
//!
//! * the host is bumped to detached before a detach frame is built, and when the connection drops
//!   (the frame never needs to arrive);
//! * a call frame is served only as a server request with an integer id; anything else is
//!   ignored, and a reply for it is always a result envelope, never an unanswered request;
//! * the attach-route server ([`ForwardedBrowser`]) gets the client's UI as its only approver
//!   ([`UiApprover`]), each call checking the attachment before every page action.

use serde_json::{Value, json};

use crate::elicit::{ApprovalPrompt, Outcome};
use crate::mcp::{Call, ToolOutput, run_forwarded};
use crate::reverse::{Approver, CallContext, LocalBrowser, ReverseHost};

/// The frame a node sends to run one browser tool on the client.
pub const CALL_METHOD: &str = "ragon/browser/call";
/// The frame the client sends when it attaches a session.
pub const ATTACH_METHOD: &str = "ragon/browser/attach";
/// The frame the client sends when it detaches.
pub const DETACH_METHOD: &str = "ragon/browser/detach";

/// The client's own approval UI (terminal, desktop or phone) as the host's [`Approver`].
pub struct UiApprover<F: Fn(&ApprovalPrompt) -> Outcome + Send + Sync>(pub F);

impl<F: Fn(&ApprovalPrompt) -> Outcome + Send + Sync> Approver for UiApprover<F> {
    fn ask(&self, prompt: &ApprovalPrompt) -> Outcome {
        (self.0)(prompt)
    }
}

/// The attach route's server as the host's [`LocalBrowser`]: `dispatch` is the closure
/// `ragon browser serve` runs for each tool call.
pub struct ForwardedBrowser<F>(pub F)
where
    F: Fn(&str, &Value, &Call<'_, std::io::Sink>) -> ToolOutput + Send + Sync;

impl<F> LocalBrowser for ForwardedBrowser<F>
where
    F: Fn(&str, &Value, &Call<'_, std::io::Sink>) -> ToolOutput + Send + Sync,
{
    fn run(&self, tool: &str, arguments: &Value, ctx: &dyn CallContext) -> ToolOutput {
        run_forwarded(&self.0, tool, arguments, ctx)
    }
}

/// The client's end of one remote-session connection, for the reverse channel.
pub struct ReverseClient<B: LocalBrowser, A: Approver> {
    host: ReverseHost<B, A>,
}

impl<B: LocalBrowser, A: Approver> ReverseClient<B, A> {
    pub fn new(host: ReverseHost<B, A>) -> Self {
        Self { host }
    }

    pub fn host(&self) -> &ReverseHost<B, A> {
        &self.host
    }

    /// The user attached this computer to the node session `session_id`. The epoch is minted
    /// here; the returned request (JSON-RPC id `id`) tells the node and the router which one is
    /// live. `None` when the session id is unusable (nothing is attached).
    pub fn attach(&self, id: u64, session_id: &str) -> Option<Value> {
        let epoch = self.host.attach(session_id)?;
        Some(
            json!({"id": id, "method": ATTACH_METHOD, "params": {"session_id": session_id, "epoch": epoch}}),
        )
    }

    /// The user detached. The host is closed first, so no call serves again whatever happens to
    /// the frame; the returned request tells the router and the node.
    pub fn detach(&self, id: u64, session_id: &str) -> Value {
        self.host.detach();
        json!({"id": id, "method": DETACH_METHOD, "params": {"session_id": session_id}})
    }

    /// The remote-session connection dropped (or the client is shutting down): same as a detach,
    /// with nothing to send.
    pub fn connection_dropped(&self) {
        self.host.detach();
    }

    /// Serves a message from the router. A `ragon/browser/call` server request is run and its
    /// answer returned (always a `result` carrying the reply envelope); any other message is not
    /// the reverse channel's and yields `None`. Blocks while the tool runs: call it from a
    /// worker thread.
    pub fn serve(&self, message: &Value) -> Option<Value> {
        if message.get("method").and_then(Value::as_str) != Some(CALL_METHOD) {
            return None;
        }
        let id = message
            .get("id")
            .filter(|id| id.is_u64() || id.is_i64())?
            .clone();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        Some(json!({"id": id, "result": self.host.handle(&params)}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elicit::{ChoiceSet, DenyReason, Grant, HandoffOutcome, HandoffStep};
    use crate::reverse::DETACHED_SENTENCE;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Dispatch = fn(&str, &Value, &Call<'_, std::io::Sink>) -> ToolOutput;

    /// The stand-in for the attach route's server: a click is gated and asks, other tools read.
    fn dispatch(name: &str, _args: &Value, call: &Call<'_, std::io::Sink>) -> ToolOutput {
        if name == "browser_handoff" {
            return match call.elicit_handoff("https://example.com", "sign in", HandoffStep::Go) {
                HandoffOutcome::Proceed => ToolOutput::ok("handed off"),
                HandoffOutcome::Cancelled(_) => ToolOutput::error("handoff cancelled"),
            };
        }
        if call.is_cancelled() || !call.is_turn_live() {
            return ToolOutput::error("cancelled");
        }
        if name == "browser_click" {
            let prompt = ApprovalPrompt::custom("Click send?", ChoiceSet::new(None, false), None);
            if !call.authorize(&prompt).is_approved() {
                return ToolOutput::error("needs approval");
            }
            return ToolOutput::ok("clicked");
        }
        ToolOutput::ok(format!("read {name}"))
    }

    struct Ui {
        asked: Arc<AtomicUsize>,
        outcome: Outcome,
    }

    type Client = ReverseClient<
        ForwardedBrowser<Dispatch>,
        UiApprover<Box<dyn Fn(&ApprovalPrompt) -> Outcome + Send + Sync>>,
    >;

    fn client(ui: Ui) -> (Arc<Client>, Arc<AtomicUsize>) {
        let asked = ui.asked.clone();
        let outcome = ui.outcome;
        let approver: Box<dyn Fn(&ApprovalPrompt) -> Outcome + Send + Sync> = Box::new(move |_| {
            ui.asked.fetch_add(1, Ordering::SeqCst);
            outcome
        });
        let c = ReverseClient::new(ReverseHost::new(
            ForwardedBrowser(dispatch as Dispatch),
            UiApprover(approver),
        ));
        (Arc::new(c), asked)
    }

    fn ui(outcome: Outcome) -> Ui {
        Ui {
            asked: Arc::new(AtomicUsize::new(0)),
            outcome,
        }
    }

    fn frame(id: u64, params: &Value) -> Value {
        json!({"id": id, "method": CALL_METHOD, "params": params})
    }

    fn params(epoch: u64, call: &str, tool: &str) -> Value {
        json!({"session_id": "s1", "epoch": epoch, "call_id": call, "tool": tool, "arguments": {}})
    }

    fn epoch_of(attach: &Value) -> u64 {
        attach["params"]["epoch"].as_u64().unwrap()
    }

    #[test]
    fn attach_builds_the_frame_with_a_client_minted_epoch_and_a_call_is_served() {
        let (c, asked) = client(ui(Outcome::Approved(Grant::Once)));
        assert_eq!(c.attach(1, ""), None);
        let attach = c.attach(7, "s1").unwrap();
        assert_eq!(attach["method"], ATTACH_METHOD);
        assert_eq!(attach["id"], 7);
        assert_eq!(attach["params"]["session_id"], "s1");
        let e = epoch_of(&attach);
        let answer = c
            .serve(&frame(41, &params(e, "a", "browser_read")))
            .unwrap();
        assert_eq!(answer["id"], 41);
        assert_eq!(answer["result"]["text"], "read browser_read");
        assert_eq!(answer["result"]["untrusted"], true);
        assert_eq!(answer["result"]["call_id"], "a");
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // a second attach mints a larger epoch; the first one's calls now fail
        let again = epoch_of(&c.attach(8, "s1").unwrap());
        assert!(again > e);
        let old = c
            .serve(&frame(42, &params(e, "b", "browser_read")))
            .unwrap();
        assert_eq!(old["result"]["text"], DETACHED_SENTENCE);
    }

    #[test]
    fn detach_and_a_dropped_connection_close_the_host_before_anything_else() {
        let (c, _) = client(ui(Outcome::Approved(Grant::Once)));
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        let detach = c.detach(2, "s1");
        assert_eq!(detach["method"], DETACH_METHOD);
        assert_eq!(detach["params"], json!({"session_id": "s1"}));
        assert!(!c.host().is_attached());
        for (i, tool) in crate::tools::all().iter().enumerate() {
            let a = c
                .serve(&frame(
                    10 + i as u64,
                    &params(e, &format!("x{i}"), tool.name),
                ))
                .unwrap();
            assert_eq!(a["result"]["text"], DETACHED_SENTENCE, "{}", tool.name);
        }
        let e = epoch_of(&c.attach(3, "s1").unwrap());
        c.connection_dropped();
        let a = c
            .serve(&frame(99, &params(e, "y", "browser_read")))
            .unwrap();
        assert_eq!(a["result"]["text"], DETACHED_SENTENCE);
    }

    #[test]
    fn only_a_call_server_request_is_served_and_every_answer_is_a_result() {
        let (c, _) = client(ui(Outcome::Approved(Grant::Once)));
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        let p = params(e, "a", "browser_read");
        assert!(
            c.serve(&json!({"method": CALL_METHOD, "params": p}))
                .is_none(),
            "notification"
        );
        assert!(
            c.serve(&json!({"id": "s", "method": CALL_METHOD, "params": p}))
                .is_none(),
            "string id"
        );
        assert!(
            c.serve(&json!({"id": 1.5, "method": CALL_METHOD, "params": p}))
                .is_none(),
            "float id"
        );
        assert!(
            c.serve(&json!({"id": 1, "method": "ragon/browser/other", "params": p}))
                .is_none()
        );
        assert!(c.serve(&json!({"id": 1, "result": {}})).is_none());
        let bad = c.serve(&json!({"id": 5, "method": CALL_METHOD})).unwrap();
        assert_eq!(bad["id"], 5);
        assert_eq!(bad["result"]["is_error"], true);
    }

    #[test]
    fn a_node_cannot_carry_an_approval_in_the_frame() {
        let (c, asked) = client(ui(Outcome::Denied(DenyReason::UserDenied)));
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        let mut p = params(e, "a", "browser_click");
        p["approved"] = json!(true);
        let a = c.serve(&frame(2, &p)).unwrap();
        assert_eq!(a["result"]["is_error"], true);
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_attach_route_server_asks_the_client_ui_for_every_gated_action() {
        let (c, asked) = client(ui(Outcome::Approved(Grant::Always)));
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        for i in 0..3 {
            let a = c
                .serve(&frame(
                    10 + i,
                    &params(e, &format!("c{i}"), "browser_click"),
                ))
                .unwrap();
            assert_eq!(a["result"]["text"], "clicked");
        }
        // an "always" answer is not remembered across calls: each click asked again
        assert_eq!(asked.load(Ordering::SeqCst), 3);
        let (c, asked) = client(ui(Outcome::Denied(DenyReason::UserDenied)));
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        let a = c
            .serve(&frame(2, &params(e, "c", "browser_click")))
            .unwrap();
        assert_eq!(a["result"]["text"], "needs approval");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_sign_in_handoff_fails_closed_over_the_reverse_channel() {
        let (c, asked) = client(ui(Outcome::Approved(Grant::Once)));
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        let a = c
            .serve(&frame(2, &params(e, "h", "browser_handoff")))
            .unwrap();
        assert_eq!(a["result"]["text"], "handoff cancelled");
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_detach_during_the_ui_prompt_denies_and_the_action_never_runs() {
        let slot: Arc<std::sync::Mutex<Option<Arc<Client>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let slot2 = slot.clone();
        let approver: Box<dyn Fn(&ApprovalPrompt) -> Outcome + Send + Sync> = Box::new(move |_| {
            slot2.lock().unwrap().as_ref().unwrap().connection_dropped();
            Outcome::Approved(Grant::Always)
        });
        fn click(_: &str, _: &Value, call: &Call<'_, std::io::Sink>) -> ToolOutput {
            let prompt = ApprovalPrompt::custom("Click send?", ChoiceSet::new(None, false), None);
            if call.authorize(&prompt).is_approved() {
                ToolOutput::ok("clicked")
            } else {
                ToolOutput::error("needs approval")
            }
        }
        let c: Arc<
            ReverseClient<
                ForwardedBrowser<Dispatch>,
                UiApprover<Box<dyn Fn(&ApprovalPrompt) -> Outcome + Send + Sync>>,
            >,
        > = Arc::new(ReverseClient::new(ReverseHost::new(
            ForwardedBrowser(click as Dispatch),
            UiApprover(approver),
        )));
        *slot.lock().unwrap() = Some(c.clone());
        let e = epoch_of(&c.attach(1, "s1").unwrap());
        let a = c
            .serve(&frame(2, &params(e, "c", "browser_click")))
            .unwrap();
        assert_eq!(a["result"]["text"], DETACHED_SENTENCE);
        *slot.lock().unwrap() = None;
    }
}
