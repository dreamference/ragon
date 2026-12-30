//! Local traffic never goes through a proxy (specs/DREAMFERENCE_RAGON_EGRESS.md §11).
//!
//! An `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` left in a shell would also send the requests to
//! the model server and to the loopback services (SearXNG, Gmail, the code index) to that proxy:
//! at best a detour, at worst a refusal that looks like a dead server, or the prompt leaving the
//! machine. `NO_PROXY` is the one channel every client here reads: Codex for each request
//! (`NO_PROXY`, then `no_proxy`: upstream's `http-client/src/outbound_proxy.rs`), `ragon-search`
//! and `ragon-fetch` (`no_proxy`, then `NO_PROXY`), reqwest in the launcher, and Python's
//! `requests` and `urllib` in anything a session runs. Upstream Codex has no per-provider proxy
//! setting, so the variable is the way. Both spellings are set, each to the union of what either
//! held and the local hosts, because the two readers prefer opposite ones.

use std::collections::HashSet;

use ragon_remote_node::primary_trust::Trust;

/// The names this machine answers to, always exempt.
pub const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// Adds loopback and the model server's host to `NO_PROXY` and `no_proxy`.
///
/// Called from `home::use_ragon_home`, first thing in Codex's `main()`, before any other thread
/// exists: the only point at which setting a variable is sound. The model server is not resolved
/// yet, so the hosts are the ones known without a browse: `DREAMFERENCE_VLLM_HOST` or `vllm_host`,
/// and the remembered node. A node found by a browse for the first time is remembered before Codex
/// starts, so it is exempt from the next start on; the launcher's own requests to it never use a
/// proxy (`direct_client`).
pub fn export() {
    let mut hosts: Vec<String> = Vec::new();
    hosts.extend(crate::configured_vllm_host());
    if let Some(node) = ragon_node_locator::remembered() {
        hosts.extend(node_urls(&node));
        // Its overlay name too (remote access): requests to it must not go to a proxy either.
        if node.overlay_name_is_its_own() {
            hosts.push(node.via_overlay().model_url());
        }
    }
    let upper = std::env::var("NO_PROXY").ok();
    let lower = std::env::var("no_proxy").ok();
    let merged = merged(upper.as_deref(), lower.as_deref(), &hosts);
    // SAFETY: see above; no other thread can be reading the environment yet.
    unsafe {
        std::env::set_var("NO_PROXY", &merged);
        std::env::set_var("no_proxy", &merged);
    }
}

/// The URLs `node` is reached at, which must not go to a proxy: its address, `<name>.local`, the
/// name its HTTPS gate is used by (`auth::https_gate_for`), and its own overlay name (remote access).
pub fn node_urls(node: &ragon_node_locator::Node) -> Vec<String> {
    let mut urls = vec![node.model_url()];
    if crate::auth::is_host_label(&node.name) {
        urls.push(format!("https://{}.local", node.name));
    }
    if node.overlay_name_is_its_own() && node.remote != node.address {
        urls.push(node.via_overlay().model_url());
    }
    urls
}

/// A client for the model server and the loopback services: it never uses a proxy, whatever the
/// environment says, so it also covers a node the environment does not name yet. It trusts the
/// node's pinned CA once [`trust_node_ca`] has named it (a node with accounts serves HTTPS signed
/// by its own CA, AUTH §6).
pub fn direct_client(timeout: std::time::Duration) -> reqwest::Result<reqwest::Client> {
    direct_client_builder(timeout).build()
}

pub(crate) fn direct_client_builder(timeout: std::time::Duration) -> reqwest::ClientBuilder {
    let mut builder = crate::destination::apply(reqwest::Client::builder().no_proxy().timeout(timeout));
    if let Some(bound) = overlay_binding() {
        // A session over the overlay trusts the pin and nothing else, reaches the node at the
        // address the launcher resolved, and follows no redirect (REMOTE_ACCESS §16.4.1).
        return bound.apply(builder);
    }
    if let Some(ca) = NODE_CA.read().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
        builder = trusting(builder, ca);
    }
    builder
}

/// `builder` for a client that sends nothing before the other side proved to be the primary of `trust`
/// (tracker #2475). An authority that cannot be read leaves a client that trusts nobody.
pub(crate) fn trusting(builder: reqwest::ClientBuilder, trust: &Trust) -> reqwest::ClientBuilder {
    match trust.config() {
        Ok(config) => builder.use_preconfigured_tls(config),
        Err(_) => builder.tls_built_in_root_certs(false),
    }
}

/// The host of `url` as the URL standard reads it, the reading `reqwest` connects by: percent
/// escapes, an ideographic full stop and a backslash cannot make a host look like another. A
/// scheme-less `host:port` is read as `http://host:port`; what no parser reads falls back to
/// [`host_name`].
pub(crate) fn parsed_host(url: &str) -> Option<String> {
    let text = url.trim();
    let parsed = reqwest::Url::parse(text).ok().filter(|url| url.host_str().is_some()).or_else(|| reqwest::Url::parse(&format!("http://{text}")).ok());
    parsed.and_then(|url| url.host_str().map(str::to_ascii_lowercase)).or_else(|| host_name(text))
}

/// Whether the host of `url` is a name under the overlay's domain, or a node's overlay name under
/// another domain (`ragon-<id>.<domain>`, as the locator reads it): such a host follows the rule of
/// REMOTE_ACCESS §16.4.1 whatever its source, TLS under the node's pin or a refusal, never a first-use
/// pin and never plain HTTP. Only the name is judged here; an address inside NetBird's network is
/// recognised by the destination rule's other half (row R2, D1), which needs NetBird's own report.
pub fn is_overlay_host(url: &str) -> bool {
    parsed_host(url).is_some_and(|host| ragon_node_locator::is_overlay_name(&host, None))
}

/// The node behind an overlay name, proven under its pin for this session: the name, the addresses
/// NetBird gave for it and the pinned CA (PEM). Replaced at every start, never read from a file, so a
/// "proven" never outlives the session that proved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayBinding {
    /// The node id confirmed by the overlay proof under this CA.
    pub node_id: String,
    pub name: String,
    pub addresses: Vec<std::net::SocketAddr>,
    pub ca_pem: Vec<u8>,
    /// The pin file the CA was read from, which Codex trusts as `CODEX_CA_CERTIFICATE`.
    pub ca_path: std::path::PathBuf,
}

impl OverlayBinding {
    /// `builder` for a client that may only reach the bound name: the pin is its only root
    /// (built-in roots off), the name goes to the bound addresses without asking the system
    /// resolver, and redirects are not followed. The node shows its own certificate there at any port;
    /// one of a cluster has to name it.
    #[must_use]
    pub fn apply(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        self.apply_named(builder, false)
    }

    /// [`OverlayBinding::apply`]; with `any_name` for a client that finds out whether only the name is
    /// missing in the node's certificate.
    pub(crate) fn apply_named(&self, builder: reqwest::ClientBuilder, any_name: bool) -> reqwest::ClientBuilder {
        let builder = builder.resolve_to_addrs(&self.name, &self.addresses).redirect(reqwest::redirect::Policy::none());
        trusting(builder, &Trust { any_name, ..self.trust() })
    }

    /// What a client of the bound name trusts: the pin, for that one node.
    pub(crate) fn trust(&self) -> Trust {
        Trust { pem: self.ca_pem.clone(), node: Some(self.node_id.clone()), at_door: false, system: false, any_name: false }
    }

    /// Whether `url` is at the bound name.
    #[must_use]
    pub fn covers(&self, url: &str) -> bool {
        parsed_host(url).is_some_and(|host| host.trim_end_matches('.').eq_ignore_ascii_case(self.name.trim_end_matches('.')))
    }

    /// The URL of the node's gate, as a child process that has no binding of its own is given it:
    /// https, so a helper that speaks plain HTTP only sends nothing.
    #[must_use]
    pub fn base_url(&self) -> String {
        match self.addresses.first() {
            Some(address) => format!("https://{}:{}", self.name, address.port()),
            None => format!("https://{}", self.name),
        }
    }
}

static OVERLAY: std::sync::Mutex<Option<OverlayBinding>> = std::sync::Mutex::new(None);

/// Binds this process's launcher clients to the proven overlay node (`None` removes the binding).
pub fn bind_overlay(binding: Option<OverlayBinding>) {
    // Codex's own HTTP clients (patch 0047) get the same name-to-address binding, trust the pin alone
    // at that name and follow no redirect, so the process that carries the session is held to the same
    // proof. Any other server is one the system's authorities or the caller's vouch for; a pin that
    // cannot be read leaves no such server.
    match &binding {
        Some(bound) => {
            let tls = bound.trust().config_at(&bound.name, crate::exec_server::callers_authorities(), true);
            codex_http_client::ragon_bind_host(&bound.name, bound.addresses.clone(), tls.ok().map(std::sync::Arc::new));
        }
        None => codex_http_client::ragon_bind_host("", Vec::new(), None),
    }
    if let Ok(mut slot) = OVERLAY.lock() {
        *slot = binding;
    }
}

/// The session's overlay binding, when the node is reached over the overlay.
pub fn overlay_binding() -> Option<OverlayBinding> {
    OVERLAY.lock().ok().and_then(|slot| slot.clone())
}

/// `builder` bound to the overlay node when `url` is at its name; unchanged otherwise.
#[must_use]
pub fn bound_for(url: &str, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match overlay_binding() {
        Some(bound) if bound.covers(url) => bound.apply(builder),
        _ => match parsed_host(url).and_then(|host| crate::destination::checked_name(&host)) {
            Some(route) => route.apply(builder),
            None => builder,
        },
    }
}

/// The session node's CA, set by `auth::secure_gate` when the session moves to the node's HTTPS gate,
/// and again when it moves on: the model port and the door of one primary show two authorities.
static NODE_CA: std::sync::RwLock<Option<Trust>> = std::sync::RwLock::new(None);

/// What this process trusts at each gate it met, by the gate's origin: a session at a primary beside
/// the node of the account commands meets both (tracker #2475).
static MET: std::sync::RwLock<std::collections::BTreeMap<String, Trust>> = std::sync::RwLock::new(std::collections::BTreeMap::new());

fn origin(gate: &str) -> Option<String> {
    reqwest::Url::parse(&crate::reachable_gate(gate.trim())).ok().map(|url| url.origin().ascii_serialization())
}

fn set_node_ca(trust: Trust, gate: &str) {
    if let Some(origin) = origin(gate) {
        MET.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(origin, trust.clone());
    }
    *NODE_CA.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(trust);
}

/// Notes what is trusted at `gate` alone: this process's direct clients stay with the node they met.
pub(crate) fn trust_only_at(gate: &str, trust: Trust) {
    if let Some(origin) = origin(gate) {
        MET.write().unwrap_or_else(std::sync::PoisonError::into_inner).insert(origin, trust);
    }
}

/// [`trust_only_at`] for the primary of this session: the direct clients trust it too until this process
/// meets a node of its own, so a start at a plain address reaches the TLS gate of that primary.
pub(crate) fn trust_session_at(gate: &str, trust: Trust) {
    NODE_CA.write().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(|| trust.clone());
    trust_only_at(gate, trust);
}

/// What this process trusts of the machine at `gate`, whomever it met since; `None` when it met none there.
pub(crate) fn trust_at(gate: &str) -> Option<Trust> {
    MET.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(&origin(gate)?).cloned()
}

/// Makes every later [`direct_client`] of this process trust `pem`, the pinned CA of the session node
/// `node_id` at `gate`, and a certificate of its cluster only when it names that node.
pub fn trust_node_ca(pem: &[u8], node_id: Option<&str>, gate: &str) {
    let node = node_id.filter(|id| !id.is_empty()).map(str::to_string);
    set_node_ca(Trust { pem: pem.to_vec(), node, at_door: crate::auth::pin::shows_door(gate), system: true, any_name: false }, gate);
}

/// [`trust_node_ca`] for a primary proven at `gate`, its door (tracker #2047): `pem`, its cluster's authority, is
/// the only one these clients trust, so nobody whom the system's store vouches for gets in between.
pub(crate) fn trust_door_ca(pem: &[u8], node_id: &str, gate: &str) {
    set_node_ca(Trust { pem: pem.to_vec(), node: Some(node_id.to_string()), at_door: true, system: false, any_name: false }, gate);
}

/// The `NO_PROXY` value: every entry of `upper` and `lower` in their order without repeats, then
/// loopback and the host of each URL in `hosts` that is not already there.
pub fn merged(upper: Option<&str>, lower: Option<&str>, hosts: &[String]) -> String {
    let mut seen = HashSet::new();
    let mut entries: Vec<String> = Vec::new();
    let existing = [upper, lower].into_iter().flatten().flat_map(|value| value.split(','));
    let local = LOOPBACK.iter().map(|host| host.to_string()).chain(hosts.iter().filter_map(|url| host_name(url)));
    for entry in existing.map(|entry| entry.trim().to_string()).chain(local) {
        if !entry.is_empty() && seen.insert(entry.to_ascii_lowercase()) {
            entries.push(entry);
        }
    }
    entries.join(",")
}

/// The host of a URL such as `http://192.168.1.20:8000/v1`, without scheme, port, path or the
/// brackets of an IPv6 address; `None` when there is none.
pub fn host_name(url: &str) -> Option<String> {
    let rest = url.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, after)| after);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    (!host.is_empty()).then(|| host.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_come_out_of_urls() {
        assert_eq!(host_name("http://192.168.1.20:8000/v1").as_deref(), Some("192.168.1.20"));
        assert_eq!(host_name("http://spark.local:8000").as_deref(), Some("spark.local"));
        assert_eq!(host_name("https://[fe80::1]:8000/").as_deref(), Some("fe80::1"));
        assert_eq!(host_name("gb10:8000").as_deref(), Some("gb10"));
        assert_eq!(host_name("http://user:secret@host:1/").as_deref(), Some("host"));
        assert_eq!(host_name(""), None);
    }

    #[test]
    fn a_node_overlay_name_under_another_domain_is_an_overlay_host() {
        for url in ["http://ragon-0123abcd-ef01.netbird.selfhosted:8000", "http://ragon-0123abcd-ef01.corp.example:8000", "https://RAGON-0123ABCD-EF01.corp.example.:8000/v1"] {
            assert!(is_overlay_host(url), "{url}");
        }
        assert!(!is_overlay_host("http://spark.local:8000") && !is_overlay_host("http://ragon-nothex.corp.example:8000"));
    }

    #[test]
    fn existing_entries_stay_first_and_local_hosts_are_added_once() {
        let hosts = vec!["http://192.168.1.20:8000".to_string(), "http://localhost:8000".to_string()];
        assert_eq!(
            merged(Some("corp.example, .internal"), Some("other.example,corp.example"), &hosts),
            "corp.example,.internal,other.example,localhost,127.0.0.1,::1,192.168.1.20"
        );
    }

    #[test]
    fn with_nothing_set_loopback_alone_is_exempt() {
        assert_eq!(merged(None, Some(""), &[]), "localhost,127.0.0.1,::1");
    }

    #[test]
    fn a_second_merge_changes_nothing() {
        let hosts = vec!["http://gb10:8000".to_string()];
        let once = merged(Some("a.example"), None, &hosts);
        assert_eq!(merged(Some(&once), Some(&once), &hosts), once);
    }

    #[test]
    fn loopback_names_are_the_three_local_spellings() {
        assert_eq!(LOOPBACK, ["localhost", "127.0.0.1", "::1"]);
    }

    #[test]
    fn a_url_loses_query_fragment_and_surrounding_space() {
        assert_eq!(host_name("  http://host.example?x=1  ").as_deref(), Some("host.example"));
        assert_eq!(host_name("http://host.example#top").as_deref(), Some("host.example"));
        assert_eq!(host_name("host.example/v1/models").as_deref(), Some("host.example"));
    }

    #[test]
    fn a_url_without_a_host_gives_none() {
        assert_eq!(host_name("http://"), None);
        assert_eq!(host_name("http:///path"), None);
        assert_eq!(host_name("http://:8000"), None);
        assert_eq!(host_name("   "), None);
        assert_eq!(host_name("http://[]:8000"), None);
    }

    #[test]
    fn an_ipv6_literal_loses_its_brackets_and_port() {
        assert_eq!(host_name("http://[::1]:8000/v1").as_deref(), Some("::1"));
        assert_eq!(host_name("[fd00::2]").as_deref(), Some("fd00::2"));
    }

    #[test]
    fn user_info_is_never_a_host() {
        assert_eq!(host_name("http://@host:1").as_deref(), Some("host"));
        assert_eq!(host_name("ftp://a:b@c.example/x").as_deref(), Some("c.example"));
    }

    #[test]
    fn entries_repeat_across_the_two_spellings_only_once_whatever_the_case() {
        assert_eq!(merged(Some("Corp.Example"), Some("corp.example,LOCALHOST"), &[]), "Corp.Example,LOCALHOST,127.0.0.1,::1");
    }

    #[test]
    fn blank_entries_and_stray_commas_are_dropped() {
        assert_eq!(merged(Some(", a.example,, ,"), None, &[]), "a.example,localhost,127.0.0.1,::1");
    }

    #[test]
    fn a_url_with_no_host_adds_nothing() {
        let hosts = vec!["".to_string(), "http://".to_string(), "http://gb10:8000".to_string()];
        assert_eq!(merged(None, None, &hosts), "localhost,127.0.0.1,::1,gb10");
    }

    #[test]
    fn the_same_host_in_two_urls_is_listed_once() {
        let hosts = vec!["http://gb10:8000/v1".to_string(), "https://gb10:9000".to_string()];
        assert_eq!(merged(None, None, &hosts), "localhost,127.0.0.1,::1,gb10");
    }

    #[test]
    fn the_direct_client_builds_for_any_timeout() {
        assert!(direct_client(std::time::Duration::from_millis(1)).is_ok());
        assert!(direct_client(std::time::Duration::from_secs(600)).is_ok());
    }

    #[test]
    fn the_nodes_own_overlay_name_skips_the_proxy_too() {
        let node = ragon_node_locator::Node {
            node: "11111111-aaaa".to_string(),
            address: "192.168.50.105".to_string(),
            model_port: 8000,
            remote: "mightling-11111111-aaaa.netbird.selfhosted".to_string(),
            ..Default::default()
        };
        let urls = node_urls(&node);
        assert!(urls.contains(&"http://mightling-11111111-aaaa.netbird.selfhosted:8000".to_string()), "{urls:?}");
        let stranger = ragon_node_locator::Node { remote: "laptop.netbird.selfhosted".to_string(), ..node };
        assert_eq!(node_urls(&stranger), vec!["http://192.168.50.105:8000".to_string()]);
    }
}
