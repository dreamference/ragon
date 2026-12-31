//! One cancellable HTTP request. Dropping its response closes the stream, including
//! when the pair is waiting for its next token and has no bytes to send.
use crate::client::{self, Endpoint};
use crate::hook::Env;
use crate::schema::{self, Answer};
use serde_json::{Value, json};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};

pub const NO_ANSWER: &str = "the advisor did not answer";
pub(crate) const PROMPT: &str = "You advise a coding model on the user's task. Write your actionable advice on the first line as plain text. On the next line write a single JSON object with verdict (accept, revise or unsure), findings (an array of objects with file, line and text), and an empty next_step string. Refer only to the user's task and files in the diff. At most 700 tokens.";

/// The two-line form asked for again. No longer than `packet::SHORT_RETRY`, whose room a short packet keeps.
const RETRY: &str = "\n\nAdvice line, then the JSON line.";
const _: () = assert!(RETRY.len() <= crate::packet::SHORT_RETRY.len());
/// How often a skip, and words that could not be shown yet, are looked at.
const TICK: Duration = Duration::from_millis(25);

#[derive(Debug)]
pub(crate) enum Error {
    Busy,
    IncompleteReasoning,
    Cancelled,
    Failed,
    Unavailable(String),
    /// The pair completed its answer, but it does not have the asked form.
    Invalid { why: String, content: String },
    Timeout,
}

fn cancelled(env: &Env) -> bool {
    env.skip_pressed()
}

/// The words on their way to the display. They only pass through a channel here: the reader of the
/// answer never waits for a terminal or for the preview's locks.
struct Words {
    out: Sender<String>,
    sent: bool,
    again: bool,
}

impl Words {
    fn send(&mut self, text: String) -> Result<(), Error> {
        // A second answer starts on its own line; no other text has a line break.
        let text = if std::mem::take(&mut self.again) && self.sent { format!("\n{text}") } else { text };
        self.sent = true;
        self.out.send(text).map_err(|_| Error::Cancelled)
    }
}

struct AnswerStream {
    content: String,
}

impl AnswerStream {
    fn push(&mut self, data: &str, words: &mut Words) -> Result<(), Error> {
        let value: Value = serde_json::from_str(data).map_err(|_| Error::Failed)?;
        if client::incomplete_reasoning(&value) {
            return Err(Error::IncompleteReasoning);
        }
        let delta = value["choices"][0]["delta"]
            .as_object()
            .ok_or(Error::Failed)?;
        let Some(piece) = delta.get("content").filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let piece = piece.as_str().ok_or(Error::Failed)?;
        if self.content.len() + piece.len() > schema::MAX_ANSWER_CHARS * 4 {
            return Err(Error::Failed);
        }
        let previous_len = self.content.len();
        self.content.push_str(piece);
        let content = self.content.trim_start();
        let start = self.content.len() - content.len();
        let line = content.split('\n').next().unwrap_or_default();
        if let Some(added) = line.get(previous_len.saturating_sub(start)..) {
            let text: String = added.chars().filter(|ch| !ch.is_control()).collect();
            if !text.is_empty() {
                words.send(text)?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Answer, Error> {
        match self.parse() {
            Ok(answer) => Ok(answer),
            Err(why) => Err(Error::Invalid { why, content: self.content }),
        }
    }

    fn parse(&self) -> Result<Answer, String> {
        let (advice, metadata) = self.content.trim_start().split_once('\n').ok_or("no JSON line")?;
        if self.content.chars().count() > schema::MAX_ANSWER_CHARS {
            return Err("answer longer than 700 tokens".into());
        }
        let mut answer = schema::parse(metadata.trim())?;
        answer.next_step = advice.trim().to_owned();
        Ok(answer)
    }
}

async fn unavailable(mut response: reqwest::Response) -> Error {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= client::MAX_REPLY_BYTES as usize - body.len() => {
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            _ => return Error::Unavailable("status 503".into()),
        }
    }
    if client::incomplete_reasoning_body(&body) {
        Error::IncompleteReasoning
    } else {
        Error::Unavailable(client::unavailable_reason(&body))
    }
}

async fn read(
    client: &reqwest::Client,
    url: &str,
    body: &str,
    ep: &Endpoint,
    consult: Option<&str>,
    words: &mut Words,
) -> Result<Answer, Error> {
    let mut request = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .body(body.to_owned());
    if let Some(token) = &ep.token {
        request = request.bearer_auth(token);
    }
    if let Some(id) = consult {
        request = request.header(crate::client::CONSULT_HEADER, id);
    }
    let mut response = request.send().await.map_err(|_| Error::Failed)?;
    match response.status().as_u16() {
        429 => return Err(Error::Busy),
        503 => return Err(unavailable(response).await),
        200 => {}
        _ => return Err(Error::Failed),
    }
    if response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        != Some("text/event-stream")
    {
        return Err(Error::Failed);
    }
    let mut line = Vec::new();
    let mut answer = AnswerStream {
        content: String::new(),
    };
    let mut event = String::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Failed)? {
        for &byte in chunk.iter() {
            if byte != b'\n' {
                if line.len() >= 65536 {
                    return Err(Error::Failed);
                }
                line.push(byte);
                continue;
            }
            let field = std::str::from_utf8(&line)
                .map_err(|_| Error::Failed)?
                .trim_end_matches('\r');
            if field.is_empty() && !event.is_empty() {
                if event == "[DONE]" {
                    return answer.finish();
                }
                answer.push(&event, words)?;
                event.clear();
            } else if let Some(data) = field.strip_prefix("data:") {
                if event.len() + data.len() > 65536 {
                    return Err(Error::Failed);
                }
                if !event.is_empty() {
                    event.push('\n');
                }
                event.push_str(data.strip_prefix(' ').unwrap_or(data));
            }
            line.clear();
        }
    }
    Err(Error::Failed)
}

pub(crate) fn consult(
    ep: &Endpoint,
    model: &str,
    user: &str,
    effort: &str,
    env: &Env,
    deadline: std::time::Instant,
    display: &mut impl FnMut(&str) -> io::Result<()>,
) -> Result<Answer, Error> {
    // The launcher may already be inside Tokio. The scoped worker owns the entire request and is
    // joined before returning, so it cannot outlive cancellation. The display stays on this thread:
    // a slow terminal or a held lock delays the words, never the skip or the deadline of the request.
    let (out, shown) = mpsc::channel();
    let display_gone = AtomicBool::new(false);
    let gone = &display_gone;
    std::thread::scope(|scope| {
        let worker = scope
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Failed)?;
                runtime.block_on(async {
                    let client = client::async_client(ep).map_err(|_| Error::Failed)?;
                    let scheme = if ep.https { "https" } else { "http" };
                    let host = if ep.host.contains(':') {
                        format!("[{}]", ep.host)
                    } else {
                        ep.host.clone()
                    };
                    let url = format!("{scheme}://{host}:{}{}/v1/chat/completions", ep.port, ep.base);
                    let mut words = Words { out, sent: false, again: false };
                    let response = async {
                        let mut question = user.to_owned();
                        let mut queue_end = Instant::now() + env.queue_wait;
                        let mut retry = false;
                        loop {
                            let body = json!({"model":model, "reasoning_effort":effort, "max_tokens":700, "temperature":0, "stream":true,
                                "messages":[{"role":"system","content":PROMPT},{"role":"user","content":question}]})
                            .to_string();
                            match read(&client, &url, &body, ep, env.consult_id(), &mut words).await {
                                // On the retry the pair may still be closing our own first request.
                                Err(Error::Busy) if (retry || env.deadline.is_none()) && Instant::now() < queue_end => sleep(Duration::from_millis(100)).await,
                                Err(Error::Invalid { why, .. }) if !retry => {
                                    if env.short_context {
                                        question.push_str(RETRY);
                                    } else {
                                        question.push_str(&format!("\n\nYour last answer was invalid ({why}). Write the advice line, then the JSON object on the next line."));
                                    }
                                    retry = true;
                                    words.again = true;
                                    queue_end = Instant::now() + env.queue_wait;
                                }
                                result => return result,
                            }
                        }
                    };
                    tokio::select! {
                        biased;
                        _ = async { while !cancelled(env) && !gone.load(Ordering::Relaxed) { sleep(TICK).await; } } => Err(Error::Cancelled),
                        // The deadline moves while a model is loaded for the question.
                        _ = async { while std::time::Instant::now() < env.until(deadline) { sleep_until(Instant::from_std(env.until(deadline)).min(Instant::now() + TICK)).await; } } => Err(Error::Timeout),
                        result = response => result,
                    }
                })
            });
        let open = || !cancelled(env) && std::time::Instant::now() < env.until(deadline);
        let mut waiting = String::new();
        loop {
            if open() {
                env.say_loading(display);
            }
            let ended = match shown.recv_timeout(TICK) {
                Ok(text) => {
                    waiting.push_str(&text);
                    false
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => true,
            };
            if !waiting.is_empty() && open() {
                match display(&waiting) {
                    Ok(()) => waiting.clear(),
                    // Not now: offered again at the next tick, together with the words that follow.
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => {
                        gone.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
            if ended {
                break;
            }
        }
        let answer = worker.join().unwrap_or(Err(Error::Failed));
        // The display may have taken longer than the answer. The caller looks at the skip.
        let answer = answer?;
        if gone.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if std::time::Instant::now() >= env.until(deadline) {
            return Err(Error::Timeout);
        }
        Ok(answer)
    })
}
