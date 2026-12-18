//! A bare `ragon --remote` goes to the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §3.4,
//! A5, named difference D12; row RS17).
//!
//! Codex needs an address after `--remote`; Ragon gives the bare flag one, the primary's session
//! address, with the signed-in account's token in a variable named by `--remote-auth-token-env`.
//! Every form Codex accepts, and every form it refuses, goes to Codex unchanged (rule R1, test
//! T2): only `--remote` as the last argument, or followed by another flag, is bare.
//!
//! Two steps, because the gate is known only after the account start (`auth::start`):
//!
//! * [`mark`], before the subcommand is read: the bare flag gets [`PLACEHOLDER`], so the word
//!   after it is not taken for its value. The placeholder is an address in `.invalid`, which never
//!   resolves: if it ever reached Codex, the dial would fail and nothing would be sent.
//! * [`fill`], after the account start: the placeholder becomes the primary's session address
//!   ([`decide`]). The launcher may use a secondary for its own model (the least loaded of
//!   several); the session still goes to the primary the account signed in to, found as the gate
//!   itself, the remembered node or a node on the network with the primary's id. Its address is
//!   the name its certificate covers (`<name>.local`, as the launcher's own HTTPS gate), and the
//!   dial trusts only pinned CAs (`CODEX_CA_CERTIFICATE`, A6): the primary's pin, bundled with the
//!   gate's when the two differ, since one variable serves both. The token goes in [`TOKEN_ENV`]
//!   unless the user named a variable of their own ([`token_env`]).
//!
//! An explicit address never gets the account's token: the user chose where it goes, and Codex's
//! own `--remote-auth-token-env` is how they send one.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

/// The address a bare `--remote` holds between [`mark`] and [`fill`]. Never resolvable (RFC 6761).
pub const PLACEHOLDER: &str = "wss://ragon-primary.invalid:8000/";

/// The variable Codex reads the account's token from for a bare `--remote`. Set only for that
/// session, and only by [`fill`]; the saved sign-in is in no variable otherwise.
pub const TOKEN_ENV: &str = "RAGON_REMOTE_AUTH_TOKEN";

/// The CA bundle a session trusts when the launcher's gate is not the primary, in the primary's
/// pin folder: the two pins, nothing else.
pub const BUNDLE_FILE: &str = "session-ca.pem";

const TOKEN_FLAG: &str = "--remote-auth-token-env";

/// A bare `--remote` found in the user's arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bare {
    /// Its index in the user's arguments (program name not counted).
    pub index: usize,
    /// The token variable the user named themselves (`--remote-auth-token-env <name>`), if any.
    pub own_token: Option<String>,
}

/// The first bare `--remote`: the last argument, or followed by a word that starts with `-`.
/// Words after `--` are the prompt and are never read. `--remote=<value>` and `--remote <word>`
/// are Codex's, whatever the value. `--help` and `--version` leave everything to Codex.
pub fn find_bare(user_args: &[String]) -> Option<Bare> {
    let options = user_args.iter().position(|arg| arg == "--").map_or(user_args, |end| &user_args[..end]);
    if options.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h" | "--version" | "-V")) {
        return None;
    }
    let index = (0..options.len()).find(|&i| {
        options[i] == "--remote" && user_args.get(i + 1).is_none_or(|next| next.starts_with('-'))
    })?;
    let own_token = options.iter().enumerate().find_map(|(i, arg)| {
        if arg == TOKEN_FLAG {
            Some(options.get(i + 1).cloned().unwrap_or_default())
        } else {
            arg.strip_prefix(&format!("{TOKEN_FLAG}=")).map(str::to_string)
        }
    });
    Some(Bare { index, own_token })
}

/// The arguments (program name first) with [`PLACEHOLDER`] after a bare `--remote` and, unless the
/// user named their own, `--remote-auth-token-env` [`TOKEN_ENV`] beside it, in the same
/// subcommand's place. Unchanged when there is no bare `--remote`.
pub fn mark(args: Vec<OsString>, user_args: &[String]) -> (Vec<OsString>, Option<Bare>) {
    let Some(bare) = find_bare(user_args) else {
        return (args, None);
    };
    let mut args = args;
    let at = bare.index + 2;
    let mut added: Vec<OsString> = vec![PLACEHOLDER.into()];
    if bare.own_token.is_none() {
        added.extend([TOKEN_FLAG.into(), TOKEN_ENV.into()]);
    }
    args.splice(at..at, added);
    (args, Some(bare))
}

/// The session address of `gate`, the launcher's gate URL: `https://h:p` gives `wss://h:p/`, and
/// plain `http://` only on this machine gives `ws://h:p/`. The port is always written (Codex
/// needs it).
pub fn session_address(gate: &str) -> Result<String, String> {
    let gate = crate::reachable_gate(gate.trim());
    let url = reqwest::Url::parse(gate.trim_end_matches('/')).map_err(|_| format!("The node address {gate} is not a URL."))?;
    let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(|| format!("The node address {gate} has no host."))?;
    let port = url.port_or_known_default().ok_or_else(|| format!("The node address {gate} has no port."))?;
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = bare_host.eq_ignore_ascii_case("localhost") || bare_host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let scheme = match url.scheme() {
        "https" => "wss",
        "http" if loopback => "ws",
        "http" => return Err(format!(
            "This client reaches its node over plain HTTP ({gate}), and a session across machines needs wss://: sign in to the node with ragon login, or give the address: ragon --remote wss://<primary>:<port>/"
        )),
        _ => return Err(format!("The node address {gate} is neither https nor http.")),
    };
    Ok(format!("{scheme}://{host}:{port}/"))
}

/// The session address of a node as a client knows it: the name its HTTPS gate is used by
/// (`<name>.local` for a node found by address, as `auth::https_gate_for` does), which its
/// certificate covers; None when the node has no such name.
pub fn node_address(node: &ragon_node_locator::Node) -> Option<String> {
    let gate = crate::auth::https_gate_for(&node.model_url(), &node.name)?;
    session_address(&gate).ok()
}

/// Where a bare `--remote` goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The primary's node id: the pin the dial trusts.
    pub primary: String,
    /// Its session address.
    pub address: String,
    /// True when it is the launcher's own gate (its CA is the one Codex already trusts).
    pub via_gate: bool,
}

/// The primary's session address, decided without I/O: the launcher's gate when it is the pinned
/// primary (`gate_id` is what the gate says it is), else the primary as `find` finds it by its id
/// (the remembered node, or a node on the network). Never another node: a bare `--remote` is the
/// primary's.
pub fn decide(
    gate: &str,
    gate_id: Option<&str>,
    gate_name: &str,
    primary: Option<&str>,
    find: impl FnOnce(&str) -> Option<ragon_node_locator::Node>,
) -> Result<Target, String> {
    let Some(primary) = primary.filter(|id| !id.trim().is_empty()) else {
        return Err("A bare --remote goes to your primary, and this client has none pinned: sign in with ragon login, or give the address: ragon --remote wss://<host>:<port>/".into());
    };
    if gate_id == Some(primary) {
        return Ok(Target { primary: primary.to_string(), address: session_address(gate)?, via_gate: true });
    }
    let found = find(primary).filter(|node| node.node == primary).and_then(|node| node_address(&node));
    match found {
        Some(address) => Ok(Target { primary: primary.to_string(), address, via_gate: false }),
        None => Err(format!(
            "A bare --remote goes to your primary {primary}, which this client cannot find on the network (it uses the node {gate_name}): point this client at the primary with ragon node use <primary address>, then run ragon --remote again."
        )),
    }
}

/// The token variable a bare `--remote` sets: none when the user named their own variable (they
/// fill it), the account's bearer otherwise, and a refusal when there is no sign-in.
pub fn token_env(own_token: Option<&str>, bearer: Option<&str>) -> Result<Option<(&'static str, String)>, String> {
    if own_token.is_some() {
        return Ok(None);
    }
    match bearer.map(str::trim).filter(|b| !b.is_empty()) {
        Some(bearer) => Ok(Some((TOKEN_ENV, bearer.to_string()))),
        None => Err(crate::remote_attach::Refusal::NoBearer.to_string()),
    }
}

/// The CA bundle for a session whose gate is not the primary: the gate's CA (the one Codex already
/// trusts for the gate's own calls) and the primary's pin, each once.
pub fn bundle_text(gate_ca: Option<&str>, primary_pem: &str) -> String {
    let primary = primary_pem.trim();
    match gate_ca.map(str::trim).filter(|gate| !gate.is_empty() && *gate != primary) {
        Some(gate) => format!("{gate}\n{primary}\n"),
        None => format!("{primary}\n"),
    }
}

/// Writes `text` to `path` through a temporary file beside it, so a reader never sees half.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let temporary = path.with_extension("pem.tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

/// The primary as this client finds it by its id: the remembered node, else a node on the network.
fn find_primary(id: &str) -> Option<ragon_node_locator::Node> {
    use crate::node::Browser;
    if let Some(node) = ragon_node_locator::remembered().filter(|node| node.node == id) {
        return Some(node);
    }
    crate::node::MdnsBrowser.browse(None).into_iter().map(|advert| advert.node).find(|node| node.node == id)
}

/// [`PLACEHOLDER`] replaced by `address`; an error when it is not there (nothing was marked).
pub fn replace(args: Vec<OsString>, address: &str) -> Result<Vec<OsString>, String> {
    let mut args = args;
    let slot = args.iter().position(|arg| arg == PLACEHOLDER).ok_or("The bare --remote was lost before its address was set.")?;
    args[slot] = address.into();
    Ok(args)
}

/// The second step (see the module): the primary found and checked against its pin, the address
/// set, and the CA and token handed to Codex. Called after `auth::start`, before Codex starts any
/// thread of its own.
pub async fn fill(args: Vec<OsString>, bare: &Bare, host: &str) -> anyhow::Result<Vec<OsString>> {
    use crate::remote_attach::{parse_target, prepare};
    let home = crate::auth::local::ragon_home().ok_or_else(|| anyhow::anyhow!("The Ragon home cannot be found (HOME is not set)."))?;
    let primary = crate::auth::switcher::read_state(&home).ok().and_then(|state| state.active);
    // Asked under the CAs the account start trusts: the gate names itself over a verified connection.
    let client = crate::proxy::direct_client(Duration::from_secs(5))?;
    let gate = crate::reachable_gate(host.trim());
    let info = crate::auth::fetch_info(&client, gate.trim_end_matches('/')).await;
    let name = info.as_ref().map_or_else(|| gate.clone(), |info| info.node_name.clone());
    let gate_id = info.as_ref().map(|info| info.node_id.clone());
    // The search (the remembered node, then an mDNS browse) blocks: off the runtime's thread.
    let found = match primary.clone().filter(|id| gate_id.as_ref() != Some(id)) {
        Some(id) => tokio::task::spawn_blocking(move || find_primary(&id)).await.ok().flatten(),
        None => None,
    };
    let target = decide(&gate, gate_id.as_deref(), &name, primary.as_deref(), |_| found).map_err(anyhow::Error::msg)?;
    let bearer = crate::auth::local::current_bearer();
    let token = token_env(bare.own_token.as_deref(), bearer.as_deref()).map_err(anyhow::Error::msg)?;
    // The user's own token variable is theirs to fill: only the pin and the address are checked.
    let presence = if bare.own_token.is_some() { Some("-") } else { bearer.as_deref() };
    let ca = if parse_target(&target.address).map_err(|refusal| anyhow::anyhow!("{refusal}"))?.secure {
        let plan = prepare(std::env::consts::OS, &home, &target.primary, &target.address, presence, None).map_err(|refusal| anyhow::anyhow!("{refusal}"))?;
        if target.via_gate {
            Some(plan.pin.ca_path)
        } else {
            let gate_ca = std::env::var_os(crate::auth::CA_ENV).and_then(|path| std::fs::read_to_string(path).ok());
            let bundle = plan.pin.ca_path.with_file_name(BUNDLE_FILE);
            write_whole(&bundle, &bundle_text(gate_ca.as_deref(), &plan.pin.pem))?;
            Some(bundle)
        }
    } else {
        // `ws://` on this machine (`parse_target` refuses it elsewhere): no certificate to trust.
        None
    };
    let args = replace(args, &target.address).map_err(anyhow::Error::msg)?;
    // SAFETY: on the launcher's start-up path, before the Codex session spawns threads of its own,
    // as `auth::start` does for the same variables.
    unsafe {
        if let Some(ca) = &ca {
            std::env::set_var(crate::auth::CA_ENV, ca);
        }
        if let Some((name, value)) = token {
            std::env::set_var(name, value);
        }
    }
    Ok(args)
}

/// For a command that never reaches the account start: the bare form needs the gate, so it is
/// refused with the explicit form to use instead.
pub fn refusal_without_session() -> String {
    "A bare --remote is for sessions (ragon --remote, ragon resume --remote): give this command the address, --remote wss://<primary>:<port>/".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    fn marked(list: &[&str]) -> Vec<String> {
        let user = words(list);
        let mut args: Vec<OsString> = vec!["ragon".into()];
        args.extend(user.iter().map(OsString::from));
        mark(args, &user).0.into_iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect()
    }

    fn bare(index: usize, own: Option<&str>) -> Option<Bare> {
        Some(Bare { index, own_token: own.map(str::to_string) })
    }

    #[test]
    fn only_a_flag_with_no_value_is_bare() {
        assert_eq!(find_bare(&words(&["--remote"])), bare(0, None));
        assert_eq!(find_bare(&words(&["--remote", "--model", "m"])), bare(0, None));
        assert_eq!(find_bare(&words(&["resume", "--last", "--remote"])), bare(2, None));
        assert_eq!(find_bare(&words(&["--remote", "--", "fix it"])), bare(0, None));
        assert_eq!(find_bare(&words(&["--remote", "--remote-auth-token-env", "MINE"])), bare(0, Some("MINE")));
        assert_eq!(find_bare(&words(&["--remote-auth-token-env=MINE", "--remote"])), bare(1, Some("MINE")));
    }

    /// T2 (R1): every form Codex accepts or refuses reaches Codex unchanged, so its own checks and
    /// messages answer. Only the truly bare flag is Ragon's (D12).
    #[test]
    fn every_other_form_goes_to_codex_unchanged() {
        let cases: &[&[&str]] = &[
            &["--remote", "wss://p:8000/"],
            &["--remote", "ws://127.0.0.1:4222/"],
            &["--remote", "unix://"],
            &["--remote", "primary.local:8000"],
            &["--remote", "wss://p/"],
            &["--remote", "http://p:8000/"],
            &["--remote", "resume"],
            &["--remote", "fix the bug"],
            &["--remote="],
            &["--remote=wss://p:8000/"],
            &["--remote", "--help"],
            &["-h", "--remote"],
            &["--version", "--remote"],
            &["--", "--remote"],
            &["exec", "--", "--remote"],
            &["--remote-auth-token-env", "X"],
            &["fix", "it"],
        ];
        for case in cases {
            assert_eq!(find_bare(&words(case)), None, "{case:?}");
            assert_eq!(marked(case), words(case), "{case:?}");
        }
    }

    #[test]
    fn the_mark_sits_after_the_flag_with_the_token_variable_beside_it() {
        assert_eq!(marked(&["--remote"]), words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV]));
        assert_eq!(
            marked(&["resume", "--remote", "--last"]),
            words(&["resume", "--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV, "--last"])
        );
        assert_eq!(marked(&["--remote", "--", "hi"]), words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV, "--", "hi"]));
        // The user's own variable wins: nothing of the account is added.
        assert_eq!(
            marked(&["--remote", "--remote-auth-token-env", "MINE"]),
            words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", "MINE"])
        );
    }

    #[test]
    fn the_placeholder_never_resolves() {
        let url = reqwest::Url::parse(PLACEHOLDER).unwrap();
        assert!(url.host_str().unwrap().ends_with(".invalid"));
        assert!(crate::remote_attach::parse_target(PLACEHOLDER).is_ok());
    }

    #[test]
    fn the_session_address_is_the_gate_itself() {
        assert_eq!(session_address("https://spark-1.local:8000/").unwrap(), "wss://spark-1.local:8000/");
        assert_eq!(session_address("https://10.1.2.3:8000").unwrap(), "wss://10.1.2.3:8000/");
        assert_eq!(session_address("https://[fd00::7]:8000").unwrap(), "wss://[fd00::7]:8000/");
        assert_eq!(session_address("https://node.example").unwrap(), "wss://node.example:443/");
        assert_eq!(session_address("http://127.0.0.1:8000").unwrap(), "ws://127.0.0.1:8000/");
        assert_eq!(session_address("http://localhost:8000").unwrap(), "ws://localhost:8000/");
        assert!(session_address("http://10.1.2.3:8000").unwrap_err().contains("wss://"));
        assert!(session_address("ftp://p:21").is_err());
        assert!(session_address("not a url").is_err());
        for gate in ["https://spark-1.local:8000", "http://127.0.0.1:8000", "https://[fd00::7]:8000"] {
            assert!(crate::remote_attach::parse_target(&session_address(gate).unwrap()).is_ok(), "{gate}");
        }
    }

    fn node(id: &str, name: &str, address: &str) -> ragon_node_locator::Node {
        ragon_node_locator::Node { node: id.into(), name: name.into(), address: address.into(), model_port: 8000, ..Default::default() }
    }

    /// A node found by address is dialled by the name its certificate covers, never the bare IP.
    #[test]
    fn a_node_is_dialled_by_its_gate_name() {
        assert_eq!(node_address(&node("P", "spark-1", "10.1.2.3")).as_deref(), Some("wss://spark-1.local:8000/"));
        assert_eq!(node_address(&node("P", "spark-1", "fd00::7")).as_deref(), Some("wss://spark-1.local:8000/"));
        assert_eq!(node_address(&node("P", "", "box.example")).as_deref(), Some("wss://box.example:8000/"));
        assert_eq!(node_address(&node("P", "not a label", "10.1.2.3")), None);
    }

    #[test]
    fn the_gate_is_used_when_it_is_the_primary() {
        let never = |_: &str| -> Option<ragon_node_locator::Node> { panic!("no search when the gate is the primary") };
        let target = decide("https://spark-1.local:8000", Some("P"), "spark-1", Some("P"), never).unwrap();
        assert_eq!(target, Target { primary: "P".into(), address: "wss://spark-1.local:8000/".into(), via_gate: true });
    }

    /// The launcher may use a secondary (the least loaded node); the session still goes to the
    /// primary, found by its id.
    #[test]
    fn a_secondary_gate_still_sends_the_session_to_the_primary() {
        let mut asked = None;
        let target = decide("https://spark-2.local:8000", Some("S"), "spark-2", Some("P"), |id| {
            asked = Some(id.to_string());
            Some(node("P", "spark-1", "10.1.2.3"))
        })
        .unwrap();
        assert_eq!(asked.as_deref(), Some("P"));
        assert_eq!(target, Target { primary: "P".into(), address: "wss://spark-1.local:8000/".into(), via_gate: false });
        // A gate that did not say who it is is not taken for the primary either.
        assert!(!decide("https://spark-2.local:8000", None, "spark-2", Some("P"), |_| Some(node("P", "spark-1", "10.1.2.3"))).unwrap().via_gate);
    }

    #[test]
    fn no_primary_or_a_primary_not_found_refuses_and_names_the_explicit_form() {
        let missing = decide("https://spark-2.local:8000", Some("S"), "spark-2", Some("P"), |_| None).unwrap_err();
        assert!(missing.contains("P") && missing.contains("spark-2") && missing.contains("ragon node use"), "{missing}");
        // Something found under another id is not the primary.
        assert!(decide("https://spark-2.local:8000", Some("S"), "spark-2", Some("P"), |_| Some(node("Q", "spark-3", "10.1.2.4"))).is_err());
        assert!(decide("https://spark-1.local:8000", Some("P"), "spark-1", None, |_| None).unwrap_err().contains("ragon login"));
        assert!(decide("https://spark-1.local:8000", Some(""), "spark-1", Some(""), |_| None).is_err());
    }

    #[test]
    fn the_token_is_the_accounts_unless_the_user_named_a_variable() {
        assert_eq!(token_env(None, Some(" tok ")).unwrap(), Some((TOKEN_ENV, "tok".to_string())));
        assert_eq!(token_env(Some("MINE"), Some("tok")).unwrap(), None);
        assert_eq!(token_env(Some("MINE"), None).unwrap(), None);
        assert!(token_env(None, None).unwrap_err().contains("ragon login"));
        assert!(token_env(None, Some("  ")).is_err());
    }

    #[test]
    fn the_bundle_holds_the_two_pins_once_each() {
        assert_eq!(bundle_text(None, "PRIMARY\n"), "PRIMARY\n");
        assert_eq!(bundle_text(Some("PRIMARY"), "PRIMARY"), "PRIMARY\n");
        assert_eq!(bundle_text(Some("GATE\n"), "PRIMARY"), "GATE\nPRIMARY\n");
        assert_eq!(bundle_text(Some(" "), "PRIMARY"), "PRIMARY\n");
    }

    #[test]
    fn the_placeholder_is_replaced_in_place() {
        let args: Vec<OsString> = ["ragon", "--remote", PLACEHOLDER, "--last"].iter().map(OsString::from).collect();
        let done = replace(args, "wss://p:8000/").unwrap();
        assert_eq!(done, ["ragon", "--remote", "wss://p:8000/", "--last"].iter().map(OsString::from).collect::<Vec<_>>());
        assert!(replace(vec!["ragon".into()], "wss://p:8000/").is_err());
    }
}
