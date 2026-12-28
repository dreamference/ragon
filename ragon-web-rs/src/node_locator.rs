//! Where the Ragon node is (specs/DREAMFERENCE_RAGON_NODE.md §6.1, §6.2).
//!
//! A machine is either a node (it has `~/.config/dreamference/node-id`, written the first time it
//! loads a model) or a client. A node's programs talk to its own services on loopback. A client's
//! programs read `$CODEX_HOME/node.json`, which the launcher writes after finding a node on the
//! network, so only the launcher ever browses and everything else works inside a sandbox.
//!
//! A client enrolled for remote access (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §5) also
//! remembers the node's overlay name, `remote`: a name, never an address. A program that finds the
//! node's LAN address silent uses that name instead, if NetBird's client reports its management
//! connected: with the overlay down the name is never handed to the system's resolver. NetBird's
//! peer list ([`node_peers`]) never chooses a node: a peer picks its own label, so the launcher
//! only names the candidates it lists and adopts one on the user's explicit `ragon node use`.
//!
//! Standard library only: this file is compiled into the launcher and the web commands.
//!
//! It also reads whether this machine's Wi-Fi saves power ([`wifi_power_save_hint`]), which loses
//! the multicast a browse depends on. Only the launcher calls that, after a browse found nothing;
//! the rest of this file runs nothing.

use std::io::Read;
use std::io::Write;
use std::net::TcpStream;
use std::net::ToSocketAddrs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

/// The DNS-SD service type a node is advertised under.
pub const SERVICE_TYPE: &str = "_ragon-node._tcp.local.";

/// The version of the advertised contract this code understands. A node advertising a higher
/// `proto` is refused.
pub const PROTO: u32 = 1;

/// The file under `$CODEX_HOME` that remembers the node.
pub const NODE_FILE: &str = "node.json";

/// The model server's port when an address is given without one.
pub const DEFAULT_MODEL_PORT: u16 = 8000;

/// The port of the cluster's own address, the primary's door. It speaks TLS only.
pub const DOOR_PORT: u16 = 443;

/// The prefix of a node's peer name in the overlay: `ragon-<node id>`.
pub const OVERLAY_PREFIX: &str = "ragon-";

/// The peer-name prefixes of nodes that enrolled before the product's last rename
/// (`mightling-<node id>`). Such a node keeps its peer name, and its clients accept it: renaming
/// the peer would cut off every client until it learnt the new name. The name still reaches a
/// client only from the join bundle or the node's LAN advert, never from the overlay's peer list.
pub const LEGACY_OVERLAY_PREFIXES: [&str; 1] = ["mightling-"];

/// Every prefix a node's peer name may carry, the current one first.
fn overlay_prefixes() -> impl Iterator<Item = &'static str> {
    std::iter::once(OVERLAY_PREFIX).chain(LEGACY_OVERLAY_PREFIXES)
}

/// How long the LAN address may take to accept a connection before the overlay name is tried.
const LAN_PROBE: Duration = Duration::from_millis(300);

/// A node as a client remembers it.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Node {
    /// The node's stable id. Empty for a node set by address that never answered a browse.
    pub node: String,
    pub name: String,
    /// An IP address, or a host name the user gave to `ragon node use`.
    pub address: String,
    pub model_port: u16,
    pub web_port: Option<u16>,
    pub search_port: Option<u16>,
    pub version: String,
    pub last_seen: String,
    /// The node's overlay name (`ragon-<id>.<domain>`), learnt from its advert or at
    /// enrolment; empty without remote access.
    pub remote: String,
    /// Management DNS name from the owner's join bundle; empty on older clients.
    pub remote_management: String,
}

impl Node {
    /// The model server's base URL, without `/v1`.
    pub fn model_url(&self) -> String {
        format!("http://{}:{}", url_host(&self.address), self.model_port)
    }

    /// SearXNG's base URL, when the node shares it.
    pub fn search_url(&self) -> Option<String> {
        self.search_port
            .map(|port| format!("http://{}:{port}", url_host(&self.address)))
    }

    /// The web UI's base URL, when the node shares it.
    pub fn web_url(&self) -> Option<String> {
        self.web_port
            .map(|port| format!("http://{}:{port}", url_host(&self.address)))
    }

    /// The file's text: one flat JSON object, written whole.
    pub fn render(&self) -> String {
        let mut fields = vec![
            format!("  \"node\": {}", quote(&self.node)),
            format!("  \"name\": {}", quote(&self.name)),
            format!("  \"address\": {}", quote(&self.address)),
            format!("  \"model_port\": {}", self.model_port),
        ];
        if let Some(port) = self.web_port {
            fields.push(format!("  \"web_port\": {port}"));
        }
        if let Some(port) = self.search_port {
            fields.push(format!("  \"search_port\": {port}"));
        }
        fields.push(format!("  \"version\": {}", quote(&self.version)));
        fields.push(format!("  \"last_seen\": {}", quote(&self.last_seen)));
        if !self.remote.is_empty() {
            fields.push(format!("  \"remote\": {}", quote(&self.remote)));
        }
        if !self.remote_management.is_empty() {
            fields.push(format!(
                "  \"remote_management\": {}",
                quote(&self.remote_management)
            ));
        }
        format!("{{\n{}\n}}\n", fields.join(",\n"))
    }

    /// [`Node::render`] on one line, for an environment variable ([`SESSION_ENV`]). A value's
    /// line break is escaped by `quote`, so joining the lines changes nothing but the layout.
    pub fn render_line(&self) -> String {
        self.render().lines().map(str::trim).collect()
    }

    /// Reads the file's text. `None` unless it is an object with an address.
    pub fn parse(text: &str) -> Option<Node> {
        let fields = flat_object(text)?;
        // A key given twice has its last value, as in every JSON parser that keeps one.
        let get = |key: &str| {
            fields
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        let port = |key: &str| {
            get(key)
                .and_then(|value| value.parse::<u16>().ok())
                .filter(|port| *port != 0)
        };
        let address = get("address")?.trim().to_string();
        if address.is_empty() {
            return None;
        }
        Some(Node {
            node: get("node").unwrap_or_default().to_string(),
            name: get("name").unwrap_or_default().to_string(),
            address,
            model_port: port("model_port").unwrap_or(DEFAULT_MODEL_PORT),
            web_port: port("web_port"),
            search_port: port("search_port"),
            version: get("version").unwrap_or_default().to_string(),
            last_seen: get("last_seen").unwrap_or_default().to_string(),
            remote_management: get("remote_management").unwrap_or_default().to_string(),
            remote: get("remote").unwrap_or_default().to_string(),
        })
    }

    /// Whether `remote` is this node's own overlay name: `ragon-<its id>.` (or a
    /// [`LEGACY_OVERLAY_PREFIXES`] prefix) and a domain. The name carries the id, so a client that
    /// resolves it has found this node and no other.
    pub fn overlay_name_is_its_own(&self) -> bool {
        let remote = self.remote.to_ascii_lowercase();
        let id = self.node.to_ascii_lowercase();
        !id.is_empty()
            && remote
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            && overlay_prefixes().any(|prefix| {
                remote
                    .strip_prefix(prefix)
                    .and_then(|rest| rest.strip_prefix(id.as_str()))
                    .and_then(|rest| rest.strip_prefix('.'))
                    .is_some_and(|domain| !domain.is_empty())
            })
    }

    /// Whether this node is known by its overlay name only (adopted from NetBird's peer list by
    /// `ragon node use <overlay name>`, never seen on the LAN): its address is that name.
    pub fn overlay_only(&self) -> bool {
        !self.remote.is_empty()
            && same_host(&self.address, &self.remote)
            && self.overlay_name_is_its_own()
    }

    /// Whether this stands for a node that cannot be named or reached from here: its name then says
    /// why, and its address leads nowhere, so that a request fails and goes to no other machine.
    pub fn leads_nowhere(&self) -> bool {
        self.address.ends_with(".invalid")
    }

    /// This node at its overlay name instead of its LAN address.
    pub fn via_overlay(&self) -> Node {
        Node {
            address: self.remote.clone(),
            ..self.clone()
        }
    }
}

/// An address as it goes into a URL: an IPv6 address in brackets, anything else as it is.
pub fn url_host(address: &str) -> String {
    if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]")
    } else {
        address.to_string()
    }
}

/// A configured host is a URL (`http://<node>:8000`); one without a scheme is read as `ragon node
/// use <address>` reads an address: `http://`, and the node's model port unless it names one
/// (`<address>:<port>`, `[<v6>]:<port>`). Before, `DREAMFERENCE_VLLM_HOST=<address>` made the
/// launcher ask for `<address>/v1/models`, a relative URL, and wait out its whole limit.
pub fn host_as_url(host: &str) -> String {
    let name = host.trim().trim_end_matches('/');
    if name.is_empty() || name.contains("://") {
        return host.to_string();
    }
    let (address, port) = if let Some(bracketed) = name.strip_prefix('[') {
        match bracketed.split_once(']') {
            Some((address, "")) => (address, None),
            Some((address, after)) => match after.strip_prefix(':') {
                Some(port) => (address, Some(port)),
                None => return host.to_string(),
            },
            None => return host.to_string(),
        }
    } else {
        match name.rsplit_once(':') {
            // `host:port`, but not a bare IPv6 address, whose colons are not a port separator.
            Some((address, port)) if !address.contains(':') => (address, Some(port)),
            _ => (name, None),
        }
    };
    let port = match port.map(str::parse::<u16>) {
        None => DEFAULT_MODEL_PORT,
        Some(Ok(port)) => port,
        Some(Err(_)) => return host.to_string(),
    };
    if address.is_empty() || address.contains(['/', ' ', '@']) {
        return host.to_string();
    }
    Node {
        address: address.to_string(),
        model_port: port,
        ..Default::default()
    }
    .model_url()
}

/// Whether a model server URL names this machine. Services that only the machine itself offers are
/// asked for only then.
pub fn host_is_local(host: &str) -> bool {
    let host = host.trim();
    let rest = after(host, "http://")
        .or_else(|| after(host, "https://"))
        .unwrap_or(host);
    let rest = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    // `http://localhost:x@other:8000` connects to `other`: a URL with user info is not this machine.
    if rest.contains('@') {
        return false;
    }
    let name = if let Some(bracketed) = rest.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or_default()
    } else {
        rest.split(['/', ':']).next().unwrap_or_default()
    };
    // A final dot only says that the name is whole.
    let name = name.strip_suffix('.').unwrap_or(name);
    // Any loopback address (127.0.1.1 is how Debian names the machine itself), or the any-address.
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

/// What follows `scheme` (`http://`) in `url`, whatever case it is written in.
fn after<'a>(url: &'a str, scheme: &str) -> Option<&'a str> {
    let start = url.get(..scheme.len())?;
    start
        .eq_ignore_ascii_case(scheme)
        .then(|| &url[scheme.len()..])
}

/// The same address over TLS: `http://h:p` -> `https://h:p`, since a gate tells TLS from plain by
/// the first byte. Without a port that is https's own. `None` when it is not an http address.
pub fn over_tls(host: &str) -> Option<String> {
    let rest = after(host.trim(), "http://")?;
    Some(format!("https://{}", rest.trim_end_matches('/')))
}

/// The public document in which a machine says who it is, below its base address.
pub const INFO_PATH: &str = "/ragon/v1/info";

/// Where the machine at the configured address `host` is asked who it is, in this order: over TLS,
/// then plain unless the address is an https one. Below the path of the address, as a proxy may
/// serve a machine there. Without its user info: whoever answers has not proved who it is, so it
/// gets no password. None when `host` is no http or https address.
pub fn info_urls(host: &str) -> Vec<String> {
    let host = host.trim();
    let plain = after(host, "http://");
    let Some(rest) = plain.or_else(|| after(host, "https://")) else {
        return Vec::new();
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.split_at(rest.find(['/', '\\']).unwrap_or(rest.len()));
    let server = authority.rsplit_once('@').map_or(authority, |(_, at)| at);
    let server = server.trim_end_matches(':');
    if server.is_empty() {
        return Vec::new();
    }
    let below = format!("{}{INFO_PATH}", path.trim_end_matches('/'));
    if plain.is_none() {
        return vec![format!("https://{server}{below}")];
    }
    let after_name = server.rsplit(']').next().unwrap_or_default();
    // On this machine another port is another server (tracker #1604).
    let port = if host_is_local(host) && !after_name.contains(':') {
        ":80"
    } else {
        ""
    };
    vec![
        format!("https://{server}{port}{below}"),
        format!("http://{server}{below}"),
    ]
}

/// The door of the machine whose model server has the base address `host`: the cluster's own address,
/// which still serves while the model port is closed to the network (tracker #2047). Whoever is there
/// has not proved to be that machine. `None` for this machine, whose model port is never closed to
/// itself, and for an address without a port of its own, or below a path, as a proxy's is.
pub fn door_of(host: &str) -> Option<String> {
    let host = host.trim();
    let rest = after(host, "http://").or_else(|| after(host, "https://"))?;
    let (name, port) = rest.trim_end_matches('/').rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    let bare = !name.is_empty() && !name.contains(['/', '\\', '@', '?', '#']);
    (bare && port != DOOR_PORT && !host_is_local(host)).then(|| format!("https://{name}"))
}

/// The primary that a machine follows, by the fields of its [`INFO_PATH`] document: the one it
/// names in `follows`, else, for a node older than that field, one of its accounts that is not
/// itself. `follows` is `None` when the document has no such field and empty when it is null or
/// empty there: the machine says that it follows nobody. `None` when it follows none, or names it
/// by what is no id.
pub fn followed<'a>(
    node_id: &str,
    primary_id: Option<&'a str>,
    follows: Option<&'a str>,
) -> Option<&'a str> {
    follows
        .or(primary_id.filter(|id| *id != node_id))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

/// Tells a child program that the `DREAMFERENCE_VLLM_HOST` it is given is an address saved in a
/// file, not a typed one. It holds that address, so one typed later is not taken for it.
pub const SAVED_HOST_ENV: &str = "RAGON_SAVED_VLLM_HOST";

/// Whether the configured host is a saved one, given the two variables' values.
pub fn is_saved(typed: Option<&str>, marker: Option<&str>) -> bool {
    typed.is_none_or(|host| host.is_empty() || marker == Some(host))
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The members of one flat JSON object whose values are strings, numbers, booleans or null, as
/// `(key, value text)`. Anything nested, or anything that is not such an object, is `None`: the
/// file is written by `Node::render` and nothing else is expected in it.
fn flat_object(text: &str) -> Option<Vec<(String, String)>> {
    let mut chars = text.trim().chars().peekable();
    if chars.next()? != '{' {
        return None;
    }
    let mut fields = Vec::new();
    loop {
        skip_space(&mut chars);
        match chars.peek()? {
            '}' => {
                chars.next();
                break;
            }
            ',' => {
                chars.next();
                continue;
            }
            '"' => {}
            _ => return None,
        }
        let key = string(&mut chars)?;
        skip_space(&mut chars);
        if chars.next()? != ':' {
            return None;
        }
        skip_space(&mut chars);
        let value = if chars.peek()? == &'"' {
            string(&mut chars)?
        } else {
            let mut bare = String::new();
            while let Some(c) = chars.peek() {
                if matches!(c, ',' | '}') || c.is_whitespace() {
                    break;
                }
                if matches!(c, '{' | '[') {
                    return None;
                }
                bare.push(*c);
                chars.next();
            }
            if bare == "null" { String::new() } else { bare }
        };
        fields.push((key, value));
    }
    skip_space(&mut chars);
    chars.next().is_none().then_some(fields)
}

fn skip_space(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars.peek().is_some_and(|c| c.is_whitespace()) {
        chars.next();
    }
}

fn string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    // A character outside the BMP is a pair of escaped UTF-16 halves.
                    let high = hex4(chars)?;
                    let code = if (0xd800..0xdc00).contains(&high) {
                        if chars.next()? != '\\' || chars.next()? != 'u' {
                            return None;
                        }
                        let low = hex4(chars)?;
                        if !(0xdc00..0xe000).contains(&low) {
                            return None;
                        }
                        0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                    } else {
                        high
                    };
                    out.push(char::from_u32(code)?);
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
}

/// The four hex digits of a `\u` escape.
fn hex4(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<u32> {
    let code: String = (0..4).map(|_| chars.next()).collect::<Option<String>>()?;
    if !code.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(&code, 16).ok()
}

/// The user's home folder: `HOME`; on Windows `USERPROFILE`, else `HOME` (Git Bash sets a
/// `HOME` of its own, which the desktop app and Windows itself do not use).
pub fn home_dir() -> Option<PathBuf> {
    home_from(
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
        cfg!(windows),
    )
}

/// [`home_dir`] on given values.
fn home_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
    windows: bool,
) -> Option<PathBuf> {
    let order = if windows {
        [userprofile, home]
    } else {
        [home, userprofile]
    };
    order
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `$CODEX_HOME`, or `~/.ragon` when a shell-environment policy stripped the variable.
pub fn codex_home() -> Option<PathBuf> {
    match std::env::var_os("CODEX_HOME") {
        Some(home) if !home.is_empty() => Some(PathBuf::from(home)),
        _ => Some(home_dir()?.join(".ragon")),
    }
}

/// `$CODEX_HOME/node.json`.
pub fn node_file() -> Option<PathBuf> {
    Some(codex_home()?.join(NODE_FILE))
}

/// A Windows node's machine-wide state folder, `%ProgramData%\Ragon`: the node id, the advertisement,
/// the jobs and the weights live there, readable by the job and sandbox accounts (a per-user home
/// is not visible to them). `None` when `ProgramData` is unset or empty.
pub fn windows_state_dir(program_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let dir = program_data.filter(|dir| !dir.is_empty())?;
    Some(PathBuf::from(dir).join("Ragon"))
}

/// The file that marks a machine as a node, and holds its id.
// One line on purpose: a test checks the path's source text.
#[rustfmt::skip]
#[cfg(not(windows))]
pub fn node_id_file() -> Option<PathBuf> {
    Some(home_dir()?.join(".config").join("dreamference").join("node-id"))
}

/// The file that marks a machine as a node, and holds its id: `%ProgramData%\Ragon\node-id`.
#[cfg(windows)]
pub fn node_id_file() -> Option<PathBuf> {
    Some(windows_state_dir(std::env::var_os("ProgramData"))?.join("node-id"))
}

/// Whether this account has the id that marks this machine as a node. Another account may have none on
/// a machine that is one: which server a program uses is decided by [`own_role`].
pub fn is_node() -> bool {
    node_id_file().is_some_and(|path| is_node_at(&path))
}

/// [`is_node`] for a given id file: it must hold something, not merely exist.
pub fn is_node_at(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| !text.trim().is_empty())
}

/// What the installed node's service says to every account of the machine: `None` without a service,
/// `Some(None)` when it follows nobody, and otherwise the id of its primary, which is empty when that
/// cannot be told.
pub type ServiceSays = Option<Option<String>>;

/// What this machine is to the programs that run on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnRole {
    /// Whether it is a node: this account has its id ([`is_node`]), or a node's service is installed.
    pub is_node: bool,
    /// The id of the primary it follows, when it is a node of a cluster; empty when that cannot be
    /// told. Every client on it then uses that primary and not this machine's own services
    /// (specs/DREAMFERENCE_FRONTDOOR.md §1).
    pub primary: Option<String>,
}

/// This machine's [`OwnRole`]. Both parts come from one question to the service.
pub fn own_role() -> OwnRole {
    own_role_beside(is_node(), home_dir().as_deref(), service_says)
}

static SERVICE_PRIMARY: std::sync::OnceLock<fn() -> ServiceSays> = std::sync::OnceLock::new();

/// Gives this program the way to ask whom the installed node's service follows. That service of a Mac
/// or Windows node has an account of its own and keeps the pin itself, so no person's home has it. What
/// it says is read by a crate that is too large for this one (`ragon_supervisor::followed_primary`).
pub fn set_service_primary(ask: fn() -> ServiceSays) {
    let _ = SERVICE_PRIMARY.set(ask);
}

/// What the installed node's service says; `None` also in a program that cannot ask it.
pub fn service_says() -> ServiceSays {
    SERVICE_PRIMARY.get().and_then(|ask| ask())
}

/// Whether this program can ask the node's service ([`set_service_primary`]).
pub fn asks_service() -> bool {
    SERVICE_PRIMARY.get().is_some()
}

/// [`own_role`] for the account whose home is `home`, which has this machine's id or not (`is_node`),
/// on a machine whose installed `service` says whom it follows. A machine with such a service is a
/// node, also for an account that cannot see its id: a Mac keeps that in the service's home.
pub fn own_role_beside(
    is_node: bool,
    home: Option<&Path>,
    service: impl FnOnce() -> ServiceSays,
) -> OwnRole {
    let own = home.and_then(own_primary_at);
    if own.as_ref().is_some_and(|id| !id.is_empty()) {
        return OwnRole {
            is_node,
            primary: own,
        };
    }
    match service() {
        None => OwnRole {
            is_node,
            primary: own,
        },
        Some(follows) => OwnRole {
            is_node: true,
            primary: follows.or(own),
        },
    }
}

/// The primary that the account whose home is `home` knows of. A node without Python (macOS, Windows)
/// keeps its primary only with the key it pinned at pairing. The id is empty when that pin is there
/// but names nobody ([`announced_primary`]): it follows a primary then, though not which.
pub fn own_primary_at(home: &Path) -> Option<String> {
    match node_role(home) {
        NodeRole::Secondary { primary_id } => Some(primary_id),
        NodeRole::Single if cfg!(any(windows, target_os = "macos")) => announced_primary(home),
        NodeRole::Single | NodeRole::Primary => None,
    }
}

/// What a node without Python (macOS, Windows) announces about its primary, from the settings under
/// `home`: the primary's id, and an empty one when the pin is there but names nobody (it is damaged,
/// may not be read, or is from before the id was kept). `None` only for a machine without a pin: it
/// follows nobody and serves clients itself.
pub fn announced_primary(home: &Path) -> Option<String> {
    match node_role(home) {
        NodeRole::Secondary { primary_id } => Some(primary_id),
        NodeRole::Single => match std::fs::read_to_string(pin_file(home)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some(pinned_primary(home).unwrap_or_default()),
        },
        NodeRole::Primary => None,
    }
}

fn pin_file(home: &Path) -> PathBuf {
    home.join(".config")
        .join("dreamference")
        .join("primary-jwt.pub.pem")
}

/// The primary's id in the key pinned at pairing (`ragon-rs/remote-node/src/primary_pin.rs`): the
/// file's first line. `None` for a pin from before the id was kept, and for one cut off inside that
/// line: part of an id would name a primary that does not exist.
pub fn pinned_primary(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(pin_file(home)).ok()?;
    let (line, _) = text.split_once('\n')?;
    let id = line.strip_prefix("Primary-Node: ")?.trim();
    let usable = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    usable.then(|| id.to_string())
}

/// The remembered node, if this client has one.
pub fn remembered() -> Option<Node> {
    remembered_at(&node_file()?)
}

/// [`remembered`] for a given file.
pub fn remembered_at(path: &Path) -> Option<Node> {
    Node::parse(&std::fs::read_to_string(path).ok()?)
}

/// What a program that is not the launcher should use for a service that defaults to loopback:
/// in a session, the node that session went to ([`SESSION_ENV`]), or `None` when that is this
/// machine. Elsewhere `None` on a node that follows no primary, or on a client that remembers no node
/// (loopback, as before the split), its cluster's primary on any other node, which leads nowhere and
/// says so until `ragon` has remembered it, and the remembered node otherwise. A node is used as [`reachable`] says.
pub fn remote_node() -> Option<Node> {
    remote_node_beside(remembered())
}

/// [`remote_node`] for a program that keeps its own Ragon home: `remembered` is the node noted
/// there ([`remembered_at`]).
pub fn remote_node_beside(remembered: Option<Node>) -> Option<Node> {
    let own = own_role();
    let node = node_beside(
        std::env::var(PIN_ENV).ok().as_deref(),
        std::env::var(SESSION_ENV).ok().as_deref(),
        own.is_node,
        own.primary.as_deref(),
        remembered,
        follows,
    )?;
    Some(reachable(node, lan_answers, overlay_up))
}

/// [`remote_node_beside`]'s choice, with what the environment and the files say given.
fn node_beside(
    pin: Option<&str>,
    session: Option<&str>,
    is_node: bool,
    primary: Option<&str>,
    remembered: Option<Node>,
    follows: impl FnOnce(&Node) -> Option<String>,
) -> Option<Node> {
    // It follows a primary, and nothing here says which: neither loopback nor another node will do.
    let named = pin.is_some_and(|pin| !pin.trim().is_empty());
    if primary == Some("")
        && !named
        && session != Some(SESSION_OWN)
        && session_node_from(session).is_none()
    {
        return Some(nowhere(
            String::new(),
            format!(
                "primary, not known here: the file that names it is missing, damaged or cannot be read; restart the node's service, pair this machine again, or name the primary in {PIN_ENV}"
            ),
        ));
    }
    let seen = [session_node_from(session), remembered.clone()];
    let (is_node, remembered) = as_client(is_node, primary, remembered);
    let known = session_node_from(session).or_else(|| remembered.clone());
    let Some(node) = remote_node_in_session(pin, is_node, session, remembered) else {
        // Its primary is named and nothing here says where that is: loopback would be this machine.
        let id = primary.filter(|id| !id.is_empty() && session != Some(SESSION_OWN))?;
        let short = short_node_id(id);
        let name = format!(
            "primary {short}, not known here yet: this machine is a node of its cluster; start ragon once, or name the primary in {PIN_ENV}"
        );
        return Some(nowhere(id.to_string(), name));
    };
    Some(if named {
        its_primary(with_overlay_name(node, seen), known, follows)
    } else {
        node
    })
}

/// A pinned `node` that is named by the overlay name of one `seen` before knows that name for one:
/// nothing is asked of it before it proved itself ([`follows`]). Its address stays as it was typed.
fn with_overlay_name(node: Node, seen: [Option<Node>; 2]) -> Node {
    let its_own = |seen: &Node| !seen.remote.is_empty() && same_host(&seen.remote, &node.address);
    match seen.into_iter().flatten().find(its_own) {
        Some(seen) if node.remote.is_empty() => Node {
            remote: seen.remote,
            ..node
        },
        _ => node,
    }
}

/// The machine a pinned `node` stands for, as in the launcher: a node of a cluster, which
/// `follows` tells, stands for the cluster's primary. That is the session's or the remembered node
/// (`known`) when it is the one. Otherwise nothing here says where the primary is, since this crate
/// does not browse: a name that leads nowhere is returned, so that the request fails with the
/// reason in it and never goes to the node.
pub fn its_primary(
    node: Node,
    known: Option<Node>,
    follows: impl FnOnce(&Node) -> Option<String>,
) -> Node {
    let Some(id) = follows(&node) else {
        return node;
    };
    if let Some(primary) = known.filter(|known| known.node == id) {
        return primary;
    }
    let short = short_node_id(&id);
    let who = if node.name.is_empty() {
        &node.address
    } else {
        &node.name
    };
    let name = format!(
        "primary {short}, not known here yet: {who} is a node of its cluster; start ragon once, or name the primary in {PIN_ENV}"
    );
    nowhere(id, name)
}

/// A primary (id `node`) that nothing here can lead to; `name` says why. The request fails with that
/// in its message, and never goes to this machine.
fn nowhere(node: String, name: String) -> Node {
    Node {
        name,
        address: "primary-not-known.invalid".to_string(),
        model_port: DEFAULT_MODEL_PORT,
        search_port: Some(8888),
        node,
        ..Node::default()
    }
}

/// How long the machine at a pinned address may take to say who it is.
const WHO_WAIT: Duration = Duration::from_secs(1);

/// The most that is read of its answer.
const WHO_LIMIT: u64 = 64 * 1024;

/// The primary the machine at `node`'s address says it follows (`/ragon/v1/info`, a public document
/// served over plain HTTP too). `None` when it follows none, does not say or does not answer; an
/// overlay name is not asked, since nothing is sent to one before it proved itself.
pub fn follows(node: &Node) -> Option<String> {
    if is_overlay_name(&node.address, Some(node)) {
        return None;
    }
    let addresses = (node.address.as_str(), node.model_port)
        .to_socket_addrs()
        .ok()?;
    let mut stream = addresses
        .into_iter()
        .find_map(|address| TcpStream::connect_timeout(&address, WHO_WAIT).ok())?;
    stream.set_read_timeout(Some(WHO_WAIT)).ok()?;
    stream.set_write_timeout(Some(WHO_WAIT)).ok()?;
    let host = url_host(&node.address);
    // Sent in one piece, for a server that reads once.
    let request = format!("GET {INFO_PATH} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = Vec::new();
    // A server that keeps the connection open ends in a timeout, with the answer read before it.
    let _ = stream.take(WHO_LIMIT).read_to_end(&mut answer);
    follows_in(&String::from_utf8_lossy(&answer))
}

/// [`follows`] read out of the whole HTTP answer.
fn follows_in(answer: &str) -> Option<String> {
    let (head, body) = answer.split_once("\r\n\r\n")?;
    if head.split_whitespace().nth(1) != Some("200") {
        return None;
    }
    let fields = flat_object(body)?;
    let field = |name: &str| {
        let found = fields.iter().rev().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str())
    };
    let own = field("node_id").filter(|id| !id.is_empty())?;
    followed(own, field("primary_id"), field("follows")).map(str::to_string)
}

/// Whether this machine uses its own services, and the node it remembers, given the primary it
/// follows: with one it is a client of that primary, and nothing else it remembers counts.
pub fn as_client(
    is_node: bool,
    primary: Option<&str>,
    remembered: Option<Node>,
) -> (bool, Option<Node>) {
    match primary {
        None => (is_node, remembered),
        Some(id) => (
            false,
            remembered.filter(|node| !id.is_empty() && node.node == id),
        ),
    }
}

/// [`remote_node_pinned`] with the session's node given as [`SESSION_ENV`]'s text. The launcher went
/// there, so it stands in for the remembered node and for this machine's own services, also on a
/// node; [`SESSION_OWN`] is this machine, whatever is remembered. A pin still beats both.
pub fn remote_node_in_session(
    pin: Option<&str>,
    is_node: bool,
    session: Option<&str>,
    remembered: Option<Node>,
) -> Option<Node> {
    if session == Some(SESSION_OWN) {
        return remote_node_pinned(pin, true, remembered);
    }
    match session_node_from(session) {
        Some(node) => remote_node_pinned(pin, false, Some(node)),
        None => remote_node_pinned(pin, is_node, remembered),
    }
}

/// The node the launcher's session went to, for the commands of that session, as `node.json`'s text
/// on one line: at the address it was reached at, which is its overlay name over the VPN. They use it
/// in place of the remembered node, which another window may change at any time.
pub const SESSION_ENV: &str = "RAGON_SESSION_NODE";

/// [`SESSION_ENV`] in a session that uses this machine's own server.
pub const SESSION_OWN: &str = "this-machine";

/// The session's node from [`SESSION_ENV`]'s text; `None` when unset or not a node's text.
pub fn session_node_from(text: Option<&str>) -> Option<Node> {
    text.and_then(Node::parse)
}

/// Which of several nodes a client uses for a session, by how long each took to answer
/// `/v1/models` (`None`: it did not answer, and is never picked): the quickest, the busiest
/// node's model server being the slowest to answer. A tie goes to the smaller key (the node's id),
/// so that the same answers always pick the same node. The index into `answers`, or `None` when
/// no node answered.
pub fn least_loaded(answers: &[(&str, Option<Duration>)]) -> Option<usize> {
    answers
        .iter()
        .enumerate()
        .filter_map(|(index, (key, took))| took.map(|took| (took, *key, index)))
        .min()
        .map(|(_, _, index)| index)
}

/// One command's choice of node, by name, address or id (the launcher reads it too).
pub const PIN_ENV: &str = "RAGON_NODE";

/// [`remote_node_from`] with `RAGON_NODE` given. A pin beats loopback on a node and the
/// remembered node, as in the launcher. It names the remembered node (by name, address or id) or
/// else a host: a bare name is looked up as `<name>.local`, since this crate does not browse.
pub fn remote_node_pinned(
    pin: Option<&str>,
    is_node: bool,
    remembered: Option<Node>,
) -> Option<Node> {
    let Some(pin) = pin.map(str::trim).filter(|pin| !pin.is_empty()) else {
        return remote_node_from(is_node, remembered);
    };
    let wanted = pin.to_lowercase();
    if let Some(node) = remembered.filter(|node| {
        node.name.to_lowercase() == wanted
            || node.name.to_lowercase() == wanted.trim_end_matches(".local")
            || node.address.to_lowercase() == wanted
            || (wanted.len() >= 4
                && !node.node.is_empty()
                && node.node.to_lowercase().starts_with(&wanted))
    }) {
        return Some(node);
    }
    let bare = !pin.contains('.') && !pin.contains(':');
    let address = if bare {
        format!("{pin}.local")
    } else {
        pin.to_string()
    };
    Some(Node {
        name: pin.to_string(),
        address,
        model_port: DEFAULT_MODEL_PORT,
        search_port: Some(8888),
        ..Node::default()
    })
}

/// [`remote_node`]'s choice of address, with the LAN probe and NetBird's state given.
pub fn reachable(node: Node, lan_answers: fn(&Node) -> bool, overlay_up: fn() -> bool) -> Node {
    // A node that a session reached over the overlay, or that was adopted from it (`ragon node use
    // <overlay name>`), has no LAN address here. Its name is not probed as one and is used only while
    // the overlay is up, or it would be handed to the system's resolver. Whoever has the address it
    // has at home is not asked: nothing here can prove that machine.
    if node.overlay_only() {
        return if overlay_up() {
            node
        } else {
            not_over_the_vpn(node)
        };
    }
    if !node.overlay_name_is_its_own() || lan_answers(&node) || !overlay_up() {
        node
    } else {
        node.via_overlay()
    }
}

/// `node`, known here by its overlay name, while the overlay is down: it leads nowhere and says why.
/// Its ports stay, and it has one for search also where its advert named none (tracker #1603), so
/// that a program does not take this machine's own service instead.
fn not_over_the_vpn(node: Node) -> Node {
    let who = if node.name.is_empty() {
        short_node_id(&node.node)
    } else {
        node.name.clone()
    };
    Node {
        name: format!(
            "{who}, reached over the VPN, which is not connected here: see `netbird status`"
        ),
        address: "vpn-not-connected.invalid".to_string(),
        search_port: node.search_port.or(Some(8888)),
        remote: String::new(),
        ..node
    }
}

/// Whether NetBird's client reports its management connected (`netbird status --json`; the
/// daemon's socket is open to local users). False when NetBird is absent or says otherwise.
pub fn overlay_up() -> bool {
    netbird_status().is_some_and(|status| management_connected(&status))
}

/// How long `netbird status --json` may take before NetBird counts as absent: a hung daemon must
/// not stall every start.
const NETBIRD_WAIT: Duration = Duration::from_secs(2);

/// What `netbird status --json` prints; `None` when NetBird is absent, fails or takes longer than
/// [`NETBIRD_WAIT`]. It asks the local daemon only: no name is resolved and nothing leaves the
/// machine.
pub fn netbird_status() -> Option<String> {
    let mut command = Command::new(find_program("netbird")?);
    command.args(["status", "--json"]);
    output_within(command, NETBIRD_WAIT)
}

/// The node peers NetBird's client lists (`peers.details[].fqdn` in `netbird status --json`), each
/// once, in the order listed; this machine's own name (the top-level `fqdn`) is not among them. A
/// peer's name is what that peer told the overlay's management, so this list is a set of
/// CANDIDATES: nothing here proves a peer is a node, and no client uses one by itself.
pub fn node_peers(status: &str) -> Vec<Node> {
    let Some(details) = peer_details(status) else {
        return Vec::new();
    };
    let mut found: Vec<Node> = Vec::new();
    for (start, key) in details.match_indices("\"fqdn\"") {
        let mut chars = details[start + key.len()..].chars().peekable();
        skip_space(&mut chars);
        if chars.next() != Some(':') {
            continue;
        }
        skip_space(&mut chars);
        if let Some(node) = string(&mut chars).as_deref().and_then(node_peer)
            && !found.iter().any(|known| known.remote == node.remote)
        {
            found.push(node);
        }
    }
    found
}

/// The text of the `"details"` array inside the top-level `"peers"` object, brackets included:
/// strings are skipped whole, so a bracket or a key inside a value does not end or start it.
fn peer_details(status: &str) -> Option<&str> {
    let after_peers = status
        .match_indices("\"peers\"")
        .find_map(|(start, key)| status[start + key.len()..].trim_start().strip_prefix(':'))?
        .trim_start();
    let peers_at = status.len() - after_peers.len();
    let peers = &status[peers_at..enclosing_end(status, peers_at)?];
    let after_details = peers
        .match_indices("\"details\"")
        .find_map(|(start, key)| peers[start + key.len()..].trim_start().strip_prefix(':'))?
        .trim_start();
    if !after_details.starts_with('[') {
        return None;
    }
    let at = peers.len() - after_details.len();
    Some(&peers[at..enclosing_end(peers, at)?])
}

/// The end (exclusive) of the object or array that opens at byte `open` of `text`.
fn enclosing_end(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, c) in text[open..].char_indices() {
        if in_string {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open + offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Whether two host names are one: their case and a final dot say nothing.
pub fn same_host(one: &str, other: &str) -> bool {
    let whole = |name: &str| name.trim_end_matches('.').to_ascii_lowercase();
    whole(one) == whole(other)
}

/// The domain NetBird gives the peers of a Ragon network
/// (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §4.1).
const OVERLAY_DOMAIN: &str = ".netbird.selfhosted";

/// Whether `host` is a name on the overlay: one under its domain, a node's under another domain
/// ([`node_peer`]), or the overlay name of the `remembered` node. Nothing is asked of such a name
/// before it proved itself. Only the name is judged, no address.
pub fn is_overlay_name(host: &str, remembered: Option<&Node>) -> bool {
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    name.ends_with(OVERLAY_DOMAIN)
        || node_peer(&name).is_some()
        || remembered.is_some_and(|node| !node.remote.is_empty() && same_host(&node.remote, &name))
}

/// Whether a primary shows its cluster's certificate at `host` and `port`, its own id in it. For
/// `localhost` a door shows the model port's own, and at a VPN name every port does.
#[must_use]
pub fn shows_door(host: &str, port: u16) -> bool {
    port == DOOR_PORT && !is_overlay_name(host, None) && !host.eq_ignore_ascii_case("localhost")
}

/// The file with the authority that the machine pinned at `pin` shows at `host` and `port`, as the
/// launcher's `pin::path_at`. A node first met at its door has the cluster's authority as the pin:
/// the machine's own beside it signs what its model port shows, and any port at its VPN name; the
/// door's beside a pin of the machine's own signs what port [`DOOR_PORT`] shows. Neither counts
/// without the pin, and without them the pin does.
pub fn authority_file(pin: &Path, host: &str, port: u16) -> PathBuf {
    let door = port == DOOR_PORT && !is_overlay_name(host, None);
    let beside = pin.with_file_name(if door {
        "door-ca.pem"
    } else {
        "machine-ca.pem"
    });
    if pin.is_file() && beside.is_file() {
        beside
    } else {
        pin.to_path_buf()
    }
}

/// The node a peer name names: a node prefix, an id of at least eight hex digits and dashes, a
/// dot and a domain. Known by its id and overlay name only (its address is that name, see
/// [`Node::overlay_only`]); its ports are the defaults until the node itself says otherwise.
pub fn node_peer(name: &str) -> Option<Node> {
    let name = name.trim().trim_end_matches('.').to_ascii_lowercase();
    let rest = overlay_prefixes().find_map(|prefix| name.strip_prefix(prefix))?;
    let (id, _domain) = rest.split_once('.')?;
    if id.len() < 8 || !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return None;
    }
    let node = Node {
        node: id.to_string(),
        address: name.clone(),
        model_port: DEFAULT_MODEL_PORT,
        search_port: Some(8888),
        remote: name.clone(),
        ..Node::default()
    };
    node.overlay_name_is_its_own().then_some(node)
}

/// Reads `"management": {..., "connected": true, ...}` out of `netbird status --json` without a
/// JSON library: the management object holds no nested object, and the peers' own `connected`
/// (a count) is outside it.
pub fn management_connected(status: &str) -> bool {
    // The key is the `"management"` a colon follows, and its value must be the object itself:
    // `"management": null` followed by another object must not lend that object's `connected`.
    let Some(rest) = status
        .match_indices("\"management\"")
        .find_map(|(start, key)| status[start + key.len()..].trim_start().strip_prefix(':'))
        .map(str::trim_start)
        .filter(|rest| rest.starts_with('{'))
    else {
        return false;
    };
    let Some(close) = rest.find('}') else {
        return false;
    };
    let object = &rest[..close];
    let Some(key) = object.find("\"connected\"") else {
        return false;
    };
    object[key + "\"connected\"".len()..]
        .trim_start()
        .trim_start_matches(':')
        .trim_start()
        .starts_with("true")
}

/// Whether the node's LAN address accepts a connection on the model port, within a moment. A primary
/// may have closed that port to the network (tracker #2047): then on its door and its search port, as
/// many another machine that has the address elsewhere listens on the door's port alone.
fn lan_answers(node: &Node) -> bool {
    lan_answers_on(node, DOOR_PORT)
}

fn lan_answers_on(node: &Node, door: u16) -> bool {
    let accepts = |port: u16| {
        (node.address.as_str(), port)
            .to_socket_addrs()
            .is_ok_and(|mut addresses| {
                addresses.any(|address| TcpStream::connect_timeout(&address, LAN_PROBE).is_ok())
            })
    };
    accepts(node.model_port) || (node.search_port.is_some_and(accepts) && accepts(door))
}

/// [`remote_node`] with its two inputs given.
pub fn remote_node_from(is_node: bool, remembered: Option<Node>) -> Option<Node> {
    if is_node { None } else { remembered }
}

// -- Wi-Fi power saving -----------------------------------------------------------------------------
//
// A Wi-Fi radio that saves power sleeps between beacons, and its access point holds multicast for
// it until the next DTIM beacon; once that lost up to ~80% of the mDNS queries between
// the machines here, so a client could not find its node. NetworkManager turns power saving on for
// every Wi-Fi connection by default. The node checks itself (`ragon-admin host check`, `host setup`,
// `node enable`, `node prepare`: `dreamference/vllm_server/wifi_power_save.py`); a client that
// found no node by a browse reads the same two things here, the same way, and prints one hint with
// the commands. It never runs them: they need root.

/// How long one nmcli or iw reading may take. It runs only after a browse failed.
const WIFI_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// NetworkManager's `802-11-wireless.powersave` values that mean off: the keyword `nmcli -g`
/// prints, or the number older versions print.
const POWERSAVE_OFF: [&str; 2] = ["disable", "2"];

/// One connected Wi-Fi interface, as nmcli and iw describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiInterface {
    pub device: String,
    pub connection: String,
    /// The connection's `802-11-wireless.powersave`, as nmcli prints it (`default`, `enable`, …).
    pub setting: String,
    /// Whether `iw` says the radio saves power now; `None` when iw is missing or does not say.
    pub radio: Option<bool>,
}

impl WifiInterface {
    /// Whether the connection's setting keeps power saving off.
    pub fn setting_off(&self) -> bool {
        let first = self
            .setting
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_lowercase();
        POWERSAVE_OFF.contains(&first.as_str())
    }

    /// Whether power saving is on, or comes back at the next reconnect.
    pub fn saves_power(&self) -> bool {
        !self.setting_off() || self.radio == Some(true)
    }

    /// The commands that turn it off, to run as root: the connection's setting, kept across
    /// reconnects, and the radio, now and with no reconnect.
    pub fn fix_commands(&self) -> Vec<Vec<String>> {
        let mut commands = Vec::new();
        if !self.setting_off() {
            commands.push(
                [
                    "nmcli",
                    "connection",
                    "modify",
                    self.connection.as_str(),
                    "802-11-wireless.powersave",
                    "2",
                ]
                .map(String::from)
                .to_vec(),
            );
        }
        if self.radio == Some(true) {
            commands.push(
                [
                    "iw",
                    "dev",
                    self.device.as_str(),
                    "set",
                    "power_save",
                    "off",
                ]
                .map(String::from)
                .to_vec(),
            );
        }
        commands
    }
}

/// The connected Wi-Fi devices in `nmcli -t -f DEVICE,TYPE,STATE device status`.
pub fn connected_wifi_devices(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| {
            // Device names, types and states hold no colon, so the terse fields split cleanly.
            let fields: Vec<&str> = line.split(':').collect();
            (fields.len() >= 3
                && fields[1] == "wifi"
                && fields[2].starts_with("connected")
                && !fields[0].is_empty())
            .then(|| fields[0].to_string())
        })
        .collect()
}

/// What `iw dev <device> get power_save` says: `Some(true)` for `Power save: on`.
pub fn radio_power_save(output: &str) -> Option<bool> {
    let text = output.trim().to_lowercase();
    if text.ends_with(": on") {
        Some(true)
    } else if text.ends_with(": off") {
        Some(false)
    } else {
        None
    }
}

/// Reads every connected Wi-Fi interface through `read`, which runs one command and returns its
/// output, or `None` when the program is missing or fails.
pub fn wifi_interfaces_with(read: &dyn Fn(&[&str]) -> Option<String>) -> Vec<WifiInterface> {
    let Some(listing) = read(&["nmcli", "-t", "-f", "DEVICE,TYPE,STATE", "device", "status"])
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for device in connected_wifi_devices(&listing) {
        let Some(connection) = read(&[
            "nmcli",
            "-g",
            "GENERAL.CONNECTION",
            "device",
            "show",
            device.as_str(),
        ]) else {
            continue;
        };
        let connection = connection.trim().to_string();
        if connection.is_empty() {
            continue;
        }
        let setting = read(&[
            "nmcli",
            "-g",
            "802-11-wireless.powersave",
            "connection",
            "show",
            connection.as_str(),
        ])
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
        let radio = read(&["iw", "dev", device.as_str(), "get", "power_save"])
            .and_then(|text| radio_power_save(&text));
        found.push(WifiInterface {
            device,
            connection,
            setting,
            radio,
        });
    }
    found
}

/// The one hint line for interfaces that save power, with the commands that turn it off; `None`
/// when none does.
pub fn wifi_hint_from(interfaces: &[WifiInterface]) -> Option<String> {
    let saving: Vec<&WifiInterface> = interfaces
        .iter()
        .filter(|interface| interface.saves_power())
        .collect();
    if saving.is_empty() {
        return None;
    }
    let named: Vec<String> = saving
        .iter()
        .map(|interface| format!("{} ({})", interface.device, interface.connection))
        .collect();
    let commands: Vec<String> = saving
        .iter()
        .flat_map(|interface| interface.fix_commands())
        .map(|command| {
            let words: Vec<String> = command.iter().map(|word| shell_quote(word)).collect();
            format!("sudo {}", words.join(" "))
        })
        .collect();
    Some(format!(
        "Hint: Wi-Fi power saving is on for {}, and it loses most of the multicast a node is found by. Turn it off: {}",
        named.join(", "),
        commands.join(" && ")
    ))
}

/// The hint for this machine, read with nmcli and iw: Linux with NetworkManager and a connected
/// Wi-Fi interface that saves power, or `None` (another system, no NetworkManager, Ethernet only,
/// power saving already off). It never fails and changes nothing.
pub fn wifi_power_save_hint() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    wifi_hint_from(&wifi_interfaces_with(&read_command))
}

/// A word as a shell reads it back: as it is when that is safe, in single quotes otherwise.
fn shell_quote(word: &str) -> String {
    let safe = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '+' | '=' | '@')
        });
    if safe {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// Runs one reading in the C locale, with a deadline. `None` when the program is missing, fails or
/// takes too long.
fn read_command(argv: &[&str]) -> Option<String> {
    let (name, args) = argv.split_first()?;
    let program = find_program(name)?;
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C");
    output_within(command, WIFI_READ_TIMEOUT)
}

/// What `command` prints on success, or `None` when it cannot start, fails, or runs past
/// `timeout` (it is killed then).
pub fn output_within(mut command: Command, timeout: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read while the child runs: one that fills the pipe waits for a reader, not for its exit.
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut output = String::new();
        let read = std::io::Read::read_to_string(&mut stdout, &mut output);
        let _ = sender.send(read.ok().map(|_| output));
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // A child that left the pipe open in a process of its own still ends at the deadline.
    let output = receiver
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .ok()??;
    status.success().then_some(output)
}

/// A program on `PATH`, or in `/usr/sbin` and `/sbin`, which not every user's `PATH` has (iw). An
/// entry of `PATH` that names no full folder is read in the working folder, often a project, and does
/// not count: the rule of `ragon_safegit::programs`, kept here because this file compiles alone.
fn find_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let full = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .collect();
    let found = program_files(cfg!(windows), name, full)
        .into_iter()
        .find(|candidate| candidate.is_file())?;
    // The standard library starts `x.com.exe`, where there is one, for `x.com`.
    (!cfg!(windows) || found.extension().is_some_and(|ending| ending == "exe")).then_some(found)
}

/// The files `name` may be, in their order: in the `full` folders of `PATH`, then in the usual ones,
/// which Windows does not have: it would read `/sbin` on the drive that Ragon was started from.
fn program_files(windows: bool, name: &str, full: Vec<PathBuf>) -> Vec<PathBuf> {
    if windows {
        let files = [format!("{name}.com"), format!("{name}.exe")];
        return full
            .iter()
            .flat_map(|dir| files.iter().map(|file| dir.join(file)))
            .collect();
    }
    let usual = [PathBuf::from("/usr/sbin"), PathBuf::from("/sbin")];
    full.into_iter()
        .chain(usual)
        .map(|dir| dir.join(name))
        .collect()
}

// -- the node's role (specs/DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md §2.1) -------------------------

/// The file under `~/.config/dreamference` holding advertise switches and the node's role.
pub const NODE_ADVERTISE_FILE: &str = "node-advertise.json";

/// Maximum nesting depth accepted when scanning `node-advertise.json`.
const MAX_ROLE_JSON_DEPTH: usize = 32;

/// This node's role in a Ragon network (`~/.config/dreamference/node-advertise.json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeRole {
    /// A lone install (no file, or neither `primary` nor `auth = "primary"`): treated as primary.
    Single,
    /// The network's primary node (`"auth": "primary"`).
    Primary,
    /// A secondary node pinning another node's id (`"primary": "<node id>"`).
    Secondary { primary_id: String },
}

/// Reads this node's role from `<home>/.config/dreamference/node-advertise.json`.
///
/// A missing file is [`NodeRole::Single`]. An unreadable or malformed file prints one warning on
/// stderr and returns [`NodeRole::Single`], never refusing a lone user's bridges. When both
/// `"primary"` and `"auth": "primary"` are present, `"primary"` wins ([`NodeRole::Secondary`]).
pub fn node_role(home: &Path) -> NodeRole {
    let path = home
        .join(".config")
        .join("dreamference")
        .join(NODE_ADVERTISE_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return NodeRole::Single,
        Err(err) => {
            eprintln!(
                "warning: could not read {}: {err}; treating this node as single",
                path.display()
            );
            return NodeRole::Single;
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        eprintln!(
            "warning: {} is malformed; treating this node as single",
            path.display()
        );
        return NodeRole::Single;
    };
    match parse_node_role(&text) {
        Some(role) => role,
        None => {
            eprintln!(
                "warning: {} is malformed; treating this node as single",
                path.display()
            );
            NodeRole::Single
        }
    }
}

/// The home of a Windows node's service, `%ProgramData%\Ragon\web` (`C:\ProgramData` when unset),
/// where that node keeps its role; an administrator's profile has no copy. `None` on other systems.
pub fn service_home(windows: bool, program_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let program_data = program_data
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| r"C:\ProgramData".into());
    windows
        .then(|| windows_state_dir(Some(program_data)))
        .flatten()
        .map(|dir| dir.join("web"))
}

/// [`service_home`] of this machine.
pub fn this_service_home() -> Option<PathBuf> {
    service_home(cfg!(windows), std::env::var_os("ProgramData"))
}

/// The one line a paired node prints instead of turning a phone bridge on: bridges run only on the
/// primary (FrontDoor R48, A38). `None` on a single box and on the primary. `command` is what to run
/// there; `browse` finds the primary's name by its id. Every bridge asks here.
pub fn bridge_refusal(
    home: Option<&Path>,
    service: Option<&Path>,
    command: &str,
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Option<String> {
    // Either place saying this box is paired is enough, also when the caller has no profile.
    let primary_id =
        [home, service]
            .into_iter()
            .flatten()
            .find_map(|home| match node_role(home) {
                NodeRole::Secondary { primary_id } => Some(primary_id),
                NodeRole::Single | NodeRole::Primary => None,
            })?;
    let name = browse(&primary_id)
        .and_then(|raw| clean_display_node_name(&raw))
        .unwrap_or_else(|| short_node_id(&primary_id));
    Some(format!(
        "Phone bridges run only on the primary node, {name}; run `{command}` there."
    ))
}

/// [`bridge_refusal`] for the words after `ragon signal`: `setup` and `start` turn the bridge on;
/// every other command still works on a node.
pub fn signal_refusal(
    home: Option<&Path>,
    service: Option<&Path>,
    args: &[String],
    browse: &(dyn Fn(&str) -> Option<String> + Sync),
) -> Option<String> {
    if !matches!(args.first().map(String::as_str), Some("setup" | "start")) {
        return None;
    }
    bridge_refusal(
        home,
        service,
        &format!("ragon signal {}", args.join(" ")),
        browse,
    )
}

/// Short display form of a node id (`node-` + 8 hex characters) when no browse answers.
/// Never echoes a host name, IP address, or non-hex identifier.
pub fn short_node_id(node_id: &str) -> String {
    let trimmed = node_id.trim();
    let hex = |part: &str, len| part.len() == len && part.bytes().all(|c| c.is_ascii_hexdigit());
    let prefix = if let Some(short) = trimmed.strip_prefix("node-") {
        hex(short, 8).then_some(short)
    } else {
        let mut parts = trimmed.split('-');
        let prefix = parts.next().filter(|part| hex(part, 8));
        if [4, 4, 4, 12]
            .into_iter()
            .all(|len| parts.next().is_some_and(|part| hex(part, len)))
            && parts.next().is_none()
        {
            prefix
        } else {
            None
        }
    };
    prefix.map_or_else(
        || "node-unknown".to_string(),
        |part| format!("node-{}", part.to_ascii_lowercase()),
    )
}

/// Optional TXT record for a display name supplied independently of the service instance.
pub const DISPLAY_NAME_RECORD: &str = "display-name";

/// Validates an explicit display name for a one-line bridge refusal.
pub fn clean_display_node_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(' ');
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Parses the JSON object of `node-advertise.json` into a [`NodeRole`], or `None` when malformed.
pub fn parse_node_role(text: &str) -> Option<NodeRole> {
    let mut chars = text.chars().peekable();
    skip_json_space(&mut chars);
    let (primary, auth) = role_object(&mut chars, 0)?;
    skip_json_space(&mut chars);
    if chars.next().is_some() {
        return None;
    }
    if let Some(primary_id) = primary {
        Some(NodeRole::Secondary { primary_id })
    } else if auth.as_deref() == Some("primary") {
        Some(NodeRole::Primary)
    } else {
        Some(NodeRole::Single)
    }
}

fn skip_json_space(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while chars
        .peek()
        .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
    {
        chars.next();
    }
}

fn role_object(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    depth: usize,
) -> Option<(Option<String>, Option<String>)> {
    if depth > MAX_ROLE_JSON_DEPTH || chars.next()? != '{' {
        return None;
    }
    skip_json_space(chars);
    let mut primary: Option<String> = None;
    let mut auth: Option<String> = None;
    if chars.peek() == Some(&'}') {
        chars.next();
        return Some((primary, auth));
    }
    loop {
        let key = json_string_strict(chars)?;
        skip_json_space(chars);
        if chars.next()? != ':' {
            return None;
        }
        skip_json_space(chars);
        let val = json_value_strict(chars, depth + 1)?;
        if depth == 0 {
            if key == "primary" {
                primary = val.filter(|s| !s.is_empty());
            } else if key == "auth" {
                auth = val;
            }
        }
        skip_json_space(chars);
        match chars.next()? {
            '}' => return Some((primary, auth)),
            ',' => skip_json_space(chars),
            _ => return None,
        }
    }
}

fn json_string_strict(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            c if (c as u32) < 0x20 => return None,
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let high = hex4(chars)?;
                    let code = if (0xd800..0xdc00).contains(&high) {
                        if chars.next()? != '\\' || chars.next()? != 'u' {
                            return None;
                        }
                        let low = hex4(chars)?;
                        if !(0xdc00..0xe000).contains(&low) {
                            return None;
                        }
                        0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                    } else {
                        high
                    };
                    out.push(char::from_u32(code)?);
                }
                _ => return None,
            },
            c => out.push(c),
        }
    }
}

fn json_value_strict(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    depth: usize,
) -> Option<Option<String>> {
    if depth > MAX_ROLE_JSON_DEPTH {
        return None;
    }
    match *chars.peek()? {
        '"' => json_string_strict(chars).map(Some),
        '{' => role_object(chars, depth).map(|_| None),
        '[' => {
            chars.next();
            skip_json_space(chars);
            if chars.peek() == Some(&']') {
                chars.next();
                return Some(None);
            }
            loop {
                json_value_strict(chars, depth + 1)?;
                skip_json_space(chars);
                match chars.next()? {
                    ']' => return Some(None),
                    ',' => skip_json_space(chars),
                    _ => return None,
                }
            }
        }
        't' => expect_literal(chars, "true").map(|()| None),
        'f' => expect_literal(chars, "false").map(|()| None),
        'n' => expect_literal(chars, "null").map(|()| None),
        '-' | '0'..='9' => json_number_strict(chars).map(|()| None),
        _ => None,
    }
}

fn expect_literal(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    expected: &str,
) -> Option<()> {
    for target in expected.chars() {
        if chars.next()? != target {
            return None;
        }
    }
    Some(())
}

fn json_number_strict(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<()> {
    if chars.peek() == Some(&'-') {
        chars.next();
    }
    match chars.next()? {
        '0' => {
            if chars.peek().is_some_and(char::is_ascii_digit) {
                return None;
            }
        }
        '1'..='9' => {
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
        }
        _ => return None,
    }
    if chars.peek() == Some(&'.') {
        chars.next();
        if !chars.peek().is_some_and(char::is_ascii_digit) {
            return None;
        }
        while chars.peek().is_some_and(char::is_ascii_digit) {
            chars.next();
        }
    }
    if matches!(chars.peek(), Some('e' | 'E')) {
        chars.next();
        if matches!(chars.peek(), Some('+' | '-')) {
            chars.next();
        }
        if !chars.peek().is_some_and(char::is_ascii_digit) {
            return None;
        }
        while chars.peek().is_some_and(char::is_ascii_digit) {
            chars.next();
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_program_is_looked_for_in_folders_that_the_system_has() {
        let names = |windows| -> Vec<String> {
            super::program_files(windows, "netbird", vec!["first".into(), "second".into()])
                .iter()
                .map(|file| file.display().to_string().replace('\\', "/"))
                .collect()
        };
        assert_eq!(
            names(false),
            [
                "first/netbird",
                "second/netbird",
                "/usr/sbin/netbird",
                "/sbin/netbird"
            ]
        );
        // A folder without its drive is read on the drive that Ragon was started from.
        assert_eq!(
            names(true),
            [
                "first/netbird.com",
                "first/netbird.exe",
                "second/netbird.com",
                "second/netbird.exe"
            ]
        );
    }

    #[test]
    fn windows_home_is_the_profile_folder_when_home_names_another_one() {
        let (shell, profile) = (
            || Some(std::ffi::OsString::from("E:\\shell-home")),
            || Some(std::ffi::OsString::from("D:\\profile")),
        );
        assert_eq!(
            super::home_from(shell(), profile(), true),
            Some(std::path::PathBuf::from("D:\\profile"))
        );
        assert_eq!(
            super::home_from(shell(), None, true),
            Some(std::path::PathBuf::from("E:\\shell-home"))
        );
        assert_eq!(
            super::home_from(shell(), profile(), false),
            Some(std::path::PathBuf::from("E:\\shell-home"))
        );
    }

    use super::*;

    fn node() -> Node {
        Node {
            node: "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001".to_string(),
            name: "gx10-1a2b".to_string(),
            address: "192.168.50.105".to_string(),
            model_port: 8000,
            web_port: Some(3000),
            search_port: Some(8888),
            version: "0.9.0".to_string(),
            last_seen: "2015-10-02T09:10:04+01:00".to_string(),
            remote_management: String::new(),
            remote: String::new(),
        }
    }

    fn enrolled() -> Node {
        Node {
            remote: "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted".to_string(),
            ..node()
        }
    }

    #[test]
    fn the_windows_state_folder_is_ragon_under_program_data() {
        let dir = windows_state_dir(Some("C:\\ProgramData".into())).unwrap();
        assert_eq!(dir, PathBuf::from("C:\\ProgramData").join("Ragon"));
        assert!(windows_state_dir(Some("".into())).is_none());
        assert!(windows_state_dir(None).is_none());
    }

    #[test]
    fn a_pinned_node_beats_loopback_and_the_remembered_node() {
        // Unset or blank: as before.
        assert_eq!(remote_node_pinned(None, true, Some(node())), None);
        assert_eq!(
            remote_node_pinned(Some(" "), false, Some(node())),
            Some(node())
        );
        assert_eq!(remote_node_pinned(None, false, None), None);
        // Naming the remembered node, by name or id, gives it back whole, even on a node.
        assert_eq!(
            remote_node_pinned(Some("GX10-1a2b"), true, Some(node())),
            Some(node())
        );
        assert_eq!(
            remote_node_pinned(Some("7c1e0c7a"), false, Some(node())),
            Some(node())
        );
        // Another host: an address as it is, a bare name through mDNS; the search port is the default.
        let other = remote_node_pinned(Some("10.0.0.7"), false, Some(node())).unwrap();
        assert_eq!(
            (other.search_url().as_deref(), other.model_url().as_str()),
            (Some("http://10.0.0.7:8888"), "http://10.0.0.7:8000")
        );
        let bare = remote_node_pinned(Some("spark-9"), false, None).unwrap();
        assert_eq!(
            bare.search_url().as_deref(),
            Some("http://spark-9.local:8888")
        );
    }

    #[test]
    fn the_overlay_name_is_remembered_and_absent_without_remote_access() {
        assert!(!node().render().contains("remote"));
        let text = enrolled().render();
        assert!(text.contains("\"remote\": \"ragon-7c1e0c7a-"));
        assert_eq!(Node::parse(&text), Some(enrolled()));
    }

    #[test]
    fn only_the_nodes_own_overlay_name_is_trusted() {
        assert!(enrolled().overlay_name_is_its_own());
        assert!(!node().overlay_name_is_its_own());
        for remote in [
            "ragon-0000.netbird.selfhosted",
            "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001",
            "evil.example/ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.x",
            "laptop.netbird.selfhosted",
        ] {
            assert!(
                !Node {
                    remote: remote.to_string(),
                    ..node()
                }
                .overlay_name_is_its_own(),
                "{remote}"
            );
        }
        assert!(
            !Node {
                node: String::new(),
                ..enrolled()
            }
            .overlay_name_is_its_own()
        );
    }
    #[test]
    fn the_overlay_name_needs_the_whole_id_then_a_domain_and_reads_in_any_case() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        for remote in [
            // A longer id that starts with this one is another node's.
            format!("ragon-{id}0.netbird.selfhosted"),
            // The prefix and the id with no domain after the dot.
            format!("ragon-{id}."),
            // Characters no host name has.
            format!("ragon-{id}.netbird_selfhosted"),
            format!("ragon-{id}.netbird.selfhosted:22"),
        ] {
            assert!(
                !Node {
                    remote: remote.clone(),
                    ..node()
                }
                .overlay_name_is_its_own(),
                "{remote}"
            );
        }
        // A node with no id does not own the name made of the prefix alone.
        assert!(
            !Node {
                node: String::new(),
                remote: "ragon-.netbird.selfhosted".to_string(),
                ..node()
            }
            .overlay_name_is_its_own()
        );
        // Host names are read without regard to case.
        assert!(
            Node {
                remote: format!("RAGON-{}.NetBird.SelfHosted", id.to_uppercase()),
                ..node()
            }
            .overlay_name_is_its_own()
        );
    }

    #[test]
    fn a_silent_lan_address_falls_back_to_the_overlay_name_only_while_the_overlay_is_up() {
        assert_eq!(
            reachable(enrolled(), |_| true, || true).address,
            "192.168.50.105"
        );
        assert_eq!(
            reachable(enrolled(), |_| false, || true).model_url(),
            "http://ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted:8000"
        );
        assert_eq!(
            reachable(enrolled(), |_| false, || false).address,
            "192.168.50.105",
            "overlay down: the name is never resolved"
        );
        assert_eq!(
            reachable(node(), |_| false, || true).address,
            "192.168.50.105",
            "no overlay name, no fallback"
        );
    }

    #[test]
    fn a_node_enrolled_before_the_rename_keeps_its_old_peer_name() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        let old = Node {
            remote: format!("mightling-{id}.netbird.selfhosted"),
            ..enrolled()
        };
        assert!(old.overlay_name_is_its_own());
        assert_eq!(
            reachable(old, |_| false, || true).address,
            format!("mightling-{id}.netbird.selfhosted")
        );
        for remote in [
            format!("mightling-{id}"),
            format!("mightling-{id}."),
            format!("puffin-{id}.netbird.selfhosted"),
            format!("mightling-ragon-{id}.netbird.selfhosted"),
            "mightling-0000.netbird.selfhosted".to_string(),
        ] {
            assert!(
                !Node {
                    remote: remote.clone(),
                    ..enrolled()
                }
                .overlay_name_is_its_own(),
                "{remote}"
            );
        }
    }

    const PEER_STATUS: &str = r#"{
      "peers": {
        "total": 4,
        "connected": 3,
        "details": [
          {"fqdn": "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted", "netbirdIp": "100.64.0.1", "status": "Connected"},
          {"fqdn": "laptop-of-someone.netbird.selfhosted", "note": "a ] and a { in a value", "status": "Connected"},
          {"fqdn": "MIGHTLING-0d5e7a91-1c2b-4c3d-8e4f-5a6b7c8d9e0f.netbird.selfhosted.", "status": "Idle"},
          {"fqdn": "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted", "status": "Connected"}
        ]
      },
      "fqdn": "ragon-11112222-3333-4444-5555-666677778888.netbird.selfhosted",
      "management": {"url": "https://example.invalid", "connected": true}
    }"#;

    #[test]
    fn the_node_peers_are_read_from_netbirds_peer_list_only() {
        let peers = node_peers(PEER_STATUS);
        let names: Vec<&str> = peers.iter().map(|peer| peer.remote.as_str()).collect();
        assert_eq!(
            names,
            [
                "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted",
                "mightling-0d5e7a91-1c2b-4c3d-8e4f-5a6b7c8d9e0f.netbird.selfhosted",
            ],
            "each peer once, never this machine's own top-level name"
        );
        let first = &peers[0];
        assert_eq!(first.node, "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001");
        assert_eq!(first.address, first.remote);
        assert!(first.overlay_only());
        assert_eq!(
            first.model_url(),
            "http://ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted:8000"
        );
        assert!(node_peers("").is_empty());
        assert!(node_peers("not json at all").is_empty());
        assert!(
            node_peers(
                r#"{"fqdn": "ragon-7c1e0c7a-58a4.netbird.selfhosted", "peers": {"total": 0}}"#
            )
            .is_empty(),
            "no details array, no peers: the own name is not one"
        );
    }

    #[test]
    fn only_a_node_shaped_peer_name_is_a_node() {
        assert!(
            node_peer("ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted").is_some()
        );
        assert!(node_peer("mightling-7c1e0c7a.netbird.selfhosted").is_some());
        for name in [
            "laptop.netbird.selfhosted",
            "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001",
            "ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.",
            "ragon-7c1e.netbird.selfhosted",
            "ragon-notahexid.netbird.selfhosted",
            "puffin-7c1e0c7a-58a4.netbird.selfhosted",
            "ragon-7c1e0c7a_58a4.netbird.selfhosted",
            "",
        ] {
            assert!(node_peer(name).is_none(), "{name}");
        }
    }

    #[test]
    fn a_node_known_by_its_overlay_name_only_is_never_probed_on_the_lan() {
        let peer =
            node_peer("ragon-7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001.netbird.selfhosted").unwrap();
        // The LAN probe would panic: it must not run for an overlay-only node.
        let kept = reachable(peer.clone(), |_| panic!("probed"), || true);
        assert_eq!(kept, peer);
        // With the overlay down its name is not resolved, and the program says why.
        let down = reachable(peer.clone(), |_| panic!("probed"), || false);
        assert!(down.leads_nowhere() && !peer.leads_nowhere());
        assert!(down.name.contains("VPN") && down.search_port == peer.search_port);
        assert!(
            !enrolled().overlay_only(),
            "a node with a LAN address is not overlay-only"
        );
    }

    #[test]
    fn a_node_that_named_no_search_port_leads_nowhere_too_while_the_vpn_is_down() {
        // tracker #1603: without a port a search would take this machine's own.
        let unshared = Node {
            search_port: None,
            ..enrolled().via_overlay()
        };
        let down = reachable(unshared.clone(), |_| panic!("probed"), || false);
        let url = down.search_url().expect("an address to fail at");
        assert!(
            url.starts_with("http://vpn-not-connected.invalid:"),
            "{url}"
        );
        // Reached, it says of itself that it does not share its search.
        let up = reachable(unshared, |_| panic!("probed"), || true);
        assert_eq!(up.search_url(), None);
    }

    #[test]
    fn management_connected_is_read_from_its_own_object() {
        let up = r#"{"peers": {"total": 2, "connected": 0}, "management": {"url": "https://b:443", "connected": true, "error": ""}}"#;
        assert!(management_connected(up));
        let down = r#"{"peers": {"connected": 2}, "management": {"url": "https://b:443", "connected": false}}"#;
        assert!(!management_connected(down));
        assert!(!management_connected(r#"{"daemonStatus": "NeedsLogin"}"#));
        assert!(!management_connected(""));
        // Pretty-printed, as `netbird status --json` prints it.
        assert!(management_connected(
            "{\n  \"management\": {\n    \"url\": \"https://b:443\",\n    \"connected\" :  true\n  }\n}"
        ));
        // A management that is not an object does not borrow another object's `connected`.
        for status in [
            r#"{"management": null, "signal": {"connected": true}}"#,
            r#"{"management": "down", "signal": {"connected": true}}"#,
            r#"{"management": {}, "signal": {"connected": true}}"#,
            r#"{"management": {"connected": "true"}}"#,
        ] {
            assert!(!management_connected(status), "{status}");
        }
        // The word as a value before the key is not the key.
        assert!(management_connected(
            r#"{"kind": "management", "management": {"connected": true}}"#
        ));
    }
    #[test]
    fn management_is_connected_only_by_the_word_true() {
        for value in ["t", "tru", "false", "1"] {
            let status = format!("{{\"management\": {{\"connected\": {value}}}}}");
            assert!(!management_connected(&status), "{status}");
        }
    }

    #[test]
    fn a_pin_names_the_remembered_node_only_by_its_whole_name_address_or_a_long_id_prefix() {
        for pin in ["gx10-1a2b.local", "  GX10-1A2B  ", "192.168.50.105", "7C1E"] {
            assert_eq!(
                remote_node_pinned(Some(pin), false, Some(node())),
                Some(node()),
                "{pin}"
            );
        }
        // Three characters of the id, or a part of the name, are another host.
        for (pin, address) in [("7c1", "7c1.local"), ("gx10", "gx10.local")] {
            let other = remote_node_pinned(Some(pin), false, Some(node())).unwrap();
            assert_eq!((other.address.as_str(), other.node.as_str()), (address, ""));
        }
        // A node with no id is never named by a prefix of nothing.
        let unnamed = Node {
            node: String::new(),
            ..node()
        };
        assert_eq!(
            remote_node_pinned(Some("abcd"), false, Some(unnamed)).map(|n| n.address),
            Some("abcd.local".to_string())
        );
        // An IPv6 pin is an address, bracketed in its URLs.
        let v6 = remote_node_pinned(Some("fd00::7"), false, None).unwrap();
        assert_eq!(v6.model_url(), "http://[fd00::7]:8000");
        assert_eq!(url_host("[fd00::7]"), "[fd00::7]");
    }

    #[test]
    fn the_file_reader_takes_escapes_and_line_ends_and_refuses_what_render_never_writes() {
        let parsed = Node::parse(
            "{\r\n  \"address\": \"10.0.0.2\",\r\n  \"name\": \"caf\\u00e9\",\r\n  \"model_port\": 70000,\r\n}\r\n",
        )
        .unwrap();
        assert_eq!(parsed.name, "café");
        assert_eq!(
            parsed.model_port, DEFAULT_MODEL_PORT,
            "a port out of range is the default"
        );
        assert_eq!(
            Node::parse("{\"address\": \"  10.0.0.3 \"}").map(|n| n.address),
            Some("10.0.0.3".to_string())
        );
        for text in [
            "{\"address\": \"a\", \"tags\": [\"x\"]}",
            "{\"address\": \"a\\u00\"}",
            "{\"address\": \"a\"",
            "{address: \"a\"}",
        ] {
            assert_eq!(Node::parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_character_outside_the_bmp_escaped_as_two_halves_is_read() {
        // A JSON writer that escapes non-ASCII (Python's json.dump does by default) writes 😀 as
        // two UTF-16 halves; a node file set by hand that way was refused whole.
        let parsed = Node::parse("{\"address\": \"a\", \"name\": \"\\uD83D\\ude00 lab\"}").unwrap();
        assert_eq!(parsed.name, "😀 lab");
        for half in ["\\ud83d", "\\ud83d x", "\\ud83d\\u0041", "\\ude00"] {
            let text = format!("{{\"address\": \"a\", \"name\": \"{half}\"}}");
            assert_eq!(Node::parse(&text), None, "{text}");
        }
    }
    #[test]
    fn a_unicode_escape_is_four_hex_digits_and_the_last_high_half_still_pairs() {
        // `from_str_radix` alone would take a sign: `\u+041` is not an escape.
        assert_eq!(Node::parse("{\"address\": \"a\\u+041\"}"), None);
        let parsed = Node::parse("{\"address\": \"a\", \"name\": \"\\udbff\\udfff\"}").unwrap();
        assert_eq!(parsed.name, "\u{10ffff}");
    }

    #[test]
    fn every_control_character_is_written_escaped() {
        let written = Node {
            name: "a\u{1f}b\u{1}c".to_string(),
            ..node()
        }
        .render();
        assert!(written.contains("\"a\\u001fb\\u0001c\""), "{written}");
        assert!(
            !written.chars().any(|c| (c as u32) < 0x20 && c != '\n'),
            "{written}"
        );
    }

    #[test]
    fn backspace_and_form_feed_escapes_are_the_characters_not_the_letters() {
        let parsed = Node::parse("{\"address\": \"a\", \"name\": \"x\\by\\fz\"}").unwrap();
        assert_eq!(parsed.name, "x\u{8}y\u{c}z");
    }

    #[test]
    fn a_key_given_twice_has_its_last_value_as_json_parsers_read_it() {
        let parsed = Node::parse(
            "{\"address\": \"10.0.0.1\", \"model_port\": 9000, \"address\": \"10.0.0.2\"}",
        )
        .unwrap();
        assert_eq!(parsed.address, "10.0.0.2");
        assert_eq!(parsed.model_port, 9000);
    }

    #[test]
    fn a_missing_or_unreadable_node_file_remembers_nothing() {
        let dir = std::env::temp_dir().join(format!("ragon-node-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(NODE_FILE);
        assert_eq!(remembered_at(&path), None);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(remembered_at(&path), None);
        std::fs::write(&path, node().render()).unwrap();
        assert_eq!(remembered_at(&path), Some(node()));
        assert_eq!(remembered_at(&dir), None, "a folder is not the file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_file_round_trips() {
        let text = node().render();
        assert!(text.starts_with("{\n  \"node\": \"7c1e0c7a-"));
        assert!(text.ends_with("\"last_seen\": \"2015-10-02T09:10:04+01:00\"\n}\n"));
        assert_eq!(Node::parse(&text), Some(node()));
    }

    #[test]
    fn what_a_node_does_not_share_is_absent_not_zero() {
        let unshared = Node {
            web_port: None,
            search_port: None,
            ..node()
        };
        let text = unshared.render();
        assert!(!text.contains("web_port") && !text.contains("search_port"));
        assert_eq!(Node::parse(&text), Some(unshared.clone()));
        assert_eq!(unshared.search_url(), None);
        assert_eq!(unshared.web_url(), None);
        assert_eq!(
            Node::parse("{\"address\": \"10.0.0.2\", \"search_port\": 0, \"web_port\": null}")
                .and_then(|n| n.search_port),
            None
        );
    }

    #[test]
    fn urls_use_the_address_and_bracket_ipv6() {
        assert_eq!(node().model_url(), "http://192.168.50.105:8000");
        assert_eq!(
            node().search_url().as_deref(),
            Some("http://192.168.50.105:8888")
        );
        assert_eq!(
            node().web_url().as_deref(),
            Some("http://192.168.50.105:3000")
        );
        let v6 = Node {
            address: "fe80::1%wlan0".to_string(),
            ..node()
        };
        assert_eq!(v6.model_url(), "http://[fe80::1%wlan0]:8000");
        let named = Node {
            address: "spark.lan".to_string(),
            ..node()
        };
        assert_eq!(named.model_url(), "http://spark.lan:8000");
    }

    #[test]
    fn a_file_set_by_hand_needs_only_an_address() {
        let parsed = Node::parse("{ \"address\" : \"10.0.0.2\" }");
        assert_eq!(
            parsed.as_ref().map(|n| n.model_port),
            Some(DEFAULT_MODEL_PORT)
        );
        assert_eq!(parsed.as_ref().map(|n| n.node.as_str()), Some(""));
    }

    #[test]
    fn anything_that_is_not_the_file_is_refused() {
        for text in [
            "",
            "[]",
            "{",
            "{\"address\": \"\"}",
            "{\"name\": \"x\"}",
            "{\"address\": {\"a\": 1}}",
            "{\"address\": \"a\"} x",
        ] {
            assert_eq!(Node::parse(text), None, "{text}");
        }
    }

    #[test]
    fn strings_with_quotes_and_escapes_survive() {
        let odd = Node {
            name: "a \"b\" \\ c\n".to_string(),
            ..node()
        };
        assert_eq!(Node::parse(&odd.render()), Some(odd));
    }

    #[test]
    fn a_node_never_uses_a_remembered_node_and_a_client_without_one_stays_on_loopback() {
        assert_eq!(remote_node_from(true, Some(node())), None);
        assert_eq!(remote_node_from(false, None), None);
        assert_eq!(remote_node_from(false, Some(node())), Some(node()));
    }

    #[test]
    fn a_pinned_node_of_a_cluster_stands_for_its_primary() {
        let primary = node();
        let id = primary.node.clone();
        let pinned = remote_node_pinned(Some("spark-9"), false, Some(primary.clone())).unwrap();
        assert_eq!(pinned.address, "spark-9.local");
        let led = |known| its_primary(pinned.clone(), known, |_| Some(id.clone()));
        assert_eq!(led(Some(primary.clone())), primary);
        // The primary is not known here: the name leads nowhere, and never to the node or loopback.
        for known in [
            None,
            Some(Node {
                node: "another".to_string(),
                ..primary.clone()
            }),
        ] {
            let nowhere = led(known);
            assert!(
                nowhere.search_url().unwrap().contains(".invalid:"),
                "{nowhere:?}"
            );
            assert!(
                nowhere.name.contains("spark-9 is a node"),
                "{}",
                nowhere.name
            );
        }
        assert_eq!(its_primary(pinned.clone(), Some(primary), |_| None), pinned);
    }

    /// Trackers #1604, #1830 and #1868. The launcher and the scheduler both ask here.
    #[test]
    fn a_configured_address_is_asked_who_it_is_below_its_path_and_over_tls_first() {
        // The configured address, then the bases asked in their order.
        let table = "
            http://node.example            https://node.example             http://node.example
            HTTP://node.example/           https://node.example             http://node.example
            http://node.example:           https://node.example             http://node.example
            http://node.example:80/team    https://node.example:80/team     http://node.example:80/team
            http://node.example/team       https://node.example/team        http://node.example/team
            http://node.example/a/team//   https://node.example/a/team      http://node.example/a/team
            http://node.example:8000/v1/?a=/b#c/  https://node.example:8000/v1  http://node.example:8000/v1
            http://node.example./          https://node.example.            http://node.example.
            http://node.example.:8000/team https://node.example.:8000/team  http://node.example.:8000/team
            http://[2001:db8::7]           https://[2001:db8::7]            http://[2001:db8::7]
            http://[2001:db8::7]:8000/team https://[2001:db8::7]:8000/team  http://[2001:db8::7]:8000/team
            http://user:password@h/team    https://h/team                   http://h/team
            https://node.example/          https://node.example
            https://node.example/team/     https://node.example/team
            https://user:password@h:1/team https://h:1/team
            http://localhost/team          https://localhost:80/team        http://localhost/team
            http://localhost.              https://localhost.:80            http://localhost.
            http://[::1]                   https://[::1]:80                 http://[::1]
            http://[::1]:8000/             https://[::1]:8000               http://[::1]:8000";
        for row in table.lines().skip(1) {
            let mut row = row.split_whitespace();
            let host = row.next().unwrap();
            let asked: Vec<String> = row.map(|base| format!("{base}/ragon/v1/info")).collect();
            assert_eq!(info_urls(&format!(" {host} ")), asked, "{host}");
        }
        for none in ["", "node.example", "ftp://node.example", "http:///team"] {
            assert!(info_urls(none).is_empty(), "{none}");
        }
        assert_eq!(over_tls("HTTP://h:1/a/").as_deref(), Some("https://h:1/a"));
        assert_eq!(over_tls("https://h"), None);
    }

    /// Tracker #2047.
    #[test]
    fn the_door_of_a_machine_is_its_https_port_and_nothing_of_a_proxy() {
        for (host, door) in [
            ("http://192.0.2.7:8000", "https://192.0.2.7"),
            (" HTTP://box.local:8000/ ", "https://box.local"),
            ("https://box.local:8000", "https://box.local"),
            ("http://[2001:db8::7]:8000", "https://[2001:db8::7]"),
        ] {
            assert_eq!(door_of(host).as_deref(), Some(door), "{host}");
        }
        for none in [
            "http://localhost:8000",
            "http://127.0.0.1:8000",
            "http://[::1]:8000",
            "http://box.local",
            "http://[2001:db8::7]",
            "https://box.local:443",
            "https://models.example:8443/team",
            "http://user:password@box.local:8000",
            "ftp://box.local:8000",
            "",
        ] {
            assert_eq!(door_of(none), None, "{none}");
        }
    }

    /// Tracker #2047: a primary at home stays the one on the LAN when only its door is open there.
    #[test]
    fn a_closed_model_port_does_not_send_a_client_at_home_over_the_vpn() {
        let listen = || std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = |listener: &std::net::TcpListener| listener.local_addr().unwrap().port();
        let (door, search) = (listen(), listen());
        // One end of a connection: its port is taken, and nobody listens there.
        let held = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        let closed = held.local_addr().unwrap().port();
        let at = |search_port| Node {
            address: "127.0.0.1".to_string(),
            model_port: closed,
            search_port,
            ..Node::default()
        };
        assert!(lan_answers_on(&at(Some(port(&search))), port(&door)));
        assert!(!lan_answers_on(&at(None), port(&door)));
        assert!(!lan_answers_on(&at(Some(port(&search))), closed));
    }

    /// Tracker #1875. The launcher and the scheduler both judge a name by this.
    #[test]
    fn an_overlay_name_is_known_by_its_domain_its_form_or_the_remembered_node() {
        let remembered = Node {
            remote: "Box.VPN.example".to_string(),
            ..Node::default()
        };
        let known = |host: &str| is_overlay_name(host, Some(&remembered));
        for name in [
            "box.vpn.example",
            "BOX.vpn.example.",
            "any.netbird.selfhosted",
            "any.netbird.selfhosted.",
            "ragon-0123abcd-ef01.corp.example",
            "RAGON-0123ABCD-EF01.corp.example.",
        ] {
            assert!(known(name), "{name}");
        }
        for name in [
            "",
            "192.0.2.7",
            "2001:db8::7",
            "spark.local",
            "box.vpn.example.org",
            "netbird.selfhosted",
            "ragon-nothex.corp.example",
        ] {
            assert!(!known(name), "{name}");
        }
        assert!(!is_overlay_name("box.vpn.example", None));
        assert!(!is_overlay_name("", Some(&Node::default())), "it has none");
    }

    /// Tracker #1927: named by [`PIN_ENV`], as for the same saved name.
    #[test]
    fn a_machine_named_by_a_remembered_overlay_name_is_known_by_it_before_it_is_asked() {
        let node = |id: &str, remote: &str| Node {
            node: id.to_string(),
            address: "192.0.2.7".to_string(),
            remote: remote.to_string(),
            ..node()
        };
        let remembered = node("7c1e0c7a-aaaa", "box.vpn.example");
        let session = node("0c7a7c1e-bbbb", "desk.vpn.example").render_line();
        // Whether it counts as this machine's primary or not, and also in a session that went elsewhere.
        for primary in [None, Some("7c1e0c7a-aaaa"), Some("0c7a7c1e-bbbb"), Some("")] {
            for (pin, session) in [
                ("box.vpn.example", None),
                ("Box.VPN.example.", None),
                ("box.vpn.example", Some(session.as_str())),
                ("desk.vpn.example", Some(session.as_str())),
                ("box.vpn.example", Some(SESSION_OWN)),
            ] {
                let mut asked = None;
                let used = node_beside(
                    Some(pin),
                    session,
                    true,
                    primary,
                    Some(remembered.clone()),
                    |node| {
                        asked = Some(is_overlay_name(&node.address, Some(node)));
                        None
                    },
                );
                assert_eq!(asked, Some(true), "{pin} {primary:?} {session:?}");
                assert_eq!(used.unwrap().address, pin, "as it was typed");
            }
        }
        // Any other name is asked as before.
        node_beside(
            Some("other.example"),
            None,
            false,
            None,
            Some(remembered),
            |node| {
                assert!(node.remote.is_empty() && !is_overlay_name(&node.address, Some(node)));
                None
            },
        );
    }

    #[test]
    fn a_machine_says_which_primary_it_follows() {
        let answer =
            |body: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{body}");
        let serve_with = |answer: String, spawn_delay: Duration, chunk: usize| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let model_port = listener.local_addr().unwrap().port();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
            let served = std::thread::spawn(move || {
                if !spawn_delay.is_zero() {
                    std::thread::sleep(spawn_delay);
                }
                ready_tx.send(()).unwrap();
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.set_read_timeout(Some(WHO_WAIT));
                let mut request = Vec::new();
                let mut part = vec![0u8; chunk];
                loop {
                    let read = stream.read(&mut part).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&part[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                stream.write_all(answer.as_bytes()).unwrap();
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let _ = stream.read(&mut [0u8; 64]);
                String::from_utf8_lossy(&request).to_string()
            });
            ready_rx.recv().unwrap();
            let at = Node {
                address: "127.0.0.1".to_string(),
                model_port,
                ..Node::default()
            };
            let said = follows(&at);
            assert!(
                served
                    .join()
                    .unwrap()
                    .starts_with("GET /ragon/v1/info HTTP/1.1\r\n")
            );
            said
        };
        let serve = |answer: String| serve_with(answer, Duration::ZERO, 1024);
        let member = answer(
            r#"{"node_id": "b", "primary_id": null, "accounts": false, "follows": "11111111-aaaa"}"#,
        );
        assert_eq!(serve(member.clone()).as_deref(), Some("11111111-aaaa"));
        assert_eq!(
            serve_with(member.clone(), Duration::ZERO, 32).as_deref(),
            Some("11111111-aaaa"),
            "segmented request read must not reset the answer on Windows"
        );
        assert_eq!(
            serve_with(member, WHO_WAIT + Duration::from_millis(200), 1024).as_deref(),
            Some("11111111-aaaa"),
            "slow OS thread startup before accept must not eat WHO_WAIT"
        );
        // A node older than `follows`: its accounts are another machine's.
        let older = answer(r#"{"node_id": "b", "primary_id": "11111111-aaaa"}"#);
        assert_eq!(serve(older).as_deref(), Some("11111111-aaaa"));
        for other in [
            answer(r#"{"node_id": "a", "primary_id": "a"}"#),
            answer(r#"{"follows": null}"#),
            // It says that it follows nobody: whose accounts it names does not count.
            answer(r#"{"node_id": "b", "primary_id": "11111111-aaaa", "follows": null}"#),
            answer(r#"{"node_id": "b", "primary_id": "11111111-aaaa", "follows": ""}"#),
            answer(r#"{"node_id": "b", "follows": "a/b"}"#),
            "HTTP/1.1 404 Not Found\r\n\r\n{\"follows\": \"a\"}".to_string(),
        ] {
            assert_eq!(serve(other.clone()), None, "{other}");
        }
        assert_eq!(
            follows(&Node {
                model_port: 9,
                ..enrolled().via_overlay()
            }),
            None
        );
    }

    #[test]
    fn a_node_that_follows_a_primary_is_a_client_of_that_primary_only() {
        let id = node().node;
        assert_eq!(as_client(true, None, Some(node())), (true, Some(node())));
        assert_eq!(
            as_client(true, Some(&id), Some(node())),
            (false, Some(node()))
        );
        assert_eq!(
            as_client(true, Some("another"), Some(node())),
            (false, None)
        );
        // Its primary has no name here, and neither has a node that was saved by address.
        let by_address = Node {
            node: String::new(),
            ..node()
        };
        assert_eq!(as_client(true, Some(""), Some(by_address)), (false, None));
    }

    /// Tracker #1822: the launcher refuses here with the primary's id, and so does what runs without it.
    #[test]
    fn a_named_primary_that_is_not_remembered_leads_nowhere_and_is_named() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b002";
        let beside = |pin, session, primary, remembered| {
            node_beside(pin, session, true, primary, remembered, |_| None)
        };
        // Nothing is remembered, or a machine that is not the primary.
        for remembered in [None, Some(node())] {
            for session in [None, Some(""), Some("not a node")] {
                let nowhere = beside(None, session, Some(id), remembered.clone());
                let nowhere = nowhere.expect("never loopback");
                assert!(nowhere.leads_nowhere(), "{nowhere:?}");
                assert_eq!(nowhere.node, id);
                assert!(
                    nowhere.name.contains("primary node-7c1e0c7a"),
                    "{nowhere:?}"
                );
                assert!(nowhere.search_url().unwrap().contains(".invalid:"));
            }
        }
        // What was named for this command or this session stays.
        let pinned = beside(Some("192.0.2.7"), None, Some(id), None).unwrap();
        assert_eq!(pinned.address, "192.0.2.7");
        let session = node().render_line();
        assert_eq!(beside(None, Some(&session), Some(id), None), Some(node()));
        assert_eq!(beside(None, Some(SESSION_OWN), Some(id), None), None);
        // A single machine, and the primary itself, follow nobody: their own server.
        assert_eq!(beside(None, None, None, None), None);
    }

    /// Tracker #1742: search and the scheduler run without the launcher, which refuses here.
    #[test]
    fn a_program_on_a_machine_whose_primary_cannot_be_told_never_uses_this_machine() {
        let beside =
            |pin, session| node_beside(pin, session, true, Some(""), Some(node()), |_| None);
        for session in [None, Some(""), Some("not a node")] {
            let nowhere = beside(None, session).expect("never loopback");
            assert!(nowhere.address.ends_with(".invalid"), "{nowhere:?}");
            assert!(
                nowhere.name.contains("pair this machine again"),
                "{nowhere:?}"
            );
            assert!(nowhere.search_port.is_some());
        }
        // Whoever says where to go is followed: one command's name, or the launcher's session.
        assert_eq!(
            beside(Some("192.0.2.9"), None).unwrap().address,
            "192.0.2.9"
        );
        let session = node().render_line();
        assert_eq!(beside(None, Some(&session)), Some(node()));
        assert_eq!(beside(None, Some(SESSION_OWN)), None);
        // A primary that is known by its id, and a machine that follows nobody, as before.
        let id = node().node;
        assert_eq!(
            node_beside(None, None, true, Some(&id), Some(node()), |_| None),
            Some(node())
        );
        assert_eq!(
            node_beside(None, None, true, None, Some(node()), |_| None),
            None
        );
    }

    #[test]
    fn the_sessions_node_stands_in_for_the_remembered_one_and_for_this_machine_below_a_pin() {
        let picked = Node {
            node: "2222bbbb".to_string(),
            name: "spark-2".to_string(),
            address: "192.168.1.21".to_string(),
            web_port: Some(3100),
            remote: "ragon-2222bbbb.netbird.selfhosted".to_string(),
            ..node()
        };
        let line = picked.render_line();
        assert!(!line.contains('\n'), "{line}");
        assert_eq!(session_node_from(Some(&line)), Some(picked.clone()));
        assert_eq!(
            remote_node_in_session(None, false, Some(&line), Some(node())),
            Some(picked.clone())
        );
        assert_eq!(
            remote_node_in_session(None, false, Some(&line), None),
            Some(picked.clone())
        );
        // A node that serves itself, whose session was pointed at another (tracker #1593).
        assert_eq!(
            remote_node_in_session(None, true, Some(&line), Some(node())),
            Some(picked.clone())
        );
        assert_eq!(remote_node_in_session(None, true, None, Some(node())), None);
        // A session with this machine's own server, whatever is remembered.
        for is_node in [true, false] {
            assert_eq!(
                remote_node_in_session(None, is_node, Some(SESSION_OWN), Some(node())),
                None
            );
        }
        assert_eq!(
            remote_node_in_session(Some("gx10-1a2b"), true, Some(SESSION_OWN), Some(node())),
            Some(node())
        );
        // A pin names a node for one command, the session's included.
        assert_eq!(
            remote_node_in_session(Some("spark-2"), false, Some(&line), Some(node())),
            Some(picked)
        );
        assert_eq!(
            remote_node_in_session(Some("spark-1"), false, Some(&line), Some(node()))
                .map(|n| n.address),
            Some("spark-1.local".to_string())
        );
        // Unset, empty or not a node's text: the remembered node, as before.
        for text in [None, Some(""), Some("spark-2"), Some("{}")] {
            assert_eq!(
                remote_node_in_session(None, false, text, Some(node())),
                Some(node())
            );
        }
    }

    #[test]
    fn a_line_break_in_a_value_survives_the_one_line_rendering() {
        let odd = Node {
            name: "a \"b\"\n c ".to_string(),
            ..node()
        };
        assert_eq!(Node::parse(&odd.render_line()), Some(odd));
    }

    #[test]
    fn the_quickest_node_to_answer_is_picked_and_a_silent_one_never() {
        let ms = |n: u64| Some(Duration::from_millis(n));
        assert_eq!(
            least_loaded(&[("a", ms(90)), ("b", ms(12)), ("c", ms(40))]),
            Some(1)
        );
        assert_eq!(least_loaded(&[("a", None), ("b", ms(500))]), Some(1));
        assert_eq!(least_loaded(&[("a", None), ("b", None)]), None);
        assert_eq!(least_loaded(&[]), None);
        // A tie goes to the smaller id, whatever order the answers came in.
        assert_eq!(least_loaded(&[("bbbb", ms(20)), ("aaaa", ms(20))]), Some(1));
        assert_eq!(least_loaded(&[("aaaa", ms(20)), ("bbbb", ms(20))]), Some(0));
    }

    const WIFI_ONLY: &str = "wlP9s9:wifi:connected\np2p-dev-wlP9s9:wifi-p2p:disconnected\nenP7s7:ethernet:unavailable\nlo:loopback:connected (externally)\n";
    const ETHERNET_ONLY: &str =
        "enP7s7:ethernet:connected\nwlP9s9:wifi:disconnected\nlo:loopback:connected (externally)\n";

    /// A machine's nmcli and iw, answered from strings: (listing, connection, setting, radio).
    /// `None` for a program that is missing or fails.
    fn machine(
        listing: Option<&'static str>,
        connection: &'static str,
        setting: &'static str,
        radio: Option<&'static str>,
    ) -> impl Fn(&[&str]) -> Option<String> {
        move |argv: &[&str]| -> Option<String> {
            match argv {
                ["nmcli", "-t", ..] => listing.map(String::from),
                [
                    "nmcli",
                    "-g",
                    "GENERAL.CONNECTION",
                    "device",
                    "show",
                    "wlP9s9",
                ] => Some(format!("{connection}\n")),
                [
                    "nmcli",
                    "-g",
                    "802-11-wireless.powersave",
                    "connection",
                    "show",
                    name,
                ] if *name == connection => Some(format!("{setting}\n")),
                ["iw", "dev", "wlP9s9", "get", "power_save"] => {
                    radio.map(|state| format!("Power save: {state}\n"))
                }
                _ => panic!("unexpected reading {argv:?}"),
            }
        }
    }

    #[test]
    fn only_connected_wifi_devices_are_read() {
        assert_eq!(
            connected_wifi_devices(WIFI_ONLY),
            vec!["wlP9s9".to_string()]
        );
        assert!(connected_wifi_devices(ETHERNET_ONLY).is_empty());
        assert!(connected_wifi_devices("").is_empty());
        assert_eq!(
            connected_wifi_devices("wlan0:wifi:connected (externally)\n"),
            vec!["wlan0".to_string()]
        );
    }
    #[test]
    fn a_wifi_line_without_a_device_name_is_skipped() {
        assert!(connected_wifi_devices(":wifi:connected\n").is_empty());
    }

    #[test]
    fn the_radio_says_on_off_or_nothing() {
        assert_eq!(radio_power_save("Power save: on\n"), Some(true));
        assert_eq!(radio_power_save("Power save: off"), Some(false));
        assert_eq!(
            radio_power_save("command failed: Operation not supported (-95)"),
            None
        );
        assert_eq!(radio_power_save(""), None);
    }

    #[test]
    fn wifi_saving_power_gets_one_hint_with_both_commands() {
        for setting in ["default", "enable", "3", "unknown"] {
            let found = wifi_interfaces_with(&machine(
                Some(WIFI_ONLY),
                "TP-Link_DA74",
                setting,
                Some("on"),
            ));
            assert_eq!(found.len(), 1, "{setting}");
            let hint = wifi_hint_from(&found).expect("a hint");
            assert!(!hint.contains('\n'), "one line: {hint}");
            assert!(
                hint.starts_with("Hint: Wi-Fi power saving is on for wlP9s9 (TP-Link_DA74)"),
                "{hint}"
            );
            assert!(hint.ends_with(
                "Turn it off: sudo nmcli connection modify TP-Link_DA74 802-11-wireless.powersave 2 \
                 && sudo iw dev wlP9s9 set power_save off"
            ), "{hint}");
        }
    }

    #[test]
    fn power_saving_off_for_good_and_now_gets_no_hint() {
        for setting in ["disable", "2", "2 (disable)"] {
            let found =
                wifi_interfaces_with(&machine(Some(WIFI_ONLY), "home", setting, Some("off")));
            assert_eq!(wifi_hint_from(&found), None, "{setting}");
        }
        // iw missing or silent: the setting decides.
        let found = wifi_interfaces_with(&machine(Some(WIFI_ONLY), "home", "disable", None));
        assert_eq!(found[0].radio, None);
        assert_eq!(wifi_hint_from(&found), None);
    }
    #[test]
    fn the_powersave_setting_is_one_whole_word_in_any_case_and_blank_is_unknown() {
        let with = |setting: &str| WifiInterface {
            device: "wlP9s9".to_string(),
            connection: "home".to_string(),
            setting: setting.to_string(),
            radio: None,
        };
        for setting in ["DISABLE", "Disable", "2 (DISABLE)"] {
            assert!(with(setting).setting_off(), "{setting}");
        }
        for setting in ["disabled", "20", "22 (unknown)"] {
            assert!(!with(setting).setting_off(), "{setting}");
        }
        let found = wifi_interfaces_with(&machine(Some(WIFI_ONLY), "home", "", Some("off")));
        assert_eq!(found[0].setting, "unknown");
    }

    #[test]
    fn each_half_of_the_fix_is_named_only_when_it_is_needed() {
        // Set, not yet reconnected: the radio still sleeps.
        let set = wifi_hint_from(&wifi_interfaces_with(&machine(
            Some(WIFI_ONLY),
            "home",
            "disable",
            Some("on"),
        )))
        .unwrap();
        assert!(
            set.ends_with("Turn it off: sudo iw dev wlP9s9 set power_save off"),
            "{set}"
        );
        // Awake now, but it comes back at the next reconnect; iw cannot say.
        let unset = wifi_hint_from(&wifi_interfaces_with(&machine(
            Some(WIFI_ONLY),
            "home",
            "default",
            None,
        )))
        .unwrap();
        assert!(
            unset.ends_with(
                "Turn it off: sudo nmcli connection modify home 802-11-wireless.powersave 2"
            ),
            "{unset}"
        );
    }

    #[test]
    fn a_pin_of_ones_own_that_names_the_primary_is_enough_and_the_service_fills_every_gap() {
        let home = std::env::temp_dir().join(format!("ragon-own-primary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let settings = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let beside = |service: Option<&str>| {
            let role = own_role_beside(true, Some(&home), || Some(service.map(str::to_string)));
            role.primary.unwrap_or("nobody".into())
        };
        for said in [None, Some(""), Some("theirs")] {
            assert_eq!(beside(said), said.unwrap_or("nobody"));
        }
        std::fs::write(&settings, r#"{"primary": "mine"}"#).unwrap();
        assert_eq!(beside(Some("theirs")), "mine");
        let _ = std::fs::remove_dir_all(&home);
        let theirs = own_role_beside(true, None, || Some(Some("theirs".into())));
        assert_eq!(theirs.primary.as_deref(), Some("theirs"));
    }

    /// Tracker #2004: a second login of a Mac node, whose id is in the home of the service.
    #[test]
    fn a_machine_with_a_nodes_service_is_a_node_for_an_account_without_its_id() {
        let role = |is_node, service: ServiceSays| {
            let role = own_role_beside(is_node, None, || service);
            (role.is_node, role.primary)
        };
        let leads = |(is_node, primary): (bool, Option<String>)| {
            let remembered = Node {
                node: "another".into(),
                address: "192.0.2.3".into(),
                ..Node::default()
            };
            node_beside(
                None,
                None,
                is_node,
                primary.as_deref(),
                Some(remembered),
                |_| None,
            )
            .map(|node| node.address)
        };
        assert_eq!(role(false, None), (false, None), "a client");
        assert_eq!(leads(role(false, None)).as_deref(), Some("192.0.2.3"));
        assert_eq!(role(true, None), (true, None), "a node without a service");
        assert_eq!(role(false, Some(None)), (true, None), "it follows nobody");
        assert_eq!(leads(role(false, Some(None))), None, "its own server");
        for id in ["", "theirs"] {
            let paired = role(false, Some(Some(id.into())));
            assert_eq!(paired, (true, Some(id.to_string())));
            assert_eq!(leads(paired).as_deref(), Some("primary-not-known.invalid"));
        }
    }

    #[test]
    fn a_connection_name_is_quoted_for_the_shell() {
        let hint = wifi_hint_from(&wifi_interfaces_with(&machine(
            Some(WIFI_ONLY),
            "Bob's Wi-Fi",
            "default",
            Some("off"),
        )))
        .unwrap();
        assert!(hint.contains("on for wlP9s9 (Bob's Wi-Fi)"), "{hint}");
        assert!(
            hint.ends_with(
                "sudo nmcli connection modify 'Bob'\\''s Wi-Fi' 802-11-wireless.powersave 2"
            ),
            "{hint}"
        );
        assert_eq!(shell_quote("TP-Link_DA74"), "TP-Link_DA74");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("$(x)"), "'$(x)'");
    }

    #[test]
    fn no_networkmanager_or_no_wifi_says_nothing() {
        assert!(wifi_interfaces_with(&machine(None, "home", "default", Some("on"))).is_empty());
        assert!(
            wifi_interfaces_with(&machine(Some(ETHERNET_ONLY), "home", "default", Some("on")))
                .is_empty()
        );
        // A Wi-Fi device with no connection named is skipped, not guessed at.
        assert!(
            wifi_interfaces_with(&machine(Some(WIFI_ONLY), "", "default", Some("on"))).is_empty()
        );
        assert_eq!(wifi_hint_from(&[]), None);
    }

    #[test]
    fn a_missing_program_is_none_and_never_an_error() {
        assert_eq!(read_command(&["ragon-no-such-program-for-a-test"]), None);
        assert_eq!(read_command(&[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn output_larger_than_a_pipe_buffer_is_read_whole() {
        // A child blocks on a full pipe until someone reads it, so it must not wait for the exit.
        let started = Instant::now();
        let output = read_command(&["head", "-c", "200000", "/dev/zero"]);
        assert_eq!(output.map(|text| text.len()), Some(200_000));
        assert!(started.elapsed() < WIFI_READ_TIMEOUT);
    }

    #[test]
    fn an_empty_id_file_does_not_make_a_node() {
        let dir = std::env::temp_dir().join(format!("ragon-node-locator-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("node-id");
        assert!(!is_node_at(&path));
        let _ = std::fs::write(&path, "\n");
        assert!(!is_node_at(&path));
        let _ = std::fs::write(&path, "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001\n");
        assert!(is_node_at(&path));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_windows_node_service_home_is_under_program_data() {
        assert_eq!(service_home(false, Some("D:/PD".into())), None);
        assert_eq!(
            service_home(true, Some("D:/PD".into())),
            Some(PathBuf::from("D:/PD").join("Ragon").join("web"))
        );
        assert!(
            service_home(true, None)
                .unwrap()
                .starts_with(r"C:\ProgramData")
        );
    }

    /// Tracker #1558. Clients take a machine without `role=node` for one that serves them.
    #[test]
    fn a_pin_that_names_nobody_is_announced_as_a_node_of_an_unnamed_primary() {
        let home = std::env::temp_dir().join(format!("ragon-announced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let pin = home.join(".config/dreamference/primary-jwt.pub.pem");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        let said = || announced_primary(&home);
        assert_eq!(said(), None, "no pin: it serves clients itself");

        std::fs::write(&pin, "Primary-Node: node-a\n-----BEGIN PUBLIC KEY-----\n").unwrap();
        assert_eq!(said().as_deref(), Some("node-a"));
        for broken in [
            "",
            "Primary-Node: a/b\n",
            "Primary-Node: abc", // cut off inside the id: whose it was cannot be told
            "-----BEGIN PUBLIC KEY-----\n",
        ] {
            std::fs::write(&pin, broken).unwrap();
            assert_eq!(said().as_deref(), Some(""), "{broken}");
        }
        std::fs::write(&pin, [0xff, 0xfe]).unwrap();
        assert_eq!(said().as_deref(), Some(""), "not text");
        // A folder in its place cannot be read, not even by root.
        std::fs::remove_file(&pin).unwrap();
        std::fs::create_dir(&pin).unwrap();
        assert_eq!(said().as_deref(), Some(""), "unreadable");

        let settings = home.join(".config/dreamference/node-advertise.json");
        std::fs::write(&settings, "{\"auth\": \"primary\"}\n").unwrap();
        assert_eq!(said(), None, "a primary");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn node_role_reads_every_role_shape_and_pin_wins() {
        let home = std::env::temp_dir().join(format!("ragon-node-role-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(node_role(&home), NodeRole::Single);

        let file = home.join(".config/dreamference/node-advertise.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();

        std::fs::write(&file, "{\"advertise\": true, \"web\": true}\n").unwrap();
        assert_eq!(node_role(&home), NodeRole::Single);

        std::fs::write(&file, "{\"advertise\": true, \"auth\": \"primary\"}\n").unwrap();
        assert_eq!(node_role(&home), NodeRole::Primary);

        let pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        std::fs::write(&file, format!("{{\"primary\": \"{pin}\"}}\n")).unwrap();
        assert_eq!(
            node_role(&home),
            NodeRole::Secondary {
                primary_id: pin.to_string()
            }
        );

        std::fs::write(
            &file,
            format!("{{\"auth\": \"primary\", \"primary\": \"{pin}\"}}\n"),
        )
        .unwrap();
        assert_eq!(
            node_role(&home),
            NodeRole::Secondary {
                primary_id: pin.to_string()
            }
        );

        for broken in [
            "{broken",
            "[true]",
            "\"primary\"",
            "{\"auth\": \"primary\",}",
        ] {
            assert_eq!(parse_node_role(broken), None, "{broken}");
            std::fs::write(&file, broken).unwrap();
            assert_eq!(node_role(&home), NodeRole::Single, "{broken}");
        }

        // Excessive nesting (>32 levels) warns and returns Single.
        let ok_depth = format!("{{\"a\": {}{}}}", "[".repeat(32), "]".repeat(32));
        assert_eq!(parse_node_role(&ok_depth), Some(NodeRole::Single));
        let scalar_too_deep = format!("{{\"a\": {}0{}}}", "[".repeat(32), "]".repeat(32));
        assert_eq!(parse_node_role(&scalar_too_deep), None);
        let too_deep = format!("{{\"a\": {}{}}}", "[".repeat(33), "]".repeat(33));
        assert_eq!(parse_node_role(&too_deep), None);
        std::fs::write(&file, &too_deep).unwrap();
        assert_eq!(node_role(&home), NodeRole::Single);

        // A node without Python keeps its primary only with the key it pinned.
        let key = home.join(".config/dreamference/primary-jwt.pub.pem");
        std::fs::write(&file, "{\"advertise\": true}\n").unwrap();
        std::fs::write(
            &key,
            format!("Primary-Node: {pin}\n-----BEGIN PUBLIC KEY-----\n"),
        )
        .unwrap();
        assert_eq!(pinned_primary(&home).as_deref(), Some(pin));
        let without_python = cfg!(any(windows, target_os = "macos"));
        assert_eq!(
            own_primary_at(&home).as_deref(),
            without_python.then_some(pin)
        );
        for other in [
            "-----BEGIN PUBLIC KEY-----\n",
            "Primary-Node: \n",
            "Primary-Node: a/b\n",
            "Primary-Node: abc",
            "",
        ] {
            std::fs::write(&key, other).unwrap();
            // Paired, though with whom cannot be told: never a machine that serves itself.
            assert_eq!(
                own_primary_at(&home).as_deref(),
                without_python.then_some(""),
                "{other}"
            );
        }
        std::fs::remove_file(&key).unwrap();
        assert_eq!(own_primary_at(&home), None, "not paired");
        std::fs::write(&file, format!("{{\"primary\": \"{pin}\"}}\n")).unwrap();
        assert_eq!(own_primary_at(&home).as_deref(), Some(pin));

        // Replacing the file with a directory forces an unreadable io::Error even when run as root.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert_eq!(node_role(&home), NodeRole::Single);

        assert_eq!(short_node_id(pin), "node-7c1e0c7a");
        assert_eq!(short_node_id("node-7c1e0c7a"), "node-7c1e0c7a");
        assert_eq!(short_node_id("host.local"), "node-unknown");
        assert_eq!(short_node_id("short"), "node-unknown");
        assert_eq!(short_node_id("deadbeef.local"), "node-unknown");
        assert_eq!(
            clean_display_node_name("primary-box").as_deref(),
            Some("primary-box")
        );
        assert_eq!(clean_display_node_name("primary-box.local"), None);
        assert_eq!(clean_display_node_name("192.0.2.10"), None);
        assert_eq!(clean_display_node_name("fe80::1"), None);

        let _ = std::fs::remove_dir_all(&home);
    }
}
