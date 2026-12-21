//! The status text of a resolved advisor at each level and source, and the stub advisor's own scripting.
use ragon_advise::hook::Level;
use ragon_advise::resolve::*;
use ragon_advise::stub::{Mode, Stub, ACCEPT};
use std::io::{Read, Write};
use std::net::TcpStream;

fn resolved(source: Source) -> Resolved {
    Resolved { peer: Peer { name: "adv-a".into(), url: "http://adv-a:8000".into(), advisor: true }, source }
}

fn http(url: &str, request: &str) -> String {
    let addr = url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(addr).expect("connect to the stub");
    stream.write_all(request.as_bytes()).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

fn complete(url: &str) -> String {
    let body = r#"{"messages":[]}"#;
    let request = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer k1\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    http(url, &request)
}

#[test]
fn a_resolved_advisor_status_names_the_node_the_source_and_what_each_level_does() {
    let cases = [
        (Level::Auto, "auto", "when stuck and before it stops"),
        (Level::Verdict, "verdict", "no stuck consults"),
        (Level::Off, "off", "advisor.level is off"),
    ];
    for (level, word, said) in cases {
        let text = status(Some(&resolved(Source::Config)), level);
        assert!(text.contains("advisor node: adv-a (advisor.node in the config)"), "{text}");
        assert!(text.contains(&format!("level: {word}")) && text.contains(said), "{text}");
        assert!(!text.contains("moot"), "a resolved advisor is never moot: {text}");
    }
    assert!(status(Some(&resolved(Source::Remembered)), Level::Auto).contains("remembered from the last session"));
    assert!(status(Some(&resolved(Source::Paired)), Level::Auto).contains("a paired node that advertises advisor=1"));
}

#[test]
fn a_suggestion_is_ignored_once_an_advisor_resolves_and_no_level_is_moot_without_one() {
    let other = Peer { name: "far".into(), url: "http://far:8000".into(), advisor: true };
    let text = status_with(Some(&resolved(Source::Paired)), Level::Auto, Some(&other));
    assert!(!text.contains("far"), "a suggestion belongs to the no-advisor case only: {text}");
    for level in [Level::Auto, Level::Verdict, Level::Off] {
        let text = status(None, level);
        assert!(text.contains("advisor node: none") && text.contains("moot"), "{text}");
        assert!(!text.contains("not paired"), "no suggestion, no pairing hint: {text}");
    }
}

#[test]
fn the_stub_answers_its_script_in_order_then_accepts_and_records_the_bearer_key() {
    let stub = Stub::start(Mode::Normal, vec!["first".into(), "second".into()]);
    let one = complete(&stub.url());
    let two = complete(&stub.url());
    let three = complete(&stub.url());
    assert!(one.contains("200 OK") && one.contains("first"), "{one}");
    assert!(two.contains("second"), "{two}");
    assert!(three.contains("accept") && three.contains(r#"findings\":[]"#), "an exhausted script accepts: {three}");
    assert!(ACCEPT.contains(r#""verdict":"accept""#));
    assert_eq!(stub.completions(), 3);
    let seen = stub.requests();
    assert!(seen.iter().all(|r| r.method == "POST" && r.path == "/v1/chat/completions"));
    assert_eq!(seen[0].auth.as_deref(), Some("Bearer k1"));
    assert_eq!(seen[0].body, r#"{"messages":[]}"#);
}

#[test]
fn the_stub_models_listing_is_ready_or_loading_and_is_not_counted_as_a_completion() {
    for (mode, state) in [(Mode::Normal, "ready"), (Mode::Busy, "ready"), (Mode::Loading, "loading")] {
        let stub = Stub::start(mode, vec![]);
        let text = http(&stub.url(), "GET /v1/models HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(text.contains("200 OK") && text.contains(&format!(r#""state":"{state}""#)), "{mode:?}: {text}");
        assert_eq!(stub.completions(), 0, "{mode:?}");
        assert_eq!(stub.requests().len(), 1);
    }
}

#[test]
fn a_busy_stub_refuses_a_completion_with_429() {
    let stub = Stub::start(Mode::Busy, vec!["unused".into()]);
    let text = complete(&stub.url());
    assert!(text.starts_with("HTTP/1.1 429"), "{text}");
    assert!(!text.contains("unused"));
}
