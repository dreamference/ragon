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
];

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
    if RESERVED.contains(&name) || RESERVED.contains(&squashed.as_str()) {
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
        || o[0] >= 240)
}

fn public_v6(a: Ipv6Addr) -> bool {
    if let Some(v4) = a.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let s = a.segments();
    // Transition forms carry an IPv4 address in their bits: it must be public too.
    let embedded = |hi: u16, lo: u16| public_v4(Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8));
    if s[..6] == [0, 0, 0, 0, 0, 0] && !a.is_unspecified() && !a.is_loopback() && !embedded(s[6], s[7]) {
        return false; // IPv4-compatible
    }
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] && !embedded(s[6], s[7]) {
        return false; // NAT64
    }
    if s[0] == 0x2002 && !embedded(s[1], s[2]) {
        return false; // 6to4
    }
    !(a.is_loopback()
        || (s[0] & 0xffc0) == 0xfec0 // site local
        || a.is_unspecified()
        || a.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00 // unique local
        || (s[0] & 0xffc0) == 0xfe80) // link local
}
