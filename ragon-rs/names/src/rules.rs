//! What a name and an address may be (PW-17), and the reserved list.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const MIN_NAME: usize = 3;
pub const MAX_NAME: usize = 32;

/// The project's own names, common brand and service words, and the names a DNS zone or a mail
/// setup treats specially. A name is refused when it, or it with its hyphens removed, is listed
/// (so `g-i-t-h-u-b` does not slip past `github`).
pub const RESERVED: &[&str] = &[
    // The project's own names.
    "ragon", "dreamference", "dream", "ference", "ragon-admin", "ragonweb", "ragonchat",
    "remote", "relay", "tunnel", "node", "nodes", "gate", "gateway", "hub", "fleet", "primary",
    "secondary", "update", "updates", "release", "releases", "download", "downloads", "docs",
    "status", "support", "security", "abuse", "legal", "privacy", "terms", "billing", "pricing",
    // Infrastructure and mail.
    "www", "web", "api", "app", "apps", "admin", "root", "ns", "ns1", "ns2", "ns3", "dns", "mail",
    "smtp", "imap", "pop", "pop3", "mx", "email", "webmail", "ftp", "sftp", "ssh", "vpn", "cdn",
    "static", "assets", "img", "images", "autoconfig", "autodiscover", "localhost", "local",
    "internal", "intranet", "test", "testing", "staging", "dev", "prod", "demo", "example",
    "acme", "wpad", "proxy", "cache", "git", "svn", "login", "signin", "signup", "register",
    "account", "accounts", "auth", "oauth", "sso", "id", "secure", "ssl", "tls", "cert", "pki",
    "payment", "payments", "pay", "shop", "store", "blog", "news", "help", "info", "contact",
    // Common brand and service words.
    "google", "gmail", "youtube", "android", "chrome", "microsoft", "windows", "office", "outlook",
    "azure", "apple", "icloud", "iphone", "amazon", "aws", "facebook", "meta", "instagram",
    "whatsapp", "twitter", "x", "tiktok", "linkedin", "github", "gitlab", "bitbucket", "openai",
    "anthropic", "claude", "chatgpt", "gemini", "mistral", "nvidia", "amd", "intel", "cloudflare",
    "letsencrypt", "mozilla", "firefox", "paypal", "stripe", "bank", "netflix", "spotify", "slack",
    "discord", "telegram", "signal", "matrix", "zoom", "dropbox", "docker", "kubernetes", "ubuntu",
    "debian", "linux", "huggingface",
    // Mail-authentication, hosting-panel and monitoring labels.
    "mta-sts", "dkim", "dmarc", "domainkey", "bimi", "webdisk", "cpanel", "registry", "vault",
    "metrics", "grafana",
];

/// Infrastructure words that stay reserved with a number after them (`ns0`, `www2`, `mail1`).
const NUMBERED: &[&str] = &["ns", "www", "web", "mail", "smtp", "imap", "pop", "mx", "dns", "ftp", "vpn", "api", "cdn", "node", "relay"];

/// The project's own names are never a part of a claimable name (`ragon-login`, `my-ragon`).
const BRAND: &[&str] = &["ragon", "dreamference"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    Length,
    Charset,
    Hyphen,
    Reserved,
}

impl NameError {
    pub fn message(self) -> &'static str {
        match self {
            NameError::Length => "a name is 3 to 32 characters",
            NameError::Charset => "a name has lowercase letters, digits and hyphens only",
            NameError::Hyphen => {
                "a name does not start or end with a hyphen, has no double hyphen, and does not look like an internationalised name"
            }
            NameError::Reserved => "that name is reserved",
        }
    }
}

/// Checks the shape and the reserved list. Uppercase is refused, not folded: the service stores
/// exactly what it was sent, and the node client lowercases what the user typed.
pub fn check_name(name: &str) -> Result<(), NameError> {
    if !(MIN_NAME..=MAX_NAME).contains(&name.len()) {
        return Err(NameError::Length);
    }
    if !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err(NameError::Charset);
    }
    if name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(NameError::Hyphen);
    }
    let squashed: String = name.chars().filter(|c| *c != '-').collect();
    let stem = squashed.trim_end_matches(|c: char| c.is_ascii_digit());
    if RESERVED.contains(&name)
        || RESERVED.contains(&squashed.as_str())
        || BRAND.iter().any(|b| squashed.contains(b))
        || (stem.len() < squashed.len() && NUMBERED.contains(&stem))
    {
        return Err(NameError::Reserved);
    }
    Ok(())
}

/// The address a name resolves to must be one a visitor on the internet can reach: a private,
/// loopback, link-local, CGNAT, multicast, unspecified or unique-local address is refused, so the
/// project's DNS never answers a rebinding target.
pub fn check_address(text: &str) -> Result<IpAddr, &'static str> {
    let ip: IpAddr = text.parse().map_err(|_| "the address is not an IP address")?;
    let ok = match ip {
        IpAddr::V4(a) => public_v4(a),
        IpAddr::V6(a) => public_v6(a),
    };
    if ok { Ok(ip) } else { Err("the address is not a public internet address") }
}

fn public_v4(a: Ipv4Addr) -> bool {
    let o = a.octets();
    !(a.is_private()
        || a.is_loopback()
        || a.is_link_local()
        || a.is_unspecified()
        || a.is_broadcast()
        || a.is_multicast()
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // 100.64.0.0/10
        || o[0] == 0
        || o[0] >= 240
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol
        || (o[0] == 198 && (o[1] & 0xfe) == 18)) // 198.18.0.0/15 benchmarking
}

fn public_v6(a: Ipv6Addr) -> bool {
    if let Some(v4) = a.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = a.segments();
    // Global unicast only (2000::/3): everything else (v4-compatible, NAT64, SIIT, site-local,
    // discard, unique-local, link-local, loopback, multicast) is refused outright.
    if (s[0] & 0xe000) != 0x2000 {
        return false;
    }
    if s[0] == 0x2001 && ((s[1] & 0xfe00) == 0 || s[1] == 0x0db8) {
        return false; // 2001::/23 IETF protocol (Teredo, ORCHID, ...), 2001:db8::/32 documentation
    }
    if s[0] == 0x3fff && (s[1] & 0xf000) == 0 {
        return false; // 3fff::/20 documentation
    }
    if s[0] == 0x2002 {
        // 6to4 carries an IPv4 address: it must be a public one.
        let v4 = Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8);
        return public_v4(v4);
    }
    true
}
