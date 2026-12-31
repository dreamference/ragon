//! signal-cli's JSON-RPC interface on stdio (`signal-cli … jsonRpc`; specs/DREAMFERENCE_RAGON_SIGNAL.md
//! §2): one JSON object per line each way. Requests carry an `id` and get a response with it;
//! incoming messages arrive as `receive` notifications.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::process::Child;
use tokio::process::ChildStdin;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use crate::format::Styled;

type Waiters = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

/// How signal-cli is started.
#[derive(Clone, Debug)]
pub struct Launch {
    pub program: std::path::PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Launch {
    pub fn for_config(config: &crate::state::Config, state: &std::path::Path) -> Self {
        let mut launch = Self::json_rpc(config.signal_cli.clone(), &state.join("signal-cli"), &config.account, config.signal_cli_env.clone());
        launch.args.splice(..0, config.signal_cli_args.iter().cloned());
        launch
    }

    /// The daemon's command line: its data under `config`, the account, keys trusted on first use
    /// only (a changed key must be trusted by hand, §5.3), stories, avatars and stickers ignored.
    /// Attachments are downloaded in both modes: signal-cli cannot fetch one later
    /// (`getAttachment` only reads what it already downloaded), so in linked mode the bridge
    /// deletes every attachment but the owner's Note to Self ones as they arrive (§19.1).
    pub fn json_rpc(program: std::path::PathBuf, config: &std::path::Path, account: &str, env: Vec<(String, String)>) -> Launch {
        let args = vec![
            "--config".to_string(),
            config.to_string_lossy().into_owned(),
            "-a".to_string(),
            account.to_string(),
            "--trust-new-identities".to_string(),
            "on-first-use".to_string(),
            "jsonRpc".to_string(),
            "--receive-mode".to_string(),
            "on-start".to_string(),
            "--ignore-stories".to_string(),
            "--ignore-avatars".to_string(),
            "--ignore-stickers".to_string(),
        ];
        Launch { program, args, env }
    }
}

/// Lines in signal-cli's log that mean this device is no longer on the account: unlinked from the
/// phone, or the account registered again (§4.2, "Unlinking"). Matched in lower case. Taken from
/// the exception names signal-cli logs; not yet seen on a real account (§12).
/// Only the server refusing this device's own credentials counts: "not registered" is also what
/// signal-cli logs for a recipient without Signal, which says nothing about this device.
pub const DEAUTHORIZED_MARKERS: &[&str] = &["authorizationfailedexception", "authorization failed"];

pub fn deauthorized(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    DEAUTHORIZED_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// How many notifications, and how many bytes of them, may wait for the daemon. Past either the new
/// notification is dropped and counted (`SignalCli::dropped`): replies share the pipe, so the
/// reader never waits for room.
pub const QUEUE_ITEMS: usize = 4096;
pub const QUEUE_BYTES: usize = 64 * 1024 * 1024;

/// Whether a group is on the owner's allow list; asked in the reader, linked mode only.
pub type GroupFilter = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Called in the reader with the attachment ids of a notification it discards, so the files
/// signal-cli already downloaded for it do not wait for the sweep.
pub type Discard = Arc<dyn Fn(&[String]) + Send + Sync>;

/// Deletes downloaded attachments by id from signal-cli's attachment folder; an id that is a path
/// (a separator or a leading dot) is ignored.
pub fn remove_attachments(dir: &std::path::Path, ids: &[String]) {
    for id in ids.iter().filter(|id| !id.is_empty() && !id.contains('/') && !id.contains('\\') && !id.starts_with('.')) {
        let _ = std::fs::remove_file(dir.join(id));
    }
}

/// The notifications waiting for the daemon, counted in bytes as they leave.
pub struct Notifications {
    rx: mpsc::Receiver<(Value, usize)>,
    bytes: Arc<AtomicUsize>,
}

impl Notifications {
    pub async fn recv(&mut self) -> Option<Value> {
        let (value, size) = self.rx.recv().await?;
        self.bytes.fetch_sub(size, Ordering::Relaxed);
        Some(value)
    }
}

/// A notification no handler would ever act on: receipts, typing, calls, stories, reactions and
/// deletions, other sync messages, and (when `groups` is given) a message of a group the owner has
/// not allowed. Such a notification is discarded in the reader, so a flood of them cannot push the
/// owner's own messages out of the queue.
pub fn is_noise(params: &Value, groups: Option<&GroupFilter>) -> bool {
    let Some(envelope) = params.get("envelope") else { return true };
    let message = envelope
        .get("dataMessage")
        .filter(|d| !d.is_null())
        .or_else(|| envelope.pointer("/syncMessage/sentMessage").filter(|s| !s.is_null()));
    let Some(message) = message else { return true };
    if crate::envelope::is_group(message) {
        let id = message.pointer("/groupInfo/groupId").or_else(|| message.pointer("/groupV2/id")).and_then(Value::as_str).unwrap_or_default();
        return groups.is_some_and(|allowed| !allowed(id));
    }
    let active = |name: &str| message.get(name).is_some_and(|v| !v.is_null());
    active("reaction") || active("remoteDelete")
}

/// A running signal-cli.
pub struct SignalCli {
    /// Notifications dropped because the queue was full; never silent (status.json, owner notice).
    pub dropped: Arc<AtomicU64>,
    /// Set once signal-cli logs that this device is no longer on the account.
    pub deauthorized: Arc<std::sync::atomic::AtomicBool>,
    stdin: tokio::sync::Mutex<ChildStdin>,
    waiters: Waiters,
    next_id: AtomicU64,
    child: tokio::sync::Mutex<Child>,
}

/// One line of a request.
pub fn request_line(id: u64, method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

/// What one line from signal-cli is.
#[derive(Debug, PartialEq)]
pub enum Line {
    Response { id: u64, result: Result<Value, String> },
    /// A `receive` notification's params.
    Receive(Value),
    Other,
}

pub fn classify(line: &str) -> Line {
    let Ok(value) = serde_json::from_str::<Value>(line) else { return Line::Other };
    if let Some(id) = value.get("id").and_then(Value::as_u64)
        && value.get("method").is_none()
    {
        let result = match value.get("error") {
            Some(error) if !error.is_null() => Err(error.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| error.to_string())),
            _ => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
        };
        return Line::Response { id, result };
    }
    if line.len() <= 128 * 1024 && value.get("method").and_then(Value::as_str) == Some("receive") {
        return Line::Receive(value.get("params").cloned().unwrap_or(Value::Null));
    }
    Line::Other
}

// Drain an oversized line through its newline before accepting another frame.
async fn bounded_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R, limit: usize) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut overflow = false;
    loop {
        let buf = reader.fill_buf().await?;
        if buf.is_empty() {
            return Ok((!overflow && !line.is_empty()).then(|| String::from_utf8_lossy(&line).into_owned()));
        }
        let end = buf.iter().position(|&b| b == b'\n');
        let n = end.unwrap_or(buf.len());
        overflow |= n > limit - line.len();
        if !overflow { line.extend_from_slice(&buf[..n]); }
        reader.consume(n + usize::from(end.is_some()));
        if end.is_some() {
            if !overflow { return Ok(Some(String::from_utf8_lossy(&line).into_owned())); }
            line.clear();
            overflow = false;
        }
    }
}

impl SignalCli {
    /// Starts signal-cli; incoming `receive` params arrive on the returned channel, which closes when
    /// signal-cli exits.
    pub fn spawn(launch: &Launch) -> std::io::Result<(SignalCli, Notifications)> {
        Self::spawn_filtered(launch, None, QUEUE_ITEMS, QUEUE_BYTES, None)
    }

    /// `groups`: when given (linked mode), a message of a group it refuses is discarded unread.
    /// `discard`: told the attachment ids of every notification the reader drops (noise, a refused
    /// group, an overflow), so their files go at once.
    pub fn spawn_filtered(launch: &Launch, groups: Option<GroupFilter>, max_items: usize, max_bytes: usize, discard: Option<Discard>) -> std::io::Result<(SignalCli, Notifications)> {
        let mut command = Command::new(&launch.program);
        command.args(&launch.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        for (key, value) in &launch.env {
            command.env(key, value);
        }
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| std::io::Error::other("no stderr"))?;
        let waiters: Waiters = Arc::new(Mutex::new(HashMap::new()));
        let (tx, rx) = mpsc::channel(max_items.max(1));
        let queued = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let (reader_queued, reader_dropped) = (queued.clone(), dropped.clone());
        let reader_waiters = waiters.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout);
            while let Ok(Some(line)) = bounded_line(&mut lines, 32 * 1024 * 1024).await {
                match classify(&line) {
                    Line::Response { id, result } => {
                        let waiter = reader_waiters.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(result);
                        }
                    }
                    Line::Receive(params) => {
                        if is_noise(&params, groups.as_ref()) {
                            if let Some(discard) = &discard {
                                discard(&crate::envelope::attachment_ids(&params));
                            }
                            continue;
                        }
                        // Replies share this pipe. Waiting on a full notification queue could deadlock an RPC call.
                        let size = line.len();
                        if reader_queued.load(Ordering::Relaxed).saturating_add(size) > max_bytes {
                            reader_dropped.fetch_add(1, Ordering::Relaxed);
                            if let Some(discard) = &discard {
                                discard(&crate::envelope::attachment_ids(&params));
                            }
                            continue;
                        }
                        reader_queued.fetch_add(size, Ordering::Relaxed);
                        let ids = discard.as_ref().map(|_| crate::envelope::attachment_ids(&params));
                        if tx.try_send((params, size)).is_err() {
                            reader_queued.fetch_sub(size, Ordering::Relaxed);
                            reader_dropped.fetch_add(1, Ordering::Relaxed);
                            if let (Some(discard), Some(ids)) = (&discard, ids) {
                                discard(&ids);
                            }
                        }
                    }
                    Line::Other => {}
                }
            }
            // signal-cli is gone: every waiting request fails.
            for (_, waiter) in reader_waiters.lock().unwrap_or_else(|p| p.into_inner()).drain() {
                let _ = waiter.send(Err("signal-cli exited".to_string()));
            }
        });
        let deauthorized_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = deauthorized_flag.clone();
        tokio::spawn(async move {
            // signal-cli's own log goes to the journal, line by line; it never carries message text
            // at the default log level.
            let mut lines = BufReader::new(stderr);
            while let Ok(Some(line)) = bounded_line(&mut lines, 64 * 1024).await {
                if deauthorized(&line) {
                    flag.store(true, Ordering::Relaxed);
                }
                eprintln!("signal-cli: {line}");
            }
        });
        let cli = SignalCli {
            dropped,
            deauthorized: deauthorized_flag,
            stdin: tokio::sync::Mutex::new(stdin),
            waiters,
            next_id: AtomicU64::new(1),
            child: tokio::sync::Mutex::new(child),
        };
        Ok((cli, Notifications { rx, bytes: queued }))
    }

    /// One request; waits for its response.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiters.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);
        let mut line = request_line(id, method, &params);
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            if let Err(err) = stdin.write_all(line.as_bytes()).await {
                self.waiters.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                return Err(format!("could not write to signal-cli: {err}"));
            }
            let _ = stdin.flush().await;
        }
        match tokio::time::timeout(std::time::Duration::from_secs(120), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("signal-cli exited".to_string()),
            Err(_) => {
                self.waiters.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                Err(format!("signal-cli did not answer {method} in two minutes"))
            }
        }
    }

    pub async fn kill(&self) {
        let _ = self.child.lock().await.kill().await;
    }
}

/// `send` params for one message to one recipient (by account id), with its styles and files.
pub fn send_params(recipient: &str, message: &Styled, attachments: &[String]) -> Value {
    let mut params = json!({ "recipient": [recipient], "message": message.text });
    if !message.styles.is_empty() {
        params["textStyle"] = json!(message.style_arguments());
    }
    if !attachments.is_empty() {
        params["attachments"] = json!(attachments);
    }
    params
}

/// `send` params for one message into a group, by signal-cli's group id. The caller has already put
/// the answer prefix on it (`group_turns::answer_parts`).
pub fn group_send_params(group: &str, message: &Styled, reply_to: Option<(&str, u64)>) -> Value {
    let mut params = json!({ "groupId": group, "message": message.text });
    if let Some((author, timestamp)) = reply_to {
        params["quoteAuthor"] = json!(author);
        params["quoteTimestamp"] = json!(timestamp);
    }
    if !message.styles.is_empty() {
        params["textStyle"] = json!(message.style_arguments());
    }
    params
}

/// `send` params for a message to the account's own Note to Self (linked mode).
pub fn note_to_self_params(message: &Styled, attachments: &[String]) -> Value {
    let mut params = json!({ "noteToSelf": true, "message": message.text });
    if !message.styles.is_empty() {
        params["textStyle"] = json!(message.style_arguments());
    }
    if !attachments.is_empty() {
        params["attachments"] = json!(attachments);
    }
    params
}

/// `getAttachment` params: one attachment of a Note to Self message, which linked mode does not
/// download with the rest (`--ignore-attachments`). The answer carries the file as base64 `data`.
/// The same message sent as an edit of the earlier one sent at `timestamp` (signal-cli's
/// `--edit-timestamp`): the bridge's status line in Note to Self, which the answer replaces
/// (specs/DREAMFERENCE_RAGON_SIGNAL.md §19.8).
pub fn as_edit(mut params: Value, timestamp: u64) -> Value {
    params["editTimestamp"] = json!(timestamp);
    params
}

/// The timestamp a `send` gave the message, which is its id for a later edit.
pub fn sent_timestamp(result: &Value) -> Option<u64> {
    result.get("timestamp").and_then(Value::as_u64)
}

pub fn get_attachment_params(id: &str, own_number: &str) -> Value {
    json!({ "id": id, "recipient": own_number })
}

/// Standard base64, as `getAttachment` returns a file; None if it is not base64.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn typing_params(recipient: &str, typing: bool) -> Value {
    if typing { json!({ "recipient": [recipient] }) } else { json!({ "recipient": [recipient], "stop": true }) }
}

pub fn receipt_params(recipient: &str, timestamp: u64) -> Value {
    json!({ "recipient": recipient, "targetTimestamp": [timestamp], "type": "read" })
}

/// The fingerprint signal-cli holds for one account id, from `listIdentities`' result, and whether
/// it is trusted. Unknown or untrusted keys give None: the gate then refuses.
pub fn trusted_fingerprint(identities: &Value, aci: &str) -> Option<String> {
    identities.as_array()?.iter().find_map(|identity| {
        let matches = identity.get("uuid").and_then(Value::as_str) == Some(aci);
        let level = identity.get("trustLevel").and_then(Value::as_str).unwrap_or_default();
        let trusted = matches!(level, "TRUSTED_VERIFIED" | "TRUSTED_UNVERIFIED");
        (matches && trusted).then(|| identity.get("fingerprint").and_then(Value::as_str).map(str::to_string)).flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::render;

    #[tokio::test]
    async fn oversized_frames_are_discarded_through_their_newline() {
        let mut lines = BufReader::with_capacity(3, &b"1234567890\nok\n"[..]);
        assert_eq!(bounded_line(&mut lines, 8).await.unwrap().as_deref(), Some("ok"));
        let frame = json!({"method":"receive","params":{"text":"x".repeat(128 * 1024)}}).to_string();
        assert!(matches!(classify(&frame), Line::Other));
    }

    #[test]
    fn lines_are_told_apart() {
        assert_eq!(classify(r#"{"jsonrpc":"2.0","result":{"timestamp":9},"id":4}"#), Line::Response { id: 4, result: Ok(json!({"timestamp": 9})) });
        assert_eq!(
            classify(r#"{"jsonrpc":"2.0","error":{"code":-1,"message":"Untrusted identity"},"id":5}"#),
            Line::Response { id: 5, result: Err("Untrusted identity".to_string()) }
        );
        assert_eq!(classify(r#"{"jsonrpc":"2.0","method":"receive","params":{"envelope":{}}}"#), Line::Receive(json!({"envelope": {}})));
        assert_eq!(classify("not json"), Line::Other);
        assert_eq!(classify(r#"{"jsonrpc":"2.0","method":"somethingElse","params":{}}"#), Line::Other);
    }

    #[test]
    fn send_carries_styles_and_files() {
        let params = send_params("aci-1", &render("a **b**"), &["/tmp/answer.md".to_string()]);
        assert_eq!(params, json!({"recipient": ["aci-1"], "message": "a b", "textStyle": ["2:1:BOLD"], "attachments": ["/tmp/answer.md"]}));
        assert!(send_params("aci-1", &render("plain"), &[]).get("textStyle").is_none());
        assert_eq!(typing_params("a", false), json!({"recipient": ["a"], "stop": true}));
        assert_eq!(receipt_params("a", 7), json!({"recipient": "a", "targetTimestamp": [7], "type": "read"}));
    }

    #[test]
    fn note_to_self_has_no_recipient_and_attachments_decode() {
        let params = note_to_self_params(&render("**ok**"), &[]);
        assert_eq!(params, json!({"noteToSelf": true, "message": "ok", "textStyle": ["0:2:BOLD"]}));
        assert!(params.get("recipient").is_none());
        let edit = as_edit(note_to_self_params(&render("done"), &[]), 42);
        assert_eq!(edit, json!({"noteToSelf": true, "message": "done", "editTimestamp": 42}));
        assert_eq!(sent_timestamp(&json!({"timestamp": 42, "results": []})), Some(42));
        assert_eq!(sent_timestamp(&json!({})), None);
        assert_eq!(get_attachment_params("abc", "+1555"), json!({"id": "abc", "recipient": "+1555"}));
        assert_eq!(base64_decode("aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(base64_decode("AAEC/w==").unwrap(), vec![0, 1, 2, 255]);
        assert!(base64_decode("not*base64").is_none());
    }

    #[test]
    fn an_unlinked_device_is_recognised_in_the_log() {
        assert!(deauthorized("WARN  ... org.whispersystems.signalservice.api.push.exceptions.AuthorizationFailedException: Authorization failed!"));
        assert!(!deauthorized("ERROR User +1555 is not registered."), "a recipient without Signal is not this device");
        assert!(!deauthorized("INFO  Received message from +1555"));
    }

    #[test]
    fn only_a_trusted_key_has_a_fingerprint() {
        let list = json!([
            {"number": "+1", "uuid": "a", "fingerprint": "f-a", "trustLevel": "TRUSTED_VERIFIED"},
            {"number": "+2", "uuid": "b", "fingerprint": "f-b", "trustLevel": "UNTRUSTED"},
        ]);
        assert_eq!(trusted_fingerprint(&list, "a").as_deref(), Some("f-a"));
        assert_eq!(trusted_fingerprint(&list, "b"), None);
        assert_eq!(trusted_fingerprint(&list, "c"), None);
    }

    #[tokio::test]
    async fn a_stand_in_signal_cli_answers_and_delivers() {
        let messages = [json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{"dataMessage":{"message":"hi"}}}})];
        let launch = Launch { program: crate::test_support::python(), args: crate::test_support::fixture(None, &messages, true), env: vec![] };
        let (cli, mut incoming) = SignalCli::spawn(&launch).unwrap();
        let params = incoming.recv().await.unwrap();
        assert_eq!(params.pointer("/envelope/dataMessage/message"), Some(&json!("hi")));
        let first = cli.call("send", json!({"recipient": ["o"], "message": "x"})).await.unwrap();
        let second = cli.call("sendTyping", json!({"recipient": ["o"]})).await.unwrap();
        assert_eq!((first["timestamp"].as_u64(), second["timestamp"].as_u64()), (Some(1), Some(2)));
        cli.kill().await;
        assert!(cli.call("send", json!({})).await.is_err());
    }

    /// A fresh private (0700) directory made exclusively under a random name.
    fn exclusive_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-signal-{tag}-{:032x}", rand::random::<u128>()));
        make_private_dir(&dir);
        dir
    }

    /// Unix: mode 0700. Windows has no mode bits; the per-user temp directory it is created under is the privacy it gets.
    #[cfg(unix)]
    fn make_private_dir(dir: &std::path::Path) {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir).unwrap();
    }

    #[cfg(not(unix))]
    fn make_private_dir(dir: &std::path::Path) {
        std::fs::create_dir(dir).unwrap();
    }

    // The stand-in daemons below are `sh` scripts: POSIX only.
    #[cfg(unix)]
    fn flood_script(lines: &str) -> Launch {
        Launch { program: "sh".into(), args: vec!["-c".to_string(), format!("{lines}\nsleep 5")], env: vec![] }
    }

    #[cfg(unix)]
    const RECEIPT: &str = r#"echo '{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"x","timestamp":1,"receiptMessage":{"type":"DELIVERY"}}}}'"#;
    #[cfg(unix)]
    const TYPING: &str = r#"echo '{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"x","timestamp":1,"typingMessage":{"action":"STARTED"}}}}'"#;
    #[cfg(unix)]
    const STRANGER_GROUP: &str = r#"echo '{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"x","timestamp":1,"dataMessage":{"message":"hi","groupInfo":{"groupId":"other"}}}}}'"#;
    #[cfg(unix)]
    const ALLOWED_GROUP: &str = r#"echo '{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"x","timestamp":2,"dataMessage":{"message":"hi","groupInfo":{"groupId":"mine"}}}}}'"#;
    #[cfg(unix)]
    const OWNER_DM: &str = r#"echo '{"jsonrpc":"2.0","method":"receive","params":{"envelope":{"sourceUuid":"o","timestamp":3,"dataMessage":{"message":"owner"}}}}'"#;

    #[cfg(unix)]
    fn repeated(line: &str, n: usize) -> String {
        std::iter::repeat_n(line, n).collect::<Vec<_>>().join("\n")
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn noise_cannot_push_the_owners_message_out_of_a_small_queue() {
        // 200 receipts, typing indications and messages of a group nobody allowed, then the owner's
        // message, with a queue of 4 and nobody reading meanwhile.
        let script = format!("{}\n{}\n{}\n{OWNER_DM}", repeated(RECEIPT, 100), repeated(TYPING, 50), repeated(STRANGER_GROUP, 50));
        let filter: GroupFilter = Arc::new(|id: &str| id == "mine");
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(&script), Some(filter), 4, QUEUE_BYTES, None).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let params = incoming.recv().await.unwrap();
        assert_eq!(params.pointer("/envelope/dataMessage/message"), Some(&json!("owner")));
        assert_eq!(cli.dropped.load(Ordering::Relaxed), 0, "noise is discarded, not counted as a loss");
        cli.kill().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_allowed_groups_message_is_kept_and_other_groups_are_not() {
        let script = format!("{STRANGER_GROUP}\n{ALLOWED_GROUP}");
        let filter: GroupFilter = Arc::new(|id: &str| id == "mine");
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(&script), Some(filter), 4, QUEUE_BYTES, None).unwrap();
        let params = incoming.recv().await.unwrap();
        assert_eq!(params.pointer("/envelope/timestamp"), Some(&json!(2)));
        cli.kill().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn without_a_group_filter_group_messages_pass_for_the_daemon_to_count() {
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(STRANGER_GROUP), None, 4, QUEUE_BYTES, None).unwrap();
        assert!(incoming.recv().await.is_some());
        cli.kill().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_overflowing_queue_drops_the_newest_and_counts_every_drop() {
        let script = repeated(OWNER_DM, 10);
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(&script), None, 3, QUEUE_BYTES, None).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert_eq!(cli.dropped.load(Ordering::Relaxed), 7);
        for _ in 0..3 {
            assert!(incoming.recv().await.is_some());
        }
        cli.kill().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_byte_budget_bounds_the_queue_whatever_the_item_count() {
        // Ten at once, then (after the daemon has read) one more.
        let script = format!("{}\nsleep 2\n{OWNER_DM}", repeated(OWNER_DM, 10));
        let one = OWNER_DM.len() - 7; // the line without `echo '` and the closing quote is close enough
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(&script), None, 1000, one * 2 + one / 2, None).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert_eq!(cli.dropped.load(Ordering::Relaxed), 8);
        assert!(incoming.recv().await.is_some() && incoming.recv().await.is_some());
        // The budget is given back as the daemon reads: the later notification fits again (without
        // the give-back the budget only grows and every later message would be dropped for good).
        let later = tokio::time::timeout(std::time::Duration::from_secs(4), incoming.recv()).await;
        assert!(matches!(later, Ok(Some(_))), "a notification after the queue was drained was refused");
        assert_eq!(cli.dropped.load(Ordering::Relaxed), 8, "the later one is not a drop");
        cli.kill().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_attachments_of_every_discarded_notification_are_deleted_at_once() {
        let dir = exclusive_dir("discard");
        let with = |kind: &str, id: &str, extra: &str| {
            format!(r#"echo '{{"jsonrpc":"2.0","method":"receive","params":{{"envelope":{{"sourceUuid":"x","timestamp":5,{kind}"attachments":[{{"id":"{id}","contentType":"image/png"}}]{extra}}}}}}}'"#)
        };
        let group = |name: &str, group: &str| with(&format!(r#""dataMessage":{{"message":"hi","groupInfo":{{"groupId":"{group}"}},"#), name, "}");
        // noise with a file, a refused group's file, an allowed group's file (kept, queued), an owner DM past the queue (dropped).
        let edit = with(r#""editMessage":{"dataMessage":{"message":"e"},"#, "noise.png", "}");
        let lines = [edit, group("stranger.png", "other"), group("kept.png", "mine"), group("over.png", "mine")].join("\n");
        for name in ["noise.png", "stranger.png", "kept.png", "over.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let filter: GroupFilter = Arc::new(|id: &str| id == "mine");
        let folder = dir.clone();
        let discard: Discard = Arc::new(move |ids: &[String]| remove_attachments(&folder, ids));
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(&lines), Some(filter), 1, QUEUE_BYTES, Some(discard)).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let left: Vec<bool> = ["noise.png", "stranger.png", "kept.png", "over.png"].iter().map(|n| dir.join(n).exists()).collect();
        assert_eq!(left, vec![false, false, true, false], "noise, a refused group and an overflow lose their files; the queued message keeps its own");
        assert_eq!(cli.dropped.load(Ordering::Relaxed), 1);
        assert!(incoming.recv().await.is_some());
        cli.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_notification_past_the_byte_budget_loses_its_files_too() {
        let dir = exclusive_dir("budget");
        let body = |id: &str| format!(r#"{{"jsonrpc":"2.0","method":"receive","params":{{"envelope":{{"sourceUuid":"x","timestamp":5,"dataMessage":{{"message":"hi","groupInfo":{{"groupId":"mine"}}}},"attachments":[{{"id":"{id}","contentType":"image/png"}}]}}}}}}"#);
        let one = body("kept.png").len();
        let lines = format!("echo '{}'\necho '{}'", body("kept.png"), body("over.png"));
        for name in ["kept.png", "over.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let filter: GroupFilter = Arc::new(|id: &str| id == "mine");
        let folder = dir.clone();
        let discard: Discard = Arc::new(move |ids: &[String]| remove_attachments(&folder, ids));
        // Room for one line, not two: the second is over the byte budget (the queue has plenty of items).
        let (cli, mut incoming) = SignalCli::spawn_filtered(&flood_script(&lines), Some(filter), 8, one + one / 2, Some(discard)).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert!(dir.join("kept.png").exists(), "the queued message keeps its file");
        assert!(!dir.join("over.png").exists(), "an over-budget notification's file goes at once");
        assert_eq!(cli.dropped.load(Ordering::Relaxed), 1);
        assert!(incoming.recv().await.is_some());
        cli.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_attachment_id_that_is_a_path_is_never_removed() {
        let dir = exclusive_dir("ids");
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/inner"), b"x").unwrap();
        std::fs::write(dir.join(".hidden"), b"x").unwrap();
        std::fs::write(dir.join("ok.png"), b"x").unwrap();
        remove_attachments(&dir, &["sub/inner".into(), "../x".into(), ".hidden".into(), "".into(), "ok.png".into()]);
        assert!(dir.join("sub/inner").exists() && dir.join(".hidden").exists());
        assert!(!dir.join("ok.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_receipts_and_the_like_are_noise_without_a_filter() {
        let keep = json!({"envelope":{"timestamp":1,"dataMessage":{"message":"hi"}}});
        let note = json!({"envelope":{"timestamp":1,"syncMessage":{"sentMessage":{"message":"hi","destinationUuid":"o"}}}});
        let receipt = json!({"envelope":{"timestamp":1,"receiptMessage":{}}});
        let reaction = json!({"envelope":{"timestamp":1,"dataMessage":{"reaction":{"emoji":"x"}}}});
        assert!(!is_noise(&keep, None) && !is_noise(&note, None));
        assert!(is_noise(&receipt, None) && is_noise(&reaction, None) && is_noise(&json!({}), None));
    }

    #[test]
    fn the_daemon_trusts_new_keys_on_first_use_only() {
        let launch = Launch::json_rpc("/opt/signal-cli".into(), std::path::Path::new("/var/lib/m/signal-cli"), "+15550000", vec![]);
        let args = launch.args.join(" ");
        assert!(args.starts_with("--config /var/lib/m/signal-cli "));
        assert!(args.contains("--trust-new-identities on-first-use"));
        // Messages are read from the start, and stories never (§2).
        assert!(args.contains("jsonRpc --receive-mode on-start"));
        assert!(args.contains("--ignore-stories"));
        assert!(args.contains("-a +15550000 "));
        assert!(args.contains("jsonRpc"));
        // signal-cli cannot fetch an attachment later, so the owner's are downloaded (§19.1).
        assert!(!args.contains("--ignore-attachments"));
        assert!(args.contains("--ignore-avatars") && args.contains("--ignore-stickers"));
        assert!(!args.contains("--send-read-receipts"), "read receipts are never sent for every message");
    }
}
