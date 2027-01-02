//! `ragon relay claim|list|revoke`: the account's side of remote control through the node
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4). A host (an unmodified Codex, through
//! `ragon relay-forward`, or a Ragon one) shows a pairing code; `claim` pairs it with the signed-in
//! account, `list` shows the account's hosts and whether each is linked, `revoke` forgets one.
//!
//! The three calls are `POST /ragon/v1/relay/claim`, `GET /ragon/v1/relay/hosts` and `POST
//! /ragon/v1/relay/revoke` on the node's front door (`vllm_server/model_gate_control.py`), with
//! the account's own bearer. Only the primary answers them, so the calls go to the primary the
//! account signed in to ([`primary_base`]) and never to another node, whichever node this machine
//! uses for its model; `--address` names the primary's address when it cannot be found. An address
//! on the overlay is proven to be that primary before anything is sent (REMOTE_ACCESS §16.4.1). Fail
//! closed: the bearer goes only over HTTPS or loopback, a redirect is never followed, an answer
//! that is not the documented shape is an error, and what the node says is printed with control
//! characters removed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::redirect::Policy;
use serde_json::{Value, json};

use crate::remote_attach::{Host, load_pin_at};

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
const NOT_SERVED: &str = "Remote control through the node is not available at that address: it is switched off there (the default), or the address is not the primary's. If it is off on the primary, set remote_sessions = true under [features] in the primary's agent configuration ($CODEX_HOME/config.toml if its server is started with CODEX_HOME set, else ~/.ragon/config.toml), then restart its server there (ragon-admin server stop and then ragon-admin server start).";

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

/// The primary at `base`, proven to be `account`'s. An address on the overlay is proven under the CA held
/// for that primary first ([`crate::relay_forward::overlay_primary`]) and then called at its overlay
/// name; the process's overlay binding is left as it was.
pub(crate) async fn proven_primary(
    base: &reqwest::Url,
    account: &Account,
    resolver: crate::auth::Resolver<'_>,
) -> Result<crate::auth::prove::Proven, String> {
    use crate::destination::Destination;
    let prove = async |gate: &str| crate::auth::prove::prove(&account.home, gate).await.map_err(|e| e.to_string());
    let Ok(Destination::Overlay(_)) = crate::destination::inspect(base.as_str(), &account.home) else {
        return prove(base.as_str()).await;
    };
    let pin = Host::current()
        .and_then(|host| load_pin_at(host, &account.home, &account.primary, base.as_str()))
        .map_err(|refusal| match refusal {
            crate::remote_attach::Refusal::NotPinned(_) => crate::auth::NO_PIN_OVERLAY.to_string(),
            refusal => refusal.to_string(),
        })?;
    let primary = (account.primary.as_str(), &pin);
    let bound = crate::relay_forward::overlay_primary(resolver, &account.home, base.as_str(), primary)
        .await?
        .ok_or(crate::auth::NO_PIN_OVERLAY)?;
    // The port is the asked address's: the proof may have used the node's model port.
    let port = base.port_or_known_default().unwrap_or(443);
    let bound = crate::proxy::OverlayBinding {
        ca_pem: pin.pem.into_bytes(),
        addresses: bound.addresses.iter().map(|address| std::net::SocketAddr::new(address.ip(), port)).collect(),
        ..bound
    };
    let mut gate = base.clone();
    gate.set_host(Some(&bound.name)).map_err(|_| "The primary has no usable VPN name.")?;
    let before = crate::proxy::overlay_binding();
    crate::proxy::bind_overlay(Some(bound));
    let proven = prove(gate.as_str()).await;
    crate::proxy::bind_overlay(before);
    proven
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
        (404 | 409 | 429, Some(message)) => message,
        (503, Some(message)) => format!("The node's relay is not available: {message}"),
        (404, None) => NOT_SERVED.to_string(),
        (code, Some(message)) => format!("The node answered {code}: {message}"),
        (code, None) => format!("The node answered {code}."),
    }
}

/// The lines `list` prints. `None` when the answer is not the documented shape. A desktop that takes
/// its own devices only is said to be one: `claim` cannot pair it. A primary older than that field
/// has no `device_only`.
pub fn host_lines(document: &Value) -> Option<Vec<String>> {
    let rows = document.get("hosts")?.as_array()?;
    let mut lines = Vec::new();
    for row in rows {
        let id = clean(row.get("server_id")?.as_str()?);
        let name = clean(row.get("name")?.as_str()?);
        let paired = row.get("paired")?.as_bool()?;
        let linked = row.get("linked")?.as_bool()?;
        let device_only = match row.get("device_only") {
            Some(value) => value.as_bool()?,
            None => false,
        };
        let state = match (paired, linked) {
            (_, true) if device_only => {
                "linked, pairs with a device only (enter its code on the device)"
            }
            (_, false) if device_only => "not linked, pairs with a device only",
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
    peer: &crate::auth::prove::Proven,
    route: (&str, &str),
    bearer: &str,
    body: Option<Value>,
) -> Result<(u16, Value), String> {
    let method = if route.0 == "GET" { reqwest::Method::GET } else { reqwest::Method::POST };
    let mut request = peer.request(method, route.1).map_err(|e| e.to_string())?.timeout(CALL_LIMIT).bearer_auth(bearer);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("Could not reach the primary: {}", clean(&error.to_string())))?;
    let status = response.status().as_u16();
    let raw = crate::auth::read_capped(response, ANSWER_MAX)
        .await
        .map_err(|error| format!("The node's answer broke off: {}", clean(&error.to_string())))?
        .ok_or("The node's answer is too large.")?;
    Ok((status, serde_json::from_slice(&raw).unwrap_or(Value::Null)))
}

/// Runs a request against `base` as `account`; the lines to print, or the error to print.
async fn execute(
    request: &Request,
    base: &str,
    account: &Account,
    resolver: crate::auth::Resolver<'_>,
) -> Result<Vec<String>, String> {
    let base = gate_url(base)?;
    let peer = proven_primary(&base, account, resolver).await?;
    if peer.info().primary_id != account.primary || peer.binding().kind != Some(crate::auth::store::Kind::Account) {
        return Err("Sign in at this primary before using the relay.".into());
    }
    let bearer = peer.bearer(&account.home).ok_or("Sign in at this primary before using the relay.")?;
    let (route, body) = match request {
        Request::Claim(code) => (("POST", CLAIM_PATH), Some(json!({ "code": code }))),
        Request::List => (("GET", HOSTS_PATH), None),
        Request::Revoke(id) => (("POST", REVOKE_PATH), Some(json!({ "server_id": id }))),
        Request::Usage => return Ok(USAGE.lines().map(str::to_string).collect()),
    };
    let (status, document) = call(&peer, route, &bearer, body).await?;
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
            Ok(vec![format!("Paired {}.", clean(name))])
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
            Ok(vec![format!("Revoked {}.", clean(id))])
        }
        Request::Usage => Ok(Vec::new()),
    }
}

/// The origin of the primary `primary` (its node id). `gate`, the node this machine uses, counts
/// only when it names itself as that primary: it may as well be a secondary.
/// Else the primary is `find`'s (the remembered node or one on the network with the
/// primary's id), at the name its certificate covers. Never another node: when it is not found
/// the refusal names it. `home` holds the primary's pin, under which its door proves itself.
pub(crate) async fn primary_base(
    primary: &str,
    gate: Option<String>,
    home: &Path,
    find: impl FnOnce(&str) -> Option<ragon_node_locator::Node> + Send + 'static,
) -> Result<String, String> {
    // A plain address on another machine is never sent the sign-in, so it is not asked either.
    let gate = gate
        .map(|gate| crate::reachable_gate(gate.trim().trim_end_matches('/')))
        .filter(|gate| gate_url(gate).is_ok());
    if let Some(gate) = gate {
        // The gate must name itself: a redirect's answer would speak for another origin.
        let client = crate::proxy::direct_client_builder(GATE_INFO_LIMIT)
            .redirect(Policy::none())
            .build()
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
    let address = match found {
        Some(node) => crate::remote_default::reached_address(home, &node)
            .await
            .map_err(|error| error.to_string())?,
        None => None,
    };
    match address {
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

/// Who asks: the active account of `auth.json` as one read found it. Its bearer and the id of the
/// primary it signed in to stay together for the whole request, and the CA is the one pinned for that
/// id, so an account switch meanwhile cannot send one account's bearer to another's primary.
pub(crate) struct Account {
    pub(crate) home: PathBuf,
    pub(crate) primary: String,
}

impl Account {
    /// The account signed in at `home`; `None` when there is none, or only an API key.
    fn active(home: PathBuf) -> Option<Account> {
        let record = crate::auth::store::primary(&home).ok()??;
        (record.kind == Some(crate::auth::store::Kind::Account)).then_some(Account {
            home,
            primary: record.primary_id,
        })
    }
}

/// Finds the primary (`address` when the user gave one) and runs the request there. `gate` says
/// which node this machine uses; it is asked only when there is no `address`.
async fn run<G: Future<Output = Option<String>>>(
    request: &Request,
    address: Option<&str>,
    account: &Account,
    resolver: crate::auth::Resolver<'_>,
    gate: impl FnOnce() -> G,
    find: impl FnOnce(&str) -> Option<ragon_node_locator::Node> + Send + 'static,
) -> Result<Vec<String>, String> {
    let base = match address {
        Some(address) => address_base(address)?,
        None => primary_base(&account.primary, gate().await, &account.home, find).await?,
    };
    execute(request, &base, account, resolver).await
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
    let Some(account) = Account::active(home) else {
        eprintln!("{}", crate::auth::NOT_SIGNED_IN);
        return 1;
    };
    // No node in use is no reason to stop: the primary is then looked for by its id.
    let gate = || async { crate::node::resolve_host(false).await.ok() };
    let find = crate::remote_default::find_primary;
    let resolver = &crate::auth::system_resolver;
    match run(&request, address.as_deref(), &account, resolver, gate, find).await {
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
    use crate::auth::test_sign_in;
    use crate::test_tls_gate::TlsGate;

    async fn execute(request: &Request, base: &str, bearer: &str) -> Result<Vec<String>, String> {
        let home = tempfile::tempdir().unwrap();
        if !base.starts_with("http://127.0.0.1:") {
            return execute_at(request, base, &account(home.path()), &no_name).await;
        }
        let front = front(base);
        test_sign_in::sign_in(home.path(), "P", &front.ca_pem, Some(&test_sign_in::account_entry("P", bearer, "refresh")));
        execute_at(request, &front.gate, &account(home.path()), &no_name).await
    }

    /// The primary `P` over HTTPS: it says who it is, and the server at `base` answers the rest.
    fn front(base: &str) -> TlsGate {
        let info = json!({"node_id": "P", "primary_id": "P", "accounts": true, "follows": null});
        TlsGate::with_info(base, Some(info.to_string()))
    }

    /// The account of the primary `P`.
    fn account(home: &std::path::Path) -> Account {
        Account {
            home: home.to_path_buf(),
            primary: "P".into(),
        }
    }

    /// The resolver of a test that reaches no overlay name.
    fn no_name(name: &str, _: u16) -> Vec<std::net::SocketAddr> {
        panic!("{name} was resolved")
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
            {"server_id": "c", "name": "new", "paired": false, "linked": true},
            {"server_id": "d", "name": "desk", "paired": true, "linked": true, "device_only": true},
            {"server_id": "e", "name": "away", "paired": false, "linked": false, "device_only": true},
            {"server_id": "f", "name": "host", "paired": true, "linked": true, "device_only": false}]});
        let lines = host_lines(&doc).unwrap();
        assert_eq!(lines[0], "a  devbox  paired, linked");
        assert_eq!(lines[1], "b  old  paired, not linked");
        assert!(lines[2].contains("ragon relay claim"));
        // A desktop that pairs with devices only is never recommended for a claim.
        for (line, linked) in [(&lines[3], "  linked,"), (&lines[4], "  not linked,")] {
            assert!(
                line.contains(linked) && line.contains("a device only"),
                "{line}"
            );
            assert!(!line.contains("relay claim"), "{line}");
        }
        assert_eq!(lines[5], "f  host  paired, linked");
        let odd = json!({"hosts": [{"server_id": "a", "name": "x", "paired": true,
            "linked": true, "device_only": "yes"}]});
        assert!(host_lines(&odd).is_none());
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
        assert!(request.ends_with(r#"{"code":"1234-5678"}"#), "{request}");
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
        assert!(seen.recv().unwrap().ends_with(r#"{"code":"ab_CD-9"}"#));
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
        // A second answer is ready: a followed redirect would succeed.
        let redirect = "302 Found\r\nLocation: /elsewhere";
        let (base, seen) = stand_in_for(vec![(redirect, "{}"), ("200 OK", NO_HOSTS)]);
        assert!(
            execute(&Request::List, &base, "k").await.is_err(),
            "a redirect is not followed"
        );
        assert!(seen.recv().unwrap().starts_with("GET /ragon/v1/relay/"));
        assert!(seen.try_recv().is_err(), "the redirect was followed");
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
        list_signed_in("", gate, address, find).await
    }

    /// [`list_from`], signed in under the authority `ca`.
    async fn list_signed_in(
        ca: &str,
        gate: Option<String>,
        address: Option<&str>,
        find: impl FnOnce(&str) -> Option<ragon_node_locator::Node> + Send + 'static,
    ) -> Result<Vec<String>, String> {
        let home = tempfile::tempdir().unwrap();
        if !ca.is_empty() {
            test_sign_in::sign_in(home.path(), "P", ca, Some(&test_sign_in::account_entry("P", "sk-secret", "refresh")));
        }
        let account = account(home.path());
        if let Some(gate) = gate.as_deref().filter(|_| !ca.is_empty()) {
            // As the start that chose this gate leaves it.
            crate::proxy::trust_node_ca(ca.as_bytes(), Some("P"), gate);
        }
        let gate = || async { gate };
        run(&Request::List, address, &account, &no_name, gate, find).await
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
        let (base, seen) = stand_in("200 OK", NO_HOSTS);
        let front = front(&base);
        let lines = list_signed_in(&front.ca_pem, Some(front.gate), None, |_| panic!("the gate is the primary"))
            .await
            .unwrap();
        assert!(lines[0].starts_with("No hosts."), "{lines:?}");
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

    /// The gate in use redirects its info to the primary's: the answer is the primary's, the gate
    /// is not.
    #[test]
    async fn a_gate_that_redirects_its_info_to_the_primary_is_not_taken_for_it() {
        let (primary, asked) = stand_in_for(vec![("200 OK", PRIMARY_INFO), ("200 OK", NO_HOSTS)]);
        let redirect = format!("302 Found\r\nLocation: {primary}/ragon/v1/info");
        let (gate, seen) = stand_in_for(vec![(redirect.leak(), "{}"), ("200 OK", NO_HOSTS)]);
        let result = list_from(Some(gate), None, |_| None).await;
        assert!(asked.try_recv().is_err(), "the redirect was followed");
        let error = result.unwrap_err();
        assert!(error.contains("your primary P"), "{error}");
        assert!(seen.recv().unwrap().starts_with("GET /ragon/v1/info "));
        assert!(seen.try_recv().is_err(), "the gate got a second call");
    }

    /// The primary's own info with too much behind it is refused, whether or not the answer says
    /// its length first; the same info padded to the limit is taken.
    #[test]
    async fn an_identity_larger_than_the_limit_is_not_taken_for_the_primary() {
        let info = |size: usize| {
            let room = size - PRIMARY_INFO.len() - r#","pad":"""#.len();
            let end = format!(r#","pad":"{}"}}"#, "x".repeat(room));
            PRIMARY_INFO.replace('}', &end)
        };
        const LIMIT: usize = 1 << 20;
        for (size, taken) in [(LIMIT, true), (LIMIT + 1, false)] {
            let body = info(size);
            assert_eq!(body.len(), size);
            let chunked = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{size:x}\r\n{body}\r\n0\r\n\r\n"
            );
            for answer in [with_length(&body), chunked] {
                let gate = raw_gate(answer);
                let base = primary_base("P", Some(gate.clone()), Path::new("/nowhere"), |_| None).await;
                assert_eq!(base.ok(), taken.then_some(gate), "{size}");
            }
        }
    }

    fn with_length(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// A gate on loopback that gives one request this whole answer.
    fn raw_gate(answer: String) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(answer.as_bytes());
        });
        base
    }

    #[test]
    async fn from_a_secondary_or_a_client_the_primary_is_found_by_its_id() {
        let primary = |id: &str| {
            assert_eq!(id, "P");
            Some(node("P", "spark-1", "10.1.2.3"))
        };
        let found = Ok("https://spark-1.local:8000/".to_string());
        let (base, _) = stand_in("200 OK", SECONDARY_INFO);
        assert_eq!(primary_base("P", Some(base), Path::new("/nowhere"), primary).await, found);
        // A client whose model comes from another node (a remembered one).
        let other = Some("http://10.1.2.4:8000".to_string());
        assert_eq!(primary_base("P", other, Path::new("/nowhere"), primary).await, found);
        // No node in use at all.
        assert_eq!(primary_base("P", None, Path::new("/nowhere"), primary).await, found);
        // Whatever the search returns, only the primary counts.
        let wrong = |_: &str| Some(node("S", "spark-2", "10.1.2.4"));
        assert!(primary_base("P", None, Path::new("/nowhere"), wrong).await.is_err());
    }

    #[test]
    async fn an_address_given_by_the_user_is_the_only_one_asked() {
        let (base, seen) = stand_in("404 Not Found", r#"{"detail":"Not Found"}"#);
        let front = front(&base);
        let address = format!("{}/", front.gate.replace("https://", "wss://"));
        let unused = Some("http://127.0.0.1:1".to_string());
        let error = list_signed_in(&front.ca_pem, unused, Some(&address), |_| panic!("not searched"))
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

    #[test]
    async fn the_switched_off_hint_names_the_file_the_primary_reads_and_the_restart() {
        // The front says it is the primary; each of the three commands reaches the gate behind it once.
        let (base, seen) = stand_in_for(vec![("404 Not Found", r#"{"detail":"Not Found"}"#); 3]);
        let front = front(&base);
        let list_err = list_signed_in(&front.ca_pem, Some(front.gate), None, |_| panic!("the gate is the primary"))
            .await
            .unwrap_err();
        let claim_err = execute(&Request::Claim("ABCD-1234".into()), &base, "k")
            .await
            .unwrap_err();
        let revoke_err = execute(&Request::Revoke("srv-1".into()), &base, "k")
            .await
            .unwrap_err();
        for _ in 0..3 {
            assert!(seen.recv_timeout(Duration::from_secs(5)).is_ok());
        }
        for error in [&list_err, &claim_err, &revoke_err] {
            assert!(error.contains("switched off"), "{error}");
            assert!(error.contains("remote_sessions = true"), "{error}");
            assert!(error.contains("[features]"), "{error}");
            assert!(error.contains("agent configuration"), "{error}");
            assert!(error.contains("~/.ragon/config.toml"), "{error}");
            assert!(error.contains("$CODEX_HOME/config.toml"), "{error}");
            assert!(error.contains("If it is off on the primary"), "{error}");
            // The primary's gate runs on Linux, where `ragon server` exits 2.
            assert!(error.contains("ragon-admin server stop"), "{error}");
            assert!(error.contains("ragon-admin server start"), "{error}");
            assert!(!error.contains("ragon server "), "{error}");
            assert!(!error.contains("gate"), "{error}");
        }
    }

    const PRIMARY: &str = "11111111-aaaa";
    const OTHER: &str = "22222222-bbbb";
    const OVERLAY: &str = "ragon-11111111-aaaa.netbird.selfhosted";

    /// A test CA: what is pinned (PEM) and what signs a node's certificate.
    struct Ca {
        pem: String,
        issuer: rcgen::Issuer<'static, rcgen::KeyPair>,
    }

    fn ca(name: &str) -> Ca {
        let mut params = rcgen::CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name);
        let key = rcgen::KeyPair::generate().unwrap();
        let pem = params.clone().self_signed(&key).unwrap().pem();
        Ca {
            pem,
            issuer: rcgen::Issuer::new(params, key),
        }
    }

    type Seen = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// The HTTPS gate of node `id` on loopback, under `ca` and with `names`: it answers its info and
    /// an empty host list, and keeps every request head.
    async fn https_gate(ca: &Ca, names: &[&str], id: &str) -> (std::net::SocketAddr, Seen) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_rustls::rustls;
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(names).unwrap();
        let leaf = params.signed_by(&key, &ca.issuer).unwrap();
        let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf.der().clone()], key.into())
            .unwrap();
        let tls = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let info = json!({"node_id": id, "node_name": "spark-1", "primary_id": id, "accounts": true, "follows": null}).to_string();
        let pem = ca.pem.clone();
        let seen = Seen::default();
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(mut stream) = tls.accept(stream).await else {
                    continue;
                };
                let mut head = vec![0; 16384];
                let size = stream.read(&mut head).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&head[..size]).to_string();
                let body = if head.starts_with("GET /ragon/v1/info ") {
                    info.as_str()
                } else if head.starts_with("GET /ragon/v1/ca.pem ") {
                    pem.as_str()
                } else {
                    NO_HOSTS
                };
                log.lock().unwrap().push(head);
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (address, seen)
    }

    fn pin(home: &std::path::Path, id: &str, ca: &Ca) {
        let file = crate::auth::pin::path(home, id);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, &ca.pem).unwrap();
    }

    /// Signed in to the primary `id`, whose authority is `ca`.
    fn signed_in(home: &std::path::Path, id: &str, ca: &str) {
        let entry = test_sign_in::account_entry(id, &format!("token-of-{id}"), "refresh");
        test_sign_in::sign_in(home, id, ca, Some(&entry));
        // The gate's own authority is the one the record knows; an overlay address needs it.
        let record = crate::auth::store::primary(home).unwrap().unwrap();
        let machine = record.authority_sha256.clone();
        crate::auth::store::update_authority(home, &record, machine.clone(), machine).unwrap();
    }

    /// Another sign-in takes the place of the first after the command chose its account: the command
    /// ends without a request that carries either account.
    #[test]
    async fn an_account_switch_during_the_command_never_mixes_two_accounts() {
        let home = crate::auth::local::ragon_home().unwrap();
        let (first, second) = (ca("first"), ca("second"));
        signed_in(&home, PRIMARY, &first.pem);
        let (address, seen) = https_gate(&first, &["localhost"], PRIMARY).await;
        let account = Account::active(home.clone()).unwrap();
        signed_in(&home, OTHER, &second.pem);
        let to = format!("wss://localhost:{}/", address.port());
        let resolver = |_: &str, _: u16| vec![address];
        let gate = || async { None };
        let ended = run(&Request::List, Some(&to), &account, &resolver, gate, |_| panic!("not searched")).await;
        let seen = seen.lock().unwrap().join("\n").to_ascii_lowercase();
        assert!(ended.is_err(), "{seen}");
        assert!(!seen.contains("token-of-"), "{seen}");
    }

    /// `ragon relay list --address wss://<host>:<port>/` for the account of [`PRIMARY`], on a machine
    /// that remembers `node`; an overlay name resolves to the gate's address.
    async fn list_at(
        host: &str,
        gate: std::net::SocketAddr,
        node: Value,
    ) -> Result<Vec<String>, String> {
        let home = crate::auth::local::ragon_home().unwrap();
        std::fs::write(home.join(ragon_node_locator::NODE_FILE), node.to_string()).unwrap();
        let account = Account::active(home).unwrap();
        let to = format!("wss://{host}:{}/", gate.port());
        let resolver = |_: &str, _: u16| vec![gate];
        let gate = || async { None };
        let lines = run(&Request::List, Some(&to), &account, &resolver, gate, |_| {
            panic!("not searched")
        })
        .await;
        assert_eq!(crate::proxy::overlay_binding(), None, "a binding was left");
        lines
    }

    /// A pipe in the pin's place never holds the command up: the record says which primary it is.
    #[cfg(unix)]
    #[test]
    fn a_pipe_in_the_pins_place_never_blocks_the_command() {
        let home = crate::auth::local::ragon_home().unwrap();
        let (base, seen) = stand_in("200 OK", NO_HOSTS);
        let info = json!({"node_id": PRIMARY, "primary_id": PRIMARY, "accounts": true, "follows": null});
        let front = TlsGate::with_info(&base, Some(info.to_string()));
        signed_in(&home, PRIMARY, &front.ca_pem);
        let file = crate::auth::pin::path(&home, PRIMARY);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let path = std::ffi::CString::new(file.to_str().unwrap()).unwrap();
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let (send, codes) = std::sync::mpsc::channel();
        // On a thread of its own: opening the pipe would block whatever waits for the command.
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            for to in [&front.gate.replace("https://", "wss://"), "wss://localhost:1"] {
                let words = args(&["list", "--address", &format!("{to}/")]);
                let _ = send.send(runtime.block_on(run_cli(&words)));
            }
        });
        let limit = Duration::from_secs(30);
        assert_eq!(codes.recv_timeout(limit), Ok(0), "the primary");
        assert!(
            seen.recv()
                .unwrap()
                .contains(&format!("token-of-{PRIMARY}"))
        );
        assert_eq!(codes.recv_timeout(limit), Ok(1), "nobody there");
    }

    async fn list_with_unreadable_copy(name: Option<&str>, contents: &[u8]) {
        let home = crate::auth::local::ragon_home().unwrap();
        let (base, seen) = stand_in("200 OK", NO_HOSTS);
        let info = json!({"node_id": PRIMARY, "primary_id": PRIMARY, "accounts": true, "follows": null});
        let front = TlsGate::with_info(&base, Some(info.to_string()));
        signed_in(&home, PRIMARY, &front.ca_pem);
        let pin = crate::auth::pin::path(&home, PRIMARY);
        let file = match name {
            Some(name) => pin.with_file_name(name),
            None => pin,
        };
        std::fs::write(&file, contents).unwrap();

        let to = front.gate.replace("https://", "wss://");
        let words = args(&["list", "--address", &format!("{to}/")]);
        assert_eq!(run_cli(&words).await, 0);
        assert!(seen.recv_timeout(Duration::from_secs(5)).unwrap().contains(&format!("token-of-{PRIMARY}")));
        assert_eq!(std::fs::read(&file).unwrap(), contents);
    }

    #[test]
    async fn an_oversized_held_pin_does_not_stop_the_command() {
        list_with_unreadable_copy(None, &vec![b'A'; (64 << 10) + 1]).await;
    }

    #[test]
    async fn a_non_text_door_copy_does_not_stop_the_command() {
        list_with_unreadable_copy(Some("door-ca.pem"), &[0xff]).await;
    }

    #[test]
    async fn a_non_text_machine_copy_does_not_stop_the_command() {
        list_with_unreadable_copy(Some("machine-ca.pem"), &[0xff]).await;
    }

    /// Each pin holds the CA that signs the gate, so only the rule about the file refuses it.
    #[test]
    async fn a_pin_that_is_too_large_or_not_one_certificate_is_refused_by_name() {
        let home = crate::auth::local::ragon_home().unwrap();
        let authority = ca("gate");
        signed_in(&home, PRIMARY, &authority.pem);
        let (gate, seen) = https_gate(&authority, &[OVERLAY], PRIMARY).await;
        let node = || json!({"address": "10.1.2.3", "node": PRIMARY, "remote": OVERLAY});
        assert!(list_at(OVERLAY, gate, node()).await.is_ok());
        let calls = seen.lock().unwrap().len();
        let file = crate::auth::pin::path(&home, PRIMARY);
        let large = format!("{}{}", authority.pem, "\n".repeat(64 << 10));
        let two = format!("{}{}", authority.pem, ca("other").pem);
        for (text, reason) in [
            (large.as_str(), "exceeds the size limit"),
            (&two, "not exactly one certificate"),
            ("not a certificate", "not exactly one certificate"),
        ] {
            std::fs::write(&file, text).unwrap();
            let error = list_at(OVERLAY, gate, node()).await.unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
        std::fs::remove_file(&file).unwrap();
        let error = list_at(OVERLAY, gate, node()).await.unwrap_err();
        assert!(
            error.contains(crate::auth::NO_PIN_OVERLAY),
            "{error}"
        );
        assert_eq!(seen.lock().unwrap().len(), calls, "a refused pin was used");
    }

    #[test]
    async fn an_address_on_the_overlay_is_proven_to_be_the_primary_and_then_used() {
        let vpn = std::net::Ipv4Addr::LOCALHOST.into();
        crate::destination::fake_vpn("vpn.invalid", vpn);
        let home = crate::auth::local::ragon_home().unwrap();
        let authority = ca("gate");
        signed_in(&home, PRIMARY, &authority.pem);
        // The overlay name, a name of the VPN's own domain, and a name whose address is on the VPN.
        for (typed, remote) in [
            (OVERLAY, OVERLAY),
            ("primary.vpn.invalid", "primary.vpn.invalid"),
            ("spark-1.invalid", OVERLAY),
        ] {
            let (gate, seen) = https_gate(&authority, &[remote], PRIMARY).await;
            let node = json!({"address": "spark-1.invalid", "node": PRIMARY, "remote": remote});
            let lines = list_at(typed, gate, node).await;
            assert!(lines.is_ok(), "{typed}: {lines:?}");
            let seen = seen.lock().unwrap();
            let with: Vec<_> = seen.iter().filter(|head| head.contains("token-of")).collect();
            assert_eq!(with.len(), 1, "{typed}: {seen:?}");
            assert!(with[0].starts_with("GET /ragon/v1/relay/hosts "), "{seen:?}");
            assert!(with[0].contains(&format!("token-of-{PRIMARY}")), "{seen:?}");
        }
    }

    #[test]
    async fn an_overlay_address_of_another_node_never_gets_the_bearer() {
        let home = crate::auth::local::ragon_home().unwrap();
        let (primary, other) = (ca("primary"), ca("other"));
        signed_in(&home, PRIMARY, &primary.pem);
        pin(&home, OTHER, &other);
        let remote = "ragon-22222222-bbbb.netbird.selfhosted";
        // A remembered node that is not the primary, proven under its own pin.
        let (gate, seen) = https_gate(&other, &[remote], OTHER).await;
        let node = json!({"address": "10.1.2.4", "node": OTHER, "remote": remote});
        let error = list_at(remote, gate, node).await.unwrap_err();
        assert!(error.contains("not the primary"), "{error}");
        // It is refused by its id: its pin is not opened (a pipe there would hold the command up)
        // and nothing is sent to it.
        assert!(seen.lock().unwrap().is_empty(), "the other node was asked");
        // The primary's overlay name answered under another CA.
        let (squatter, asked) = https_gate(&other, &[OVERLAY], PRIMARY).await;
        let node = json!({"address": "10.1.2.3", "node": PRIMARY, "remote": OVERLAY});
        assert!(list_at(OVERLAY, squatter, node).await.is_err());
        for seen in [seen, asked] {
            let seen = seen.lock().unwrap().join("\n");
            assert!(!seen.contains("token-of"), "{seen}");
        }
    }
}
