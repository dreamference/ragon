//! The §7.3 test protocol against an OpenAI-compatible streaming endpoint.

use crate::http::{self, HttpError};
use crate::prompts::{self, NoncePrefix, READING_NOMINAL_TOKENS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::sync::Barrier;
use std::time::{Duration, Instant};

/// Step budgets and hard wall of §7.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    pub warmup: Duration,
    pub first_token: Duration,
    pub reading: Duration,
    pub writing: Duration,
    pub four_streams: Duration,
    pub wall_single: Duration,
    pub wall_four: Duration,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            warmup: Duration::from_secs(5),
            first_token: Duration::from_secs(10),
            reading: Duration::from_secs(25),
            writing: Duration::from_secs(15),
            four_streams: Duration::from_secs(30),
            wall_single: Duration::from_secs(90),
            wall_four: Duration::from_secs(120),
        }
    }
}

/// Configuration for running the §7.3 protocol.
#[derive(Clone, Debug)]
pub struct ProtocolConfig {
    /// Local OpenAI-compatible base URL (e.g. `"http://127.0.0.1:8000"`).
    pub endpoint: String,
    /// Optional model ID override; discovered from `GET /v1/models` when `None`.
    pub model: Option<String>,
    /// Run optional Step 4 (4 concurrent streams, FC6).
    pub four_streams: bool,
    /// Explicit conversations count from the server's plan, if already known.
    pub conversations: Option<u32>,
    /// Optional `ragon-serve` plan JSON or startup log text to extract `sessions` from.
    pub plan_line: Option<String>,
    /// Step budgets and overall hard wall (`Budgets::default()` is §7.3).
    pub budgets: Budgets,
}

impl ProtocolConfig {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            model: None,
            four_streams: false,
            conversations: None,
            plan_line: None,
            budgets: Budgets::default(),
        }
    }
}

/// Outcome of a timed step: either its measured value or cut at budget ("did not finish in time").
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum StepOutcome<T> {
    Measured(T),
    TimedOut,
}

impl<T> StepOutcome<T> {
    pub fn as_option(&self) -> Option<&T> {
        match self {
            StepOutcome::Measured(v) => Some(v),
            StepOutcome::TimedOut => None,
        }
    }

    pub fn is_timed_out(&self) -> bool {
        matches!(self, StepOutcome::TimedOut)
    }
}

/// Server plan parsed from `ragon-serve`'s plan JSON line (`sessions` at `max_context`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerPlan {
    pub sessions: u32,
    pub max_context: u64,
}

/// Measured results of the §7.3 protocol.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolResult {
    /// Step 1: time to first token on the 2,000-token prompt, in seconds.
    pub first_token_s: StepOutcome<f64>,
    /// Step 2: `(reading_tokens_per_s, prompt_tokens)` on the 8,000-token prompt.
    pub reading: StepOutcome<(f64, u64)>,
    /// Step 3: `(n - 1) / (t_last - t_first)` on the 256-token writing prompt, in tokens/s.
    pub writing_tps: StepOutcome<f64>,
    /// Step 4 (optional): total tokens/s across 4 concurrent 2,000-token / 128-out streams.
    pub four_streams_tps: Option<StepOutcome<f64>>,
    /// Conversations at once from the server's own plan (`None` when not reported).
    pub conversations: Option<u32>,
}

#[derive(Debug)]
pub enum ProtocolError {
    InvalidEndpoint(String),
    Server(String),
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProtocolError::InvalidEndpoint(e) => write!(f, "{e}"),
            ProtocolError::Server(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

struct StreamTiming {
    submit: Instant,
    first_token: Instant,
    last_token: Instant,
    chunk_count: u64,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}

impl StreamTiming {
    fn ttft(&self) -> Duration {
        self.first_token.saturating_duration_since(self.submit)
    }

    fn decode_span(&self) -> Duration {
        self.last_token.saturating_duration_since(self.first_token)
    }

    fn generated_tokens(&self) -> u64 {
        self.completion_tokens
            .filter(|&n| n > 0)
            .unwrap_or(self.chunk_count)
    }
}

enum StepError {
    Timeout,
    Server(String),
}

fn step_deadline(step_budget: Duration, wall_deadline: Instant) -> Option<Instant> {
    let now = Instant::now();
    if now >= wall_deadline {
        return None;
    }
    Some((now + step_budget).min(wall_deadline))
}

fn discover_model(
    addr: SocketAddr,
    wall_deadline: Instant,
) -> Result<(String, Option<u64>), ProtocolError> {
    let Some(deadline) = step_deadline(Duration::from_secs(5), wall_deadline) else {
        return Err(ProtocolError::Server("timed out discovering model".into()));
    };
    let body = http::get(addr, "/v1/models", deadline)
        .map_err(|e| ProtocolError::Server(format!("GET /v1/models failed: {e}")))?;
    let parsed: Value = serde_json::from_str(&body)
        .map_err(|e| ProtocolError::Server(format!("invalid /v1/models JSON: {e}")))?;
    let card = parsed
        .pointer("/data/0")
        .ok_or_else(|| ProtocolError::Server("/v1/models returned no model entries".into()))?;
    let id = card
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProtocolError::Server("/v1/models entry has no id".into()))?
        .to_string();
    let max_ctx = ["max_model_len", "context_length", "max_context_length"]
        .into_iter()
        .find_map(|k| card.get(k).and_then(Value::as_u64).filter(|&v| v > 0));
    Ok((id, max_ctx))
}

/// Parses `ragon-serve`'s plan JSON line (`{"sessions":14,...,"max_context":65536,...}`)
/// from single-line or multi-line output.
pub fn parse_server_plan(text: &str) -> Option<ServerPlan> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(start) = trimmed.find('{') else {
            continue;
        };
        let Some(end) = trimmed.rfind('}') else {
            continue;
        };
        if end <= start {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&trimmed[start..=end]) else {
            continue;
        };
        let Some(sessions) = v.get("sessions").and_then(Value::as_u64) else {
            continue;
        };
        let Some(max_context) = v.get("max_context").and_then(Value::as_u64) else {
            continue;
        };
        if sessions >= 1 && max_context >= 1 {
            return Some(ServerPlan {
                sessions: sessions as u32,
                max_context,
            });
        }
    }
    None
}

/// Extracts conversation slot count from Prometheus `/metrics` text (`ragon:sessions`,
/// or `sglang:max_total_num_tokens / max_model_len` when `ragon:sessions` is absent).
pub fn parse_metrics_sessions(metrics_text: &str, max_model_len: Option<u64>) -> Option<u32> {
    let mut ragon_sessions: Option<f64> = None;
    let mut max_total_tokens: Option<f64> = None;
    for line in metrics_text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((head, val_str)) = line.rsplit_once(char::is_whitespace) else {
            continue;
        };
        let Ok(val) = val_str.parse::<f64>() else {
            continue;
        };
        let metric = head.split('{').next().unwrap_or(head).trim();
        if metric == "ragon:sessions" && val >= 1.0 {
            ragon_sessions = Some(ragon_sessions.unwrap_or(0.0) + val);
        } else if metric == "sglang:max_total_num_tokens" && val >= 1.0 {
            max_total_tokens = Some(val);
        }
    }
    if let Some(s) = ragon_sessions {
        return Some(s.round() as u32);
    }
    if let (Some(pool), Some(ctx)) = (max_total_tokens, max_model_len.filter(|&c| c > 0)) {
        let slots = (pool / ctx as f64).floor() as u32;
        if slots >= 1 {
            return Some(slots);
        }
    }
    None
}

fn query_metrics_sessions(
    addr: SocketAddr,
    max_model_len: Option<u64>,
    wall_deadline: Instant,
) -> Option<u32> {
    let deadline = step_deadline(Duration::from_secs(2), wall_deadline)?;
    let text = http::get(addr, "/metrics", deadline).ok()?;
    parse_metrics_sessions(&text, max_model_len)
}

fn run_chat_stream(
    addr: SocketAddr,
    model: &str,
    prompt: &str,
    max_tokens: u32,
    ignore_eos: bool,
    deadline: Instant,
) -> Result<StreamTiming, StepError> {
    let mut req = json!({
        "model": model,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0,
        "stream": true,
        "stream_options": {"include_usage": true},
        "chat_template_kwargs": {"enable_thinking": false},
    });
    if ignore_eos {
        req["ignore_eos"] = json!(true);
    }
    let body = req.to_string();

    let submit = Instant::now();
    let mut first_token: Option<Instant> = None;
    let mut last_token: Option<Instant> = None;
    let mut chunk_count = 0u64;
    let mut prompt_tokens = None;
    let mut completion_tokens = None;

    let res = http::post_stream(
        addr,
        "/v1/chat/completions",
        &body,
        deadline,
        &mut |data, at| {
            let v: Value = serde_json::from_str(data)
                .map_err(|e| format!("malformed SSE JSON chunk: {e}"))?;
            if let Some(err_obj) = v.get("error") {
                let msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("stream error from server");
                return Err(format!("server error: {msg}"));
            }
            if v.pointer("/choices/0/finish_reason").and_then(Value::as_str) == Some("error") {
                return Err("server ended stream with finish_reason=error".into());
            }
            if let Some(p) = v.pointer("/usage/prompt_tokens").and_then(Value::as_u64) {
                prompt_tokens = Some(p);
            }
            if let Some(c) = v
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
            {
                completion_tokens = Some(c);
            }
            let piece = v
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    v.pointer("/choices/0/delta/reasoning_content")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                });
            if piece.is_some() {
                if first_token.is_none() {
                    first_token = Some(at);
                }
                last_token = Some(at);
                chunk_count += 1;
            }
            Ok(ControlFlow::Continue(()))
        },
    );

    match res {
        Ok(()) => {}
        Err(HttpError::Timeout) => return Err(StepError::Timeout),
        Err(HttpError::Status(code, msg)) => {
            return Err(StepError::Server(format!("HTTP {code} {msg}").trim().to_string()));
        }
        Err(HttpError::Transport(msg)) => return Err(StepError::Server(msg)),
    }

    let (Some(first), Some(last)) = (first_token, last_token) else {
        return Err(StepError::Server("stream ended with zero content tokens".into()));
    };

    Ok(StreamTiming {
        submit,
        first_token: first,
        last_token: last,
        chunk_count,
        prompt_tokens,
        completion_tokens,
    })
}

/// Runs the §7.3 test protocol against `cfg.endpoint`.
pub fn run_protocol(cfg: &ProtocolConfig) -> Result<ProtocolResult, ProtocolError> {
    let addr = http::parse_endpoint(&cfg.endpoint).map_err(ProtocolError::InvalidEndpoint)?;
    let wall_budget = if cfg.four_streams {
        cfg.budgets.wall_four
    } else {
        cfg.budgets.wall_single
    };
    let wall_deadline = Instant::now() + wall_budget;
    let nonce = NoncePrefix::fresh();

    let (model, max_model_len) = match &cfg.model {
        Some(m) => {
            let max_ctx = step_deadline(Duration::from_secs(2), wall_deadline)
                .and_then(|dl| http::get(addr, "/v1/models", dl).ok())
                .and_then(|b| serde_json::from_str::<Value>(&b).ok())
                .and_then(|v| {
                    ["max_model_len", "context_length", "max_context_length"]
                        .into_iter()
                        .find_map(|k| v.pointer(&format!("/data/0/{k}")).and_then(Value::as_u64))
                });
            (m.clone(), max_ctx)
        }
        None => discover_model(addr, wall_deadline)?,
    };

    let conversations = cfg
        .conversations
        .or_else(|| cfg.plan_line.as_deref().and_then(parse_server_plan).map(|p| p.sessions))
        .or_else(|| query_metrics_sessions(addr, max_model_len, wall_deadline));

    // Step 0: warm-up (16 tokens out, 5 s budget; timeout is non-fatal, server error fails).
    if let Some(dl) = step_deadline(cfg.budgets.warmup, wall_deadline) {
        let prompt = nonce.apply("s0", 0, prompts::WARMUP);
        match run_chat_stream(addr, &model, &prompt, 16, false, dl) {
            Ok(_) | Err(StepError::Timeout) => {}
            Err(StepError::Server(e)) => return Err(ProtocolError::Server(e)),
        }
    }

    // Step 1: first token (2,000-token prompt, 1 token out, 10 s budget).
    let first_token_s = match step_deadline(cfg.budgets.first_token, wall_deadline) {
        None => StepOutcome::TimedOut,
        Some(dl) => {
            let prompt = nonce.apply("s1", 0, prompts::FIRST_TOKEN_2K);
            match run_chat_stream(addr, &model, &prompt, 1, false, dl) {
                Ok(t) => StepOutcome::Measured(t.ttft().as_secs_f64()),
                Err(StepError::Timeout) => StepOutcome::TimedOut,
                Err(StepError::Server(e)) => return Err(ProtocolError::Server(e)),
            }
        }
    };

    // Step 2: reading (8,000-token prompt, 1 token out, 25 s budget).
    let reading = match step_deadline(cfg.budgets.reading, wall_deadline) {
        None => StepOutcome::TimedOut,
        Some(dl) => {
            let prompt = nonce.apply("s2", 0, prompts::READING_8K);
            match run_chat_stream(addr, &model, &prompt, 1, false, dl) {
                Ok(t) => {
                    let secs = t.ttft().as_secs_f64();
                    if secs <= 0.0 {
                        return Err(ProtocolError::Server(
                            "reading step reported zero time to first token".into(),
                        ));
                    }
                    let p_toks = t
                        .prompt_tokens
                        .filter(|&n| n > 0)
                        .unwrap_or(READING_NOMINAL_TOKENS);
                    StepOutcome::Measured((p_toks as f64 / secs, p_toks))
                }
                Err(StepError::Timeout) => StepOutcome::TimedOut,
                Err(StepError::Server(e)) => return Err(ProtocolError::Server(e)),
            }
        }
    };

    // Step 3: writing (short prompt, 256 tokens out, EOS banned, 15 s budget).
    let writing_tps = match step_deadline(cfg.budgets.writing, wall_deadline) {
        None => StepOutcome::TimedOut,
        Some(dl) => {
            let prompt = nonce.apply("s3", 0, prompts::WRITING);
            match run_chat_stream(addr, &model, &prompt, 256, true, dl) {
                Ok(t) => {
                    let n = t.generated_tokens();
                    let span = t.decode_span().as_secs_f64();
                    if n < 2 || span <= 0.0 {
                        return Err(ProtocolError::Server(
                            "writing step returned fewer than 2 timed tokens".into(),
                        ));
                    }
                    StepOutcome::Measured((n - 1) as f64 / span)
                }
                Err(StepError::Timeout) => StepOutcome::TimedOut,
                Err(StepError::Server(e)) => return Err(ProtocolError::Server(e)),
            }
        }
    };

    // Step 4 (optional): 4 distinct 2,000-token prompts at once, 128 tokens each, 30 s budget.
    let four_streams_tps = if !cfg.four_streams {
        None
    } else {
        let outcome = match step_deadline(cfg.budgets.four_streams, wall_deadline) {
            None => StepOutcome::TimedOut,
            Some(dl) => run_four_streams(addr, &model, &nonce, dl)?,
        };
        Some(outcome)
    };

    Ok(ProtocolResult {
        first_token_s,
        reading,
        writing_tps,
        four_streams_tps,
        conversations,
    })
}

fn run_four_streams(
    addr: SocketAddr,
    model: &str,
    nonce: &NoncePrefix,
    deadline: Instant,
) -> Result<StepOutcome<f64>, ProtocolError> {
    let barrier = Barrier::new(4);
    let prompts: [String; 4] = std::array::from_fn(|i| nonce.apply("s4", i, prompts::STREAMS_2K[i]));
    let results: Vec<Result<StreamTiming, StepError>> = std::thread::scope(|s| {
        let handles: Vec<_> = prompts
            .iter()
            .map(|p| {
                let b = &barrier;
                s.spawn(move || {
                    b.wait();
                    run_chat_stream(addr, model, p, 128, true, deadline)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(StepError::Server("stream worker panicked".into())))
            })
            .collect()
    });

    let mut timings = Vec::with_capacity(4);
    let mut any_timeout = false;
    for res in results {
        match res {
            Ok(t) => timings.push(t),
            Err(StepError::Timeout) => any_timeout = true,
            Err(StepError::Server(e)) => return Err(ProtocolError::Server(e)),
        }
    }
    if any_timeout {
        return Ok(StepOutcome::TimedOut);
    }

    let first_submit = timings
        .iter()
        .map(|t| t.submit)
        .min()
        .expect("4 streams non-empty");
    let last_token = timings
        .iter()
        .map(|t| t.last_token)
        .max()
        .expect("4 streams non-empty");
    let total_tokens: u64 = timings.iter().map(StreamTiming::generated_tokens).sum();
    let wall = last_token.saturating_duration_since(first_submit).as_secs_f64();
    if total_tokens == 0 || wall <= 0.0 {
        return Err(ProtocolError::Server(
            "4-stream step produced zero timed tokens".into(),
        ));
    }
    Ok(StepOutcome::Measured(total_tokens as f64 / wall))
}
