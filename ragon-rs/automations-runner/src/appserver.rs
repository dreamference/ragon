//! A JSON-RPC client over the stdio of `ragon app-server` (§4.4 step 4).
//!
//! The wire is one JSON object per line, in both directions. The client is generic over a
//! [`Transport`] so the protocol is tested against a stub app-server; [`ChildTransport`] is the
//! real process.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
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
    /// The limit that ended the other side, when it is one of ours that a limit ended.
    fn ended_by(&self) -> Option<String> {
        None
    }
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
    #[cfg(unix)]
    contained: Option<crate::contain::Contained>,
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
        Self::start(argv, env, cwd, |_| {})
    }

    /// As [`ChildTransport::spawn`], in a process group of its own that `caps` holds (contain.rs).
    #[cfg(unix)]
    pub fn spawn_contained(
        argv: &[OsString],
        env: &[(String, String)],
        cwd: &std::path::Path,
        caps: crate::contain::Caps,
    ) -> std::io::Result<ChildTransport> {
        use std::os::unix::process::CommandExt;
        let mut started = Self::start(argv, env, cwd, |command| {
            command.process_group(0);
        })?;
        // Without its limits no run goes on: the error drops, and so kills, the app-server.
        started.contained = Some(crate::contain::Contained::hold(&started.child, caps)?);
        Ok(started)
    }

    fn start(
        argv: &[OsString],
        env: &[(String, String)],
        cwd: &std::path::Path,
        prepare: impl FnOnce(&mut Command),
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
        prepare(&mut cmd);
        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let (tx, rx) = mpsc::sync_channel(8);
        std::thread::spawn(move || {
            let _ = receive_messages(BufReader::new(stdout), tx);
        });
        Ok(ChildTransport {
            child,
            stdin,
            rx,
            #[cfg(unix)]
            contained: None,
        })
    }

    /// Kills the child (by its own handle), with everything it started when it is contained, and reaps it.
    pub fn kill(&mut self) {
        #[cfg(unix)]
        if let Some(contained) = &mut self.contained {
            contained.end();
        }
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

    #[cfg(unix)]
    fn ended_by(&self) -> Option<String> {
        self.contained.as_ref()?.reason()
    }
}

impl Drop for ChildTransport {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Whether `codex_home` is the user's own home, `~/.ragon`. A path through a link names the folder it
/// leads to; a folder that is not there yet is compared by the one that would hold it.
pub fn is_owner_home(codex_home: &Path, home: &Path) -> bool {
    let real = |path: &Path| {
        path.canonicalize().ok().or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
    };
    let own = home.join(".ragon");
    codex_home == own || real(codex_home).is_some_and(|path| Some(path) == real(&own))
}

/// Candidate local `ragon app-server` sockets for `codex_home`.
///
/// Mirrors `ragon_web_server::app_server::socket_for`: only the machine owner's `~/.ragon` home
/// may connect to `$XDG_RUNTIME_DIR/ragon/app-server.sock`; a second home uses its own state dir.
pub fn candidate_sockets(
    codex_home: &Path,
    home: Option<&Path>,
    explicit_socket: Option<&Path>,
) -> Vec<PathBuf> {
    if let Some(sock) = explicit_socket.filter(|p| !p.as_os_str().is_empty()) {
        return vec![sock.to_path_buf()];
    }
    #[cfg(unix)]
    {
        let is_owner_home = home.is_some_and(|h| is_owner_home(codex_home, h));
        let web_sock = if is_owner_home {
            match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
                Some(dir) => PathBuf::from(dir).join("ragon/app-server.sock"),
                None => codex_home.join("web/run/app-server.sock"),
            }
        } else {
            codex_home.join("web/run/app-server.sock")
        };
        vec![
            web_sock,
            codex_home.join("app-server-control/app-server-control.sock"),
        ]
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        vec![codex_home.join("web/run/app-server.endpoint")]
    }
}

/// A WebSocket JSON-RPC client connected to an already-running local `ragon app-server` socket.
///
/// Dropping [`SocketTransport`] closes only this client's WebSocket session and leaves the shared
/// server running for open browser tabs and future turns.
pub struct SocketTransport {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    rx: Receiver<Value>,
}

const MAX_WS_FRAME_BYTES: usize = 16 * 1024 * 1024;

fn write_masked_ws_frame(writer: &mut dyn Write, opcode: u8, payload: &[u8]) -> std::io::Result<()> {
    let mask = [0x53u8, 0x9a, 0x1c, 0xe7];
    let mut head = Vec::with_capacity(14);
    head.push(0x80 | (opcode & 0x0f));
    if payload.len() < 126 {
        head.push(0x80 | (payload.len() as u8));
    } else if payload.len() <= u16::MAX as usize {
        head.push(0x80 | 126);
        head.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        head.push(0x80 | 127);
        head.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    head.extend_from_slice(&mask);
    writer.write_all(&head)?;
    let masked: Vec<u8> = payload
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ mask[i & 3])
        .collect();
    writer.write_all(&masked)?;
    writer.flush()
}

impl SocketTransport {
    /// Connects to an explicit Unix WebSocket socket (or Windows endpoint file).
    pub fn connect(endpoint: &Path) -> std::io::Result<SocketTransport> {
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixStream;
            let stream = UnixStream::connect(endpoint)?;
            stream.set_read_timeout(Some(Duration::from_secs(15)))?;
            stream.set_write_timeout(Some(Duration::from_secs(15)))?;
            let writer_stream = stream.try_clone()?;
            let mut reader = BufReader::new(stream);
            let mut writer: Box<dyn Write + Send> = Box::new(writer_stream);
            Self::handshake(&mut reader, &mut *writer, None)?;
            reader.get_mut().set_read_timeout(None)?;
            Ok(Self::from_parts(reader, writer))
        }
        #[cfg(not(unix))]
        {
            use std::net::{Ipv4Addr, SocketAddr, TcpStream};
            let port: u16 = std::fs::read_to_string(endpoint)?
                .trim()
                .parse()
                .map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid endpoint port")
                })?;
            let token = std::fs::read_to_string(endpoint.with_extension("token"))?;
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
            stream.set_read_timeout(Some(Duration::from_secs(15)))?;
            stream.set_write_timeout(Some(Duration::from_secs(15)))?;
            let writer_stream = stream.try_clone()?;
            let mut reader = BufReader::new(stream);
            let mut writer: Box<dyn Write + Send> = Box::new(writer_stream);
            Self::handshake(&mut reader, &mut *writer, Some(token.trim()))?;
            reader.get_mut().set_read_timeout(None)?;
            Ok(Self::from_parts(reader, writer))
        }
    }

    /// Tries each candidate local `app-server` socket for `codex_home`, returning the first live connection.
    pub fn connect_for_home(
        codex_home: &Path,
        home: Option<&Path>,
        explicit_socket: Option<&Path>,
    ) -> Option<SocketTransport> {
        for candidate in candidate_sockets(codex_home, home, explicit_socket) {
            if !candidate.exists() {
                continue;
            }
            if let Ok(transport) = Self::connect(&candidate) {
                return Some(transport);
            }
        }
        None
    }

    fn handshake<R: Read>(
        reader: &mut BufReader<R>,
        writer: &mut dyn Write,
        bearer: Option<&str>,
    ) -> std::io::Result<()> {
        let auth = bearer
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        let req = format!(
            "GET / HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{auth}\r\n"
        );
        writer.write_all(req.as_bytes())?;
        writer.flush()?;

        let mut status = String::new();
        reader.read_line(&mut status)?;
        if !status.starts_with("HTTP/1.1 101") && !status.starts_with("HTTP/1.0 101") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                format!("unexpected WebSocket handshake status: {}", status.trim()),
            ));
        }
        let mut header_bytes = 0usize;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line)?;
            header_bytes = header_bytes.saturating_add(n);
            if n == 0 || header_bytes > 16 * 1024 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "incomplete WebSocket handshake headers",
                ));
            }
            if line == "\r\n" || line == "\n" {
                return Ok(());
            }
        }
    }

    fn from_parts<R: Read + Send + 'static>(
        mut reader: BufReader<R>,
        writer: Box<dyn Write + Send>,
    ) -> SocketTransport {
        let writer = Arc::new(Mutex::new(writer));
        let pong_writer = writer.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut assembled = Vec::new();
            loop {
                let mut h = [0u8; 2];
                if reader.read_exact(&mut h).is_err() {
                    break;
                }
                let fin = (h[0] & 0x80) != 0;
                let opcode = h[0] & 0x0f;
                let masked = (h[1] & 0x80) != 0;
                let mut len = (h[1] & 0x7f) as usize;
                if len == 126 {
                    let mut ext = [0u8; 2];
                    if reader.read_exact(&mut ext).is_err() {
                        break;
                    }
                    len = u16::from_be_bytes(ext) as usize;
                } else if len == 127 {
                    let mut ext = [0u8; 8];
                    if reader.read_exact(&mut ext).is_err() {
                        break;
                    }
                    let Ok(parsed) = usize::try_from(u64::from_be_bytes(ext)) else {
                        break;
                    };
                    len = parsed;
                }
                if len > MAX_WS_FRAME_BYTES {
                    break;
                }
                let mut mask = [0u8; 4];
                if masked && reader.read_exact(&mut mask).is_err() {
                    break;
                }
                let mut data = vec![0u8; len];
                if reader.read_exact(&mut data).is_err() {
                    break;
                }
                if masked {
                    for (i, b) in data.iter_mut().enumerate() {
                        *b ^= mask[i & 3];
                    }
                }
                match opcode {
                    0x8 => break,
                    0x9 => {
                        if let Ok(mut guard) = pong_writer.lock() {
                            let _ = write_masked_ws_frame(&mut **guard, 0xA, &data);
                        }
                    }
                    0xA => {}
                    0x1 | 0x0 => {
                        if assembled.len().saturating_add(data.len()) > MAX_WS_FRAME_BYTES {
                            break;
                        }
                        assembled.extend_from_slice(&data);
                        if fin {
                            if let Ok(text) = std::str::from_utf8(&assembled)
                                && let Ok(v) = serde_json::from_str::<Value>(text)
                                && tx.send(v).is_err()
                            {
                                break;
                            }
                            assembled.clear();
                        }
                    }
                    _ => {}
                }
            }
        });
        SocketTransport { writer, rx }
    }
}

impl Transport for SocketTransport {
    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        let text = msg.to_string();
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| std::io::Error::other("socket writer poisoned"))?;
        write_masked_ws_frame(&mut **guard, 0x1, text.as_bytes())
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        match self.rx.recv_timeout(timeout) {
            Ok(v) => Recv::Msg(v),
            Err(RecvTimeoutError::Timeout) => Recv::Timeout,
            Err(RecvTimeoutError::Disconnected) => Recv::Closed,
        }
    }
}

impl Drop for SocketTransport {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.writer.lock() {
            let _ = write_masked_ws_frame(&mut **guard, 0x8, &[]);
        }
    }
}

/// Either a spawned stdio `ragon app-server` child or a WebSocket connection to the shared local one.
pub enum RuntimeTransport {
    Child(ChildTransport),
    Socket(SocketTransport),
}

impl Transport for RuntimeTransport {
    fn send(&mut self, msg: &Value) -> std::io::Result<()> {
        match self {
            RuntimeTransport::Child(c) => c.send(msg),
            RuntimeTransport::Socket(s) => s.send(msg),
        }
    }

    fn recv(&mut self, timeout: Duration) -> Recv {
        match self {
            RuntimeTransport::Child(c) => c.recv(timeout),
            RuntimeTransport::Socket(s) => s.recv(timeout),
        }
    }

    fn ended_by(&self) -> Option<String> {
        match self {
            RuntimeTransport::Child(c) => c.ended_by(),
            RuntimeTransport::Socket(s) => s.ended_by(),
        }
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
