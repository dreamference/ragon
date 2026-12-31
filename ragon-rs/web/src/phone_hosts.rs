//! The phone page's way to a session host linked to the user's account (specs/
//! DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §8): the thread a notification names may run there. The way
//! is the one the terminal client takes, `Ragon-Watch: <server id>` on the primary's gate with this
//! node's own sign-in, so there is no second trust path. The gate lets an administrator WATCH other
//! accounts' hosts too, so this node first requires the host in the account's own list.
//!
//! A page's message for a linked host is rebuilt from the fields named here, never passed on: a page
//! cannot give another machine a folder, a sandbox or an approval policy.

use std::path::Path;

use axum::http::HeaderValue;
use axum::http::header;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::server::Server;

/// The gate's list of the account's own session hosts.
const HOSTS_PATH: &str = "/ragon/v1/relay/hosts";
/// The header that names the host an attach is for.
const HOST_HEADER: &str = "ragon-watch";
/// The approvals the page can answer, and the questions it only announces (`phone.js` has the same).
const APPROVALS: [&str; 2] = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
const ELSEWHERE: [&str; 3] = ["item/permissions/requestApproval", "item/tool/requestUserInput", "mcpServer/elicitation/request"];

/// A connection to a linked host's app-server, through the gate on this machine.
pub(crate) type HostStream = tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;

/// What decides whether a session on this node or on a linked host may be opened from a
/// notification, or announced by one. Every fact is read when it is needed, never kept.
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    /// `[features] remote_sessions`.
    pub switch: bool,
    /// The phone page is on.
    pub page: bool,
    /// The browser's account sign-in is live, asked now; "could not be asked" is not live.
    pub signed_in: bool,
    /// The session is on this node, or on a host the account owns and the gate has linked now.
    pub host: bool,
}

impl Facts {
    /// Whether a tap may open the session.
    pub fn may_open(self) -> bool {
        self.switch && self.page && self.signed_in && self.host
    }
    /// Whether a notification may leave this machine: also asked for on that device, and
    /// `/airgapped` not on.
    pub fn may_notify(self, opted_in: bool, airgapped: bool) -> bool {
        self.may_open() && opted_in && !airgapped
    }
}

/// Whether a text is shaped like a thread or host id: what `phone.js` and `phone-sw.js` accept.
pub fn id_ok(id: &str) -> bool {
    (1..=200).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b':' | b'-'))
}

/// Whether the switch and the page are on: read at every use, so switching either off counts at once.
pub(crate) fn on(server: &Server) -> bool {
    crate::phone::page_on(&server.config.state_dir) && crate::phone::notifications_on(&server.config.codex_home)
}

/// The ids of the account's own hosts that are linked now. A host that lets in paired devices only
/// is not one of them: this node is no such device.
fn own_linked(answer: &Value) -> Vec<String> {
    let yes = |host: &Value, field: &str| host.get(field).and_then(Value::as_bool) == Some(true);
    let hosts = answer.get("hosts").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    hosts.iter()
        .filter(|host| yes(host, "linked") && !yes(host, "device_only"))
        .filter_map(|host| host.get("server_id")?.as_str())
        .filter(|id| id_ok(id))
        .map(str::to_string)
        .collect()
}

/// The gate on this machine and this node's sign-in to it.
async fn gate(server: &Server) -> Result<(crate::phone::Gate, HeaderValue), String> {
    let gate = crate::phone::gate(server)
        .ok_or("The gate for linked computers is not on this machine.")?;
    let credential = server.primary_credential().await.map_err(|_| "This node is not signed in. Run `ragon login` on it.")?;
    Ok((gate, credential))
}

/// Asks the gate which of the account's hosts are linked now; `Err` when it could not be asked. A
/// gate that refuses, or has no hosts to offer, names none.
pub(crate) async fn linked(server: &Server) -> Result<Vec<String>, String> {
    let (gate, credential) = gate(server).await?;
    match crate::phone::ask_primary("GET", HOSTS_PATH, &gate, credential, None).await? {
        (200, answer) => Ok(own_linked(&answer)),
        (400..=499, _) => Ok(Vec::new()),
        (status, _) => Err(format!("the primary answered {status}")),
    }
}

/// Whether `host` is the account's own and linked now. "Could not be asked" is no.
pub(crate) async fn is_linked(server: &Server, host: &str) -> bool {
    linked(server).await.is_ok_and(|hosts| hosts.iter().any(|own| own == host))
}

/// Connects to `host`, if it is the account's own and linked now.
pub(crate) async fn connect(server: &Server, host: &str) -> Result<HostStream, String> {
    if !is_linked(server, host).await {
        return Err("That computer is not linked to your account now.".into());
    }
    let (gate, credential) = gate(server).await?;
    let failed = || "That computer could not be reached.".to_string();
    let mut request = format!("wss://{}/", gate.authority()).into_client_request().map_err(|_| failed())?;
    request.headers_mut().insert(header::AUTHORIZATION, credential);
    request.headers_mut().insert(HOST_HEADER, HeaderValue::from_str(host).map_err(|_| failed())?);
    let attach = async {
        let stream = gate.connect().await.ok()?;
        Some(tokio_tungstenite::client_async(request, stream).await.ok()?.0)
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), attach).await.ok().flatten().ok_or_else(failed)
}

/// The page's message for a linked host, rebuilt from the fields it may set; `waiting` says whether
/// an approval with that id was asked on this connection and is not answered yet.
pub(crate) fn page_message(message: &Value, waiting: impl Fn(&str) -> bool) -> Result<Value, String> {
    let refused = || "The phone page does not send that to a linked computer.".to_string();
    let id = message.get("id").filter(|id| id.is_string() || id.is_i64() || id.is_u64());
    let Some(method) = message.get("method") else {
        let id = id.ok_or_else(refused)?;
        let decision = message.pointer("/result/decision").and_then(Value::as_str).filter(|d| matches!(*d, "accept" | "decline")).ok_or_else(refused)?;
        if !waiting(&id.to_string()) {
            return Err("That approval is no longer waiting.".into());
        }
        return Ok(json!({ "id": id, "result": { "decision": decision } }));
    };
    let method = method.as_str().ok_or_else(refused)?;
    if method == "initialized" {
        return Ok(json!({ "method": method }));
    }
    let id = id.ok_or_else(refused)?;
    let thread = || message.pointer("/params/threadId").and_then(Value::as_str).filter(|id| id_ok(id)).ok_or_else(refused);
    let params = match method {
        // Without `experimentalApi` the app-server leaves `additionalPermissions` out of what it asks.
        "initialize" => json!({ "clientInfo": { "name": "ragon-phone", "title": "Ragon phone page", "version": "1" }, "capabilities": { "experimentalApi": true } }),
        "thread/list" => json!({ "limit": 30 }),
        "thread/resume" => crate::phone_history::resume(&json!(thread()?)),
        "thread/turns/list" => crate::phone_history::older(thread()?, message.pointer("/params/cursor")).ok_or_else(refused)?,
        "turn/start" => {
            let text = message.pointer("/params/input/0/text").and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty() && text.len() <= crate::phone::PROMPT_MAX).ok_or_else(refused)?;
            json!({ "threadId": thread()?, "input": [{ "type": "text", "text": text }] })
        }
        _ => return Err(refused()),
    };
    Ok(json!({ "id": id, "method": method, "params": params }))
}

/// What a message of a linked host is to the page.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FromHost {
    /// An approval the page may answer, by request id.
    Approval(String),
    /// An approval answered or withdrawn, by request id.
    Resolved(String),
    /// Shown as it is.
    Show,
    /// Another client's to answer (a tool call, a token refresh): the page never sees it.
    Hide,
}

pub(crate) fn from_host(message: &Value) -> FromHost {
    let id = message.get("id");
    match (message.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) if APPROVALS.contains(&method) => FromHost::Approval(id.to_string()),
        (Some(method), Some(_)) if !ELSEWHERE.contains(&method) => FromHost::Hide,
        (Some("serverRequest/resolved"), None) => {
            FromHost::Resolved(message.pointer("/params/requestId").map(Value::to_string).unwrap_or_default())
        }
        _ => FromHost::Show,
    }
}

/// Whether the thread's own air-gap level, or its folder's, keeps its events on this machine.
pub(crate) fn thread_sealed(thread: &str, cwd: Option<&str>) -> bool {
    crate::server::thread_airgapped_on(Some(thread), cwd.map(Path::new))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fact_is_needed_to_open_and_to_notify() {
        let all = Facts { switch: true, page: true, signed_in: true, host: true };
        assert!(all.may_open() && all.may_notify(true, false));
        for one in [Facts { switch: false, ..all }, Facts { page: false, ..all }, Facts { signed_in: false, ..all }, Facts { host: false, ..all }] {
            assert!(!one.may_open() && !one.may_notify(true, false), "{one:?}");
        }
        assert!(!all.may_notify(false, false), "not opted in");
        assert!(!all.may_notify(true, true), "/airgapped is on");
    }

    #[test]
    fn only_the_accounts_own_linked_hosts_count() {
        let answer = json!({ "hosts": [
            { "server_id": "h1", "linked": true, "device_only": false },
            { "server_id": "h2", "linked": false, "device_only": false },
            { "server_id": "h3", "linked": true, "device_only": true },
            { "server_id": "h/4", "linked": true, "device_only": false },
            { "linked": true },
        ] });
        assert_eq!(own_linked(&answer), ["h1"]);
        assert!(own_linked(&json!({ "hosts": "h1" })).is_empty());
    }

    #[test]
    fn a_page_message_for_a_linked_host_keeps_only_its_own_fields() {
        let none = |_: &str| false;
        let resumed = page_message(&json!({ "id": 2, "method": "thread/resume", "params": { "threadId": "t1", "cwd": "/", "sandbox": "danger-full-access" } }), none);
        assert_eq!(resumed.unwrap(), json!({ "id": 2, "method": "thread/resume", "params": crate::phone_history::resume(&json!("t1")) }));
        let turn = page_message(&json!({ "id": 3, "method": "turn/start", "params": { "threadId": "t1", "approvalPolicy": "never", "input": [{ "type": "text", "text": "go", "x": 1 }] } }), none);
        assert_eq!(turn.unwrap()["params"], json!({ "threadId": "t1", "input": [{ "type": "text", "text": "go" }] }));
        // The page shows the wider permissions a command asks for, so the host must be asked to send them.
        let hello = page_message(&json!({ "id": 1, "method": "initialize", "params": { "capabilities": { "optOutNotificationMethods": ["item/started"] } } }), none);
        assert_eq!(hello.unwrap()["params"]["capabilities"], json!({ "experimentalApi": true }));
        for bad in [
            json!({ "id": 4, "method": "config/read" }),
            json!({ "id": 5, "method": "thread/shellCommand", "params": { "threadId": "t1", "command": "id" } }),
            json!({ "method": "thread/list" }),
            json!({ "id": 6, "method": "thread/resume", "params": { "threadId": "../t" } }),
            json!({ "id": 7, "result": { "decision": "accept" } }),
            json!(null),
        ] {
            assert!(page_message(&bad, none).is_err(), "{bad}");
        }
        let waiting = |id: &str| id == "\"ap-1\"";
        let answer = |decision: &str| page_message(&json!({ "id": "ap-1", "result": { "decision": decision, "x": 1 } }), waiting);
        assert_eq!(answer("accept").unwrap(), json!({ "id": "ap-1", "result": { "decision": "accept" } }));
        assert!(answer("acceptForSession").is_err());
    }

    #[test]
    fn a_linked_hosts_requests_for_other_clients_stay_hidden() {
        assert_eq!(from_host(&json!({ "id": 1, "method": "item/tool/call" })), FromHost::Hide);
        assert_eq!(from_host(&json!({ "id": 1, "method": APPROVALS[0] })), FromHost::Approval("1".into()));
        assert_eq!(from_host(&json!({ "id": 1, "method": ELSEWHERE[1] })), FromHost::Show);
        assert_eq!(from_host(&json!({ "method": "serverRequest/resolved", "params": { "requestId": 1 } })), FromHost::Resolved("1".into()));
        assert_eq!(from_host(&json!({ "id": 1, "result": {} })), FromHost::Show);
    }
}
