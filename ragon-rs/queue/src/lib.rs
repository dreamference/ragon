//! The user's place in the primary's queue (specs/DREAMFERENCE_FRONTDOOR.md R28, OP18).
//!
//! While all seats of the cluster are taken, the primary holds a model request without a byte of an
//! answer. Codex's core gives the wait to [`shown`] (patch 0059), which asks the primary's
//! `/ragon/v1/queue` for the place of this session's request and tells it as Codex tells its own
//! retries: a stream error that ends nothing. The terminal shows that as the status line. The
//! app-server passes it on as an `error` with `willRetry`, marked "serverOverloaded", which no retry
//! of Codex is: Desktop, web and the IDE show it at the turn (desktop/ui/src/store.ts).
//!
//! The answer never waits for a question about the place, and no fault of one reaches the turn. A
//! primary without nodes, or an older one, has no queue: it is asked once per slow request.
//!
//! A primary on another machine may also go off in the middle of a turn (R47). Then [`shown`] tells
//! that the session waits for it, by the same way, and gives Codex the failed connection only when the
//! primary accepts one again: Codex's own retry then goes on. On a single machine nothing changes.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::time::Instant;

use async_channel::Sender;
use codex_api::ApiError;
use codex_api::Provider;
use codex_api::ReqwestTransport;
use codex_api::ResponsesOptions;
use codex_api::SharedAuthProvider;
use codex_api::TransportError;
use codex_api::build_session_headers;
use codex_http_client::HttpTransport;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::StreamErrorEvent;
use http::HeaderMap;
use http::Method;

const PATH: &str = "ragon/v1/queue";
/// How long a request waits before the first question: most have begun their answer by then.
const FIRST: Duration = Duration::from_millis(1500);
const EVERY: Duration = Duration::from_secs(2);
/// The longest wait for the primary to tell the place.
const LIMIT: Duration = Duration::from_secs(5);
/// What the terminal shows while a turn runs.
const WORKING: &str = "Working";

/// Why a session waits for a primary that accepts no connection.
pub const AWAY: &str = "which does not answer";

static GATE: Mutex<Option<String>> = Mutex::new(None);
/// The primary's name, when it is another machine.
static ELSEWHERE: Mutex<Option<String>> = Mutex::new(None);

type Placement = Arc<Mutex<Option<Instant>>>;

static PLACEMENT: LazyLock<Mutex<HashMap<String, Placement>>> = LazyLock::new(Mutex::default);

/// Only a fresh positive reply during the current request's wait counts as queue time.
pub fn is_waiting(thread: &str, now: Instant) -> bool {
    let places = PLACEMENT.lock().unwrap_or_else(PoisonError::into_inner);
    places.get(thread).is_some_and(|place| {
        place.lock().unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|confirmed| now.saturating_duration_since(confirmed) <= EVERY + LIMIT)
    })
}

struct QueueWatch<'a> {
    thread: &'a str,
    place: Placement,
}

impl<'a> QueueWatch<'a> {
    fn new(thread: &'a str) -> Self {
        let place = Placement::default();
        PLACEMENT.lock().unwrap_or_else(PoisonError::into_inner)
            .insert(thread.to_string(), place.clone());
        Self { thread, place }
    }

    fn informed(&self, waits: bool) {
        *self.place.lock().unwrap_or_else(PoisonError::into_inner) = waits.then(Instant::now);
    }
}

impl Drop for QueueWatch<'_> {
    fn drop(&mut self) {
        let mut places = PLACEMENT.lock().unwrap_or_else(PoisonError::into_inner);
        if places.get(self.thread).is_some_and(|place| Arc::ptr_eq(place, &self.place)) {
            places.remove(self.thread);
        }
    }
}

/// The one sentence of a session that waits for its primary, at its start (ragon-rs/src/node.rs) and
/// in a turn. The start-up screen knows it by its first words (desktop/ui/src/nodechoice.ts).
pub fn waiting(primary: &str, why: &str) -> String {
    format!("⏳ Waiting for the primary ({primary}), {why}; Ragon goes on by itself when it is back.")
}

/// The launcher names the primary this process talks to: no other model server is ever asked.
pub fn set_gate(gate: &str) {
    *GATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(gate.trim_end_matches('/').to_string());
}

/// The launcher names the primary for people, or None when it is this machine.
pub fn set_elsewhere(name: Option<String>) {
    *ELSEWHERE.lock().unwrap_or_else(PoisonError::into_inner) = name;
}

/// Where to ask, when `base_url` is the primary's.
fn queue_url(gate: Option<&str>, base_url: &str) -> Option<String> {
    let gate = gate?;
    (base_url.trim_end_matches('/').strip_suffix("/v1")? == gate).then(|| format!("{gate}/{PATH}"))
}

/// What a failed question says: None when the primary has no queue for this user, empty when it could
/// not tell now, as while it restarts (a 503). Only the first ends the questions.
fn no_answer(error: &TransportError) -> Option<Vec<u8>> {
    match error {
        TransportError::Http { status, .. } if matches!(status.as_u16(), 401 | 403 | 404) => None,
        _ => Some(Vec::new()),
    }
}

/// The line for the primary's answer; None when the request does not wait.
fn line(answer: &[u8]) -> Option<String> {
    let place = serde_json::from_slice::<serde_json::Value>(answer).ok()?.get("position")?.as_u64()?;
    Some(format!("You are number {place} in the queue"))
}

/// Who to ask about one model request, and who to tell.
pub struct Asking {
    url: String,
    transport: ReqwestTransport,
    provider: Provider,
    auth: SharedAuthProvider,
    session: HeaderMap,
    recipient: Option<(Sender<Event>, String)>,
    thread: String,
    /// The primary's name, when it is another machine: the turn waits while it is off.
    elsewhere: Option<String>,
    /// `ragon exec` has no status line: there each stream error is a line of its output. It tells one
    /// line for a primary that is off, and no place.
    exec: bool,
}

impl Asking {
    /// For the request that `options` describes; None when there is nothing to tell.
    pub fn of(
        (transport, provider, auth): (&ReqwestTransport, &Provider, &SharedAuthProvider),
        options: &ResponsesOptions,
        events: Option<&Sender<Event>>,
        turn: Option<&str>,
    ) -> Option<Self> {
        let exec = matches!(options.session_source, Some(SessionSource::Exec));
        let elsewhere = ELSEWHERE.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let recipient = events.zip(turn).map(|(events, turn)| (events.clone(), turn.to_string()));
        if !exec && recipient.is_none() {
            return None;
        }
        let url = queue_url(GATE.lock().unwrap_or_else(PoisonError::into_inner).as_deref(), &provider.base_url)?;
        Some(Self {
            url,
            transport: transport.clone(),
            provider: provider.clone(),
            auth: auth.clone(),
            session: build_session_headers(options.session_id.clone(), options.thread_id.clone()),
            recipient,
            thread: options.thread_id.clone()?,
            elsewhere,
            exec,
        })
    }

    /// The primary's answer to the question; None when it could not be written.
    async fn question(&self) -> Option<Result<Vec<u8>, TransportError>> {
        let mut request = self.provider.build_request(Method::GET, "");
        request.url.clone_from(&self.url);
        request.headers.extend(self.session.clone());
        let request = self.auth.apply_auth(request).await.ok()?;
        Some(self.transport.execute(request).await.map(|answer| answer.body.to_vec()))
    }

    /// The primary's answer; None when it has no queue, empty when it could not be asked now.
    async fn ask(&self) -> Option<Vec<u8>> {
        match self.question().await {
            Some(Ok(answer)) => Some(answer),
            Some(Err(error)) => no_answer(&error),
            None => Some(Vec::new()),
        }
    }

    /// Whether the primary accepts a connection again: any answer says so, an error page too.
    async fn is_back(&self) -> bool {
        !matches!(self.question().await, Some(Err(TransportError::Connection(_) | TransportError::Timeout)))
    }

    fn tell(&self, message: String, waits: bool) {
        let Some((events, turn)) = &self.recipient else { return };
        let told = StreamErrorEvent {
            message,
            codex_error_info: waits.then_some(CodexErrorInfo::ServerOverloaded),
            additional_details: None,
        };
        let _ = events.try_send(Event { id: turn.clone(), msg: EventMsg::StreamError(told) });
    }
}

/// Waits for `answer`, the first word of a model request's answer, and meanwhile tells the place. An
/// answer that failed because a primary on another machine is off is given when that is back.
///
/// The request's future is large and is awaited deep in Codex's turn: on the heap it adds nothing to the
/// stack there (Codex's own guardian test runs in 4 MiB).
pub fn shown<T>(asking: Option<Asking>, answer: impl Future<Output = Result<T, ApiError>>) -> impl Future<Output = Result<T, ApiError>> {
    shown_boxed(asking, Box::pin(answer))
}

async fn shown_boxed<T>(asking: Option<Asking>, answer: Pin<Box<impl Future<Output = Result<T, ApiError>>>>) -> Result<T, ApiError> {
    let Some(asking) = asking else { return answer.await };
    let answer = {
        let queue = QueueWatch::new(&asking.thread);
        watched(answer, || asking.ask(), |message, waits| {
            queue.informed(waits);
            if !asking.exec {
                asking.tell(message, waits);
            }
        }).await
    };
    if let (Err(ApiError::Transport(TransportError::Connection(_))), Some(primary)) = (&answer, &asking.elsewhere) {
        until_back(&waiting(primary, AWAY), asking.exec, || asking.is_back(), |message| asking.tell(message, true)).await;
    }
    answer
}

/// Returns when the primary `is_back`; meanwhile tells `sentence`, `once` or at each look (a window
/// that opens meanwhile shows it too).
async fn until_back<B: Future<Output = bool>>(sentence: &str, once: bool, is_back: impl Fn() -> B, tell: impl Fn(String)) {
    let mut told = false;
    while !tokio::time::timeout(LIMIT, is_back()).await.unwrap_or(false) {
        if !(once && told) {
            tell(sentence.to_string());
            told = true;
        }
        tokio::time::sleep(EVERY).await;
    }
}

async fn watched<T, A: Future<Output = Option<Vec<u8>>>>(
    answer: impl Future<Output = T>,
    ask: impl Fn() -> A,
    tell: impl Fn(String, bool),
) -> T {
    let waits = AtomicBool::new(false);
    let works = || {
        if waits.swap(false, Ordering::Relaxed) {
            tell(WORKING.to_string(), false);
        }
    };
    let asked = async {
        tokio::time::sleep(FIRST).await;
        loop {
            match tokio::time::timeout(LIMIT, ask()).await {
                Ok(None) => break,
                // Told each time: a window that opens meanwhile shows it too.
                Ok(Some(said)) if !said.is_empty() => match line(&said) {
                    Some(line) => {
                        waits.store(true, Ordering::Relaxed);
                        tell(line, true);
                    }
                    None => works(),
                },
                _ => {} // no news: what was told stands
            }
            tokio::time::sleep(EVERY).await;
        }
        works();
        std::future::pending::<()>().await;
    };
    tokio::pin!(answer);
    let answer = tokio::select! {
        biased;
        answer = &mut answer => answer,
        () = asked => unreachable!("it never ends"),
    };
    works();
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(place: &str) -> Option<Vec<u8>> {
        Some(format!("{{\"position\": {place}}}").into_bytes())
    }

    /// What is told during an answer that begins after `seconds`, when the primary says these in turn.
    async fn told(seconds: u64, says: Vec<Option<Vec<u8>>>) -> (Vec<(String, bool)>, usize) {
        let (told, asked) = (Mutex::new(Vec::new()), Mutex::new(0));
        let ask = || {
            let mut asked = asked.lock().unwrap();
            *asked += 1;
            let said = says.get(*asked - 1).cloned().unwrap_or_else(|| place("null"));
            async move { said }
        };
        let answer = async {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
            "the answer"
        };
        let got = watched(answer, ask, |message, waits| told.lock().unwrap().push((message, waits))).await;
        assert_eq!(got, "the answer");
        (told.into_inner().unwrap(), asked.into_inner().unwrap())
    }

    fn number(place: u32) -> (String, bool) {
        (format!("You are number {place} in the queue"), true)
    }

    #[tokio::test(start_paused = true)]
    async fn only_fresh_placement_of_the_current_thread_request_counts() {
        let first = QueueWatch::new("thread");
        first.informed(true);
        assert!(is_waiting("thread", Instant::now()));
        assert!(!is_waiting("other", Instant::now()));
        tokio::time::advance(EVERY + LIMIT + Duration::from_secs(1)).await;
        assert!(!is_waiting("thread", Instant::now()));

        let next = QueueWatch::new("thread");
        first.informed(true);
        assert!(!is_waiting("thread", Instant::now()));
        next.informed(true);
        drop(first);
        assert!(is_waiting("thread", Instant::now()));
        drop(next);
        assert!(!is_waiting("thread", Instant::now()));
    }

    #[test]
    fn a_large_request_is_not_carried_by_the_future_that_waits_for_it() {
        let request = async {
            let body = [0u8; 65536];
            tokio::task::yield_now().await;
            Ok(body.len())
        };
        assert!(size_of_val(&request) >= 65536);
        let waiting = shown(None, request);
        assert!(size_of_val(&waiting) < 8192, "{} bytes", size_of_val(&waiting));
    }

    #[tokio::test(start_paused = true)]
    async fn the_place_is_told_as_it_goes_down_and_ends_with_the_seat() {
        let (told, _) = told(20, vec![place("2"), place("1"), Some(Vec::new()), place("null")]).await;
        assert_eq!(told, vec![number(2), number(1), (WORKING.to_string(), false)]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_place_ends_with_the_answer_too() {
        let (told, _) = told(2, vec![place("1")]).await;
        assert_eq!(told, vec![number(1), (WORKING.to_string(), false)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_quick_answer_and_one_without_a_queue_tell_nothing() {
        assert_eq!(told(1, vec![place("1")]).await, (vec![], 0));
        assert_eq!(told(60, vec![None, place("1")]).await, (vec![], 1));
        assert_eq!(told(4, vec![]).await.0, vec![]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_primary_that_does_not_reply_delays_no_answer() {
        let began = tokio::time::Instant::now();
        let ask = || std::future::pending::<Option<Vec<u8>>>();
        watched(tokio::time::sleep(Duration::from_secs(3)), ask, |_, _| panic!("nothing is known")).await;
        assert_eq!(began.elapsed().as_secs(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_fault_of_the_primary_does_not_end_the_questions() {
        let http = |status: u16| {
            let status = http::StatusCode::from_u16(status).unwrap();
            no_answer(&TransportError::Http { status, url: None, headers: None, body: None, retry_after: None })
        };
        for passing in [429, 500, 502, 503, 504] {
            let (told, _) = told(12, vec![place("2"), http(passing), place("1")]).await;
            assert_eq!(told[..2], [number(2), number(1)], "after a {passing}");
        }
        for no_queue in [401, 403, 404] {
            assert_eq!(told(60, vec![http(no_queue), place("1")]).await, (vec![], 1), "after a {no_queue}");
        }
        assert_eq!(no_answer(&TransportError::Timeout), Some(Vec::new()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_primary_that_is_off_is_waited_for_and_told() {
        // Silent (a machine that is off), refused, refused, back.
        for (once, times) in [(false, 3), (true, 1)] {
            let (told, looks) = (Mutex::new(Vec::new()), Mutex::new(0));
            let is_back = || {
                let mut looks = looks.lock().unwrap();
                *looks += 1;
                let look = *looks;
                async move {
                    if look == 1 {
                        std::future::pending::<()>().await;
                    }
                    look == 4
                }
            };
            until_back(&waiting("spark-1", AWAY), once, is_back, |message| told.lock().unwrap().push(message)).await;
            let sentence = "⏳ Waiting for the primary (spark-1), which does not answer; Ragon goes on by itself when it is back.";
            assert_eq!(told.into_inner().unwrap(), vec![sentence; times]);
            assert_eq!(*looks.lock().unwrap(), 4);
        }
        // Back before the first look: the turn goes on and nothing is said.
        until_back("", false, || async { true }, |_| panic!("it is back")).await;
    }

    #[test]
    fn only_the_primary_is_asked() {
        let gate = Some("https://ragon.local");
        assert_eq!(queue_url(gate, "https://ragon.local/v1").as_deref(), Some("https://ragon.local/ragon/v1/queue"));
        assert_eq!(queue_url(gate, "https://models.example/v1"), None);
        assert_eq!(queue_url(gate, "https://ragon.local.example/v1"), None);
        assert_eq!(queue_url(None, "https://ragon.local/v1"), None);
    }

    #[test]
    fn an_answer_without_a_place_is_no_line() {
        assert_eq!(line(br#"{"position": 3}"#).as_deref(), Some("You are number 3 in the queue"));
        for other in [&br#"{"position": null}"#[..], b"{}", b"<html>", br#"{"position": "3"}"#] {
            assert_eq!(line(other), None);
        }
    }
}
