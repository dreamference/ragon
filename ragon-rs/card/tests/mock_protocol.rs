//! Mock OpenAI-compatible server tests for the §7.3 protocol, budgets, hard wall, §7.4-§7.6 card
//! outputs, and 20-file rotation (specs/DREAMFERENCE_FIT_CARD.md §7.3-§7.6, §9).

use ragon_card::{
    Budgets, Card, FitTable, ProtocolConfig, ProtocolError, RawProbes, RunCardOptions, SLOW_HINT,
    StepOutcome, StepStatus, Tier, cards_dir_for, compare_with_table, evaluate_facts,
    measure_card_with_facts, parse_metrics_sessions, parse_server_plan, run_protocol, save_card,
};
use serde_json::Value;
use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
enum ReplyPlan {
    /// Normal streamed chat completion: wait `ttft`, emit `tokens` chunks spaced by `inter_token`,
    /// then emit usage `(prompt_tokens, completion_tokens)` and `[DONE]`.
    Stream {
        ttft: Duration,
        inter_token: Duration,
        tokens: u32,
        prompt_tokens: u64,
    },
    /// Stalls after headers for `hold` so step/wall budget cuts the stream.
    Stall { hold: Duration },
    /// Returns an HTTP error status before streaming.
    HttpError { status: u16, message: &'static str },
    /// Opens an SSE stream, emits one token, then emits an OpenAI error event.
    StreamError { message: &'static str },
}

#[derive(Clone, Debug)]
struct RecordedChat {
    max_tokens: u64,
    temperature: f64,
    stream: bool,
    ignore_eos: bool,
    enable_thinking: Option<bool>,
    content: String,
}

struct MockServer {
    endpoint: String,
    recorded: Arc<Mutex<Vec<RecordedChat>>>,
}

impl MockServer {
    fn start(
        models_body: Option<String>,
        metrics_body: Option<String>,
        planner: impl Fn(usize, &RecordedChat) -> ReplyPlan + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local_addr");
        assert_ne!(addr.port(), 8000);
        assert_ne!(addr.port(), 18000);

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = recorded.clone();
        let planner = Arc::new(planner);

        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let rec = rec_clone.clone();
                let plan_fn = planner.clone();
                let models = models_body.clone();
                let metrics = metrics_body.clone();
                std::thread::spawn(move || {
                    handle_conn(stream, rec, plan_fn.as_ref(), models, metrics);
                });
            }
        });

        Self {
            endpoint: format!("http://{addr}"),
            recorded,
        }
    }

    fn calls(&self) -> Vec<RecordedChat> {
        self.recorded.lock().expect("lock recorded").clone()
    }
}

fn handle_conn(
    mut stream: TcpStream,
    recorded: Arc<Mutex<Vec<RecordedChat>>>,
    planner: &(dyn Fn(usize, &RecordedChat) -> ReplyPlan + Send + Sync),
    models_body: Option<String>,
    metrics_body: Option<String>,
) {
    let _ = stream.set_nodelay(true);
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let path = req_line.split_whitespace().nth(1).unwrap_or("");
    let mut content_len = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body).is_err() {
        return;
    }

    match path {
        "/v1/models" => match models_body {
            Some(b) => write_json(&mut stream, 200, &b),
            None => write_json(&mut stream, 500, r#"{"error":{"message":"models down"}}"#),
        },
        "/metrics" => match metrics_body {
            Some(m) => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{m}",
                    m.len()
                );
            }
            None => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        },
        "/v1/chat/completions" => {
            let Ok(v) = serde_json::from_slice::<Value>(&body) else {
                write_json(&mut stream, 400, r#"{"error":{"message":"bad json"}}"#);
                return;
            };
            let chat = RecordedChat {
                max_tokens: v.get("max_tokens").and_then(Value::as_u64).unwrap_or(0),
                temperature: v.get("temperature").and_then(Value::as_f64).unwrap_or(-1.0),
                stream: v.get("stream").and_then(Value::as_bool).unwrap_or(false),
                ignore_eos: v.get("ignore_eos").and_then(Value::as_bool).unwrap_or(false),
                enable_thinking: v
                    .pointer("/chat_template_kwargs/enable_thinking")
                    .and_then(Value::as_bool),
                content: v
                    .pointer("/messages/0/content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            };
            let idx = {
                let mut guard = recorded.lock().expect("lock");
                let i = guard.len();
                guard.push(chat.clone());
                i
            };
            match planner(idx, &chat) {
                ReplyPlan::HttpError { status, message } => {
                    write_json(
                        &mut stream,
                        status,
                        &format!(r#"{{"error":{{"message":"{message}"}}}}"#),
                    );
                }
                ReplyPlan::Stall { hold } => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    );
                    let _ = stream.flush();
                    std::thread::sleep(hold);
                }
                ReplyPlan::StreamError { message } => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    );
                    let _ = write_chunk(
                        &mut stream,
                        "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                    );
                    let _ = write_chunk(
                        &mut stream,
                        &format!("data: {{\"error\":{{\"message\":\"{message}\"}}}}\n\n"),
                    );
                    let _ = write_chunk(&mut stream, "data: [DONE]\n\n");
                    let _ = write!(stream, "0\r\n\r\n");
                }
                ReplyPlan::Stream {
                    ttft,
                    inter_token,
                    tokens,
                    prompt_tokens,
                } => {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                    );
                    let _ = write_chunk(&mut stream, ": keep-alive\n\n");
                    if !ttft.is_zero() {
                        std::thread::sleep(ttft);
                    }
                    for t in 0..tokens {
                        if t > 0 && !inter_token.is_zero() {
                            std::thread::sleep(inter_token);
                        }
                        if write_chunk(
                            &mut stream,
                            &format!(
                                "data: {{\"id\":\"chatcmpl-x\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"w \"}}}}]}}\n\n"
                            ),
                        )
                        .is_err()
                        {
                            return;
                        }
                    }
                    let usage_ev = format!(
                        "data: {{\"id\":\"chatcmpl-x\",\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_tokens},\"completion_tokens\":{tokens},\"total_tokens\":{}}}}}\n\n",
                        prompt_tokens + tokens as u64
                    );
                    let _ = write_chunk(&mut stream, &usage_ev);
                    let _ = write_chunk(&mut stream, "data: [DONE]\n\n");
                    let _ = write!(stream, "0\r\n\r\n");
                }
            }
        }
        _ => write_json(&mut stream, 404, r#"{"error":{"message":"not found"}}"#),
    }
}

fn write_json(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = if status == 200 { "OK" } else { "Error" };
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn write_chunk(stream: &mut TcpStream, data: &str) -> std::io::Result<()> {
    write!(stream, "{:x}\r\n{data}\r\n", data.len())?;
    stream.flush()
}

fn gb10_facts(table: &FitTable) -> ragon_card::MachineFacts {
    let raw = RawProbes {
        os: "linux".into(),
        os_version: Some("24.04".into()),
        os_display: "Ubuntu 24.04".into(),
        cpu_brand: None,
        gpu_names: vec!["NVIDIA GB10".into()],
        pci_devices: vec!["10de:2e12".into()],
        gpu_cores: None,
        memory_bytes: Some(124_700_000 * 1024),
        disk_free_gb: Some(400),
    };
    evaluate_facts(table, &raw).0
}

fn m5pro64_facts(table: &FitTable) -> ragon_card::MachineFacts {
    let raw = RawProbes {
        os: "macos".into(),
        os_version: Some("26.2".into()),
        os_display: "macOS 26.2".into(),
        cpu_brand: Some("Apple M5 Pro".into()),
        gpu_names: vec![],
        pci_devices: vec![],
        gpu_cores: Some(20),
        memory_bytes: Some(64 * 1_073_741_824),
        disk_free_gb: Some(300),
    };
    evaluate_facts(table, &raw).0
}

#[test]
fn default_budgets_match_section_7_3() {
    let b = Budgets::default();
    assert_eq!(b.warmup, Duration::from_secs(5));
    assert_eq!(b.first_token, Duration::from_secs(10));
    assert_eq!(b.reading, Duration::from_secs(25));
    assert_eq!(b.writing, Duration::from_secs(15));
    assert_eq!(b.four_streams, Duration::from_secs(30));
    assert_eq!(b.wall_single, Duration::from_secs(90));
    assert_eq!(b.wall_four, Duration::from_secs(120));
}

#[test]
fn fast_gb10_like_server_arithmetic_and_nonces() {
    let models = r#"{"object":"list","data":[{"id":"qwen-default","max_model_len":196608,"owned_by":"ragon-engine"}]}"#;
    let metrics = "# TYPE ragon:sessions gauge\nragon:sessions{model_name=\"qwen-default\"} 10.000000\n";

    let server = MockServer::start(
        Some(models.into()),
        Some(metrics.into()),
        |idx, chat| match (idx, chat.max_tokens) {
            // Step 0: warm-up (16 tokens)
            (0, 16) => ReplyPlan::Stream {
                ttft: Duration::from_millis(10),
                inter_token: Duration::from_millis(1),
                tokens: 16,
                prompt_tokens: 50,
            },
            // Step 1: first token at 2K (~40 ms)
            (1, 1) => ReplyPlan::Stream {
                ttft: Duration::from_millis(40),
                inter_token: Duration::ZERO,
                tokens: 1,
                prompt_tokens: 2000,
            },
            // Step 2: reading 8K (~80 ms -> ~100,000 tok/s scaled, exact 8000 / ttft check)
            (2, 1) => ReplyPlan::Stream {
                ttft: Duration::from_millis(80),
                inter_token: Duration::ZERO,
                tokens: 1,
                prompt_tokens: 8000,
            },
            // Step 3: writing 256 tokens (50 ms prefill should NOT enter write rate; 255 * 1 ms = 255 ms decode)
            (_, 256) => ReplyPlan::Stream {
                ttft: Duration::from_millis(50),
                inter_token: Duration::from_millis(1),
                tokens: 256,
                prompt_tokens: 80,
            },
            _ => panic!("unexpected chat request idx={idx} max_tokens={}", chat.max_tokens),
        },
    );

    let table = FitTable::embedded();
    let facts = gb10_facts(&table);
    let opts = RunCardOptions {
        protocol: ProtocolConfig::new(&server.endpoint),
        release_version: Some("0.9.10".into()),
        utc_date: Some("2026-12-04".into()),
    };

    let (card, cmp) = measure_card_with_facts(&table, &facts, &opts).expect("card run succeeds");

    // Check every outgoing request carried stream=true, temperature=0, enable_thinking=false,
    // a unique nonce prefix, and ignore_eos=true on the timed writing step.
    let calls = server.calls();
    assert_eq!(calls.len(), 4);
    let mut nonces = HashSet::new();
    for (i, c) in calls.iter().enumerate() {
        assert!(c.stream);
        assert_eq!(c.temperature, 0.0);
        assert_eq!(c.enable_thinking, Some(false));
        let first_line = c.content.lines().next().unwrap_or("");
        assert!(first_line.starts_with("[card nonce: "), "call {i} missing nonce");
        assert!(nonces.insert(first_line.to_string()), "duplicate nonce on call {i}");
    }
    assert!(!calls[0].ignore_eos);
    assert!(!calls[1].ignore_eos);
    assert!(!calls[2].ignore_eos);
    assert!(calls[3].ignore_eos);

    assert_eq!(card.tier, Tier::Full);
    assert_eq!(card.chip, "NVIDIA GB10");
    assert_eq!(card.memory, "128 GB");
    assert_eq!(card.os, "Ubuntu 24.04");
    assert_eq!(card.release, "Ragon 0.9.10");
    assert_eq!(card.conversations, Some(10));
    assert!(card.four_streams.is_none());

    let ft = card.first_token.seconds.expect("first token measured");
    assert!((0.03..=0.25).contains(&ft), "unexpected first_token {ft}");

    let rd = card.reading.tokens_per_s.expect("reading measured");
    // 8000 / ~0.08s = ~100,000 tok/s (generous CI scheduling bounds: 25,000..=120,000)
    assert!((25_000.0..=120_000.0).contains(&rd), "unexpected reading {rd}");

    let wr = card.writing.tokens_per_s.expect("writing measured");
    // 255 intervals of >= 1ms -> <= 1,000 tok/s; prefill 50ms excluded by (n-1)/(t_last - t_first)
    assert!((150.0..=1_100.0).contains(&wr), "unexpected writing {wr}");

    assert!(cmp.matched_row);
    assert!(cmp.hint.is_none());

    let text = card.render_text();
    assert!(text.contains("Ragon \u{2014} Frontier AI on hardware you own"));
    assert!(text.contains("NVIDIA GB10 \u{00b7} 128 GB \u{00b7} Ubuntu 24.04"));
    assert!(text.contains("Ragon 0.9.10 \u{00b7} full node \u{00b7} 2026-12-04"));
    assert!(text.contains("tokens/s (8,000-token prompt)"));
    assert!(text.contains("s (2,000-token prompt)"));
    assert!(text.contains("conversations at once  10"));
    assert!(!text.contains("4 streams"));
    assert!(text.contains("Measured on this machine by `ragon card`; nothing was sent anywhere."));

    let parsed: Value = serde_json::from_str(&card.to_json()).unwrap();
    assert!(parsed.get("four_streams").is_none());
    assert_eq!(parsed["conversations"], 10);
}

#[test]
fn slow_64gb_like_server_with_four_streams_and_slow_hint() {
    let models = r#"{"object":"list","data":[{"id":"m","max_model_len":65536}]}"#;
    let server = MockServer::start(Some(models.into()), None, |_idx, chat| match chat.max_tokens {
        16 => ReplyPlan::Stream {
            ttft: Duration::from_millis(15),
            inter_token: Duration::from_millis(2),
            tokens: 16,
            prompt_tokens: 50,
        },
        1 if chat.content.len() < 20_000 => ReplyPlan::Stream {
            ttft: Duration::from_millis(120),
            inter_token: Duration::ZERO,
            tokens: 1,
            prompt_tokens: 2000,
        },
        1 => ReplyPlan::Stream {
            // 8,000 tokens in ~26.6 s would be 300 tok/s (< 0.75 * 434 = 325.5 on M5 Pro 64 GB!).
            // Simulate low prompt_tokens=90 over 300 ms = 300 tok/s so test runs in 0.3 s!
            ttft: Duration::from_millis(300),
            inter_token: Duration::ZERO,
            tokens: 1,
            prompt_tokens: 90,
        },
        256 => ReplyPlan::Stream {
            // Simulate 33 tokens over ~1.0s (~32 tok/s < 0.75 * 45.6 = 34.2 tok/s) using completion_tokens=33
            ttft: Duration::from_millis(20),
            inter_token: Duration::from_millis(10),
            tokens: 33,
            prompt_tokens: 80,
        },
        128 => ReplyPlan::Stream {
            ttft: Duration::from_millis(40),
            inter_token: Duration::from_millis(1),
            tokens: 128,
            prompt_tokens: 2000,
        },
        other => panic!("unexpected max_tokens {other}"),
    });

    let table = FitTable::embedded();
    let facts = m5pro64_facts(&table);
    let mut proto = ProtocolConfig::new(&server.endpoint);
    proto.four_streams = true;
    proto.plan_line = Some(
        "loading weights...\n{\"sessions\":4,\"batch\":2,\"max_context\":65536,\"planned_bytes\":28000000000}\nready".into(),
    );

    let opts = RunCardOptions {
        protocol: proto,
        release_version: Some("0.9.10".into()),
        utc_date: Some("2026-12-04".into()),
    };

    let (card, cmp) = measure_card_with_facts(&table, &facts, &opts).expect("card succeeds");
    assert_eq!(card.tier, Tier::Entry);
    assert_eq!(card.chip, "Apple M5 Pro, 20-core GPU");
    assert_eq!(card.conversations, Some(4));

    let four = card.four_streams.as_ref().expect("4 streams present");
    assert_eq!(four.status, StepStatus::Ok);
    assert!(four.tokens_per_s.unwrap() > 500.0);

    // 4-stream requests all had ignore_eos=true and distinct prompt bodies.
    let stream_calls: Vec<_> = server
        .calls()
        .into_iter()
        .filter(|c| c.max_tokens == 128)
        .collect();
    assert_eq!(stream_calls.len(), 4);
    assert!(stream_calls.iter().all(|c| c.ignore_eos));
    let bodies_without_nonce: HashSet<_> = stream_calls
        .iter()
        .map(|c| c.content.split_once('\n').unwrap().1.to_string())
        .collect();
    assert_eq!(bodies_without_nonce.len(), 4, "4 distinct 2K stream prompts");

    // > 25% below M5 Pro 64 GB measured reading (434 -> threshold 325.5; actual ~300) triggers §7.6 hint!
    assert!(cmp.matched_row);
    assert_eq!(cmp.hint.as_deref(), Some(SLOW_HINT));

    let text = card.render_text();
    assert!(text.contains("entry node"));
    assert!(text.contains("4 streams"));
    assert!(text.contains("tokens/s total"));
    // FC4: comparison / hint never appears on the card itself.
    assert!(!text.contains(SLOW_HINT));
    assert!(!card.to_json().contains(SLOW_HINT));
}

#[test]
fn step_exceeding_its_budget_is_cut_and_other_steps_finish() {
    let models = r#"{"object":"list","data":[{"id":"m","max_model_len":65536}]}"#;
    let server = MockServer::start(Some(models.into()), None, |idx, chat| match (idx, chat.max_tokens) {
        (0, 16) => ReplyPlan::Stream {
            ttft: Duration::from_millis(5),
            inter_token: Duration::from_millis(1),
            tokens: 16,
            prompt_tokens: 50,
        },
        (1, 1) => ReplyPlan::Stream {
            ttft: Duration::from_millis(15),
            inter_token: Duration::ZERO,
            tokens: 1,
            prompt_tokens: 2000,
        },
        // Step 2 stalls beyond its 120ms budget
        (2, 1) => ReplyPlan::Stall {
            hold: Duration::from_millis(600),
        },
        // Step 3 still runs and finishes fast
        (3, 256) => ReplyPlan::Stream {
            ttft: Duration::from_millis(5),
            inter_token: Duration::from_millis(1),
            tokens: 256,
            prompt_tokens: 80,
        },
        _ => panic!("unexpected call idx={idx}"),
    });

    let mut cfg = ProtocolConfig::new(&server.endpoint);
    cfg.budgets = Budgets {
        warmup: Duration::from_millis(500),
        first_token: Duration::from_millis(500),
        reading: Duration::from_millis(120),
        writing: Duration::from_millis(2_000),
        four_streams: Duration::from_millis(1_000),
        wall_single: Duration::from_secs(5),
        wall_four: Duration::from_secs(5),
    };

    let t0 = Instant::now();
    let res = run_protocol(&cfg).expect("protocol completes with timed-out step");
    let elapsed = t0.elapsed();
    assert!(elapsed < Duration::from_secs(2), "step was not cut promptly: {elapsed:?}");

    assert!(res.first_token_s.as_option().is_some());
    assert_eq!(res.reading, StepOutcome::TimedOut);
    assert!(res.writing_tps.as_option().is_some());
    assert_eq!(res.conversations, None);

    let table = FitTable::embedded();
    let facts = gb10_facts(&table);
    let card = Card::from_parts(&facts, &res, "0.9.10", Some("2026-12-04"));
    assert_eq!(card.reading.status, StepStatus::DidNotFinishInTime);
    assert_eq!(card.reading.tokens_per_s, None);
    let text = card.render_text();
    assert!(text.contains("did not finish in time (8,000-token prompt)"));
    assert!(text.contains("conversations at once  not measured yet"));
}

#[test]
fn hard_wall_cuts_remaining_steps_without_extrapolation() {
    let models = r#"{"object":"list","data":[{"id":"m","max_model_len":65536}]}"#;
    let server = MockServer::start(Some(models.into()), None, |idx, _chat| match idx {
        0 => ReplyPlan::Stream {
            ttft: Duration::from_millis(10),
            inter_token: Duration::from_millis(1),
            tokens: 16,
            prompt_tokens: 50,
        },
        1 => ReplyPlan::Stream {
            ttft: Duration::from_millis(20),
            inter_token: Duration::ZERO,
            tokens: 1,
            prompt_tokens: 2000,
        },
        // Step 2 stalls past the entire 250ms hard wall!
        _ => ReplyPlan::Stall {
            hold: Duration::from_secs(2),
        },
    });

    let mut cfg = ProtocolConfig::new(&server.endpoint);
    cfg.four_streams = true;
    cfg.budgets = Budgets {
        warmup: Duration::from_secs(5),
        first_token: Duration::from_secs(5),
        reading: Duration::from_secs(5),
        writing: Duration::from_secs(5),
        four_streams: Duration::from_secs(5),
        wall_single: Duration::from_millis(250),
        wall_four: Duration::from_millis(250),
    };

    let t0 = Instant::now();
    let res = run_protocol(&cfg).expect("hard wall yields TimedOut steps, not hang");
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(900),
        "hard wall did not cut execution: {elapsed:?}"
    );
    assert_eq!(res.reading, StepOutcome::TimedOut);
    assert_eq!(res.writing_tps, StepOutcome::TimedOut);
    assert_eq!(res.four_streams_tps, Some(StepOutcome::TimedOut));
    // Step 3 and Step 4 never sent requests after the hard wall expired.
    assert_eq!(server.calls().len(), 3);
}

#[test]
fn server_http_error_and_stream_error_fail_cleanly() {
    let models = r#"{"object":"list","data":[{"id":"m","max_model_len":65536}]}"#;
    let err_http = MockServer::start(Some(models.into()), None, |idx, _| {
        if idx == 0 {
            ReplyPlan::HttpError {
                status: 503,
                message: "engine overloaded",
            }
        } else {
            unreachable!()
        }
    });
    let err = run_protocol(&ProtocolConfig::new(&err_http.endpoint)).unwrap_err();
    assert!(matches!(err, ProtocolError::Server(ref s) if s.contains("503")), "{err}");

    let err_sse = MockServer::start(Some(models.into()), None, |idx, _| match idx {
        0 => ReplyPlan::Stream {
            ttft: Duration::from_millis(2),
            inter_token: Duration::from_millis(1),
            tokens: 16,
            prompt_tokens: 50,
        },
        _ => ReplyPlan::StreamError {
            message: "nonfinite logits",
        },
    });
    let err2 = run_protocol(&ProtocolConfig::new(&err_sse.endpoint)).unwrap_err();
    assert!(
        matches!(err2, ProtocolError::Server(ref s) if s.contains("nonfinite logits")),
        "{err2}"
    );
}

#[test]
fn server_plan_and_metrics_parsers_extract_sessions_honestly() {
    let plan = parse_server_plan(
        "info\n{\"sessions\":14,\"batch\":4,\"max_context\":65536,\"planned_bytes\":1234}\n",
    )
    .unwrap();
    assert_eq!(plan.sessions, 14);
    assert_eq!(plan.max_context, 65_536);

    assert_eq!(
        parse_metrics_sessions("ragon:sessions{model_name=\"x\"} 10.000000\n", Some(196_608)),
        Some(10)
    );
    assert_eq!(
        parse_metrics_sessions("sglang:max_total_num_tokens 131072\n", Some(65_536)),
        Some(2)
    );
    assert_eq!(parse_metrics_sessions("# empty\n", Some(65_536)), None);

    // §7.6: an estimated ('E') cell in the table never triggers the slow hint.
    let table = FitTable::embedded();
    let amd64_raw = RawProbes {
        os: "windows".into(),
        os_version: Some("10.0.26100".into()),
        os_display: "Windows 11".into(),
        cpu_brand: Some("AMD Ryzen AI Max+ 395".into()),
        gpu_names: vec![],
        pci_devices: vec![],
        gpu_cores: None,
        memory_bytes: Some(64 * 1_073_741_824),
        disk_free_gb: Some(200),
    };
    let (amd64_facts, _) = evaluate_facts(&table, &amd64_raw);
    let slow_res = ragon_card::ProtocolResult {
        first_token_s: StepOutcome::Measured(5.0),
        reading: StepOutcome::Measured((100.0, 8000)),
        writing_tps: StepOutcome::Measured(10.0),
        four_streams_tps: None,
        conversations: Some(2),
    };
    let card = Card::from_parts(&amd64_facts, &slow_res, "0.9.10", Some("2026-12-04"));
    let cmp = compare_with_table(&card, &table, &amd64_facts);
    assert!(cmp.matched_row);
    assert_eq!(cmp.hint, None, "64 GB AMD row is kind='E', not 'M'");
}

#[test]
fn save_card_numbers_same_day_runs_and_keeps_only_last_twenty() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("cards");
    let table = FitTable::embedded();
    let facts = gb10_facts(&table);
    let res = ragon_card::ProtocolResult {
        first_token_s: StepOutcome::Measured(2.1),
        reading: StepOutcome::Measured((1950.0, 8000)),
        writing_tps: StepOutcome::Measured(68.4),
        four_streams_tps: None,
        conversations: Some(10),
    };

    // Three saves on the same day get <date>, <date>-2, <date>-3.
    let c0 = Card::from_parts(&facts, &res, "0.9.10", Some("2026-12-01"));
    let s1 = save_card(&c0, &dir).unwrap();
    // Simulate an image file written beside the first card (R9 compatibility).
    std::fs::write(dir.join(format!("{}.png", s1.stem)), b"fake-png").unwrap();
    let s2 = save_card(&c0, &dir).unwrap();
    let s3 = save_card(&c0, &dir).unwrap();
    assert_eq!(s1.stem, "ragon-card-2026-12-01");
    assert_eq!(s2.stem, "ragon-card-2026-12-01-2");
    assert_eq!(s3.stem, "ragon-card-2026-12-01-3");

    // Save 22 more across later days (total 25 stems) -> oldest 5 pruned, newest 20 kept.
    for day in 2..=23 {
        let date = format!("2026-12-{day:02}");
        let card = Card::from_parts(&facts, &res, "0.9.10", Some(&date));
        save_card(&card, &dir).unwrap();
    }

    assert!(!dir.join("ragon-card-2026-12-01.txt").exists());
    assert!(!dir.join("ragon-card-2026-12-01.png").exists());
    assert!(!dir.join("ragon-card-2026-12-01-2.txt").exists());
    assert!(!dir.join("ragon-card-2026-12-01-3.txt").exists());
    assert!(!dir.join("ragon-card-2026-12-02.txt").exists());
    assert!(!dir.join("ragon-card-2026-12-03.txt").exists());
    assert!(dir.join("ragon-card-2026-12-04.txt").exists());
    assert!(dir.join("ragon-card-2026-12-23.json").exists());

    let txt_count = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("txt"))
        .count();
    assert_eq!(txt_count, 20);

    // Check data folder rules across Windows and Unix.
    assert_eq!(
        cards_dir_for(true, &|k| match k {
            "LOCALAPPDATA" => Some(OsString::from(r"D:\Data\Local\")),
            _ => None,
        }),
        Some(std::path::PathBuf::from(r"D:\Data\Local\ragon\cards"))
    );
    assert_eq!(
        cards_dir_for(false, &|k| match k {
            "HOME" => Some(OsString::from("/var/empty-home")),
            _ => None,
        }),
        Some(std::path::PathBuf::from("/var/empty-home/.local/share/ragon/cards"))
    );
}
