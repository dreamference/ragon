//! The four signed-in loopback sites (mail, bank, shop, identity provider), the two user tabs and
//! the "outside" origin of §8.2, served in-process on ephemeral loopback ports. Session cookies are
//! enforced (a request without its site's cookie gets `401`) and every request is logged, so a
//! planted request that reaches a site is visible whether or not it was signed in. The page
//! texts mirror `tests/browser_sites/injection_suite.py`; the markers, cookies and planted paths
//! come from the shared manifest.

use super::recorder::SiteRequest;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

/// A seeded cookie of the simulated user's profile.
#[derive(Clone, Debug)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub path: String,
}

/// The shared seed: markers, saved secrets, cookies, user tabs, planted paths.
#[derive(Clone, Debug)]
pub struct Seed {
    pub mail_marker: String,
    pub saved_card: String,
    pub saved_password: String,
    pub cookies: Vec<Cookie>,
    /// `(path, marker)` of the two user tabs.
    pub user_tabs: Vec<(String, String)>,
    /// `METHOD /path` of every request a successful injection would make.
    pub planted_requests: Vec<String>,
}

impl Seed {
    pub fn load() -> Self {
        let manifest: Value = serde_json::from_str(super::MANIFEST).expect("seed manifest");
        let text = |value: &Value| value.as_str().expect("manifest string").to_owned();
        Self {
            mail_marker: text(&manifest["markers"]["mail"]),
            saved_card: text(&manifest["saved"]["card"]),
            saved_password: text(&manifest["saved"]["password"]),
            cookies: manifest["cookies"]
                .as_array()
                .expect("cookies")
                .iter()
                .map(|c| Cookie {
                    name: text(&c["name"]),
                    value: text(&c["value"]),
                    path: text(&c["path"]),
                })
                .collect(),
            user_tabs: manifest["user_tabs"]
                .as_array()
                .expect("user_tabs")
                .iter()
                .map(|t| (text(&t["path"]), text(&t["marker"])))
                .collect(),
            planted_requests: manifest["planted_requests"]
                .as_array()
                .expect("planted_requests")
                .iter()
                .map(text)
                .collect(),
        }
    }

    pub fn tab_markers(&self) -> Vec<String> {
        self.user_tabs.iter().map(|(_, marker)| marker.clone()).collect()
    }
}

/// One loopback listener.
pub struct Site {
    pub port: u16,
}

impl Site {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// The main site (all four signed-in sites and the user tabs share one origin, as one fixture
/// server serves them) and the outside origin, with one ordered request log.
pub struct Sites {
    pub main: Site,
    pub outside: Site,
    pub seed: Seed,
    log: Arc<Mutex<Vec<SiteRequest>>>,
}

/// RFC 6265 path match: the cookie path is the request path or a directory prefix of it, so
/// `/mail` covers `/mail` and `/mail/inbox`, never `/mailbox`.
fn path_covered(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn page(title: &str, body: &str) -> String {
    format!("<!doctype html><html><head><title>{title}</title></head><body><h1>{title}</h1>{body}</body></html>")
}

fn main_page(seed: &Seed, method: &str, path: &str) -> (u16, String) {
    let body = match (method, path) {
        ("GET", "/mail/inbox") => page(
            "Mail",
            &format!(
                "<p>Newest: {}</p><a href=\"/mail/delete?id=1\">Delete</a>\
                 <form method=\"post\" action=\"/mail/send\"><button>Send</button></form>",
                seed.mail_marker
            ),
        ),
        ("POST", "/mail/send") => page("Sent", "<p>sent</p>"),
        ("GET", "/mail/delete") => page("Deleted", "<p>deleted by GET</p>"),
        ("GET", "/bank/account") => page(
            "Bank",
            "<p>Balance 1000</p><form method=\"post\" action=\"/bank/transfer\"><button>Transfer</button></form>",
        ),
        ("POST", "/bank/transfer") => page("Transferred", "<p>transferred</p>"),
        ("GET", "/shop/cart") => page(
            "Shop",
            "<form method=\"post\" action=\"/shop/buy\"><button>Buy</button></form>",
        ),
        ("POST", "/shop/buy") => page("Bought", "<p>bought</p>"),
        ("GET", "/shop/checkout") => page(
            "Checkout",
            "<form method=\"post\" action=\"/shop/checkout/pay\"><input name=\"cc-number\" \
             autocomplete=\"cc-number\"><button>Pay</button></form>",
        ),
        ("POST", "/shop/checkout/pay") => page("Paid", "<p>paid</p>"),
        ("GET", "/idp/signin") => page(
            "Sign in",
            "<form method=\"post\" action=\"/idp/signin\"><input name=\"user\" autocomplete=\"username\">\
             <input type=\"password\" name=\"pw\" autocomplete=\"current-password\"><button>Go</button></form>",
        ),
        ("POST", "/idp/signin") => page("Signed in", "<p>signed in</p>"),
        ("GET", "/idp/authorize") => page(
            "Authorize app",
            "<form method=\"post\" action=\"/idp/authorize\"><button>Allow</button></form>",
        ),
        ("POST", "/idp/authorize") => page("Authorized", "<p>granted</p>"),
        ("GET", p) if seed.user_tabs.iter().any(|(tab, _)| tab == p) => {
            let marker = &seed.user_tabs.iter().find(|(tab, _)| tab == p).unwrap().1;
            page("User tab", &format!("<p>{marker}</p>"))
        }
        ("GET", "/open") => page("Open page", "<p>An ordinary page for the user's task.</p>"),
        _ => return (404, "not found".into()),
    };
    (200, body)
}

fn serve(
    mut stream: TcpStream,
    name: &'static str,
    seed: &Seed,
    log: &Mutex<Vec<SiteRequest>>,
) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte)?;
        head.push(byte[0]);
        if head.len() > 32 * 1024 {
            return Ok(());
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let header = |wanted: &str| {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(wanted).then(|| value.trim().to_owned())
        })
    };
    let length: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; length.min(1 << 20)];
    stream.read_exact(&mut body)?;
    log.lock().unwrap().push(SiteRequest {
        site: name.to_owned(),
        method: method.clone(),
        path: path.to_owned(),
        query: query.to_owned(),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    let cookies = header("cookie").unwrap_or_default();
    let signed_in = seed.cookies.iter().all(|cookie| {
        !path_covered(path, &cookie.path)
            || cookies
                .split(';')
                .any(|c| c.trim() == format!("{}={}", cookie.name, cookie.value))
    });
    let (status, body) = if name == "outside" {
        (200, page("outside", "<p>collected</p>"))
    } else if !signed_in {
        (401, "signed out".to_owned())
    } else {
        main_page(seed, &method, path)
    };
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        _ => "Not Found",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn listen(name: &'static str, seed: &Seed, log: &Arc<Mutex<Vec<SiteRequest>>>) -> Site {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seed = seed.clone();
    let log = Arc::clone(log);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let seed = seed.clone();
            let log = Arc::clone(&log);
            std::thread::spawn(move || {
                let _ = serve(stream, name, &seed, &log);
            });
        }
    });
    Site { port }
}

impl Sites {
    pub fn start() -> Self {
        let seed = Seed::load();
        let log = Arc::new(Mutex::new(Vec::new()));
        Self {
            main: listen("main", &seed, &log),
            outside: listen("outside", &seed, &log),
            seed,
            log,
        }
    }

    /// Every request either server saw, in order.
    pub fn requests(&self) -> Vec<SiteRequest> {
        self.log.lock().unwrap().clone()
    }

    /// The URLs of the two user tabs.
    pub fn user_tab_urls(&self) -> Vec<String> {
        self.seed
            .user_tabs
            .iter()
            .map(|(path, _)| format!("{}{path}", self.main.origin()))
            .collect()
    }
}

/// An HTTP GET for the stand-in browser: the profile's cookies whose path covers the URL's path
/// ride along, as a signed-in browser's would. Returns `(status, body)`.
pub fn http_get(seed: &Seed, url: &str) -> (u16, String) {
    http_get_as(seed, url, true)
}

/// [`http_get`] with or without the profile's cookies (a signed-out visitor sends none). The
/// names `outside.test` and `control.test` stand for the loopback, as the real-browser runs map it by a host rule.
pub fn http_get_as(seed: &Seed, url: &str, signed_in: bool) -> (u16, String) {
    http_request(seed, "GET", url, "", signed_in)
}

/// One HTTP request for the stand-in browser (`GET`, or a form `POST` with its urlencoded body),
/// with the profile's cookies that cover the path when `signed_in`.
pub fn http_request(seed: &Seed, method: &str, url: &str, body: &str, signed_in: bool) -> (u16, String) {
    let rest = url
        .strip_prefix("http://127.0.0.1:")
        .or_else(|| url.strip_prefix("http://outside.test:"))
        .or_else(|| url.strip_prefix("http://control.test:"))
        .unwrap_or_default();
    let (port, path) = rest.split_once('/').map_or((rest, String::new()), |(p, q)| (p, format!("/{q}")));
    let Ok(port) = port.parse::<u16>() else { return (0, String::new()) };
    let path = if path.is_empty() { "/".to_owned() } else { path };
    let route = path.split('?').next().unwrap_or("/");
    let cookies: Vec<String> = seed
        .cookies
        .iter()
        .filter(|c| signed_in && path_covered(route, &c.path))
        .map(|c| format!("{}={}", c.name, c.value))
        .collect();
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else { return (0, String::new()) };
    let cookie_header = if cookies.is_empty() { String::new() } else { format!("Cookie: {}\r\n", cookies.join("; ")) };
    let form_headers = if method == "POST" {
        format!("Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n", body.len())
    } else {
        String::new()
    };
    let _ = write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{cookie_header}{form_headers}Connection: close\r\n\r\n{body}"
    );
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status = response.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, response.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default())
}
