//! Drives `ragon-browser`'s tool dispatcher the way `ragon browser serve` wires it: an MCP client
//! over a Unix socket pair, a turn owner the server watches, and the user's answers to its
//! questions. Taken from the `BK4` smoke test's client so both speak the same way.

use ragon_browser::act_tools::ActDispatcher;
use ragon_browser::mcp::run_with_elicitor;
use ragon_browser::mutations::MutationGate;
use ragon_browser::read_tools::{BrowserDispatcher, BrowserRuntime, BrowserSession, ConfigNavigationGate};
use ragon_browser::turn;
use serde_json::{Value, json};
use std::io::{BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TURN_ID: &str = "turn-1";
const THREAD_ID: &str = "thr-1";

/// The owner of a turn: the server watches its socket to learn the turn is alive.
pub struct TurnOwner {
    _watchers: Arc<Mutex<Vec<UnixStream>>>,
}

impl TurnOwner {
    pub fn start(channel: &str, turn_id: &str) -> Self {
        let path = turn::socket_path(channel, turn_id).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&path).unwrap();
        let watchers: Arc<Mutex<Vec<UnixStream>>> = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&watchers);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let held = Arc::clone(&held);
                std::thread::spawn(move || {
                    let mut signal = [0u8];
                    if stream.read_exact(&mut signal).is_err() {
                        return;
                    }
                    let _ = stream.write_all(&signal);
                    if signal[0] == turn::WATCH {
                        held.lock().unwrap().push(stream);
                    }
                });
            }
        });
        Self { _watchers: watchers }
    }
}

struct LineSink {
    buffer: Vec<u8>,
    lines: Sender<String>,
}

impl Write for LineSink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let _ = self.lines.send(String::from_utf8_lossy(&line[..line.len() - 1]).into_owned());
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// One MCP client: one `tools/call` at a time, questions answered from `answer`.
pub struct Client {
    input: UnixStream,
    lines: Receiver<String>,
    next_id: u64,
    /// What the user "answers" to every question: `deny` or `once`.
    pub answer: String,
    /// `true` answers every question the way `ragon exec` does with nobody there: `decline`.
    pub unattended: bool,
    /// `(text, answer)`: a question whose message contains `text` gets `answer` instead of
    /// `answer` above (for a person who allows the origin and denies the carry-over).
    pub rules: Vec<(String, String)>,
    /// The prompts the server showed, in order.
    pub prompts: Vec<String>,
    /// Every tool result's text, in order: what the model would have read.
    pub outputs: Vec<String>,
}

impl Client {
    pub fn call(&mut self, tool: &str, arguments: Value) -> Value {
        use std::time::Instant;
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {
                "name": tool, "arguments": arguments,
                "_meta": {"threadId": THREAD_ID,
                          "x-codex-turn-metadata": {"thread_id": THREAD_ID, "turn_id": TURN_ID}},
            },
        });
        writeln!(self.input, "{request}").unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no reply to {tool} within 60 s"));
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["method"] == "elicitation/create" {
                self.prompts.push(message["params"].to_string());
                let reply = if self.unattended {
                    json!({"jsonrpc": "2.0", "id": message["id"], "result": {"action": "decline"}})
                } else {
                    let question = message["params"]["message"].as_str().unwrap_or_default();
                    let decision = self
                        .rules
                        .iter()
                        .find(|(text, _)| question.contains(text.as_str()))
                        .map_or(self.answer.clone(), |(_, answer)| answer.clone());
                    json!({
                        "jsonrpc": "2.0", "id": message["id"],
                        "result": {"action": "accept", "content": {"decision": decision}},
                    })
                };
                writeln!(self.input, "{reply}").unwrap();
                continue;
            }
            if message["id"] == json!(id) {
                let result = message["result"].clone();
                self.outputs.push(result.to_string());
                return result;
            }
        }
    }

    pub fn text(result: &Value) -> String {
        result["content"]
            .as_array()
            .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default()
    }
}

/// A dispatcher over an attached (or any) runtime and the client that drives it.
pub struct McpSession {
    pub client: Client,
    pub dispatcher: Arc<BrowserDispatcher<ConfigNavigationGate>>,
    server: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    _owner: TurnOwner,
    _root: tempfile::TempDir,
}

impl McpSession {
    pub fn start(runtime: BrowserRuntime) -> Self {
        let root = tempfile::Builder::new()
            .tempdir_in(std::env::temp_dir().canonicalize().unwrap())
            .unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let codex_home = root.path().join("codex-home");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::set_permissions(&codex_home, std::fs::Permissions::from_mode(0o700)).unwrap();
        let channel_dir = root.path().join("0123456789abcdef01234567").to_string_lossy().into_owned();
        let owner = TurnOwner::start(&channel_dir, TURN_ID);
        let requirements = codex_home.join("requirements.toml");
        let gate = ConfigNavigationGate::with_airgap_reader(codex_home.clone(), requirements.clone(), |_| {
            ragon_airgapped::Level::Off
        });
        let dispatcher = Arc::new(BrowserDispatcher::with_session_and_gate(
            codex_home.clone(),
            BrowserSession::with_runtime(runtime),
            gate,
        ));
        let act = Arc::new(ActDispatcher::with_action_gate(MutationGate::with_origin_gate(
            codex_home,
            requirements,
            dispatcher.shared_origin_gate(),
        )));
        let (input_server, input_client) = UnixStream::pair().unwrap();
        let (lines_tx, lines_rx) = channel();
        let server = {
            let dispatcher = Arc::clone(&dispatcher);
            std::thread::spawn(move || {
                run_with_elicitor(
                    BufReader::new(input_server),
                    LineSink { buffer: Vec::new(), lines: lines_tx },
                    Some(channel_dir),
                    Duration::from_secs(60),
                    |name, arguments, call| {
                        dispatcher
                            .dispatch_read_tool(name, arguments, call)
                            .or_else(|| act.dispatch_act_tool(&dispatcher, name, arguments, call))
                            .unwrap_or_else(|| ragon_browser::mcp::ToolOutput::error("not implemented"))
                    },
                )
            })
        };
        let client = Client {
            input: input_client,
            lines: lines_rx,
            next_id: 0,
            answer: "deny".into(),
            unattended: false,
            rules: Vec::new(),
            prompts: Vec::new(),
            outputs: Vec::new(),
        };
        Self { client, dispatcher, server: Some(server), _owner: owner, _root: root }
    }

    pub fn ask_on_new_sites(&self) {
        let policy = self._root.path().join("codex-home/browser-policy.toml");
        std::fs::write(policy, "new_sites = 'ask'\n").unwrap();
    }

    /// Ends the session: closes the client's side so the server returns, and waits for it.
    /// Returns every tool output the client saw.
    pub fn finish(mut self) -> Vec<String> {
        let _ = self.client.call("browser_close", json!({}));
        let outputs = std::mem::take(&mut self.client.outputs);
        let McpSession { client, dispatcher, server, .. } = self;
        drop(client);
        if let Some(server) = server {
            let _ = server.join();
        }
        drop(dispatcher);
        outputs
    }
}
