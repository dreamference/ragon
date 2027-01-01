//! The release-asset transport: a seam the tests replace with a loopback server, the checksum-file
//! parser and the address policy (`https`, or `http` to this machine only).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::time::Duration;

use sha2::{Digest, Sha256};

/// What one download produced.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The server has no such asset (HTTP 404).
    Missing,
    /// The bytes were written to the sink; `sha256` is their lowercase hex digest.
    Done { sha256: String, bytes: u64 },
}

/// Downloads one URL into a sink, never more than `limit` bytes, with bounded memory.
pub trait Fetcher: Send + Sync {
    /// Streams `url` into `out`. An asset larger than `limit` is an error, not a truncation.
    fn fetch(&self, url: &str, out: &mut (dyn Write + Send), limit: u64) -> Result<Fetched, String>;
}

/// Downloads a small asset into memory; `None` when the server has no such asset.
pub fn fetch_bytes(fetcher: &dyn Fetcher, url: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let mut buffer = Vec::new();
    match fetcher.fetch(url, &mut buffer, limit)? {
        Fetched::Missing => Ok(None),
        Fetched::Done { .. } => Ok(Some(buffer)),
    }
}

/// Whether Ragon may fetch `url`: `https`, or `http` to a loopback address (a test or a mirror on
/// this machine). Nothing else, so a redirect cannot downgrade a download to clear text.
pub fn url_allowed(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]" | "::1")),
        _ => false,
    }
}

/// Whether a request that started at `origin` may go to `next` (a redirect, or a download address
/// an index page names): `next` must be allowed, and plain `http` to this machine only when
/// `origin` was itself plain `http` to this machine, so an `https` request is never downgraded.
pub fn follow_allowed(origin: &str, next: &str) -> bool {
    if !url_allowed(next) {
        return false;
    }
    let is_http = |url: &str| reqwest::Url::parse(url).is_ok_and(|parsed| parsed.scheme() == "http");
    !is_http(next) || (url_allowed(origin) && is_http(origin))
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// The lowercase hex SHA-256 of a file, read in chunks.
pub fn sha256_file(path: &std::path::Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `text` is a 64-digit hexadecimal SHA-256.
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Parses `sha256sum` output (`<hex>  <name>`, an optional `*` before the name). Lines whose digest
/// is not 64 hex digits are ignored.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let digest = parts.next()?.to_ascii_lowercase();
            let name = parts.next()?.trim_start_matches('*').to_string();
            is_sha256(&digest).then_some((name, digest))
        })
        .collect()
}

/// The production transport: blocking `reqwest` with rustls, run on its own thread because the
/// blocking client panics when it is created or dropped on an async runtime's thread (the launcher
/// calls `ragon desk` from its async `main`).
pub struct HttpFetcher;

impl Fetcher for HttpFetcher {
    fn fetch(&self, url: &str, out: &mut (dyn Write + Send), limit: u64) -> Result<Fetched, String> {
        std::thread::scope(|scope| {
            scope
                .spawn(|| http_get(url, out, limit))
                .join()
                .map_err(|_| "the download thread panicked".to_string())?
        })
    }
}

fn http_get(url: &str, out: &mut (dyn Write + Send), limit: u64) -> Result<Fetched, String> {
    if !url_allowed(url) {
        return Err(format!("{url} is not an https address (http is allowed to this machine only)"));
    }
    let builder = || {
        let origin = url.to_string();
        reqwest::blocking::Client::builder()
            .user_agent("ragon-desk")
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(3600))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                if attempt.previous().len() >= 5 {
                    attempt.error("too many redirects")
                } else if follow_allowed(&origin, attempt.url().as_str()) {
                    attempt.follow()
                } else {
                    attempt.error("a redirect to an address that is not https")
                }
            }))
    };
    let client = builder()
        .build()
        // reqwest gives up on a computer's list with nothing usable in it. The built-in
        // authorities do without one.
        .or_else(|_| builder().tls_built_in_native_certs(false).build())
        .map_err(|error| format!("could not start the download: {error}"))?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|error| format!("could not download {url}: {error}"))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Fetched::Missing);
    }
    if !response.status().is_success() {
        return Err(format!("{url}: the server answered {}", response.status()));
    }
    if response.content_length().is_some_and(|length| length > limit) {
        return Err(format!("{url} is larger than the {limit}-byte limit"));
    }
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let read = response
            .read(&mut chunk)
            .map_err(|error| format!("the download of {url} broke off: {error}"))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > limit {
            return Err(format!("{url} is larger than the {limit}-byte limit"));
        }
        hasher.update(&chunk[..read]);
        out.write_all(&chunk[..read])
            .map_err(|error| format!("could not write the download: {error}"))?;
    }
    Ok(Fetched::Done {
        sha256: hex(&hasher.finalize()),
        bytes: total,
    })
}

/// A loopback HTTP server for the tests: serves fixed bodies by path and records each request.
#[cfg(test)]
pub(crate) mod testserver {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// The base URL (`http://127.0.0.1:<port>`) and the request log.
    pub struct Server {
        pub base: String,
        pub requests: Arc<Mutex<Vec<String>>>,
    }

    impl Server {
        pub fn hits(&self) -> usize {
            self.requests.lock().unwrap().len()
        }
    }

    pub fn serve(routes: HashMap<String, Vec<u8>>) -> Server {
        serve_with(|_| routes)
    }

    /// Like [`serve`], with the routes built from the server's own base URL.
    pub fn serve_with(routes: impl FnOnce(&str) -> HashMap<String, Vec<u8>>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let routes = routes(&base);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push(path.clone());
                let response = match routes.get(&path) {
                    Some(body) => {
                        let mut out = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes();
                        out.extend_from_slice(body);
                        out
                    }
                    None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                };
                let _ = stream.write_all(&response);
            }
        });
        Server { base, requests }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_loopback_http_is_allowed() {
        assert!(url_allowed("https://github.com/a/b"));
        assert!(url_allowed("http://127.0.0.1:8080/x"));
        assert!(url_allowed("http://localhost/x"));
        assert!(!url_allowed("http://example.com/x"));
        assert!(!url_allowed("http://127.0.0.1.example.com/x"));
        assert!(!url_allowed("ftp://127.0.0.1/x"));
        assert!(!url_allowed("file:///etc/passwd"));
        assert!(!url_allowed("nonsense"));
    }

    #[test]
    fn a_redirect_never_downgrades_https_to_clear_text() {
        let https = "https://github.com/a";
        let loopback = "http://127.0.0.1:8080/a";
        assert!(follow_allowed(https, "https://objects.example/b"));
        assert!(!follow_allowed(https, "http://127.0.0.1:8080/b"));
        assert!(!follow_allowed(https, "http://localhost/b"));
        assert!(!follow_allowed(https, "http://example.com/b"));
        assert!(follow_allowed(loopback, "http://127.0.0.1:9090/b"));
        assert!(follow_allowed(loopback, "https://objects.example/b"));
        assert!(!follow_allowed(loopback, "http://example.com/b"));
        // A target that is not usable is never followed, and an origin that is not usable
        // cannot vouch for clear text to this machine.
        assert!(!follow_allowed(https, "nonsense"));
        assert!(!follow_allowed(https, "file:///etc/passwd"));
        assert!(!follow_allowed("http://example.com/a", "http://127.0.0.1:8080/b"));
        assert!(!follow_allowed("nonsense", "http://127.0.0.1:8080/b"));
    }

    #[test]
    fn sums_parsing_takes_only_well_formed_lines() {
        let good = "a".repeat(64);
        let text = format!("{good}  one.tar.zst\n{}  *two\nbad  three\n", "B".repeat(64));
        let sums = parse_sums(&text);
        assert_eq!(sums.get("one.tar.zst"), Some(&good));
        assert_eq!(sums.get("two"), Some(&"b".repeat(64)));
        assert!(!sums.contains_key("three"));
    }

    struct Canned(Result<Fetched, String>, &'static [u8]);
    impl Fetcher for Canned {
        fn fetch(&self, _: &str, out: &mut (dyn Write + Send), _: u64) -> Result<Fetched, String> {
            out.write_all(self.1).map_err(|e| e.to_string())?;
            match &self.0 {
                Ok(Fetched::Missing) => Ok(Fetched::Missing),
                Ok(Fetched::Done { sha256, bytes }) => Ok(Fetched::Done { sha256: sha256.clone(), bytes: *bytes }),
                Err(e) => Err(e.clone()),
            }
        }
    }

    #[test]
    fn fetch_bytes_maps_a_missing_asset_to_none_and_keeps_errors() {
        let done = Fetched::Done { sha256: sha256_hex(b"xy"), bytes: 2 };
        assert_eq!(fetch_bytes(&Canned(Ok(done), b"xy"), "u", 9), Ok(Some(b"xy".to_vec())));
        assert_eq!(fetch_bytes(&Canned(Ok(Fetched::Missing), b""), "u", 9), Ok(None));
        assert_eq!(fetch_bytes(&Canned(Err("boom".into()), b""), "u", 9), Err("boom".to_string()));
    }

    #[test]
    fn sha256_file_matches_the_in_memory_digest_across_chunk_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        for len in [0usize, 1, (1 << 16) - 1, 1 << 16, (1 << 16) + 1, 3 * (1 << 16) + 7] {
            let bytes: Vec<u8> = (0..len).map(|n| (n % 251) as u8).collect();
            let path = dir.path().join(format!("f{len}"));
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(sha256_file(&path).unwrap(), sha256_hex(&bytes), "length {len}");
        }
        assert!(sha256_file(&dir.path().join("missing")).is_err());
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }

    #[test]
    fn is_sha256_wants_exactly_64_hex_digits() {
        assert!(is_sha256(&"a".repeat(64)) && is_sha256(&"A".repeat(64)));
        assert!(!is_sha256(&"a".repeat(63)) && !is_sha256(&"a".repeat(65)) && !is_sha256(""));
        assert!(!is_sha256(&format!("{}g", "a".repeat(63))));
        assert!(!is_sha256(&format!("{}é", "a".repeat(62))), "64 bytes but not 64 digits");
    }

    #[test]
    fn http_fetch_streams_hashes_and_honours_the_limit() {
        let mut routes = HashMap::new();
        routes.insert("/a".to_string(), b"hello".to_vec());
        let server = testserver::serve(routes);
        let mut out = Vec::new();
        let done = HttpFetcher.fetch(&format!("{}/a", server.base), &mut out, 100).unwrap();
        assert_eq!(out, b"hello");
        assert_eq!(done, Fetched::Done { sha256: sha256_hex(b"hello"), bytes: 5 });
        assert!(HttpFetcher.fetch(&format!("{}/a", server.base), &mut Vec::new(), 4).is_err());
        assert_eq!(
            HttpFetcher.fetch(&format!("{}/nope", server.base), &mut Vec::new(), 4).unwrap(),
            Fetched::Missing
        );
        assert!(HttpFetcher.fetch("http://example.com/a", &mut Vec::new(), 4).is_err());
    }

    /// A loopback server that answers every request with `reply(base, path)` verbatim.
    fn raw_server(reply: impl Fn(&str, &str) -> String + Send + 'static) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let served = base.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                let _ = stream.write_all(reply(&served, &path).as_bytes());
            }
        });
        base
    }

    #[test]
    fn a_server_error_is_an_error_not_a_missing_asset() {
        let base = raw_server(|_, _| "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
        let mut out = Vec::new();
        let error = HttpFetcher.fetch(&format!("{base}/a"), &mut out, 100).unwrap_err();
        assert!(error.contains("500"), "{error}");
        assert!(out.is_empty());
    }

    #[test]
    fn a_redirect_off_https_is_refused_and_a_loopback_one_is_followed() {
        let base = raw_server(|base, path| match path {
            "/down" => "HTTP/1.1 302 Found\r\nLocation: http://example.com/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
            "/hop" => format!("HTTP/1.1 302 Found\r\nLocation: {base}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            "/loop" => format!("HTTP/1.1 302 Found\r\nLocation: {base}/loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            _ => "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string(),
        });
        let fetch = |path: &str| HttpFetcher.fetch(&format!("{base}{path}"), &mut Vec::new(), 100);
        assert!(fetch("/down").is_err());
        assert_eq!(fetch("/hop").unwrap(), Fetched::Done { sha256: sha256_hex(b"ok"), bytes: 2 });
        assert!(fetch("/loop").is_err(), "a redirect loop must stop");
    }

    #[test]
    fn fetch_bytes_maps_missing_to_none_and_errors_through() {
        let mut routes = HashMap::new();
        routes.insert("/a".to_string(), b"data".to_vec());
        let server = testserver::serve(routes);
        assert_eq!(fetch_bytes(&HttpFetcher, &format!("{}/a", server.base), 100).unwrap(), Some(b"data".to_vec()));
        assert_eq!(fetch_bytes(&HttpFetcher, &format!("{}/b", server.base), 100).unwrap(), None);
        assert!(fetch_bytes(&HttpFetcher, &format!("{}/a", server.base), 3).is_err());
    }

    #[test]
    fn file_hashing_matches_the_in_memory_digest_across_chunk_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![7u8; (1 << 16) * 2 + 5];
        std::fs::write(dir.path().join("big"), &big).unwrap();
        std::fs::write(dir.path().join("empty"), b"").unwrap();
        assert_eq!(sha256_file(&dir.path().join("big")).unwrap(), sha256_hex(&big));
        assert_eq!(sha256_file(&dir.path().join("empty")).unwrap(), sha256_hex(b""));
        assert!(sha256_file(&dir.path().join("absent")).is_err());
    }

    #[test]
    fn sha256_shape_and_sums_edge_cases() {
        assert!(is_sha256(&format!("{}1", "aF0".repeat(21))));
        assert!(!is_sha256(&"a".repeat(63)));
        assert!(!is_sha256(&"a".repeat(65)));
        assert!(!is_sha256(&format!("{}g", "a".repeat(63))));
        assert!(parse_sums("").is_empty());
        let digest = "c".repeat(64);
        // a digest with no file name is dropped; a later line for the same name wins
        let text = format!("{digest}\n{}  dup\n{digest}  dup\n", "d".repeat(64));
        let sums = parse_sums(&text);
        assert_eq!(sums.len(), 1);
        assert_eq!(sums.get("dup"), Some(&digest));
    }
}
