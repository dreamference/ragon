//! One cancellable HTTP request. Dropping its response closes the stream, including
//! when the pair is waiting for its next token and has no bytes to send.
use crate::client::Endpoint;
use crate::hook::Env;
use crate::schema::{self, Answer};
use serde_json::{Value, json};
use std::io;
use std::time::Duration;
use tokio::time::{Instant, sleep, sleep_until};

pub const NO_ANSWER: &str = "the advisor did not answer";
pub(crate) const PROMPT: &str = "You advise a coding model on the user's task. Write your actionable advice on the first line as plain text. On the next line write a single JSON object with verdict (accept, revise or unsure), findings (an array of objects with file, line and text), and an empty next_step string. Refer only to the user's task and files in the diff. At most 700 tokens.";

#[derive(Debug)]
pub(crate) enum Error {
    Busy,
    Cancelled,
    Failed,
    Timeout,
}

fn cancelled(env: &Env) -> bool {
    env.skip_pressed()
}

struct AnswerStream {
    content: String,
}

impl AnswerStream {
    fn push(
        &mut self,
        data: &str,
        display: &mut impl FnMut(&str) -> io::Result<()>,
    ) -> Result<(), Error> {
        let value: Value = serde_json::from_str(data).map_err(|_| Error::Failed)?;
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
                display(&text).map_err(|_| Error::Cancelled)?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Answer, Error> {
        let (advice, metadata) = self
            .content
            .trim_start()
            .split_once('\n')
            .ok_or(Error::Failed)?;
        if self.content.chars().count() > schema::MAX_ANSWER_CHARS {
            return Err(Error::Failed);
        }
        let mut answer = schema::parse(metadata.trim()).map_err(|_| Error::Failed)?;
        answer.next_step = advice.trim().to_owned();
        Ok(answer)
    }
}

async fn read(
    client: &reqwest::Client,
    url: &str,
    body: &str,
    ep: &Endpoint,
    env: &Env,
    display: &mut impl FnMut(&str) -> io::Result<()>,
) -> Result<Answer, Error> {
    let mut request = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .body(body.to_owned());
    if let Some(token) = &ep.token {
        request = request.bearer_auth(token);
    }
    let mut response = request.send().await.map_err(|_| Error::Failed)?;
    match response.status().as_u16() {
        429 | 503 => return Err(Error::Busy),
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
            if cancelled(env) {
                return Err(Error::Cancelled);
            }
            let field = std::str::from_utf8(&line)
                .map_err(|_| Error::Failed)?
                .trim_end_matches('\r');
            if field.is_empty() && !event.is_empty() {
                if event == "[DONE]" {
                    return answer.finish();
                }
                answer.push(&event, display)?;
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
    display: &mut (impl FnMut(&str) -> io::Result<()> + Send),
) -> Result<Answer, Error> {
    // The launcher may already be inside Tokio. The scoped worker owns the entire request
    // and is joined before returning, so neither decode nor output can outlive cancellation.
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Error::Failed)?;
                runtime.block_on(async {
                    let mut builder = reqwest::Client::builder()
                        .no_proxy()
                        .redirect(reqwest::redirect::Policy::none())
                        .use_rustls_tls()
                        .tls_built_in_root_certs(false)
                        .https_only(ep.https);
                    if ep.https {
                        let ca = reqwest::Certificate::from_pem(ep.ca_pem.as_ref().ok_or(Error::Failed)?.as_bytes())
                            .map_err(|_| Error::Failed)?;
                        builder = builder.add_root_certificate(ca);
                    }
                    let client = builder.build().map_err(|_| Error::Failed)?;
                    let scheme = if ep.https { "https" } else { "http" };
                    let host = if ep.host.contains(':') {
                        format!("[{}]", ep.host)
                    } else {
                        ep.host.clone()
                    };
                    let url = format!("{scheme}://{host}:{}/v1/chat/completions", ep.port);
                    let body = json!({"model":model, "reasoning_effort":effort, "max_tokens":700, "temperature":0, "stream":true,
                "messages":[{"role":"system","content":PROMPT},{"role":"user","content":user}]})
                    .to_string();
                    let queue_end = Instant::now() + env.queue_wait;
                    let response = async {
                        loop {
                            match read(&client, &url, &body, ep, env, display).await {
                                Err(Error::Busy) if env.deadline.is_none() && Instant::now() < queue_end => sleep(Duration::from_millis(100)).await,
                                result => return result,
                            }
                        }
                    };
                    tokio::select! {
                        biased;
                        _ = async { while !cancelled(env) { sleep(Duration::from_millis(25)).await; } } => Err(Error::Cancelled),
                        _ = sleep_until(deadline.into()) => Err(Error::Timeout),
                        result = response => result,
                    }
                })
            })
            .join()
            .unwrap_or(Err(Error::Failed))
    })
}
