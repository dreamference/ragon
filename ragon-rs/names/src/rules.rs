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
    "mtasts", "dkim", "dmarc", "domainkey", "bimi", "webdisk", "cpanel", "registry", "vault",
    "metrics", "grafana",
];

/// Infrastructure words that stay reserved with a number after them (`ns0`, `www2`, `mail1`).
const NUMBERED: &[&str] = &[
    "ns", "www", "web", "mail", "smtp", "imap", "pop", "mx", "dns", "ftp", "vpn", "api", "cdn",
    "node", "relay",
];

/// Ordinary words that contain `ragon`: each stays free as a whole hyphen part, also with digits after
/// it. Anywhere else `ragon` is reserved (`my-ragon`, `getragon`), and so is `dreamference`.
const ORDINARY: &[&str] = &[
    "dragon", "dragons", "dragonfly", "dragonflies", "dragonfruit", "dragonfruits", "paragon",
    "paragons", "tarragon", "tarragons", "snapdragon", "snapdragons",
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
    let stem = squashed.trim_end_matches(|c: char| c.is_ascii_digit());
    // Ordinary words drop out; what is left is joined again, so hyphens cannot split the name.
    let rest: String = name
        .split('-')
        .map(|part| {
            let word = part.trim_end_matches(|c: char| c.is_ascii_digit());
            if ORDINARY.contains(&word) { "." } else { part }
        })
        .collect();
    if RESERVED.contains(&name)
        || RESERVED.contains(&squashed.as_str())
        || rest.contains("ragon")
        || squashed.contains("dreamference")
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
        || a.is_documentation()
        || (o[0] == 192 && o[1] == 88 && o[2] == 99)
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
    // Restrict AAAA targets to global unicast, minus protocol and documentation blocks.
    if s[0] & 0xe000 != 0x2000
        || (s[0] == 0x2001 && (s[1] & 0xfe00 == 0 || s[1] == 0x0db8))
        || (s[0] == 0x3fff && s[1] & 0xf000 == 0)
    {
        return false;
    }
    // A 6to4 target must also carry a public IPv4 address.
    if s[0] == 0x2002 {
        let [a, b] = s[1].to_be_bytes();
        let [c, d] = s[2].to_be_bytes();
        return public_v4(Ipv4Addr::new(a, b, c, d));
    }
    true
}

#[cfg(test)]
#[path = "../tests/fixtures/public_targets.rs"]
mod public_targets;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_three_to_thirty_two_lowercase_characters() {
        assert_eq!(check_name("ab"), Err(NameError::Length));
        assert_eq!(check_name(&"a".repeat(33)), Err(NameError::Length));
        assert_eq!(check_name("abc"), Ok(()));
        assert_eq!(check_name(&"a".repeat(32)), Ok(()));
        assert_eq!(check_name("Alpha"), Err(NameError::Charset));
        assert_eq!(check_name("al_pha"), Err(NameError::Charset));
        assert_eq!(check_name("alphé"), Err(NameError::Charset));
        assert_eq!(check_name("al.pha"), Err(NameError::Charset));
    }

    #[test]
    fn hyphens_and_punycode_lookalikes_are_refused() {
        assert_eq!(check_name("-alpha"), Err(NameError::Hyphen));
        assert_eq!(check_name("alpha-"), Err(NameError::Hyphen));
        assert_eq!(check_name("al--pha"), Err(NameError::Hyphen));
        assert_eq!(check_name("xn--abc"), Err(NameError::Hyphen));
        assert_eq!(check_name("al-pha-1"), Ok(()));
    }

    #[test]
    fn a_reserved_name_is_refused_with_or_without_hyphens() {
        assert_eq!(check_name("github"), Err(NameError::Reserved));
        assert_eq!(check_name("g-i-t-h-u-b"), Err(NameError::Reserved));
        assert_eq!(check_name("ragon-admin"), Err(NameError::Reserved));
        assert_eq!(check_name("ns1"), Err(NameError::Reserved));
        assert_eq!(check_name("github1"), Ok(()));
    }

    #[test]
    fn infrastructure_and_project_name_variants_are_reserved() {
        for name in ["mta-sts", "d-m-a-r-c", "webdisk", "grafana", "ns-42", "mail7", "my-ra-gon"] {
            assert_eq!(check_name(name), Err(NameError::Reserved), "{name}");
        }
        for name in ["my-mail7", "garden-42"] {
            assert_eq!(check_name(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn ordinary_words_are_available_and_mail_policy_names_are_reserved() {
        for name in ["dragon", "paragon", "snapdragon", "tarragon"] {
            assert_eq!(check_name(name), Ok(()), "{name}");
        }
        for name in ["mtasts", "mt-a-sts", "my-ra-gon", "ragonupdate"] {
            assert_eq!(check_name(name), Err(NameError::Reserved), "{name}");
        }
    }

    #[test]
    fn documentation_and_relay_prefixes_are_unavailable() {
        for network in [[192, 0, 2], [198, 51, 100], [203, 0, 113], [192, 88, 99]] {
            let [a, b, c] = network;
            for host in [0, 1, 255] {
                let address = Ipv4Addr::new(a, b, c, host);
                assert!(check_address(&address.to_string()).is_err());
                assert!(check_address(&address.to_ipv6_mapped().to_string()).is_err());
            }
        }
    }

    #[test]
    fn ipv4_protocol_and_benchmark_blocks_are_refused() {
        for octets in [[192, 0, 0, 9], [198, 18, 0, 0], [198, 19, 255, 255]] {
            let ip = Ipv4Addr::from(octets);
            assert!(check_address(&ip.to_string()).is_err());
            assert!(check_address(&ip.to_ipv6_mapped().to_string()).is_err());
        }
        for octets in [[192, 0, 1, 0], [198, 17, 255, 255], [198, 20, 0, 0]] {
            let ip = Ipv4Addr::from(octets);
            assert_eq!(check_address(&ip.to_string()), Ok(IpAddr::V4(ip)));
        }
    }

    #[test]
    fn ipv6_special_use_prefixes_are_refused() {
        for (prefix, next) in [(0x2001, 0x01ff), (0x2001, 0x0db8), (0x3fff, 0x0fff), (0x4000, 0)] {
            let ip = Ipv6Addr::new(prefix, next, 0, 0, 0, 0, 0, 1);
            assert!(check_address(&ip.to_string()).is_err(), "{ip}");
        }
        for (prefix, next) in [(0x2001, 0x0200), (0x2001, 0x0db9), (0x3fff, 0x1000)] {
            let ip = Ipv6Addr::new(prefix, next, 0, 0, 0, 0, 0, 1);
            assert_eq!(check_address(&ip.to_string()), Ok(IpAddr::V6(ip)));
        }
    }

    #[test]
    fn every_reserved_word_is_lowercase_hyphen_free_of_doubles_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for w in RESERVED {
            assert!(seen.insert(*w), "{w} is listed twice");
            assert!(w.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'), "{w}");
            assert!(!w.contains("--") && !w.starts_with('-') && !w.ends_with('-'), "{w}");
        }
    }

    #[test]
    fn only_public_addresses_are_accepted() {
        use super::public_targets::TARGETS;
        for ok in TARGETS {
            assert!(check_address(ok).is_ok(), "{ok}");
        }
        for bad in [
            "10.0.0.1", "172.16.0.1", "192.168.1.1", "127.0.0.1", "169.254.1.1", "0.0.0.0", "0.1.2.3",
            "100.64.0.1", concat!("100.127.", "255.255"), "224.0.0.1", "240.0.0.1", "255.255.255.255",
            "::1", "::", "ff02::1", "fc00::1", "fd12::1", "fe80::1", "::ffff:10.0.0.1",
            "::ffff:127.0.0.1", "::ffff:100.64.0.1",
        ] {
            assert!(check_address(bad).is_err(), "{bad}");
        }
        assert!(check_address("::ffff:8.8.8.8").is_ok());
        assert_eq!(check_address("example.com"), Err("the address is not an IP address"));
        assert!(check_address("8.8.8.8 ").is_err());
        assert!(check_address("").is_err());
    }
}
