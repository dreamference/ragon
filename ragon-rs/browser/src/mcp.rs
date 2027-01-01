//! `ragon browser serve`: the stdio MCP loop, one JSON-RPC message per line.

use crate::config::{BrowserConfig, system_requirements_file};
use crate::elicit::{
    ApprovalPrompt, CallGuard, CallScope, DEFAULT_TIMEOUT, Elicitor, HandoffOutcome, HandoffStep,
    NEEDS_APPROVAL_MESSAGE, Outcome,
};
use crate::tools;
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[cfg(unix)]
use crate::turn;

const PROTOCOL_VERSION: &str = "2025-03-26";
const SCOPE_REQUIRED: &str = "browser tools require a live Codex turn";
const TOO_MANY_CALLS: &str = "too many concurrent browser calls";
const MAX_IN_FLIGHT_CALLS: usize = 16;

/// Output of one dispatched browser tool call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub image_png: Option<String>,
    pub is_error: bool,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) place: Option<CallPlace>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) snapshot_counts: Option<(usize, usize)>,
}

impl ToolOutput {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            image_png: None,
            is_error: false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            place: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            snapshot_counts: None,
        }
    }

    pub fn image_png(data: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            image_png: Some(data.into()),
            is_error: false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            place: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            snapshot_counts: None,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            image_png: None,
            is_error: true,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            place: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            snapshot_counts: None,
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn at(mut self, browser: Option<&'static str>, url: Option<&str>) -> Self {
        self.place = Some((browser, url.map(str::to_owned)));
        self
    }

    pub fn denied(outcome: Outcome) -> Self {
        Self::error(outcome.denial_message().unwrap_or(NEEDS_APPROVAL_MESSAGE))
    }

    pub fn to_json(&self) -> Value {
        let mut content = Vec::with_capacity(2);
        if let Some(data) = &self.image_png {
            content.push(json!({
                "type": "image",
                "data": data,
                "mimeType": "image/png",
            }));
        }
        content.push(json!({
            "type": "text",
            "text": self.text,
        }));
        json!({
            "isError": self.is_error,
            "content": content,
        })
    }
}

struct SharedWriter<W> {
    output: Mutex<W>,
    write_error: Mutex<Option<io::Error>>,
}

impl<W: Write> SharedWriter<W> {
    fn new(output: W) -> Self {
        Self {
            output: Mutex::new(output),
            write_error: Mutex::new(None),
        }
    }

    fn write_message(&self, message: &Value) -> io::Result<()> {
        let mut out = self.output.lock().unwrap();
        if let Err(err) = writeln!(out, "{message}").and_then(|()| out.flush()) {
            let copy = io::Error::new(err.kind(), err.to_string());
            let mut slot = self.write_error.lock().unwrap();
            if slot.is_none() {
                *slot = Some(err);
            }
            return Err(copy);
        }
        Ok(())
    }

    fn take_error(&self) -> io::Result<()> {
        match self.write_error.lock().unwrap().take() {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// Per-call context passed to concurrent browser tool handlers.
pub struct Call<'a, W: Write> {
    guard: &'a CallGuard,
    writer: &'a SharedWriter<W>,
    elicitor: &'a Elicitor,
    /// Set for a call forwarded over the reverse channel: the client's own approval and liveness.
    remote: Option<&'a dyn crate::reverse::CallContext>,
}

impl<'a, W: Write> Call<'a, W> {
    pub fn scope(&self) -> &CallScope {
        self.guard.scope()
    }

    pub fn is_cancelled(&self) -> bool {
        self.guard.is_cancelled() || self.remote.is_some_and(|r| !r.live())
    }

    #[cfg(unix)]
    pub fn turn(&self) -> Option<&std::sync::Arc<turn::TurnLifecycle>> {
        self.guard.turn()
    }

    pub fn is_turn_live(&self) -> bool {
        self.remote.is_none_or(|r| r.live()) && self.guard.is_turn_live()
    }

    /// An unattended read-only run (BR-2): code that would act without asking, because a policy
    /// file already allows it, must still refuse. Records the denial for the run's report.
    pub fn deny_if_unattended(&self, category: &str, origin: &str) -> bool {
        self.elicitor.deny_unattended(category, origin)
    }

    pub fn authorize(&self, prompt: &ApprovalPrompt) -> Outcome {
        if let Some(remote) = self.remote {
            // Reverse channel: only the client's own prompt answers, never a stored grant.
            if self.is_cancelled() {
                return Outcome::Denied(crate::elicit::DenyReason::Cancelled);
            }
            return remote.ask(prompt);
        }
        self.elicitor
            .authorize(self.guard, prompt, |msg| self.writer.write_message(msg))
    }

    pub fn elicit_handoff(&self, origin: &str, reason: &str, step: HandoffStep) -> HandoffOutcome {
        self.elicit_handoff_serving(origin, reason, step, None)
    }

    /// [`Self::elicit_handoff`], with `serve` run again and again until the user answers.
    pub fn elicit_handoff_serving(
        &self,
        origin: &str,
        reason: &str,
        step: HandoffStep,
        serve: Option<&mut dyn FnMut()>,
    ) -> HandoffOutcome {
        if self.remote.is_some() {
            // A sign-in hand-off has no client prompt on the reverse channel yet: refuse.
            return HandoffOutcome::Cancelled(crate::elicit::DenyReason::PolicyDenied);
        }
        self.elicitor
            .elicit_handoff(
                self.guard,
                origin,
                reason,
                step,
                |msg| self.writer.write_message(msg),
                serve,
            )
    }
}

/// Runs one tool call forwarded over the reverse channel through the attach route's own dispatcher.
/// Every approval goes to the client (`ctx.ask`), liveness is the client's attachment, and the
/// call's thread and turn scope come from the attached session and its epoch.
pub fn run_remote_call<F>(dispatch: &F, name: &str, arguments: &Value, ctx: &dyn crate::reverse::CallContext) -> ToolOutput
where
    F: Fn(&str, &Value, &Call<'_, io::Sink>) -> ToolOutput,
{
    let elicitor = Elicitor::default();
    let scope = CallScope {
        thread_id: Some(ctx.session_id().to_owned()).filter(|s| !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic())),
        turn_id: Some(format!("remote-{}", ctx.epoch())),
    };
    let (guard, _) = elicitor.begin_call(None, scope);
    let writer = SharedWriter::new(io::sink());
    let call = Call { guard: &guard, writer: &writer, elicitor: &elicitor, remote: Some(ctx) };
    if !ctx.live() {
        return ToolOutput::error(crate::reverse::DETACHED_SENTENCE);
    }
    dispatch(name, arguments, &call)
}

struct InFlightSlot<'a>(&'a AtomicUsize);

impl Drop for InFlightSlot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs the server on the process's stdin and stdout. Returns the exit code.
pub fn serve() -> i32 {
    match serve_stdio() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("ragon browser serve: {error}");
            1
        }
    }
}

/// Adds what the session has to say to a tool result: the line about the browser choice, as
/// Ragon's own words, and what happened to downloads and uploads, inside the untrusted frame.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn with_session_lines<G: crate::read_tools::NavigationGate>(
    dispatcher: &crate::read_tools::BrowserDispatcher<G>,
    mut output: ToolOutput,
) -> ToolOutput {
    let (notes, origin) = dispatcher
        .session()
        .lock()
        .map(|mut session| {
            if let Some(notice) = session.take_choice_notice() {
                output.text.push_str("\n\n");
                output.text.push_str(&notice);
            }
            let origin = session
                .active_url()
                .map(crate::read_tools::origin_for_url)
                .unwrap_or_else(|_| "about:blank".to_owned());
            (session.take_notes(), origin)
        })
        .unwrap_or_default();
    if !notes.is_empty() {
        // A note can carry a server-supplied file name: it stays inside the untrusted frame,
        // never beside it (§8.1).
        output.text.push_str("\n\n");
        output
            .text
            .push_str(&crate::read_tools::frame_untrusted_page(
                &origin,
                &notes.join("\n"),
            ));
    }
    output
}

/// The browser in use and the active page's address, for the terminal line.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) type CallPlace = (Option<&'static str>, Option<String>);

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn call_place<G: crate::read_tools::NavigationGate>(
    dispatcher: &crate::read_tools::BrowserDispatcher<G>,
) -> CallPlace {
    dispatcher
        .session()
        .lock()
        .map(|session| {
            (
                session.browser_label(),
                session.active_url().ok().map(str::to_owned),
            )
        })
        .unwrap_or_default()
}

/// [`with_session_lines`] with the one-line summary of the call at the top and the browser
/// choice right below it (`BU25`, §10.3 and §5.1). For refusals before an operation can
/// capture a place, use the place where the call started.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn with_terminal_lines<G: crate::read_tools::NavigationGate>(
    dispatcher: &crate::read_tools::BrowserDispatcher<G>,
    before: CallPlace,
    tool: &str,
    arguments: &Value,
    mut output: ToolOutput,
) -> ToolOutput {
    let notice = dispatcher
        .session()
        .lock()
        .ok()
        .and_then(|mut session| session.take_choice_notice());
    let place = output.place.take().unwrap_or(before);
    let output = with_session_lines(dispatcher, output);
    crate::summary::with_summary_lines(
        output,
        place.0,
        notice.as_deref(),
        tool,
        arguments,
        place.1.as_deref(),
    )
}

fn serve_stdio() -> io::Result<()> {
    let home = ragon_airgapped::codex_home()
        .ok_or_else(|| io::Error::other("could not resolve CODEX_HOME"))?;
    let requirements = system_requirements_file();
    // BR-2: a run with nobody to answer and the marker set by the runner browses read-only.
    let unattended = crate::unattended::is_on(|name| std::env::var_os(name));
    // BR-8: the server of a phone bridge's thread on the shared app-server.
    let phone = crate::phone::Phone::from_env(|name| std::env::var_os(name), &home);
    let enabled = || browser_enabled(&home, &requirements, unattended, phone.is_some());
    enabled()?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let dispatcher = std::sync::Arc::new(
            crate::read_tools::BrowserDispatcher::new(home.clone(), requirements.clone())
        );
        return std::thread::scope(|scope| {
            let (stop, stopped) = std::sync::mpsc::channel::<()>();
            if dispatcher.idle_close_enabled() {
                let reaper = std::sync::Arc::clone(&dispatcher);
                scope.spawn(move || {
                    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        stopped.recv_timeout(crate::guard::IDLE_CHECK_EVERY)
                    {
                        reaper.close_if_idle();
                    }
                });
            }
            let result = run_with_feature_and_elicitor(
                io::BufReader::new(io::stdin()),
                io::stdout(),
                std::env::var(turn::CHANNEL_ENV).ok(),
                DEFAULT_TIMEOUT,
                enabled,
                unattended,
                phone.clone(),
                // Nor may a phone's turn use the Firefox on this computer: nobody is at it.
                local_dispatch(home.clone(), requirements.clone(), dispatcher, unattended || phone.is_some()),
            );
            drop(stop);
            result
        });
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    return run_with_feature_and_elicitor(
        io::BufReader::new(io::stdin()),
        io::stdout(),
        std::env::var(turn::CHANNEL_ENV).ok(),
        DEFAULT_TIMEOUT,
        enabled,
        unattended,
        phone.clone(),
        |name, _arguments, _call| ToolOutput::error(format!("{name} is not implemented yet.")),
    );
    #[cfg(not(unix))]
    run_messages(io::stdin().lock(), io::stdout().lock(), enabled, |name, params| {
        unavailable_tool(name, &params["arguments"], unattended)
    })
}

/// Whether the browser tools are on; an unattended run needs `[features] bridge_browser` as well,
/// and a phone's thread `[features] remote_browser_approvals`.
fn browser_enabled(home: &std::path::Path, requirements: &std::path::Path, unattended: bool, phone: bool) -> io::Result<bool> {
    let config = BrowserConfig::load(home, requirements)?;
    Ok(config.enabled()
        && (!unattended || config.bridge_browser_enabled())
        && (!phone || config.remote_browser_approvals()))
}

/// The stdio server's dispatcher: a Firefox paired on this computer (BX1), then the native
/// browser. A run with nobody to answer has no Firefox route at all.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn local_dispatch<W: Write>(
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
    dispatcher: std::sync::Arc<crate::read_tools::BrowserDispatcher>,
    unattended: bool,
) -> impl Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync {
    let firefox = (!unattended).then(|| crate::ext_pair::ExtensionRoute::new(home.clone(), requirements.clone()));
    dispatch_with_firefox(home, requirements, dispatcher, firefox)
}

/// The attach route's tool dispatcher, shared by the local server and the reverse channel.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn production_dispatch<W: Write>(
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
) -> impl Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync {
    let dispatcher = crate::read_tools::BrowserDispatcher::new(home.clone(), requirements.clone());
    dispatch_session(home, requirements, std::sync::Arc::new(dispatcher))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn dispatch_session<W: Write>(
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
    dispatcher: std::sync::Arc<crate::read_tools::BrowserDispatcher>,
) -> impl Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync {
    dispatch_with_firefox(home, requirements, dispatcher, None)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn dispatch_with_firefox<W: Write>(
    home: std::path::PathBuf,
    requirements: std::path::PathBuf,
    dispatcher: std::sync::Arc<crate::read_tools::BrowserDispatcher>,
    firefox: Option<crate::ext_pair::ExtensionRoute>,
) -> impl Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync {
    let act_dispatcher = crate::act_tools::ActDispatcher::with_action_gate(
        crate::mutations::MutationGate::with_origin_gate(home.clone(), requirements.clone(), dispatcher.shared_origin_gate()),
    );
    let firefox = firefox.map(std::sync::Arc::new);
    if let Some(route) = &firefox {
        dispatcher.share_idle_close(route);
    }
    // The closure owns the dispatcher; the watcher ends with it.
    crate::read_tools::watch_airgap(std::sync::Arc::downgrade(&dispatcher));
    move |name: &str, arguments: &Value, call: &Call<'_, W>| {
        let _running = dispatcher.begin_call();
        dispatcher.prepare_call(call);
        // Read at each call, as `browser_use` is; an unreadable config leaves the lines off.
        let summaries = BrowserConfig::load(&home, &requirements).is_ok_and(|config| config.summaries_enabled());
        if let Some(route) = &firefox
            && let Some(output) = route.dispatch(dispatcher.gate(), name, arguments, call)
        {
            // Switched on during the call: what the page said is not passed on.
            if let Some(refusal) = dispatcher.refuse_airgapped_users_browser(call) {
                return refusal;
            }
            let browser = summaries.then_some("your Firefox");
            return crate::summary::with_summary_lines(output, browser, None, name, arguments, None);
        }
        // Settles which browser this call gets, so that only a later switch counts below.
        let switches = match dispatcher.settle_airgap(call) {
            Ok(switches) => switches,
            Err(refusal) => return refusal,
        };
        dispatcher.clear_dead_browser();
        let before = summaries.then(|| call_place(&dispatcher));
        let output = dispatcher
            .dispatch_read_tool_with_summaries(name, arguments, call, summaries)
            .or_else(|| act_dispatcher.dispatch_act_tool(&dispatcher, name, arguments, call))
            .unwrap_or_else(|| ToolOutput::error(format!("{name} is not implemented yet.")));
        // Switched on during the call: its browser is gone, so its own error would mislead.
        if let Some(refusal) = dispatcher.airgap_refusal_since(switches) {
            return refusal;
        }
        match before {
            Some(before) => with_terminal_lines(&dispatcher, before, name, arguments, output),
            None => with_session_lines(&dispatcher, output),
        }
    }
}

const USAGE: &str = "usage: ragon browser <serve|pair|status|clear>";

/// `ragon browser …` from a shell. Returns the exit code.
pub fn run_cli(args: &[String]) -> i32 {
    if matches!(args, [flag] if matches!(flag.as_str(), "--help" | "-h")) {
        println!("{USAGE}");
        return 0;
    }
    if let Some(line) = unavailable(args, crate::can_drive_browser()) {
        eprintln!("{line}");
        return 1;
    }
    match args.first().map(String::as_str) {
        Some("serve") => serve(),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Some("clear") if args.len() == 1 => {
            // Validate the configured path before resolving its components.
            let result = match std::env::var("CODEX_HOME") {
                Ok(home) if !home.is_empty() => crate::clean::clear_profile(home.as_ref()),
                _ => codex_utils_home_dir::find_codex_home()
                    .and_then(|home| crate::clean::clear_profile(home.as_path())),
            };
            match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("ragon browser clear: {error}");
                    1
                }
            }
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Some("pair") => crate::ext_pair::run_pair(&args[1..], &mut io::stdout(), &mut io::stderr()),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Some("status") => crate::status::run(&args[1..]),
        #[cfg(unix)]
        Some("turn-ended") if args.len() == 2 => turn::run_hook(&args[1]),
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// What a command about the browser says where there is none to drive (#2960).
fn unavailable(args: &[String], can_drive: bool) -> Option<String> {
    let command = args.first().filter(|command| matches!(command.as_str(), "clear" | "pair" | "status"))?;
    (!can_drive).then(|| format!("ragon browser {command}: browser use is not available on Windows yet"))
}

#[cfg(test)]
mod unavailable_tests {
    use super::unavailable;

    #[test]
    fn a_browser_command_says_there_is_no_browser_use_instead_of_printing_usage() {
        for command in ["clear", "pair", "status"] {
            let said = unavailable(&[command.to_string()], false).expect("a sentence");
            assert!(said.contains("not available on Windows"), "{said}");
            assert_eq!(unavailable(&[command.to_string()], true), None);
        }
        assert_eq!(unavailable(&["serve".to_string()], false), None);
        assert_eq!(unavailable(&[], false), None);
    }
}

/// The protocol loop used by the browser process.
pub fn run(input: impl BufRead, output: impl Write) -> std::io::Result<()> {
    run_with_feature(input, output, || Ok(true))
}

fn run_with_feature(
    input: impl BufRead,
    output: impl Write,
    enabled: impl Fn() -> io::Result<bool>,
) -> io::Result<()> {
    #[cfg(unix)]
    return run_with_feature_and_dispatcher(
        input,
        output,
        std::env::var(turn::CHANNEL_ENV).ok(),
        enabled,
        |name, _arguments, _turn| format!("{name} is not implemented yet."),
    );

    #[cfg(not(unix))]
    run_messages(input, output, enabled, |_, _| ToolOutput::error(SCOPE_REQUIRED).to_json())
}

/// Dispatches managed browser calls with an owned lifecycle independent of stdio.
#[cfg(unix)]
pub fn run_with_dispatcher(
    input: impl BufRead,
    output: impl Write,
    channel: Option<String>,
    dispatch: impl FnMut(&str, &Value, std::sync::Arc<turn::TurnLifecycle>) -> String,
) -> io::Result<()> {
    run_with_feature_and_dispatcher(input, output, channel, || Ok(true), dispatch)
}

/// Dispatches managed browser calls concurrently so tool handlers can elicit user approvals
/// while the server continues reading responses, cancellations, and turn transitions.
#[cfg(unix)]
pub fn run_with_elicitor<W, F>(
    input: impl BufRead,
    output: W,
    channel: Option<String>,
    timeout: Duration,
    dispatch: F,
) -> io::Result<()>
where
    W: Write + Send,
    F: Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync,
{
    run_with_feature_and_elicitor(input, output, channel, timeout, || Ok(true), false, None, dispatch)
}

/// [`run_with_elicitor`] for a phone bridge's thread (BR-8).
#[cfg(unix)]
pub fn run_for_phone<W, F>(
    input: impl BufRead,
    output: W,
    channel: Option<String>,
    timeout: Duration,
    phone: crate::phone::Phone,
    dispatch: F,
) -> io::Result<()>
where
    W: Write + Send,
    F: Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync,
{
    run_with_feature_and_elicitor(input, output, channel, timeout, || Ok(true), false, Some(phone), dispatch)
}

/// The unattended read-only server loop (BR-2): no turn channel, every approval denied without
/// asking, only reading tools reach `dispatch`, each denial returned in that call's MCP result.
#[cfg(unix)]
pub fn run_unattended<W, F>(
    input: impl BufRead,
    output: W,
    dispatch: F,
) -> io::Result<()>
where
    W: Write + Send,
    F: Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync,
{
    run_with_feature_and_elicitor(input, output, None, DEFAULT_TIMEOUT, || Ok(true), true, None, dispatch)
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn run_with_feature_and_elicitor<W, E, F>(
    mut input: impl BufRead,
    output: W,
    channel: Option<String>,
    timeout: Duration,
    enabled: E,
    unattended: bool,
    phone: Option<crate::phone::Phone>,
    dispatch: F,
) -> io::Result<()>
where
    W: Write + Send,
    E: Fn() -> io::Result<bool>,
    F: Fn(&str, &Value, &Call<'_, W>) -> ToolOutput + Send + Sync,
{
    let writer = SharedWriter::new(output);
    let elicitor = Elicitor::new(timeout).with_phone(phone.clone());
    let mut turns = turn::Session::new(channel);
    let in_flight = AtomicUsize::new(0);

    let read_result = std::thread::scope(|scope| -> io::Result<()> {
        let loop_result: io::Result<()> = (|| {
            while let Some(line) = read_message(&mut input)? {
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    writer.write_message(&json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": {"code": -32700, "message": "parse error"},
                    }))?;
                    continue;
                };
                if elicitor.deliver_response(&message) {
                    continue;
                }
                if message.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
                {
                    if let Some(request_id) = message
                        .get("params")
                        .and_then(|params| params.get("requestId"))
                    {
                        let _ = elicitor.cancel_call(request_id);
                    }
                    continue;
                }
                let Some(id) = message.get("id").cloned() else {
                    continue;
                };
                let method = message
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                if method != "tools/call" {
                    if let Some(reply) = handle_with(&message, &enabled, |_, _| unreachable!()) {
                        writer.write_message(&reply)?;
                    }
                    continue;
                }
                match enabled() {
                    Err(_) => {
                        writer.write_message(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32603, "message": "could not read browser configuration"},
                        }))?;
                        continue;
                    }
                    Ok(false) => {
                        writer.write_message(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {"code": -32602, "message": "browser use is disabled"},
                        }))?;
                        continue;
                    }
                    Ok(true) => {}
                }
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if !tools::all().iter().any(|tool| tool.name == name) {
                    writer.write_message(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32602, "message": format!("unknown tool: {name}")},
                    }))?;
                    continue;
                }
                let call_scope = CallScope::from_params(&params);
                if let Some(phone) = &phone
                    && !phone.turn_runs(call_scope.thread_id.as_deref())
                {
                    writer.write_message(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": ToolOutput::error(crate::phone::NOT_FROM_PHONE).to_json(),
                    }))?;
                    continue;
                }
                let denials = unattended.then(std::sync::Arc::<crate::unattended::Denials>::default);
                let guard = if let Some(log) = &denials {
                    // BR-2: no turn to watch and nobody to ask. The tool list is checked here,
                    // before the call reaches a dispatcher or a page.
                    let arguments = params.get("arguments").unwrap_or(&Value::Null);
                    if let Err(category) = crate::unattended::check_tool(&name, arguments) {
                        log.tool(&name, category);
                        writer.write_message(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": log.finish(ToolOutput::error(crate::unattended::READ_ONLY_MESSAGE).to_json()),
                        }))?;
                        continue;
                    }
                    elicitor.begin_call(Some(id.clone()), call_scope).0
                } else {
                    let Ok(turn) = turns.before_call(&params) else {
                        writer.write_message(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": ToolOutput::error(SCOPE_REQUIRED).to_json(),
                        }))?;
                        continue;
                    };
                    elicitor.begin_turn_call(Some(id.clone()), call_scope, turn).0
                };
                // A compare-exchange loop: `fetch_update` is deprecated for `try_update` on the
                // newest toolchains, and the older ones do not have `try_update` yet.
                let reserved = loop {
                    let count = in_flight.load(Ordering::SeqCst);
                    if count >= MAX_IN_FLIGHT_CALLS {
                        break false;
                    }
                    if in_flight
                        .compare_exchange(count, count + 1, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        break true;
                    }
                };
                if !reserved {
                    let busy = ToolOutput::error(TOO_MANY_CALLS).to_json();
                    let result = match denials { Some(log) => log.finish(busy), None => busy };
                    writer.write_message(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": result,
                    }))?;
                    continue;
                }
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let writer_ref = &writer;
                let call_elicitor = denials.as_ref().map(|log| elicitor.clone().with_unattended(log.clone()));
                let elicitor_ref = &elicitor;
                let dispatch_ref = &dispatch;
                let in_flight_ref = &in_flight;
                scope.spawn(move || {
                    let _slot = InFlightSlot(in_flight_ref);
                    let call = Call {
                        guard: &guard,
                        writer: writer_ref,
                        elicitor: call_elicitor.as_ref().unwrap_or(elicitor_ref),
                        remote: None,
                    };
                    let output = dispatch_ref(&name, &arguments, &call).to_json();
                    let result = match denials { Some(log) => log.finish(output), None => output };
                    let _ = writer_ref.write_message(&json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": result,
                    }));
                });
            }
            Ok(())
        })();
        elicitor.close();
        loop_result
    });
    read_result?;
    writer.take_error()
}

#[cfg(unix)]
fn run_with_feature_and_dispatcher(
    input: impl BufRead,
    output: impl Write,
    channel: Option<String>,
    enabled: impl Fn() -> io::Result<bool>,
    mut dispatch: impl FnMut(&str, &Value, std::sync::Arc<turn::TurnLifecycle>) -> String,
) -> std::io::Result<()> {
    let mut turns = turn::Session::new(channel);
    run_messages(input, output, enabled, |name, params| {
        match turns.before_call(params) {
            Ok(turn) => ToolOutput::error(dispatch(name, &params["arguments"], turn)).to_json(),
            Err(_) => ToolOutput::error(SCOPE_REQUIRED).to_json(),
        }
    })
}

#[cfg(any(not(unix), test))]
fn unavailable_tool(name: &str, arguments: &Value, unattended: bool) -> Value {
    let unavailable = ToolOutput::error(SCOPE_REQUIRED).to_json();
    if !unattended {
        return unavailable;
    }
    let log = crate::unattended::Denials::default();
    if let Err(category) = crate::unattended::check_tool(name, arguments) {
        log.tool(name, category);
        return log.finish(ToolOutput::error(crate::unattended::READ_ONLY_MESSAGE).to_json());
    }
    log.finish(unavailable)
}

// Bound the bytes consumed before UTF-8 or JSON parsing, including an unterminated frame.
fn read_message(input: &mut impl BufRead) -> io::Result<Option<String>> {
    const MAX_BYTES: u64 = 1024 * 1024;
    let mut line = String::new();
    let n = io::Read::take(input, MAX_BYTES + 1).read_line(&mut line)?;
    if n as u64 > MAX_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "browser request exceeds frame limit"));
    }
    Ok((n != 0).then_some(line))
}

fn run_messages(
    mut input: impl BufRead,
    mut output: impl Write,
    enabled: impl Fn() -> io::Result<bool>,
    mut dispatch: impl FnMut(&str, &Value) -> Value,
) -> std::io::Result<()> {
    while let Some(line) = read_message(&mut input)? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle_with(&message, &enabled, &mut dispatch),
            Err(_) => Some(
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
            ),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The reply to one message, or `None` for a notification.
pub fn handle(message: &Value) -> Option<Value> {
    handle_with(message, &|| Ok(true), |_, _| ToolOutput::error(SCOPE_REQUIRED).to_json())
}

fn handle_with(
    message: &Value,
    enabled: &impl Fn() -> io::Result<bool>,
    dispatch: impl FnOnce(&str, &Value) -> Value,
) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let feature = if matches!(method, "tools/list" | "tools/call") {
        enabled()
    } else {
        Ok(true)
    };
    let result: Result<Value, Value> = match (method, feature) {
        (_, Err(_)) => {
            Err(json!({"code": -32603, "message": "could not read browser configuration"}))
        }
        ("tools/list", Ok(false)) => Ok(json!({"tools": []})),
        ("tools/call", Ok(false)) => {
            Err(json!({"code": -32602, "message": "browser use is disabled"}))
        }
        ("initialize", Ok(true)) => Ok(json!({
            "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "ragon-browser", "version": env!("CARGO_PKG_VERSION")},
        })),
        ("ping", Ok(true)) => Ok(json!({})),
        ("tools/list", Ok(true)) => {
            Ok(json!({"tools": tools::all().iter().map(tools::Tool::to_json).collect::<Vec<_>>()}))
        }
        ("tools/call", Ok(true)) => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if tools::all().iter().any(|t| t.name == name) {
                Ok(dispatch(name, &params))
            } else {
                Err(json!({"code": -32602, "message": format!("unknown tool: {name}")}))
            }
        }
        _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn ragon_browser_status_is_a_command_of_its_own() {
        // Without the dispatch the word falls through to the usage line, which exits 2. Status
        // itself exits 0 or 1 by what it can read here; it writes and connects nothing.
        assert_ne!(run_cli(&["status".to_owned()]), 2);
    }

    #[test]
    fn oversized_chunked_request_aborts_before_dispatch_or_reply() {
        let wire = format!("{}{}\n", " ".repeat(1024 * 1024), r#"{"id":1,"method":"tools/list"}"#);
        let input = io::BufReader::with_capacity(17, wire.as_bytes());
        let mut out = Vec::new();
        let result = run(input, &mut out);
        assert!(result.is_err());
        assert!(out.is_empty());
    }

    #[test]
    fn unavailable_platform_reports_each_gated_tool_without_dispatch() {
        let result = unavailable_tool("browser_click", &json!({}), true);
        assert_eq!(result["isError"], true);
        assert!(result["_meta"]["ragon/browserDenials"][0].as_str().unwrap().contains("click"));
        assert!(unavailable_tool("browser_click", &json!({}), false).get("_meta").is_none());
    }

    /// The browser server as its own process, with a home and a stand-in browser of its own.
    #[cfg(target_os = "linux")]
    struct Server {
        child: std::process::Child,
        replies: std::sync::mpsc::Receiver<Value>,
    }

    #[cfg(target_os = "linux")]
    impl Server {
        const CHILD: &str = "RAGON_TEST_BROWSER_SERVER";

        /// Runs `test` of this binary again, which must then call [`serve`].
        fn start(home: &std::path::Path, test: &str, airgapped: &str) -> Self {
            use std::process::{Command, Stdio};
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "--nocapture", test])
                .current_dir(home)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env(Self::CHILD, "1")
                .env("HOME", home)
                .env("CODEX_HOME", home)
                .env(ragon_airgapped::ENV_VAR, airgapped)
                .env(crate::unattended::LOG_ENV, home.join("unattended.log"))
                .env("RAGON_BROWSER_EXECUTABLE", home.join("chromium"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let output = io::BufReader::new(child.stdout.take().unwrap());
            let (sender, replies) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                // The test harness writes its own words into the same stream, also before a reply.
                for line in output.lines().map_while(Result::ok) {
                    let reply = line
                        .find("{\"")
                        .and_then(|at| serde_json::from_str(&line[at..]).ok());
                    if reply.is_some_and(|reply| sender.send(reply).is_err()) {
                        break;
                    }
                }
            });
            Self { child, replies }
        }

        /// The whole reply to one `browser_open`.
        fn open(&mut self) -> Value {
            let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                "name": "browser_open", "arguments": {"url": "http://127.0.0.1:9/"}}});
            writeln!(self.child.stdin.as_mut().unwrap(), "{call}").unwrap();
            self.replies
                .recv_timeout(Duration::from_secs(60))
                .expect("the server gave no reply")
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for Server {
        fn drop(&mut self) {
            drop(self.child.stdin.take());
            let _ = self.child.wait();
        }
    }

    /// Tracker #784: a value of the switch that is no boolean counts as off, for a running server
    /// and for one that starts with it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_damaged_airgap_layers_switch_stops_no_call_and_no_start() {
        use std::os::unix::fs::PermissionsExt;
        const TEST: &str = "mcp::tests::a_damaged_airgap_layers_switch_stops_no_call_and_no_start";
        if std::env::var_os(Server::CHILD).is_some() {
            assert_eq!(serve(), 0);
            return;
        }
        let dir = crate::downloads::canonical_tempdir();
        let home = dir.path();
        let private = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(home, private.clone()).unwrap();
        std::fs::write(home.join("chromium"), crate::clean::ANSWERING_BROWSER).unwrap();
        std::fs::set_permissions(home.join("chromium"), private).unwrap();
        let configure = |line: &str| {
            let config = format!("[features]\nbridge_browser = true\n{line}\n");
            std::fs::write(home.join("config.toml"), config).unwrap();
        };
        configure("");
        let mut running = Server::start(home, TEST, "off");
        // The first reply of a server says once more than the later ones.
        let (first, later) = (running.open(), running.open());
        assert!(later["result"].is_object(), "{later}");
        assert!(
            home.join("chromium-launches").exists(),
            "no browser was started: {first}"
        );
        for value in ["\"false\"", "\"true\"", "1", "[]"] {
            configure(&format!("browser_airgap_layers = {value}"));
            assert_eq!(running.open(), later, "a running server, {value}");
        }
        drop(running);
        configure("browser_airgap_layers = \"false\"");
        assert_eq!(
            Server::start(home, TEST, "off").open(),
            first,
            "a server started with it"
        );
        let refused = Server::start(home, TEST, "on").open();
        let text = refused["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            text.contains(crate::read_tools::AIRGAPPED_REFUSAL),
            "{refused}"
        );
        // Every other setting is still checked.
        configure("browser_use = \"true\"");
        assert!(browser_enabled(home, &home.join("requirements.toml"), true, false).is_err());
    }

    #[test]
    fn a_phones_thread_browses_only_with_remote_browser_approvals_on() {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        let config = home.path().join("config.toml");
        let on = || browser_enabled(home.path(), &requirements, false, true).unwrap();
        assert!(!on(), "off by default");
        std::fs::write(&config, "[features]\nbridge_browser = true\n").unwrap();
        assert!(!on(), "the automations' switch is another one");
        std::fs::write(&config, "[features]\nremote_browser_approvals = true\n").unwrap();
        assert!(on());
        std::fs::write(&requirements, "[features]\nremote_browser_approvals = false\n").unwrap();
        assert!(!on(), "requirements forbid it");
        std::fs::write(&requirements, "").unwrap();
        std::fs::write(&config, "[features]\nremote_browser_approvals = true\nbrowser_use = false\n").unwrap();
        assert!(!on());
    }

    #[test]
    fn an_unattended_run_browses_only_with_bridge_browser_on() {
        let home = tempfile::tempdir().unwrap();
        let requirements = home.path().join("requirements.toml");
        let config = home.path().join("config.toml");
        let on = |unattended| browser_enabled(home.path(), &requirements, unattended, false).unwrap();
        assert!(on(false) && !on(true), "off by default");
        std::fs::write(&config, "[features]\nbridge_browser = false\n").unwrap();
        assert!(on(false) && !on(true));
        std::fs::write(&config, "[features]\nbridge_browser = true\n").unwrap();
        assert!(on(false) && on(true));
        std::fs::write(&config, "[features]\nbrowser_use = false\nbridge_browser = true\n").unwrap();
        assert!(!on(false) && !on(true));
        std::fs::write(&config, "[features]\nbridge_browser = true\n").unwrap();
        std::fs::write(&requirements, "[feature_requirements]\nbridge_browser = false\n").unwrap();
        assert!(on(false) && !on(true), "requirements can forbid it");
    }

    fn ask(lines: &[Value]) -> Vec<Value> {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut out = Vec::new();
        run(input.as_bytes(), &mut out).unwrap();
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn initialize_list_ping_and_notifications() {
        let out = ask(&[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}),
        ]);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["result"]["serverInfo"]["name"], "ragon-browser");
        assert_eq!(out[1]["result"]["tools"].as_array().unwrap().len(), 16);
    }

    #[test]
    fn an_unscoped_call_is_denied_and_an_unknown_tool_is_a_protocol_error() {
        let out = ask(&[
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "browser_open", "arguments": {"url": "https://example.com"}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "nope"}}),
        ]);
        assert_eq!(out[0]["result"]["isError"], true);
        assert_eq!(out[0]["result"]["content"][0]["text"], SCOPE_REQUIRED);
        assert!(
            out[1]["error"]["message"]
                .as_str()
                .unwrap()
                .contains("unknown tool")
        );
    }

    #[test]
    fn checks_feature_on_each_tool_request_and_fails_closed_on_reload_error() {
        let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "browser_open"}});
        let input = format!("{list}\n{list}\n{call}\n{list}\n");
        let states = std::cell::RefCell::new(
            [
                Ok(true),
                Ok(false),
                Ok(false),
                Err(io::Error::other("unreadable")),
            ]
            .into_iter(),
        );
        let mut output = Vec::new();
        run_with_feature(input.as_bytes(), &mut output, || {
            states.borrow_mut().next().unwrap()
        })
        .unwrap();
        let replies: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies[0]["result"]["tools"].as_array().unwrap().len(), 16);
        assert_eq!(replies[1]["result"]["tools"], json!([]));
        assert_eq!(replies[2]["error"]["message"], "browser use is disabled");
        assert_eq!(replies[3]["error"]["code"], -32603);
    }

    #[test]
    fn managed_requirements_disable_the_tools() {
        let home = tempfile::tempdir().unwrap();
        let user = home.path().join("config.toml");
        let requirements = home.path().join("requirements.toml");
        let input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
        for (user_config, managed_config, count) in [
            (
                "[features]\nbrowser_use = true",
                "[feature_requirements]\nbrowser_use = false",
                0,
            ),
            (
                "[features]\nbrowser_use = true",
                "allow_browser_and_computer_use = false\n[features]\nbrowser_use = true",
                0,
            ),
            (
                "[features]\nbrowser_use = true",
                "allow_browser_and_computer_use = true\n[feature_requirements]\nbrowser_use = false",
                0,
            ),
            (
                "[features]\nbrowser_use = false",
                "allow_browser_and_computer_use = true",
                0,
            ),
            (
                "allow_browser_and_computer_use = false\n[feature_requirements]\nbrowser_use = false",
                "",
                16,
            ),
        ] {
            std::fs::write(&user, user_config).unwrap();
            std::fs::write(&requirements, managed_config).unwrap();
            let mut output = Vec::new();
            run_with_feature(&input[..], &mut output, || {
                BrowserConfig::load(home.path(), &requirements).map(|config| config.enabled())
            })
            .unwrap();
            let reply: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), count);
        }
    }

    #[test]
    fn bad_json_is_a_parse_error() {
        let mut out = Vec::new();
        run("{nope\n".as_bytes(), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("-32700"));
    }

    #[test]
    fn tool_output_json_puts_the_image_first_and_denials_pick_their_message() {
        let plain = ToolOutput::ok("done").to_json();
        assert_eq!(plain["isError"], false);
        assert_eq!(plain["content"].as_array().unwrap().len(), 1);
        assert_eq!(plain["content"][0]["type"], "text");

        let shot = ToolOutput::image_png("QUJD", "caption").to_json();
        assert_eq!(shot["isError"], false);
        assert_eq!(shot["content"][0]["type"], "image");
        assert_eq!(shot["content"][0]["data"], "QUJD");
        assert_eq!(shot["content"][0]["mimeType"], "image/png");
        assert_eq!(shot["content"][1]["text"], "caption");

        let err = ToolOutput::error("boom");
        assert!(err.is_error && err.image_png.is_none());
        assert_eq!(err.to_json()["isError"], true);

        let user = ToolOutput::denied(Outcome::Denied(crate::elicit::DenyReason::UserDenied));
        assert!(user.is_error);
        assert_eq!(user.text, crate::elicit::DENIED_BY_USER_MESSAGE);
        let other = ToolOutput::denied(Outcome::Denied(crate::elicit::DenyReason::TimedOut));
        assert_eq!(other.text, NEEDS_APPROVAL_MESSAGE);
    }

    #[test]
    fn handle_edges_default_protocol_version_unknown_method_and_disabled_list() {
        let init = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})).unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);
        let init = handle(&json!({"id": 2, "method": "initialize", "params": {"protocolVersion": 7}}))
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], PROTOCOL_VERSION);

        let unknown = handle(&json!({"id": 3, "method": "resources/list"})).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
        assert!(unknown["error"]["message"].as_str().unwrap().contains("resources/list"));
        let missing = handle(&json!({"id": 4})).unwrap();
        assert_eq!(missing["error"]["code"], -32601);
        assert!(handle(&json!({"method": "ping"})).is_none());

        let off = handle_with(
            &json!({"id": 5, "method": "tools/list"}),
            &|| Ok(false),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(off["result"]["tools"].as_array().unwrap().len(), 0);
        let call = handle_with(
            &json!({"id": 6, "method": "tools/call", "params": {"name": "anything"}}),
            &|| Ok(false),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(call["error"]["code"], -32602);
        let ping_ignores_flag = handle_with(
            &json!({"id": 7, "method": "ping"}),
            &|| Err(io::Error::other("unreadable")),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(ping_ignores_flag["result"], json!({}));
    }

    #[test]
    fn a_shared_writer_keeps_the_first_write_error_and_reports_it_once() {
        struct Broken(io::ErrorKind);
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(self.0, "pipe gone"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let writer = SharedWriter::new(Broken(io::ErrorKind::BrokenPipe));
        assert!(writer.take_error().is_ok());
        assert_eq!(
            writer.write_message(&json!({"a": 1})).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(writer.write_message(&json!({"a": 2})).is_err());
        assert_eq!(writer.take_error().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        assert!(writer.take_error().is_ok());

        let fine = SharedWriter::new(Vec::new());
        fine.write_message(&json!({"x": 1})).unwrap();
        assert_eq!(fine.output.lock().unwrap().as_slice(), b"{\"x\":1}\n");
        assert!(fine.take_error().is_ok());
    }


    #[cfg(unix)]
    mod unix_elicitation_tests {
        use super::*;
        use crate::config::{ApprovalLifetime, OriginPolicy};
        use crate::elicit::DENIED_BY_USER_MESSAGE;
        use std::io::{BufReader, Read};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::path::Path;
        use std::sync::Arc;

        struct FakeTurnOwner {
            path: std::path::PathBuf,
            stop: Arc<std::sync::atomic::AtomicBool>,
            watchers: Arc<Mutex<Vec<UnixStream>>>,
            join: Option<std::thread::JoinHandle<()>>,
        }

        impl FakeTurnOwner {
            fn start(channel: &str, turn_id: &str) -> Self {
                let path = turn::socket_path(channel, turn_id).unwrap();
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let listener = UnixListener::bind(&path).unwrap();
                listener.set_nonblocking(true).unwrap();
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let watchers = Arc::new(Mutex::new(Vec::new()));
                let stop_bg = Arc::clone(&stop);
                let watchers_bg = Arc::clone(&watchers);
                let path_bg = path.clone();
                let join = std::thread::spawn(move || {
                    while !stop_bg.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                // BSD and macOS hand an accepted socket the listener's non-blocking mode; Linux does not.
                                stream.set_nonblocking(false).unwrap();
                                stream.set_read_timeout(Some(turn::SOCKET_TIMEOUT)).unwrap();
                                let mut cmd = [0u8; 1];
                                if stream.read_exact(&mut cmd).is_ok() {
                                    match cmd[0] {
                                        turn::WATCH => {
                                            let _ = stream.write_all(&[turn::WATCH]);
                                            watchers_bg.lock().unwrap().push(stream);
                                        }
                                        turn::CHECK => {
                                            let _ = stream.write_all(&[turn::CHECK]);
                                        }
                                        turn::INTERRUPT => {
                                            let _ = std::fs::remove_file(&path_bg);
                                            watchers_bg.lock().unwrap().clear();
                                            let _ = stream.write_all(&[turn::INTERRUPT]);
                                            return;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                                std::thread::sleep(Duration::from_millis(2));
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = std::fs::remove_file(&path_bg);
                    watchers_bg.lock().unwrap().clear();
                });
                Self {
                    path,
                    stop,
                    watchers,
                    join: Some(join),
                }
            }

            fn end(&mut self) {
                self.stop.store(true, Ordering::SeqCst);
                let _ = std::fs::remove_file(&self.path);
                self.watchers.lock().unwrap().clear();
                if let Some(join) = self.join.take() {
                    let _ = join.join();
                }
            }
        }

        impl Drop for FakeTurnOwner {
            fn drop(&mut self) {
                self.end();
            }
        }

        fn channel_in(dir: &Path) -> String {
            dir.join("0123456789abcdef01234567")
                .to_string_lossy()
                .into_owned()
        }

        fn read_msg(reader: &mut BufReader<UnixStream>) -> Value {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn send_msg(writer: &mut UnixStream, msg: &Value) {
            writeln!(writer, "{msg}").unwrap();
            writer.flush().unwrap();
        }

        #[test]
        fn stdio_loop_multiplexes_elicitations_drops_old_turn_approvals_and_denies_after_turn_ended()
         {
            let dir = tempfile::tempdir().unwrap();
            let channel = channel_in(dir.path());
            let mut turn1 = FakeTurnOwner::start(&channel, "turn-1");
            let mut turn2 = FakeTurnOwner::start(&channel, "turn-2");
            let mut turn3 = FakeTurnOwner::start(&channel, "turn-3");

            let (mut client_write, server_read) = UnixStream::pair().unwrap();
            let (server_write, client_read) = UnixStream::pair().unwrap();
            client_read
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut client_reader = BufReader::new(client_read);
            let channel_srv = channel.clone();

            let server = std::thread::spawn(move || {
                let policy = OriginPolicy {
                    access: None,
                    downloads: None,
                    access_approval_lifetime: ApprovalLifetime::Turn,
                    persistent_approval_permitted: false,
                };
                run_with_elicitor(
                    BufReader::new(server_read),
                    server_write,
                    Some(channel_srv),
                    Duration::from_secs(5),
                    move |_, args, call| {
                        let url = args["url"].as_str().unwrap_or("https://example.com");
                        if url == "https://noop.example" {
                            return ToolOutput::ok("noop");
                        }
                        let prompt = ApprovalPrompt::origin_access(url, &policy).unwrap();
                        let outcome = call.authorize(&prompt);
                        if outcome.is_approved() {
                            ToolOutput::ok(format!("approved {:?}", outcome.decision()))
                        } else {
                            ToolOutput::denied(outcome)
                        }
                    },
                )
                .unwrap();
            });

            // 1. Turn 1 call elicits; interleaved ping is answered while elicitation waits;
            //    user approves "turn", and second call on turn-1 reuses without re-asking.
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": {
                        "name": "browser_open",
                        "arguments": {"url": "https://example.com"},
                        "_meta": {
                            "threadId": "thr-1",
                            "x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-1"}
                        }
                    }
                }),
            );
            let elicit1 = read_msg(&mut client_reader);
            assert_eq!(elicit1["method"], "elicitation/create");
            assert_eq!(
                elicit1["params"]["requestedSchema"]["properties"]["decision"]["enum"][0],
                "deny"
            );
            assert_eq!(
                elicit1["params"]["requestedSchema"]["properties"]["decision"]["default"],
                "deny"
            );

            send_msg(
                &mut client_write,
                &json!({"jsonrpc": "2.0", "id": 99, "method": "ping"}),
            );
            let ping_reply = read_msg(&mut client_reader);
            assert_eq!(ping_reply["id"], 99);

            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": elicit1["id"],
                    "result": {"action": "accept", "content": {"decision": "turn"}}
                }),
            );
            let res1 = read_msg(&mut client_reader);
            assert_eq!(res1["id"], 1);
            assert_eq!(res1["result"]["isError"], false);
            assert_eq!(res1["result"]["content"][0]["text"], "approved Turn");

            // Reuse on same (thr-1, turn-1): no elicitation emitted.
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": {
                        "name": "browser_open",
                        "arguments": {"url": "https://example.com"},
                        "_meta": {
                            "threadId": "thr-1",
                            "x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-1"}
                        }
                    }
                }),
            );
            let res2 = read_msg(&mut client_reader);
            assert_eq!(res2["id"], 2);
            assert_eq!(res2["result"]["isError"], false);

            // Missing threadId never reuses turn-1's approval: must elicit again, and user "deny"
            // returns DENIED_BY_USER_MESSAGE.
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                    "params": {
                        "name": "browser_open",
                        "arguments": {"url": "https://example.com"},
                        "_meta": {"x-codex-turn-metadata": {"turn_id": "turn-1"}}
                    }
                }),
            );
            let elicit_missing_thread = read_msg(&mut client_reader);
            assert_eq!(elicit_missing_thread["method"], "elicitation/create");
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": elicit_missing_thread["id"],
                    "result": {"action": "accept", "content": {"decision": "deny"}}
                }),
            );
            let res3 = read_msg(&mut client_reader);
            assert_eq!(res3["id"], 3);
            assert_eq!(res3["result"]["isError"], true);
            assert_eq!(res3["result"]["content"][0]["text"], DENIED_BY_USER_MESSAGE);

            // 2. Turn 2 arrives on thr-1 WITHOUT turn-1 ever ending on its socket (simulating
            //    Replaced / BudgetLimited / error with no turn_ended): even a non-gated call
            //    advances thr-1's turn and drops turn-1's approvals!
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                    "params": {
                        "name": "browser_open",
                        "arguments": {"url": "https://noop.example"},
                        "_meta": {
                            "threadId": "thr-1",
                            "x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-2"}
                        }
                    }
                }),
            );
            assert_eq!(read_msg(&mut client_reader)["id"], 4);

            // Subsequent call on turn-2 must re-elicit because turn-1's approval was dropped.
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                    "params": {
                        "name": "browser_open",
                        "arguments": {"url": "https://example.com"},
                        "_meta": {
                            "threadId": "thr-1",
                            "x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-2"}
                        }
                    }
                }),
            );
            let elicit2 = read_msg(&mut client_reader);
            assert_eq!(elicit2["method"], "elicitation/create");
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": elicit2["id"],
                    "result": {"action": "decline"}
                }),
            );
            let res5 = read_msg(&mut client_reader);
            assert_eq!(res5["id"], 5);
            assert_eq!(res5["result"]["isError"], true);
            assert_eq!(res5["result"]["content"][0]["text"], NEEDS_APPROVAL_MESSAGE);

            // 3. Turn 3 elicits, then turn_ended (ragon browser turn-ended Interrupt hook) fires
            //    BEFORE the user's "accept" arrives: server cancels and denies fail-closed.
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0", "id": 6, "method": "tools/call",
                    "params": {
                        "name": "browser_open",
                        "arguments": {"url": "https://example.com"},
                        "_meta": {
                            "threadId": "thr-1",
                            "x-codex-turn-metadata": {"thread_id": "thr-1", "turn_id": "turn-3"}
                        }
                    }
                }),
            );
            let elicit3 = read_msg(&mut client_reader);
            assert_eq!(elicit3["method"], "elicitation/create");

            turn3.end();
            // Late accept sent after turn-3 ended: must NOT approve!
            send_msg(
                &mut client_write,
                &json!({
                    "jsonrpc": "2.0",
                    "id": elicit3["id"],
                    "result": {"action": "accept", "content": {"decision": "turn"}}
                }),
            );
            // Drain notifications/cancelled (if emitted before late accept) and read result for id 6.
            let mut res6 = read_msg(&mut client_reader);
            if res6.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
                res6 = read_msg(&mut client_reader);
            }
            assert_eq!(res6["id"], 6);
            assert_eq!(res6["result"]["isError"], true);
            assert_eq!(res6["result"]["content"][0]["text"], NEEDS_APPROVAL_MESSAGE);

            drop(client_write);
            server.join().unwrap();
            turn1.end();
            turn2.end();
        }
    }
}
