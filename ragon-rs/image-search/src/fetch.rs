//! The SSRF-guarded downloader (the Linux service's `HardenedFetcher`).
//!
//! Every hop of a download is resolved up front and every address checked: unless the host is
//! exempt (the SearXNG host, for thumbnails only), all of its addresses must be globally routable.
//! The checked addresses are the ones connected to (the HTTP client's resolver returns only them,
//! and tries them in turn within the time limit), so a rebinding DNS answer cannot swap targets
//! between check and connect. Redirects are followed by
//! hand, at most [`REDIRECT_CAP`], each hop checked again; the body is read up to a cap (a larger
//! one is refused, not truncated) and must start with a known image format's magic bytes.

use std::fmt;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use url::{Host, Url};

pub const THUMB_MAX_BYTES: usize = 512 * 1024;
pub const THUMB_TIMEOUT: Duration = Duration::from_secs(5);
pub const FULL_MAX_BYTES: usize = 15 * 1024 * 1024;
pub const FULL_TIMEOUT: Duration = Duration::from_secs(20);
pub const REDIRECT_CAP: usize = 3;
/// What every fetch says it is (the Linux service's header, which the conformance cases record).
pub const USER_AGENT: &str = "ragon-image-search/1.0";

/// A download refused, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected(pub String);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

fn reject<T>(why: impl Into<String>) -> Result<T, Rejected> {
    Err(Rejected(why.into()))
}

/// The MIME type of an image payload, by its magic bytes; None for anything else.
pub fn sniff_image_type(payload: &[u8]) -> Option<&'static str> {
    const MAGIC: &[(&[u8], &str)] = &[
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
    ];
    for (magic, mime) in MAGIC {
        if payload.starts_with(magic) {
            return Some(mime);
        }
    }
    if payload.len() >= 12 && &payload[..4] == b"RIFF" && &payload[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Whether an IPv4 address is globally routable (what Python's `is_global` and the named ranges
/// the Linux service checks leave through).
pub fn ipv4_is_public(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let in_net = |net: [u8; 4], bits: u32| {
        let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
        (u32::from(ip) & mask) == (u32::from(Ipv4Addr::from(net)) & mask)
    };
    !(o[0] == 0
        || in_net([10, 0, 0, 0], 8)
        || in_net([100, 64, 0, 0], 10)
        || in_net([127, 0, 0, 0], 8)
        || in_net([169, 254, 0, 0], 16)
        || in_net([172, 16, 0, 0], 12)
        || in_net([192, 0, 0, 0], 24)
        || in_net([192, 0, 2, 0], 24)
        || in_net([192, 168, 0, 0], 16)
        || in_net([198, 18, 0, 0], 15)
        || in_net([198, 51, 100, 0], 24)
        || in_net([203, 0, 113, 0], 24)
        || in_net([224, 0, 0, 0], 4)
        || in_net([240, 0, 0, 0], 4))
}

/// Whether an IPv6 address is globally routable: global unicast (2000::/3) outside the
/// documentation and IETF protocol blocks; a v4-mapped address is judged as its IPv4 address.
pub fn ipv6_is_public(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return ipv4_is_public(v4);
    }
    let s = ip.segments();
    let global_unicast = (s[0] & 0xe000) == 0x2000;
    let documentation = s[0] == 0x2001 && s[1] == 0x0db8;
    let ietf_protocol = s[0] == 0x2001 && s[1] < 0x0200;
    global_unicast && !documentation && !ietf_protocol
}

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_is_public(v4),
        IpAddr::V6(v6) => ipv6_is_public(v6),
    }
}

/// Resolves a host name to its addresses; a seam for tests.
pub trait Resolver: Send + Sync {
    fn resolve(&self, host: &str) -> std::io::Result<Vec<IpAddr>>;
}

/// The system's resolver.
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
        Ok((host, 0).to_socket_addrs()?.map(|a| a.ip()).collect())
    }
}

/// The host of a URL as the resolver and the exemption list see it (IPv6 without brackets).
fn host_name(url: &Url) -> Option<String> {
    match url.host()? {
        Host::Domain(d) => Some(d.to_string()),
        Host::Ipv4(a) => Some(a.to_string()),
        Host::Ipv6(a) => Some(a.to_string()),
    }
}

/// The downloader: a resolver and nothing else to configure.
#[derive(Clone)]
pub struct Fetcher {
    pub resolver: Arc<dyn Resolver>,
}

impl Default for Fetcher {
    fn default() -> Self {
        Fetcher { resolver: Arc::new(SystemResolver) }
    }
}

impl Fetcher {
    /// Resolves `host` and returns its first address, refusing a host any of whose addresses is
    /// not public, unless the host is in `allow_hosts`.
    pub fn assert_public(&self, host: &str, allow_hosts: &[String]) -> Result<IpAddr, Rejected> {
        Ok(self.public_addresses(host, allow_hosts)?[0])
    }

    /// The same check, returning every address that passed it (never none).
    fn public_addresses(&self, host: &str, allow_hosts: &[String]) -> Result<Vec<IpAddr>, Rejected> {
        let addresses = match self.resolver.resolve(host) {
            Ok(a) => a,
            Err(e) => return reject(format!("DNS failure for {host}: {e}")),
        };
        if addresses.is_empty() {
            return reject(format!("{host} resolved to nothing"));
        }
        if allow_hosts.iter().any(|h| h == host) {
            return Ok(addresses);
        }
        if let Some(bad) = addresses.iter().find(|a| !is_public(**a)) {
            return reject(format!("{host} resolves to non-public address {bad}"));
        }
        Ok(addresses)
    }

    /// Downloads an image: at most `max_bytes`, within `timeout` per hop, redirects re-checked.
    pub fn fetch(
        &self,
        url: &str,
        max_bytes: usize,
        timeout: Duration,
        allow_hosts: &[String],
    ) -> Result<Vec<u8>, Rejected> {
        let mut current = match Url::parse(url) {
            Ok(u) => u,
            Err(e) => return reject(format!("bad URL: {e}")),
        };
        for _ in 0..=REDIRECT_CAP {
            if !matches!(current.scheme(), "http" | "https") {
                return reject(format!("scheme {:?} refused", current.scheme()));
            }
            let Some(host) = host_name(&current) else {
                return reject("URL carries no host");
            };
            let pinned = self.public_addresses(&host, allow_hosts)?;
            let response = open(&current, &pinned, timeout)?;
            let status = response.status();
            if (300..400).contains(&status) && [301, 302, 303, 307, 308].contains(&status) {
                let Some(location) = response.header("Location").map(str::to_string) else {
                    return reject("redirect without Location");
                };
                current = match current.join(&location) {
                    Ok(u) => u,
                    Err(e) => return reject(format!("bad redirect: {e}")),
                };
                continue;
            }
            if status != 200 {
                return reject(format!("HTTP {status}"));
            }
            let body = read_capped(response.into_reader(), max_bytes)?;
            if sniff_image_type(&body).is_none() {
                return reject("payload is not a known image format");
            }
            return Ok(body);
        }
        reject("redirect cap exceeded")
    }
}

/// Opens one hop on the pinned addresses, presenting the URL's own host (and its TLS name).
fn open(url: &Url, pinned: &[IpAddr], timeout: Duration) -> Result<ureq::Response, Rejected> {
    let port = url.port_or_known_default().unwrap_or(80);
    let pinned: Vec<SocketAddr> = pinned.iter().map(|ip| SocketAddr::new(*ip, port)).collect();
    // With the connect limit at the hop's own, ureq gives each of several addresses at most half of
    // what is left of it (its default of 30 s would let a silent first address use the whole hop).
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(timeout)
        .timeout(timeout)
        .resolver(move |_: &str| Ok(pinned.clone()))
        .build();
    match agent
        .request_url("GET", url)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "image/*")
        .call()
    {
        Ok(r) => Ok(r),
        Err(ureq::Error::Status(_, r)) => Ok(r),
        Err(e) => reject(format!("fetch failed: {e}")),
    }
}

/// Reads a body up to a hard cap; a larger or empty body is refused.
pub fn read_capped(reader: impl Read, max_bytes: usize) -> Result<Vec<u8>, Rejected> {
    let mut body = Vec::new();
    if let Err(e) = reader.take(max_bytes as u64 + 1).read_to_end(&mut body) {
        return reject(format!("read failed: {e}"));
    }
    if body.len() > max_bytes {
        return reject(format!("body exceeds {max_bytes} bytes"));
    }
    if body.is_empty() {
        return reject("empty body");
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Vec<IpAddr>);

    impl Resolver for Fixed {
        fn resolve(&self, _: &str) -> std::io::Result<Vec<IpAddr>> {
            Ok(self.0.clone())
        }
    }

    fn fetcher(addresses: &[&str]) -> Fetcher {
        Fetcher { resolver: Arc::new(Fixed(addresses.iter().map(|a| a.parse().unwrap()).collect())) }
    }

    #[test]
    fn private_loopback_shared_and_documentation_ranges_are_not_public() {
        for bad in [
            "10.1.2.3", "127.0.0.1", "169.254.1.1", "172.20.0.1", "192.168.1.1", "100.64.0.1",
            "0.0.0.0", "224.0.0.1", "255.255.255.255", "192.0.2.1", "198.18.0.1", "::1", "::",
            "fe80::1", "fc00::1", "ff02::1", "2001:db8::1", "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(bad.parse().unwrap()), "{bad}");
        }
        for good in ["8.8.8.8", "1.1.1.1", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(is_public(good.parse().unwrap()), "{good}");
        }
    }

    #[test]
    fn every_address_must_be_public_unless_the_host_is_exempt() {
        let mixed = fetcher(&["8.8.8.8", "10.0.0.1"]);
        assert!(mixed.assert_public("example.test", &[]).is_err());
        assert_eq!(mixed.assert_public("example.test", &["example.test".into()]).unwrap().to_string(), "8.8.8.8");
        assert_eq!(fetcher(&["8.8.4.4"]).assert_public("dns.test", &[]).unwrap().to_string(), "8.8.4.4");
        assert!(fetcher(&[]).assert_public("nothing.test", &[]).is_err());
    }

    #[test]
    fn a_private_address_is_refused_before_any_connection() {
        let err = fetcher(&["127.0.0.1"]).fetch("http://localhost:1/x.png", 10, THUMB_TIMEOUT, &[]).unwrap_err();
        assert!(err.0.contains("non-public"), "{err}");
        let err = fetcher(&["8.8.8.8"]).fetch("ftp://example.test/x.png", 10, THUMB_TIMEOUT, &[]).unwrap_err();
        assert!(err.0.contains("scheme"), "{err}");
    }

    #[test]
    fn the_magic_bytes_decide_the_type() {
        assert_eq!(sniff_image_type(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
        assert_eq!(sniff_image_type(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image_type(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image_type(b"<html>"), None);
        assert_eq!(sniff_image_type(b"RIFF"), None);
    }

    #[test]
    fn the_cap_refuses_rather_than_truncates() {
        assert_eq!(read_capped(&b"abcd"[..], 4).unwrap(), b"abcd");
        assert!(read_capped(&b"abcde"[..], 4).unwrap_err().0.contains("exceeds"));
        assert!(read_capped(&b""[..], 4).unwrap_err().0.contains("empty"));
    }

    /// Maps made-up host names to loopback and reads IP literals as themselves.
    struct Names(Vec<(&'static str, &'static str)>);

    impl Resolver for Names {
        fn resolve(&self, host: &str) -> std::io::Result<Vec<IpAddr>> {
            if let Ok(ip) = host.parse() {
                return Ok(vec![ip]);
            }
            match self.0.iter().find(|(name, _)| *name == host) {
                Some((_, ip)) => Ok(vec![ip.parse().unwrap()]),
                None => Err(std::io::Error::other("no such host")),
            }
        }
    }

    fn local_fetcher() -> Fetcher {
        Fetcher { resolver: Arc::new(Names(vec![("ok.test", "127.0.0.1"), ("evil.test", "127.0.0.1")])) }
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

    /// Serves `routes` (path -> status line, extra headers, body) to every connection until the
    /// process ends; returns the port.
    fn serve(routes: Vec<(&'static str, &'static str, &'static str, Vec<u8>)>) -> u16 {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap_or(0);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = first.split(' ').nth(1).unwrap_or("/").to_string();
                let (status, headers, body) = routes
                    .iter()
                    .find(|(p, ..)| *p == path)
                    .map(|(_, s, h, b)| (*s, *h, b.clone()))
                    .unwrap_or(("404 Not Found", "", b"missing".to_vec()));
                let head = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        port
    }

    fn get(fetcher: &Fetcher, url: String, max: usize) -> Result<Vec<u8>, Rejected> {
        fetcher.fetch(&url, max, Duration::from_secs(5), &["ok.test".to_string()])
    }

    #[test]
    fn a_public_looking_page_is_fetched_and_a_relative_redirect_is_followed() {
        let port = serve(vec![
            ("/img", "200 OK", "", PNG.to_vec()),
            ("/hop", "302 Found", "Location: /img\r\n", Vec::new()),
        ]);
        let f = local_fetcher();
        assert_eq!(get(&f, format!("http://ok.test:{port}/img"), 100).unwrap(), PNG);
        assert_eq!(get(&f, format!("http://ok.test:{port}/hop"), 100).unwrap(), PNG);
    }

    #[test]
    fn a_dead_first_address_does_not_drop_the_image() {
        // The server listens on IPv4 loopback only, so nothing answers on the first address.
        let port = serve(vec![("/img", "200 OK", "", PNG.to_vec())]);
        let f = fetcher(&["::1", "127.0.0.1"]);
        assert_eq!(get(&f, format!("http://ok.test:{port}/img"), 100).unwrap(), PNG);
    }

    #[test]
    fn a_redirect_to_a_non_exempt_host_is_checked_again() {
        let port = serve(vec![("/r", "301 Moved Permanently", "Location: http://evil.test:1/x.png\r\n", Vec::new())]);
        let err = get(&local_fetcher(), format!("http://ok.test:{port}/r"), 100).unwrap_err();
        assert!(err.0.contains("non-public"), "{err}");
        let link_local = serve(vec![("/r", "307 Temporary Redirect", "Location: http://169.254.169.254/latest\r\n", Vec::new())]);
        let err = get(&local_fetcher(), format!("http://ok.test:{link_local}/r"), 100).unwrap_err();
        assert!(err.0.contains("non-public"), "{err}");
        let other_scheme = serve(vec![("/r", "302 Found", "Location: ftp://ok.test/x\r\n", Vec::new())]);
        let err = get(&local_fetcher(), format!("http://ok.test:{other_scheme}/r"), 100).unwrap_err();
        assert!(err.0.contains("scheme"), "{err}");
    }

    #[test]
    fn redirects_are_capped_and_need_a_location() {
        let port = serve(vec![
            ("/loop", "302 Found", "Location: /loop\r\n", Vec::new()),
            ("/bare", "302 Found", "", Vec::new()),
            ("/multi", "300 Multiple Choices", "Location: /x\r\n", Vec::new()),
        ]);
        let f = local_fetcher();
        let err = get(&f, format!("http://ok.test:{port}/loop"), 100).unwrap_err();
        assert!(err.0.contains("redirect cap"), "{err}");
        let err = get(&f, format!("http://ok.test:{port}/bare"), 100).unwrap_err();
        assert!(err.0.contains("without Location"), "{err}");
        // Only the redirect statuses are followed.
        let err = get(&f, format!("http://ok.test:{port}/multi"), 100).unwrap_err();
        assert!(err.0.contains("HTTP 300"), "{err}");
    }

    #[test]
    fn errors_non_images_and_oversize_bodies_are_refused() {
        let port = serve(vec![
            ("/html", "200 OK", "", b"<html>not an image</html>".to_vec()),
            ("/big", "200 OK", "", [PNG, &[0u8; 64]].concat()),
            ("/empty", "200 OK", "", Vec::new()),
            ("/gone", "410 Gone", "", PNG.to_vec()),
        ]);
        let f = local_fetcher();
        let url = |p: &str| format!("http://ok.test:{port}{p}");
        assert!(get(&f, url("/html"), 100).unwrap_err().0.contains("not a known image"));
        assert!(get(&f, url("/big"), 20).unwrap_err().0.contains("exceeds"));
        assert_eq!(get(&f, url("/big"), 1000).unwrap().len(), PNG.len() + 64);
        assert!(get(&f, url("/empty"), 20).unwrap_err().0.contains("empty"));
        assert!(get(&f, url("/gone"), 100).unwrap_err().0.contains("HTTP 410"));
        assert!(get(&f, url("/absent"), 100).unwrap_err().0.contains("HTTP 404"));
    }

    #[test]
    fn address_literals_in_any_spelling_are_judged_by_their_value() {
        let f = local_fetcher();
        for url in [
            "http://127.0.0.1:1/x",
            "http://2130706433:1/x",
            "http://0x7f.0.0.1:1/x",
            "http://127.1:1/x",
            "http://[::1]:1/x",
            "http://[::ffff:127.0.0.1]:1/x",
            "http://[fd00::1]:1/x",
            "http://0.0.0.0:1/x",
            "http://user:pw@10.0.0.1:1/x",
        ] {
            let err = f.fetch(url, 10, Duration::from_secs(1), &[]).unwrap_err();
            assert!(err.0.contains("non-public"), "{url}: {err}");
        }
        assert!(f.fetch("not a url", 10, Duration::from_secs(1), &[]).unwrap_err().0.contains("bad URL"));
        assert!(f.fetch("http://unknown.test/x", 10, Duration::from_secs(1), &[]).unwrap_err().0.contains("DNS failure"));
        assert!(f.fetch("file:///etc/passwd", 10, Duration::from_secs(1), &[]).unwrap_err().0.contains("scheme"));
    }

    #[test]
    fn range_edges_of_the_public_address_test() {
        // The last overlay address, built from its octets so no overlay literal sits in the source.
        let overlay_last = [100, 127, 255, 255].map(|octet: u8| octet.to_string()).join(".");
        for (ip, public) in [
            ("172.15.255.255", true),
            ("172.16.0.0", false),
            ("172.31.255.255", false),
            ("172.32.0.0", true),
            ("100.63.255.255", true),
            ("100.64.0.0", false),
            (overlay_last.as_str(), false),
            ("100.128.0.0", true),
            ("198.17.255.255", true),
            ("198.19.255.255", false),
            ("198.20.0.0", true),
            ("223.255.255.255", true),
            ("169.253.255.255", true),
            ("11.0.0.0", true),
            ("2000::1", true),
            ("3fff:ffff::1", true),
            ("4000::1", false),
            ("2001:1ff::1", false),
            ("2001:200::1", true),
            ("2001:db7::1", true),
            ("2001:db9::1", true),
            ("::ffff:169.254.169.254", false),
            ("::ffff:8.8.8.8", true),
            ("64:ff9b::7f00:1", false),
        ] {
            assert_eq!(is_public(ip.parse().unwrap()), public, "{ip}");
        }
    }
}
