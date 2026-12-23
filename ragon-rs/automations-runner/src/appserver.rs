//! A JSON-RPC client over the stdio of `ragon app-server` (§4.4 step 4).
//!
//! The wire is one JSON object per line, in both directions. The client is generic over a
//! [`Transport`] so the protocol is tested against a stub app-server; [`ChildTransport`] is the
//! real process.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// What a read from the transport gave.
#[derive(Debug)]
pub enum Recv {
    /// One message.
    Msg(Value),
    /// One malformed or oversized frame was discarded.
    SkippedFrame,
    /// Nothing arrived in time.
    Timeout,
    /// The other side is gone.
    Closed,
}

/// A line-oriented connection to an app-server.
pub trait Transport {
    /// Sends one message.
    fn send(&mut self, msg: &Value) -> std::io::Result<()>;
    /// Waits up to `timeout` for one message.
    fn recv(&mut self, timeout: Duration) -> Recv;
}

/// An in-memory transport: the stub app-server of the tests holds the other ends.
pub struct ChannelTransport {
    /// Messages to the server.
    pub tx: Sender<Value>,
    /// Messages from the server.
    pub rx: Receiver<Value>,
}

impl Transport for ChannelTransport {
    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        self.tx
            .send(msg.clone())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "server gone"))
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        match self.rx.recv_timeout(timeout) {
            Ok(v) => Recv::Msg(v),
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }
}

/// The real `ragon app-server` child; a reader thread turns its stdout lines into messages.
pub struct ChildTransport {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Recv>,
}

/// The longest line read from the app-server. The largest item the pinned Codex completes carries
/// 1 MiB of command output (`UNIFIED_EXEC_OUTPUT_MAX_BYTES`) or of an MCP result's preview
/// (`MCP_TOOL_CALL_EVENT_RESULT_MAX_BYTES`), and JSON writes one byte of it as up to six
/// (`\u001b`): a little over 6 MiB. The rest is room for the item's other fields, such as a
/// command or a patch.
const MAX_FRAME_BYTES: u64 = 32 * 1024 * 1024;

fn receive_messages(mut input: impl BufRead, tx: mpsc::SyncSender<Recv>) -> std::io::Result<()> {
    use std::io::Read;

    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut input).take(MAX_FRAME_BYTES + 1).read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(());
        }
        let message = if n as u64 > MAX_FRAME_BYTES {
            // Discard the rest of this frame with no further allocation. Its tail
            // must never be treated as a separate JSON-RPC message.
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            Recv::SkippedFrame
        } else {
            serde_json::from_slice(&line).map_or(Recv::SkippedFrame, Recv::Msg)
        };
        if tx.send(message).is_err() {
            return Ok(());
        }
    }
}

impl ChildTransport {
    /// Starts `argv` with `env` added, in `cwd`, stdin and stdout piped; stderr goes to the caller's.
    pub fn spawn(
        argv: &[OsString],
        env: &[(String, String)],
        cwd: &std::path::Path,
    ) -> std::io::Result<ChildTransport> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::other("empty command"))?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            let _ = receive_messages(BufReader::new(stdout), tx);
        });
        Ok(ChildTransport { child, stdin, rx })
    }

    /// Kills the child (by its own handle) and reaps it.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Transport for ChildTransport {
    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        let mut line = msg.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes())?;
        self.stdin.flush()
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        match self.rx.recv_timeout(timeout) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }
}

impl Drop for ChildTransport {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A message from the server that is not the answer to a request.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// A notification: no id.
    Notification { method: String, params: Value },
    /// A request the client must answer.
    Request { id: Value, method: String, params: Value },
}

/// Why a request did not get its answer.
#[derive(Debug, PartialEq, Eq)]
pub enum RpcError {
    /// The server answered with an error.
    Server(String),
    /// The server closed the connection.
    Closed,
    /// No answer before the deadline.
    Timeout,
    /// The write failed.
    Io(String),
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Server(m) => write!(f, "app-server error: {m}"),
            RpcError::Closed => write!(f, "app-server closed the connection"),
            RpcError::Timeout => write!(f, "app-server did not answer in time"),
            RpcError::Io(m) => write!(f, "app-server write failed: {m}"),
        }
    }
}

/// The client: numbered requests, and a queue of what arrived meanwhile.
pub struct Client<T: Transport> {
    transport: T,
    next_id: u64,
    pending: VecDeque<Incoming>,
    skipped_frame: bool,
}

impl<T: Transport> Client<T> {
    /// Wraps a transport.
    pub fn new(transport: T) -> Client<T> {
        Client {
            transport,
            next_id: 1,
            pending: VecDeque::new(),
            skipped_frame: false,
        }
    }

    /// The transport, for the caller that owns the process.
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Whether a frame was discarded before the client could identify its contents.
    pub(crate) fn skipped_frame(&self) -> bool {
        self.skipped_frame
    }

    /// Sends a request and waits for its answer; other messages are queued for [`Client::next`].
    pub fn request(&mut self, method: &str, params: Value, wait: Duration) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or_else(|| RpcError::Io("request id limit reached".into()))?;
        self.transport
            .send(&json!({"id": id, "method": method, "params": params}))
            .map_err(|e| RpcError::Io(e.to_string()))?;
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RpcError::Timeout);
            }
            match self.transport.recv(left) {
                Recv::Closed => return Err(RpcError::Closed),
                Recv::Timeout => return Err(RpcError::Timeout),
                Recv::SkippedFrame => self.skipped_frame = true,
                Recv::Msg(msg) => {
                    if msg.get("id") == Some(&json!(id)) && msg.get("method").is_none() {
                        if let Some(err) = msg.get("error") {
                            let text = err.get("message").and_then(Value::as_str).unwrap_or("error");
                            return Err(RpcError::Server(text.to_owned()));
                        }
                        return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                    }
                    self.queue(msg)?;
                }
            }
        }
    }

    /// Sends a request and does not wait for the answer (`turn/interrupt`).
    pub fn fire(&mut self, method: &str, params: Value) -> Result<(), RpcError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or_else(|| RpcError::Io("request id limit reached".into()))?;
        self.transport
            .send(&json!({"id": id, "method": method, "params": params}))
            .map_err(|e| RpcError::Io(e.to_string()))
    }

    /// Sends a notification (no answer).
    pub fn notify(&mut self, method: &str, params: Option<Value>) -> Result<(), RpcError> {
        let mut msg = json!({"method": method});
        if let Some(p) = params {
            msg["params"] = p;
        }
        self.transport.send(&msg).map_err(|e| RpcError::Io(e.to_string()))
    }

    /// Answers a server request.
    pub fn respond(&mut self, id: &Value, result: Value) -> Result<(), RpcError> {
        self.transport
            .send(&json!({"id": id, "result": result}))
            .map_err(|e| RpcError::Io(e.to_string()))
    }

    /// Answers a server request with an error.
    pub fn respond_error(&mut self, id: &Value, code: i64, message: &str) -> Result<(), RpcError> {
        self.transport
            .send(&json!({"id": id, "error": {"code": code, "message": message}}))
            .map_err(|e| RpcError::Io(e.to_string()))
    }

    /// The next notification or server request, from the queue or the wire.
    pub fn next(&mut self, wait: Duration) -> Result<Incoming, RpcError> {
        if let Some(m) = self.pending.pop_front() {
            return Ok(m);
        }
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.transport.recv(left) {
                Recv::Closed => return Err(RpcError::Closed),
                Recv::Timeout => return Err(RpcError::Timeout),
                Recv::SkippedFrame => self.skipped_frame = true,
                Recv::Msg(msg) => {
                    self.queue(msg)?;
                    if let Some(m) = self.pending.pop_front() {
                        return Ok(m);
                    }
                }
            }
        }
    }

    fn queue(&mut self, msg: Value) -> Result<(), RpcError> {
        if self.pending.len() >= 64 {
            self.pending.clear();
            return Err(RpcError::Io("pending notification limit reached".into()));
        }
        let method = msg.get("method").and_then(Value::as_str).map(str::to_owned);
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        match (method, msg.get("id")) {
            (Some(method), Some(id)) => self.pending.push_back(Incoming::Request {
                id: id.clone(),
                method,
                params,
            }),
            (Some(method), None) => self.pending.push_back(Incoming::Notification { method, params }),
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_chunked_line_is_drained_without_forwarding_even_a_valid_suffix() {
        let payload = format!("{}{{}}\n{{}}\n", " ".repeat(MAX_FRAME_BYTES as usize + 1));
        let input = BufReader::with_capacity(1027, payload.as_bytes());
        let (tx, rx) = mpsc::sync_channel(2);
        receive_messages(input, tx).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Recv::SkippedFrame)));
        assert!(matches!(rx.try_recv(), Ok(Recv::Msg(msg)) if msg == json!({})));
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    }

    #[test]
    fn the_largest_command_output_fits_whatever_its_bytes() {
        for byte in ["\n", "\u{1b}", "\u{fffd}"] {
            let event = json!({"method": "item/completed", "params": {"item": {
                "type": "commandExecution", "aggregatedOutput": byte.repeat(1024 * 1024)}}});
            let payload = format!("{event}\n");
            let (tx, rx) = mpsc::sync_channel(2);
            receive_messages(payload.as_bytes(), tx).unwrap();
            assert!(matches!(rx.try_recv(), Ok(Recv::Msg(msg)) if msg == event));
        }
    }
}
