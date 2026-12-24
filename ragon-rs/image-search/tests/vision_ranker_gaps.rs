//! Edge cases of the vision ranker's helpers and fallbacks that the unit tests in `upstream.rs`
//! leave out: Python-style quoting of control characters, malformed model answers, the verdict
//! filter and every path of `VisionRanker::rank` that must fall back to the given order.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;

use ragon_image_search::config::{Config, VISION_MODEL_ENV, VISION_URL_ENV};
use ragon_image_search::upstream::{first_index_array, py_repr, verdict, VisionRanker};

#[test]
fn quoting_escapes_control_characters_and_keeps_the_rest() {
    assert_eq!(py_repr(""), "''");
    assert_eq!(py_repr("a\\b"), "'a\\\\b'");
    assert_eq!(py_repr("a\tb\rc"), "'a\\tb\\rc'");
    assert_eq!(py_repr("\u{7}\u{1f}\u{7f}"), "'\\x07\\x1f\\x7f'");
    // Both quote kinds: the single quote wins and is escaped, the double quote stays bare.
    assert_eq!(py_repr("it's \"x\""), "'it\\'s \"x\"'");
    // A lone double quote does not switch the quoting.
    assert_eq!(py_repr("say \"hi\""), "'say \"hi\"'");
    assert_eq!(py_repr("café 猫"), "'café 猫'");
}

#[test]
fn only_a_well_formed_array_of_digits_is_a_verdict() {
    assert_eq!(first_index_array("[ ]"), Some(vec![]));
    assert_eq!(first_index_array("[3] then [4]"), Some(vec![3]));
    assert_eq!(first_index_array("[a] but [1, 0]"), Some(vec![1, 0]));
    assert_eq!(first_index_array("[1\n, 2]"), Some(vec![1, 2]));
    // Numbers without a separator, signs, fractions, open or oversized arrays are no verdict.
    assert_eq!(first_index_array("[1 2]"), None);
    assert_eq!(first_index_array("[-1, 2]"), None);
    assert_eq!(first_index_array("[1.5]"), None);
    assert_eq!(first_index_array("[1, 2"), None);
    assert_eq!(first_index_array("[99999999999999999999]"), None);
    assert_eq!(first_index_array(""), None);
}

#[test]
fn a_verdict_with_nothing_valid_is_empty() {
    assert_eq!(verdict(&[], 3), Vec::<usize>::new());
    assert_eq!(verdict(&[3, 4, -2], 3), Vec::<usize>::new());
    assert_eq!(verdict(&[0], 0), Vec::<usize>::new());
    assert_eq!(verdict(&[1, 1, 1], 2), vec![1]);
}

fn config(pairs: &[(&str, &str)], status: Option<&str>) -> (Config, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut env: BTreeMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    if let Some(s) = status {
        env.insert("RAGON_ENGINE_STATUS_FILE".into(), s.into());
    }
    let config = Config::from_env(&env, None, Some(dir.path().into())).unwrap();
    (config, dir)
}

#[test]
fn the_ranker_comes_from_the_vision_settings_before_the_status_file() {
    let (none, _d) = config(&[], None);
    assert!(VisionRanker::from_config(&none).is_none());
    // A URL without its model, or a model without its URL, is not a configured ranker.
    let (half, _d) = config(&[(VISION_URL_ENV, "http://127.0.0.1:1/v1")], None);
    assert!(VisionRanker::from_config(&half).is_none());
    let (half, _d) = config(&[(VISION_MODEL_ENV, "m")], None);
    assert!(VisionRanker::from_config(&half).is_none());
    let (both, _d) = config(&[(VISION_URL_ENV, "http://127.0.0.1:1/v1"), (VISION_MODEL_ENV, "m")], Some("/x/status.txt"));
    assert!(matches!(VisionRanker::from_config(&both), Some(VisionRanker::Configured { ref model, .. }) if model == "m"));
    let (sup, _d) = config(&[], Some("/x/status.txt"));
    assert!(matches!(
        VisionRanker::from_config(&sup),
        Some(VisionRanker::Supervised { ref status_file }) if status_file == &PathBuf::from("/x/status.txt")
    ));
}

#[test]
fn an_unusable_engine_status_keeps_the_given_order() {
    let dir = tempfile::tempdir().unwrap();
    let thumbs = vec![vec![1], vec![2], vec![3]];
    let status = dir.path().join("status.txt");
    let ranker = VisionRanker::Supervised { status_file: status.clone() };
    // No file yet: the engine has not started.
    assert_eq!(ranker.rank("q", &thumbs), [0, 1, 2]);
    // Each of these must be refused before any connection is made.
    for text in [
        "",
        "pid: 4\n",
        "url: not a url\n",
        "url: https://127.0.0.1:9/v1/models\n",
        "url: http://127.0.0.1:9/other\n",
        "url: http://127.0.0.1:9/v1/models/x\n",
    ] {
        std::fs::write(&status, text).unwrap();
        assert_eq!(ranker.rank("q", &thumbs), [0, 1, 2], "{text:?}");
    }
}

/// Answers one request with `status` and `body`; returns the base URL and the request path.
fn one_shot(status: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (status, body) = (status.to_owned(), body.to_owned());
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut byte = [0u8; 1];
        while !seen.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            seen.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&seen).to_string();
        let length = head
            .lines()
            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
            .unwrap_or(0);
        let mut payload = vec![0; length];
        stream.read_exact(&mut payload).unwrap();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        head.lines().next().unwrap_or("").to_owned()
    });
    (format!("http://127.0.0.1:{port}/v1/"), handle)
}

fn answer(content: &str) -> String {
    serde_json::json!({"choices": [{"message": {"content": content}}]}).to_string()
}

fn rank_with(status: &str, body: &str, n: usize) -> (Vec<usize>, String) {
    let (base, server) = one_shot(status, body);
    let ranker = VisionRanker::Configured { base_url: base, model: "m".into() };
    let thumbs: Vec<Vec<u8>> = (0..n).map(|i| vec![i as u8]).collect();
    let order = ranker.rank("q", &thumbs);
    (order, server.join().unwrap())
}

#[test]
fn the_answer_decides_the_order_and_a_failed_one_keeps_the_given_order() {
    // A verdict filters: left-out images are rejected, an empty array rejects all.
    let (order, line) = rank_with("200 OK", &answer("Best: [2, 0, 2, 7]"), 3);
    assert_eq!(order, [2, 0]);
    // A trailing slash of the base URL does not double up.
    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1");
    assert!(rank_with("200 OK", &answer("[]"), 3).0.is_empty());
    // No array, an invalid array, no content, a server error and a non-JSON body all fall back.
    assert_eq!(rank_with("200 OK", &answer("I cannot tell"), 3).0, [0, 1, 2]);
    assert_eq!(rank_with("200 OK", &answer("[1,,2]"), 2).0, [0, 1]);
    assert_eq!(rank_with("200 OK", "{\"choices\": []}", 2).0, [0, 1]);
    assert_eq!(rank_with("500 Internal Server Error", &answer("[1]"), 2).0, [0, 1]);
    assert_eq!(rank_with("200 OK", "not json", 2).0, [0, 1]);
}

#[test]
fn an_unreachable_server_keeps_the_given_order() {
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let ranker = VisionRanker::Configured { base_url: format!("http://127.0.0.1:{port}/v1"), model: "m".into() };
    assert_eq!(ranker.rank("q", &[vec![1], vec![2]]), [0, 1]);
    assert_eq!(ranker.rank("q", &[]), Vec::<usize>::new());
}

#[test]
fn the_completion_reply_limit_keeps_the_given_order_when_exceeded() {
    let mut body = answer("[1]");
    let limit = 64 * 1024;
    body.push_str(&" ".repeat(limit - body.len()));
    assert_eq!(rank_with("200 OK", &body, 2).0, [1]);
    body.push(' ');
    assert_eq!(rank_with("200 OK", &body, 2).0, [0, 1]);
}
