//! `ragon relay claim|list|revoke`: the account's side of remote control through the node
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4). A host (an unmodified Codex, through
//! `ragon relay-forward`, or a Ragon one) shows a pairing code; `claim` pairs it with the signed-in
//! account, `list` shows the account's hosts and whether each is linked, `revoke` forgets one.
//!
//! A desktop answers a claim with a credential for the device that made it, and only that device can
//! drive the desktop. It is kept in the Ragon home, readable by the user alone, and never printed;
//! `ragon --remote <address> --watch <host id>` sends it (`relay_forward.rs`).
//!
//! The three calls are `POST /ragon/v1/relay/claim`, `GET /ragon/v1/relay/hosts` and `POST
//! /ragon/v1/relay/revoke` on the node's front door (`vllm_server/model_gate_control.py`), with
//! the account's own bearer. Only the primary answers them, so the calls go to the primary the
//! account signed in to ([`primary_base`]) and never to another node, whichever node this machine
//! uses for its model; `--address` names the primary's address when it cannot be found. Fail
//! closed: the bearer goes only over HTTPS or loopback, a redirect is never followed, an answer
//! that is not the documented shape is an error, and what the node says is printed with control
//! characters removed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::redirect::Policy;
use serde_json::{Value, json};

const CLAIM_PATH: &str = "/ragon/v1/relay/claim";
const HOSTS_PATH: &str = "/ragon/v1/relay/hosts";
const REVOKE_PATH: &str = "/ragon/v1/relay/revoke";
const CALL_LIMIT: Duration = Duration::from_secs(20);
const GATE_INFO_LIMIT: Duration = Duration::from_secs(5);
const ANSWER_MAX: usize = 1 << 20;
const CODE_MAX: usize = 64;
const ID_MAX: usize = 128;

pub const USAGE: &str = "Usage: ragon relay claim <pairing code>   pair the host that shows this code with your account\n\
       ragon relay list                  your hosts, and whether each is linked now\n\
       ragon relay revoke <host id>      forget a host and end its sessions\n\
\n\
The calls go to the primary you signed in to. --address wss://<primary>:<port>/ says where it is\n\
when this machine cannot find it.";

/// A 404 for the route itself, not for a code or a host: a primary with remote control off (the
/// default), a secondary, and a gate without these routes all answer so.
const NOT_SERVED: &str = "Remote control through the node is not available at that address: it is switched off there (the default), or the address is not the primary's. To switch it on, set remote_control = true under [features] in the config.toml of the primary's gate.";

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Claim(String),
    List,
    Revoke(String),
    Usage,
}

impl Request {
    /// Reads the arguments after `relay`; anything unexpected is `Usage`.
    pub fn from_args(args: &[String]) -> Request {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["claim", code] if is_code(code) => Request::Claim((*code).to_string()),
            ["list"] => Request::List,
            ["revoke", id] if is_id(id) => Request::Revoke((*id).to_string()),
            _ => Request::Usage,
        }
    }
}

/// Takes `--address <address>` out of the arguments. `None` for a usage error: no value, or given
/// twice.
fn split_address(args: &[String]) -> Option<(Vec<String>, Option<String>)> {
    let mut words = Vec::new();
    let mut address = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg != "--address" {
            words.push(arg.clone());
            continue;
        }
        let value = rest
            .next()
            .filter(|value| !value.is_empty() && !value.starts_with('-'))?;
        if address.replace(value.clone()).is_some() {
            return None;
        }
    }
    Some((words, address))
}

/// A pairing code as a host shows it: the base64url alphabet (letters, digits, dash, underscore).
fn is_code(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= CODE_MAX
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// A host id as the node issues it: nothing that could change a URL or a document.
fn is_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= ID_MAX
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Where the credential for host `server_id` of the primary `primary` is kept. `None` for an id that
/// is not one file name.
fn credential_file(home: &Path, primary: &str, server_id: &str) -> Option<PathBuf> {
    let name = |id: &str| is_id(id) && !id.starts_with('.');
    (name(primary) && name(server_id))
        .then(|| home.join("relay-clients").join(primary).join(server_id))
}

/// The credential this device got when it claimed `server_id`'s pairing code at the primary it is
/// signed in to; `None` for a host that gave none.
pub fn saved_credential(home: &Path, server_id: &str) -> Option<String> {
    let primary = crate::auth::switcher::read_state(home).ok()?.active?;
    let text = std::fs::read_to_string(credential_file(home, &primary, server_id)?).ok()?;
    Some(text.trim().to_string()).filter(|credential| is_id(credential))
}

/// Keeps the credential of a claim's answer; the host's id when there was one.
fn keep_credential(document: &Value, account: &Account<'_>) -> Result<Option<String>, String> {
    let Some(token) = document.get("client_token") else {
        return Ok(None);
    };
    let odd = "The node paired this device but its answer was not in the expected shape.";
    let token = token.as_str().filter(|token| is_id(token)).ok_or(odd)?;
    let id = document
        .get("server_id")
        .and_then(Value::as_str)
        .ok_or(odd)?;
    let file = credential_file(account.home, account.primary, id).ok_or(odd)?;
    crate::auth::pin::write_private(&file, token.as_bytes()).map_err(|error| {
        format!(
            "The node paired this device, but its credential could not be kept: {error}. Remove the device on the computer that showed the code and pair again."
        )
    })?;
    Ok(Some(id.to_string()))
}

/// The session address (`wss://host:port/`) of the gate at `base`.
fn session_address(base: &reqwest::Url) -> String {
    let base = base.as_str();
    match base.strip_prefix("http") {
        Some(rest) => format!("ws{rest}"),
        None => base.to_string(),
    }
}

/// Validates the gate's origin before a credential can be sent there.
fn gate_url(base: &str) -> Result<reqwest::Url, String> {
    let bad = || "Refusing to send your sign-in to an invalid gate address.".to_string();
    let url = reqwest::Url::parse(base.trim()).map_err(|_| bad())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    let loopback = url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    match url.scheme() {
        "https" if url.host().is_some() => Ok(url),
        "http" if loopback => Ok(url),
        _ => {
            Err("Refusing to send your sign-in over a plain connection to another machine.".into())
        }
    }
}

fn relay_client(base: &reqwest::Url, home: &Path) -> Result<reqwest::Client, String> {
    let route =
        crate::destination::require_direct(base.as_str(), home).map_err(|e| e.to_string())?;
    let builder = route
        .apply(reqwest::Client::builder())
        .no_proxy()
        .timeout(CALL_LIMIT)
        .redirect(Policy::none());
    let builder = if base.scheme() == "https" {
        let (primary, pem) = crate::remote_join::pinned_primary(home)
            .ok_or("No CA is pinned for the primary yet. Run ragon login.")?;
        if let Some(bound) =
            crate::proxy::overlay_binding().filter(|bound| bound.covers(base.as_str()))
        {
            if bound.node_id != primary {
                return Err("The selected gate is not the signed-in primary.".into());
            }
            bound.apply(builder)
        } else {
            let pin = reqwest::Certificate::from_pem(
                &std::fs::read(pem).map_err(|_| "Cannot read the primary CA.")?,
            )
            .map_err(|_| "Cannot load the primary CA.")?;
            builder
                .tls_built_in_root_certs(false)
                .add_root_certificate(pin)
        }
    } else if base.host_str() == Some("localhost") {
        use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
        builder.resolve_to_addrs(
            "localhost",
            &[
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
            ],
        )
    } else {
        builder
    };
    builder.build().map_err(|error| clean(&error.to_string()))
}

/// The node's own text with control characters (and anything that is not printable) removed.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// The line that says why a call was refused.
pub fn error_line(status: u16, document: &Value) -> String {
    let said = document
        .get("detail")
        .or_else(|| document.pointer("/error/message"))
        .and_then(Value::as_str)
        .map(clean)
        .filter(|s| !s.is_empty());
    let said = said.filter(|s| status != 404 || !s.eq_ignore_ascii_case("not found"));
    match (status, said) {
        (401, _) => {
            "Not signed in, or the sign-in is no longer valid. Run ragon login.".to_string()
        }
        (404, Some(message)) => message,
        (429, Some(message)) => message,
        (503, Some(message)) => format!("The node's relay is not available: {message}"),
        (404, None) => NOT_SERVED.to_string(),
        (code, Some(message)) => format!("The node answered {code}: {message}"),
        (code, None) => format!("The node answered {code}."),
    }
}

/// The lines `list` prints. `None` when the answer is not the documented shape.
pub fn host_lines(document: &Value) -> Option<Vec<String>> {
    let rows = document.get("hosts")?.as_array()?;
    let mut lines = Vec::new();
    for row in rows {
        let id = clean(row.get("server_id")?.as_str()?);
        let name = clean(row.get("name")?.as_str()?);
        let paired = row.get("paired")?.as_bool()?;
        let linked = row.get("linked")?.as_bool()?;
        let state = match (paired, linked) {
            (true, true) => "paired, linked",
            (true, false) => "paired, not linked",
            (false, true) => "linked, not paired (ragon relay claim <code>)",
            (false, false) => "not paired, not linked",
        };
        lines.push(format!("{id}  {name}  {state}"));
    }
    if lines.is_empty() {
        lines.push(
            "No hosts. Start a host with remote control and claim the code it shows.".to_string(),
        );
    }
    Some(lines)
}

/// One call to the node: the status and the JSON document (`Null` when the body is not JSON).
async fn call(
    client: &reqwest::Client,
    base: &reqwest::Url,
    route: (&str, &str),
    bearer: &str,
    body: Option<Value>,
) -> Result<(u16, Value), String> {
    let mut url = base.clone();
    url.set_path(route.1);
    let mut request = if route.0 == "GET" {
        client.get(url)
    } else {
        client.post(url)
    };
    request = request.bearer_auth(bearer);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let mut response = request
        .send()
        .await
        .map_err(|error| format!("Could not reach the primary: {}", clean(&error.to_string())))?;
    let status = response.status().as_u16();
    let mut raw = Vec::new();
    while let Some(piece) = response
        .chunk()
        .await
        .map_err(|error| format!("The node's answer broke off: {}", clean(&error.to_string())))?
    {
        if piece.len() > ANSWER_MAX - raw.len() {
            return Err("The node's answer is too large.".to_string());
        }
        raw.extend_from_slice(&piece);
    }
    Ok((status, serde_json::from_slice(&raw).unwrap_or(Value::Null)))
}

/// Runs a request against `base` as `account`; the lines to print, or the error to print.
async fn execute(
    request: &Request,
    base: &str,
    account: &Account<'_>,
) -> Result<Vec<String>, String> {
    let base = gate_url(base)?;
    let client = relay_client(&base, account.home)?;
    let (route, body) = match request {
        // The name and system are what the host's list of paired devices shows.
        Request::Claim(code) => (
            ("POST", CLAIM_PATH),
            Some(json!({
                "code": code,
                "display_name": crate::remote_join::hostname(),
                "platform": std::env::consts::OS,
            })),
        ),
        Request::List => (("GET", HOSTS_PATH), None),
        Request::Revoke(id) => (("POST", REVOKE_PATH), Some(json!({ "server_id": id }))),
        Request::Usage => return Ok(USAGE.lines().map(str::to_string).collect()),
    };
    let (status, document) = call(&client, &base, route, account.bearer, body).await?;
    if status != 200 {
        return Err(error_line(status, &document));
    }
    let odd = || "The node's answer was not in the expected shape.".to_string();
    match request {
        Request::Claim(_) => {
            let name = document
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(odd)?;
            let mut lines = vec![format!("Paired {}.", clean(name))];
            if let Some(id) = keep_credential(&document, account)? {
                lines.push(format!(
                    "Open it from this device: ragon --remote {} --watch {id}",
                    session_address(&base)
                ));
            }
            Ok(lines)
        }
        Request::List => host_lines(&document).ok_or_else(odd),
        Request::Revoke(asked) => {
            let id = document
                .get("revoked")
                .and_then(Value::as_str)
                .ok_or_else(odd)?;
            if id != asked {
                return Err(odd());
            }
            if let Some(file) = credential_file(account.home, account.primary, id) {
                let _ = std::fs::remove_file(file);
            }
            Ok(vec![format!("Revoked {}.", clean(id))])
        }
        Request::Usage => Ok(Vec::new()),
    }
}

/// The origin of the primary `primary` (its node id). `gate`, the node this machine uses, counts
/// only when it names itself as that primary: it may as well be a secondary or the least loaded
/// node. Else the primary is `find`'s (the remembered node or one on the network with the
/// primary's id), at the name its certificate covers. Never another node: when it is not found
/// the refusal names it.
async fn primary_base(
    primary: &str,
    gate: Option<String>,
    find: impl FnOnce(&str) -> Option<ragon_node_locator::Node> + Send + 'static,
) -> Result<String, String> {
    // A plain address on another machine is never sent the sign-in, so it is not asked either.
    let gate = gate
        .map(|gate| crate::reachable_gate(gate.trim().trim_end_matches('/')))
        .filter(|gate| gate_url(gate).is_ok());
    if let Some(gate) = gate {
        let client = crate::proxy::direct_client(GATE_INFO_LIMIT)
            .map_err(|error| clean(&error.to_string()))?;
        let info = crate::auth::fetch_info(&client, &gate).await;
        if info.is_some_and(|info| info.node_id == primary) {
            return Ok(gate);
        }
    }
    let id = primary.to_string();
    // The search (the remembered node, then a browse of the network) blocks.
    let found = tokio::task::spawn_blocking(move || find(&id).filter(|node| node.node == id))
        .await
        .ok()
        .flatten();
    match found.and_then(|node| crate::remote_default::node_address(&node)) {
        Some(address) => address_base(&address),
        None => Err(format!(
            "Remote control is the primary's, and this machine cannot find your primary {}. Give its address: --address wss://<primary>:<port>/",
            clean(primary)
        )),
    }
}

/// The origin behind a session address (`wss://host:port/`, or `ws://` on this machine).
fn address_base(address: &str) -> Result<String, String> {
    crate::remote_attach::parse_target(address)
        .map(|target| target.http_url())
        .map_err(|refusal| refusal.to_string())
}

/// Who asks: the Ragon home, the account's bearer and the id of the primary it signed in to.
struct Account<'a> {
    home: &'a Path,
    bearer: &'a str,
    primary: &'a str,
}

/// Finds the primary (`address` when the user gave one) and runs the request there. `gate` says
/// which node this machine uses; it is asked only when there is no `address`.
async fn run<G: Future<Output = Option<String>>>(
    request: &Request,
    address: Option<&str>,
    account: &Account<'_>,
    gate: impl FnOnce() -> G,
    find: impl FnOnce(&str) -> Option<ragon_node_locator::Node> + Send + 'static,
) -> Result<Vec<String>, String> {
    let base = match address {
        Some(address) => address_base(address)?,
        None => primary_base(account.primary, gate().await, find).await?,
    };
    execute(request, &base, account).await
}

/// `ragon relay …`. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let (request, address) = match split_address(args) {
        Some((words, address)) => (Request::from_args(&words), address),
        None => (Request::Usage, None),
    };
    if request == Request::Usage {
        eprintln!("{USAGE}");
        return 2;
    }
    let Some(home) = crate::auth::local::ragon_home() else {
        eprintln!("Cannot find the Ragon home.");
        return 1;
    };
    let Some(bearer) =
        crate::auth::local::bearer(&home, None).filter(|token| !token.starts_with("sk-ragon-"))
    else {
        eprintln!("{}", crate::auth::NOT_SIGNED_IN);
        return 1;
    };
    let Some(primary) = crate::auth::switcher::read_state(&home)
        .ok()
        .and_then(|state| state.active)
        .filter(|id| !id.trim().is_empty())
    else {
        eprintln!("{}", crate::auth::NOT_SIGNED_IN);
        return 1;
    };
    let account = Account {
        home: &home,
        bearer: &bearer,
        primary: &primary,
    };
    // No node in use is no reason to stop: the primary is then looked for by its id.
    let gate = || async { crate::node::resolve_host(false).await.ok() };
    let find = crate::remote_default::find_primary;
    match run(&request, address.as_deref(), &account, gate, find).await {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(message) => {
            eprintln!("{message}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{execute as execute_at, *};

    async fn execute(request: &Request, base: &str, bearer: &str) -> Result<Vec<String>, String> {
        let home = tempfile::tempdir().unwrap();
        execute_at(request, base, &account_in(home.path(), bearer)).await
    }

    fn account_in<'a>(home: &'a Path, bearer: &'a str) -> Account<'a> {
        Account {
            home,
            bearer,
            primary: "P",
        }
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    fn stand_in(
        status: &'static str,
        body: &'static str,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        stand_in_for(vec![(status, body)])
    }

    /// A stand-in node on loopback: for each answer it reads one request whole and hands it over.
    fn stand_in_for(
        answers: Vec<(&'static str, &'static str)>,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (status, body) in answers {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    request.push_str(&line);
                }
                let mut payload = vec![0; length];
                let _ = reader.read_exact(&mut payload);
                request.push_str(&String::from_utf8_lossy(&payload));
                let _ = send.send(request);
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, receive)
    }

    #[test]
    fn the_command_line_is_read_strictly() {
        assert_eq!(
            Request::from_args(&args(&["claim", "ABCD-1234"])),
            Request::Claim("ABCD-1234".into())
        );
        assert_eq!(
            Request::from_args(&args(&["claim", "Ab_-9z_Q"])),
            Request::Claim("Ab_-9z_Q".into())
        );
        assert_eq!(Request::from_args(&args(&["list"])), Request::List);
        assert_eq!(
            Request::from_args(&args(&["revoke", "srv_1"])),
            Request::Revoke("srv_1".into())
        );
        for bad in [
            &["claim"][..],
            &["claim", "a b"],
            &["claim", "../x"],
            &["claim", "a", "b"],
            &["list", "x"],
            &["revoke"],
            &["revoke", "a/b"],
            &["revoke", "a\"b"],
            &[],
            &["other"],
        ] {
            assert_eq!(Request::from_args(&args(bad)), Request::Usage, "{bad:?}");
        }
        assert_eq!(
            Request::from_args(&args(&["claim", &"a".repeat(65)])),
            Request::Usage
        );
        assert_eq!(
            Request::from_args(&args(&["revoke", &"a".repeat(129)])),
            Request::Usage
        );
    }

    #[test]
    fn the_bearer_goes_only_over_https_or_to_this_machine() {
        for good in ["https://node.local:8000", "http://localhost:8000"] {
            assert!(gate_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://node.local:8000",
            "ftp://localhost",
            "",
            "http://localhost.example",
            "https://node.local/base",
            "https://node.local/?query",
            "https://user@node.local",
        ] {
            assert!(gate_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn refusals_are_said_plainly_and_the_nodes_text_is_cleaned() {
        let doc = json!({"error": {"message": "Pairing code not found.\u{1b}[31m"}});
        assert_eq!(error_line(404, &doc), "Pairing code not found.[31m");
        assert!(error_line(401, &Value::Null).contains("ragon login"));
        assert!(
            error_line(
                503,
                &json!({"error": {"message": "The relay is not set up."}})
            )
            .starts_with("The node's relay is not available")
        );
        // The gate's own answer while the switch is off, and a secondary's (model_gate_control.py).
        for document in [json!({"detail": "Not Found"}), Value::Null] {
            let line = error_line(404, &document);
            assert!(line.contains("switched off"), "{line}");
            assert!(line.contains("not the primary's"), "{line}");
        }
        assert_eq!(
            error_line(404, &json!({"detail": "Remote app server not found"})),
            "Remote app server not found"
        );
        assert_eq!(error_line(500, &Value::Null), "The node answered 500.");
    }

    #[test]
    fn the_host_list_reads_the_documented_shape_and_nothing_else() {
        let doc = json!({"hosts": [
            {"server_id": "a", "name": "devbox", "paired": true, "linked": true},
            {"server_id": "b", "name": "old", "paired": true, "linked": false},
            {"server_id": "c", "name": "new", "paired": false, "linked": true}]});
        let lines = host_lines(&doc).unwrap();
        assert_eq!(lines[0], "a  devbox  paired, linked");
        assert_eq!(lines[1], "b  old  paired, not linked");
        assert!(lines[2].contains("ragon relay claim"));
        assert_eq!(host_lines(&json!({"hosts": []})).unwrap().len(), 1);
        assert!(host_lines(&json!({"hosts": [{"server_id": "a"}]})).is_none());
        assert!(host_lines(&json!({"hosts": "x"})).is_none());
        assert!(host_lines(&Value::Null).is_none());
    }

    #[test]
    async fn claim_posts_the_code_with_the_bearer_and_reports_the_host() {
        let (base, seen) = stand_in("200 OK", r#"{"server_id":"s1","name":"devbox"}"#);
        let lines = execute(&Request::Claim("1234-5678".into()), &base, "sk-test")
            .await
            .unwrap();
        assert_eq!(lines, vec!["Paired devbox.".to_string()]);
        let request = seen.recv().unwrap();
        assert!(
            request.starts_with("POST /ragon/v1/relay/claim "),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer sk-test")
        );
        let sent: Value =
            serde_json::from_str(&request[request.find('{').unwrap()..]).unwrap();
        assert_eq!(sent["code"], "1234-5678");
        assert_eq!(sent["platform"], std::env::consts::OS);
        assert!(!sent["display_name"].as_str().unwrap().is_empty());
    }

    #[test]
    async fn a_desktops_credential_is_kept_privately_never_printed_and_forgotten_on_revoke() {
        let home = tempfile::tempdir().unwrap();
        let active = |primary: &str| {
            let state = json!({"version": 2, "active": primary});
            std::fs::write(home.path().join("auth.json"), state.to_string()).unwrap();
        };
        active("P");
        let (base, _seen) = stand_in_for(vec![
            (
                "200 OK",
                r#"{"server_id":"srv_1","name":"desk","client_id":"cli_a","client_token":"cli_a.s-e_cret"}"#,
            ),
            ("404 Not Found", r#"{"detail":"Remote app server not found"}"#),
            ("200 OK", r#"{"revoked":"srv_1"}"#),
        ]);
        let account = account_in(home.path(), "k");
        let lines = execute_at(&Request::Claim("x".into()), &base, &account)
            .await
            .unwrap();
        let address = base.replace("http://", "ws://");
        assert_eq!(
            lines,
            [
                "Paired desk.".to_string(),
                format!("Open it from this device: ragon --remote {address}/ --watch srv_1"),
            ]
        );
        let kept = || saved_credential(home.path(), "srv_1");
        assert_eq!(kept().as_deref(), Some("cli_a.s-e_cret"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = credential_file(home.path(), "P", "srv_1").unwrap();
            let mode = std::fs::metadata(file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Another host, or an account at another primary, never gets it.
        assert_eq!(saved_credential(home.path(), "srv_2"), None);
        active("Q");
        assert_eq!(kept(), None);
        active("P");

        let revoke = Request::Revoke("srv_1".into());
        assert!(execute_at(&revoke, &base, &account).await.is_err());
        assert!(kept().is_some(), "a refused revoke changes nothing");
        execute_at(&revoke, &base, &account).await.unwrap();
        assert_eq!(kept(), None);
    }

    #[test]
    async fn a_credential_that_cannot_be_kept_is_an_error_and_writes_nothing_outside_its_folder() {
        for body in [
            r#"{"server_id":"../../auth.json","name":"d","client_token":"cli_a.b"}"#,
            r#"{"server_id":"..","name":"d","client_token":"cli_a.b"}"#,
            r#"{"server_id":"srv_1","name":"d","client_token":"a\r\nX: y"}"#,
            r#"{"server_id":"srv_1","name":"d","client_token":7}"#,
            r#"{"name":"d","client_token":"cli_a.b"}"#,
        ] {
            let home = tempfile::tempdir().unwrap();
            let (base, _seen) = stand_in("200 OK", body);
            let account = account_in(home.path(), "k");
            let refused = execute_at(&Request::Claim("x".into()), &base, &account).await;
            assert!(refused.is_err(), "{body}");
            assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0, "{body}");
        }
    }

    #[test]
    async fn list_and_revoke_use_their_routes() {
        let (base, seen) = stand_in(
            "200 OK",
            r#"{"hosts":[{"server_id":"a","name":"x","paired":true,"linked":true}]}"#,
        );
        assert_eq!(
            execute(&Request::List, &base, "k").await.unwrap(),
            vec!["a  x  paired, linked".to_string()]
        );
        assert!(
            seen.recv()
                .unwrap()
                .starts_with("GET /ragon/v1/relay/hosts ")
        );
        let (base, seen) = stand_in("200 OK", r#"{"revoked":"a"}"#);
        assert_eq!(
            execute(&Request::Revoke("a".into()), &base, "k")
                .await
                .unwrap(),
            vec!["Revoked a.".to_string()]
        );
        let request = seen.recv().unwrap();
        assert!(
            request.starts_with("POST /ragon/v1/relay/revoke ")
                && request.ends_with(r#"{"server_id":"a"}"#)
        );
    }

    #[test]
    async fn a_revoke_answer_naming_another_host_is_not_a_success() {
        let (base, _) = stand_in("200 OK", r#"{"revoked":"other"}"#);
        assert!(
            execute(&Request::Revoke("a".into()), &base, "k")
                .await
                .is_err()
        );
    }

    #[test]
    async fn claim_sends_a_code_with_an_underscore() {
        let (base, seen) = stand_in("200 OK", r#"{"name":"devbox"}"#);
        execute(&Request::Claim("ab_CD-9".into()), &base, "k")
            .await
            .unwrap();
        assert!(seen.recv().unwrap().contains(r#""code":"ab_CD-9""#));
    }

    #[test]
    async fn a_refusal_or_an_odd_answer_is_an_error_and_never_a_success() {
        let (base, _) = stand_in("404 Not Found", r#"{"detail":"Pairing code not found."}"#);
        assert_eq!(
            execute(&Request::Claim("x".into()), &base, "k")
                .await
                .unwrap_err(),
            "Pairing code not found."
        );
        let (base, _) = stand_in("200 OK", r#"{"unexpected":true}"#);
        assert!(
            execute(&Request::Claim("x".into()), &base, "k")
                .await
                .is_err()
        );
        let (base, _) = stand_in("200 OK", "not json");
        assert!(execute(&Request::List, &base, "k").await.is_err());
        let (base, _) = stand_in("302 Found", "{}");
        assert!(
            execute(&Request::List, &base, "k").await.is_err(),
            "a redirect is not followed"
        );
    }

    #[test]
    async fn the_bearer_is_never_sent_over_plain_http_to_another_machine() {
        let error = execute(&Request::List, "http://node.example:8000", "sk-secret")
            .await
            .unwrap_err();
        assert!(error.contains("Refusing") && !error.contains("sk-secret"));
    }

    const PRIMARY_INFO: &str = r#"{"node_id":"P","primary_id":"P"}"#;
    const SECONDARY_INFO: &str = r#"{"node_id":"S","primary_id":"P"}"#;
    const NO_HOSTS: &str = r#"{"hosts":[]}"#;

    fn node(id: &str, name: &str, address: &str) -> ragon_node_locator::Node {
        ragon_node_locator::Node {
            node: id.into(),
            name: name.into(),
            address: address.into(),
            model_port: 8000,
            ..Default::default()
        }
    }

    /// `ragon relay list` as `run_cli` runs it, for an account signed in to the primary `P`.
    async fn list_from(
        gate: Option<String>,
        address: Option<&str>,
        find: impl FnOnce(&str) -> Option<ragon_node_locator::Node> + Send + 'static,
    ) -> Result<Vec<String>, String> {
        let home = tempfile::tempdir().unwrap();
        let account = Account {
            home: home.path(),
            bearer: "sk-secret",
            primary: "P",
        };
        run(&Request::List, address, &account, || async { gate }, find).await
    }

    #[test]
    fn the_address_is_taken_out_once_and_needs_a_value() {
        let split = |words: &[&str]| split_address(&args(words));
        assert_eq!(split(&["list"]), Some((args(&["list"]), None)));
        for words in [
            &["claim", "ab", "--address", "wss://p:8000/"][..],
            &["--address", "wss://p:8000/", "claim", "ab"],
        ] {
            assert_eq!(
                split(words),
                Some((args(&["claim", "ab"]), Some("wss://p:8000/".into())))
            );
        }
        for bad in [
            &["list", "--address"][..],
            &["list", "--address", ""],
            &["list", "--address", "--x"],
            &["list", "--address", "a", "--address", "b"],
        ] {
            assert_eq!(split(bad), None, "{bad:?}");
        }
    }

    #[test]
    async fn on_the_primary_its_own_gate_answers() {
        let (base, seen) = stand_in_for(vec![("200 OK", PRIMARY_INFO), ("200 OK", NO_HOSTS)]);
        let lines = list_from(Some(base), None, |_| panic!("the gate is the primary"))
            .await
            .unwrap();
        assert!(lines[0].starts_with("No hosts."), "{lines:?}");
        assert!(seen.recv().unwrap().starts_with("GET /ragon/v1/info "));
        let call = seen.recv().unwrap();
        assert!(call.starts_with("GET /ragon/v1/relay/hosts "), "{call}");
    }

    #[test]
    async fn a_secondarys_own_gate_never_gets_the_call_and_the_refusal_names_the_primary() {
        // A second answer is ready: a call sent to the secondary would be seen, and would succeed.
        let (base, seen) = stand_in_for(vec![("200 OK", SECONDARY_INFO), ("200 OK", NO_HOSTS)]);
        let error = list_from(Some(base), None, |_| None).await.unwrap_err();
        assert!(error.contains("your primary P"), "{error}");
        assert!(error.contains("--address"), "{error}");
        let asked = seen.recv().unwrap();
        assert!(asked.starts_with("GET /ragon/v1/info "), "{asked}");
        assert!(!asked.contains("sk-secret"), "{asked}");
        assert!(seen.try_recv().is_err(), "the secondary got a second call");
    }

    #[test]
    async fn from_a_secondary_or_a_client_the_primary_is_found_by_its_id() {
        let primary = |id: &str| {
            assert_eq!(id, "P");
            Some(node("P", "spark-1", "10.1.2.3"))
        };
        let found = Ok("https://spark-1.local:8000/".to_string());
        let (base, _) = stand_in("200 OK", SECONDARY_INFO);
        assert_eq!(primary_base("P", Some(base), primary).await, found);
        // A client whose model comes from another node (remembered, or the least loaded one).
        let other = Some("http://10.1.2.4:8000".to_string());
        assert_eq!(primary_base("P", other, primary).await, found);
        // No node in use at all.
        assert_eq!(primary_base("P", None, primary).await, found);
        // Whatever the search returns, only the primary counts.
        let wrong = |_: &str| Some(node("S", "spark-2", "10.1.2.4"));
        assert!(primary_base("P", None, wrong).await.is_err());
    }

    #[test]
    async fn an_address_given_by_the_user_is_the_only_one_asked() {
        let (base, seen) = stand_in("404 Not Found", r#"{"detail":"Not Found"}"#);
        let address = format!("{}/", base.replace("http://", "ws://"));
        let unused = Some("http://127.0.0.1:1".to_string());
        let error = list_from(unused, Some(&address), |_| panic!("not searched"))
            .await
            .unwrap_err();
        assert_eq!(error, NOT_SERVED);
        let call = seen.recv().unwrap();
        assert!(call.starts_with("GET /ragon/v1/relay/hosts "), "{call}");
        for bad in ["ws://node.example:8000/", "https://p:8000/", "p:8000"] {
            let error = list_from(None, Some(bad), |_| None).await.unwrap_err();
            assert!(!error.contains("sk-secret"), "{error}");
        }
    }
}
