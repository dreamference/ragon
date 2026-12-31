//! Request handling, answer for answer the Linux service's handler: `GET /health`,
//! `GET /images/<id>.json` and `.jpg` (no token: the browser asks, and ids are unguessable), and
//! `POST /search` behind the shared-secret header, which is checked before the body is read.

use std::io::Read;

use serde_json::{Value, json};

use crate::funnel::{ImageSearch, requested_count};
use crate::store::valid_id;
use crate::{AUTH_HEADER, MAX_QUERIES, MAX_REQUEST_BYTES};

/// An answer to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub cache_control: Option<&'static str>,
}

impl Response {
    pub fn json(status: u16, body: &Value) -> Response {
        Response { status, content_type: "application/json", body: body.to_string().into_bytes(), cache_control: None }
    }

    fn error(status: u16, message: &str) -> Response {
        Response::json(status, &json!({"error": message}))
    }
}

/// A request's line and headers; the body stays on the connection until the handler reads it.
#[derive(Debug, Clone, Default)]
pub struct Head {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The path without the query string.
    pub fn path(&self) -> &str {
        let path = self.target.split(['?', '#']).next().unwrap_or("");
        // An absolute-form target (`http://host/path`) names its path after the authority.
        match path.split_once("://") {
            Some((_, rest)) => rest.find('/').map_or("", |i| &rest[i..]),
            None => path,
        }
    }
}

/// Compares two secrets in time independent of where they differ.
fn same_secret(given: &[u8], expected: &[u8]) -> bool {
    if given.len() != expected.len() {
        return false;
    }
    given.iter().zip(expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

pub struct Service {
    pub search: ImageSearch,
    /// The shared secret; empty refuses every search rather than checking none.
    pub secret: String,
    /// What `GET /status` adds to the node's status line (interface I2), e.g. `embedder: cpu`.
    pub detail: String,
}

impl Service {
    pub fn handle(&self, head: &Head, body: &mut dyn Read) -> Response {
        match head.method.as_str() {
            "GET" => self.get(head.path()),
            "POST" => self.post(head, body),
            _ => Response::error(501, "unsupported method"),
        }
    }

    fn get(&self, path: &str) -> Response {
        if path == "/health" {
            return Response::json(200, &json!({"status": "ok"}));
        }
        if path == "/status" {
            return Response::json(200, &json!({"detail": self.detail}));
        }
        let Some(name) = path.strip_prefix("/images/") else { return Response::error(404, "not found") };
        if let Some(id) = name.strip_suffix(".json").filter(|id| valid_id(id)) {
            return match self.search.store.lookup_id(id) {
                Some(meta) => {
                    let host = url::Url::parse(&meta.source_url)
                        .ok()
                        .and_then(|u| u.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']').to_lowercase()))
                        .unwrap_or_default();
                    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
                    Response::json(200, &json!({"source_url": meta.source_url, "title": meta.title, "host": host}))
                }
                None => Response::error(404, "unknown image"),
            };
        }
        if let Some(id) = name.strip_suffix(".jpg").filter(|id| valid_id(id)) {
            return match std::fs::read(self.search.store.path(id)) {
                Ok(payload) => Response {
                    status: 200,
                    content_type: "image/jpeg",
                    body: payload,
                    cache_control: Some("public, max-age=604800, immutable"),
                },
                Err(_) => Response::error(404, "unknown image"),
            };
        }
        Response::error(404, "not found")
    }

    fn post(&self, head: &Head, body: &mut dyn Read) -> Response {
        if head.path() != "/search" {
            return Response::error(404, "not found");
        }
        let given = head.header(AUTH_HEADER).unwrap_or("");
        if self.secret.is_empty() || !same_secret(given.as_bytes(), self.secret.as_bytes()) {
            return Response::error(403, "bad token");
        }
        let length = match head.header("Content-Length") {
            None => Some(0),
            Some(v) => v.trim().parse::<i64>().ok(),
        };
        let Some(length) = length.filter(|n| (0..=MAX_REQUEST_BYTES).contains(n)) else {
            return Response::error(400, "bad Content-Length");
        };
        let mut raw = Vec::new();
        if let Err(e) = body.take(length as u64).read_to_end(&mut raw) {
            return Response::error(500, &e.to_string());
        }
        match search_request(&raw) {
            Ok((queries, count)) => match self.search.search(&queries, count) {
                Ok(answer) => Response::json(200, &json!({"response": answer.response, "instructions": answer.instructions})),
                Err(error) => Response::error(502, &truncated(&error)),
            },
            Err(r) => r,
        }
    }
}

fn truncated(message: &str) -> String {
    message.chars().take(200).collect()
}

/// The queries and count of a search body, or the answer that refuses it.
pub fn search_request(raw: &[u8]) -> Result<(Vec<String>, i64), Response> {
    let body: Value = if raw.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(raw).map_err(|e| Response::error(500, &truncated(&e.to_string())))?
    };
    let Value::Object(map) = &body else {
        return Err(Response::error(500, "'list' object has no attribute 'get'"));
    };
    // `body.get("queries") or []`, a string as one query, then the non-blank strings.
    let candidates: Vec<String> = match map.get("queries") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::Object(o)) => o.keys().cloned().collect(),
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => {
            return Err(Response::error(500, "'int' object is not iterable"));
        }
        Some(Value::Bool(true)) => return Err(Response::error(500, "'bool' object is not iterable")),
        _ => Vec::new(),
    };
    let mut kept: Vec<String> = candidates.into_iter().filter(|q| !q.trim().is_empty()).collect();
    kept.truncate(MAX_QUERIES);
    if kept.is_empty() {
        return Err(Response::error(400, "queries required"));
    }
    Ok((kept, requested_count(map.get("count"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Result<(Vec<String>, i64), u16> {
        search_request(raw.as_bytes()).map_err(|r| r.status)
    }

    #[test]
    fn queries_are_read_as_the_linux_service_reads_them() {
        assert_eq!(read(r#"{"queries": "solo", "count": 2}"#), Ok((vec!["solo".into()], 2)));
        assert_eq!(read(r#"{"queries": ["", "q1", 7, "  ", "q2"]}"#), Ok((vec!["q1".into(), "q2".into()], 4)));
        let seven = r#"{"queries": ["1","2","3","4","5","6","7"]}"#;
        assert_eq!(read(seven).unwrap().0.len(), 5);
        assert_eq!(read(r#"{"queries": {"k": 1}}"#), Ok((vec!["k".into()], 4)));
        for refused in [r#"{}"#, r#"{"queries": []}"#, r#"{"queries": ["  ", 5, null]}"#, r#"{"queries": 0}"#, ""] {
            assert_eq!(read(refused), Err(400), "{refused}");
        }
        for broken in ["{not json", "[1]", r#"{"queries": 5}"#] {
            assert_eq!(read(broken), Err(500), "{broken}");
        }
    }

    #[test]
    fn the_path_drops_the_query_and_an_absolute_form() {
        let head = |t: &str| Head { method: "GET".into(), target: t.into(), headers: vec![] };
        assert_eq!(head("/health?x=1").path(), "/health");
        assert_eq!(head("http://127.0.0.1:8768/health").path(), "/health");
    }

    #[test]
    fn secrets_compare_whole() {
        assert!(same_secret(b"abc", b"abc"));
        assert!(!same_secret(b"abd", b"abc") && !same_secret(b"ab", b"abc") && !same_secret(b"", b"abc"));
    }

    fn service(dir: &std::path::Path, secret: &str) -> Service {
        Service {
            search: ImageSearch {
                store: std::sync::Arc::new(crate::store::Store::open(dir).unwrap()),
                searxng: crate::upstream::Searxng::new("http://127.0.0.1:9"),
                embedder: None,
                ranker: None,
                fetcher: Default::default(),
            },
            secret: secret.into(),
            detail: "embedder: cpu".into(),
        }
    }

    fn request(method: &str, target: &str, headers: &[(&str, &str)]) -> Head {
        Head {
            method: method.into(),
            target: target.into(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    #[test]
    fn all_failed_queries_are_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut svc = service(dir.path(), "fixture");
        // An invalid upstream URL fails immediately without resolving a host.
        svc.search.searxng = crate::upstream::Searxng::new("not-a-url");
        let body = br#"{"queries":["first","second"]}"#;
        let length = body.len().to_string();
        let head = request("POST", "/search", &[(AUTH_HEADER, "fixture"), ("Content-Length", &length)]);
        let response = svc.handle(&head, &mut body.as_slice());
        assert_eq!(response.status, 502);
        assert!(serde_json::from_slice::<Value>(&response.body).unwrap()["error"].is_string());
    }

    #[test]
    fn get_routes_answer_health_status_and_unknown_images() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), "s");
        let get = |t: &str| svc.handle(&request("GET", t, &[]), &mut std::io::empty());
        assert_eq!((get("/health").status, get("/health").body), (200, br#"{"status":"ok"}"#.to_vec()));
        assert_eq!(get("/status?x=1").body, br#"{"detail":"embedder: cpu"}"#.to_vec());
        for t in ["/nope", "/images/", "/images/zz.jpg", "/images/0123456789ABCDEF.jpg", "/images/0123456789abcdef.png"] {
            assert_eq!(get(t).status, 404, "{t}");
        }
        assert_eq!(get("/images/0123456789abcdef.jpg").status, 404);
        assert_eq!(get("/images/0123456789abcdef.json").status, 404);
        assert_eq!(svc.handle(&request("PUT", "/health", &[]), &mut std::io::empty()).status, 501);
    }

    #[test]
    fn a_stored_image_is_served_with_its_meta_host_and_cache_header() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), "s");
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let id = svc.search.store.persist("https://www.Example.test/a.png", &png.into_inner(), "t", None).unwrap();
        let jpg = svc.handle(&request("GET", &format!("/images/{id}.jpg"), &[]), &mut std::io::empty());
        assert_eq!((jpg.status, jpg.content_type), (200, "image/jpeg"));
        assert_eq!(jpg.cache_control, Some("public, max-age=604800, immutable"));
        let meta = svc.handle(&request("GET", &format!("/images/{id}.json"), &[]), &mut std::io::empty());
        let meta: Value = serde_json::from_slice(&meta.body).unwrap();
        assert_eq!(meta["host"], "example.test");
        assert_eq!(meta["title"], "t");
    }

    #[test]
    #[ignore = "bug #6730"]
    fn an_empty_stored_image_is_not_served() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), "s");
        let id = svc.search.store.persist("https://example.test/e.png", b"some bytes", "", None).unwrap();
        std::fs::File::create(svc.search.store.path(&id)).unwrap();
        let jpg = svc.handle(&request("GET", &format!("/images/{id}.jpg"), &[]), &mut std::io::empty());
        assert_eq!((jpg.status, jpg.cache_control), (404, None));
    }

    #[test]
    fn post_search_checks_path_token_and_length_before_searching() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), "tok");
        let post = |t: &str, h: &[(&str, &str)]| svc.handle(&request("POST", t, h), &mut std::io::empty()).status;
        assert_eq!(post("/other", &[(AUTH_HEADER, "tok")]), 404);
        assert_eq!(post("/search", &[]), 403);
        assert_eq!(post("/search", &[(AUTH_HEADER, "wrong")]), 403);
        let open = service(dir.path(), "");
        let status = open.handle(&request("POST", "/search", &[(AUTH_HEADER, "")]), &mut std::io::empty()).status;
        assert_eq!(status, 403, "an empty secret refuses every search");
        for len in ["-1", "abc", "1048577"] {
            assert_eq!(post("/search", &[(AUTH_HEADER, "tok"), ("content-length", len)]), 400, "{len}");
        }
        // No body: no queries.
        assert_eq!(post("/search", &[(AUTH_HEADER, "tok")]), 400);
        let mut body = &b"{\"queries\": 5}"[..];
        let h = request("POST", "/search", &[(AUTH_HEADER, "tok"), ("Content-Length", "14")]);
        assert_eq!(svc.handle(&h, &mut body).status, 500);
    }

    #[test]
    fn long_error_messages_are_cut_to_200_chars() {
        assert_eq!(truncated(&"é".repeat(300)).chars().count(), 200);
        assert_eq!(truncated("short"), "short");
    }
}
