//! Tells `turn_trace.rs` of a turn's model requests and tool calls, from Codex's extension points.
//!
//! Every request for model output comes through [`Hooks::request`], a repeated one again. Repeats that
//! the HTTP client makes on its own before it has an answer are inside one of them. Only the end of a
//! response stream is looked at, and of a tool call its id and outcome: no text, argument or name.

use std::sync::Arc;

use codex_extension_api::{
    ExtensionRegistryBuilder, ModelRequestContributor, ModelRequestInput, ModelRequestKind,
    ModelResponseError, ModelResponseInterceptor, ModelResponseStream, ResponseEvent, ToolCallOutcome,
    ToolDispatchInput, ToolFinishInput, ToolLifecycleContributor, ToolLifecycleFuture, ToolStartInput,
};
use futures::StreamExt;
use ragon_log::telemetry::{ErrorKind, Outcome};

use crate::turn_trace::{Ending, TRACER, Tracer};

struct Hooks(&'static Tracer);

impl std::fmt::Debug for Hooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hooks")
    }
}

/// Registered before the loop guard, so that it sees what the server sent and not what the guard made
/// of it. Called from `airgapped::install`, which every thread's registry already calls.
pub(crate) fn install<C: Sync>(registry: &mut ExtensionRegistryBuilder<C>) {
    install_on(registry, &TRACER);
    // The primary's gate and the engine continue the trace of the attempt under way (patch 0083).
    ragon_queue::set_trace(|thread| TRACER.traceparent(thread));
}

pub(crate) fn install_on<C: Sync>(registry: &mut ExtensionRegistryBuilder<C>, tracer: &'static Tracer) {
    registry.model_request_contributor(Arc::new(Hooks(tracer)));
    registry.tool_lifecycle_contributor(Arc::new(Hooks(tracer)));
}

/// One attempt at a model answer; dropped unanswered, it leaves the reason to what follows.
struct Attempt {
    tracer: &'static Tracer,
    number: Option<u64>,
}

impl Attempt {
    fn saw(&mut self, event: &Result<ResponseEvent, ModelResponseError>) {
        let (how, last) = match event {
            Ok(ResponseEvent::Completed { .. }) => ((Outcome::Ok, None), true),
            Ok(_) => return,
            Err(error) => failure(error),
        };
        if let Some(number) = self.number.take() {
            self.tracer.answered(number, Some(how), last);
        }
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(number) = self.number.take() {
            self.tracer.answered(number, None, false);
        }
    }
}

impl ModelResponseInterceptor for Attempt {
    fn intercept(mut self: Box<Self>, stream: ModelResponseStream) -> ModelResponseStream {
        Box::pin(stream.inspect(move |event| self.saw(event)))
    }
}

impl ModelRequestContributor for Hooks {
    fn request(&self, input: ModelRequestInput<'_>) -> Option<Box<dyn ModelResponseInterceptor>> {
        if input.kind != ModelRequestKind::Generation {
            return None;
        }
        let number = Some(self.0.asked(input.thread_id)?);
        Some(Box::new(Attempt { tracer: self.0, number }))
    }
}

impl ToolLifecycleContributor for Hooks {
    fn on_tool_dispatch(&self, input: ToolDispatchInput<'_>) {
        self.0.tool_begins(input.thread_id, input.call_id);
    }

    /// The calls a code cell makes have no dispatch of their own.
    fn on_tool_start<'a>(&'a self, input: ToolStartInput<'a>) -> ToolLifecycleFuture<'a> {
        self.0.tool_begins(input.thread_store.level_id(), input.call_id);
        Box::pin(std::future::ready(()))
    }

    fn on_tool_finish<'a>(&'a self, input: ToolFinishInput<'a>) -> ToolLifecycleFuture<'a> {
        let how = tool_ending(input.outcome);
        self.0.tool_ends(input.thread_store.level_id(), input.call_id, how);
        Box::pin(std::future::ready(()))
    }
}

fn tool_ending(outcome: ToolCallOutcome) -> Ending {
    match outcome {
        ToolCallOutcome::Completed { success: true } => (Outcome::Ok, None),
        ToolCallOutcome::Completed { success: false } => (Outcome::Error, None),
        ToolCallOutcome::Blocked => (Outcome::Refused, None),
        ToolCallOutcome::Failed { .. } => (Outcome::Error, Some(ErrorKind::Internal)),
        ToolCallOutcome::Aborted => (Outcome::Cancelled, None),
    }
}

/// How an attempt failed, and whether the same request cannot be tried again.
fn failure(error: &ModelResponseError) -> (Ending, bool) {
    use ModelResponseError as E;
    let (kind, last) = match error {
        E::Api { status, .. } => match status.as_u16() {
            401 | 403 => (ErrorKind::NotAuthorized, false),
            429 => (ErrorKind::ResourceExhausted, false),
            400..500 => (ErrorKind::InvalidRequest, true),
            _ => (ErrorKind::UpstreamError, false),
        },
        E::Transport(_) | E::FlexUnavailable => (ErrorKind::Unavailable, false),
        E::Stream(_) | E::Retryable { .. } => (ErrorKind::UpstreamError, false),
        E::ServerOverloaded { .. } | E::RateLimitExceeded { .. } | E::RateLimit(_) => {
            (ErrorKind::ResourceExhausted, false)
        }
        E::ContextWindowExceeded | E::QuotaExceeded => (ErrorKind::ResourceExhausted, true),
        E::UsageNotIncluded => (ErrorKind::NotAuthorized, true),
        E::InvalidRequest { .. }
        | E::InvalidPrompt { .. }
        | E::CyberPolicy { .. }
        | E::BioPolicy { .. }
        | E::MisalignmentPolicyViolation { .. } => (ErrorKind::InvalidRequest, true),
    };
    ((Outcome::Error, Some(kind)), last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A request passes through untouched when its thread has no traced turn.
    #[test]
    fn an_untraced_thread_gets_no_interceptor_and_no_metadata() {
        let mut registry = ExtensionRegistryBuilder::<()>::new();
        install(&mut registry);
        let registry = registry.build();
        let mut metadata: Option<HashMap<String, String>> = None;
        for kind in [ModelRequestKind::Generation, ModelRequestKind::Warmup] {
            for contributor in registry.model_request_contributors() {
                let input = ModelRequestInput {
                    kind,
                    thread_id: "a thread of no turn",
                    client_metadata: &mut metadata,
                    model: "m",
                };
                assert!(contributor.request(input).is_none());
            }
        }
        assert!(metadata.is_none());
    }

    #[test]
    fn a_failure_says_its_kind_and_whether_another_attempt_can_follow() {
        let of = |error: ModelResponseError| {
            let ((outcome, kind), last) = failure(&error);
            (outcome.word(), kind.unwrap().word(), last)
        };
        let text = || "a prompt of the user".to_string();
        assert_eq!(of(ModelResponseError::Stream(text())), ("error", "upstream_error", false));
        assert_eq!(
            of(ModelResponseError::ServerOverloaded { retry_after: None }),
            ("error", "resource_exhausted", false)
        );
        assert_eq!(of(ModelResponseError::ContextWindowExceeded), ("error", "resource_exhausted", true));
        assert_eq!(
            of(ModelResponseError::InvalidRequest { message: text() }),
            ("error", "invalid_request", true)
        );
        assert_eq!(tool_ending(ToolCallOutcome::Blocked), (Outcome::Refused, None));
        assert_eq!(tool_ending(ToolCallOutcome::Aborted), (Outcome::Cancelled, None));
    }
}
