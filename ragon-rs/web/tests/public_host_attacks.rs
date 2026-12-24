//! Attacks on the public listener's Host, Origin and forwarding rules (PUBLIC_WEB PW-32).
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use ragon_web_server::public::{self, PublicConfig};
use tower::ServiceExt;

const NAME: &str = "node.example.org";

fn app() -> Router {
    let inner = Router::new().fallback(|req: Request<Body>| async move {
        let mut names: Vec<String> = req.headers().keys().map(|k| k.as_str().to_string()).collect();
        names.sort();
        names.join(",")
    });
    public::public_router(PublicConfig::new(NAME, true).unwrap(), inner)
}

async fn go(req: Request<Body>) -> (StatusCode, String, axum::http::HeaderMap) {
    let r = app().oneshot(req).await.unwrap();
    let (s, h) = (r.status(), r.headers().clone());
    let b = String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap()).to_string();
    (s, b, h)
}

fn req(method: &str, host: Option<&str>, origin: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri("/x");
    if let Some(h) = host {
        b = b.header(header::HOST, h);
    }
    if let Some(o) = origin {
        b = b.header(header::ORIGIN, o);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn only_the_exact_host_is_served() {
    for h in ["node.example.org", "NODE.Example.ORG", "node.example.org:443"] {
        assert_eq!(go(req("GET", Some(h), None)).await.0, StatusCode::OK, "{h}");
    }
    for h in ["node.example.org.", "node.example.org:80", "node.example.org:0443", "node.example.org:", "node.example.org:443:443", "node.example.org@evil.example", "evil.example", "node.example.org.evil.example", "sub.node.example.org", " node.example.org", "node.example.org ", "node.example.org\t", "node.example.org,evil.example", "127.0.0.1", "localhost", "node.example.org:443/", "[::1]", "", "NODE.EXAMPLE.ORG:443 "] {
        let Ok(r) = Request::builder().method("GET").uri("/x").header(header::HOST, h).body(Body::empty()) else { continue };
        assert_ne!(go(r).await.0, StatusCode::OK, "Host {h:?} served");
    }
    assert_ne!(go(req("GET", None, None)).await.0, StatusCode::OK, "no Host served");
    let two = Request::builder().uri("/x").header(header::HOST, NAME).header(header::HOST, "evil.example").body(Body::empty()).unwrap();
    assert_ne!(go(two).await.0, StatusCode::OK, "two Host headers served");
}

#[tokio::test]
async fn the_origin_is_exact_for_every_verb_that_changes_state() {
    let ok = format!("https://{NAME}");
    for m in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", "PROPFIND"] {
        assert_ne!(go(req(m, Some(NAME), None)).await.0, StatusCode::OK, "{m} without Origin");
        assert_ne!(go(req(m, Some(NAME), Some("null"))).await.0, StatusCode::OK, "{m} Origin null");
        assert_ne!(go(req(m, Some(NAME), Some("http://node.example.org"))).await.0, StatusCode::OK, "{m} http origin");
        assert_ne!(go(req(m, Some(NAME), Some("https://node.example.org.evil.example"))).await.0, StatusCode::OK);
        assert_ne!(go(req(m, Some(NAME), Some("https://evil.example"))).await.0, StatusCode::OK);
        assert_ne!(go(req(m, Some(NAME), Some("https://node.example.org/"))).await.0, StatusCode::OK, "{m} trailing slash");
        assert_ne!(go(req(m, Some(NAME), Some("https://node.example.org:8443"))).await.0, StatusCode::OK);
        assert_ne!(go(req(m, Some(NAME), Some("https://user@node.example.org"))).await.0, StatusCode::OK);
        assert_eq!(go(req(m, Some(NAME), Some(&ok))).await.0, StatusCode::OK, "{m} with the right Origin");
    }
    // an upgrade is a state change even as GET
    let mut up = req("GET", Some(NAME), None);
    up.headers_mut().insert(header::UPGRADE, "websocket".parse().unwrap());
    assert_ne!(go(up).await.0, StatusCode::OK, "websocket upgrade without Origin");
    // two Origin headers
    let two = Request::builder().method("POST").uri("/x").header(header::HOST, NAME).header(header::ORIGIN, &ok).header(header::ORIGIN, "https://evil.example").body(Body::empty()).unwrap();
    assert_ne!(go(two).await.0, StatusCode::OK, "two Origin headers served");
}

#[tokio::test]
async fn headers_that_name_an_address_a_path_or_a_method_never_reach_the_application() {
    let mut b = Request::builder().uri("/x").header(header::HOST, NAME);
    let hostile = ["forwarded", "x-forwarded-for", "x-forwarded-host", "x-forwarded-proto", "x-real-ip", "x-forwarded-port", "x-forwarded-server", "x-client-ip", "true-client-ip", "cf-connecting-ip", "x-cluster-client-ip", "x-originating-ip", "x-remote-addr", "x-remote-ip", "x-original-url", "x-rewrite-url", "x-http-method-override", "x-forwarded-prefix", "fastly-client-ip", "x-envoy-external-address", "x-method-override", "x-original-host", "via"];
    for h in hostile {
        b = b.header(h, "127.0.0.1");
    }
    let (s, seen, _) = go(b.body(Body::empty()).unwrap()).await;
    assert_eq!(s, StatusCode::OK);
    let left: Vec<&str> = hostile.iter().copied().filter(|h| seen.split(',').any(|x| x == *h)).collect();
    assert!(left.is_empty(), "reach the application: {left:?}");
}

#[tokio::test]
async fn every_answer_carries_the_security_headers_even_errors_and_odd_paths() {
    for (m, host, path) in [("GET", "evil.example", "/x"), ("POST", NAME, "/x"), ("GET", NAME, "/%00"), ("GET", NAME, "//"), ("TRACE", NAME, "/x")] {
        let r = Request::builder().method(m).uri(path).header(header::HOST, host).body(Body::empty()).unwrap();
        let (_, _, h) = go(r).await;
        for k in ["content-security-policy", "x-content-type-options", "referrer-policy", "x-frame-options", "cache-control", "strict-transport-security"] {
            assert!(h.contains_key(k), "{m} {host} {path}: no {k}");
        }
        assert_eq!(h[header::CACHE_CONTROL], "no-store");
    }
}
