//! `ragon relay claim|list|revoke`: the account's side of remote control through the node
//! (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.4). A host (an unmodified Codex, through
//! `ragon relay-forward`, or a Ragon one) shows a pairing code; `claim` pairs it with the signed-in
//! account, `list` shows the account's hosts and whether each is linked, `revoke` forgets one.
//!
//! The three calls are `POST /ragon/v1/relay/claim`, `GET /ragon/v1/relay/hosts` and
//! `POST /ragon/v1/relay/revoke` on the node's front door (`vllm_server/model_gate_control.py`),
//! with the account's own bearer. Fail closed: the bearer goes only over HTTPS or loopback, a
//! redirect is never followed, an answer that is not the documented shape is an error, and what the
//! node says is printed with control characters removed.

use std::path::Path;
use std::time::Duration;

use reqwest::redirect::Policy;
use serde_json::{Value, json};

const CLAIM_PATH: &str = "/ragon/v1/relay/claim";
const HOSTS_PATH: &str = "/ragon/v1/relay/hosts";
const REVOKE_PATH: &str = "/ragon/v1/relay/revoke";
const CALL_LIMIT: Duration = Duration::from_secs(20);
const ANSWER_MAX: usize = 1 << 20;
const CODE_MAX: usize = 64;
const ID_MAX: usize = 128;

pub const USAGE: &str = "Usage: ragon relay claim <pairing code>   pair the host that shows this code with your account\n\
       ragon relay list                  your hosts, and whether each is linked now\n\
       ragon relay revoke <host id>      forget a host and end its sessions";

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
    match (status, said) {
        (401, _) => {
            "Not signed in, or the sign-in is no longer valid. Run ragon login.".to_string()
        }
        (404, Some(message)) => message,
        (429, Some(message)) => message,
        (503, Some(message)) => format!("The node's relay is not available: {message}"),
        (404, None) => {
            "Not found. Is remote control through the node switched on there?".to_string()
        }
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
        .map_err(|error| format!("Could not reach the node: {}", clean(&error.to_string())))?;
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

/// Runs a request against `base` with `bearer`; the lines to print, or the error to print.
async fn execute(
    request: &Request,
    base: &str,
    bearer: &str,
    home: &Path,
) -> Result<Vec<String>, String> {
    let base = gate_url(base)?;
    let client = relay_client(&base, home)?;
    let (route, body) = match request {
        Request::Claim(code) => (("POST", CLAIM_PATH), Some(json!({ "code": code }))),
        Request::List => (("GET", HOSTS_PATH), None),
        Request::Revoke(id) => (("POST", REVOKE_PATH), Some(json!({ "server_id": id }))),
        Request::Usage => return Ok(USAGE.lines().map(str::to_string).collect()),
    };
    let (status, document) = call(&client, &base, route, bearer, body).await?;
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

/// `ragon relay …`. Returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    let request = Request::from_args(args);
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
    let base = match crate::node::resolve_host(false).await {
        Ok(base) => base,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    match execute(&request, &base, &bearer, &home).await {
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
        execute_at(request, base, bearer, home.path()).await
    }

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    /// A stand-in node on loopback: it reads one request whole, hands it over, answers once.
    fn stand_in(
        status: &'static str,
        body: &'static str,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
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
        assert!(error_line(404, &Value::Null).contains("switched on"));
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

    #[tokio::test]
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

    #[tokio::test]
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

    #[tokio::test]
    async fn a_revoke_answer_naming_another_host_is_not_a_success() {
        let (base, _) = stand_in("200 OK", r#"{"revoked":"other"}"#);
        assert!(
            execute(&Request::Revoke("a".into()), &base, "k")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn claim_sends_a_code_with_an_underscore() {
        let (base, seen) = stand_in("200 OK", r#"{"name":"devbox"}"#);
        execute(&Request::Claim("ab_CD-9".into()), &base, "k")
            .await
            .unwrap();
        assert!(seen.recv().unwrap().ends_with(r#"{"code":"ab_CD-9"}"#));
    }

    #[tokio::test]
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

    #[tokio::test]
    async fn the_bearer_is_never_sent_over_plain_http_to_another_machine() {
        let error = execute(&Request::List, "http://node.example:8000", "sk-secret")
            .await
            .unwrap_err();
        assert!(error.contains("Refusing") && !error.contains("sk-secret"));
    }
}
