//! Chromium DevTools transport over two anonymous pipes. JSON frames end in a NUL byte.

use crate::scope::{TargetScope, Verdict};
use crate::snapshot::SnapshotQuery;
use crate::websocket::WebSocket;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io;
#[cfg(unix)]
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(unix)]
use std::process::{Child, Command};
#[cfg(unix)]
use std::time::Duration;
use std::time::Instant;

#[cfg(unix)]
const BROWSER_READ: RawFd = 3;
#[cfg(unix)]
const BROWSER_WRITE: RawFd = 4;
const MAX_FRAME: usize = 32 * 1024 * 1024;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) const CLEAN_TRANSLATION_PREF_URL: &str = "chrome://prefs-internals/translate.enabled";

/// The DevTools connection to an owned Chromium process.
pub struct DevToolsPipe {
    link: Link,
    next_id: u64,
    failed: bool,
    /// What may be sent, and about which targets (`BU13`).
    scope: TargetScope,
    /// Dismissals the browser has not answered yet: command id to the tab's session, the
    /// dialog's kind and whether the dialog has been reported closed since.
    dialogs: HashMap<u64, (String, Value, bool)>,
    /// While the user has the tabs (a hand-off): their open dialogs, session to kind. They are
    /// left to the user until [`DevToolsPipe::end_user_control`].
    user_dialogs: Option<HashMap<String, Value>>,
}

/// The event [`DevToolsPipe::receive`] makes of the browser's answer to a dismissal.
fn dialog_answered(session: &str, kind: Value, dismissed: bool) -> Value {
    json!({"method": "Ragon.dialogAnswered", "sessionId": session,
        "params": {"type": kind, "dismissed": dismissed}})
}

/// What the commands travel over.
enum Link {
    /// Two anonymous pipes to an owned Chromium; frames end in a NUL byte.
    #[cfg(unix)]
    Pipe(PipeLink),
    /// The user's own browser, over its consented loopback WebSocket (`BU12`).
    Socket(WebSocket),
}

#[cfg(unix)]
struct PipeLink {
    reader: BufReader<PipeReader>,
    writer: PipeWriter,
    frame: Vec<u8>,
    discarding_frame: bool,
}

#[cfg(unix)]
impl PipeLink {
    fn new(reader: PipeReader, writer: PipeWriter) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            frame: Vec::new(),
            discarding_frame: false,
        }
    }
}

impl DevToolsPipe {
    #[cfg(unix)]
    pub(crate) fn spawn(mut command: Command) -> io::Result<(Child, Self)> {
        let (browser_read, writer) = io::pipe()?;
        let (reader, browser_write) = io::pipe()?;
        set_nonblocking(writer.as_raw_fd())?;
        set_nonblocking(reader.as_raw_fd())?;
        let read_fd = above_browser_fds(&browser_read)?;
        let write_fd = above_browser_fds(&browser_write)?;
        let source_read = read_fd.as_raw_fd();
        let source_write = write_fd.as_raw_fd();

        // SAFETY: Both source descriptors are kept open through spawn, and neither can alias
        // either destination. The child does only async-signal-safe descriptor operations.
        unsafe {
            command.pre_exec(move || {
                remap(source_read, BROWSER_READ)?;
                remap(source_write, BROWSER_WRITE)
            });
        }
        let child = command.spawn()?;
        Ok((
            child,
            Self {
                link: Link::Pipe(PipeLink::new(reader, writer)),
                next_id: 1,
                failed: false,
                scope: TargetScope::new(false),
                dialogs: HashMap::new(),
                user_dialogs: None,
            },
        ))
    }

    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn from_pipes(reader: PipeReader, writer: PipeWriter) -> io::Result<Self> {
        set_nonblocking(writer.as_raw_fd())?;
        set_nonblocking(reader.as_raw_fd())?;
        Ok(Self {
            link: Link::Pipe(PipeLink::new(reader, writer)),
            next_id: 1,
            failed: false,
            scope: TargetScope::new(false),
            dialogs: HashMap::new(),
            user_dialogs: None,
        })
    }

    #[cfg(all(test, unix))]
    pub(crate) fn scope_session_for_test(&mut self, session: &str, target: &str) {
        self.scope.own_session(session, target);
    }

    /// Gives back the raw pipe ends, so a test can bridge them to a loopback WebSocket.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn into_pipes(self) -> (PipeReader, PipeWriter) {
        match self.link {
            Link::Pipe(link) => (link.reader.into_inner(), link.writer),
            Link::Socket(_) => panic!("not a pipe connection"),
        }
    }

    /// A DevTools connection over an already open, validated WebSocket (an attached browser).
    pub(crate) fn from_socket(socket: WebSocket) -> Self {
        Self {
            link: Link::Socket(socket),
            next_id: 1,
            failed: false,
            scope: TargetScope::new(true),
            dialogs: HashMap::new(),
            user_dialogs: None,
        }
    }

    /// Marks the connection as the user's own browser: browser-wide methods are refused, and
    /// stay refused.
    pub fn mark_attached(&mut self) {
        self.scope.mark_attached();
    }

    /// Whether the connection is held to the attached scope.
    pub fn is_attached(&self) -> bool {
        self.scope.is_attached()
    }

    /// Whether nothing more can come over this connection: it broke, or the other end of the
    /// pipe is closed. A command that only took too long does not count.
    pub(crate) fn is_lost(&self) -> bool {
        self.failed
            || match &self.link {
                #[cfg(unix)]
                Link::Pipe(link) => {
                    let mut fd = libc::pollfd { fd: link.reader.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
                    // SAFETY: `fd` is one valid descriptor entry, and a zero timeout never waits.
                    unsafe { libc::poll(&mut fd, 1, 0) == 1 && fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 }
                }
                Link::Socket(_) => false,
            }
    }

    /// How many targets the agent owns now.
    pub fn owned_target_count(&self) -> usize {
        self.scope.owned_count()
    }

    /// Whether `session_id` drives a target the agent owns.
    pub fn owns_session(&self, session_id: &str) -> bool {
        self.scope.owns_session(session_id)
    }

    /// The targets the agent owns now.
    pub fn owned_targets(&self) -> Vec<String> {
        self.scope.owned_targets()
    }

    /// Sends a command and returns the ID to match with its reply. A flattened target command
    /// carries its DevTools session ID on the message envelope. The method must be on the
    /// allowlist and the target or session one the agent owns; otherwise nothing is written.
    pub fn send(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        deadline: Instant,
    ) -> io::Result<u64> {
        self.check_connection()?;
        self.scope.check(method, &params, session_id)?;
        self.write_command(method, params, session_id, deadline)
    }

    /// Reads the single effective preference checked by the clean launcher before use.
    /// The general command allowlist does not expose Page.getResourceContent.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn read_clean_translation_pref(
        &mut self,
        frame: &str,
        session: &str,
        deadline: Instant,
    ) -> io::Result<Value> {
        self.check_connection()?;
        if self.scope.is_attached() || !self.scope.owns_session(session) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The translation preference requires an owned clean-browser session",
            ));
        }
        let id = self.write_command(
            "Page.getResourceContent",
            json!({"url": CLEAN_TRANSLATION_PREF_URL, "frameId": frame}),
            Some(session),
            deadline,
        )?;
        loop {
            let mut reply = self.receive(deadline)?;
            if reply["id"].as_u64() == Some(id) {
                if reply["sessionId"].as_str() == Some(session) && reply["result"].is_object() {
                    return Ok(reply["result"].take());
                }
                return Err(io::Error::other(
                    "Could not read the clean translation preference",
                ));
            }
        }
    }

    fn write_command(
        &mut self,
        method: &str,
        params: Value,
        session_id: Option<&str>,
        deadline: Instant,
    ) -> io::Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let Some(session_id) = session_id {
            message["sessionId"] = json!(session_id);
        }
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut frame = serde_json::to_vec(&message)?;
        if frame.len() > MAX_FRAME {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "DevTools command exceeds the pipe frame limit",
            ));
        }
        let sent = match &mut self.link {
            #[cfg(unix)]
            Link::Pipe(link) => {
                frame.push(0);
                write_frame(&mut link.writer, &frame, deadline)
            }
            Link::Socket(socket) => socket.send_text(&frame, deadline),
        };
        if let Err(error) = sent {
            // A partial command cannot be removed from the pipe or the socket.
            self.failed = true;
            return Err(error);
        }
        self.scope.sent(id, method, &message["params"]);
        Ok(id)
    }

    /// Reads the next response or event in wire order. A timeout preserves the frame's progress.
    /// An oversized frame fails the current read. The next read skips any remaining bytes
    /// through the frame's delimiter, then resumes reading messages.
    pub fn receive(&mut self, deadline: Instant) -> io::Result<Value> {
        loop {
            let message = self.receive_frame(deadline)?;
            match self.scope.admit(&message) {
                Verdict::Keep => {
                    let answered = message["id"].as_u64().and_then(|id| self.dialogs.remove(&id));
                    if let Some((session, kind, _)) = answered {
                        return Ok(dialog_answered(&session, kind, message.get("error").is_none()));
                    }
                    if message["method"] == "Page.javascriptDialogClosed" {
                        // The answer may still follow, so the entry stays.
                        for (session, _, closed) in self.dialogs.values_mut() {
                            *closed |= message["sessionId"] == session.as_str();
                        }
                    }
                    if let Some(open) = self.user_dialogs.as_mut() {
                        let gone = match message["method"].as_str() {
                            Some("Page.javascriptDialogClosed") => message["sessionId"].as_str(),
                            Some("Target.detachedFromTarget") => message["params"]["sessionId"].as_str(),
                            _ => None,
                        };
                        if let Some(session) = gone {
                            open.remove(session);
                        }
                    }
                    return Ok(self.dismiss_dialog(&message, deadline).unwrap_or(message));
                }
                Verdict::Drop => {}
                Verdict::RefusePopup(target) => {
                    // The pop-up is the agent's own, opened by one of its tabs, and over the
                    // tab limit: close it rather than own a fourth tab. It is never owned.
                    let _ = self.write_command(
                        "Target.closeTarget",
                        json!({"targetId": target}),
                        None,
                        deadline,
                    );
                }
            }
        }
    }

    /// The session and kind of each dialog whose dismissal the browser has not answered and
    /// that has not closed.
    pub(crate) fn unanswered_dialogs(&self) -> impl Iterator<Item = (&str, &Value)> {
        let open = self.dialogs.values().filter(|(_, _, closed)| !closed);
        open.map(|(session, kind, _)| (session.as_str(), kind))
    }

    /// The user takes over the tabs: the dialogs of their pages are theirs to answer.
    pub(crate) fn begin_user_control(&mut self) {
        self.user_dialogs.get_or_insert_default();
    }

    /// The user gave the tabs back: a dialog they left open is dismissed, as any later one is.
    pub(crate) fn end_user_control(&mut self, deadline: Instant) {
        for (session, kind) in self.user_dialogs.take().unwrap_or_default() {
            // A command that cannot be written has broken the connection, which the next one reports.
            let _ = self.dismiss(&session, kind, deadline);
        }
    }

    /// A page's dialog holds its tab until it is answered. In a browser the server owns it is
    /// dismissed at once, never accepted; in the person's browser, and while the user has the
    /// tabs, it is theirs to answer. What came of it is passed on when the browser answers; a
    /// command that cannot be written is reported in place of the opening.
    fn dismiss_dialog(&mut self, message: &Value, deadline: Instant) -> Option<Value> {
        if self.scope.is_attached() || message["method"] != "Page.javascriptDialogOpening" {
            return None;
        }
        let session = message["sessionId"].as_str()?;
        let kind = message["params"]["type"].clone();
        if let Some(open) = self.user_dialogs.as_mut() {
            open.insert(session.to_owned(), kind);
            return None;
        }
        self.dismiss(session, kind, deadline)
    }

    fn dismiss(&mut self, session: &str, kind: Value, deadline: Instant) -> Option<Value> {
        match self.write_command(
            "Page.handleJavaScriptDialog",
            json!({"accept": false}),
            Some(session),
            deadline,
        ) {
            Ok(id) => {
                self.dialogs.insert(id, (session.to_owned(), kind, false));
                None
            }
            Err(_) => Some(dialog_answered(session, kind, false)),
        }
    }

    fn receive_frame(&mut self, deadline: Instant) -> io::Result<Value> {
        self.check_connection()?;
        let frame = match &mut self.link {
            #[cfg(unix)]
            Link::Pipe(link) => link.read_frame(deadline),
            Link::Socket(socket) => socket.receive(deadline).and_then(|bytes| {
                bytes
                    .map(|bytes| match serde_json::from_slice::<Value>(&bytes) {
                        Ok(value) if value.is_object() => Ok(value),
                        _ => Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Malformed DevTools message",
                        )),
                    })
                    .transpose()
            }),
        };
        match frame {
            Ok(Some(message)) => Ok(message),
            Ok(None) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DevTools reply exceeds the pipe frame limit",
            )),
            Err(error) => {
                self.failed = error.kind() != io::ErrorKind::TimedOut;
                Err(error)
            }
        }
    }

    /// Run a snapshot query on an owned target, forwarding intervening messages in wire order.
    pub fn snapshot_query(
        &mut self,
        session_id: &str,
        query: SnapshotQuery<'_>,
        deadline: Instant,
        mut on_message: impl FnMut(Value),
    ) -> io::Result<Value> {
        if session_id.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a snapshot query requires a DevTools target session",
            ));
        }
        let (method, params) = query.command();
        let id = self.send(method, params, Some(session_id), deadline)?;
        loop {
            let mut message = self.receive(deadline)?;
            if message["id"].as_u64() == Some(id) {
                let error = message.get("error").is_some();
                let reply_session = message.get("sessionId");
                // A detached target can produce a root error with the original command ID.
                if !(reply_session.and_then(Value::as_str) == Some(session_id)
                    || (reply_session.is_none() && error))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "DevTools query reply has an unexpected session",
                    ));
                }
                if error {
                    return Err(io::Error::other(format!("{method} failed")));
                }
                return message
                    .as_object_mut()
                    .and_then(|object| object.remove("result"))
                    .filter(Value::is_object)
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "missing DevTools query result")
                    });
            }
            on_message(message);
        }
    }

    fn check_connection(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "DevTools pipe is closed",
            ));
        }
        Ok(())
    }
}

#[cfg(unix)]
impl PipeLink {
    fn read_frame(&mut self, deadline: Instant) -> io::Result<Option<Value>> {
        loop {
            let buffer = loop {
                remaining(deadline)?;
                match self.reader.fill_buf() {
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        wait_ready(self.reader.get_ref().as_raw_fd(), libc::POLLIN, deadline)?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    result => break result?,
                }
            };
            if buffer.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Chromium closed its DevTools pipe",
                ));
            }
            let end = buffer.iter().position(|&byte| byte == 0);
            let len = end.unwrap_or(buffer.len());
            let oversized = !self.discarding_frame && self.frame.len() + len > MAX_FRAME;
            if self.discarding_frame || oversized {
                self.reader.consume(len + usize::from(end.is_some()));
                self.discarding_frame = end.is_none();
                if oversized {
                    self.frame.clear();
                    return Ok(None);
                }
                continue;
            }
            self.frame.extend_from_slice(&buffer[..len]);
            self.reader.consume(len + usize::from(end.is_some()));
            if end.is_some() {
                let message = serde_json::from_slice::<Value>(&self.frame);
                self.frame.clear();
                return match message {
                    Ok(value) if value.is_object() => Ok(Some(value)),
                    _ => Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Malformed DevTools message",
                    )),
                };
            }
        }
    }
}

#[cfg(unix)]
fn write_frame(writer: &mut PipeWriter, mut frame: &[u8], deadline: Instant) -> io::Result<()> {
    while !frame.is_empty() {
        remaining(deadline)?;
        match writer.write(frame) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => frame = &frame[n..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                wait_ready(writer.as_raw_fd(), libc::POLLOUT, deadline)?;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn remaining(deadline: Instant) -> io::Result<Duration> {
    let duration = deadline.saturating_duration_since(Instant::now());
    if duration.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "DevTools pipe timed out",
        ));
    }
    Ok(duration)
}

#[cfg(unix)]
fn wait_ready(fd: RawFd, events: libc::c_short, deadline: Instant) -> io::Result<()> {
    let mut descriptor = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    loop {
        let milliseconds = remaining(deadline)?.as_millis().saturating_add(1);
        let timeout = libc::c_int::try_from(milliseconds).unwrap_or(libc::c_int::MAX);
        // SAFETY: descriptor points to one initialized pollfd for the duration of the call.
        let ready = unsafe { libc::poll(&mut descriptor, 1, timeout) };
        if ready > 0 {
            return Ok(());
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

#[cfg(unix)]
fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: The caller owns an open pipe descriptor. This only changes its status flags.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn above_browser_fds(pipe: &impl AsRawFd) -> io::Result<OwnedFd> {
    // SAFETY: The reference holds the source descriptor open. fcntl returns a new descriptor.
    let fd = unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_DUPFD_CLOEXEC, BROWSER_WRITE + 1) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd is an open, newly allocated descriptor, now owned by the returned value.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(unix)]
fn remap(source: RawFd, destination: RawFd) -> io::Result<()> {
    // SAFETY: Used in the child with open source descriptors above both reserved destinations.
    if unsafe { libc::dup2(source, destination) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::snapshot::{STALE_REF, Snapshots};

    fn connection() -> (DevToolsPipe, PipeReader, PipeWriter) {
        let (browser_read, writer) = io::pipe().unwrap();
        let (reader, browser_write) = io::pipe().unwrap();
        set_nonblocking(reader.as_raw_fd()).unwrap();
        set_nonblocking(writer.as_raw_fd()).unwrap();
        (
            DevToolsPipe {
                link: Link::Pipe(PipeLink::new(reader, writer)),
                next_id: 1,
                failed: false,
                scope: TargetScope::open_for_framing_tests(),
                dialogs: HashMap::new(),
                user_dialogs: None,
            },
            browser_read,
            browser_write,
        )
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(2)
    }

    #[test]
    fn snapshot_queries_use_the_target_session_and_keep_events() {
        let (mut client, reader, mut writer) = connection();
        let other_id = client
            .send(
                "Page.getFrameTree",
                json!({}),
                Some("other-tab"),
                deadline(),
            )
            .unwrap();
        let peer = std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut earlier_command = Vec::new();
            reader.read_until(0, &mut earlier_command).unwrap();
            assert_eq!(earlier_command.pop(), Some(0));
            let earlier_command: Value = serde_json::from_slice(&earlier_command).unwrap();
            assert_eq!(earlier_command["id"], other_id);
            let document = json!({"frameTree": {"frame": {"id": "frame", "loaderId": "doc"}}});
            let root = json!({
                "nodeId": "root", "frameId": "frame", "ignored": false, "childIds": ["button"]
            });
            let button = json!({
                "nodeId": "button", "parentId": "root", "ignored": false, "backendDOMNodeId": 9,
                "role": {"value": "button"}, "name": {"value": "Next"},
            });
            let steps = [
                (SnapshotQuery::Document, document.clone()),
                (
                    SnapshotQuery::Tree { frame_id: "frame" },
                    json!({"nodes": [root, button]}),
                ),
                (SnapshotQuery::Document, document.clone()),
                (SnapshotQuery::Document, document.clone()),
                (
                    SnapshotQuery::Node { backend_node_id: 9 },
                    json!({"nodes": [button, root]}),
                ),
                (SnapshotQuery::Document, document.clone()),
                (SnapshotQuery::Document, document.clone()),
                (
                    SnapshotQuery::Tree { frame_id: "frame" },
                    json!({"nodes": [root, button]}),
                ),
                (SnapshotQuery::Document, document),
            ];
            for (index, (query, result)) in steps.into_iter().enumerate() {
                let mut frame = Vec::new();
                reader.read_until(0, &mut frame).unwrap();
                assert_eq!(frame.pop(), Some(0));
                let id = other_id + 1 + index as u64;
                let message: Value = serde_json::from_slice(&frame).unwrap();
                let (method, params) = query.command();
                assert_eq!(
                    message,
                    json!({"id": id, "sessionId": "tab", "method": method, "params": params})
                );
                if index == 1 {
                    write!(
                        writer,
                        "{}\0",
                        json!({
                            "method": "Page.frameNavigated", "sessionId": "other-tab",
                        })
                    )
                    .unwrap();
                    write!(
                        writer,
                        "{}\0",
                        json!({
                            "id": other_id, "sessionId": "other-tab", "result": {"frameTree": {}},
                        })
                    )
                    .unwrap();
                }
                write!(
                    writer,
                    "{}\0",
                    json!({"id": id, "sessionId": "tab", "result": result})
                )
                .unwrap();
            }
        });
        let mut snapshots = Snapshots::default();
        let mut messages = Vec::new();
        let mut request = |session: &str, query: SnapshotQuery<'_>| {
            client.snapshot_query(session, query, deadline(), |message| messages.push(message))
        };
        let snap = snapshots.capture("tab", None, &mut request).unwrap();
        assert_eq!(snap.text, "button \"Next\" [ref=e1]\n");
        assert_eq!(
            snapshots
                .resolve_click("tab", "e1", "Next", &mut request)
                .unwrap(),
            9
        );
        assert_eq!(
            snapshots.capture("tab", None, &mut request).unwrap().text,
            "button \"Next\" [ref=e2]\n"
        );
        assert_eq!(
            snapshots
                .resolve("tab", "e1", |_, _| unreachable!())
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
        peer.join().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["method"], "Page.frameNavigated");
        assert_eq!(messages[1]["id"], other_id);
        assert_eq!(messages[1]["result"], json!({"frameTree": {}}));
    }

    #[test]
    fn detached_session_reply_fails_capture_without_publishing_partial_refs() {
        let (mut client, _reader, mut writer) = connection();
        let document = json!({"frameTree": {"frame": {"id": "frame", "loaderId": "doc"}}});
        let tree = json!({"nodes": [
            {"nodeId": "root", "frameId": "frame", "childIds": ["button"]},
            {"nodeId": "button", "ignored": false, "backendDOMNodeId": 9,
             "role": {"value": "button"}, "name": {"value": "Next"}}
        ]});
        for reply in [
            json!({"id": 1, "sessionId": "tab", "result": document}),
            json!({"id": 2, "sessionId": "tab", "result": tree}),
            json!({"id": 3, "error": {"code": -32001, "message": "Session with given id not found."}}),
            json!({"id": 4, "sessionId": "other-tab", "result": {}}),
        ] {
            write!(writer, "{}\0", reply).unwrap();
        }

        let mut snapshots = Snapshots::default();
        let mut messages = Vec::new();
        let error = snapshots
            .capture("tab", None, |session, query| {
                client.snapshot_query(session, query, deadline(), |message| messages.push(message))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "Page.getFrameTree failed");
        assert!(messages.is_empty());
        assert_eq!(
            snapshots
                .resolve("tab", "e1", |_, _| unreachable!())
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
        assert_eq!(
            client
                .snapshot_query(
                    "other-tab",
                    SnapshotQuery::Document,
                    deadline(),
                    |_| unreachable!()
                )
                .unwrap(),
            json!({})
        );
    }

    #[test]
    fn correlated_replies_require_the_expected_session_except_for_root_errors() {
        for reply in [
            json!({"id": 1, "sessionId": "other-tab", "result": {}}),
            json!({"id": 1, "sessionId": "other-tab", "error": {"code": -32001}}),
            json!({"id": 1, "sessionId": null, "error": {"code": -32001}}),
            json!({"id": 1, "result": {}}),
        ] {
            let (mut client, _reader, mut writer) = connection();
            write!(writer, "{}\0", reply).unwrap();
            let error = client
                .snapshot_query(
                    "tab",
                    SnapshotQuery::Document,
                    deadline(),
                    |_| unreachable!(),
                )
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(
                error.to_string(),
                "DevTools query reply has an unexpected session"
            );
        }
    }

    #[test]
    fn sends_unique_ids_and_optional_target_sessions() {
        let (mut client, reader, _writer) = connection();
        let first = client
            .send("Browser.getVersion", json!({}), None, deadline())
            .unwrap();
        let second = client
            .send("Page.enable", json!({}), Some("tab"), deadline())
            .unwrap();
        let mut reader = BufReader::new(reader);
        let mut frame = Vec::new();
        for (id, method, session) in [
            (first, "Browser.getVersion", None),
            (second, "Page.enable", Some("tab")),
        ] {
            frame.clear();
            reader.read_until(0, &mut frame).unwrap();
            assert_eq!(frame.pop(), Some(0));
            let message: Value = serde_json::from_slice(&frame).unwrap();
            assert_eq!(message["id"], id);
            assert_eq!(message["method"], method);
            assert_eq!(message.get("sessionId").and_then(Value::as_str), session);
        }
        assert_ne!(first, second);
    }

    #[test]
    fn preserves_partial_frames_on_timeout_and_returns_messages_in_wire_order() {
        let (mut client, _reader, mut writer) = connection();
        writer.write_all(br#"{"method":"Target.event""#).unwrap();
        let timeout = Instant::now() + Duration::from_millis(30);
        assert_eq!(
            client.receive(timeout).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        writer.write_all(b"}\0{\"id\":12,\"result\":{}}\0").unwrap();
        assert_eq!(
            client.receive(deadline()).unwrap()["method"],
            "Target.event"
        );
        assert_eq!(client.receive(deadline()).unwrap()["id"], 12);
        drop(writer);
        assert_eq!(
            client.receive(deadline()).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn invalid_messages_close_the_transport() {
        let (mut client, _reader, mut writer) = connection();
        writer.write_all(b"not-json\0").unwrap();
        assert_eq!(
            client.receive(deadline()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            client.receive(deadline()).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn oversized_snapshot_publishes_no_refs_and_the_pipe_serves_another_tab() {
        let (mut client, reader, mut writer) = connection();
        let peer = std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut read_command = || {
                let mut frame = Vec::new();
                reader.read_until(0, &mut frame).unwrap();
                assert_eq!(frame.pop(), Some(0));
                serde_json::from_slice::<Value>(&frame).unwrap()
            };
            let document = json!({"frameTree": {
                "frame": {"id": "frame", "loaderId": "doc"},
                "childFrames": [{"frame": {"id": "child", "loaderId": "child-doc"}}]
            }});
            let root_tree = json!({"nodes": [
                {"nodeId": "root", "frameId": "frame", "childIds": ["button"]},
                {"nodeId": "button", "ignored": false, "backendDOMNodeId": 9,
                 "role": {"value": "button"}, "name": {"value": "Next"}}
            ]});
            for result in [document, root_tree] {
                let command = read_command();
                write!(
                    writer,
                    "{}\0",
                    json!({
                        "id": command["id"], "sessionId": "tab", "result": result,
                    })
                )
                .unwrap();
            }
            let command = read_command();
            assert_eq!(command["params"]["frameId"], "child");
            write!(
                writer,
                r#"{{"id":{},"sessionId":"tab","result":{{"nodes":[{{"name":{{"value":""#,
                command["id"]
            )
            .unwrap();
            let chunk = [b'x'; 8192];
            for _ in 0..MAX_FRAME / chunk.len() {
                writer.write_all(&chunk).unwrap();
            }
            // Hold the delimiter until the client reports the oversize error and sends
            // another command. The rest of the oversized frame must not be parsed.
            let command = read_command();
            assert_eq!(command["sessionId"], "other-tab");
            writer.write_all(b"\"}}]}}\0").unwrap();
            write!(
                writer,
                "{}\0",
                json!({
                    "id": command["id"], "sessionId": "other-tab", "result": {},
                })
            )
            .unwrap();
        });
        let mut snapshots = Snapshots::default();
        let error = snapshots
            .capture("tab", Some(32), |session, query| {
                client.snapshot_query(session, query, deadline(), |_| {})
            })
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "DevTools reply exceeds the pipe frame limit"
        );
        assert_eq!(
            snapshots
                .resolve("tab", "e1", |_, _| unreachable!())
                .unwrap_err()
                .to_string(),
            STALE_REF
        );
        assert_eq!(
            client
                .snapshot_query("other-tab", SnapshotQuery::Document, deadline(), |_| {})
                .unwrap(),
            json!({})
        );
        peer.join().unwrap();
    }

    #[test]
    fn a_stalled_writer_times_out() {
        let (mut client, _reader, _writer) = connection();
        let timeout = Instant::now() + Duration::from_millis(30);
        let params = json!({"payload": "x".repeat(1024 * 1024)});
        assert_eq!(
            client
                .send("Page.enable", params, None, timeout)
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(
            client.receive(deadline()).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    fn reply(writer: &mut PipeWriter, value: Value) {
        let mut frame = serde_json::to_vec(&value).unwrap();
        frame.push(0);
        writer.write_all(&frame).unwrap();
    }

    #[test]
    fn a_snapshot_query_needs_a_target_session_and_sends_nothing_without_one() {
        let (mut client, reader, _writer) = connection();
        let error = client
            .snapshot_query("", SnapshotQuery::Document, deadline(), |_| {})
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        // The connection is still usable and the refused query never reached the pipe.
        client
            .send("Browser.getVersion", json!({}), None, deadline())
            .unwrap();
        let mut frame = Vec::new();
        BufReader::new(reader).read_until(0, &mut frame).unwrap();
        frame.pop();
        let message: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(message["method"], "Browser.getVersion");
    }

    #[test]
    fn snapshot_query_errors_name_the_method_and_bad_results_are_invalid_data() {
        // A reply carrying an error object fails with the method's name.
        let (mut client, _reader, mut writer) = connection();
        reply(
            &mut writer,
            json!({"id": 1, "sessionId": "tab", "error": {"code": -1}}),
        );
        let error = client
            .snapshot_query("tab", SnapshotQuery::Document, deadline(), |_| {})
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert!(error.to_string().contains("Page.getFrameTree"), "{error}");

        // A reply with no result, and one whose result is not an object, are refused.
        for message in [
            json!({"id": 1, "sessionId": "tab"}),
            json!({"id": 1, "sessionId": "tab", "result": [1, 2]}),
        ] {
            let (mut client, _reader, mut writer) = connection();
            reply(&mut writer, message);
            let error = client
                .snapshot_query("tab", SnapshotQuery::Document, deadline(), |_| {})
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("missing"), "{error}");
        }

        // A reply from another session, or a success with no session, is refused.
        for message in [
            json!({"id": 1, "sessionId": "other", "result": {}}),
            json!({"id": 1, "result": {}}),
        ] {
            let (mut client, _reader, mut writer) = connection();
            reply(&mut writer, message);
            let error = client
                .snapshot_query("tab", SnapshotQuery::Document, deadline(), |_| {})
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("unexpected session"), "{error}");
        }
    }

    #[test]
    fn a_frame_that_is_json_but_not_an_object_closes_the_transport() {
        let (mut client, _reader, mut writer) = connection();
        writer.write_all(b"[1,2]\0").unwrap();
        assert_eq!(
            client.receive(deadline()).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            client.receive(deadline()).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn a_command_over_the_frame_limit_is_refused_without_closing_the_pipe() {
        let (mut client, reader, _writer) = connection();
        let params = json!({"payload": "x".repeat(MAX_FRAME)});
        assert_eq!(
            client
                .send("Page.enable", params, None, deadline())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        let id = client
            .send("Browser.getVersion", json!({}), None, deadline())
            .unwrap();
        let mut frame = Vec::new();
        BufReader::new(reader).read_until(0, &mut frame).unwrap();
        assert_eq!(frame.pop(), Some(0));
        let message: Value = serde_json::from_slice(&frame).unwrap();
        // Nothing of the refused command was written ahead of this one.
        assert_eq!(message["method"], "Browser.getVersion");
        assert_eq!(message["id"], id);
    }

    #[test]
    fn writing_to_a_browser_that_closed_its_end_fails_and_closes_the_pipe() {
        let (mut client, reader, _writer) = connection();
        drop(reader);
        assert_eq!(
            client
                .send("Page.enable", json!({}), None, deadline())
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
        let error = client
            .send("Page.enable", json!({}), None, deadline())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(error.to_string().contains("closed"), "{error}");
    }

    /// A scoped transport (the real rules) and the browser's two pipe ends.
    fn scoped(attached: bool) -> (DevToolsPipe, PipeReader, PipeWriter) {
        let (browser_read, writer) = io::pipe().unwrap();
        let (reader, browser_write) = io::pipe().unwrap();
        let mut pipe = DevToolsPipe::from_pipes(reader, writer).unwrap();
        if attached {
            pipe.mark_attached();
        }
        (pipe, browser_read, browser_write)
    }

    fn written_methods(pipe: DevToolsPipe, mut browser_read: PipeReader) -> Vec<String> {
        use std::io::Read;
        drop(pipe);
        let mut bytes = Vec::new();
        browser_read.read_to_end(&mut bytes).unwrap();
        bytes
            .split(|byte| *byte == 0)
            .filter(|frame| !frame.is_empty())
            .map(|frame| {
                let message: Value = serde_json::from_slice(frame).unwrap();
                message["method"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn a_refused_command_writes_not_one_byte() {
        let (mut pipe, browser_read, _browser_write) = scoped(true);
        let deadline = deadline();
        for (method, params, session) in [
            ("Network.getCookies", json!({}), None),
            ("Network.getAllCookies", json!({}), Some("S")),
            ("Storage.getCookies", json!({}), None),
            ("DOMStorage.getDOMStorageItems", json!({}), Some("S")),
            ("IndexedDB.requestDatabaseNames", json!({}), Some("S")),
            ("Target.getTargets", json!({}), None),
            ("Target.setDiscoverTargets", json!({"discover": true}), None),
            ("Target.setAutoAttach", json!({"autoAttach": true}), None),
            (
                "Runtime.evaluate",
                json!({"expression": "document.cookie"}),
                Some("S"),
            ),
            ("DOM.setFileInputFiles", json!({}), Some("S")),
            ("Input.dispatchDragEvent", json!({}), Some("S")),
            ("Browser.grantPermissions", json!({}), None),
            ("Page.setDownloadBehavior", json!({}), Some("S")),
            ("Browser.setDownloadBehavior", json!({}), None),
            ("Browser.setPermission", json!({}), None),
            ("Browser.close", json!({}), None),
            (
                "Target.attachToTarget",
                json!({"targetId": "USER-TAB"}),
                None,
            ),
            ("Target.closeTarget", json!({"targetId": "USER-TAB"}), None),
            (
                "Target.activateTarget",
                json!({"targetId": "USER-TAB"}),
                None,
            ),
            ("Page.enable", json!({}), Some("USER-SESSION")),
        ] {
            let error = pipe.send(method, params, session, deadline).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{method}");
            assert!(
                error.to_string().contains("refused before sending"),
                "{method}"
            );
        }
        assert!(written_methods(pipe, browser_read).is_empty());
    }

    #[test]
    fn the_clean_browser_may_still_be_closed_and_hardened() {
        let (mut pipe, browser_read, _browser_write) = scoped(false);
        for method in [
            "Browser.setDownloadBehavior",
            "Browser.setPermission",
            "Browser.close",
        ] {
            pipe.send(method, json!({}), None, deadline()).unwrap();
        }
        assert_eq!(written_methods(pipe, browser_read).len(), 3);
    }

    #[test]
    fn only_a_created_and_attached_target_can_be_driven() {
        let (mut pipe, browser_read, mut browser_write) = scoped(true);
        let create = pipe
            .send(
                "Target.createTarget",
                json!({"url": "about:blank", "newWindow": true}),
                None,
                deadline(),
            )
            .unwrap();
        reply(
            &mut browser_write,
            json!({"id": create, "result": {"targetId": "T1"}}),
        );
        pipe.receive(deadline()).unwrap();
        let attach = pipe
            .send(
                "Target.attachToTarget",
                json!({"targetId": "T1", "flatten": true}),
                None,
                deadline(),
            )
            .unwrap();
        reply(
            &mut browser_write,
            json!({"id": attach, "result": {"sessionId": "S1"}}),
        );
        pipe.receive(deadline()).unwrap();
        pipe.send("Page.enable", json!({}), Some("S1"), deadline())
            .unwrap();
        assert!(
            pipe.send("Page.enable", json!({}), Some("S2"), deadline())
                .is_err()
        );
        assert_eq!(
            written_methods(pipe, browser_read),
            [
                "Target.createTarget",
                "Target.attachToTarget",
                "Page.enable"
            ]
        );
    }

    #[test]
    fn events_of_other_sessions_and_targets_never_reach_the_caller() {
        let (mut pipe, _browser_read, mut browser_write) = scoped(true);
        pipe.scope.own("T1");
        pipe.scope_session_for_test("S1", "T1");
        for event in [
            json!({"method": "Page.frameNavigated", "sessionId": "USER", "params": {}}),
            json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": "U1", "type": "page"}}}),
            json!({"method": "Network.requestWillBeSent", "params": {}}),
            json!({"method": "Page.loadEventFired", "sessionId": "S1", "params": {}}),
        ] {
            reply(&mut browser_write, event);
        }
        let first = pipe.receive(deadline()).unwrap();
        assert_eq!(first["sessionId"], "S1");
    }

    #[test]
    fn a_popup_over_the_tab_limit_is_closed_on_the_wire_and_never_returned() {
        let (mut pipe, browser_read, mut browser_write) = scoped(true);
        for target in ["T1", "T2", "T3"] {
            pipe.scope.own(target);
        }
        pipe.scope_session_for_test("S1", "T1");
        reply(
            &mut browser_write,
            json!({"method": "Target.targetCreated", "params": {"targetInfo": {
                "targetId": "P1", "type": "page", "openerId": "T1"}}}),
        );
        reply(
            &mut browser_write,
            json!({"method": "Page.loadEventFired", "sessionId": "S1", "params": {}}),
        );
        let event = pipe.receive(deadline()).unwrap();
        assert_eq!(event["method"], "Page.loadEventFired");
        assert_eq!(pipe.owned_target_count(), 3);
        assert_eq!(written_methods(pipe, browser_read), ["Target.closeTarget"]);
    }

    #[test]
    fn a_dialog_in_the_agents_own_browser_is_dismissed_and_never_confirmed() {
        use std::io::Read;
        for attached in [false, true] {
            let (mut pipe, mut browser_read, mut browser_write) = scoped(attached);
            pipe.scope_session_for_test("S1", "T1");
            reply(
                &mut browser_write,
                json!({"method": "Page.javascriptDialogOpening", "sessionId": "S1",
                    "params": {"type": "confirm", "message": "Delete everything?"}}),
            );
            assert_eq!(pipe.receive(deadline()).unwrap()["method"], "Page.javascriptDialogOpening");
            drop(pipe);
            let mut bytes = Vec::new();
            browser_read.read_to_end(&mut bytes).unwrap();
            let written: Vec<Value> = bytes
                .split(|byte| *byte == 0)
                .filter(|frame| !frame.is_empty())
                .map(|frame| serde_json::from_slice(frame).unwrap())
                .collect();
            if attached {
                // The person's browser: the dialog is theirs to answer.
                assert!(written.is_empty(), "{written:?}");
            } else {
                assert_eq!(written.len(), 1, "the dialog was left open: {written:?}");
                assert_eq!(written[0]["method"], "Page.handleJavaScriptDialog");
                assert_eq!(written[0]["params"], json!({"accept": false}));
                assert_eq!(written[0]["sessionId"], "S1");
            }
        }
    }

    #[test]
    fn a_dialog_is_the_users_while_they_have_the_tabs() {
        let event = |method: &str, session: &str| {
            json!({"method": method, "sessionId": session, "params": {"type": "confirm"}})
        };
        for attached in [false, true] {
            let (mut pipe, mut browser_read, mut browser_write) = scoped(attached);
            for (session, target) in [("S1", "T1"), ("S2", "T2"), ("S3", "T3")] {
                pipe.scope_session_for_test(session, target);
            }
            pipe.begin_user_control();
            for message in [
                event("Page.javascriptDialogOpening", "S1"),
                event("Page.javascriptDialogOpening", "S2"),
                event("Page.javascriptDialogOpening", "S3"),
                // The user answers the second one and closes the third one's tab.
                event("Page.javascriptDialogClosed", "S2"),
                json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "S3"}}),
            ] {
                reply(&mut browser_write, message.clone());
                assert_eq!(pipe.receive(deadline()).unwrap()["method"], message["method"]);
            }
            assert_eq!(pipe.next_id, 1, "answered under the user's hands");
            pipe.end_user_control(deadline());
            // Nothing is left to dismiss a second time; a later dialog is dismissed at once.
            pipe.end_user_control(deadline());
            reply(&mut browser_write, event("Page.javascriptDialogOpening", "S2"));
            pipe.receive(deadline()).unwrap();
            drop(pipe);
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut browser_read, &mut bytes).unwrap();
            let dismissed: Vec<Value> = bytes
                .split(|byte| *byte == 0)
                .filter(|frame| !frame.is_empty())
                .map(|frame| serde_json::from_slice(frame).unwrap())
                .collect();
            let sessions: Vec<_> = dismissed.iter().map(|sent| sent["sessionId"].as_str().unwrap()).collect();
            // The person's own browser: no dialog is ever answered for them.
            assert_eq!(sessions, if attached { vec![] } else { vec!["S1", "S2"] });
            assert!(dismissed.iter().all(|sent| sent["params"] == json!({"accept": false})), "{dismissed:?}");
        }
    }

    #[test]
    fn a_dismissal_counts_only_when_the_browser_accepts_it() {
        use std::io::{BufRead, BufReader};
        let opening = json!({"method": "Page.javascriptDialogOpening", "sessionId": "S1",
            "params": {"type": "alert", "message": "Fixture alert"}});
        for (answer, dismissed) in [
            (json!({"result": {}}), true),
            (json!({"error": {"code": -32000, "message": "refused"}}), false),
        ] {
            let (mut pipe, browser_read, mut browser_write) = scoped(false);
            pipe.scope_session_for_test("S1", "T1");
            reply(&mut browser_write, opening.clone());
            assert_eq!(pipe.receive(deadline()).unwrap()["method"], "Page.javascriptDialogOpening");
            let mut frame = Vec::new();
            BufReader::new(browser_read).read_until(0, &mut frame).unwrap();
            frame.pop();
            let sent: Value = serde_json::from_slice(&frame).unwrap();
            let mut message = answer;
            message["id"] = sent["id"].clone();
            message["sessionId"] = json!("S1");
            reply(&mut browser_write, message);
            let outcome = pipe.receive(deadline()).unwrap();
            assert_eq!(outcome["method"], "Ragon.dialogAnswered", "{outcome}");
            assert_eq!(outcome["sessionId"], "S1");
            assert_eq!(outcome["params"], json!({"type": "alert", "dismissed": dismissed}));
        }
        // The command cannot be written at all.
        let (mut pipe, browser_read, mut browser_write) = scoped(false);
        pipe.scope_session_for_test("S1", "T1");
        drop(browser_read);
        reply(&mut browser_write, opening);
        let outcome = pipe.receive(deadline()).unwrap();
        assert_eq!(outcome["method"], "Ragon.dialogAnswered", "{outcome}");
        assert_eq!(outcome["params"]["dismissed"], false);
    }
}
