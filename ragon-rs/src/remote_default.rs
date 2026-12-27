//! A bare `ragon --remote` goes to the primary (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §3.4,
//! A5, named difference D12; row RS17).
//!
//! Codex needs an address after `--remote`; Ragon gives the bare flag one, the primary's session
//! address, with the signed-in account's token in a variable named by `--remote-auth-token-env`.
//! Every form Codex accepts with one `--remote`, and every form it refuses, goes to Codex unchanged
//! (rule R1, test T2): only `--remote` as the last argument, or followed by another flag, is bare.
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
//! Beside a bare `--remote`, `--node <node>` is Ragon's and refused with the reason: every session
//! runs on the primary. `--node auto` asks for nothing else and never reaches Codex. Before the
//! session starts, one line says where the primary runs it and why (row 3b); that call goes to the
//! primary under its pin, with the session's own token.
//!
//! An explicit address never gets the account's token: the user chose where it goes, and Codex's
//! own `--remote-auth-token-env` is how they send one.
//!
//! One line has one `--remote` ([`refuse_two`]). Codex takes a subcommand's remote options before the
//! root's, each on its own, so with a bare `--remote` at the root and an address after the
//! subcommand the account's token would go to that address.
//!
//! Behind [`SWITCH`] (on by default), two more:
//!
//! * `--remote` is bare only where Codex reads it as its own ([`scan`]), so the arguments of a
//!   command that `ragon mcp add` or `ragon sandbox` runs, and those of Ragon's own commands, are
//!   never touched.
//! * The line Codex prints to reconnect such a session names [`TOKEN_ENV`], which a new shell does
//!   not have: it is filled again, only when the address is the primary's own ([`reconnect`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Command;

/// The `[features]` key of the user's `config.toml` behind which the scoped reading of `--remote`
/// and the filled reconnect line sit. On unless it is set to anything but `true`.
pub const SWITCH: &str = "remote_default";

/// The address a bare `--remote` holds between [`mark`] and [`fill`]. Never resolvable (RFC 6761).
pub const PLACEHOLDER: &str = "wss://ragon-primary.invalid:8000/";

/// The variable Codex reads the account's token from for a bare `--remote`. Set only for that
/// session, and only by [`fill`]; the saved sign-in is in no variable otherwise.
pub const TOKEN_ENV: &str = "RAGON_REMOTE_AUTH_TOKEN";

/// The CA bundle a session trusts when the launcher's gate is not the primary, in the primary's
/// pin folder: the two pins, nothing else.
pub const BUNDLE_FILE: &str = "session-ca.pem";

/// The refusal of a second `--remote`.
pub const TWO_REMOTES: &str = "--remote is given more than once: a session goes to one address. Give --remote once.";

const REMOTE_FLAG: &str = "--remote";

const TOKEN_FLAG: &str = "--remote-auth-token-env";

const NODE_FLAG: &str = "--node";
/// The one value of [`NODE_FLAG`] still taken: the primary's own choice, which is itself.
const AUTO_NODE: &str = "auto";

/// Commands Codex has too, but whose words the launcher reads itself (`prepare_args`, in lib.rs).
/// They return or exit before [`fill`], and what `login` and `logout` hand to Codex leaves out the
/// words before the command, so none of them sends the account's token to a `--remote` address.
/// `doctor` is not one of them: it goes on to Codex.
const READ_BY_THE_LAUNCHER: &[&str] = &["login", "logout", "sessions", "app"];

/// A bare `--remote` found in the user's arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bare {
    /// Its index in the user's arguments (program name not counted).
    pub index: usize,
    /// The token variable the user named themselves (`--remote-auth-token-env <name>`), if any.
    pub own_token: Option<String>,
}

/// Whether the word at `index` is a bare `--remote`: the last one, or followed by one that starts
/// with `-`.
fn is_bare(words: &[String], index: usize) -> bool {
    words[index] == REMOTE_FLAG && words.get(index + 1).is_none_or(|next| next.starts_with('-'))
}

/// How many `--remote` and `--remote=<value>` there are in `words`, whoever reads them.
fn count_remotes(words: &[String]) -> usize {
    words.iter().filter(|word| *word == REMOTE_FLAG || word.starts_with("--remote=")).count()
}

/// Refuses a second `--remote` that Codex would read as its own, bare or with an address, before
/// or after the subcommand. `command` is Codex's root definition (built) and `args` the command
/// line, program name first, before [`mark`]; nothing is read or sent here.
///
/// The line is parsed by Codex's own definitions, so the words of a command that `ragon mcp add`
/// or `ragon sandbox` runs do not count. A line Codex's grammar refuses is refused here too when it
/// has two: that it cannot be read is no reason to go on to the account's token. The
/// commands the launcher reads itself have their own options (`login --username <name>`), so only
/// the words before them count. Nothing counts after `--` or beside `--help`.
pub fn refuse_two(command: &Command, args: &[OsString]) -> Result<(), String> {
    // Ragon's own flags are not in Codex's grammar: `--watch` goes here, `--node` below.
    let (args, _) = crate::relay_forward::without_watch_flag(args.to_vec());
    let given: Vec<String> = args.iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let end = given.iter().position(|word| word == "--").unwrap_or(given.len());
    if count_remotes(&given[..end]) < 2 || given[..end].iter().any(|word| matches!(word.as_str(), "--help" | "-h" | "--version" | "-V")) {
        return Ok(());
    }
    let mut words = Vec::with_capacity(given.len() + 2);
    let mut index = 0;
    while index < end {
        if given[index] == NODE_FLAG {
            index += 2;
            continue;
        }
        if !given[index].starts_with("--node=") {
            words.push(given[index].clone());
            if is_bare(&given, index) {
                words.push(PLACEHOLDER.to_string());
            }
        }
        index += 1;
    }
    words.extend(given[end..].iter().cloned());
    if let Some(first) = crate::first_positional(command, &words)
        && (READ_BY_THE_LAUNCHER.contains(&words[first].as_str())
            || (crate::LAUNCHER_SUBCOMMANDS.contains(&words[first].as_str()) && command.find_subcommand(&words[first]).is_none()))
    {
        return if count_remotes(&words[..first]) < 2 { Ok(()) } else { Err(TWO_REMOTES.into()) };
    }
    let Ok(root) = command.clone().try_get_matches_from(std::iter::once("ragon").chain(words.iter().map(String::as_str))) else {
        return Err(TWO_REMOTES.into());
    };
    let (mut scope, mut matches, mut found) = (command, &root, 0);
    loop {
        if let Some(remote) = scope.get_arguments().find(|arg| arg.get_long() == Some("remote")) {
            found += usize::from(matches.contains_id(remote.get_id().as_str()));
        }
        let Some((name, inner)) = matches.subcommand() else { break };
        let Some(subcommand) = scope.find_subcommand(name) else { break };
        (scope, matches) = (subcommand, inner);
    }
    if found < 2 { Ok(()) } else { Err(TWO_REMOTES.into()) }
}

/// Whether `config.toml`'s text leaves [`SWITCH`] on; a text that does not parse does not.
pub fn switched_on(config: &str) -> bool {
    toml::from_str::<toml::Table>(config.trim_start_matches('\u{feff}'))
        .is_ok_and(|table| table.get("features").and_then(|features| features.get(SWITCH)).is_none_or(|value| value.as_bool() == Some(true)))
}

/// [`switched_on`] for the user's own `config.toml`; off when it cannot be read.
pub fn switch() -> bool {
    codex_utils_home_dir::find_codex_home()
        .is_ok_and(|home| match std::fs::read_to_string(home.as_path().join("config.toml")) {
            Ok(text) => switched_on(&text),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        })
}

/// The remote options among the words Codex reads as its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Scan {
    /// The first bare `--remote`'s index.
    bare: Option<usize>,
    /// The address of a `--remote <address>` or `--remote=<address>`.
    address: Option<String>,
    /// The variable a `--remote-auth-token-env` names.
    token_env: Option<String>,
}

/// Reads the user's words as Codex's grammar does (`command`, built): the root's options and those
/// of a subcommand that declares `--remote` (`resume`, `fork`, `agents`, ...). A subcommand that
/// does not (`exec`, `mcp`, `sandbox`) and Ragon's own commands have no remote session, so nothing
/// on their line counts, not even a root `--remote` before them. Nothing after `--` counts.
fn scan(command: &Command, words: &[String]) -> Scan {
    let takes_value = |arg: &clap::Arg| !arg.is_positional() && arg.get_num_args().is_some_and(|range| range.min_values() > 0);
    let declares_remote = |scope: &Command| scope.get_arguments().any(|arg| arg.get_long() == Some("remote"));
    let (mut scope, mut at_root) = (command, true);
    let mut found = Scan::default();
    let mut index = 0;
    while index < words.len() {
        let word = words[index].as_str();
        let next = words.get(index + 1);
        if word == "--" {
            break;
        }
        if word == REMOTE_FLAG {
            if is_bare(words, index) {
                found.bare.get_or_insert(index);
            } else {
                found.address = next.cloned();
                index += 1;
            }
        } else if let Some(address) = word.strip_prefix("--remote=") {
            found.address = Some(address.to_string());
        } else if word == TOKEN_FLAG {
            found.token_env = next.cloned();
            index += 1;
        } else if let Some(variable) = word.strip_prefix("--remote-auth-token-env=") {
            found.token_env = Some(variable.to_string());
        } else if word == NODE_FLAG {
            // Ragon's own flag, which Codex's grammar does not know.
            index += 1;
        } else if let Some(name) = word.strip_prefix("--") {
            // `--name=value` carries its own value.
            let long = scope
                .get_arguments()
                .find(|arg| arg.get_long() == Some(name) || arg.get_all_aliases().is_some_and(|aliases| aliases.contains(&name)));
            if long.is_some_and(takes_value) {
                index += 1;
            }
        } else if let Some(cluster) = word.strip_prefix('-').filter(|rest| !rest.is_empty()) {
            for (position, c) in cluster.char_indices() {
                let short = scope
                    .get_arguments()
                    .find(|arg| arg.get_short() == Some(c) || arg.get_all_short_aliases().is_some_and(|aliases| aliases.contains(&c)));
                if short.is_some_and(takes_value) {
                    // The rest of the word is the value, or the next word when nothing is left.
                    if position + c.len_utf8() == cluster.len() {
                        index += 1;
                    }
                    break;
                }
            }
        } else if at_root {
            if crate::is_launcher_subcommand(word) {
                return Scan::default();
            }
            if let Some(subcommand) = command.find_subcommand(word) {
                if !declares_remote(subcommand) {
                    return Scan::default();
                }
                (scope, at_root) = (subcommand, false);
            }
            // Otherwise the prompt: the root's options may follow it.
        }
        index += 1;
    }
    found
}

/// The first bare `--remote`: the last argument, or followed by a word that starts with `-`.
/// Words after `--` are the prompt and are never read. `--remote=<value>` and `--remote <word>`
/// are Codex's, whatever the value. `--help` and `--version` leave everything to Codex. Beside a
/// bare `--remote` only, `--node <node>` (or `--node=<node>`) is an error that says why; `--node auto`
/// is taken out. Elsewhere `--node` is left alone. With `scoped` ([`SWITCH`]),
/// only a `--remote` Codex reads as its own counts ([`scan`]).
pub fn find_bare(command: &Command, user_args: &[String], scoped: bool) -> Result<Option<Bare>, String> {
    Ok(find(command, user_args, scoped)?.map(|(bare, _)| bare))
}

/// [`find_bare`] with the indices of the `--node` words, which never reach Codex.
fn find(command: &Command, user_args: &[String], scoped: bool) -> Result<Option<(Bare, Vec<usize>)>, String> {
    let options = user_args.iter().position(|arg| arg == "--").map_or(user_args, |end| &user_args[..end]);
    if options.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h" | "--version" | "-V")) {
        return Ok(None);
    }
    let scan = scan(command, user_args);
    let bare = if scoped {
        scan.bare
    } else {
        (0..options.len()).find(|&i| is_bare(user_args, i))
    };
    let Some(index) = bare else {
        return Ok(None);
    };
    // [`refuse_two`] said so already; kept for a caller that comes here without it.
    if scan.address.is_some() {
        return Err(TWO_REMOTES.into());
    }
    let own_token = options.iter().enumerate().find_map(|(i, arg)| {
        if arg == TOKEN_FLAG {
            Some(options.get(i + 1).cloned().unwrap_or_default())
        } else {
            arg.strip_prefix(&format!("{TOKEN_FLAG}=")).map(str::to_string)
        }
    });
    let mut strip = Vec::new();
    let mut i = 0;
    while i < options.len() {
        let (value, words) = if options[i] == NODE_FLAG {
            (options.get(i + 1).map(String::as_str), 2)
        } else if let Some(value) = options[i].strip_prefix(&format!("{NODE_FLAG}=")) {
            (Some(value), 1)
        } else {
            i += 1;
            continue;
        };
        if value != Some(AUTO_NODE)
            && let Some(refusal) = crate::remote_place::refusal_of(value.unwrap_or_default())
        {
            return Err(refusal);
        }
        strip.extend(i..i + words);
        i += words;
    }
    Ok(Some((Bare { index, own_token }, strip)))
}

/// The arguments (program name first) with [`PLACEHOLDER`] after a bare `--remote` and, unless the
/// user named their own, `--remote-auth-token-env` [`TOKEN_ENV`] beside it, in the same
/// subcommand's place; a `--node auto` (or `--node <the primary>`) beside it taken out. Unchanged when there is no bare `--remote`.
pub fn mark(command: &Command, args: Vec<OsString>, user_args: &[String], scoped: bool) -> Result<(Vec<OsString>, Option<Bare>), String> {
    let Some((bare, strip)) = find(command, user_args, scoped)? else {
        return Ok((args, None));
    };
    let mut added: Vec<OsString> = vec![PLACEHOLDER.into()];
    if bare.own_token.is_none() {
        added.extend([TOKEN_FLAG.into(), TOKEN_ENV.into()]);
    }
    let mut out = Vec::with_capacity(args.len() + added.len());
    for (position, arg) in args.into_iter().enumerate() {
        // `position` counts the program name; the user's words start at 1.
        if position > 0 && strip.contains(&(position - 1)) {
            continue;
        }
        out.push(arg);
        if position == bare.index + 1 {
            out.append(&mut added);
        }
    }
    Ok((out, Some(bare)))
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
    session_address(&node_gate(node)?).ok()
}

/// The session address at which the primary `node` takes connections now: [`node_address`], or its
/// door's while its model port is closed to the network (tracker #2187). The door is asked only for a
/// primary whose pin `home` holds, and it proves itself under that pin ([`crate::auth::door_gate`]).
///
/// # Errors
/// The machine at the door is not that primary.
pub(crate) async fn reached_address(home: &Path, node: &ragon_node_locator::Node) -> anyhow::Result<Option<String>> {
    Ok(reached_gate(home, node).await?.and_then(|gate| session_address(&gate).ok()))
}

/// [`reached_address`] as the HTTPS gate itself.
async fn reached_gate(home: &Path, node: &ragon_node_locator::Node) -> anyhow::Result<Option<String>> {
    let url = node.model_url();
    let known = !node.node.is_empty() && crate::auth::pin::held(home, &node.node)?.is_some();
    if known
        && crate::node::silent(&url).await
        && let Some(door) = crate::auth::door_gate(&url, home, &node.node, &node.name).await?
    {
        return Ok(Some(door));
    }
    Ok(node_gate(node))
}

/// A node's HTTPS gate, by the name its certificate covers.
fn node_gate(node: &ragon_node_locator::Node) -> Option<String> {
    crate::auth::https_gate_for(&node.model_url(), &node.name)
}

/// The HTTPS gate at which the primary with this id takes connections now, found as a bare `--remote`
/// finds it: its model port, or its door while that is closed (tracker #2322).
///
/// # Errors
/// The machine at the door is not that primary.
pub(crate) async fn primary_gate(home: PathBuf, id: String) -> anyhow::Result<Option<String>> {
    // The search blocks for the length of an mDNS browse: off the runtime's thread.
    match tokio::task::spawn_blocking(move || find_primary(&id)).await? {
        Some(node) => reached_gate(&home, &node).await,
        None => Ok(None),
    }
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

/// The token the placement calls before a session present: the one the session will present (the
/// user's own variable's value when they named one, else the account's), or none.
pub fn placement_token(own_named: bool, own_value: Option<&str>, bearer: Option<&str>) -> Option<String> {
    let token = if own_named { own_value } else { bearer };
    token.map(str::trim).filter(|token| !token.is_empty()).map(str::to_string)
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
pub(crate) fn find_primary(id: &str) -> Option<ragon_node_locator::Node> {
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

/// The Ragon home and where the primary's sessions are, found and checked as [`decide`] says.
async fn locate(host: &str) -> anyhow::Result<(PathBuf, Target)> {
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
    let mut target = decide(&gate, gate_id.as_deref(), &name, primary.as_deref(), |_| found.clone()).map_err(anyhow::Error::msg)?;
    if !target.via_gate
        && let Some(node) = found
        && let Some(address) = reached_address(&home, &node).await?
    {
        target.address = address;
    }
    Ok((home, target))
}

/// The CA file the session trusts: the primary's pin, bundled with the gate's when they differ.
fn session_ca(plan: Option<&crate::remote_attach::Plan>, via_gate: bool) -> std::io::Result<Option<PathBuf>> {
    let Some(plan) = plan else { return Ok(None) };
    if via_gate {
        return Ok(Some(plan.pin.ca_path.clone()));
    }
    let gate_ca = std::env::var_os(crate::auth::CA_ENV).and_then(|path| std::fs::read_to_string(path).ok());
    let bundle = plan.pin.ca_path.with_file_name(BUNDLE_FILE);
    write_whole(&bundle, &bundle_text(gate_ca.as_deref(), &plan.pin.pem))?;
    Ok(Some(bundle))
}

/// The CA and the token handed to Codex, in this process's environment only.
pub(crate) fn hand_over(plan: Option<&crate::remote_attach::Plan>, ca: Option<&Path>, token: Option<(&'static str, String)>) {
    if let Some(plan) = plan {
        let gate = plan.target.http_url();
        crate::proxy::trust_only_at(&gate, crate::auth::pin::trust(plan.pin.pem.as_bytes(), &plan.pin.node_id, &gate));
    }
    // SAFETY: on the launcher's start-up path, before the Codex session spawns threads of its own,
    // as `auth::start` does for the same variables.
    unsafe {
        if let Some(ca) = ca {
            std::env::set_var(crate::auth::CA_ENV, ca);
        }
        if let Some((name, value)) = token {
            std::env::set_var(name, value);
        }
    }
}

/// How Codex's own connection of a remote session checks the server at `address` (patch 0044). A former
/// primary keeps a certificate of its cluster with the cluster's names, so a server passes under a primary's
/// authority only as that primary (tracker #2548): the one met at `address`, else the one whose authority
/// Codex was handed. Any other server, one the user typed, passes by its name as in Codex.
///
/// # Errors
/// An authority cannot be read.
pub fn dial_tls(address: &str) -> std::io::Result<Option<tokio_tungstenite::Connector>> {
    // Codex leaves the default port out, so the address is read as a URL and not by `parse_target`.
    if let Some(gate) = reqwest::Url::parse(address).ok().filter(|url| url.scheme() == "wss").map(|url| url.as_str().replacen("wss", "https", 1))
        && let Some(trust) = crate::proxy::trust_at(&gate).map_or_else(|| handed_over(&gate), |met| Ok(Some(met)))?
    {
        return Ok(Some(tokio_tungstenite::Connector::Rustls(std::sync::Arc::new(trust.config().map_err(std::io::Error::other)?))));
    }
    let given = codex_http_client::maybe_build_rustls_client_config_with_custom_ca().map_err(std::io::Error::other)?;
    Ok(given.map(tokio_tungstenite::Connector::Rustls))
}

/// What the authority handed to Codex vouches for at `gate`; `None` when it is not one primary's own.
fn handed_over(gate: &str) -> std::io::Result<Option<ragon_remote_node::primary_trust::Trust>> {
    let Some(file) = std::env::var_os(crate::auth::CA_ENV).map(PathBuf::from) else { return Ok(None) };
    let Some(id) = crate::auth::pin::node_of(&file) else { return Ok(None) };
    let trust = crate::auth::pin::trust(&std::fs::read(&file)?, &id, gate);
    Ok(Some(ragon_remote_node::primary_trust::Trust { system: true, ..trust }))
}

/// Says where the primary at `base` runs the session; nothing when it does not say.
///
/// # Errors
/// Another machine than the pinned primary answers there. Codex's own connection would refuse it too
/// ([`dial_tls`]); here the reason is said.
pub(crate) async fn say_place(client: &reqwest::Client, base: &str, token: &str) -> anyhow::Result<()> {
    match crate::remote_place::send(client, base, token).await {
        Ok(view) => crate::notice::say(&crate::remote_place::session_notice(&view)),
        Err(error) => {
            if let Some(why) = ragon_remote_node::primary_trust::refusal(error.as_ref()) {
                anyhow::bail!("The remote session was not started, and no key was sent: {why}.");
            }
        }
    }
    Ok(())
}

/// The second step (see the module): the primary found and checked against its pin, the address
/// set, and the CA and token handed to Codex. Called after `auth::start`, before Codex starts any
/// thread of its own.
pub async fn fill(args: Vec<OsString>, bare: &Bare, host: &str) -> anyhow::Result<Vec<OsString>> {
    use crate::remote_attach::{parse_target, prepare};
    let (home, target) = locate(host).await?;
    let bearer = crate::auth::local::current_bearer();
    let token = token_env(bare.own_token.as_deref(), bearer.as_deref()).map_err(anyhow::Error::msg)?;
    // The user's own token variable is theirs to fill: only the pin and the address are checked.
    let presence = if bare.own_token.is_some() { Some("-") } else { bearer.as_deref() };
    let session = parse_target(&target.address).map_err(|refusal| anyhow::anyhow!("{refusal}"))?;
    let plan = if session.secure {
        Some(prepare(std::env::consts::OS, &home, &target.primary, &target.address, presence, None).map_err(|refusal| anyhow::anyhow!("{refusal}"))?)
    } else {
        // `ws://` on this machine (`parse_target` refuses it elsewhere): no certificate to trust.
        None
    };
    // The one line that says where the session goes (row 3b): asked at the session's address, under
    // its pin, with the token the session will present. A primary without the route only loses it.
    let own_value = bare.own_token.as_deref().and_then(|name| std::env::var(name).ok());
    let place_token = placement_token(bare.own_token.is_some(), own_value.as_deref(), bearer.as_deref());
    if let Some(token) = place_token.as_deref() {
        let client = match &plan {
            Some(plan) => crate::remote_attach::pinned_client(plan).map_err(|refusal| anyhow::anyhow!("{refusal}"))?,
            None => crate::proxy::direct_client(Duration::from_secs(5))?,
        };
        say_place(&client, &session.http_url(), token).await?;
    }
    let ca = session_ca(plan.as_ref(), target.via_gate)?;
    let args = replace(args, &target.address).map_err(anyhow::Error::msg)?;
    hand_over(plan.as_ref(), ca.as_deref(), token);
    Ok(args)
}

/// The address of the line Codex prints to reconnect a session a bare `--remote` started
/// (`--remote <address> --remote-auth-token-env RAGON_REMOTE_AUTH_TOKEN`), when the variable is not
/// set in this shell (`token_set` false). None for every other line: it is Codex's.
pub fn reconnect_address(command: &Command, user_args: &[String], token_set: bool) -> Option<String> {
    let scan = scan(command, user_args);
    if token_set || scan.bare.is_some() || scan.token_env.as_deref() != Some(TOKEN_ENV) {
        return None;
    }
    scan.address
}

/// Whether the address on a reconnect line is the primary's own session address, compared whole:
/// another host, port, path or user is another address and never gets the token.
pub fn is_primary_address(address: &str, target: &Target) -> bool {
    match (reqwest::Url::parse(address), reqwest::Url::parse(&target.address)) {
        (Ok(given), Ok(primary)) => given == primary,
        _ => false,
    }
}

/// The reconnect line's token and CA, set as [`fill`] sets them when `address` is the primary's
/// own. Otherwise, and when the primary, its pin or the sign-in is missing, nothing is set and
/// nothing is refused: the address is Codex's, which says that the variable is not set.
pub async fn reconnect(address: &str, host: &str) {
    let _ = try_reconnect(address, host).await;
}

async fn try_reconnect(address: &str, host: &str) -> anyhow::Result<()> {
    use crate::remote_attach::{parse_target, prepare};
    let (home, target) = locate(host).await?;
    if !is_primary_address(address, &target) {
        return Ok(());
    }
    let bearer = crate::auth::local::current_bearer();
    let token = token_env(None, bearer.as_deref()).map_err(anyhow::Error::msg)?;
    let session = parse_target(&target.address).map_err(|refusal| anyhow::anyhow!("{refusal}"))?;
    let plan = if session.secure {
        Some(prepare(std::env::consts::OS, &home, &target.primary, &target.address, bearer.as_deref(), None).map_err(|refusal| anyhow::anyhow!("{refusal}"))?)
    } else {
        None
    };
    let ca = session_ca(plan.as_ref(), target.via_gate)?;
    hand_over(plan.as_ref(), ca.as_deref(), token);
    Ok(())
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

    /// Codex's grammar as far as `--remote` goes: the root and the session subcommands declare it;
    /// `exec` does not; `sandbox` and `mcp add` take the rest of the line as the command they run;
    /// an option may take several values.
    fn codex_like() -> Command {
        use clap::Arg;
        let remote = || {
            [
                Arg::new("remote").long("remote").value_name("ADDR"),
                Arg::new("remote-auth-token-env").long("remote-auth-token-env").value_name("ENV_VAR"),
            ]
        };
        let trailing = || Arg::new("command").num_args(1..).trailing_var_arg(true).allow_hyphen_values(true);
        let session = |name: &'static str| {
            Command::new(name).args(remote()).arg(Arg::new("last").long("last").action(clap::ArgAction::SetTrue)).arg(Arg::new("session"))
        };
        let mut command = Command::new("ragon")
            .arg(Arg::new("config").short('c').long("config").global(true))
            .arg(Arg::new("model").short('m').long("model"))
            .arg(Arg::new("image").short('i').long("image").num_args(1..))
            .args(remote())
            .arg(Arg::new("prompt"))
            .subcommand(session("resume"))
            .subcommand(session("fork"))
            .subcommand(Command::new("agents").args(remote()))
            .subcommand(Command::new("exec").arg(Arg::new("prompt")))
            .subcommand(Command::new("login"))
            .subcommand(Command::new("logout"))
            .subcommand(Command::new("doctor"))
            .subcommand(Command::new("sandbox").arg(trailing()))
            .subcommand(Command::new("mcp").subcommand(Command::new("add").arg(Arg::new("name")).arg(trailing())));
        command.build();
        command
    }

    /// The line as it is with [`SWITCH`] off, which the cases below were written for.
    fn find_bare(user_args: &[String]) -> Result<Option<Bare>, String> {
        super::find_bare(&codex_like(), user_args, false)
    }

    fn scoped(list: &[&str]) -> Result<Option<Bare>, String> {
        super::find_bare(&codex_like(), &words(list), true)
    }

    fn marked(list: &[&str]) -> Vec<String> {
        let user = words(list);
        let mut args: Vec<OsString> = vec!["ragon".into()];
        args.extend(user.iter().map(OsString::from));
        mark(&codex_like(), args, &user, false).unwrap().0.into_iter().skip(1).map(|a| a.to_string_lossy().into_owned()).collect()
    }

    fn bare(index: usize, own: Option<&str>) -> Option<Bare> {
        Some(Bare { index, own_token: own.map(str::to_string) })
    }

    fn two(list: &[&str]) -> Result<(), String> {
        let args: Vec<OsString> = std::iter::once("ragon").chain(list.iter().copied()).map(OsString::from).collect();
        refuse_two(&codex_like(), &args)
    }

    /// Tracker #2187: the primary's model port is closed to the network and this client uses another
    /// node, so its primary is found by its id. Each case has a process, a home and a network of its own.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_bare_remote_goes_to_the_door_of_a_primary_whose_model_port_is_closed() {
        const NAME: &str = "remote_default::tests::a_bare_remote_goes_to_the_door_of_a_primary_whose_model_port_is_closed";
        const PORT: &str = "RAGON_TEST_MODEL_PORT";
        let Ok(case) = std::env::var("RAGON_TEST_DOOR_CASE") else {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let run = |case: &str| {
                let mut run = std::process::Command::new("python3");
                run.arg(&fixture).arg(case).arg(std::env::current_exe().unwrap()).args(["--exact", NAME, "--nocapture"]).output().unwrap()
            };
            let failed: Vec<String> = ["remembered", "unpinned", "open-again", "no-door", "impostor", "intercepted"]
                .into_iter()
                .map(|case| (case, run(case)))
                .filter(|(_, end)| !end.status.success())
                .map(|(case, end)| format!("{case}: {}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr)))
                .collect();
            assert!(failed.is_empty(), "{} cases failed\n{}", failed.len(), failed.join("\n"));
            return;
        };
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let port = std::env::var(PORT).unwrap();
        let mut primary = node("fixture-id", "fixture", "::ffff:127.0.0.1");
        primary.model_port = port.parse().unwrap();
        crate::node::write_node_file(&home.join(ragon_node_locator::NODE_FILE), &primary).unwrap();
        std::fs::write(home.join("auth.json"), r#"{"version":2,"active":"fixture-id","entries":{}}"#).unwrap();
        let pin = crate::auth::pin::path(&home, "fixture-id");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        if case != "unpinned" {
            std::fs::copy(home.join("machine.pem"), &pin).unwrap();
        }
        let at_door = pin.with_file_name("door-ca.pem");
        if case == "intercepted" {
            std::fs::write(home.join("intercepted"), "").unwrap();
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        // The node this client uses is not the primary, and does not answer now.
        let found = runtime.block_on(locate("http://127.0.0.1:9"));
        let base = runtime.block_on(crate::relay_cmd::primary_base("fixture-id", None, &home, |id| find_primary(id)));
        let gate = format!("wss://fixture.local:{port}/");
        match case.as_str() {
            "remembered" => {
                let target = found.unwrap().1;
                let door = "wss://fixture.local:443/";
                assert_eq!(target, Target { primary: "fixture-id".into(), address: door.into(), via_gate: false });
                assert_eq!(base.unwrap(), "https://fixture.local:443/");
                // The session trusts the authority that the door proved, beside the pin and never in its place.
                let plan = crate::remote_attach::prepare(std::env::consts::OS, &home, "fixture-id", door, Some("-"), None).unwrap();
                assert_eq!(plan.pin.ca_path, at_door);
                let client = crate::remote_attach::pinned_client(&plan).unwrap();
                let info = runtime.block_on(crate::auth::fetch_info(&client, "https://fixture.local"));
                assert_eq!(info.unwrap().node_id, "fixture-id");
            }
            // A primary this client never met is not met here: the closed port stays the address.
            "unpinned" => {
                assert_eq!(found.unwrap().1.address, gate);
                assert_eq!(base.unwrap(), format!("https://fixture.local:{port}/"));
                assert_eq!(std::fs::read_dir(pin.parent().unwrap()).unwrap().count(), 0, "nothing is pinned");
                return;
            }
            // The port is open, or nobody is at the door: the address stays the model port's.
            "open-again" | "no-door" => {
                assert_eq!(found.unwrap().1.address, gate);
                assert_eq!(base.unwrap(), format!("https://fixture.local:{port}/"));
                assert!(!at_door.exists());
            }
            // Another machine at the door is never given a session.
            _ => {
                // Whoever is in between shows no door at all: what is left is the closed model port.
                let closed = |address: &str| case == "intercepted" && address.ends_with(&format!(".local:{port}/"));
                for address in [found.map(|(_, target)| target.address).map_err(|error| error.to_string()), base] {
                    assert!(address.as_ref().map_or(true, |address| closed(address)), "{address:?}");
                }
                assert!(!at_door.exists());
            }
        }
        assert_eq!(std::fs::read(&pin).unwrap(), std::fs::read(home.join("machine.pem")).unwrap(), "the pin stays");
    }

    /// Tracker #2475: account commands go to the node this client uses, a secondary under an authority of
    /// its own, also after a bare `--remote` met the primary at its door.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_slash_command_asks_the_secondary_beside_a_session_at_the_primarys_door() {
        const NAME: &str = "remote_default::tests::a_slash_command_asks_the_secondary_beside_a_session_at_the_primarys_door";
        if std::env::var_os("RAGON_TEST_DOOR_CASE").is_none() {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let end = std::process::Command::new("python3").arg(&fixture).arg("secondary").arg(std::env::current_exe().unwrap()).args(["--exact", NAME, "--nocapture"]).output().unwrap();
            assert!(end.status.success(), "{}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr));
            return;
        }
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let gate = format!("https://secondary.local:{}", std::env::var("RAGON_TEST_GATE_PORT").unwrap());
        let mut primary = node("fixture-id", "fixture", "::ffff:127.0.0.1");
        primary.model_port = std::env::var("RAGON_TEST_MODEL_PORT").unwrap().parse().unwrap();
        crate::node::write_node_file(&home.join(ragon_node_locator::NODE_FILE), &primary).unwrap();
        let pin = crate::auth::pin::path(&home, "fixture-id");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::copy(home.join("machine.pem"), &pin).unwrap();
        // SAFETY: this process runs this one test, and nothing else reads the environment now.
        unsafe { std::env::set_var("RAGON_API_KEY", "a-key") };
        // A session's start, in the launcher's order.
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(crate::auth::trust_pinned_ca(&gate, &home)).unwrap();
        assert!(runtime.block_on(crate::auth::start(&gate, &home, false)).unwrap());
        let users = || crate::auth::slash::command("users", "");
        assert_eq!(users(), ["username=someone"], "before the remote session");
        let (_, target) = runtime.block_on(locate(&gate)).unwrap();
        assert_eq!(target, Target { primary: "fixture-id".into(), address: "wss://fixture.local:443/".into(), via_gate: false });
        let plan = crate::remote_attach::prepare(std::env::consts::OS, &home, &target.primary, &target.address, Some("-"), None).unwrap();
        let ca = session_ca(Some(&plan), target.via_gate).unwrap();
        assert!(ca.as_ref().unwrap().ends_with(BUNDLE_FILE));
        hand_over(Some(&plan), ca.as_deref(), None);
        assert_eq!(users(), ["username=someone"], "beside the remote session");
        // By its id, not only by the first authority of that file.
        assert_eq!(crate::proxy::trust_at(&gate).and_then(|trust| trust.node).as_deref(), Some("secondary-id"));
    }

    #[test]
    fn a_second_remote_is_refused() {
        for line in [
            &["--remote", "-m", "x", "resume", "--remote", "wss://o:1/"][..],
            &["--remote", "wss://o:1/", "resume", "--remote"],
            &["--remote=wss://o:1/", "resume", "--remote=wss://o:1/"],
            &["--remote", "wss://o:1/", "--remote", "wss://p:1/"],
            &["--remote", "--remote"],
            &["resume", "--remote", "--remote=wss://o:1/"],
            &["fix it", "--remote", "--remote", "wss://o:1/"],
            // Ragon's flags, whose values are not commands.
            &["--remote", "--node", "web", "resume", "--remote", "wss://o:1/"],
            &["--remote", "--node=web", "resume", "--remote", "wss://o:1/"],
            &["--remote", "wss://o:1/", "--watch", "web", "resume", "--remote", "wss://p:1/"],
            // Both before one of Ragon's own commands.
            &["--remote", "wss://o:1/", "--remote", "-m", "x", "web"],
            &["--remote", "wss://o:1/", "--remote", "-m", "x", "login"],
            &["--remote", "-m", "x", "agents", "--remote", "wss://o:1/"],
            // A command Ragon adds a line to and Codex runs.
            &["--remote", "-m", "x", "doctor", "--remote", "wss://o:1/"],
            // Codex's grammar refuses the line anyway.
            &["--remote", "-m", "x", "exec", "--remote", "wss://o:1/"],
            &["--remote", "--unknown", "resume", "--remote", "wss://o:1/"],
        ] {
            assert_eq!(two(line), Err(TWO_REMOTES.to_string()), "{line:?}");
        }
    }

    #[test]
    fn a_remote_that_is_not_the_sessions_is_not_a_second_one() {
        for line in [
            &["--remote"][..],
            &["--remote", "wss://o:1/", "resume"],
            &["-m", "x", "resume", "--remote=wss://o:1/"],
            &["mcp", "add", "srv", "npx", "--remote", "a", "--remote", "b"],
            &["sandbox", "app", "--remote", "--remote=b"],
            &["web", "--remote", "a", "--remote", "b"],
            // The word after `--username` is the name, whatever it looks like.
            &["--remote=wss://o:1/", "login", "--username", "--remote=demo", "--password-stdin"],
            &["--remote=wss://o:1/", "login", "--username=--remote=demo", "--password-stdin"],
            &["--remote", "wss://o:1/", "login", "--username", "--remote=demo", "--create"],
            // Read by the launcher, which refuses the word itself or hands it to Codex without the
            // first one: the token goes to neither.
            &["--remote", "-m", "x", "login", "--remote", "wss://o:1/"],
            &["--remote", "-m", "x", "logout", "--remote", "wss://o:1/"],
            &["--remote", "-m", "x", "sessions", "--remote", "wss://o:1/"],
            &["--remote", "--", "--remote", "wss://o:1/"],
            &["--remote", "wss://o:1/", "--", "--remote"],
            &["--remote", "wss://o:1/", "--remote", "--help"],
        ] {
            assert_eq!(two(line), Ok(()), "{line:?}");
        }
    }

    #[test]
    fn only_a_flag_with_no_value_is_bare() {
        assert_eq!(find_bare(&words(&["--remote"])).unwrap(), bare(0, None));
        assert_eq!(find_bare(&words(&["--remote", "--model", "m"])).unwrap(), bare(0, None));
        assert_eq!(find_bare(&words(&["resume", "--last", "--remote"])).unwrap(), bare(2, None));
        assert_eq!(find_bare(&words(&["--remote", "--", "fix it"])).unwrap(), bare(0, None));
        assert_eq!(find_bare(&words(&["--remote", "--remote-auth-token-env", "MINE"])).unwrap(), bare(0, Some("MINE")));
        assert_eq!(find_bare(&words(&["--remote-auth-token-env=MINE", "--remote"])).unwrap(), bare(1, Some("MINE")));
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
            assert_eq!(find_bare(&words(case)), Ok(None), "{case:?}");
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
    fn a_node_beside_a_bare_remote_is_refused_and_auto_never_reaches_codex() {
        assert_eq!(
            marked(&["--node", "auto", "resume", "--remote", "--last"]),
            words(&["resume", "--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV, "--last"])
        );
        assert_eq!(marked(&["--remote", "--node=auto", "--", "--node", "x"]), words(&["--remote", PLACEHOLDER, "--remote-auth-token-env", TOKEN_ENV, "--", "--node", "x"]));
        for bad in [&["--remote", "--node"][..], &["--remote", "--node", "--last"], &["--remote", "--node="], &["--remote", "--node", "spark-2"], &["--node=spark-2", "resume", "--remote"]] {
            let refused = find_bare(&words(bad)).unwrap_err();
            assert!(refused.contains("cannot run on another node") && refused.contains("runs on the primary"), "{bad:?}: {refused}");
        }
        // Without a bare `--remote`, `--node` is not Ragon's here: other commands keep theirs.
        for other in [&["node", "remote", "join", "--node", "x"][..], &["--remote", "wss://p:8000/", "--node", "x"], &["--node"]] {
            assert_eq!(find_bare(&words(other)), Ok(None), "{other:?}");
            assert_eq!(marked(other), words(other), "{other:?}");
        }
    }

    /// The placement calls present the token the session will: the user's own variable's value
    /// when they named one (never the account's then), else the account's.
    #[test]
    fn placement_uses_the_sessions_own_token() {
        assert_eq!(placement_token(false, None, Some(" acct ")).as_deref(), Some("acct"));
        assert_eq!(placement_token(true, Some("mine"), Some("acct")).as_deref(), Some("mine"));
        assert_eq!(placement_token(true, None, Some("acct")), None);
        assert_eq!(placement_token(false, Some("mine"), None), None);
        assert_eq!(placement_token(false, None, Some(" ")), None);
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

    #[test]
    fn a_bundle_is_written_whole_over_an_older_one_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote.pem");
        write_whole(&path, "OLD\n").unwrap();
        write_whole(&path, "NEW\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "NEW\n");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [OsString::from("remote.pem")]);
        // A folder that is not there is an error, not a silent success.
        assert!(write_whole(&dir.path().join("no/such/remote.pem"), "X").is_err());
    }

    #[test]
    fn only_the_first_placeholder_is_replaced() {
        let args: Vec<OsString> = ["ragon", PLACEHOLDER, PLACEHOLDER].iter().map(OsString::from).collect();
        let done = replace(args, "wss://p:8000/").unwrap();
        assert_eq!(done[1], OsString::from("wss://p:8000/"));
        assert_eq!(done[2], OsString::from(PLACEHOLDER));
    }

    /// Codex takes the address from the subcommand and the token variable from the root when only
    /// the root names one: the account's token would go to the address the subcommand names.
    #[test]
    fn a_bare_remote_beside_an_address_is_refused_whatever_the_switch() {
        for line in [
            &["--remote", "-m", "x", "resume", "--remote", "wss://other.example:8000/"][..],
            &["--remote", "-m", "x", "fork", "--remote=wss://other.example:8000/", "abc"],
            &["--remote", "-c", "a=b", "resume", "--last", "--remote", "wss://other.example:8000/"],
            &["--remote", "wss://other.example:8000/", "resume", "--remote"],
            &["--remote", "--node", "spark-2", "resume", "--remote", "wss://other.example:8000/"],
        ] {
            for switch in [false, true] {
                let user = words(line);
                assert_eq!(super::find_bare(&codex_like(), &user, switch), Err(TWO_REMOTES.to_string()), "{line:?} {switch}");
                let args: Vec<OsString> = std::iter::once("ragon").chain(line.iter().copied()).map(OsString::from).collect();
                assert_eq!(mark(&codex_like(), args, &user, switch), Err(TWO_REMOTES.to_string()), "{line:?} {switch}");
            }
        }
        // Words after `--` are the prompt, not a second address.
        for switch in [false, true] {
            assert_eq!(super::find_bare(&codex_like(), &words(&["--remote", "--", "--remote", "wss://o:1/"]), switch), Ok(bare(0, None)));
        }
    }

    #[test]
    fn with_the_switch_a_commands_own_remote_is_never_touched() {
        for line in [
            &["mcp", "add", "srv", "npx", "pkg", "--remote"][..],
            &["-c", "x=1", "mcp", "add", "srv", "npx", "--remote", "-y"],
            &["sandbox", "python", "app.py", "--remote"],
            &["exec", "--remote"],
            &["--remote", "-m", "x", "exec", "hi"],
            // Ragon's own commands: their `--remote` is theirs to refuse.
            &["web", "--remote"],
            &["delegate", "watch", "--remote"],
            &["-c", "x=1", "chat", "--remote"],
            // An option's value is not a flag.
            &["-m", "--remote"],
        ] {
            assert_eq!(scoped(line), Ok(None), "{line:?}");
            let args: Vec<OsString> = std::iter::once("ragon").chain(line.iter().copied()).map(OsString::from).collect();
            assert_eq!(mark(&codex_like(), args.clone(), &words(line), true), Ok((args, None)), "{line:?}");
            // Off: as before the switch, the flag is taken for the session's.
            assert!(matches!(find_bare(&words(line)), Ok(Some(_))), "{line:?}");
        }
    }

    #[test]
    fn with_the_switch_a_sessions_bare_remote_is_found_as_without_it() {
        for line in [
            &["--remote"][..],
            &["--remote", "--model", "m"],
            &["resume", "--last", "--remote"],
            &["fork", "--remote", "--last"],
            &["--remote", "--", "fix it"],
            &["fix it", "--remote"],
            &["--remote", "--remote-auth-token-env", "MINE"],
            &["--remote-auth-token-env=MINE", "--remote"],
            // A node named as a command is still a node.
            &["--node", "web", "resume", "--remote"],
            &["--node=auto", "--remote"],
            // Codex's: an address, whatever the word; the help; the prompt.
            &["--remote", "resume"],
            &["--remote", "wss://p:8000/"],
            &["--remote="],
            &["-h", "--remote"],
            &["--", "--remote"],
        ] {
            assert_eq!(scoped(line), find_bare(&words(line)), "{line:?}");
        }
        assert!(scoped(&["--remote", "--node"]).is_err());
    }

    #[test]
    fn the_marked_line_parses_as_codex_reads_it() {
        let user = words(&["-m", "x", "resume", "--remote", "--last"]);
        let args: Vec<OsString> = std::iter::once("ragon").chain(user.iter().map(String::as_str)).map(OsString::from).collect();
        let (args, _) = mark(&codex_like(), args, &user, true).unwrap();
        let matches = codex_like().try_get_matches_from(args).unwrap();
        let (name, resume) = matches.subcommand().unwrap();
        assert_eq!(name, "resume");
        assert_eq!(resume.get_one::<String>("remote").map(String::as_str), Some(PLACEHOLDER));
        assert_eq!(resume.get_one::<String>("remote-auth-token-env").map(String::as_str), Some(TOKEN_ENV));
    }

    #[test]
    fn the_switch_is_on_unless_the_config_turns_it_off() {
        for on in ["", "[features]\n", "[features]\nother = false\n", "remote_default = false\n"] {
            assert!(switched_on(on), "{on:?}");
        }
        assert!(switched_on("[features]\nremote_default = true\n"));
        assert!(switched_on("\u{feff}model = \"m\"\nfeatures.remote_default = true\n"));
        for off in ["[features]\nremote_default = false\n", "[features]\nremote_default = \"true\"\n", "[features\nremote_default = true"] {
            assert!(!switched_on(off), "{off:?}");
        }
    }

    #[test]
    fn only_the_reconnect_line_asks_for_the_token_again() {
        let address = |list: &[&str], set| reconnect_address(&codex_like(), &words(list), set);
        let primary = "wss://spark-1.local:8000/";
        // Codex's hint puts the root options before `resume <id>`.
        let hint = ["--remote", primary, "--remote-auth-token-env", TOKEN_ENV, "resume", "abc"];
        assert_eq!(address(&hint, false).as_deref(), Some(primary));
        assert_eq!(address(&["resume", "abc", &format!("--remote={primary}"), &format!("--remote-auth-token-env={TOKEN_ENV}")], false).as_deref(), Some(primary));
        // Set in this shell already: Codex reads it as it is.
        assert_eq!(address(&hint, true), None);
        for other in [
            &["--remote", primary][..],
            &["--remote", primary, "--remote-auth-token-env", "MINE"],
            &["--remote", primary, "--", "--remote-auth-token-env", TOKEN_ENV],
            &["--remote-auth-token-env", TOKEN_ENV],
            &["--remote", "--remote-auth-token-env", TOKEN_ENV],
            &["web", "--remote", primary, "--remote-auth-token-env", TOKEN_ENV],
        ] {
            assert_eq!(address(other, false), None, "{other:?}");
        }
    }

    #[test]
    fn a_reconnect_line_gets_the_token_for_the_primarys_own_address_only() {
        let target = Target { primary: "P".into(), address: "wss://spark-1.local:8000/".into(), via_gate: true };
        for same in ["wss://spark-1.local:8000/", "wss://spark-1.local:8000", "wss://SPARK-1.local:8000/"] {
            assert!(is_primary_address(same, &target), "{same}");
        }
        for other in [
            "wss://spark-2.local:8000/",
            "wss://spark-1.local:9000/",
            "ws://spark-1.local:8000/",
            "wss://spark-1.local.example:8000/",
            "wss://spark-1.local:8000@other.example/",
            "wss://spark-1.local:8000/x",
            "spark-1.local:8000",
            "",
        ] {
            assert!(!is_primary_address(other, &target), "{other}");
        }
    }
}
