//! Error paths of the answer parser and the HTTP client that the flow tests do not reach.
use ragon_advise::client::{self, CallError, Probe, parse_url};
use ragon_advise::schema::{Answer, Finding, Verdict, parse};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

/// Serves one canned raw response on a loopback port and returns the endpoint.
fn serve_once(raw: &'static [u8]) -> client::Endpoint {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            // Read the whole request (head and body) first, so closing never resets the client.
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    if n == 0 { break } else { continue }
                };
                let len = text.split("content-length:").nth(1).and_then(|r| r.split("\r\n").next()).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                if got.len() >= end + 4 + len || n == 0 { break }
            }
            let _ = s.write_all(raw);
        }
    });
    parse_url(&format!("http://127.0.0.1:{port}"), None).unwrap()
}

fn leak(text: String) -> &'static [u8] {
    Box::leak(text.into_bytes().into_boxed_slice())
}

fn json_response(status: &str, body: &str) -> &'static [u8] {
    leak(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()))
}

#[test]
fn a_malformed_answer_is_refused_with_its_own_reason() {
    let cases = [
        ("} then {", "no JSON object"),
        ("{\"verdict\":\"accept\",\"next_step\":\"\"}", "findings must be a list"),
        ("{\"verdict\":\"accept\",\"findings\":[{\"file\":\"a\"}],\"next_step\":\"\"}", "a finding needs text"),
        ("{\"verdict\":\"accept\",\"findings\":[]}", "next_step must be a string"),
        ("{\"findings\":[],\"next_step\":\"\"}", "verdict must be"),
        ("{\"verdict\":\"accept\",", "no JSON object"),
        ("{not json}", "not JSON"),
    ];
    for (text, reason) in cases {
        let err = parse(text).unwrap_err();
        assert!(err.contains(reason), "{text:?} -> {err}");
    }
}

#[test]
fn the_answer_limit_is_counted_in_characters_not_bytes() {
    let at = |n: usize| format!("{{\"verdict\":\"accept\",\"findings\":[],\"next_step\":\"{}\"}}", "é".repeat(n));
    let overhead = at(0).chars().count();
    assert!(parse(&at(3_500 - overhead)).is_ok(), "exactly at the limit passes although it is over it in bytes");
    assert!(parse(&at(3_500 - overhead + 1)).is_err());
}

#[test]
fn render_places_findings_by_file_and_line_and_drops_an_empty_next_step() {
    let finding = |file: &str, line: Option<i64>, text: &str| Finding { file: file.into(), line, text: text.into() };
    let answer = Answer {
        verdict: Verdict::Revise,
        findings: vec![finding("a.rs", Some(7), "one"), finding("b.rs", None, "two"), finding("", Some(3), "three")],
        next_step: "  \n".into(),
    };
    assert_eq!(answer.render(), "- a.rs:7: one\n- b.rs: two\n- three");
    let padded = Answer { verdict: Verdict::Accept, findings: vec![], next_step: "  go on  ".into() };
    assert_eq!(padded.render(), "Next step: go on");
}

#[test]
fn urls_with_ipv6_a_bad_port_or_no_host_are_split_or_refused() {
    let v6 = parse_url("http://[::1]:9000/path", Some("t".into())).unwrap();
    assert_eq!((v6.host.as_str(), v6.port, v6.https), ("::1", 9000, false));
    assert!(client::check(&v6).is_ok(), "an IPv6 loopback literal may use plain http");
    let bare_v6 = parse_url("https://[fe80::1]", None);
    if let Some(ep) = bare_v6 {
        assert_eq!(ep.port, 443);
    }
    assert!(parse_url("http://host:notaport", None).is_none());
    assert!(parse_url("http://host:99999", None).is_none());
    assert!(parse_url("http://:8080", None).is_none());
    assert!(parse_url("https://", None).is_none());
    assert!(parse_url("host:8080", None).is_none());
}

#[test]
fn a_probe_reads_the_model_state_and_every_failure_is_down() {
    let t = Duration::from_secs(5);
    let ready = serve_once(json_response("200 OK", "{\"data\":[{\"id\":\"m1\"}]}"));
    assert!(matches!(client::probe(&ready, t), Probe::Ready(id) if id == "m1"));
    let loading = serve_once(json_response("200 OK", "{\"data\":[{\"id\":\"m1\",\"state\":\"loading\"}]}"));
    assert!(matches!(client::probe(&loading, t), Probe::NotReady(s) if s == "loading"));
    let empty = serve_once(json_response("200 OK", "{\"data\":[]}"));
    assert!(matches!(client::probe(&empty, t), Probe::Down(r) if r == "no model listed"));
    let junk = serve_once(json_response("200 OK", "<html>"));
    assert!(matches!(client::probe(&junk, t), Probe::Down(r) if r == "no model listed"));
    let denied = serve_once(json_response("401 Unauthorized", "{}"));
    assert!(matches!(client::probe(&denied, t), Probe::Down(r) if r == "status 401"));
    let cut = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n");
    assert!(matches!(client::probe(&cut, t), Probe::Down(r) if r == "incomplete response"));
    let garbage = serve_once(b"nonsense\r\n\r\n");
    assert!(matches!(client::probe(&garbage, t), Probe::Down(r) if r == "bad status line"));
}

#[test]
fn a_probe_of_a_closed_port_is_down_not_a_panic() {
    // Port 1: no test beside this one can be given it, so the connection is refused.
    let ep = parse_url("http://127.0.0.1:1", None).unwrap();
    assert!(matches!(client::probe(&ep, Duration::from_secs(2)), Probe::Down(_)));
}

#[test]
fn a_completion_maps_status_codes_and_reads_a_chunked_body() {
    let complete = |ep: &client::Endpoint| client::complete(ep, "m", "sys", "user", 10);
    let ep = serve_once(json_response("429 Too Many Requests", "{}"));
    assert!(matches!(complete(&ep), Err(CallError::Busy)));
    let ep = serve_once(json_response("503 Service Unavailable", "{}"));
    assert!(matches!(complete(&ep), Err(CallError::Failed(m)) if m == "status 503"));
    let ep = serve_once(json_response("500 Internal Server Error", "{}"));
    assert!(matches!(complete(&ep), Err(CallError::Failed(m)) if m == "status 500"));
    let ep = serve_once(json_response("200 OK", "{\"choices\":[{\"message\":{}}]}"));
    assert!(matches!(complete(&ep), Err(CallError::Failed(m)) if m == "no content in the answer"));
    let ep = serve_once(json_response("200 OK", "not json"));
    assert!(matches!(complete(&ep), Err(CallError::Failed(_))));
    let ep = serve_once(json_response("200 OK", "{\"choices\":[{\"message\":{\"content\":\"hi\"}}]}"));
    assert_eq!(complete(&ep).unwrap(), "hi");
    let body = "{\"choices\":[{\"message\":{\"content\":\"chunked\"}}]}";
    let ep = serve_once(leak(format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n", body.len())));
    assert_eq!(complete(&ep).unwrap(), "chunked");
}

#[test]
fn a_chunked_body_with_a_size_that_is_not_hex_yields_an_empty_body() {
    let ep = serve_once(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n{}\r\n0\r\n\r\n");
    assert!(matches!(client::complete(&ep, "m", "s", "u", 5), Err(CallError::Failed(_))));
}

#[test]
fn a_plain_http_call_to_a_node_address_never_connects() {
    let ep = parse_url("http://192.0.2.1:9", Some("secret".into())).unwrap();
    assert!(matches!(client::probe(&ep, Duration::from_millis(200)), Probe::Down(r) if r.contains("only for this machine")));
    assert!(matches!(client::complete(&ep, "m", "s", "u", 5), Err(CallError::Failed(r)) if r.contains("only for this machine")));
}
