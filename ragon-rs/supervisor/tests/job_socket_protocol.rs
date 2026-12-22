//! The job socket's request/answer protocol without a socket: `SocketServer::handle` for every
//! refusal that needs no job record, and the answer parsers the client side relies on.

#![cfg(unix)]

use ragon_supervisor::job_socket::{
    SocketServer, decode, encode, parse_json_answer, parse_lines_answer, parse_logs_answer, parse_unit_answer,
};
use ragon_supervisor::jobs::Store;

fn server(name: &str) -> (SocketServer, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("rsj-proto-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    (SocketServer::new(Store::new(dir.join("jobs"))), dir)
}

fn text(answer: Vec<u8>) -> String {
    String::from_utf8(answer).unwrap()
}

#[test]
fn unknown_and_empty_requests_are_refused_with_a_reason() {
    let (s, dir) = server("refuse");
    assert_eq!(text(s.handle("")), "error empty%20request\n");
    assert_eq!(text(s.handle("   ")), "error empty%20request\n");
    let verbs = text(s.handle("frobnicate"));
    assert!(verbs.starts_with("error ") && verbs.contains("submit"), "{verbs}");
    // a verb with the wrong number of words is not a known request either
    assert!(text(s.handle("list extra")).starts_with("error "));
    assert!(text(s.handle("submit on")).starts_with("error "));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_malformed_job_id_is_no_such_job_for_every_verb() {
    let (s, dir) = server("badid");
    for line in ["status ../etc", "fetched x", "cancel 1", "logs ../../x", "logs nope 5"] {
        assert_eq!(text(s.handle(line)), "error no%20such%20job\n", "{line}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_well_formed_but_unknown_id_is_no_such_job() {
    let (s, dir) = server("unknown");
    let id = "20261125-1130-abc";
    for line in [format!("status {id}"), format!("fetched {id}"), format!("cancel {id}"), format!("logs {id}")] {
        assert_eq!(text(s.handle(&line)), "error no%20such%20job\n", "{line}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_logs_offset_that_is_not_a_number_is_refused() {
    let (s, dir) = server("offset");
    let answer = text(s.handle("logs 20261125-1130-abc -1"));
    assert_eq!(answer, "error offset%20must%20be%20a%20number\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn submit_refuses_undecodable_and_non_json_requests() {
    let (s, dir) = server("submit");
    let bad_b64 = parse_unit_answer(&s.handle("submit on ***")).unwrap_err();
    assert!(!bad_b64.is_empty());
    // "bm90IGpzb24" is base64url for "not json"
    let not_json = parse_unit_answer(&s.handle("submit on bm90IGpzb24")).unwrap_err();
    assert!(not_json.contains("not JSON"), "{not_json}");
    // 0xFF 0xFE is not UTF-8
    let not_utf8 = parse_unit_answer(&s.handle("submit off __4")).unwrap_err();
    assert!(!not_utf8.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn list_on_an_empty_store_is_ok_with_no_lines() {
    let (s, dir) = server("list");
    assert_eq!(parse_lines_answer(&s.handle("list")).unwrap(), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn error_answers_come_back_decoded_through_every_parser() {
    let answer = format!("error {}\n", encode("run `xcode-select --install` first")).into_bytes();
    let want = "run `xcode-select --install` first";
    assert_eq!(parse_unit_answer(&answer).unwrap_err(), want);
    assert_eq!(parse_json_answer(&answer).unwrap_err(), want);
    assert_eq!(parse_lines_answer(&answer).unwrap_err(), want);
    assert_eq!(parse_logs_answer(&answer).unwrap_err(), want);
}

#[test]
fn parsers_reject_an_unexpected_header_and_bad_payloads() {
    assert!(parse_unit_answer(b"huh\n").unwrap_err().contains("unexpected answer: huh"));
    assert!(parse_unit_answer(b"ok\n").is_ok());
    assert!(parse_unit_answer(b"ok").is_ok(), "a header with no newline is still ok");
    assert!(parse_json_answer(b"ok\n{\"a\":1}\n").unwrap().get("a").is_some());
    assert!(parse_json_answer(b"ok\n{broken\n").unwrap_err().contains("bad JSON answer"));
    assert!(parse_json_answer(b"nope\n{}\n").unwrap_err().contains("unexpected answer"));
    assert!(parse_json_answer(b"ok\n\xff\xfe\n").unwrap_err().contains("non-UTF-8"));
    assert!(parse_unit_answer(b"\xff\n").unwrap_err().contains("non-UTF-8"));
    assert!(parse_lines_answer(b"ok\n\xff\n").unwrap_err().contains("non-UTF-8"));
}

#[test]
fn list_answers_drop_blank_lines() {
    let lines = parse_lines_answer(b"ok\n{\"a\":1}\n\n   \n{\"b\":2}\n").unwrap();
    assert_eq!(lines, vec!["{\"a\":1}".to_string(), "{\"b\":2}".to_string()]);
}

#[test]
fn logs_answers_honour_the_declared_size() {
    assert_eq!(parse_logs_answer(b"ok 3\nabcdef").unwrap(), b"abc");
    // a short body is returned as far as it goes, never past the end
    assert_eq!(parse_logs_answer(b"ok 10\nabc").unwrap(), b"abc");
    assert_eq!(parse_logs_answer(b"ok 0\n").unwrap(), b"");
    assert!(parse_logs_answer(b"ok\nabc").unwrap_err().contains("unexpected logs answer"));
    assert!(parse_logs_answer(b"ok x\nabc").unwrap_err().contains("bad logs size"));
}

#[test]
fn decode_keeps_a_truncated_escape_and_non_ascii_round_trips() {
    assert_eq!(decode("100%"), "100%");
    assert_eq!(decode("a%2"), "a%2");
    for sample in ["héllo wörld", "tab\there", "50% done\r\n"] {
        assert_eq!(decode(&encode(sample)), sample);
    }
    assert!(!encode("a b\n").contains(' '));
    assert!(!encode("a b\n").contains('\n'));
}
