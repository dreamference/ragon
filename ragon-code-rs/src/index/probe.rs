//! Read a serving node's public load status or check whether its local container is loading.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Stdio;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelState {
    /// Serving, with no request running or queued.
    Idle,
    /// Serving a request.
    Busy,
    /// A model container exists but does not answer: its weights are being loaded.
    Loading,
    /// No model server at all; counts as idle.
    Absent,
}

pub trait Probe {
    fn state(&self) -> ModelState;
}

/// The real probe: HTTP to the model server, `docker ps` for the container.
pub struct HttpProbe {
    pub base_url: String,
    /// Whether to ask docker for a loading container when nothing answers (off in tests).
    pub docker: bool,
}

impl HttpProbe {
    pub fn new(base_url: &str) -> Self {
        HttpProbe {
            base_url: base_url.to_string(),
            docker: true,
        }
    }
}

/// The gauges of running and of queued requests, each for both engines.
const GAUGES: [[&str; 2]; 2] = [
    ["sglang:num_running_reqs", "vllm:num_requests_running"],
    ["sglang:num_queue_reqs", "vllm:num_requests_waiting"],
];

impl Probe for HttpProbe {
    fn state(&self) -> ModelState {
        self.state_after_quiet(Duration::ZERO)
    }
}

impl HttpProbe {
    /// Require the node's own idle age when the caller has a quiet window.
    pub fn state_after_quiet(&self, quiet: Duration) -> ModelState {
        match http_get(&self.base_url, "/v1/models") {
            Some((200, body)) => {
                let models = serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default();
                let idle = match models.get("ragon_node_status") {
                    Some(status) => {
                        status["running_requests"].as_u64() == Some(0)
                            && status["queued_requests"].as_u64() == Some(0)
                            && status["idle_seconds"]
                                .as_u64()
                                .is_some_and(|age| Duration::from_secs(age) >= quiet)
                    }
                    // `ragon update` leaves an older gate running, and `--no-gate` has none. The
                    // gauges carry no idle age, so they cannot satisfy a quiet window.
                    None => quiet.is_zero() && self.local() && self.gauges_idle(),
                };
                if idle {
                    ModelState::Idle
                } else {
                    ModelState::Busy
                }
            }
            Some(_) => ModelState::Loading,
            None if self.docker && !self.local() => ModelState::Busy,
            None if self.docker && model_container_present() => ModelState::Loading,
            None => ModelState::Absent,
        }
    }

    /// Whether the engine's own `/metrics` says that no request is running and none is queued.
    fn gauges_idle(&self) -> bool {
        matches!(http_get(&self.base_url, "/metrics"), Some((200, body)) if idle(&body))
    }

    fn local(&self) -> bool {
        use std::net::IpAddr;

        let Some(authority) = self
            .base_url
            .strip_prefix("http://")
            .and_then(|url| url.split('/').next())
        else {
            return false;
        };
        let host = if let Some(ipv6) = authority.strip_prefix('[') {
            ipv6.split(']').next().unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }
}

/// Whether a Prometheus text body has a gauge of running and one of queued requests, all at zero.
fn idle(body: &str) -> bool {
    GAUGES.iter().all(|names| {
        let mut values = body
            .lines()
            .filter(|line| names.iter().any(|name| line.starts_with(name)))
            .map(|line| {
                line.rsplit(' ')
                    .next()
                    .and_then(|value| value.parse::<f64>().ok())
            })
            .peekable();
        values.peek().is_some() && values.all(|value| value == Some(0.0))
    })
}

/// A container named like the model server (`dreamference-vllm-<port>`, both engines) exists.
fn model_container_present() -> bool {
    ragon_safegit::programs::start("docker")
        .args([
            "ps",
            "--filter",
            "name=dreamference-vllm-",
            "--format",
            "{{.Names}}",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
        .unwrap_or(false)
}

/// A minimal HTTP/1.1 GET: `(status, body)`, or None when nothing answers within 2 s or the answer
/// passes 16 MiB. A server that never stops sending is cut off after 5 s.
pub fn http_get(base_url: &str, path: &str) -> Option<(u16, String)> {
    get_bounded(base_url, path, Duration::from_secs(5), 16 << 20)
}

/// [`http_get`] with the whole answer read within `deadline`, and at most `cap` bytes of it: the
/// session runs this outside any memory cap, so a server must not be able to fill memory or hold
/// it.
fn get_bounded(
    base_url: &str,
    path: &str,
    deadline: Duration,
    cap: usize,
) -> Option<(u16, String)> {
    let deadline = Instant::now() + deadline;
    let rest = base_url.strip_prefix("http://")?;
    let host_port = rest.split('/').next()?;
    let address = if host_port.contains(':') {
        host_port.to_string()
    } else {
        format!("{host_port}:80")
    };
    let socket = address.to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&socket, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 64 << 10];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        stream
            .set_read_timeout(Some(left.min(Duration::from_secs(2))))
            .ok()?;
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) if response.len() + n > cap => return None,
            Ok(n) => response.extend_from_slice(&chunk[..n]),
        }
    }
    let text = String::from_utf8_lossy(&response);
    let status = text.split_whitespace().nth(1)?.parse().ok()?;
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    Some((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve(body: &'static str, status: u16) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Read the whole request before answering, or closing with unread input resets
                // the connection under the client.
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{address}")
    }

    /// A server that answers the request and then sends `piece` every `pause` until hung up on.
    fn stream_forever(piece: &'static [u8], pause: Duration) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.read(&mut [0u8; 1024]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n");
                while stream.write_all(piece).is_ok() {
                    std::thread::sleep(pause);
                }
            }
        });
        format!("http://{address}")
    }

    #[test]
    fn a_server_that_never_stops_sending_is_cut_off() {
        let flood = stream_forever(&[b'x'; 4096], Duration::ZERO);
        let started = Instant::now();
        assert_eq!(
            get_bounded(&flood, "/metrics", Duration::from_secs(20), 1 << 20),
            None
        );
        let trickle = stream_forever(b"x", Duration::from_millis(50));
        let (status, body) =
            get_bounded(&trickle, "/metrics", Duration::from_millis(400), 1 << 20).unwrap();
        assert_eq!(status, 200);
        assert!(body.len() < 100, "{}", body.len());
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[test]
    fn model_status_holds_unknown_load_and_accepts_zero_queue() {
        let cases = [
            (
                r#"{"ragon_node_status":{"running_requests":0,"queued_requests":0,"idle_seconds":60}}"#,
                ModelState::Idle,
            ),
            (
                r#"{"ragon_node_status":{"running_requests":0,"queued_requests":2,"idle_seconds":60}}"#,
                ModelState::Busy,
            ),
            (
                r#"{"ragon_node_status":{"running_requests":0,"queued_requests":null,"idle_seconds":60}}"#,
                ModelState::Busy,
            ),
        ];
        for (body, expected) in cases {
            let probe = HttpProbe {
                base_url: serve(body, 200),
                docker: false,
            };
            assert_eq!(probe.state(), expected);
        }
    }

    /// A server that answers `/v1/models` and `/metrics` with these bodies (a 404 for None), and the
    /// paths it was asked for.
    fn serve_node(
        models: &'static str,
        metrics: Option<&'static str>,
    ) -> (HttpProbe, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = asked.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let request = String::from_utf8_lossy(&request);
                let path = request.split(' ').nth(1).unwrap_or("").to_string();
                let answer = match path.as_str() {
                    "/v1/models" => Some(models),
                    "/metrics" => metrics,
                    _ => None,
                };
                seen.lock().unwrap().push(path);
                let (status, body) = answer.map_or((404, ""), |body| (200, body));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let probe = HttpProbe {
            base_url,
            docker: false,
        };
        (probe, asked)
    }

    /// `ragon update` replaces this program and leaves the running gate, and `server start
    /// --no-gate` has none: both answer a model list without a status (#5568).
    #[test]
    fn a_local_server_without_a_status_is_read_from_its_gauges() {
        let list = r#"{"object":"list","data":[{"id":"ragon"}]}"#;
        let cases = [
            (Some("sglang:num_running_reqs{m=\"q\"} 0.0\nsglang:num_queue_reqs{m=\"q\"} 0.0\n"), ModelState::Idle),
            (Some("vllm:num_requests_running{m=\"q\"} 0.0\nvllm:num_requests_waiting{m=\"q\"} 0.0\n"), ModelState::Idle),
            (Some("# HELP x\nsglang:num_running_reqs{m=\"q\"} 1.0\nsglang:num_queue_reqs{m=\"q\"} 0.0\n"), ModelState::Busy),
            (Some("vllm:num_requests_running{m=\"q\"} 0.0\nvllm:num_requests_waiting{m=\"q\"} 3\n"), ModelState::Busy),
            // A load that is not told is unknown, which is not idle.
            (Some("vllm:num_requests_running{m=\"q\"} 0.0\n"), ModelState::Busy),
            (Some(""), ModelState::Busy),
            (None, ModelState::Busy),
        ];
        for (metrics, expected) in cases {
            let (probe, asked) = serve_node(list, metrics);
            assert_eq!(probe.state(), expected, "{metrics:?}");
            assert_eq!(*asked.lock().unwrap(), ["/v1/models", "/metrics"]);
        }
        // The gauges give no idle age, so they never satisfy a quiet window.
        let (probe, _) = serve_node(list, cases[0].0);
        assert_eq!(
            probe.state_after_quiet(Duration::from_secs(1)),
            ModelState::Busy
        );
    }

    #[test]
    fn a_status_of_unknown_load_is_not_read_from_the_gauges() {
        let status = r#"{"ragon_node_status":{"running_requests":null,"queued_requests":null,"idle_seconds":null}}"#;
        let (probe, asked) = serve_node(status, Some("sglang:num_running_reqs 0.0\n"));
        assert_eq!(probe.state(), ModelState::Busy);
        assert_eq!(*asked.lock().unwrap(), ["/v1/models"]);
    }

    #[test]
    fn only_a_loopback_address_is_local() {
        for (url, local) in [
            ("http://localhost:8000", true),
            ("http://127.0.0.1:8000", true),
            ("http://[::1]:8000", true),
            ("http://node.example:8000", false),
            ("http://192.0.2.7:8000", false),
        ] {
            assert_eq!(HttpProbe::new(url).local(), local, "{url}");
        }
    }

    #[test]
    fn idle_and_busy_over_http() {
        let probe = |url: String| HttpProbe {
            base_url: url,
            docker: false,
        };
        let idle = probe(serve(
            r#"{"ragon_node_status":{"running_requests":0,"queued_requests":0,"idle_seconds":0}}"#,
            200,
        ));
        assert_eq!(idle.state(), ModelState::Idle);
        let busy = probe(serve(
            r#"{"ragon_node_status":{"running_requests":2,"queued_requests":0,"idle_seconds":0}}"#,
            200,
        ));
        assert_eq!(busy.state(), ModelState::Busy);
        let loading = probe(serve("", 503));
        assert_eq!(loading.state(), ModelState::Loading);
        assert_eq!(
            probe("http://127.0.0.1:9".into()).state(),
            ModelState::Absent
        );
    }
}
