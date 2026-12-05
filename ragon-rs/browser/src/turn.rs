//! A local command hook ends the same turn named by the MCP request metadata.
//! The listener is independent of stdio so an Interrupt can reach an in-flight browser call.

use serde_json::Value;
use std::fs::{self, DirBuilder};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The private socket directory and launcher nonce for the browser server and its command hooks.
pub const CHANNEL_ENV: &str = "RAGON_BROWSER_TURN_CHANNEL";
const STOP: u8 = 1;
const INTERRUPT: u8 = 2;
const CLOSED: u8 = 3;
const SOCKET_TIMEOUT: Duration = Duration::from_millis(250);

/// The launcher supplies a private directory under CODEX_HOME and a per-launch nonce.
/// Hash the turn key to leave room for the rest of the path in sockaddr_un.
fn socket_path(channel: &str, turn_id: &str) -> Option<PathBuf> {
    let channel = Path::new(channel);
    let nonce = channel.file_name()?.to_str()?;
    if !channel.is_absolute() || nonce.len() != 24 || !nonce.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    if turn_id.is_empty()
        || turn_id.len() > 48
        || !turn_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return None;
    }
    let mut hash = DefaultHasher::new();
    (nonce, turn_id).hash(&mut hash);
    Some(channel.parent()?.join(format!("{:016x}", hash.finish())))
}

struct Turn {
    id: String,
    socket: PathBuf,
    ended: Arc<AtomicU8>,
    listener: Option<JoinHandle<()>>,
}

impl Turn {
    fn bind(channel: &str, id: &str) -> io::Result<Self> {
        let socket = socket_path(channel, id)
            .ok_or_else(|| io::Error::other("invalid browser turn metadata"))?;
        let directory = socket.parent().expect("turn socket has a directory");
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(directory)?;
        let listener = UnixListener::bind(&socket)?;
        let mut turn = Self {
            id: id.into(),
            socket,
            ended: Arc::new(AtomicU8::new(0)),
            listener: None,
        };
        let ended = Arc::clone(&turn.ended);
        turn.listener = Some(thread::Builder::new().name("browser-turn".into()).spawn(
            move || {
                for mut stream in listener.incoming().map_while(Result::ok) {
                    if ended.load(Ordering::Acquire) == CLOSED {
                        break;
                    }
                    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
                    let mut signal = [0];
                    if stream.read_exact(&mut signal).is_err() {
                        continue;
                    }
                    if matches!(signal[0], STOP | INTERRUPT) {
                        ended.fetch_max(signal[0], Ordering::AcqRel);
                        let _ = stream.write_all(&signal);
                    }
                }
            },
        )?);
        Ok(turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.ended.store(CLOSED, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            if UnixStream::connect(&self.socket).is_ok() {
                let _ = listener.join();
            }
        }
        let _ = fs::remove_file(&self.socket);
    }
}

pub(crate) struct Session {
    channel: Option<String>,
    active: Option<Turn>,
}

impl Session {
    pub(crate) fn new(channel: Option<String>) -> Self {
        Self {
            channel,
            active: None,
        }
    }

    pub(crate) fn before_call(&mut self, params: &Value) -> io::Result<()> {
        let Some(channel) = &self.channel else {
            return Ok(());
        };
        let Some(id) = params["_meta"]["x-codex-turn-metadata"]["turn_id"].as_str() else {
            return Ok(());
        };
        if !self.active.as_ref().is_some_and(|turn| turn.id == id) {
            self.active = Some(Turn::bind(channel, id)?);
        }
        let turn = self.active.as_ref().expect("turn is bound");
        if turn.ended.load(Ordering::Acquire) != 0 {
            return Err(io::Error::other("the browser turn has ended"));
        }
        Ok(())
    }
}

fn notify(channel: &str, input: impl Read) -> io::Result<()> {
    let hook: Value = serde_json::from_reader(input)?;
    let signal = match hook["hook_event_name"].as_str() {
        Some("Stop") => STOP,
        Some("Interrupt") => INTERRUPT,
        _ => {
            return Err(io::Error::other(
                "expected a browser Stop or Interrupt hook",
            ));
        }
    };
    let socket = hook["turn_id"]
        .as_str()
        .and_then(|id| socket_path(channel, id))
        .ok_or_else(|| io::Error::other("invalid browser hook turn metadata"))?;
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        // The turn made no browser calls, or its MCP server has already exited.
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(&[signal])?;
    let mut reply = [0];
    stream.read_exact(&mut reply)?;
    if reply != [signal] {
        return Err(io::Error::other(
            "browser did not acknowledge the turn-end hook",
        ));
    }
    Ok(())
}

pub(crate) fn run_hook(channel: &str) -> i32 {
    match notify(channel, io::stdin().lock()) {
        Ok(()) => {
            println!("{{}}");
            0
        }
        Err(err) => {
            eprintln!("ragon browser turn-ended: {err}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_channel(test: &str) -> (PathBuf, String) {
        let directory =
            std::env::temp_dir().join(format!("ragon-turn-{}-{test}", std::process::id()));
        let channel = directory.join("1234567890abcdefabcdef12");
        (directory, channel.into_os_string().into_string().unwrap())
    }

    fn tool_params(turn: &str) -> Value {
        json!({"name": "browser_open", "_meta": {"x-codex-turn-metadata": {"turn_id": turn}}})
    }

    fn hook(turn: &str, event: &str) -> String {
        json!({"hook_event_name": event, "turn_id": turn}).to_string()
    }

    #[test]
    fn stop_and_interrupt_end_only_the_addressed_turn() {
        let (directory, channel) = test_channel("active");
        let mut first = Session::new(Some(channel.clone()));
        let mut second = Session::new(Some(channel.clone()));
        first.before_call(&tool_params("one")).unwrap();
        second.before_call(&tool_params("two")).unwrap();
        let pending = Arc::clone(&first.active.as_ref().unwrap().ended);

        notify(&channel, hook("one", "Stop").as_bytes()).unwrap();
        assert_eq!(pending.load(Ordering::Acquire), STOP);
        assert!(first.before_call(&tool_params("one")).is_err());
        assert!(second.before_call(&tool_params("two")).is_ok());

        notify(&channel, hook("one", "Interrupt").as_bytes()).unwrap();
        assert_eq!(pending.load(Ordering::Acquire), INTERRUPT);
        first.before_call(&tool_params("three")).unwrap();
        notify(&channel, hook("one", "Stop").as_bytes()).unwrap();
        assert!(first.before_call(&tool_params("three")).is_ok());
        let socket = first.active.as_ref().unwrap().socket.clone();
        drop(first);
        assert!(!socket.exists());
        drop(second);
        fs::remove_dir(directory).unwrap();
    }

    #[test]
    fn unused_turn_is_a_no_op_and_unsafe_input_is_rejected() {
        let (_, channel) = test_channel("unused");
        notify(&channel, hook("unused", "Interrupt").as_bytes()).unwrap();
        assert!(notify(&channel, hook("../unused", "Stop").as_bytes()).is_err());
        assert!(notify(&channel, hook("unused", "Other").as_bytes()).is_err());
        assert!(notify("bad", hook("unused", "Stop").as_bytes()).is_err());
    }
}
