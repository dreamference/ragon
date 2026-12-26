//! Finding the Ragon node (specs/DREAMFERENCE_RAGON_NODE.md §5.3, §6).
//!
//! Before the client/server split the launcher talked to `localhost:8000` unless told otherwise.
//! It now resolves where the model server is through tiers, the first that yields a host winning:
//!
//! 1. `DREAMFERENCE_VLLM_HOST`, then `vllm_host` in a configuration file: "I know where it is";
//! 2. `RAGON_NODE=<name>`: one node, for one command;
//! 3. this machine is a node (it has `~/.config/dreamference/node-id`): loopback, and no browse;
//!    but when it follows a primary, that primary, found by its id ([`own_primary`]);
//! 3a. the remembered node's overlay name (`ragon-<id>.<domain>`, REMOTE_ACCESS §5), when
//!    NetBird's client says it is connected to management and the name resolves: no browse, and
//!    it works off the LAN. The name carries the id, so it can only be that node. A node that
//!    enrolled before the rename keeps `mightling-<id>`, which is accepted too
//!    ([`locator::LEGACY_OVERLAY_PREFIXES`]); the name still comes only from the join bundle or a
//!    LAN advert;
//! 4. the node remembered in `$CODEX_HOME/node.json`, found again on the network **by its id**, so
//!    an address change costs nothing; its last address is tried only when a browse returns
//!    nothing at all;
//! 5. a browse of `_ragon-node._tcp`: one node is used and remembered. Of several, the one that
//!    serves a coding model is used when it is the only one, or the only one not stopped; when
//!    two or more serve one, the session uses the least loaded (the quickest to answer
//!    `/v1/models`, owner Q108) without remembering it, and the next session picks again.
//!
//! When a browse misses (nothing answered, the remembered node did not, or the pinned one is not
//! there), a Linux client whose own Wi-Fi saves power gets one more line saying so, with the
//! commands that turn it off: power saving loses most of the multicast a browse is (measured).
//! It is a hint, never a failure, and `ragon` runs none of it
//! (`ragon_node_locator::wifi_power_save_hint`).
//!
//! Only primaries are listed (specs/DREAMFERENCE_FRONTDOOR.md R11): what a browse finds goes through
//! [`primaries`] before it is shown or chosen from, and a primary is shown by its cluster's name.
//! A machine that is looked for, by its id, a name or an address, is found whatever it is, and when
//! it is a node of a cluster, that cluster's primary is used in its place ([`led`]): no client sends
//! a node anything (FRONTDOOR §1, R47). A machine that is itself a node does the same (tier 3): only
//! a machine that follows no primary uses its own model server. When the primary is off, a session
//! waits for it and says why ([`session_host`]); any other command says so and ends ([`Down`]).
//!
//! A node other than the remembered one is never adopted silently: prompts and source code go to
//! whichever node is chosen. `ragon node list|use|forget` is the same logic from a shell.
//!
//! Only this module browses. `ragon-search` and the others read `node.json` through the
//! `ragon-node-locator` crate, so they need no multicast and work inside the sandbox.

use std::io::IsTerminal;
use std::io::Write;
use std::net::IpAddr;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use anyhow::{Context, bail};
pub use ragon_node_locator::Node;
use ragon_node_locator as locator;

/// How long a machine with a node id waits for anything to listen on its own model port.
const OWN_PORT_WAIT: Duration = Duration::from_secs(30);
/// How long one look at the own port may spend connecting. Shorter than the limit on the whole
/// request, so that a connection not made in time counts as nothing listening: Windows tries a
/// refused loopback connection again for about two seconds before it reports the refusal.
const OWN_PORT_CONNECT_LIMIT: Duration = Duration::from_secs(1);
/// How long one look at the own port waits in all; running out after connecting means something
/// listens and has not answered yet.
const OWN_PORT_ANSWER_LIMIT: Duration = Duration::from_secs(2);
/// How long another machine may take to accept a connection, in a session that waits for it.
const AWAY_CONNECT_LIMIT: Duration = Duration::from_secs(5);

/// How long a browse may take when nothing answers.
const BROWSE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a browse for one node (remembered, or named) may take before that node answers. The
/// browse sends its query at 0, 1 and 3 s (`mdns-sd` doubles the interval), so this is one query
/// more than [`BROWSE_TIMEOUT`] allows: on the owner's desktop, on Wi-Fi with power saving, the
/// remembered node missed a 2 s browse in five of ten runs, each then saved only by
/// its last address. The browse still ends as soon as the node answers.
const WANTED_TIMEOUT: Duration = Duration::from_millis(4500);

/// How long a browse may take: longer when it waits for one node.
fn browse_timeout(wanted: Option<&Node>) -> Duration {
    match wanted {
        Some(node) if !node.node.is_empty() || !node.name.trim().is_empty() => WANTED_TIMEOUT,
        _ => BROWSE_TIMEOUT,
    }
}

/// How long to keep listening after the first answer, for a second node or a better address.
/// When a node is remembered, only its own answer starts this (see [`after_answer`]).
const SETTLE: Duration = Duration::from_millis(1500);

/// What a browse does after an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listen {
    /// Stop now: the remembered node answered where it is remembered.
    Stop,
    /// Keep listening for [`SETTLE`] after the first such answer, then stop.
    Settle,
    /// Keep listening until the browse's deadline.
    Deadline,
}

/// Decides, after each answer, how much longer the browse listens. With no node wanted, the first
/// answer from a node that is [`serving`] starts [`SETTLE`]. With one wanted, another node's answer starts nothing: on Wi-Fi the
/// wanted node often answers well after another one, and settling on the first answer declared it
/// gone (a client on the owner's desktop, with a second, stopped node advertised: two of
/// four `ragon exec` runs said the remembered node was not on the network, and `ragon node use
/// <name>` said there was no such node). The wanted node is the remembered one, by its id, or, with
/// no id, the one named by `RAGON_NODE` or `ragon node use` (its name, address or id, as
/// [`matches`] reads them).
///
/// With nothing wanted, a node whose model server is stopped, or one without a coding model,
/// starts nothing either: a client with nothing remembered would otherwise end the browse with
/// only such a node and adopt it (the owner keeps a second node advertised with its model server
/// usually stopped).
fn after_answer(wanted: Option<&Node>, found: &[Advert]) -> Listen {
    let any_serving = || if found.iter().any(serving) { Listen::Settle } else { Listen::Deadline };
    let Some(wanted) = wanted else {
        return any_serving();
    };
    if wanted.node.is_empty() {
        if wanted.name.trim().is_empty() {
            return any_serving();
        }
        // A host name, an address or an id is one machine's. A cluster's name may be another's too.
        return if let Some(seen) = found.iter().find(|seen| matches(seen, &wanted.name)) {
            if seen.follows.is_some() { until_its_primary(seen, found) } else { Listen::Stop }
        } else if found.iter().any(|seen| names_cluster(seen, &wanted.name)) {
            Listen::Settle
        } else {
            Listen::Deadline
        };
    }
    let same_id = || found.iter().filter(|seen| seen.node.node == wanted.node);
    match same_id().find(|seen| seen.addresses.contains(&wanted.address)).or_else(|| same_id().next()) {
        None => Listen::Deadline,
        Some(seen) if seen.follows.is_some() => until_its_primary(seen, found),
        Some(seen) if seen.addresses.contains(&wanted.address) => Listen::Stop,
        Some(_) => Listen::Settle,
    }
}

/// How long to listen once the wanted machine turned out to be a node: until its primary answers.
fn until_its_primary(node: &Advert, found: &[Advert]) -> Listen {
    match led(found, node) {
        Err(_) => Listen::Deadline,
        Ok(_) => Listen::Settle,
    }
}

/// Whether a primary offers a coding model that is not advertised as stopped: the only kind of
/// machine a client may end up using without being told which.
fn serving(advert: &Advert) -> bool {
    !advert.behind && advert.main && advert.state != "stopped"
}

/// The one rule for what a client lists and chooses from (FRONTDOOR R11): the primaries. A machine
/// that says it is a node of a cluster, or is not paired yet, is left out. An advert that says
/// nothing about it, as every one up to 0.9.11, is a primary's.
pub fn primaries(adverts: &[Advert]) -> Vec<Advert> {
    adverts.iter().filter(|advert| !advert.behind).cloned().collect()
}

/// A primary that cannot be used now because it is away: its machine is off, or its model server is
/// stopped. A session waits for it and says so ([`session_host`]; FRONTDOOR R47); every other
/// command prints `text` and ends. Nothing stands in for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Down {
    /// The primary as the user knows it.
    pub primary: String,
    /// What is known of it, its id and its last address where there are any: a session waits for this
    /// machine and for no other.
    pub node: Node,
    /// Why it cannot be used, as the end of "the primary, which ...": [`AWAY`], [`STOPPED`] or [`NOT_READY`].
    pub why: &'static str,
    pub text: String,
}

const AWAY: &str = ragon_queue::AWAY;
const STOPPED: &str = "whose model server is stopped (`ragon-admin server start` on it starts it)";
const NOT_READY: &str = "whose model server is not ready";

impl Down {
    fn away(primary: impl Into<String>, text: String) -> Down {
        Down { primary: primary.into(), node: Node::default(), why: AWAY, text }
    }

    /// [`Down::away`] for a node this machine knows.
    fn known(node: &Node, text: String) -> Down {
        Down { node: node.clone(), ..Down::away(label(node), text) }
    }

    /// Whether this id and name are the machine's: by the id, or by the name where its advert had none.
    fn is(&self, id: &str, name: &str) -> bool {
        let Node { node, name: own, .. } = &self.node;
        if node.is_empty() { !own.is_empty() && own.eq_ignore_ascii_case(name) } else { node == id }
    }

    /// The one sentence of a session that waits.
    fn waiting(&self) -> String {
        ragon_queue::waiting(&self.primary, self.why)
    }
}

impl std::fmt::Display for Down {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Down {}

/// Why the primary of a cluster is not used.
#[derive(Clone, Debug, PartialEq, Eq)]
enum NoStep {
    /// It cannot be told which machine it is; waiting would not help.
    Refused(String),
    Down(Down),
}

impl From<NoStep> for Resolution {
    fn from(no: NoStep) -> Resolution {
        match no {
            NoStep::Refused(message) => Resolution::Refused(message),
            NoStep::Down(down) => Resolution::Down(down),
        }
    }
}

/// The step from a machine to the one a client uses in its place: `None` for a machine that serves
/// clients itself, the primary for a node of its cluster. It is decided from the adverts alone,
/// before anything is asked of either machine.
///
/// # Errors
/// The node's primary did not answer, or cannot be told: the text says so. There is no fallback to
/// the node, nor to another machine (FRONTDOOR R47).
fn led(found: &[Advert], advert: &Advert) -> Result<Option<Advert>, NoStep> {
    let Some(id) = &advert.follows else { return Ok(None) };
    let node = label(&advert.node);
    if id.is_empty() {
        return Err(NoStep::Refused(mute(node)));
    }
    match the_primary(found, id, None).map_err(NoStep::Refused)? {
        Some(primary) => Ok(Some(primary.clone())),
        None => Err(NoStep::Down(no_answer(node, id))),
    }
}

/// `who` follows the primary `id`, which did not answer a browse and has no last address here.
fn no_answer(who: &str, id: &str) -> Down {
    let primary = locator::short_node_id(id);
    let text = format!("{who} is a node of a cluster, and the cluster's primary ({primary}) does not answer on this network.\n{ONLY_THE_PRIMARY}");
    Down { node: Node { node: id.to_string(), ..Node::default() }, ..Down::away(primary, text) }
}

/// Whether two records are of one machine: by the id, or by the address where neither has one.
fn same_machine(one: &Node, other: &Node) -> bool {
    one.node == other.node && (!one.node.is_empty() || (one.address == other.address && one.model_port == other.model_port))
}

/// What a session that waits for `waited` goes on with: the choice it was started with, whatever is
/// chosen on this machine meanwhile (`now`). Only what `now` says of the same machine is taken.
fn still(started: &Inputs, now: Inputs, waited: &Down) -> Inputs {
    let same = |one: Option<&Node>, other: Option<&Node>| match (one, other) {
        (Some(one), Some(other)) => same_machine(one, other),
        (one, other) => one.is_none() && other.is_none(),
    };
    let newer = now.remembered.as_ref().is_some_and(|node| same_machine(node, &waited.node));
    let instead = now.remembered.clone().filter(|_| !newer && !same(started.remembered.as_ref(), now.remembered.as_ref()));
    let remembered = if instead.is_some() || now.remembered.is_none() { started.remembered.clone() } else { now.remembered.clone() };
    let kept = Inputs { remembered, instead, own: now.own, ..started.clone() };
    // Whether the VPN is up was asked for the machine that is remembered now.
    if same(kept.remembered.as_ref(), now.remembered.as_ref()) && now.configured == kept.configured && now.primary == kept.primary {
        Inputs { overlay: now.overlay, netbird_connected: now.netbird_connected, network_error: now.network_error, ..kept }
    } else {
        over_the_vpn(kept)
    }
}

/// An address to try for a machine that a session waits for and that is not in sight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    node: Node,
    /// The address was saved without saying whose it is: used only where that machine says it is there.
    unnamed: bool,
}

/// The addresses on this network at which `waited` may be, in this order: where it was seen last, and
/// where this machine remembers it, since before the wait or from another window.
fn places(inputs: &Inputs, waited: &Down) -> Vec<Place> {
    let mut places: Vec<Place> = Vec::new();
    let saved = [inputs.remembered.as_ref(), inputs.instead.as_ref()].into_iter().flatten().filter_map(|node| {
        if waited.is(&node.node, &node.name) {
            return Some(Place { node: node.clone(), unnamed: false });
        }
        let unnamed = node.node.is_empty() && (node.name.is_empty() || node.name.eq_ignore_ascii_case(&waited.node.name));
        unnamed.then(|| Place { node: Node { address: node.address.clone(), model_port: node.model_port, ..waited.node.clone() }, unnamed })
    });
    for place in std::iter::once(Place { node: waited.node.clone(), unnamed: false }).chain(saved) {
        let node = &place.node;
        let known = places.iter().any(|known| known.node.address == node.address && known.node.model_port == node.model_port);
        if !known && !node.address.is_empty() && !node.overlay_only() {
            places.push(place);
        }
    }
    places
}

/// The next look of a session that waits for `waited`: that machine and no other, whatever else is
/// in sight. `inputs` is what the session was started with ([`still`]). The tiers are asked only
/// where they lead to that machine without a choice: a configured address, and the VPN. Elsewhere it
/// is looked for by its id, or by its own name when its advert has none, and then tried at its
/// [`places`], where [`at_a_place`] asks who is there.
fn look_again(inputs: &Inputs, browser: &dyn Browser, waited: &Down) -> Resolution {
    let id = waited.node.node.as_str();
    let configured = inputs.configured.as_deref().filter(|host| !host.trim().is_empty());
    let pinned = inputs.pinned.as_deref().filter(|name| configured.is_none() && !name.trim().is_empty());
    let remembered = inputs.remembered.as_ref();
    let by_the_tiers = if let Some(host) = configured {
        id.is_empty() || overlay_node(host, remembered).is_some_and(|node| node.node == id)
    } else {
        pinned.is_none() && inputs.primary.is_none() && remembered.is_some_and(|node| node.node == id && inputs.uses_overlay(node))
    };
    if by_the_tiers {
        return resolve(inputs, browser);
    }
    let places = places(inputs, waited);
    // Known by its address alone, it cannot be told from another machine in sight.
    let found = if id.is_empty() && waited.node.name.is_empty() {
        Vec::new()
    } else {
        // An advert without an id is known by its name only.
        browser.browse(Some(&if id.is_empty() { named(&waited.node.name) } else { places.first().map_or(&waited.node, |place| &place.node).clone() }))
    };
    let seen = match claimant(&found, waited, &places, pinned) {
        Err(message) => return Resolution::Refused(message),
        Ok(seen) => seen,
    };
    if let Some(mut advert) = seen {
        let now = inputs.remembered_now();
        // Never written over a machine that was chosen during the wait.
        let replaces = inputs.instead.is_none()
            && now.is_none_or(|node| {
                node.node == id || found.iter().any(|seen| seen.node.node == node.node && seen.follows.as_deref() == Some(id))
            });
        let own = inputs.primary.as_deref() == Some(id);
        let remember = !id.is_empty() && pinned.is_none() && advert.state != "stopped" && (replaces || own);
        if let Some(place) = places.iter().find(|place| advert.addresses.contains(&place.node.address)) {
            advert.node.address.clone_from(&place.node.address);
        }
        let note = if own && now.is_none_or(|node| node.node != id) {
            Some(moved_note("This machine", &advert))
        } else {
            let record = remembered.filter(|node| !id.is_empty() && node.node == id);
            record.filter(|node| node.address != advert.node.address).map(|_| now_at(&advert))
        };
        return arrive(&found, advert, remember, note);
    }
    let places: Vec<Place> = places.into_iter().filter(|place| now_a_nodes(&found, &place.node, inputs).is_none()).collect();
    if places.is_empty() { Resolution::Down(waited.clone()) } else { Resolution::Places(places) }
}

/// The advert of the machine `waited` among `found`. Of several that claim its id, or its name where
/// it has no id, the one that is pinned or that answers at one of its `places` is taken.
fn claimant(found: &[Advert], waited: &Down, places: &[Place], pinned: Option<&str>) -> Result<Option<Advert>, String> {
    let id = waited.node.node.as_str();
    let mut claim: Vec<Advert> = found.iter().filter(|advert| waited.is(&advert.node.node, &advert.node.name)).cloned().collect();
    if let Some(name) = pinned
        && claim.iter().any(|advert| is_at(advert, name))
    {
        claim.retain(|advert| is_at(advert, name));
    }
    let there = |place: &Place| claim.iter().find(|advert| !advert.behind && advert.addresses.contains(&place.node.address));
    if let Some(advert) = places.iter().find_map(there) {
        return Ok(Some(advert.clone()));
    }
    if id.is_empty() {
        return Ok(the_one(&claim, &waited.node.name)?.cloned());
    }
    let seen = the_primary(&claim, id, None)?.cloned();
    // It may have become a node meanwhile, and a pin may name a machine that is not paired.
    Ok(seen.or_else(|| claim.into_iter().find(|advert| advert.follows.is_some() || pinned.is_some())))
}

/// Which of its [`places`] the machine `waited` is at: the first where it says so itself, whoever has
/// the others now; else the first where something answers that [`confirmed`] lets pass.
async fn at_a_place<B: Browser>(places: Vec<Place>, inputs: &Inputs, browser: &B, waited: &Down) -> Resolution {
    let mut others = Vec::new();
    for Place { node, unnamed } in places {
        let url = node.model_url();
        let who = match locator::codex_home() {
            Some(home) => crate::auth::who_answers(&url, &home).await,
            None => None,
        };
        let there = Resolution::LastAddress { node, note: None };
        if who.as_ref().is_some_and(|who| waited.is(&who.node_id, &who.name)) {
            return confirmed(there, inputs, browser, Some(waited)).await;
        }
        if !unnamed && (who.is_some() || !silent(&url).await) {
            others.push(there);
        }
    }
    for there in others {
        let end = confirmed(there, inputs, browser, Some(waited)).await;
        if !matches!(end, Resolution::Down(_)) {
            return end;
        }
    }
    Resolution::Down(waited.clone())
}

/// What a client says when a cluster's primary is silent.
const ONLY_THE_PRIMARY: &str = "Ragon works through the primary only, never through a node. Start the primary, then try again.";

/// The primary with this id among `found`. Of several that claim it, only the one at `address`,
/// where it is remembered, is taken.
fn the_primary<'a>(found: &'a [Advert], id: &str, address: Option<&str>) -> Result<Option<&'a Advert>, String> {
    let claim: Vec<&Advert> = found.iter().filter(|advert| !advert.behind && advert.node.node == id).collect();
    if claim.len() < 2 {
        return Ok(claim.first().copied());
    }
    if let Some(known) = claim.iter().find(|advert| address.is_some_and(|address| advert.addresses.iter().any(|a| a == address))) {
        return Ok(Some(known));
    }
    let claim: Vec<Advert> = claim.into_iter().cloned().collect();
    Err(format!(
        "{} machines say they are the primary {}:{}\nName the right one by its address: ragon node use <address>",
        claim.len(),
        locator::short_node_id(id),
        listing(&claim, None)
    ))
}

/// Uses `advert`, or its primary when it is a node; the note then says that this client moved.
fn arrive(found: &[Advert], advert: Advert, remember: bool, note: Option<String>) -> Resolution {
    match led(found, &advert) {
        Err(no) => no.into(),
        Ok(None) => checked(advert, remember, note),
        Ok(Some(primary)) => {
            let note = moved_note(label(&advert.node), &primary);
            checked(primary, remember, Some(note))
        }
    }
}

/// Why the last address of `silent` is not tried: it now belongs to a node of a cluster, which may be
/// this machine.
fn now_a_nodes(found: &[Advert], silent: &Node, inputs: &Inputs) -> Option<Down> {
    let node = if inputs.is_here(&silent.address) {
        "this machine"
    } else {
        label(&found.iter().find(|advert| advert.follows.is_some() && advert.addresses.contains(&silent.address))?.node)
    };
    let text = format!(
        "{} did not answer a browse of this network, and its last address, {}, is now that of {}, a node of a cluster.\n{ONLY_THE_PRIMARY}",
        label(silent),
        silent.address,
        node
    );
    Some(Down::known(silent, text))
}

fn now_at(advert: &Advert) -> String {
    format!("Node {} is now at {}.", label(&advert.node), advert.node.address)
}

fn moved_note(who: &str, primary: &Advert) -> String {
    format!("{who} is a node of a cluster: using the cluster's primary, {}.", title(primary))
}

/// The primary (id `id`) of the cluster `who` is a node of: where a browse finds it, else where it
/// was last. Never `who` itself. `who` is this machine, or one that a client was sent to.
fn primary_of(who: &str, id: &str, inputs: &Inputs, browser: &dyn Browser) -> Resolution {
    if id.is_empty() {
        return Resolution::Refused(mute(who));
    }
    let known = inputs.remembered.as_ref().filter(|node| node.node == id);
    let wanted = known.cloned().unwrap_or_else(|| Node { node: id.to_string(), ..Node::default() });
    let found = browser.browse(Some(&wanted));
    match the_primary(&found, id, known.map(|node| node.address.as_str())) {
        Err(message) => Resolution::Refused(message),
        Ok(Some(primary)) => {
            let note = known.is_none().then(|| moved_note(who, primary));
            // Never written over a machine that was chosen while a session waited.
            checked(primary.clone(), inputs.instead.is_none(), note)
        }
        Ok(None) => match known.filter(|node| !node.address.is_empty() && !node.overlay_only()) {
            Some(node) => now_a_nodes(&found, node, inputs).map_or_else(
                || Resolution::LastAddress {
                    node: node.clone(),
                    note: Some(format!(
                        "{who} is a node of a cluster, and the cluster's primary, {}, did not answer a browse of this network; trying its last address, {}.",
                        label(node),
                        node.address
                    )),
                },
                Resolution::Down,
            ),
            None => Resolution::Down(no_answer(who, id)),
        },
    }
}

/// [`primary_of`] for a machine that is a node itself.
fn own_primary(id: &str, inputs: &Inputs, browser: &dyn Browser) -> Resolution {
    if id.is_empty() {
        return Resolution::Refused(format!(
            "This machine is a node, and it cannot be told which primary it follows: the file that says so is missing, damaged or cannot be read. After an update of Ragon, restart the node's service (`ragon server stop`, then `ragon server start`). If that does not help: pair this machine again on the primary, or name the primary for one command with {PIN_ENV}."
        ));
    }
    primary_of("This machine", id, inputs, browser)
}

/// The host in a base URL as an advert may give it: no scheme, port, brackets or final dot.
fn host_name_of(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url.trim()).ok()?;
    Some(url.host_str()?.trim_matches(['[', ']']).trim_end_matches('.').to_ascii_lowercase())
}

/// Whether `host` ([`host_name_of`]) is this machine: any address it answered on, or its name.
fn is_at(advert: &Advert, host: &str) -> bool {
    advert.addresses.iter().any(|address| address.eq_ignore_ascii_case(host))
        || (!advert.dns_host.is_empty() && advert.dns_host.trim_end_matches('.').eq_ignore_ascii_case(host))
        || matches(advert, host)
}

/// A saved address (`vllm_host`) on a machine that follows the primary `id`. Where it is this
/// machine's or another node's, it leads to the primary; any other is used as it is saved.
fn saved_host(host: &str, id: &str, inputs: &Inputs, browser: &dyn Browser) -> Resolution {
    if crate::host_is_local(host) || host_name_of(host).is_some_and(|name| inputs.is_here(&name)) {
        return own_primary(id, inputs, browser);
    }
    let Some(name) = host_name_of(host) else { return Resolution::Host(host.to_string()) };
    let found = browser.browse(Some(&named(&name)));
    // Two machines may claim one address (an old advert, a reused lease): this cluster's comes first.
    let nodes = found.iter().filter(|advert| advert.follows.is_some() && is_at(advert, &name));
    match nodes.min_by_key(|node| node.follows.as_deref() != Some(id)) {
        Some(node) => primary_of(label(&node.node), node.follows.as_deref().unwrap_or_default(), inputs, browser),
        None => Resolution::Host(host.to_string()),
    }
}

/// Where the tiers end once the machine at an address that no browse confirmed has said who it is
/// (`/ragon/v1/info`): a remembered node's last address may be another machine's by now, and an
/// address saved here, or remembered without an id, may be that of a node. Nothing else is asked of
/// it first. A server that does not say who it is, or that is silent, is taken as before.
///
/// A session that waits for a machine (`waited`) takes nothing else there: only a primary with accounts
/// goes on to the user's answer.
async fn confirmed<B: Browser>(mut resolution: Resolution, inputs: &Inputs, browser: &B, waited: Option<&Down>) -> Resolution {
    // A primary may have joined another cluster, whose primary is asked in turn; no real chain is longer.
    for _ in 0..3 {
        let (url, expected) = match &resolution {
            Resolution::LastAddress { node, .. } => (node.model_url(), node.clone()),
            Resolution::Host(host) if inputs.saved && !crate::host_is_local(host) => (host.clone(), Node::default()),
            _ => return resolution,
        };
        let Some(home) = locator::codex_home() else { return resolution };
        let Some(who) = crate::auth::who_answers(&url, &home).await else { return resolution };
        if !expected.node.is_empty() && who.node_id != expected.node {
            // Another primary there is `auth::secure_gate`'s question, which the user answers (#1108).
            if who.follows.is_none() && who.own_primary && (who.accounts || waited.is_none()) {
                return resolution;
            }
            if let Some(waited) = waited {
                return Resolution::Down(waited.clone());
            }
            let text = format!(
                "{} did not answer a browse of this network, and its last address, {}, is now that of {}.\n{ONLY_THE_PRIMARY}",
                label(&expected),
                expected.address,
                who.name
            );
            return Resolution::Down(Down::known(&expected, text));
        }
        // Known by the name in its advert, which had no id.
        if let Some(waited) = waited.filter(|_| expected.node.is_empty() && !expected.name.is_empty() && !expected.name.eq_ignore_ascii_case(&who.name)) {
            return Resolution::Down(waited.clone());
        }
        let Some(id) = who.follows else { return resolution };
        resolution = primary_of(&who.name, &id, inputs, browser);
    }
    Resolution::Refused(ONLY_THE_PRIMARY.to_string())
}

/// What a client says of a node that does not name its primary.
fn mute(node: &str) -> String {
    format!("{node} is a node of a cluster and does not say which primary it follows. Name the primary: ragon node use <name>")
}

/// `inputs` as a list of `every` machine on the network shows them: a client that remembers a node,
/// or runs on one, uses the cluster's primary, so that is the machine in use. Nothing is written;
/// the next session remembers it.
fn followed(mut inputs: Inputs, every: &[Advert]) -> Inputs {
    let id = match (&inputs.primary, &inputs.remembered) {
        (Some(id), _) => id.clone(),
        (None, Some(remembered)) => {
            let Some(id) = every.iter().find(|advert| is_used(remembered, &advert.node)).and_then(|advert| advert.follows.clone()) else {
                return inputs;
            };
            id
        }
        (None, None) => return inputs,
    };
    let known = inputs.remembered.take().filter(|node| node.node == id);
    if id.is_empty() {
        return inputs;
    }
    let seen = the_primary(every, &id, known.as_ref().map(|node| node.address.as_str())).ok().flatten();
    inputs.remembered = seen.map(|advert| advert.node.clone()).or(known).or_else(|| {
        Some(Node { name: format!("primary {}", locator::short_node_id(&id)), node: id, ..Node::default() })
    });
    inputs
}

/// The node a name stands for while a browse looks for it: no id, so [`after_answer`] matches the name.
fn named(name: &str) -> Node {
    Node { name: name.trim().to_string(), ..Node::default() }
}

/// One command's choice of node, by name, address or id.
pub const PIN_ENV: &str = "RAGON_NODE";

const USAGE: &str = "Usage: ragon node [list [--json]] | ragon node use <name|address> | ragon node forget\n       \
                     ragon node sync-model <paired-node> <model-key>   (send an adopted Windows model)\n       \
                     ragon node peers [--json]   (node peers NetBird lists; none is used by itself)\n       \
                     ragon node use <overlay name> [--yes]   (adopt one, after checking it is the node)\n       \
                     ragon node remote join --code <pairing code>   (remote access, on the node's LAN)\n       \
                     ragon node pair <user@host> [port]   (on a client without ragon-admin: pair with a node over SSH)\n       \
                     ragon node unpair <node> [--local-only]   (end such a pairing; --local-only does not ask the node)";

/// What a node advertises: where it is, and the records that are not kept in `node.json`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Advert {
    pub node: Node,
    /// The DNS-SD target name, before any TLS identity checks.
    pub dns_host: String,
    /// Every usable address the node answered on, best first; `node.address` is the first, or
    /// the remembered one when the node still answers there.
    pub addresses: Vec<String>,
    /// The advertised contract version; a higher one than [`locator::PROTO`] is refused.
    pub proto: u32,
    /// `stopped`, `loading` or `ready`; empty when the node does not say.
    pub state: String,
    /// Whether the node's model is one a coding client can use.
    pub main: bool,
    /// Whether the node is the advisor node (`advisor=1`): it answers consults, not coding sessions.
    pub advisor: bool,
    /// The cluster's name (`cluster`), which a primary advertises; empty when it does not.
    pub cluster: String,
    /// Whether the machine says it is no primary (`role=node`, `role=unpaired`): see [`primaries`].
    pub behind: bool,
    /// Whether the machine is a primary with accounts (`auth=primary`), which can take a node in.
    pub auth_primary: bool,
    /// On a node of a cluster (`role=node`), the id of the primary it follows (`primary`), empty
    /// when it does not say; `None` on every other machine. See [`led`].
    pub follows: Option<String>,
}

/// Something that can browse the local network for nodes. The real one is [`MdnsBrowser`]; the
/// tests use a list.
pub trait Browser {
    /// Returns every machine that answered, primary or not: [`primaries`] is for the caller to apply.
    /// With `wanted` set (the remembered node) it may stop as soon as that node answers on its
    /// remembered address.
    fn browse(&self, wanted: Option<&Node>) -> Vec<Advert>;
}

/// What the tiers are decided from.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    /// `DREAMFERENCE_VLLM_HOST`, then `vllm_host` in a configuration file.
    pub configured: Option<String>,
    /// Whether `configured` is an address saved in a file, not one typed for this one start.
    pub saved: bool,
    /// `RAGON_NODE`.
    pub pinned: Option<String>,
    pub is_node: bool,
    /// This machine's own id, when it is a node.
    pub own_id: Option<String>,
    /// The id of the primary this machine follows, when it is a node of a cluster.
    pub primary: Option<String>,
    pub remembered: Option<Node>,
    /// The node remembered now, where a session that waits goes on with the choice it was started
    /// with and another was made since ([`still`]).
    pub instead: Option<Node>,
    /// The primary of the session this program was started from ([`locator::SESSION_ENV`]).
    pub session: Option<Node>,
    /// Whether the remembered node's overlay name answers: NetBird's client is connected and the
    /// name resolves. Checked only when the node has one.
    pub overlay: bool,
    /// Whether NetBird's client says it is connected to its management. Asked only when the
    /// remembered node has its own overlay name, like `overlay`; it says why the overlay was silent.
    pub netbird_connected: bool,
    pub network_error: Option<String>,
    /// This machine's addresses, and the saved name when it leads to them. Read only when it follows a primary.
    pub own: Vec<String>,
}

impl Inputs {
    /// Whether `host`, a name or an address without a port, is this machine, as the machine itself
    /// knows it. A browse can miss its advert.
    fn is_here(&self, host: &str) -> bool {
        let address = |text: &str| text.parse::<IpAddr>().ok().map(|ip| ip.to_canonical());
        match address(host) {
            // Any loopback address, however it is written, on a machine whose own are read.
            Some(ip) => self.own.iter().any(|own| address(own) == Some(ip)) || (ip.is_loopback() && !self.own.is_empty()),
            None => self.own.iter().any(|own| own.eq_ignore_ascii_case(host.trim_end_matches('.'))),
        }
    }

    /// Whether this machine works with its own model server: a node that follows no primary.
    pub fn serves_itself(&self) -> bool {
        self.is_node && self.primary.is_none()
    }

    /// Whether the remembered `node` is used at its own overlay name.
    fn uses_overlay(&self, node: &Node) -> bool {
        self.overlay && self.network_error.is_none() && node.overlay_name_is_its_own()
    }

    /// The node that `node.json` names now.
    fn remembered_now(&self) -> Option<&Node> {
        self.instead.as_ref().or(self.remembered.as_ref())
    }
}

/// Where the tiers ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// A host given by configuration, or loopback on a node. Nothing was browsed.
    Host(String),
    /// A node that answered a browse.
    Found { advert: Advert, remember: bool, note: Option<String> },
    /// The remembered node, by its last address, because no browse reached it.
    LastAddress { node: Node, note: Option<String> },
    /// Where a machine that a session waits for may be, as no browse found it ([`look_again`]).
    Places(Vec<Place>),
    /// The remembered node at its overlay name (remote access). Nothing was browsed.
    Overlay { node: Node },
    /// Several nodes and no way to choose without asking; `gone` names a remembered node that
    /// did not answer while others did.
    Choose { adverts: Vec<Advert>, gone: Option<String> },
    /// Nothing remembered and several nodes serving a coding model: the session uses the least
    /// loaded of them ([`least_loaded`]), measured by whoever needs the model, and does not
    /// remember it. Nothing has been asked of the nodes yet.
    Least { adverts: Vec<Advert> },
    /// No node answered and none is remembered.
    NoneFound,
    /// The primary to use is away; the text says so.
    Down(Down),
    /// A node was named that cannot be used; the text says why.
    Refused(String),
}

/// Runs the tiers.
pub fn resolve(inputs: &Inputs, browser: &dyn Browser) -> Resolution {
    let pinned = inputs.pinned.as_deref().filter(|name| !name.trim().is_empty());
    if let Some(host) = inputs.configured.as_deref().filter(|host| !host.trim().is_empty()) {
        let resolution = match &inputs.primary {
            Some(id) if inputs.saved => saved_host(host, id, inputs, browser),
            _ => return Resolution::Host(host.to_string()),
        };
        // It leads to a primary that cannot be told: the name typed for this command is the way out.
        let way_out = pinned.is_some() && inputs.primary.as_deref() == Some("");
        if !(way_out && matches!(resolution, Resolution::Refused(_))) {
            return resolution;
        }
    }
    if let Some(name) = pinned {
        let found = browser.browse(Some(&named(name)));
        return match the_one(&found, name) {
            Ok(Some(advert)) => arrive(&found, advert.clone(), false, None),
            Ok(None) => Resolution::Refused(format!(
                "{PIN_ENV}={name}: no such node on this network.{}",
                listing(&primaries(&found), None)
            )),
            Err(message) => Resolution::Refused(format!("{PIN_ENV}={message}")),
        };
    }
    if let Some(id) = &inputs.primary {
        return own_primary(id, inputs, browser);
    }
    if inputs.serves_itself() {
        return Resolution::Host(crate::DEFAULT_VLLM_HOST.to_string());
    }
    if let Some(remembered) = inputs.remembered.as_ref().filter(|node| inputs.uses_overlay(node)) {
        return Resolution::Overlay { node: remembered.via_overlay() };
    }
    if let Some(remembered) = &inputs.remembered {
        // Set by address and never seen in a browse: there is no id to look for.
        if remembered.node.is_empty() {
            return Resolution::LastAddress { node: remembered.clone(), note: None };
        }
        let found = browser.browse(Some(remembered));
        // An id is only what an advert says, and anything on the network can say it. Two adverts
        // with the remembered id are therefore a question, unless one of them is at the address
        // the node was remembered at (security review).
        let same_id: Vec<&Advert> = found.iter().filter(|advert| advert.node.node == remembered.node).collect();
        let at_remembered = same_id
            .iter()
            .find(|advert| advert.addresses.iter().any(|address| *address == remembered.address))
            .copied();
        if same_id.len() > 1 && at_remembered.is_none() {
            let choices = primaries(&found);
            if choices.is_empty() {
                return Resolution::Refused(format!(
                    "Several machines say they are {}, and none is at its address, {}. Choose one with: ragon node use <address>",
                    label(remembered),
                    remembered.address
                ));
            }
            return Resolution::Choose { adverts: choices, gone: Some(label(remembered).to_string()) };
        }
        if let Some(advert) = at_remembered.or_else(|| same_id.first().copied()) {
            // A node with several addresses (two interfaces, or seen from its own machine) keeps
            // the one that is remembered for as long as it answers there: the address changes,
            // and the line that says so appears, only when the node has really moved.
            let mut advert = advert.clone();
            if advert.addresses.iter().any(|address| *address == remembered.address) {
                advert.node.address = remembered.address.clone();
            }
            let note = (advert.node.address != remembered.address).then(|| now_at(&advert));
            return arrive(&found, advert, true, note);
        }
        // Nothing answered, or only nodes whose model server is stopped: nothing to choose
        // between, so the remembered node's last address is tried, as when the browse is silent.
        let every = found;
        let found = primaries(&every);
        if !found.iter().any(serving) {
            // Known by its overlay name only: its "last address" is that name, which is never
            // handed to the system's resolver while the overlay does not answer (§5).
            if remembered.overlay_only() {
                let text = format!(
                    "Node {} is known by its overlay name only ({}) and the overlay did not answer: {}",
                    label(remembered),
                    remembered.remote,
                    inputs.network_error.as_deref().unwrap_or_else(|| overlay_silence(inputs.netbird_connected))
                );
                // With this machine's own VPN client up, it is the primary that is away.
                return if inputs.netbird_connected { Resolution::Down(Down::known(remembered, text)) } else { Resolution::Refused(text) };
            }
            if let Some(down) = now_a_nodes(&every, remembered, inputs) {
                return Resolution::Down(down);
            }
            let enrolled = if remembered.overlay_name_is_its_own() {
                format!(
                    "\nThis machine is enrolled for remote access to {} ({}), but the overlay did not answer: {}",
                    label(remembered),
                    remembered.remote,
                    inputs.network_error.as_deref().unwrap_or_else(|| overlay_silence(inputs.netbird_connected))
                )
            } else {
                String::new()
            };
            return Resolution::LastAddress {
                node: remembered.clone(),
                note: Some(format!(
                    "Node {} did not answer a browse of this network; trying its last address, {}.{enrolled}",
                    label(remembered),
                    remembered.address
                )),
            };
        }
        return Resolution::Choose { adverts: found, gone: Some(label(remembered).to_string()) };
    }
    let every = browser.browse(None);
    let found = primaries(&every);
    if let (true, Some(node)) = (found.is_empty(), every.iter().find(|advert| advert.follows.is_some())) {
        return led(&every, node).err().map_or(Resolution::NoneFound, Resolution::from);
    }
    let chosen = match found.as_slice() {
        [] => return Resolution::NoneFound,
        [only] => only,
        several => {
            // Two Sparks, one with a coding model and one with speech or embeddings, need no
            // answer from anyone. Nor do two coding nodes of which only one has its model server
            // up: a stopped one can serve nothing, and counting it made a client that remembers
            // no node (the desktop app on the owner's desktop) refuse to start. Two or more that
            // serve a coding model need no answer either (owner, Q108): the session uses the least
            // loaded of them, which `resolve_host` measures, and the next session picks again.
            let mut main = several.iter().filter(|advert| advert.main);
            let up: Vec<&Advert> = several.iter().filter(|advert| serving(advert)).collect();
            match (main.next(), main.next(), up.as_slice()) {
                (Some(only), None, _) => only,
                (_, _, [only]) => only,
                (_, _, [_, _, ..]) => {
                    return Resolution::Least { adverts: up.into_iter().cloned().collect() };
                }
                _ => return Resolution::Choose { adverts: found, gone: None },
            }
        }
    };
    // A node advertised as stopped is used, since it is the only one, but not remembered: once its
    // model server is up, or another node's, the next browse decides again.
    let remember = chosen.state != "stopped";
    let note = remember.then(|| {
        format!(
            "Using Ragon node {} at {} (remembered; `ragon node list` shows every primary).",
            title(chosen),
            chosen.node.address
        )
    });
    checked(chosen.clone(), remember, note)
}

/// Whether the tiers ended because a browse did not find the node: nothing answered and nothing
/// is remembered, the remembered node did not answer (its last address is tried), or the node
/// named in [`PIN_ENV`] is not among those that did. Those are the ends a lossy network explains,
/// so they are the ones [`wifi_hint`] is read for; a configured host, a node, or a node set by
/// address never browsed.
pub fn browse_missed(resolution: &Resolution) -> bool {
    match resolution {
        Resolution::NoneFound | Resolution::Down(_) => true,
        Resolution::LastAddress { note, .. } => note.is_some(),
        Resolution::Refused(message) => message.starts_with(&format!("{PIN_ENV}=")),
        _ => false,
    }
}

/// The Wi-Fi power-saving hint for a browse that missed (Linux, NetworkManager, a Wi-Fi
/// connection that saves power), or `None`. It reads nmcli and iw; it never fails and never runs
/// anything as root.
fn wifi_hint(missed: bool) -> Option<String> {
    if missed { locator::wifi_power_save_hint() } else { None }
}

/// A message with the hint, if any, as its last line.
pub fn with_hint(message: String, hint: Option<String>) -> String {
    match hint {
        Some(hint) => format!("{message}\n{hint}"),
        None => message,
    }
}

/// Refuses a node that speaks a newer contract than this client knows.
fn checked(advert: Advert, remember: bool, note: Option<String>) -> Resolution {
    if advert.proto > locator::PROTO {
        return Resolution::Refused(format!(
            "Node {} speaks a newer protocol ({}) than this ragon ({}). Update this machine: ragon update",
            label(&advert.node),
            advert.proto,
            locator::PROTO
        ));
    }
    Resolution::Found { advert, remember, note }
}

/// Whether `name` names this node: its name, its address or its id (or a prefix of the id of at
/// least four characters), ignoring case.
pub fn matches(advert: &Advert, name: &str) -> bool {
    let name = name.trim().to_lowercase();
    let node = &advert.node;
    node.name.to_lowercase() == name
        || node.name.to_lowercase() == name.trim_end_matches(".local")
        || node.address.to_lowercase() == name
        || (name.len() >= 4 && !node.node.is_empty() && node.node.to_lowercase().starts_with(&name))
}

/// Whether `name` is the name of this machine's cluster, with or without `.local`, ignoring case.
fn names_cluster(advert: &Advert, name: &str) -> bool {
    let name = name.trim().to_lowercase();
    !advert.behind && !advert.cluster.is_empty() && name.strip_suffix(".local").unwrap_or(&name) == advert.cluster
}

/// What a list calls a machine: its cluster's name with its own, since two clusters may have
/// chosen one name, or its own alone when it advertises no cluster.
pub(crate) fn title(advert: &Advert) -> String {
    let own = label(&advert.node);
    if advert.cluster.is_empty() || advert.cluster.eq_ignore_ascii_case(own) {
        own.to_string()
    } else {
        format!("{} ({own})", advert.cluster)
    }
}

fn label(node: &Node) -> &str {
    if node.name.is_empty() { &node.address } else { &node.name }
}

/// The one advert `name` picks out: a primary by its own name, address or id, then a primary by its
/// cluster's name, then any other machine. Several nodes answering to one name, as a second instance
/// claiming a node's id or name would, are listed with their ids rather than one taken at random.
pub(crate) fn the_one<'a>(adverts: &'a [Advert], name: &str) -> Result<Option<&'a Advert>, String> {
    let of = |wanted: &dyn Fn(&Advert) -> bool| adverts.iter().filter(|advert| wanted(advert)).collect::<Vec<&Advert>>();
    let mut found = of(&|advert| !advert.behind && matches(advert, name));
    if found.is_empty() {
        found = of(&|advert| names_cluster(advert, name));
    }
    if found.is_empty() {
        found = of(&|advert| matches(advert, name));
    }
    if found.len() < 2 {
        return Ok(found.first().copied());
    }
    let mut text = format!("{name}: {} nodes answer to this name. Name one by its id or its address:", found.len());
    for advert in found {
        text.push_str(&format!("\n  {:<16} {:<15} {}", label(&advert.node), advert.node.address, advert.node.node));
    }
    Err(text)
}

/// The nodes as lines, for a message. Empty when there are none.
fn listing(adverts: &[Advert], in_use: Option<&Node>) -> String {
    let mut text = String::new();
    for advert in adverts {
        let node = &advert.node;
        let used = in_use.is_some_and(|used| !used.node.is_empty() && used.node == node.node);
        text.push_str(&format!(
            "\n  {:<16} {:<15} {}{}{}",
            title(advert),
            node.address,
            if advert.state.is_empty() { "?" } else { &advert.state },
            if advert.main { "" } else { "  (not a coding model)" },
            if used { "  (in use)" } else { "" },
        ));
    }
    text
}

/// §6.4's message for a browse that found nothing, for the role installed here: a node-capable
/// install is told how to start a node, a client install (no ragon-admin) only how to name one.
pub fn none_found_message() -> String {
    none_found_text(runner_here())
}

/// Whether ragon-admin is installed on this machine (a node, or the node half of an install).
fn runner_here() -> bool {
    crate::night::runner_present()
}

fn none_found_text(has_admin: bool) -> String {
    if has_admin {
        "No Ragon node found on this network.\n\
         - On a GB10: ragon-admin server start, then ragon-admin node enable\n\
         - Or name one by its address: ragon node use <address>"
            .to_string()
    } else {
        "No Ragon node found on this network.\n\
         - Ask the node's owner for its address, then: ragon node use <address>\n\
         - To run a node here, install with --role node."
            .to_string()
    }
}

/// What a node's advertised state and its model port's answer mean together (§6.4). `Ok` carries
/// a line to print before waiting, if any; `Err` is a message and no wait.
pub fn state_verdict(node: &Node, state: &str, answers: bool) -> Result<Option<String>, String> {
    if answers {
        return Ok(None);
    }
    match state {
        "stopped" => Err(format!(
            "Node {} found, but its model server is not running. On the node: ragon-admin server start",
            label(node)
        )),
        "loading" => Ok(Some(format!("Node {}: model loading", label(node)))),
        // `ready` and refusing: the server stopped without `server stop`, or it is loading again
        // after a restart of the machine, which the advert cannot know.
        "ready" => Err(format!(
            "Node {} is advertised as ready, but its model server at {} does not answer. \
             On the node: ragon-admin status (it may still be loading after a restart)",
            label(node),
            node.model_url()
        )),
        // Not seen in a browse (a remembered address) or an advert without a state: wait, as
        // before the split.
        _ => Ok(None),
    }
}

/// Whether [`Resolution::Host`] means this node's own port rather than a host somebody configured:
/// only the node id says so, and it may be a leftover on a machine that serves nothing.
fn on_own_port(inputs: &Inputs) -> bool {
    inputs.serves_itself() && inputs.configured.as_deref().is_none_or(|host| host.trim().is_empty())
}

/// What a machine with a node id and nothing on its port is told.
///
/// `ragon node use` alone does not help here: a node uses its own server whatever is remembered,
/// so the id has to go first.
pub fn no_own_server_message(host: &str) -> String {
    format!(
        "This machine is marked as a node, but no model server answers at {host}.\n\
         - To serve a model here: ragon-admin server start\n\
         - To use a node on the network: remove ~/.config/dreamference/node-id, then, \
         if it is not found by itself: ragon node use <address>"
    )
}

/// Waits up to `limit` for anything to listen on this node's own model port, then gives up with
/// [`no_own_server_message`]. Something listening is enough: the model gate takes the port before
/// the engine starts loading, and the wait for a model that is still loading is
/// `wait_for_model`'s, as long as it takes.
async fn wait_for_own_port(host: &str, limit: Duration) -> anyhow::Result<()> {
    let client = reqwest::Client::builder().no_proxy().connect_timeout(OWN_PORT_CONNECT_LIMIT).timeout(OWN_PORT_ANSWER_LIMIT).build()?;
    if port_listens(&client, host).await {
        return Ok(());
    }
    eprintln!("⏳ Looking for the model server on this machine at {host}...");
    let started = Instant::now();
    while started.elapsed() < limit {
        eprint!(".");
        let _ = std::io::stderr().flush();
        tokio::time::sleep(Duration::from_secs(1)).await;
        if port_listens(&client, host).await {
            eprintln!();
            return Ok(());
        }
    }
    eprintln!();
    bail!("{}", no_own_server_message(host));
}

/// Whether anything accepts a connection at `host`, whatever it answers or fails to answer.
async fn port_listens(client: &reqwest::Client, host: &str) -> bool {
    let base = host.trim_end_matches('/');
    match client.get(format!("{base}/v1/models")).send().await {
        Ok(_) => true,
        Err(error) => !error.is_connect(),
    }
}

pub use locator::{SAVED_HOST_ENV, is_saved};

/// The configured host for a child `ragon`, with whether it was saved ([`SAVED_HOST_ENV`]).
pub fn configured_env(inputs: &Inputs) -> Vec<(String, String)> {
    let Some(host) = &inputs.configured else { return Vec::new() };
    let mut env = vec![("DREAMFERENCE_VLLM_HOST".to_string(), host.clone())];
    if inputs.saved {
        env.push((SAVED_HOST_ENV.to_string(), host.clone()));
    }
    env
}

/// Reads the tiers' inputs from the environment and the files.
pub fn inputs() -> Inputs {
    let configured = crate::configured_vllm_host();
    let typed = std::env::var("DREAMFERENCE_VLLM_HOST").ok();
    let saved = configured.is_some() && is_saved(typed.as_deref(), std::env::var(SAVED_HOST_ENV).ok().as_deref());
    let locator::OwnRole { is_node, primary } = locator::own_role();
    let remembered = locator::remembered();
    let session = locator::session_node_from(std::env::var(locator::SESSION_ENV).ok().as_deref());
    let own_id = locator::node_id_file().and_then(|path| std::fs::read_to_string(path).ok()).map(|id| id.trim().to_string());
    let pinned = std::env::var(PIN_ENV).ok();
    let own = if primary.is_some() { own_names(configured.as_deref().filter(|_| saved)) } else { Vec::new() };
    over_the_vpn(Inputs { configured, saved, pinned, is_node, own_id, primary, remembered, session, own, ..Inputs::default() })
}

/// This machine's addresses on its networks, and the name in `saved` when it leads here ([`Inputs::own`]).
/// Names are not compared: another machine may have the same one in another domain (tracker #1704).
fn own_names(saved: Option<&str>) -> Vec<String> {
    let own: Vec<IpAddr> = if_addrs::get_if_addrs().unwrap_or_default().iter().map(|interface| interface.ip().to_canonical()).collect();
    // Looked up as it is written: a final dot keeps the resolver from trying its search domains.
    let written = saved.and_then(|saved| Some(reqwest::Url::parse(saved.trim()).ok()?.host_str()?.to_string()));
    let looked_up = written.is_some_and(|name| name.trim_matches(['[', ']']).parse::<IpAddr>().is_err() && leads_here(&name, &own));
    let name = saved.and_then(host_name_of).filter(|_| looked_up);
    own.iter().map(IpAddr::to_string).chain(name).collect()
}

/// Whether `name` is this machine's: every address it has is one of `own` or a loopback one.
fn leads_here(name: &str, own: &[IpAddr]) -> bool {
    let found = std::net::ToSocketAddrs::to_socket_addrs(&(name, locator::DEFAULT_MODEL_PORT));
    let found: Vec<IpAddr> = found.map(|found| found.map(|at| at.ip().to_canonical()).collect()).unwrap_or_default();
    !found.is_empty() && found.iter().all(|ip| ip.is_loopback() || own.contains(ip))
}

/// `inputs` with whether the remembered node answers at its overlay name. Asked only when it can
/// decide something: no configured host, not a node, an overlay name. NetBird is asked first so that,
/// with the overlay down, the name is never sent to the system's DNS servers.
fn over_the_vpn(inputs: Inputs) -> Inputs {
    let remembered = inputs.remembered.as_ref();
    let enrolled = inputs.configured.is_none() && !inputs.is_node && inputs.primary.is_none() && remembered.is_some_and(Node::overlay_name_is_its_own);
    let status = enrolled.then(crate::destination::netbird_status).flatten();
    let network_error = status.as_deref().and_then(|status| check_network(remembered, status).err());
    let netbird_connected = network_error.is_none() && status.as_deref().is_some_and(locator::management_connected);
    let overlay = netbird_connected && remembered.is_some_and(|node| resolves(&node.remote));
    Inputs { overlay, netbird_connected, network_error, ..inputs }
}

/// Whether `name` resolves; asked only while NetBird's client is connected.
fn resolves(name: &str) -> bool {
    std::net::ToSocketAddrs::to_socket_addrs(&(name, locator::DEFAULT_MODEL_PORT)).is_ok_and(|mut found| found.next().is_some())
}

/// Why an enrolled node's overlay name did not answer.
fn overlay_silence(connected: bool) -> &'static str {
    if connected {
        "its name does not resolve. Check `netbird status` (the node's peer should be Connected or Idle)."
    } else {
        "NetBird's client is not connected to its management. Check `netbird status`, or `netbird up`."
    }
}

/// Resolves the model server's base URL for a command that needs the model, printing what the
/// user should know and remembering the node. `interactive` says whether a question may be asked.
pub async fn resolve_host(interactive: bool) -> anyhow::Result<String> {
    // Whatever an earlier resolve proved is not carried into this one (a long-lived process may
    // resolve again after leaving the overlay).
    crate::proxy::bind_overlay(None);
    crate::destination::reset();
    resolve_host_with(&inputs(), &MdnsBrowser, crate::DEFAULT_VLLM_HOST, interactive).await
}

/// [`resolve_host`] with what it reads, the browse and this machine's own model server given.
async fn resolve_host_with<B: Browser>(inputs: &Inputs, browser: &B, own_server: &str, interactive: bool) -> anyhow::Result<String> {
    let mut told = Told::default();
    let host = reach(inputs, browser, own_server, interactive, None, &mut told).await;
    told.notes.iter().chain(&told.hints).for_each(|line| eprintln!("{line}"));
    host
}

/// Where a session's model server is: [`resolve_host`], but a primary that is away is waited for, as
/// long as it takes (FRONTDOOR R47, OP30: the user, or the time limit of an unattended run, ends the
/// wait). It is looked for anew each time, so one that comes back at another address is found, and
/// nothing is asked of a node meanwhile. `on_stdin` says that the session's client speaks over
/// standard input: when that closes, nobody waits any more.
///
/// # Errors
/// What waiting does not mend, as from [`resolve_host`].
pub async fn session_host(interactive: bool, on_stdin: bool) -> anyhow::Result<String> {
    let look = || {
        crate::proxy::bind_overlay(None);
        crate::destination::reset();
        inputs()
    };
    let wait = Wait { every: crate::remote_wait::POLL, say: &|line| eprintln!("{line}"), over: &|| on_stdin && client_left() };
    session_host_with(look, &MdnsBrowser, crate::DEFAULT_VLLM_HOST, interactive, &wait).await
}

/// How [`session_host_with`] waits.
struct Wait<'a> {
    every: Duration,
    say: &'a (dyn Fn(&str) + Sync),
    /// Whether nobody waits any more.
    over: &'a (dyn Fn() -> bool + Sync),
}

async fn session_host_with<B: Browser>(look: impl Fn() -> Inputs, browser: &B, own_server: &str, interactive: bool, wait: &Wait<'_>) -> anyhow::Result<String> {
    let mut waited: Option<Down> = None;
    let mut started: Option<Inputs> = None;
    loop {
        let mut told = Told::default();
        let inputs = match (&started, &waited) {
            (Some(started), Some(waited)) => still(started, look(), waited),
            _ => look(),
        };
        let found = reach(&inputs, browser, own_server, interactive, Some(waited.as_ref()), &mut told).await;
        let mut down = match found {
            Err(error) if error.is::<Down>() => error.downcast::<Down>()?,
            Err(error) if error.is::<crate::destination::Unresolved>() => Down::away(told.primary, error.to_string()),
            found => {
                told.notes.iter().chain(&told.hints).for_each(|line| (wait.say)(line));
                return found;
            }
        };
        if down.node == Node::default() {
            down.node = told.node;
        }
        let line = down.waiting();
        if waited.as_ref().map(Down::waiting).as_ref() != Some(&line) {
            (wait.say)(&line);
            // Another way to the primary that this machine knows of.
            told.hints.iter().for_each(|hint| (wait.say)(hint));
        }
        waited = Some(down);
        started.get_or_insert(inputs);
        tokio::time::sleep(wait.every).await;
        if (wait.over)() {
            bail!(CLIENT_LEFT);
        }
    }
}

/// How a session ends that waits for a client that is gone.
pub(crate) const CLIENT_LEFT: &str = "the client of this session left while it waited for the primary";

/// Whether standard input was a pipe or socket whose other end is closed.
#[cfg(unix)]
pub(crate) fn client_left() -> bool {
    input_ended(libc::STDIN_FILENO)
}

/// Whether nobody is at the other end of `fd`. No wait, and no data is read.
#[cfg(all(unix, not(target_os = "macos")))]
fn input_ended(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: one valid pollfd, and no wait.
    other_end_closed(fd, |input| unsafe { libc::poll(input, 1, 0) })
}

/// The same on macOS, whose `poll` is wrong in two cases: it reports a hangup for a client that only
/// finished sending and still reads, and none for a named FIFO without a writer.
#[cfg(target_os = "macos")]
fn input_ended(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: one valid pollfd, and no wait.
    if other_end_closed(fd, |input| unsafe { libc::poll(input, 1, 0) }) {
        return !still_reads(fd);
    }
    fifo_ended(fd)
}

/// Whether `fd` is a Unix socket that can still be written to: its client waits for the answer. TCP
/// tells no difference between a client that finished sending and one that left.
#[cfg(target_os = "macos")]
fn still_reads(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: all zeroes is a valid address, and its size is given with it.
    let family = unsafe {
        let mut address: libc::sockaddr_storage = std::mem::zeroed();
        let mut size = size_of_val(&address) as libc::socklen_t;
        let named = libc::getsockname(fd, (&raw mut address).cast(), &mut size) == 0;
        named.then_some(libc::c_int::from(address.ss_family))
    };
    let mut output = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
    // SAFETY: one valid pollfd, and no wait.
    family == Some(libc::AF_UNIX) && unsafe { libc::poll(&mut output, 1, 0) } == 1 && output.revents == libc::POLLOUT
}

/// Whether `fd` is a named FIFO at its end. `poll` is right for an anonymous pipe, which is on no device.
/// While data is unread, macOS answers the same with and without a writer, and the client counts as there.
#[cfg(target_os = "macos")]
fn fifo_ended(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: all zeroes is a valid status to write into.
    let status = unsafe {
        let mut status: libc::stat = std::mem::zeroed();
        (libc::fstat(fd, &mut status) == 0).then_some(status)
    };
    if !status.is_some_and(|status| status.st_mode & libc::S_IFMT == libc::S_IFIFO && status.st_dev != 0) {
        return false;
    }
    let readable = || {
        let none = std::ptr::null_mut();
        let mut now = libc::timeval { tv_sec: 0, tv_usec: 0 };
        // SAFETY: valid buffers of the right types, no wait, and `fd` is standard input, below FD_SETSIZE.
        unsafe {
            let mut asked: libc::fd_set = std::mem::zeroed();
            libc::FD_SET(fd, &mut asked);
            libc::select(fd + 1, &mut asked, none, none, &mut now) == 1
        }
    };
    let empty = || {
        let mut unread: libc::c_int = 0;
        // SAFETY: the count is written into a valid integer.
        unsafe { libc::ioctl(fd, libc::FIONREAD, &mut unread) == 0 && unread == 0 }
    };
    at_end(readable, empty)
}

/// Whether a FIFO is at its end: `select` calls it readable with nothing in it. No call tells both at
/// once, and another reader can take the data in between, so both have to say it twice.
#[cfg(any(target_os = "macos", test))]
fn at_end(mut readable: impl FnMut() -> bool, mut empty: impl FnMut() -> bool) -> bool {
    (0..2).all(|_| readable() && empty())
}

/// Whether the other end of `fd` is closed, as `poll` tells it. Linux reports a hangup whatever it is
/// asked for, macOS only to one who asks for something. Nothing is asked about data, and none is read.
#[cfg(unix)]
fn other_end_closed(fd: std::os::fd::RawFd, poll: impl FnOnce(&mut libc::pollfd) -> libc::c_int) -> bool {
    let mut input = libc::pollfd { fd, events: libc::POLLHUP, revents: 0 };
    poll(&mut input) == 1 && input.revents & libc::POLLHUP != 0
}

/// The apps end their server themselves.
#[cfg(not(unix))]
pub(crate) fn client_left() -> bool {
    false
}

/// Whether nothing accepts a connection at `host`, a primary. What it answers, and with which
/// certificate, is for the steps after this one.
pub(crate) async fn silent(host: &str) -> bool {
    if crate::proxy::overlay_binding().is_some_and(|bound| bound.covers(host)) {
        return false;
    }
    let (Some(home), Ok(url)) = (locator::codex_home(), reqwest::Url::parse(host)) else { return false };
    let route = match crate::destination::require_direct(host, &home) {
        Ok(route) => route,
        Err(error) => return error.is::<crate::destination::Unresolved>(),
    };
    let mut client = route.apply(reqwest::Client::builder().no_proxy());
    // A name is looked up first, with the time the model wait gives it: a slow lookup is no silence.
    if let Some(name) = url.domain().filter(|name| crate::destination::checked_name(name).is_none()) {
        let lookup = tokio::net::lookup_host((name, url.port_or_known_default().unwrap_or(locator::DEFAULT_MODEL_PORT)));
        let Ok(Ok(addresses)) = tokio::time::timeout(Duration::from_secs(15), lookup).await else { return true };
        client = client.resolve_to_addrs(name, &addresses.collect::<Vec<_>>());
    }
    let client = client
        .danger_accept_invalid_certs(true)
        .connect_timeout(AWAY_CONNECT_LIMIT)
        .timeout(AWAY_CONNECT_LIMIT + OWN_PORT_ANSWER_LIMIT)
        .build();
    match client {
        Ok(client) => !port_listens(&client, host).await,
        Err(_) => false,
    }
}

/// What [`reach`] has to say. Of a primary that is away a session says one sentence instead of the notes.
#[derive(Default)]
struct Told {
    /// How the node was found.
    notes: Vec<String>,
    /// What this machine's owner can do about a node that was not.
    hints: Vec<String>,
    /// The machine that was tried.
    primary: String,
    /// What is known of it.
    node: Node,
}

/// One pass over the tiers, to a server's base URL. `session` is given for a session, which waits: a
/// server on another machine that accepts no connection is then [`Down`], and what it holds is the
/// primary this session waits for already, in whose place nothing else is taken.
async fn reach<B: Browser>(
    inputs: &Inputs,
    browser: &B,
    own_server: &str,
    interactive: bool,
    session: Option<Option<&Down>>,
    told: &mut Told,
) -> anyhow::Result<String> {
    let waited = session.flatten();
    let mut resolution = waited.map_or_else(|| resolve(inputs, browser), |waited| look_again(inputs, browser, waited));
    let missed = browse_missed(&resolution);
    if let Resolution::Host(host) = &resolution
        && inputs.saved
        && let Some(node) = overlay_node(host, inputs.remembered.as_ref())
    {
        resolution = Resolution::Overlay { node };
    }
    // For the session's own commands, which would otherwise look for a primary by themselves (tracker
    // #1491): the node this session went to, and the host it uses there; `None` is this machine.
    let tell = |went: Option<(&Node, &str)>| {
        if session.is_some() {
            hand_on(went.map(|(node, host)| for_commands(&reached_at(node, host), inputs)));
        }
    };
    let resolution = match (resolution, waited) {
        (Resolution::Places(places), Some(waited)) => at_a_place(places, inputs, browser, waited).await,
        (resolution, _) => confirmed(resolution, inputs, browser, waited).await,
    };
    let over_overlay = matches!(resolution, Resolution::Overlay { .. });
    let at_last_address = matches!(resolution, Resolution::LastAddress { .. });
    // The node a configured host may be: the outer session's, or the one remembered here.
    let known_here = || [inputs.session.as_ref(), inputs.remembered.as_ref()].into_iter().flatten();
    // A last address or an overlay name was not advertised just now: its version may be an old one.
    let browsed = matches!(resolution, Resolution::Found { .. } | Resolution::Choose { .. } | Resolution::Least { .. });
    // What NetBird's peer list says is told only once the remembered address has not answered (B-5).
    let mut after_silence: Option<String> = None;
    let (node, state, remember, note) = match resolution {
        Resolution::Host(host) if crate::proxy::is_overlay_host(&host) => {
            told.primary.clone_from(&host);
            let known = known_here().find_map(|node| overlay_node(&host, Some(node)));
            let secured = overlay_host_session(&crate::auth::system_resolver, locator::codex_home().as_deref(), &host, known.as_ref()).await?;
            if let Some(node) = &known {
                tell(Some((node, &secured)));
            }
            return Ok(secured);
        }
        Resolution::Host(host) => {
            told.primary.clone_from(&host);
            if let Some(secured) = checked_overlay(&host, inputs.remembered.as_ref()).await? {
                let port = reqwest::Url::parse(&host).ok().and_then(|url| url.port_or_known_default());
                let node = inputs.remembered.clone().map(|node| Node { model_port: port.unwrap_or(node.model_port), ..node });
                if let Some(node) = &node {
                    tell(Some((node, &secured)));
                }
                return Ok(secured);
            }
            // The automations scheduler of a client names the address of the session's or the
            // remembered node, since an unattended caller must not browse (AGENTS.md): it is secured
            // as after a browse.
            let own_port = on_own_port(inputs);
            let known = known_here().find(|node| !own_port && names_node(&host, node));
            if own_port {
                wait_for_own_port(&host, OWN_PORT_WAIT).await?;
            }
            if (session.is_some() || (known.is_none() && locator::door_of(&host).is_some())) && !crate::host_is_local(&host) && silent(&host).await {
                if let Some(gate) = at_its_door(&host, known.unwrap_or(&Node::default())).await? {
                    if let Some(node) = known {
                        tell(Some((node, &gate)));
                    }
                    return Ok(gate);
                }
                if session.is_none() {
                    return Ok(host);
                }
                let text = format!("The primary at {host} does not answer.");
                return Err(Down::away(host, text).into());
            }
            if let Some(node) = known {
                let secured = secured(host, node).await?;
                tell(Some((node, &secured)));
                return Ok(secured);
            }
            if session.is_some() && crate::host_is_local(&host) {
                match behind_loopback(&host, inputs).await {
                    Behind::Here => tell(None),
                    Behind::Known(node) => tell(Some((node, &host))),
                    Behind::Unknown => {}
                }
            }
            return Ok(host);
        }
        Resolution::Refused(message) => bail!("{}", with_hint(message, wifi_hint(missed))),
        // A cluster is here and its primary is off: no other server stands in, this machine's own
        // neither (FRONTDOOR R47).
        Resolution::Down(down) => {
            let text = with_hint(down.text.clone(), wifi_hint(missed));
            return Err(Down { text, ..down }.into());
        }
        Resolution::NoneFound | Resolution::Places(_) => {
            // A machine with a model server on loopback that has not written its node id yet
            // (installed before the split): keep working, as before.
            if answers(own_server).await {
                tell(None);
                return Ok(own_server.to_string());
            }
            let message = with_hint(none_found_message(), overlay_hint(None, &listed_peers()));
            bail!("{}", with_hint(message, wifi_hint(missed)));
        }
        Resolution::Choose { adverts, gone } => {
            if gone.is_some() && !asks(interactive) && let Some(remembered) = &inputs.remembered {
                set_up_again(&adverts, remembered).await?;
            }
            let chosen = choose(&adverts, gone.as_deref(), interactive)?;
            (chosen.node, chosen.state, true, None)
        }
        // Resolved once per process (`lib.rs`, or `compat_print.rs`, which hands the host on), so
        // the pick holds for the whole session.
        Resolution::Least { adverts } => match session_pick(&adverts, &answer_times(&adverts).await) {
            Some(Resolution::Found { advert, remember, note }) => (advert.node, advert.state, remember, note),
            // None answered in time: ask, as before the pick, and remember the answer.
            _ => {
                let chosen = choose(&adverts, None, interactive)?;
                (chosen.node, chosen.state, true, None)
            }
        },
        Resolution::Found { advert, remember, note } => (advert.node, advert.state, remember, note),
        Resolution::LastAddress { node, note } => {
            // The browse missed a node with an id and no overlay name: NetBird's peer list may
            // name it, which is said and never acted on (REMOTE_ACCESS §5).
            after_silence = (note.is_some() && node.remote.is_empty() && !node.node.is_empty())
                .then(|| overlay_hint(Some(&node), &listed_peers()))
                .flatten();
            (node, String::new(), false, note)
        }
        Resolution::Overlay { node } => {
            let note = format!("Node {} over the overlay ({}).", label(&node), node.address);
            (node, String::new(), false, Some(note))
        }
    };
    told.primary = label(&node).to_string();
    told.node.clone_from(&node);
    told.notes.extend(note);
    // The remembered node's last address is tried next, and may well answer; the hint says why
    // the browse missed it, without stopping anything.
    told.notes.extend(wifi_hint(missed));
    if remember {
        remember_node(&node);
    }
    let closed = session.is_some() && !over_overlay && silent(&node.model_url()).await;
    let door = if closed { at_its_door(&node.model_url(), &node).await? } else { None };
    if closed && door.is_none() {
        // Not in sight and not there: nothing new is known of the machine waited for.
        if let Some(waited) = waited.filter(|_| at_last_address) {
            return Err(waited.clone().into());
        }
        told.hints.extend(after_silence);
        let why = match state.as_str() {
            "stopped" => STOPPED,
            "loading" => NOT_READY,
            _ => AWAY,
        };
        let text = format!("The primary, {}, does not answer at {}.", label(&node), node.model_url());
        return Err(Down { why, ..Down::away(label(&node), text) }.into());
    }
    version_notice(&node);
    let mut went = node.clone();
    let host = if over_overlay {
        let (host, primary) = overlay_primary_session(&crate::auth::system_resolver, locator::codex_home().as_deref(), &node, listed_peers).await?;
        if let Some(primary) = primary {
            if inputs.instead.is_none() {
                remember_node(&primary);
            }
            went = primary;
        }
        host
    } else if let Some(gate) = door {
        gate
    } else {
        secured(node.model_url(), &node).await?
    };
    // A refusal is an answer: the session's wait for the model ends with the server's own words.
    let answered = match model_listing(&host).await {
        Ok(_) => true,
        Err(error) => session.is_some() && error.is::<crate::ListingRefused>(),
    };
    match state_verdict(&node, &state, answered) {
        Ok(Some(line)) => told.notes.push(line),
        Ok(None) => {}
        Err(message) => {
            let why = if state == "stopped" { STOPPED } else { NOT_READY };
            return Err(Down { why, ..Down::away(label(&node), with_hint(message, after_silence)) }.into());
        }
    }
    told.hints.extend(after_silence.filter(|_| !answered));
    // Kept once for the process, so only when the search is over.
    if browsed {
        let _ = ADVERTISED_NODE.set(node.clone());
    }
    // Always, not only where the remembered node is another one: the file may be written by another
    // window at any time, and this session stays where it is.
    tell(Some((&went, &host)));
    Ok(host)
}

/// Whose server a loopback address leads to.
enum Behind<'a> {
    /// This machine's own.
    Here,
    /// That of a node known here, through a forwarded port.
    Known(&'a Node),
    /// Not to be told: the session's commands stay with the primary they have.
    Unknown,
}

/// Whose server answers at `host`, a loopback address that no known node has. Only a session started
/// from one with another machine has a primary to lose, so only then is the server asked who it is: a
/// forwarded port leads to a machine with an id that is not this one's, and a server here says this
/// machine's id or none (tracker #1604). None is no proof where the outer primary is known by its
/// address alone, for it may have none to tell either, and a refusal never is one (tracker #1665): the
/// session's commands then stay with that primary. A tunnel whose far end is down says nothing at all.
async fn behind_loopback<'a>(host: &str, inputs: &'a Inputs) -> Behind<'a> {
    use crate::auth::Answer;
    let own = if inputs.serves_itself() { Behind::Here } else { Behind::Unknown };
    let (Some(outer), Some(home)) = (&inputs.session, locator::codex_home()) else { return own };
    let who = match crate::auth::ask_who(host, &home).await {
        Answer::Holder(who) => who,
        Answer::NoId if !outer.node.is_empty() => return Behind::Here,
        Answer::NoId | Answer::Refused => return Behind::Unknown,
        Answer::Silent => return own,
    };
    if inputs.own_id.as_ref() == Some(&who.node_id) {
        return Behind::Here;
    }
    [Some(outer), inputs.remembered.as_ref()].into_iter().flatten().find(|node| node.node == who.node_id).map_or(Behind::Unknown, Behind::Known)
}

/// `node` at the address a session reached it at, `host` being what the session uses: its overlay
/// name where it was proven there, however it was found, else the address it was found at.
fn reached_at(node: &Node, host: &str) -> Node {
    let name = crate::proxy::host_name(host).unwrap_or_default();
    let over_the_vpn = node.overlay_name_is_its_own() && name.trim_end_matches('.').eq_ignore_ascii_case(node.remote.trim_end_matches('.'));
    if over_the_vpn { node.via_overlay() } else { node.clone() }
}

/// `node`, where a session went ([`reached_at`]), as its own commands are told of it: at that address
/// and no other. Over the VPN that is its name there: whoever listens at the address the node has at
/// home is another machine for all a command can tell (tracker #1594), and with the VPN down the
/// command says so (`locator::reachable`).
fn for_commands(node: &Node, inputs: &Inputs) -> Node {
    let mut node = node.clone();
    // An advert does not name it, and it says which VPN the node's name belongs to.
    if node.remote_management.is_empty() && !node.node.is_empty() {
        let known = [inputs.remembered.as_ref(), inputs.instead.as_ref(), inputs.session.as_ref()].into_iter().flatten();
        if let Some(known) = known.into_iter().find(|known| known.node == node.node) {
            node.remote_management.clone_from(&known.remote_management);
        }
    }
    node
}

/// [`resolve_host`] for a run that nobody watches: the configured host, else the primary this
/// client remembers, else loopback, which on the primary is its own gate. It never browses.
pub(crate) async fn known_host() -> anyhow::Result<String> {
    if crate::configured_vllm_host().is_some() {
        return resolve_host(false).await;
    }
    // It asks NetBird's client and tries the LAN address, both blocking.
    match tokio::task::spawn_blocking(locator::remote_node).await? {
        Some(node) if node.leads_nowhere() => bail!("The primary is {}.", node.name),
        Some(node) => secured(node.model_url(), &node).await,
        None => Ok(crate::DEFAULT_VLLM_HOST.to_string()),
    }
}

/// Whether a configured host is this node's model address: the plain one, or the HTTPS gate that a
/// session with it uses and hands to the `ragon` it starts. Scheme, host and port are compared, a
/// port that is not written being the scheme's own (tracker #1595). The node's door is its address too.
fn names_node(host: &str, node: &Node) -> bool {
    let endpoint = |text: &str| {
        let url = reqwest::Url::parse(text.trim()).ok()?;
        let bare = url.path() == "/" && url.query().is_none() && url.username().is_empty() && url.password().is_none();
        Some((url.scheme().to_string(), url.host_str()?.trim_end_matches('.').to_string(), url.port_or_known_default()?)).filter(|_| bare)
    };
    let plain = node.model_url();
    let gate = crate::auth::https_gate_for(&plain, &node.name);
    let host = endpoint(host);
    let door = gate.as_deref().and_then(locator::door_of);
    host.is_some() && [Some(plain), gate, door].into_iter().flatten().any(|own| endpoint(&own) == host)
}

/// A remembered node on a VPN address still proves its identity by certificate name.
async fn checked_overlay(host: &str, node: Option<&Node>) -> anyhow::Result<Option<String>> {
    let home = locator::codex_home().context("missing client home")?;
    checked_overlay_at(&crate::auth::system_resolver, &home, host, node).await
}

/// [`checked_overlay`] for the Ragon home `home`; `resolver` answers for an overlay name.
async fn checked_overlay_at(resolver: crate::auth::Resolver<'_>, home: &Path, host: &str, node: Option<&Node>) -> anyhow::Result<Option<String>> {
    match overlay_target(home, host, node) {
        Ok(Some(target)) => target.session(resolver, home, None).await.map(Some),
        Ok(None) => Ok(None),
        Err(refusal) => {
            crate::proxy::bind_overlay(None);
            Err(refusal)
        }
    }
}

/// The remembered node an address on the overlay stands for, not proven yet.
pub(crate) struct OverlayTarget {
    /// The node, with the port of the address.
    pub(crate) node: Node,
    /// The addresses found for a name outside the overlay; empty for an overlay name, which the
    /// resolver answers.
    addresses: Vec<std::net::SocketAddr>,
}

impl OverlayTarget {
    /// [`overlay_session`] with this node, under `pin` when the caller has read the node's pin.
    pub(crate) async fn session(&self, resolver: crate::auth::Resolver<'_>, home: &Path, pin: Option<&crate::remote_attach::Pin>) -> anyhow::Result<String> {
        if self.addresses.is_empty() {
            return overlay_session_under(resolver, Some(home), &self.node, pin).await;
        }
        let resolve = |_: &str, port: u16| self.addresses.iter().map(|a| std::net::SocketAddr::new(a.ip(), port)).collect();
        overlay_session_under(&resolve, Some(home), &self.node, pin).await
    }
}

/// Which node a session to `host` would have to prove, before anything is read of its pin or sent;
/// `None` when `host` is not on the overlay. An address there that is not `node`'s is refused.
pub(crate) fn overlay_target(home: &Path, host: &str, node: Option<&Node>) -> anyhow::Result<Option<OverlayTarget>> {
    let crate::destination::Destination::Overlay(addresses) = crate::destination::inspect(host, home)? else {
        return Ok(None);
    };
    if addresses.is_empty() {
        return Ok(Some(OverlayTarget { node: overlay_host_node(host, node)?, addresses }));
    }
    let url = reqwest::Url::parse(host)?;
    let name = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    let Some(node) = node.filter(|n| n.overlay_name_is_its_own() && n.address.eq_ignore_ascii_case(name)) else {
        bail!("{} Use the node's name on the VPN only after joining once at home.", crate::auth::NO_PIN_OVERLAY);
    };
    let node = Node { model_port: url.port_or_known_default().unwrap_or(node.model_port), ..node.clone() };
    Ok(Some(OverlayTarget { node, addresses }))
}

/// A session to a node by its overlay name (REMOTE_ACCESS §16.4.1): proves the node under its pin
/// first and returns `https://<overlay name>:<port>`, the port being the model port or, where nobody
/// answers there, the door's ([`crate::auth::prove_overlay`]), with the name bound to the addresses the proof
/// used and the pin as the only root for every launcher client and, through patch 0047, Codex's. A
/// node that does not prove itself is a refusal: there is no plain HTTP, no `<node>.local` and no pin
/// taken over the overlay. Run at every start; nothing proven is kept for the next one.
pub async fn overlay_session(resolver: crate::auth::Resolver<'_>, home: Option<&Path>, node: &Node) -> anyhow::Result<String> {
    overlay_session_under(resolver, home, node, None).await
}

/// [`overlay_session`]; with `pin`, the node's pin as the caller read it, the file is not read again.
async fn overlay_session_under(resolver: crate::auth::Resolver<'_>, home: Option<&Path>, node: &Node, pin: Option<&crate::remote_attach::Pin>) -> anyhow::Result<String> {
    overlay_proven(resolver, home, node, pin).await.map(|(host, _)| host)
}

/// [`overlay_session`] for a node that is remembered or saved, which may have joined a cluster since:
/// the session is then with the cluster's primary, by the one VPN peer that has its id, proven under
/// its own pin like any other. The second value is that primary, to remember. There is no browse, and
/// a primary with no address on the VPN is a refusal, never the node.
///
/// # Errors
/// The node or its primary cannot be used over the VPN; the text says what to do.
pub async fn overlay_primary_session(
    resolver: crate::auth::Resolver<'_>,
    home: Option<&Path>,
    node: &Node,
    peers: impl FnOnce() -> Vec<Node>,
) -> anyhow::Result<(String, Option<Node>)> {
    let (host, follows) = overlay_proven(resolver, home, node, None).await?;
    let Some(id) = follows else { return Ok((host, None)) };
    crate::proxy::bind_overlay(None);
    let who = label(node);
    let peers: Vec<Node> = peers().into_iter().filter(|peer| peer.node == id).collect();
    let [primary] = peers.as_slice() else {
        bail!(
            "{who} is now a node of a cluster, and the cluster's primary ({}) has no address of its own on the VPN: start ragon once on \
             the cluster's home network, and ask the primary's owner for remote access to it.",
            locator::short_node_id(&id)
        );
    };
    let primary = Node { model_port: node.model_port, remote_management: node.remote_management.clone(), ..primary.clone() };
    let (host, follows) = overlay_proven(resolver, home, &primary, None).await?;
    if follows.is_some() {
        crate::proxy::bind_overlay(None);
        bail!("{who} and the primary it names are both nodes of a cluster.\n{ONLY_THE_PRIMARY}");
    }
    eprintln!("{who} is a node of a cluster: using the cluster's primary over the VPN ({}).", primary.remote);
    Ok((host, Some(primary)))
}

/// Proves and binds the node, under `pin` when the caller has read it; the second value is the
/// primary it says it follows.
async fn overlay_proven(
    resolver: crate::auth::Resolver<'_>,
    home: Option<&Path>,
    node: &Node,
    pin: Option<&crate::remote_attach::Pin>,
) -> anyhow::Result<(String, Option<String>)> {
    crate::proxy::bind_overlay(None);
    let Some(home) = home else {
        bail!("{}", overlay_refusal(node, &crate::auth::OverlayProof::NoPin));
    };
    let saved = locator::remembered_at(&home.join(locator::NODE_FILE));
    let identity = saved.as_ref().filter(|held| held.node == node.node && !held.remote_management.is_empty()).unwrap_or(node);
    if !identity.remote_management.is_empty() {
        check_network(Some(identity), &crate::destination::netbird_status().unwrap_or_default()).map_err(anyhow::Error::msg)?;
    }
    let proof = match pin {
        Some(pin) => crate::auth::prove_overlay_under(resolver, &node.remote, node.model_port, &node.node, pin).await,
        None => crate::auth::prove_overlay(resolver, &node.remote, node.model_port, home, &node.node).await,
    };
    match proof {
        Ok(proven) => {
            crate::proxy::bind_overlay(Some(proven.binding));
            Ok((format!("https://{}:{}", node.remote, proven.port), proven.follows))
        }
        Err(proof) => {
            let text = overlay_refusal(node, &proof);
            match proof {
                crate::auth::OverlayProof::Unresolved | crate::auth::OverlayProof::NoAnswer(_) => Err(Down::away(label(node), text).into()),
                _ => bail!("{text}"),
            }
        }
    }
}

/// A host named by the user or a setting (`DREAMFERENCE_VLLM_HOST`, `vllm_host`, a child process's
/// inherited host) that is on the overlay follows the same rule as the node's own name (§16.4.1, the
/// destination rule): it is used only when it is the remembered node's overlay name, whose id the pin
/// is held under, and then only after the proof. Anything else has no id to match to a pin: refused
/// before any connection.
pub async fn overlay_host_session(resolver: crate::auth::Resolver<'_>, home: Option<&Path>, host: &str, remembered: Option<&Node>) -> anyhow::Result<String> {
    crate::proxy::bind_overlay(None);
    overlay_session(resolver, home, &overlay_host_node(host, remembered)?).await
}

/// The node of [`overlay_host_session`]: the remembered one when `host` is its overlay name.
fn overlay_host_node(host: &str, remembered: Option<&Node>) -> anyhow::Result<Node> {
    overlay_node(host, remembered)
        .with_context(|| format!("{} Use the node's name on the VPN only after joining once at home.", crate::auth::NO_PIN_OVERLAY))
}

/// The remembered node, when `host` is its overlay name, at the port `host` gives.
fn overlay_node(host: &str, remembered: Option<&Node>) -> Option<Node> {
    let url = reqwest::Url::parse(host.trim()).ok();
    let name = url.as_ref().and_then(|url| url.host_str().map(str::to_ascii_lowercase)).or_else(|| crate::proxy::host_name(host)).unwrap_or_default();
    let name = name.trim_end_matches('.');
    let node = remembered.filter(|node| !node.node.is_empty() && !name.is_empty() && node.remote.trim_end_matches('.').eq_ignore_ascii_case(name))?;
    Some(Node { model_port: url.and_then(|url| url.port()).unwrap_or(node.model_port), ..node.clone() })
}

/// The advertisement says where the model port is, not its scheme: a node with accounts is used at
/// its HTTPS gate, by name, with its CA pinned (`auth::secure_gate`; specs/DREAMFERENCE_AUTH.md
/// §5.1, §6). Anything else keeps `host`. At the node's overlay name a refusal never advises
/// dropping the pin (`auth::not_the_pinned_node_line`).
async fn secured(host: String, node: &Node) -> anyhow::Result<String> {
    if let Some(gate) = checked_overlay(&host, Some(node)).await? { return Ok(gate); }
    let home = locator::codex_home().context("missing client home")?;
    Ok(match crate::auth::secure_gate_at(&host, &home, &node.node, label(node), at_overlay_name(node)).await? {
        crate::auth::Secured::Https(gate) => gate,
        crate::auth::Secured::AsIs => host,
    })
}

/// The HTTPS gate at the door of `node`, whose model port at `host` accepts no connection from here
/// (tracker #2047). `None` when no primary answers there: its model server is stopped.
///
/// # Errors
/// As [`crate::auth::door_gate`].
async fn at_its_door(host: &str, node: &Node) -> anyhow::Result<Option<String>> {
    let home = locator::codex_home().context("missing client home")?;
    crate::auth::door_gate(host, &home, &node.node, &node.name).await
}

/// What the model server of an advertised `node` lists, and the door it was asked at when its model
/// port is closed to the network. Nothing is remembered of a node that is only looked at, and one that
/// does not prove to be the primary this computer holds a pin of is no answer.
async fn listed(node: &Node) -> (Option<crate::ServedModel>, Option<crate::auth::Door>) {
    let url = node.model_url();
    if let Some(model) = served(&url).await {
        return (Some(model), None);
    }
    let Some(home) = locator::codex_home() else { return (None, None) };
    let door = crate::auth::door(&url, &home, &node.name).await.ok().flatten().filter(|door| node.node.is_empty() || door.info.node_id == node.node);
    let Some(door) = door else { return (None, None) };
    if !matches!(door.pinned(&home).await, Ok(Some(_))) {
        return (None, None);
    }
    let Ok(client) = door.client(&home, Duration::from_secs(5)) else { return (None, None) };
    match crate::served_listing(&client, &door.gate, crate::configured_context_window()).await {
        Ok((model, _)) => (Some(model), Some(door)),
        Err(_) => (None, None),
    }
}

/// Whether the node is reached at its overlay name (`Resolution::Overlay`, or a node known by that
/// name only), not at a LAN address.
fn at_overlay_name(node: &Node) -> bool {
    !node.remote.is_empty() && node.address.eq_ignore_ascii_case(&node.remote)
}

/// Whether a question can be asked in the terminal.
fn asks(interactive: bool) -> bool {
    interactive && std::io::stdin().is_terminal()
}

/// Whether the one node found at the address or under the name of the `remembered` one, which is gone, is
/// that machine set up again: with an id and a certificate of its own it is asked about like a configured
/// primary (tracker #2424). It is met as the remembered node, whose certificate must be held, so it is
/// never trusted here: nothing it answers can make it the new one.
///
/// # Errors
/// It took the remembered node's place ([`crate::auth::pin::Replaced`]).
async fn set_up_again(adverts: &[Advert], remembered: &Node) -> anyhow::Result<()> {
    let in_its_place = |advert: &&Advert| {
        advert.node.node != remembered.node
            && (advert.addresses.contains(&remembered.address) || (!remembered.name.is_empty() && advert.node.name == remembered.name))
    };
    let mut found = adverts.iter().filter(in_its_place);
    let (Some(advert), None) = (found.next(), found.next()) else { return Ok(()) };
    if !locator::codex_home().is_some_and(|home| crate::auth::pin::path(&home, &remembered.node).is_file()) {
        return Ok(());
    }
    let node = Node { node: remembered.node.clone(), ..advert.node.clone() };
    match secured(node.model_url(), &node).await {
        Err(error) if error.is::<crate::auth::pin::Replaced>() => Err(error),
        // Not in its place after all, or silent: the caller says what is on this network.
        _ => Ok(()),
    }
}

/// Asks which of several nodes to use, or refuses with the list where no question can be asked.
fn choose(adverts: &[Advert], gone: Option<&str>, interactive: bool) -> anyhow::Result<Advert> {
    let heading = match gone {
        Some(name) => format!("The remembered node, {name}, is not on this network, and another is:"),
        None => "Several Ragon nodes are on this network:".to_string(),
    };
    if !asks(interactive) {
        bail!(
            "{heading}{}\nChoose one with: ragon node use <name>   (or {PIN_ENV}=<name> for one command)",
            listing(adverts, None)
        );
    }
    eprintln!("{heading}");
    for (index, advert) in adverts.iter().enumerate() {
        eprintln!("  {}. {} at {}", index + 1, title(advert), advert.node.address);
    }
    loop {
        eprint!("Use which? [1-{}] ", adverts.len());
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
            bail!("no node chosen");
        }
        if let Some(advert) = line.trim().parse::<usize>().ok().and_then(|n| adverts.get(n.wrapping_sub(1))) {
            return match checked(advert.clone(), true, None) {
                Resolution::Refused(message) => Err(anyhow::anyhow!(message)),
                _ => Ok(advert.clone()),
            };
        }
    }
}

async fn answers(host: &str) -> bool {
    served(host).await.is_some()
}

/// The node this session went to, however it was found ([`reach`]). The session's commands learn it
/// from [`with_session_node`], so they stay with it whatever `node.json` says by then. A session that
/// resolves again (a primary that was replaced and is now trusted) goes by the last one.
static SESSION_NODE: std::sync::RwLock<Option<Option<Node>>> = std::sync::RwLock::new(None);

/// Makes `node` the [`SESSION_NODE`], `None` being this machine. The tests share one process, so
/// there it is noted per test.
fn hand_on(node: Option<Node>) {
    #[cfg(not(test))]
    {
        *SESSION_NODE.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(node);
    }
    #[cfg(test)]
    tests::HANDED_ON.with(|handed| handed.borrow_mut().push(node));
}

/// What [`hand_on`] was given last: `None` when this session told its commands nothing.
fn session_node() -> Option<Option<Node>> {
    SESSION_NODE.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// The node this process found by its advertisement, with the release it said it runs.
static ADVERTISED_NODE: std::sync::OnceLock<Node> = std::sync::OnceLock::new();

/// What people call the primary at `host`: its name when this process found it by one, else its
/// address. None when it is this machine.
pub fn elsewhere(host: &str) -> Option<String> {
    if crate::host_is_local(host) {
        return None;
    }
    let host = host.trim_end_matches('/');
    let known = [session_node().flatten(), ADVERTISED_NODE.get().cloned()].into_iter().flatten().find(|node| node.model_url() == host && !node.name.is_empty());
    let address = host.split_once("://").map_or(host, |(_, rest)| rest);
    Some(known.map_or_else(|| address.to_string(), |node| node.name))
}

/// The Ragon release the node behind `host` advertises. A native node (the engine itself on the
/// model port, on macOS and Windows) has no version route, but its supervisor advertises the
/// release it runs. Browses only when this process has not already found the node that way, so call
/// it off the async threads.
pub fn advertised_version(host: &str) -> Option<String> {
    if let Some(node) = ADVERTISED_NODE.get().filter(|node| node.model_url() == host.trim_end_matches('/')) {
        return Some(node.version.clone()).filter(|version| !version.is_empty());
    }
    let own_id = locator::node_id_file().and_then(|path| std::fs::read_to_string(path).ok());
    advertised_by(host, own_id.as_deref(), &MdnsBrowser)
}

/// [`advertised_version`] from a browse: on loopback the node is this machine, known by its id;
/// anywhere else it is the one at that name or address. The port must be the advertised one, and
/// two nodes that both fit are no answer.
fn advertised_by(host: &str, own_id: Option<&str>, browser: &dyn Browser) -> Option<String> {
    let name = crate::proxy::host_name(host)?;
    let port = reqwest::Url::parse(host).ok()?.port_or_known_default()?;
    let loopback = name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let wanted = if loopback {
        Node { node: own_id.map(str::trim).filter(|id| !id.is_empty())?.to_string(), ..Node::default() }
    } else {
        named(&name)
    };
    let found = browser.browse(Some(&wanted));
    let mut fits = found.iter().filter(|advert| {
        advert.node.model_port == port
            && if loopback {
                advert.node.node == wanted.node
            } else {
                matches(advert, &name) || advert.addresses.contains(&name)
            }
    });
    match (fits.next(), fits.next()) {
        (Some(advert), None) => Some(advert.node.version.clone()).filter(|version| !version.is_empty()),
        _ => None,
    }
}

/// How long each node took to list its model on `/v1/models`, asked of all at once; `None` for
/// one that did not answer within two seconds. A node busy with other sessions answers later, so
/// this is the load the client can see: nothing that changes minute to minute is advertised. With
/// each comes whether the node refuses turns now ([`refuses_turns`]).
async fn answer_times(adverts: &[Advert]) -> Vec<(Option<Duration>, bool)> {
    let asks = adverts.iter().map(|advert| async move {
        let started = Instant::now();
        let (model, door) = listed(&advert.node).await;
        let took = started.elapsed();
        match model {
            Some(_) => (Some(took), refuses_turns(&advert.node.model_url(), door.as_ref()).await),
            None => (None, false),
        }
    });
    futures::future::join_all(asks).await
}

/// Whether the node's gate says that it refuses turns (`closed`: a benchmark holds the model),
/// though it still lists its model. It is asked where it listed that: at `host`, or at its `door`
/// ([`listed`]). No clear answer, as from a node without a gate, is no refusal.
async fn refuses_turns(host: &str, door: Option<&crate::auth::Door>) -> bool {
    let ask = async {
        let (home, limit) = (locator::codex_home()?, Duration::from_secs(2));
        let (host, client) = match door {
            Some(door) => (door.gate.as_str(), door.client(&home, limit).ok()?),
            None => {
                let route = crate::destination::require_direct(host, &home).ok()?;
                (host, route.apply(crate::proxy::direct_client_builder(limit)).build().ok()?)
            }
        };
        let answer = client.get(format!("{}/ragon-gate", host.trim_end_matches('/'))).send().await.ok()?;
        answer.json::<serde_json::Value>().await.ok()
    };
    ask.await.is_some_and(|gate| gate["state"] == "closed")
}

/// The least loaded of `adverts`, given how long each took to answer ([`answer_times`]): the
/// quickest, a tie going to the smaller node id ([`locator::least_loaded`]). A node that did not
/// answer, or speaks a newer protocol than this `ragon`, is never picked.
pub fn pick_least_loaded(adverts: &[Advert], timings: &[Option<Duration>]) -> Option<Advert> {
    let answers: Vec<(&str, Option<Duration>)> = adverts
        .iter()
        .zip(timings)
        .map(|(advert, took)| (advert.node.node.as_str(), took.filter(|_| advert.proto <= locator::PROTO)))
        .collect();
    locator::least_loaded(&answers).map(|index| adverts[index].clone())
}

/// What the session uses of `adverts` given their answer times: the least loaded, for this
/// session only (never remembered), with the line that says so; `None` when none answered. One that
/// refuses turns is used only when every other one does too: its answer says until when.
fn session_pick(adverts: &[Advert], answers: &[(Option<Duration>, bool)]) -> Option<Resolution> {
    let taking: Vec<_> = answers.iter().map(|(took, refuses)| took.filter(|_| !refuses)).collect();
    let all: Vec<_> = answers.iter().map(|(took, _)| *took).collect();
    let advert = pick_least_loaded(adverts, &taking).or_else(|| pick_least_loaded(adverts, &all))?;
    let note = least_loaded_note(&advert.node, adverts.len());
    Some(Resolution::Found { advert, remember: false, note: Some(note) })
}

fn least_loaded_note(node: &Node, of: usize) -> String {
    format!(
        "Using Ragon node {} at {} for this session, the least loaded of {of} (`ragon node use <name>` keeps one).",
        label(node),
        node.address
    )
}

/// Hands the session's node to the commands it runs ([`locator::SESSION_ENV`]), so ragon-search,
/// ragon-fetch and the web commands use the node this session went to and no other. Added after the
/// program name, so the user's own `-c` still wins. Unchanged when the session went to a configured
/// host that no known node has.
pub fn with_session_node(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let Some(node) = session_node() else { return args };
    let now = |name: &str| std::env::var(name).ok();
    let settings = session_settings(node.as_ref(), now(PIN_ENV).as_deref(), now("NO_PROXY").as_deref(), now("no_proxy").as_deref());
    let mut args = args.into_iter();
    let mut out: Vec<std::ffi::OsString> = args.next().into_iter().collect();
    for setting in settings {
        out.extend(["-c".into(), setting.into()]);
    }
    out.extend(args);
    out
}

/// The session's node for a child `ragon` started by this one (`compat_print.rs`), which gets the
/// host itself in `DREAMFERENCE_VLLM_HOST` and passes this on to its commands. Empty when
/// [`with_session_node`] adds nothing.
pub fn session_env() -> Vec<(&'static str, String)> {
    session_node().map(|node| node_settings(node.as_ref(), std::env::var(PIN_ENV).ok().as_deref())).unwrap_or_default()
}

/// `node` for a session's commands, `None` being this machine. A name in [`PIN_ENV`] beats the
/// session's node there, and a command knows neither a cluster's name nor the primary of a pinned
/// node: it gets the address, or no pin for this machine.
fn node_settings(node: Option<&Node>, pin: Option<&str>) -> Vec<(&'static str, String)> {
    let mut settings = vec![(locator::SESSION_ENV, node.map_or_else(|| locator::SESSION_OWN.to_string(), Node::render_line))];
    if pin.is_some_and(|pin| !pin.trim().is_empty()) {
        settings.push((PIN_ENV, node.map(|node| node.address.clone()).unwrap_or_default()));
    }
    settings
}

/// The `-c` settings that hand `node` to the session's commands: [`locator::SESSION_ENV`], and
/// both spellings of `NO_PROXY` with the node added (`proxy.rs`), since `proxy::export` ran before
/// the node was picked and only a remembered node is exempt there.
fn session_settings(node: Option<&Node>, pin: Option<&str>, upper: Option<&str>, lower: Option<&str>) -> Vec<String> {
    let set = |key: &str, value: String| format!("shell_environment_policy.set.{key}={}", toml::Value::String(value));
    let mut settings: Vec<String> = node_settings(node, pin).into_iter().map(|(key, value)| set(key, value)).collect();
    if let Some(node) = node {
        let no_proxy = crate::proxy::merged(upper, lower, &crate::proxy::node_urls(node));
        settings.extend([set("NO_PROXY", no_proxy.clone()), set("no_proxy", no_proxy)]);
    }
    settings
}

/// Writes `node.json`, unless it already says the same apart from when the node was last seen
/// today: the file is rewritten when something changed, not on every start.
fn remember_node(node: &Node) {
    let Some(path) = locator::node_file() else { return };
    let now = chrono::Local::now();
    let mut node = node.clone();
    node.last_seen = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    if let Some(mut existing) = locator::remembered_at(&path) {
        // A LAN advert can omit the management host learned at enrolment. The writer
        // preserves it under the lock, so this alone does not require a rewrite.
        if existing.node == node.node && node.remote_management.is_empty() {
            existing.remote_management.clear();
        }
        let same_day = existing.last_seen.get(..10) == node.last_seen.get(..10);
        if same_day && (Node { last_seen: String::new(), ..existing }) == (Node { last_seen: String::new(), ..node.clone() }) {
            return;
        }
    }
    if let Err(error) = write_node_file(&path, &node) {
        eprintln!("Could not remember the node in {}: {error}", path.display());
    }
}

/// The user trusted the primary that replaced node `former` (auth::trust_replaced): when that is
/// the remembered node, its record becomes the new one's, so the next start does not ask again.
/// What only the old node had, its VPN name, is dropped.
pub(crate) fn follow_replaced(home: &Path, former: &str, id: &str, name: &str) -> std::io::Result<()> {
    let path = home.join("node.json");
    if former == id || locator::remembered_at(&path).is_none_or(|node| node.node != former) {
        return Ok(());
    }
    crate::destination::update_record(&path, |record| {
        if record["node"].as_str() == Some(former)
            && let Some(fields) = record.as_object_mut()
        {
            fields.insert("node".into(), id.into());
            fields.insert("name".into(), name.into());
            fields.remove("remote");
            fields.remove("remote_management");
        }
        Ok(())
    })
}

/// Remembers an enrolled node in the active client home.
pub fn remember_enrolled(node: &Node) -> Result<(), String> {
    let path = locator::node_file().ok_or("could not resolve CODEX_HOME")?;
    write_node_file(&path, node).map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// Serializes join-file repair, remembered-node changes, and VPN snapshot updates.
pub(crate) fn node_file_lock(home: &Path) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(home)?;
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(home.join(".node.lock"))?;
    file.lock()?;
    Ok(file)
}

pub(crate) fn write_node_file(path: &Path, node: &Node) -> std::io::Result<()> {
    crate::destination::update_record(path, |record| {
        let mut next: serde_json::Value = serde_json::from_str(&node.render())?;
        if node.remote_management.is_empty() && !node.node.is_empty()
            && record["node"].as_str() == Some(node.node.as_str())
            && let Some(management) = record["remote_management"].as_str()
        {
            next["remote_management"] = management.into();
        }
        for key in ["netbird_network", "netbird_domain"] {
            if let Some(value) = record.get(key) { next[key] = value.clone(); }
        }
        *record = next;
        Ok(())
    })
}

/// One line, at most once a day, when the node runs another Ragon version. Nothing is blocked:
/// the model API is the contract, and it does not move with Ragon's version.
fn version_notice(node: &Node) {
    let Some(mine) = crate::update::RAGON_VERSION else { return };
    let Some(home) = locator::codex_home() else { return };
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let marker = home.join("node-version-notice");
    if let Some(line) = version_notice_line(mine, node, std::fs::read_to_string(&marker).ok().as_deref(), &today) {
        eprintln!("{line}");
        let _ = std::fs::write(&marker, &today);
    }
}

fn version_notice_line(mine: &str, node: &Node, last_notice: Option<&str>, today: &str) -> Option<String> {
    if node.version.is_empty() || node.version == mine || last_notice.map(str::trim) == Some(today) {
        return None;
    }
    Some(format!(
        "Note: node {} runs Ragon {}, this machine {mine}. `ragon update` here, or update the node.",
        label(node),
        node.version
    ))
}

// -- `ragon node` ----------------------------------------------------------------------------------

/// What a `ragon node …` command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    List,
    /// `ragon node list --json`: the same browse for the desktop app's node page, as JSON.
    ListJson,
    Use(String),
    /// `ragon node use <overlay name> --yes`: the user (or the desktop app, after showing the
    /// name) vouches for a node peer whose identity cannot be checked.
    UseConfirmed(String),
    /// `ragon node peers [--json]`: the node peers NetBird lists, as candidates.
    Peers { json: bool },
    Forget,
    /// `ragon node remote …` (remote_join.rs).
    Remote(Vec<String>),
    /// `ragon node authorize | unauthorize <tag> | id | serve-job --key <tag>` (the node's half of a
    /// pairing and its forced command), `pair <user@host> [port]` and `unpair <node> [--local-only]`.
    Pairing(Vec<String>),
    Usage,
}

impl Request {
    pub fn from_args(args: &[String]) -> Request {
        Request::from_args_on(args, cfg!(any(windows, target_os = "macos")), !crate::night::runner_present())
    }

    /// [`Request::from_args`] with the machine given: `no_python` (Windows, macOS), and `client` for
    /// a machine without ragon-admin (whose `ragon-admin node pair` is the sender elsewhere).
    pub fn from_args_on(args: &[String], no_python: bool, client: bool) -> Request {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words.as_slice() {
            [] | ["list"] => Request::List,
            ["list", "--json"] => Request::ListJson,
            ["use", name] => Request::Use(name.to_string()),
            ["use", name, "--yes"] | ["use", "--yes", name] => Request::UseConfirmed(name.to_string()),
            ["peers"] => Request::Peers { json: false },
            ["peers", "--json"] => Request::Peers { json: true },
            ["forget"] => Request::Forget,
            ["remote", ..] => Request::Remote(args[1..].to_vec()),
            // Pairing and serving jobs through the forced command are the Windows and the Mac node's
            // own (Rust, no Python); a Linux node does the same through `ragon-admin node`. The sender's half,
            // `pair` and `unpair`, is also every Linux client's without ragon-admin.
            _ if no_python && is_pairing_words(&words) => Request::Pairing(args.to_vec()),
            ["pair", _] | ["pair", _, _] | ["unpair", _] | ["unpair", _, "--local-only"] if client => Request::Pairing(args.to_vec()),
            _ => Request::Usage,
        }
    }
}

/// Whether `args` (after `node`) are one of the pairing commands: `authorize`, `unauthorize <tag>`,
/// `pair <user@host> [port]`, `unpair <node> [--local-only]`, `id`, `request` (ask a primary to pair, node_request.rs) and the forced command's `serve-job ...`.
pub fn is_pairing_words(args: &[&str]) -> bool {
    matches!(args, ["authorize"] | ["unauthorize", _] | ["pair", _] | ["pair", _, _] | ["unpair", _] | ["unpair", _, "--local-only"] | ["id"] | ["request", ..] | ["serve-job", ..])
}

/// Runs `ragon node …` and returns the exit code.
pub async fn run_cli(args: &[String]) -> i32 {
    if let Some(result) = crate::node_model_transfer::command(args) { return result; }
    if let Request::Pairing(rest) = Request::from_args(args) {
        return match rest.as_slice() {
            [cmd, target, port @ ..] if cmd == "pair" => {
                let Ok(port) = port.first().map_or(Ok(22), |port| port.parse()) else { return 2 };
                let target = target.clone();
                crate::node_pair_ends::run(move || crate::node_pairing::run_pair(&target, port)).await
            }
            [cmd, node, flags @ ..] if cmd == "unpair" => {
                let Some(home) = crate::node_pairing::home() else { return 1 };
                let (node, local_only) = (node.clone(), !flags.is_empty());
                crate::node_pair_ends::run(move || crate::node_pair_ends::unpair(&home, &node, local_only)).await
            }
            // Switched off it is no command here, as on Linux.
            [cmd, flags @ ..] if cmd == "request" => crate::node_request::run(flags).unwrap_or_else(|| {
                println!("{USAGE}");
                2
            }),
            _ => crate::node_pairing::run_node_side(&rest),
        };
    }
    let Some(path) = locator::node_file() else {
        eprintln!("ragon node: could not resolve CODEX_HOME");
        return 1;
    };
    match Request::from_args(args) {
        Request::Remote(rest) => crate::remote_join::run_cli(&rest).await,
        Request::Pairing(_) => unreachable!("handled above"),
        Request::Usage => {
            println!("{USAGE}");
            2
        }
        Request::Forget => {
            for line in forget(&path) {
                println!("{line}");
            }
            0
        }
        Request::List | Request::ListJson => {
            let every = MdnsBrowser.browse(None);
            let inputs = followed(inputs(), &every);
            let adverts = primaries(&every);
            let (mut models, mut doors) = (Vec::new(), Vec::new());
            for advert in &adverts {
                let (model, door) = listed(&advert.node).await;
                models.push(model);
                doors.push(door.map(|door| door.gate));
            }
            let hint = wifi_hint(adverts.is_empty());
            if Request::from_args(args) == Request::ListJson {
                println!("{}", list_json(&inputs, &adverts, &models, hint.as_deref()));
                return 0;
            }
            for line in list_lines_at(&inputs, &adverts, &models, &doors) {
                println!("{line}");
            }
            if let Some(hint) = hint {
                println!("{hint}");
            }
            0
        }
        Request::Peers { json } => {
            let peers = listed_peers();
            let remembered = locator::remembered_at(&path);
            if json {
                println!("{}", peers_json(&peers, remembered.as_ref()));
            } else {
                for line in peers_lines(&peers, remembered.as_ref()) {
                    println!("{line}");
                }
            }
            0
        }
        Request::Use(name) | Request::UseConfirmed(name) if locator::node_peer(&name).is_some() => {
            let yes = matches!(Request::from_args(args), Request::UseConfirmed(_));
            use_overlay(&path, &name, yes).await
        }
        Request::Use(name) | Request::UseConfirmed(name) => {
            let (node, advisor) = match pick_destination(&path, &name) {
                Ok(picked) => picked,
                Err(message) => {
                    eprintln!("{message}");
                    return 1;
                }
            };
            // ADV-N4: the warning comes before anything else is printed; the session still runs.
            if let Some(warning) = advisor_warning(&node, advisor) {
                eprintln!("{warning}");
            }
            // A node with accounts is used at its HTTPS gate, by name, with its CA pinned here.
            let host = match secured(node.model_url(), &node).await {
                Ok(host) => host,
                Err(error) => {
                    eprintln!("{error}");
                    return 1;
                }
            };
            let reachable = answers(&host).await;
            let mut remembered = node.clone();
            remembered.last_seen = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
            if let Err(error) = write_node_file(&path, &remembered) {
                eprintln!("Could not write {}: {error}", path.display());
                return 1;
            }
            println!("Using node {} at {host}.", label(&node));
            if let Some(why) = crate::auth::https_fallback() {
                println!("{why}");
            }
            if !reachable {
                println!("Its model server does not answer right now; ragon will wait for it.");
            }
            let own = locator::own_role();
            if own.primary.is_some() {
                println!("Note: this machine is a node of a cluster, so ragon uses the cluster's primary; set {PIN_ENV} to use another for one command.");
            } else if own.is_node {
                println!("Note: this machine is a node, so ragon uses its own model server; set {PIN_ENV} to use another for one command.");
            }
            0
        }
    }
}

/// The management URL belongs to the top-level management object NetBird reports.
fn check_network(node: Option<&Node>, status: &str) -> Result<(), String> {
    let Some(node) = node.filter(|node| !node.remote_management.is_empty()) else { return Ok(()) };
    let parsed = serde_json::from_str::<serde_json::Value>(status).unwrap_or_default();
    let management = &parsed["management"];
    if management["connected"].as_bool() != Some(true) {
        return Err(overlay_silence(false).into());
    }
    let host = management["url"].as_str().and_then(crate::remote_join::management_host)
        .ok_or("NetBird did not report its management host.")?;
    if !host.eq_ignore_ascii_case(&node.remote_management) {
        return Err(format!("NetBird is connected to {host}, not to your node's network ({}).", node.remote_management));
    }
    Ok(())
}

fn peers_on_network(remembered: Option<&Node>, status: &str) -> Result<Vec<Node>, String> {
    check_network(remembered, status)?;
    Ok(locator::node_peers(status))
}

/// The node peers NetBird's client lists while it is connected to its management; empty when
/// NetBird is absent, down or slow (bounded, [`locator::netbird_status`]). Nothing is resolved.
fn listed_peers() -> Vec<Node> {
    let remembered = locator::remembered();
    crate::destination::netbird_status()
        .filter(|status| locator::management_connected(status))
        .and_then(|status| match peers_on_network(remembered.as_ref(), &status) {
            Ok(peers) => Some(peers),
            Err(message) => { eprintln!("{message}"); None }
        })
        .unwrap_or_default()
}

/// The lines that name NetBird's node peers when no node answered. A peer chooses its own label,
/// so the list is never used by itself (REMOTE_ACCESS §5): one peer is named with the command that
/// adopts it; several are listed. For a remembered node only peers with its id count, and only
/// one of them may be adopted. `None` when there is nothing to say.
pub fn overlay_hint(remembered: Option<&Node>, peers: &[Node]) -> Option<String> {
    let names = |list: &[&Node]| list.iter().map(|peer| format!("  {}", peer.remote)).collect::<Vec<_>>().join("\n");
    let candidates: Vec<&Node> = match remembered {
        Some(node) if node.node.is_empty() || !node.remote.is_empty() => return None,
        Some(node) => peers.iter().filter(|peer| peer.node == node.node).collect(),
        None => peers.iter().collect(),
    };
    let of = remembered.map_or(String::new(), |node| format!(" named for node {}", label(node)));
    match candidates.as_slice() {
        [] => None,
        [one] => Some(format!(
            "NetBird lists a Ragon node peer{of}: {}. Ragon does not use it by itself; to use it: ragon node use {}",
            one.remote, one.remote
        )),
        several if remembered.is_some() => Some(format!(
            "NetBird lists {} peers{of}; a peer chooses its own name, so ragon cannot tell which one is the node and uses none:\n{}",
            several.len(),
            names(several)
        )),
        several => Some(format!(
            "NetBird lists these Ragon node peers; ragon uses none by itself. To use one: ragon node use <name>\n{}",
            names(several)
        )),
    }
}

/// The node `ragon node use <overlay name>` adopts: `wanted` must be in NetBird's list and the
/// only listed peer with its id, and a name `node.json` already holds for that id is never
/// replaced. The remembered node of the same id keeps its LAN address and gains the name; any
/// other node is known by the name only.
pub fn adoption(wanted: &Node, peers: &[Node], remembered: Option<&Node>) -> Result<Node, String> {
    if !peers.iter().any(|peer| peer.remote == wanted.remote) {
        return Err(format!(
            "{} is not in NetBird's peer list (netbird status): only a listed node peer can be used over the overlay.",
            wanted.remote
        ));
    }
    let same_id: Vec<&Node> = peers.iter().filter(|peer| peer.node == wanted.node).collect();
    if same_id.len() > 1 {
        return Err(format!(
            "NetBird lists {} peers for node {}; a peer chooses its own name, so ragon cannot tell which one is the node:\n{}\n\
             Enroll on the node's LAN instead (ragon node remote join), which records the node's own name.",
            same_id.len(),
            wanted.node,
            same_id.iter().map(|peer| format!("  {}", peer.remote)).collect::<Vec<_>>().join("\n")
        ));
    }
    match remembered.filter(|node| node.node == wanted.node) {
        Some(node) if !node.remote.is_empty() && node.remote != wanted.remote => Err(format!(
            "node.json already holds {} as the overlay name of node {}; ragon does not replace it with {}. \
             If the node really was renamed, run ragon node forget first.",
            node.remote,
            label(node),
            wanted.remote
        )),
        Some(node) if !node.address.is_empty() => Ok(Node { remote: wanted.remote.clone(), ..node.clone() }),
        _ => Ok(wanted.clone()),
    }
}

/// What a user must read before vouching for an overlay name that cannot be checked. The question
/// of `ragon node use` and the `warning` of every `peers --json` entry carry this one text, so an
/// app that asks on the user's behalf shows the same words before it passes `--yes`.
pub const OVERLAY_SQUAT_WARNING: &str =
    "any peer of the network may take a name like this, and prompts, code and keys would go to it over plain http.";

/// What `ragon node use <overlay name>` does with what the identity check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Consent {
    /// Go on; the line says why.
    Go(String),
    /// Show the name and ask.
    Ask(String),
    /// Stop; the text says why.
    Refuse(String),
}

/// What the user is told when the node behind an overlay name cannot be used (REMOTE_ACCESS §16.5),
/// the same words for `ragon node use` and for a session. Nothing is sent to the node in any of
/// these cases, and none of them advises resetting the pin: a refusal at an overlay name is not
/// evidence that the node was set up again (review B-1).
pub fn overlay_refusal(node: &Node, proof: &crate::auth::OverlayProof) -> String {
    use crate::auth::OverlayProof;
    let name = &node.remote;
    let who = label(node);
    match proof {
        OverlayProof::Proven(_) => String::new(),
        OverlayProof::NoPin => crate::auth::NO_PIN_OVERLAY.to_string(),
        OverlayProof::Outdated => format!("{who} must be updated before this computer can use it over the VPN."),
        OverlayProof::Unresolved => format!(
            "{who} is enrolled for remote access as {name}, but its name does not resolve on the VPN (the node may be off, or its VPN peer was removed)."
        ),
        OverlayProof::NoAnswer(what) => format!("Reached {name} on the VPN, but the node {what} on port {}.", node.model_port),
        OverlayProof::Failed(_) => format!(
            "Refused {name}: it did not prove it is {who}. A machine that is not your node may hold this name."
        ),
    }
}

/// The identity step of `ragon node use <overlay name>`: a proof under the pinned CA goes on; a
/// pinned CA that was not proven always stops, and so does a name with no pin (`--yes` overrides
/// neither); a proven node that would replace another asks first, or needs `--yes`.
pub fn consent(node: &Node, proof: &crate::auth::OverlayProof, replaces: Option<&Node>, yes: bool, interactive: bool) -> Consent {
    use crate::auth::OverlayProof;
    let replace_note = |other: &Node| format!("This replaces {}, which this computer uses now. Run ragon node forget first, or confirm.", label(other));
    match proof {
        OverlayProof::Proven(name) => {
            let proven = format!("{} proved it is node {name} with the CA pinned for it.", node.remote);
            match replaces {
                None => Consent::Go(proven),
                Some(other) if yes => Consent::Go(format!("{proven}\n{}", replace_note(other))),
                Some(other) if interactive => Consent::Ask(format!("{proven}\n{}", replace_note(other))),
                Some(other) => Consent::Refuse(format!("{proven}\n{} (ragon node use {} --yes)", replace_note(other), node.remote)),
            }
        }
        // Nothing the user types makes an unchecked peer the node: with no pin a session would send
        // nothing to the name (REMOTE_ACCESS §16.4.3, T23), so `--yes` does not override.
        OverlayProof::NoPin => Consent::Refuse(format!(
            "NetBird lists {} as node {}. Ragon cannot check it without this node's certificate; join once on your node's home network.",
            node.remote, node.node
        )),
        OverlayProof::Failed(_) | OverlayProof::Outdated | OverlayProof::Unresolved | OverlayProof::NoAnswer(_) => Consent::Refuse(overlay_refusal(node, proof)),
    }
}

/// `ragon node use <overlay name> [--yes]`: adopts a node peer NetBird lists, by explicit choice.
async fn use_overlay(path: &Path, name: &str, yes: bool) -> i32 {
    let Some(wanted) = locator::node_peer(name) else { return 2 };
    let Some(status) = crate::destination::netbird_status() else {
        eprintln!("{name}: NetBird's client did not answer (netbird status), so its peer list cannot be read.");
        return 1;
    };
    if !locator::management_connected(&status) {
        eprintln!("{name}: NetBird's client is not connected to its management. Check netbird status, or netbird up.");
        return 1;
    }
    let remembered = locator::remembered_at(path);
    let candidate = peers_on_network(remembered.as_ref(), &status)
        .and_then(|peers| adoption(&wanted, &peers, remembered.as_ref()));
    let mut node = match candidate {
        Ok(node) => node,
        Err(message) => {
            eprintln!("{message}");
            return 1;
        }
    };
    let proof = match locator::codex_home() {
        Some(home) => crate::auth::prove_overlay_node(&node.remote, node.model_port, &home, &node.node).await,
        None => crate::auth::OverlayProof::NoPin,
    };
    let replaces = remembered.as_ref().filter(|held| !held.node.is_empty() && held.node != node.node);
    match consent(&node, &proof, replaces, yes, std::io::stdin().is_terminal()) {
        Consent::Go(line) => println!("{line}"),
        Consent::Refuse(message) => {
            eprintln!("{message}");
            return 1;
        }
        Consent::Ask(question) => {
            print!("{question}\nUse it? [y/N] ");
            let _ = std::io::stdout().flush();
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes") {
                println!("Not used.");
                return 1;
            }
        }
    }
    node.last_seen = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    if let Err(error) = write_node_file(path, &node) {
        eprintln!("Could not write {}: {error}", path.display());
        return 1;
    }
    println!(
        "Using node {} over the overlay at {}; remembered in {}.",
        label(&node),
        node.via_overlay().model_url(),
        path.display()
    );
    0
}

/// `ragon node peers`: each node peer NetBird lists, and whether it is the remembered node's.
pub fn peers_lines(peers: &[Node], remembered: Option<&Node>) -> Vec<String> {
    if peers.is_empty() {
        return vec!["NetBird lists no Ragon node peer (or NetBird is not connected).".to_string()];
    }
    let mut lines = vec!["Node peers NetBird lists (a peer chooses its own name; none is used by itself):".to_string()];
    for peer in peers {
        let twins = peers.iter().filter(|other| other.node == peer.node).count();
        let mark = if remembered.is_some_and(|node| node.remote == peer.remote) { "*" } else { " " };
        let warning = if twins > 1 { "  (several peers claim this node id: none can be used)" } else { "" };
        lines.push(format!("{mark} {}  node {}{warning}", peer.remote, peer.node));
    }
    lines.push("To use one: ragon node use <name>".to_string());
    lines
}

/// `ragon node peers --json`, for the desktop app: `name` is what it shows and passes to
/// `ragon node use <name> --yes`; `unique` is false where another peer claims the same id (such a
/// peer cannot be used); `remembered` marks the name node.json holds.
pub fn peers_json(peers: &[Node], remembered: Option<&Node>) -> serde_json::Value {
    serde_json::Value::Array(
        peers
            .iter()
            .map(|peer| {
                serde_json::json!({
                    "name": peer.remote,
                    "node": peer.node,
                    "unique": peers.iter().filter(|other| other.node == peer.node).count() == 1,
                    "warning": OVERLAY_SQUAT_WARNING,
                    "remembered": remembered.is_some_and(|node| node.remote == peer.remote),
                })
            })
            .collect(),
    )
}

async fn served(host: &str) -> Option<crate::ServedModel> {
    model_listing(host).await.ok()
}

/// [`served`], with the reason when there is none.
async fn model_listing(host: &str) -> anyhow::Result<crate::ServedModel> {
    let home = locator::codex_home().context("missing client home")?;
    let route = crate::destination::require_direct(host, &home)?;
    let client = route.apply(crate::proxy::direct_client_builder(Duration::from_secs(2))).build()?;
    Ok(crate::served_listing(&client, host, crate::configured_context_window()).await?.0)
}

/// ADV-N4: what `ragon node use` prints before the session when the node advertises `advisor=1`.
fn advisor_warning(node: &Node, advisor: bool) -> Option<String> {
    advisor.then(|| ragon_advise::resolve::forced_use_warning(label(node)))
}

/// Refuse or prove a typed VPN address before the first probe or discovery fallback.
fn pick_destination(path: &Path, name: &str) -> anyhow::Result<(Node, bool)> {
    pick_destination_with(path, name, &MdnsBrowser)
}

/// [`pick_destination`] with the browse given, so a test answers from a list.
fn pick_destination_with(path: &Path, name: &str, browser: &dyn Browser) -> anyhow::Result<(Node, bool)> {
    if let Ok(typed) = pick(&[], name) {
        let home = path.parent().context("missing client home")?;
        if matches!(crate::destination::inspect(&typed.model_url(), home)?, crate::destination::Destination::Overlay(_)) {
            return Ok((
                match locator::remembered_at(path).filter(|n| n.address.eq_ignore_ascii_case(&typed.address)) {
                    Some(node) => Node { model_port: typed.model_port, ..node },
                    None => typed,
                },
                false,
            ));
        }
    }
    let adverts = browser.browse(Some(&named(name)));
    let named = the_one(&adverts, name).ok().flatten();
    let advisor = named.is_some_and(|advert| advert.advisor && advert.follows.is_none());
    if let Some(node) = named
        && let Ok(Some(primary)) = led(&adverts, node)
    {
        eprintln!("{}", moved_note(label(&node.node), &primary));
    }
    pick(&adverts, name)
        .map(|node| (node, advisor))
        .map_err(|message| anyhow::anyhow!(with_hint(message, wifi_hint(adverts.is_empty()))))
}

/// The node `name` names among those that answered; or, when none does and `name` is an address
/// (`host` or `host:port`), a node at that address with nothing else known about it, so that a
/// network without multicast still works. A node of a cluster stands for the cluster's primary.
pub fn pick(adverts: &[Advert], name: &str) -> Result<Node, String> {
    if let Some(advert) = the_one(adverts, name)? {
        return match arrive(adverts, advert.clone(), true, None) {
            Resolution::Found { advert, .. } => Ok(advert.node),
            Resolution::Refused(message) | Resolution::Down(Down { text: message, .. }) => Err(message),
            _ => Ok(advert.node.clone()),
        };
    }
    let name = name.trim().trim_end_matches('/');
    let scheme = name.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    if scheme.as_deref().is_some_and(|scheme| scheme != "http") {
        return Err(format!("{name}: a node's model port speaks http. Name it by its address: ragon node use <address>"));
    }
    let name = name.split_once("://").map_or(name, |(_, rest)| rest);
    let not_an_address = || format!("{name}: not a node name or an address{}", listing(&primaries(adverts), None));
    let (address, port) = if let Some(bracketed) = name.strip_prefix('[') {
        // `[v6]` or `[v6]:port`, as in a URL.
        let (host, after) = bracketed.split_once(']').ok_or_else(not_an_address)?;
        match after.strip_prefix(':') {
            Some(port) => (host, port.parse::<u16>().map_err(|_| not_an_address())?),
            None if after.is_empty() => (host, locator::DEFAULT_MODEL_PORT),
            None => return Err(not_an_address()),
        }
    } else {
        match name.rsplit_once(':') {
            // `host:port`, but not a bare IPv6 address, whose colons are not a port separator.
            Some((host, port)) if !host.contains(':') => (host, port.parse::<u16>().map_err(|_| not_an_address())?),
            _ => (name, locator::DEFAULT_MODEL_PORT),
        }
    };
    let looks_like_address = address.parse::<IpAddr>().is_ok() || address.contains('.');
    if address.is_empty() || !looks_like_address {
        return Err(format!(
            "No node named {name} on this network.{}\nAn address works without discovery: ragon node use <address>",
            listing(&primaries(adverts), None)
        ));
    }
    Ok(Node { address: address.to_string(), model_port: port, ..Node::default() })
}

fn forget(path: &Path) -> Vec<String> {
    let result = crate::destination::update_record(path, |record| {
        if record.get("address").is_none() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        if record.get("netbird_network").is_some() {
            record.as_object_mut().expect("node record").retain(|k, _| matches!(k.as_str(), "netbird_network" | "netbird_domain"));
        } else {
            *record = serde_json::Value::Null;
        }
        Ok(())
    });
    match result {
        Ok(()) => vec!["Forgotten. The next start looks for a node on the network again.".to_string()],
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => vec!["No node was remembered.".to_string()],
        Err(error) => vec![format!("Could not remove {}: {error}", path.display())],
    }
}

/// Whether `node` is the one `used` stands for: the same id, or for a node remembered without one
/// the same address.
fn is_used(used: &Node, node: &Node) -> bool {
    (!used.node.is_empty() && used.node == node.node) || (used.node.is_empty() && used.address == node.address)
}

/// The remembered node, when it is the one this machine uses: no host is configured and it does not
/// work with its own model server.
fn used_here(inputs: &Inputs) -> Option<&Node> {
    inputs.remembered.as_ref().filter(|_| inputs.configured.is_none() && !inputs.serves_itself())
}

/// The cluster's name, when it leads to this primary and no other of `adverts`: two clusters may
/// have one name, and a machine of another may be called so.
fn cluster_of<'a>(advert: &'a Advert, adverts: &[Advert]) -> Option<&'a str> {
    (!advert.cluster.is_empty() && matches!(the_one(adverts, &advert.cluster), Ok(Some(found)) if found == advert))
        .then_some(advert.cluster.as_str())
}

/// What `ragon node use` is given to choose `node`: its name, else its id; never its address, which
/// changes (a node is found by name or id at use time). None for a node advertising neither.
fn choice_of(node: &Node) -> Option<&str> {
    [node.name.as_str(), node.node.as_str()].into_iter().find(|text| !text.is_empty())
}

/// `ragon node list --json`, for the desktop app's node page: the primaries
/// `adverts` holds, by their cluster's name where that names one, else by their own, with
/// what each serves and which one this machine uses. No address, URL or configured host is in it,
/// so the page shows and sends names only.
pub fn list_json(inputs: &Inputs, adverts: &[Advert], models: &[Option<crate::ServedModel>], hint: Option<&str>) -> serde_json::Value {
    let this_machine = if inputs.configured.is_some() {
        "configured"
    } else if inputs.is_node {
        "node"
    } else {
        "client"
    };
    let in_use = used_here(inputs);
    let nodes: Vec<serde_json::Value> = adverts
        .iter()
        .enumerate()
        .map(|(index, advert)| {
            let node = &advert.node;
            let model = models.get(index).and_then(Option::as_ref);
            let cluster = cluster_of(advert, adverts);
            serde_json::json!({
                "name": cluster.unwrap_or(&node.name),
                "id": node.node,
                "choice": cluster.or_else(|| choice_of(node)),
                "inUse": in_use.is_some_and(|used| is_used(used, node)),
                "model": model.map(|model| model.id.clone()),
                "contextTokens": model.map(|model| model.max_model_len),
                "state": advert.state,
                "version": node.version,
                "coding": advert.main,
                // What `ragon node request` offers: a primary with accounts, never a box that works alone.
                "takesNodes": advert.auth_primary,
            })
        })
        .collect();
    let away = in_use.filter(|used| !adverts.iter().any(|advert| is_used(used, &advert.node)));
    serde_json::json!({
        "thisMachine": this_machine,
        "nodes": nodes,
        "rememberedAway": away.map(|used| serde_json::json!({ "name": used.name, "id": used.node })),
        "hint": hint,
    })
}

/// The lines `ragon node list` prints: the primaries `adverts` holds, with what each
/// serves, which one this machine uses, and the URL to paste into another tool.
pub fn list_lines(inputs: &Inputs, adverts: &[Advert], models: &[Option<crate::ServedModel>]) -> Vec<String> {
    list_lines_at(inputs, adverts, models, &[])
}

/// [`list_lines`], with the door of each primary that was asked there ([`listed`]).
fn list_lines_at(inputs: &Inputs, adverts: &[Advert], models: &[Option<crate::ServedModel>], doors: &[Option<String>]) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(host) = &inputs.configured {
        lines.push(format!("This machine is configured to use {host} (DREAMFERENCE_VLLM_HOST or vllm_host)."));
    } else if inputs.primary.is_some() {
        lines.push("This machine is a node of a cluster: ragon uses the cluster's primary.".to_string());
    } else if inputs.is_node {
        lines.push(format!("This machine is a node: ragon uses its own model server, {}.", crate::DEFAULT_VLLM_HOST));
    }
    let in_use = used_here(inputs);
    if adverts.is_empty() {
        lines.push("No Ragon node answered on this network.".to_string());
    }
    for (index, advert) in adverts.iter().enumerate() {
        let node = &advert.node;
        let serving = match models.get(index).and_then(Option::as_ref) {
            Some(model) => format!("{} ({} tokens)", model.id, model.max_model_len),
            None if advert.state.is_empty() => "not answering".to_string(),
            None => advert.state.clone(),
        };
        let used = in_use.is_some_and(|used| is_used(used, node));
        lines.push(format!(
            "{}{}  {}/v1  {}  Ragon {}{}",
            if used { "* " } else { "  " },
            title(advert),
            doors.get(index).cloned().flatten().unwrap_or_else(|| node.model_url()),
            serving,
            if node.version.is_empty() { "?" } else { &node.version },
            if advert.main { "" } else { "  (not a coding model)" },
        ));
        if !node.remote.is_empty() {
            lines.push(format!("      off the LAN: {} (remote access)", node.remote));
        }
    }
    if let Some(used) = in_use {
        let seen = adverts.iter().any(|advert| is_used(used, &advert.node));
        if !seen && inputs.overlay && used.overlay_name_is_its_own() {
            lines.push(format!("* {}  {}/v1  over the overlay (remote access)", label(used), used.via_overlay().model_url()));
        } else if !seen && used.address.is_empty() {
            lines.push(format!("* {}  did not answer this browse", label(used)));
        } else if !seen {
            lines.push(format!(
                "* {}  {}/v1  remembered, did not answer this browse",
                label(used),
                used.model_url()
            ));
        }
    } else if inputs.configured.is_none() && !inputs.is_node && !adverts.is_empty() {
        lines.push("None is remembered yet: the next `ragon` uses the one it finds, or the least loaded of several.".to_string());
    }
    lines
}

// -- the browse -------------------------------------------------------------------------------------

/// Browses with the pure-Rust `mdns-sd` crate: one code path on Linux, macOS and Windows.
pub struct MdnsBrowser;

impl Browser for MdnsBrowser {
    fn browse(&self, wanted: Option<&Node>) -> Vec<Advert> {
        self.browse_inner(wanted, None)
    }
}

impl MdnsBrowser {
    /// Collect every web endpoint claiming this ID through the targeted browse deadline.
    /// A DNS-SD answer alone cannot shorten the search for an authenticated primary.
    pub(crate) fn primary_web_candidates(&self, node_id: &str) -> Vec<Advert> {
        self.browse_inner(None, Some(node_id))
    }

    fn browse_inner(&self, wanted: Option<&Node>, primary_id: Option<&str>) -> Vec<Advert> {
        let Ok(daemon) = mdns_sd::ServiceDaemon::new() else {
            return Vec::new();
        };
        let Ok(events) = daemon.browse(locator::SERVICE_TYPE) else {
            let _ = daemon.shutdown();
            return Vec::new();
        };
        let timeout = if primary_id.is_some() { WANTED_TIMEOUT } else { browse_timeout(wanted) };
        let deadline = Instant::now() + timeout;
        let mut settle: Option<Instant> = None;
        let mut found: Vec<Advert> = Vec::new();
        loop {
            let limit = settle.map_or(deadline, |settle| settle.min(deadline));
            let now = Instant::now();
            if now >= limit {
                break;
            }
            let slice = (limit - now).min(Duration::from_millis(10));
            let waited = Instant::now();
            let Ok(event) = events.recv_timeout(slice) else {
                std::thread::sleep(slice.saturating_sub(waited.elapsed()));
                continue;
            };
            match event {
                mdns_sd::ServiceEvent::ServiceResolved(service) => {
                    let addresses: Vec<IpAddr> = service.addresses.iter().map(mdns_sd::ScopedIp::to_ip_addr).collect();
                    let records: Vec<(String, String)> = service
                        .txt_properties
                        .iter()
                        .map(|property| (property.key().to_string(), property.val_str().to_string()))
                        .collect();
                    let Some(mut advert) = advert_from(&service.fullname, service.port, &addresses, &records) else {
                        continue;
                    };
                    advert.dns_host = service.host;
                    if let Some(id) = primary_id {
                        if advert.node.node == id && advert.node.web_port.is_some() {
                            merge(&mut found, advert, true);
                        }
                        continue;
                    }
                    merge(&mut found, advert, false);
                    match after_answer(wanted, &found) {
                        Listen::Stop => break,
                        Listen::Settle => {
                            settle.get_or_insert(Instant::now() + SETTLE);
                        }
                        Listen::Deadline => {}
                    }
                }
                _ => {}
            }
        }
        let _ = daemon.stop_browse(locator::SERVICE_TYPE);
        let _ = daemon.shutdown();
        found.sort_by_cached_key(title);
        found
    }
}

fn advertised_display_name(
    service: &mdns_sd::TxtProperties,
    node_id: &str,
) -> Option<String> {
    if service.get_property_val_str("node") != Some(node_id) {
        return None;
    }
    service
        .get_property_val_str(locator::DISPLAY_NAME_RECORD)
        .and_then(locator::clean_display_node_name)
}

/// Browses up to two seconds for the pinned node's explicit display-name TXT record.
pub fn browse_name_by_id(node_id: &str, timeout: Duration) -> Option<String> {
    if node_id.trim().is_empty() {
        return None;
    }
    let daemon = mdns_sd::ServiceDaemon::new().ok()?;
    let events = match daemon.browse(locator::SERVICE_TYPE) {
        Ok(events) => events,
        Err(_) => {
            let _ = daemon.shutdown();
            return None;
        }
    };
    let deadline = Instant::now() + timeout.min(BROWSE_TIMEOUT);
    let mut matched: Option<String> = None;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let slice = (deadline - now).min(Duration::from_millis(10));
        let waited = Instant::now();
        let Ok(event) = events.recv_timeout(slice) else {
            std::thread::sleep(slice.saturating_sub(waited.elapsed()));
            continue;
        };
        if let mdns_sd::ServiceEvent::ServiceResolved(service) = event
            && let Some(name) = advertised_display_name(service.get_properties(), node_id)
        {
            matched = Some(name);
            break;
        }
    }
    let _ = daemon.stop_browse(locator::SERVICE_TYPE);
    let _ = daemon.shutdown();
    matched
}

/// The `role` value that is no reason to leave a machine out; a primary sends no `role` at all.
const ROLE_PRIMARY: &str = "primary";

/// The `role` of a machine that follows a primary.
const ROLE_NODE: &str = "node";

/// A cluster's name as an advert gives it: the first part of a host name, as `ClusterName.LABEL`
/// (dreamference/node/cluster_name.py) has it. Anything else on the network's word is no name.
fn clean_cluster(raw: &str) -> Option<String> {
    let name = raw.to_ascii_lowercase();
    let usable = (1..=63).contains(&name.len())
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    usable.then_some(name)
}

/// Builds an advert from what a browse resolved. `None` when no usable address came with it.
pub fn advert_from(fullname: &str, port: u16, addresses: &[IpAddr], records: &[(String, String)]) -> Option<Advert> {
    let record = |key: &str| records.iter().find(|(name, _)| name == key).map(|(_, value)| value.as_str());
    let port_record = |key: &str| record(key).and_then(|value| value.parse::<u16>().ok()).filter(|port| *port != 0);
    let name = fullname
        .strip_suffix(locator::SERVICE_TYPE)
        .map(|name| name.trim_end_matches('.'))
        .unwrap_or(fullname);
    let usable = usable_addresses(addresses);
    let mut node = Node {
        node: record("node").unwrap_or_default().to_string(),
        name: name.to_string(),
        address: usable.first()?.to_string(),
        model_port: port,
        web_port: port_record("web"),
        search_port: port_record("search"),
        version: record("version").unwrap_or_default().to_string(),
        last_seen: String::new(),
        remote_management: String::new(),
        remote: record("remote").unwrap_or_default().to_ascii_lowercase(),
    };
    // An overlay name that is not the node's own (`ragon-<its id>.`) is not kept.
    if !node.overlay_name_is_its_own() {
        node.remote.clear();
    }
    Some(Advert {
        dns_host: String::new(),
        addresses: usable.iter().map(IpAddr::to_string).collect(),
        node,
        // An advert without the record predates nothing: it is treated as the first contract.
        proto: record("proto").and_then(|value| value.parse().ok()).unwrap_or(1),
        state: record("state").unwrap_or_default().to_string(),
        main: record("main").is_some_and(|value| value != "0"),
        advisor: record("advisor").is_some_and(|value| value != "0"),
        cluster: record("cluster").and_then(clean_cluster).unwrap_or_default(),
        behind: record("role").is_some_and(|role| role != ROLE_PRIMARY),
        auth_primary: record("auth") == Some(ROLE_PRIMARY),
        follows: (record("role") == Some(ROLE_NODE)).then(|| record("primary").unwrap_or_default().to_string()),
    })
}

/// Connect to the resolved address, never the `.local` name. IPv4 first; then an IPv6 address
/// that needs no scope. Two kinds are dropped: a link-local IPv6 address, usable only with a
/// scope id that a URL cannot carry here; and loopback, which can never be the node a browsing
/// machine is looking for, because a node does not browse (the live browse, run on
/// the node itself, was answered on loopback and on each Docker bridge in turn).
pub fn best_address(addresses: &[IpAddr]) -> Option<IpAddr> {
    usable_addresses(addresses).first().copied()
}

/// The addresses a client can connect to, best first, without duplicates.
pub fn usable_addresses(addresses: &[IpAddr]) -> Vec<IpAddr> {
    let rank = |address: &IpAddr| match address {
        IpAddr::V4(v4) if v4.is_loopback() => None,
        IpAddr::V4(v4) if v4.is_link_local() => Some(1),
        IpAddr::V4(_) => Some(0),
        IpAddr::V6(v6) if v6.is_loopback() => None,
        IpAddr::V6(v6) if (v6.segments()[0] & 0xffc0) == 0xfe80 => None,
        IpAddr::V6(_) => Some(3),
    };
    let mut usable: Vec<(u8, IpAddr)> = addresses.iter().filter_map(|address| Some((rank(address)?, *address))).collect();
    usable.sort();
    usable.dedup();
    usable.into_iter().map(|(_, address)| address).collect()
}

/// Adds a node to those found, or adds the addresses of this answer to one already there: answers
/// arrive per interface and per address family, and one node must be one row, at its best address.
/// One node is one instance name (its host name, on every interface) with one id: another name
/// claiming the same id stays a row of its own, so that [`resolve`] sees two claimants.
fn merge(found: &mut Vec<Advert>, advert: Advert, preserve_web_endpoints: bool) {
    let same = |other: &Advert| {
        other.node.name == advert.node.name
            && other.node.node == advert.node.node
            && (!preserve_web_endpoints
                || (other.dns_host.eq_ignore_ascii_case(&advert.dns_host) && other.node.web_port == advert.node.web_port))
    };
    match found.iter_mut().find(|other| same(other)) {
        None => found.push(advert),
        Some(existing) => {
            let all: Vec<IpAddr> = existing
                .addresses
                .iter()
                .chain(advert.addresses.iter())
                .filter_map(|address| address.parse().ok())
                .collect();
            let usable = usable_addresses(&all);
            let address = usable.first().map(IpAddr::to_string).unwrap_or_else(|| existing.node.address.clone());
            *existing = Advert {
                addresses: usable.iter().map(IpAddr::to_string).collect(),
                node: Node { address, ..advert.node },
                ..advert
            };
        }
    }
}

/// `$CODEX_HOME/node.json`, for callers outside this module.
pub fn node_file() -> Option<PathBuf> {
    locator::node_file()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn only_the_node_id_means_this_machines_own_port() {
        assert!(on_own_port(&Inputs { is_node: true, ..Inputs::default() }));
        assert!(on_own_port(&Inputs { is_node: true, configured: Some(" ".into()), ..Inputs::default() }));
        // A configured host is waited for as long as it takes, even one on loopback.
        assert!(!on_own_port(&Inputs { is_node: true, configured: Some(crate::DEFAULT_VLLM_HOST.into()), ..Inputs::default() }));
        assert!(!on_own_port(&Inputs::default()));
    }

    /// A loopback address nothing listens on, for as long as the test runs.
    fn nothing_listens() -> String {
        format!("http://127.0.0.1:{}", free_port())
    }

    #[test]
    async fn a_node_id_with_nothing_on_the_port_stops_with_what_to_do() {
        let host = nothing_listens();
        let started = Instant::now();
        let error = wait_for_own_port(&host, Duration::from_secs(1)).await.unwrap_err().to_string();
        assert!(started.elapsed() < Duration::from_secs(10), "the wait is bounded");
        assert_eq!(error, no_own_server_message(&host));
        for remedy in ["ragon-admin server start", "~/.config/dreamference/node-id", "ragon node use <address>"] {
            assert!(error.contains(remedy), "{remedy} missing from: {error}");
        }
    }

    #[test]
    fn the_message_for_the_default_host_names_no_address() {
        let message = no_own_server_message(crate::DEFAULT_VLLM_HOST);
        assert!(message.contains("no model server answers at http://localhost:"), "{message}");
        assert!(!message.split(|c: char| !(c.is_ascii_digit() || c == '.')).any(|word| word.matches('.').count() == 3));
    }

    /// A port that accepts and never answers, as a gate can while its engine loads: not a machine
    /// that serves nothing, so the wait is left to `wait_for_model`.
    #[test]
    async fn a_listener_that_does_not_answer_yet_is_not_a_missing_server() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        wait_for_own_port(&host, Duration::ZERO).await.unwrap();
    }

    #[test]
    async fn a_server_that_comes_up_during_the_wait_ends_it() {
        // Held from the start and listening only later: no test beside this one can get the port.
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let address = socket.local_addr().unwrap();
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            socket.listen(16).unwrap()
        });
        wait_for_own_port(&format!("http://{address}"), Duration::from_secs(20)).await.unwrap();
        drop(late.await.unwrap());
    }

    /// A browser that answers from a list and records what it was asked for.
    struct Fixed {
        adverts: Vec<Advert>,
        asked: RefCell<Vec<Option<String>>>,
        asked_names: RefCell<Vec<Option<String>>>,
    }

    impl Fixed {
        fn new(adverts: Vec<Advert>) -> Fixed {
            Fixed { adverts, asked: RefCell::new(Vec::new()), asked_names: RefCell::new(Vec::new()) }
        }
    }

    impl Browser for Fixed {
        fn browse(&self, wanted: Option<&Node>) -> Vec<Advert> {
            self.asked.borrow_mut().push(wanted.map(|node| node.node.clone()));
            self.asked_names.borrow_mut().push(wanted.map(|node| node.name.clone()));
            self.adverts.clone()
        }
    }

    fn advert(name: &str, id: &str, address: &str) -> Advert {
        Advert {
            dns_host: String::new(),
            addresses: vec![address.to_string()],
            node: Node {
                node: id.to_string(),
                name: name.to_string(),
                address: address.to_string(),
                model_port: 8000,
                web_port: Some(3000),
                search_port: Some(8888),
                version: "0.9.0".to_string(),
                last_seen: String::new(),
                remote_management: String::new(),
                remote: String::new(),
            },
            proto: 1,
            state: "ready".to_string(),
            main: true,
            advisor: false,
            cluster: String::new(),
            behind: false,
            auth_primary: false,
            follows: None,
        }
    }

    fn spark1() -> Advert {
        advert("spark-1", "11111111-1111-4111-8111-111111111111", "192.168.50.105")
    }

    fn spark2() -> Advert {
        advert("spark-2", "22222222-2222-4222-8222-222222222222", "192.168.50.106")
    }

    #[test]
    fn a_native_nodes_release_is_read_from_its_advertisement() {
        let mut mac = spark1();
        mac.node.version = "0.9.12".to_string();
        let browser = Fixed::new(vec![mac.clone(), spark2()]);
        // The app on the node itself: loopback, known by this machine's id.
        let own = |id| advertised_by("http://127.0.0.1:8000", id, &browser);
        assert_eq!(own(Some("11111111-1111-4111-8111-111111111111\n")).as_deref(), Some("0.9.12"));
        assert_eq!(browser.asked.borrow().last(), Some(&Some(spark1().node.node)));
        assert_eq!(own(Some("33333333-cccc")), None);
        // A client, by the node's address or name.
        assert_eq!(advertised_by("http://192.168.50.105:8000", None, &browser).as_deref(), Some("0.9.12"));
        assert_eq!(advertised_by("http://spark-1.local:8000", None, &browser).as_deref(), Some("0.9.12"));
        // Another port is another server, and two nodes that fit are no answer.
        assert_eq!(advertised_by("http://127.0.0.1:8001", Some("11111111-1111-4111-8111-111111111111"), &browser), None);
        let twice = Fixed::new(vec![mac.clone(), mac]);
        assert_eq!(advertised_by("http://192.168.50.105:8000", None, &twice), None);
        // Loopback on a machine that is no node (a tunnel) names nobody: nothing is browsed.
        let quiet = Fixed::new(vec![spark1()]);
        assert_eq!(advertised_by("http://localhost:8000", None, &quiet), None);
        assert!(quiet.asked.borrow().is_empty());
    }

    #[test]
    fn another_nodes_answer_does_not_cut_the_browse_for_the_remembered_one_short() {
        let remembered = spark1().node;
        // Only the other node so far: keep listening until the deadline, not just SETTLE more.
        assert_eq!(after_answer(Some(&remembered), &[spark2()]), Listen::Deadline);
        // The remembered node where it is remembered: done.
        assert_eq!(after_answer(Some(&remembered), &[spark2(), spark1()]), Listen::Stop);
        // The remembered node at another address: settle, in case it answers where it was.
        let moved = advert("spark-1", "11111111-1111-4111-8111-111111111111", "192.168.50.120");
        assert_eq!(after_answer(Some(&remembered), &[moved]), Listen::Settle);
        // Nothing wanted: the first answer settles.
        assert_eq!(after_answer(None, &[spark2()]), Listen::Settle);
        assert_eq!(after_answer(Some(&named(" ")), &[spark2()]), Listen::Settle);
        // A node wanted by name (RAGON_NODE, `ragon node use`): listen until it answers.
        assert_eq!(after_answer(Some(&named("spark-1")), &[spark2()]), Listen::Deadline);
        assert_eq!(after_answer(Some(&named("spark-1.local")), &[spark2(), spark1()]), Listen::Stop);
        assert_eq!(after_answer(Some(&named("192.168.50.105")), &[spark1()]), Listen::Stop);
    }

    fn stopped(advert: Advert) -> Advert {
        Advert { state: "stopped".into(), ..advert }
    }

    #[test]
    fn a_browse_for_one_node_waits_one_query_longer() {
        assert_eq!(browse_timeout(None), BROWSE_TIMEOUT);
        assert_eq!(browse_timeout(Some(&named(" "))), BROWSE_TIMEOUT);
        assert_eq!(browse_timeout(Some(&spark1().node)), WANTED_TIMEOUT);
        assert_eq!(browse_timeout(Some(&named("spark-1"))), WANTED_TIMEOUT);
        assert!(WANTED_TIMEOUT > Duration::from_secs(3));
    }

    #[test]
    fn a_stopped_node_does_not_cut_a_browse_for_any_node_short() {
        assert_eq!(after_answer(None, &[stopped(spark2())]), Listen::Deadline);
        assert_eq!(after_answer(None, &[Advert { main: false, ..spark2() }]), Listen::Deadline);
        assert_eq!(after_answer(None, &[stopped(spark2()), spark1()]), Listen::Settle);
        assert_eq!(after_answer(None, &[Advert { state: "loading".into(), ..spark1() }]), Listen::Settle);
    }

    #[test]
    fn of_two_coding_nodes_the_one_whose_model_server_is_up_is_used() {
        // The owner's second node stays advertised with its model server stopped: a client that
        // remembers no node uses the other, and remembers it.
        let browser = Fixed::new(vec![spark1(), stopped(spark2())]);
        assert!(matches!(
            resolve(&Inputs::default(), &browser),
            Resolution::Found { advert, remember: true, note: Some(_) } if advert == spark1()
        ));
        let loading = Advert { state: "loading".into(), ..spark1() };
        let browser = Fixed::new(vec![loading.clone(), stopped(spark2())]);
        assert!(matches!(resolve(&Inputs::default(), &browser), Resolution::Found { advert, .. } if advert == loading));
        // Both stopped, or both up: still a question.
        let browser = Fixed::new(vec![stopped(spark1()), stopped(spark2())]);
        assert!(matches!(resolve(&Inputs::default(), &browser), Resolution::Choose { gone: None, .. }));
    }

    #[test]
    fn adv_n4_use_on_an_advisor_node_warns_before_the_session_and_another_node_does_not() {
        let dir = std::env::temp_dir().join(format!("ragon-adv-n4-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("node.json");
        let advisor = Advert { advisor: true, main: false, ..spark2() };
        let browser = Fixed::new(vec![spark1(), advisor]);
        let (node, is_advisor) = pick_destination_with(&path, "spark-2", &browser).unwrap();
        assert!(is_advisor);
        let warning = advisor_warning(&node, is_advisor).expect("a warning for the advisor node");
        assert!(warning.contains("spark-2") && warning.contains("advisor node"), "{warning}");
        let (node, is_advisor) = pick_destination_with(&path, "spark-1", &browser).unwrap();
        assert!(!is_advisor);
        assert_eq!(advisor_warning(&node, is_advisor), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_node_found_alone_is_used_but_not_remembered() {
        let browser = Fixed::new(vec![stopped(spark2())]);
        assert!(matches!(
            resolve(&Inputs::default(), &browser),
            Resolution::Found { remember: false, note: None, .. }
        ));
    }

    #[test]
    fn only_stopped_nodes_answering_send_the_remembered_one_to_its_last_address() {
        // The remembered node did not answer and the only other node's model server is stopped:
        // nothing to choose between, so the last address is tried, as when nothing answers.
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let browser = Fixed::new(vec![stopped(spark2())]);
        let Resolution::LastAddress { node, note } = resolve(&inputs, &browser) else { panic!("not the last address") };
        assert_eq!(node, spark1().node);
        assert!(note.is_some_and(|note| note.contains("did not answer a browse")));
        // Another node that serves is still a question, never a silent switch.
        let browser = Fixed::new(vec![stopped(spark2()), advert("spark-3", "33333333-3333-4333-8333-333333333333", "192.168.50.107")]);
        assert!(matches!(resolve(&inputs, &browser), Resolution::Choose { gone: Some(_), .. }));
    }

    #[test]
    fn the_advisor_record_is_read_from_the_advertisement() {
        let ip: IpAddr = "192.168.1.9".parse().unwrap();
        let from = |records: &[(&str, &str)]| {
            let records: Vec<(String, String)> = records.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            advert_from("adv._ragon._tcp.local.", 8000, &[ip], &records).unwrap()
        };
        assert!(from(&[("advisor", "1"), ("main", "0")]).advisor);
        assert!(!from(&[("advisor", "0")]).advisor);
        assert!(!from(&[("main", "1")]).advisor);
    }

    #[test]
    fn a_pinned_node_is_browsed_for_by_its_name() {
        let browser = Fixed::new(vec![spark2(), spark1()]);
        let inputs = Inputs { pinned: Some("spark-1".into()), ..Inputs::default() };
        assert!(matches!(resolve(&inputs, &browser), Resolution::Found { remember: false, .. }));
        assert_eq!(*browser.asked_names.borrow(), vec![Some("spark-1".to_string())]);
    }

    #[test]
    fn a_configured_host_wins_and_nothing_is_browsed() {
        let browser = Fixed::new(vec![spark1()]);
        let inputs = Inputs { configured: Some("http://10.0.0.1:8000".into()), is_node: true, remembered: Some(spark2().node), pinned: Some("spark-1".into()), overlay: false, ..Inputs::default() };
        assert_eq!(resolve(&inputs, &browser), Resolution::Host("http://10.0.0.1:8000".into()));
        assert!(browser.asked.borrow().is_empty());
    }

    #[test]
    fn a_blank_host_or_pin_is_no_setting() {
        let browser = Fixed::new(vec![spark1()]);
        let inputs = Inputs { configured: Some(" ".into()), pinned: Some(" \n".into()), is_node: true, ..Inputs::default() };
        assert_eq!(resolve(&inputs, &browser), Resolution::Host(crate::DEFAULT_VLLM_HOST.to_string()));
        assert!(browser.asked.borrow().is_empty());
    }

    #[test]
    fn the_one_coding_node_beside_a_speech_node_is_used_even_while_stopped() {
        let speech = Advert { main: false, ..spark2() };
        let browser = Fixed::new(vec![speech, stopped(spark1())]);
        match resolve(&Inputs::default(), &browser) {
            Resolution::Found { advert, remember, .. } => {
                assert_eq!(advert.node.node, spark1().node.node);
                assert!(!remember);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_node_uses_loopback_and_never_browses() {
        let browser = Fixed::new(vec![spark2()]);
        let inputs = Inputs { is_node: true, remembered: Some(spark2().node), ..Inputs::default() };
        assert_eq!(resolve(&inputs, &browser), Resolution::Host(crate::DEFAULT_VLLM_HOST.into()));
        assert!(browser.asked.borrow().is_empty());
    }

    #[test]
    fn a_pinned_node_is_used_for_one_command_and_not_remembered() {
        let browser = Fixed::new(vec![spark1(), spark2()]);
        let inputs = Inputs { pinned: Some("SPARK-2".into()), is_node: true, ..Inputs::default() };
        assert_eq!(resolve(&inputs, &browser), Resolution::Found { advert: spark2(), remember: false, note: None });
        let missing = Inputs { pinned: Some("spark-9".into()), ..Inputs::default() };
        let Resolution::Refused(message) = resolve(&missing, &browser) else { panic!("not refused") };
        assert!(message.contains("RAGON_NODE=spark-9: no such node") && message.contains("spark-1"), "{message}");
    }

    #[test]
    fn the_remembered_node_is_found_again_by_id_at_a_new_address() {
        let moved = advert("spark-1", "11111111-1111-4111-8111-111111111111", "192.168.50.200");
        let browser = Fixed::new(vec![moved.clone()]);
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        assert_eq!(
            resolve(&inputs, &browser),
            Resolution::Found { advert: moved, remember: true, note: Some("Node spark-1 is now at 192.168.50.200.".into()) }
        );
        // The browse was told which id to stop at.
        assert_eq!(*browser.asked.borrow(), vec![Some("11111111-1111-4111-8111-111111111111".to_string())]);
        // At the same address nothing is said.
        let same = Fixed::new(vec![spark1()]);
        assert_eq!(resolve(&inputs, &same), Resolution::Found { advert: spark1(), remember: true, note: None });
    }

    #[test]
    fn a_second_advert_claiming_the_remembered_id_is_never_followed_silently() {
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let impostor = advert("spark-1", "11111111-1111-4111-8111-111111111111", "192.168.50.66");
        // The real node still answers where it was remembered: that one is used, whatever order
        // the browse returned them in.
        assert_eq!(
            resolve(&inputs, &Fixed::new(vec![impostor.clone(), spark1()])),
            Resolution::Found { advert: spark1(), remember: true, note: None }
        );
        // Two claimants and neither at the remembered address: the user is asked.
        let other = advert("spark-1", "11111111-1111-4111-8111-111111111111", "192.168.50.67");
        assert!(matches!(resolve(&inputs, &Fixed::new(vec![impostor.clone(), other.clone()])), Resolution::Choose { .. }));
        // A node of a cluster is no choice in that question either (FRONTDOOR R11).
        let member = Advert { behind: true, ..advert("spark-2", "22222222-2222-4222-8222-222222222222", "192.168.50.68") };
        match resolve(&inputs, &Fixed::new(vec![impostor.clone(), other.clone(), member.clone()])) {
            Resolution::Choose { adverts, .. } => assert_eq!(adverts.len(), 2),
            other => panic!("{other:?}"),
        }
        // Only nodes answer: no question without a choice, whether two claim the id or none has it.
        let nodes = [impostor, other].map(|advert| Advert { behind: true, ..advert });
        assert!(matches!(resolve(&inputs, &Fixed::new(nodes.to_vec())), Resolution::Refused(_)));
        assert!(matches!(resolve(&inputs, &Fixed::new(vec![member])), Resolution::LastAddress { .. }));
    }

    #[test]
    fn a_node_with_several_addresses_keeps_the_remembered_one() {
        // Seen live: a node with a Wi-Fi address and Docker bridges answered a
        // different address on each start, and each start said it had moved.
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let mut seen = advert("spark-1", "11111111-1111-4111-8111-111111111111", "172.18.0.1");
        seen.addresses = vec!["172.18.0.1".into(), "192.168.50.105".into()];
        assert_eq!(
            resolve(&inputs, &Fixed::new(vec![seen.clone()])),
            Resolution::Found { advert: Advert { node: spark1().node, ..seen.clone() }, remember: true, note: None }
        );
        // It no longer answers there: it has moved, and the line says so.
        seen.addresses = vec!["172.18.0.1".into()];
        assert!(matches!(resolve(&inputs, &Fixed::new(vec![seen])), Resolution::Found { note: Some(note), .. } if note.contains("now at 172.18.0.1")));
    }

    #[test]
    fn the_last_address_is_tried_only_when_the_browse_returns_nothing_at_all() {
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let silent = Fixed::new(Vec::new());
        let Resolution::LastAddress { node, note } = resolve(&inputs, &silent) else { panic!("not the last address") };
        assert_eq!(node, spark1().node);
        assert!(note.is_some_and(|note| note.contains("did not answer a browse") && note.contains("192.168.50.105")));
    }

    #[test]
    fn a_different_node_is_never_adopted_silently() {
        // The remembered node is gone and another answers: a question, not a switch. Prompts and
        // source code go to whichever node is chosen.
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let browser = Fixed::new(vec![spark2()]);
        assert_eq!(
            resolve(&inputs, &browser),
            Resolution::Choose { adverts: vec![spark2()], gone: Some("spark-1".into()) }
        );
    }

    #[test]
    fn a_node_set_by_address_is_used_without_a_browse() {
        let by_hand = Node { address: "10.0.0.7".into(), model_port: 8000, ..Node::default() };
        let browser = Fixed::new(vec![spark1()]);
        let inputs = Inputs { remembered: Some(by_hand.clone()), ..Inputs::default() };
        assert_eq!(resolve(&inputs, &browser), Resolution::LastAddress { node: by_hand, note: None });
        assert!(browser.asked.borrow().is_empty());
    }

    #[test]
    fn one_node_found_is_used_and_remembered_with_one_line() {
        let browser = Fixed::new(vec![spark1()]);
        let Resolution::Found { advert, remember, note } = resolve(&Inputs::default(), &browser) else { panic!("not found") };
        assert_eq!((advert, remember), (spark1(), true));
        assert_eq!(note.as_deref(), Some("Using Ragon node spark-1 at 192.168.50.105 (remembered; `ragon node list` shows every primary)."));
    }

    #[test]
    fn only_the_ends_a_lost_browse_explains_read_the_wifi() {
        let empty = Fixed::new(Vec::new());
        // Nothing answered and nothing is remembered.
        assert!(browse_missed(&resolve(&Inputs::default(), &empty)));
        // The remembered node did not answer: its last address is tried, and the hint is read.
        let remembered = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        assert!(browse_missed(&resolve(&remembered, &empty)));
        // The node named for one command is not among those that answered.
        let pinned = Inputs { pinned: Some("spark-9".into()), ..Inputs::default() };
        assert!(browse_missed(&resolve(&pinned, &Fixed::new(vec![spark1()]))));
        assert!(browse_missed(&resolve(&pinned, &empty)));

        // No browse, or a browse that found the node: nothing is read.
        let configured = Inputs { configured: Some("http://10.0.0.1:8000".into()), ..Inputs::default() };
        assert!(!browse_missed(&resolve(&configured, &empty)));
        let node = Inputs { is_node: true, ..Inputs::default() };
        assert!(!browse_missed(&resolve(&node, &empty)));
        let by_hand = Inputs { remembered: Some(Node { address: "10.0.0.2".into(), ..Node::default() }), ..Inputs::default() };
        assert!(!browse_missed(&resolve(&by_hand, &empty)));
        assert!(!browse_missed(&resolve(&Inputs::default(), &Fixed::new(vec![spark1()]))));
        assert!(!browse_missed(&resolve(&Inputs::default(), &Fixed::new(vec![spark1(), spark2()]))));
        // A node found but refused for its protocol is not a lost browse.
        let newer = Advert { proto: locator::PROTO + 1, ..spark1() };
        assert!(!browse_missed(&resolve(&Inputs::default(), &Fixed::new(vec![newer]))));
    }

    #[test]
    fn the_hint_is_the_last_line_and_nothing_without_one() {
        let hint = locator::wifi_hint_from(&[locator::WifiInterface {
            device: "wlP9s9".into(),
            connection: "TP-Link_DA74".into(),
            setting: "default".into(),
            radio: Some(true),
        }]);
        let message = with_hint(none_found_message(), hint);
        assert!(message.starts_with("No Ragon node found on this network."));
        assert!(message.lines().last().is_some_and(|line| line.starts_with("Hint: Wi-Fi power saving is on for wlP9s9")
            && line.contains("sudo nmcli connection modify TP-Link_DA74 802-11-wireless.powersave 2")
            && line.ends_with("sudo iw dev wlP9s9 set power_save off")));
        assert_eq!(with_hint(none_found_message(), None), none_found_message());
        assert!(!browse_missed(&Resolution::Refused("Node x speaks a newer protocol".into())));
        assert!(browse_missed(&Resolution::Refused(format!("{PIN_ENV}=x: no such node on this network."))));
    }

    #[test]
    fn the_least_loaded_pick_is_the_quickest_to_answer_and_never_a_silent_or_newer_node() {
        let ms = |n| Some(Duration::from_millis(n));
        let adverts = [spark1(), spark2()];
        assert_eq!(pick_least_loaded(&adverts, &[ms(40), ms(12)]), Some(spark2()));
        assert_eq!(pick_least_loaded(&adverts, &[ms(12), ms(40)]), Some(spark1()));
        assert_eq!(pick_least_loaded(&adverts, &[None, ms(900)]), Some(spark2()));
        // A tie goes to the smaller node id, whichever order the browse returned them in.
        assert_eq!(pick_least_loaded(&[spark2(), spark1()], &[ms(20), ms(20)]), Some(spark1()));
        let newer = Advert { proto: locator::PROTO + 1, ..spark1() };
        assert_eq!(pick_least_loaded(&[newer, spark2()], &[ms(1), ms(50)]), Some(spark2()));
        // None answered: no pick, and `resolve_host` asks as before.
        assert_eq!(pick_least_loaded(&adverts, &[None, None]), None);
    }

    #[test]
    fn the_least_loaded_pick_is_not_remembered_and_a_remembered_node_still_wins() {
        // A remembered node found by its id is used and kept, however loaded it is.
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        assert!(matches!(
            resolve(&inputs, &Fixed::new(vec![spark2(), spark1()])),
            Resolution::Found { advert, remember: true, .. } if advert == spark1()
        ));
        // The pick is used for the session only, never remembered, and says so.
        let ms = |n| Some(Duration::from_millis(n));
        let Some(Resolution::Found { advert, remember, note: Some(note) }) = session_pick(&[spark1(), spark2()], &[(ms(30), false), (ms(5), false)]) else {
            panic!("no pick")
        };
        assert_eq!((advert, remember), (spark2(), false));
        assert!(note.contains("spark-2") && note.contains("for this session") && note.contains("ragon node use"));
        assert_eq!(session_pick(&[spark1(), spark2()], &[(None, false), (None, true)]), None);
    }

    #[test]
    async fn a_node_that_refuses_turns_is_not_picked_while_another_takes_them() {
        // tracker #1679: it lists its model all the same, and the first turn ended with a 503.
        let gate = |state: &str| serde_json::json!({ "gate": { "gate": "ragon", "state": state } });
        let (closed, asked) = machine(gate("closed")).await;
        let (open, _) = machine(gate("open")).await;
        let (paused, _) = machine(gate("paused")).await; // a paused run lets the others in
        let (gateless, _) = machine(serde_json::Value::Null).await;
        let at = |advert: Advert, on: &Node| up_and_off(&advert, on).0;
        let picked = |adverts: &[Advert], answers: &[(Option<Duration>, bool)]| match session_pick(adverts, answers) {
            Some(Resolution::Found { advert, .. }) => advert.node.model_port,
            other => panic!("{other:?}"),
        };
        for takes in [&open, &paused, &gateless] {
            // Either of the two may answer first, and either has the smaller id.
            for adverts in [[at(spark1(), &closed), at(spark2(), takes)], [at(spark1(), takes), at(spark2(), &closed)]] {
                let mut answers = answer_times(&adverts).await;
                assert!(answers.iter().all(|(took, _)| took.is_some()), "{answers:?}");
                assert_eq!(picked(&adverts, &answers), takes.model_port);
                // Also when the one that refuses is by far the quickest.
                for (answer, advert) in answers.iter_mut().zip(&adverts) {
                    answer.0 = Some(Duration::from_millis(if advert.node.model_port == closed.model_port { 1 } else { 900 }));
                }
                assert_eq!(picked(&adverts, &answers), takes.model_port);
            }
        }
        assert!(asked.lock().unwrap().iter().any(|path| path == "/ragon-gate"));
        // Every one refuses: one is used all the same, and its refusal names the benchmark.
        let both = [at(spark1(), &closed), at(spark2(), &closed)];
        assert_eq!(picked(&both, &answer_times(&both).await), closed.model_port);
    }

    #[test]
    fn the_sessions_node_reaches_its_commands_and_is_exempt_from_a_proxy() {
        let node = spark2().node;
        let read = |setting: &str| {
            let (key, value) = setting.split_once('=').unwrap();
            let value: toml::Value = toml::from_str(&format!("v = {value}")).unwrap();
            (key.trim_start_matches("shell_environment_policy.set.").to_string(), value["v"].as_str().unwrap().to_string())
        };
        let settings: Vec<(String, String)> = session_settings(Some(&node), None, Some("corp.example"), None).iter().map(|s| read(s)).collect();
        assert_eq!(settings[0].0, locator::SESSION_ENV);
        assert_eq!(locator::session_node_from(Some(&settings[0].1)), Some(node.clone()));
        for (index, key) in [(1, "NO_PROXY"), (2, "no_proxy")] {
            assert_eq!(settings[index].0, key);
            let entries: Vec<&str> = settings[index].1.split(',').collect();
            assert!(entries.contains(&"corp.example") && entries.contains(&node.address.as_str()), "{entries:?}");
            // The name its HTTPS gate is used by, too (auth::secure_gate).
            assert!(entries.contains(&"spark-2.local"), "{entries:?}");
        }
        // Nothing picked: nothing added, before or after the program name.
        let args: Vec<std::ffi::OsString> = vec!["codex".into(), "--oss".into()];
        assert_eq!(with_session_node(args.clone()), args);
        assert!(session_env().is_empty());
    }

    #[test]
    fn none_found_and_none_remembered_is_its_own_case() {
        assert_eq!(resolve(&Inputs::default(), &Fixed::new(Vec::new())), Resolution::NoneFound);
        let message = none_found_text(true);
        assert!(message.starts_with("No Ragon node found on this network."));
        assert!(message.contains("ragon-admin node enable") && message.contains("ragon node use <address>"));
    }

    #[test]
    fn a_client_install_is_not_told_to_run_ragon_admin() {
        let message = none_found_text(false);
        assert!(message.starts_with("No Ragon node found on this network."));
        assert!(!message.contains("ragon-admin"), "{message}");
        assert!(message.contains("ragon node use <address>") && message.contains("--role node"));
    }

    #[test]
    fn several_coding_nodes_go_to_the_least_loaded_pick_and_other_mixes_need_an_answer() {
        let both = Fixed::new(vec![spark1(), spark2()]);
        assert_eq!(resolve(&Inputs::default(), &both), Resolution::Least { adverts: vec![spark1(), spark2()] });
        // Only the serving ones are measured: a stopped coding node can serve nothing.
        let three = Fixed::new(vec![spark1(), stopped(advert("spark-3", "33333333-3333-4333-8333-333333333333", "192.168.50.107")), spark2()]);
        assert_eq!(resolve(&Inputs::default(), &three), Resolution::Least { adverts: vec![spark1(), spark2()] });
        // Both stopped: nothing to measure, so the question stays.
        let both_stopped = Fixed::new(vec![stopped(spark1()), stopped(spark2())]);
        assert!(matches!(resolve(&Inputs::default(), &both_stopped), Resolution::Choose { gone: None, .. }));
        let speech = Advert { main: false, ..spark2() };
        let one_main = Fixed::new(vec![speech.clone(), spark1()]);
        assert!(matches!(resolve(&Inputs::default(), &one_main), Resolution::Found { advert, remember: true, .. } if advert == spark1()));
        let none_main = Fixed::new(vec![speech.clone(), Advert { main: false, ..spark1() }]);
        assert!(matches!(resolve(&Inputs::default(), &none_main), Resolution::Choose { .. }));
    }

    // The refusals `ragon app-server` ends with where no question can be asked are the signal the desktop app's
    // start-up node picker reads (desktop/ui/src/nodechoice.ts): the same vector file is read by its test.
    #[test]
    fn the_refusal_headings_are_the_ones_the_desktop_picker_reads() {
        let vectors = include_str!("../vectors/node-choice-refusals.txt").lines().collect::<Vec<_>>();
        assert_eq!(vectors.len(), 2);
        let several = choose(&[spark1(), spark2()], None, false).unwrap_err().to_string();
        assert_eq!(several.lines().next(), Some(vectors[0]));
        let gone = choose(&[spark2()], Some("spark-1"), false).unwrap_err().to_string();
        assert_eq!(gone.lines().next(), Some(vectors[1]));
    }

    #[test]
    fn where_no_question_can_be_asked_the_choice_is_refused_with_the_list() {
        let error = choose(&[spark1(), spark2()], None, false).unwrap_err().to_string();
        assert!(error.starts_with("Several Ragon nodes are on this network:"), "{error}");
        assert!(error.contains("spark-1") && error.contains("192.168.50.106") && error.contains("ragon node use <name>"));
        let gone = choose(&[spark2()], Some("spark-1"), false).unwrap_err().to_string();
        assert!(gone.starts_with("The remembered node, spark-1, is not on this network, and another is:"), "{gone}");
    }

    #[test]
    fn a_node_with_a_newer_protocol_is_refused_and_names_the_update() {
        let newer = Advert { proto: locator::PROTO + 1, ..spark1() };
        let Resolution::Refused(message) = resolve(&Inputs::default(), &Fixed::new(vec![newer.clone()])) else { panic!("not refused") };
        assert!(message.contains("newer protocol (2)") && message.ends_with("ragon update"), "{message}");
        assert!(pick(&[newer], "spark-1").is_err());
    }

    #[test]
    fn each_state_has_its_own_message() {
        let node = spark1().node;
        assert_eq!(state_verdict(&node, "stopped", true), Ok(None));
        assert_eq!(
            state_verdict(&node, "stopped", false),
            Err("Node spark-1 found, but its model server is not running. On the node: ragon-admin server start".to_string())
        );
        assert_eq!(state_verdict(&node, "loading", false), Ok(Some("Node spark-1: model loading".to_string())));
        let stale = state_verdict(&node, "ready", false).unwrap_err();
        assert!(stale.contains("advertised as ready") && stale.contains("http://192.168.50.105:8000") && stale.contains("ragon-admin status"));
        // A remembered address that no browse confirmed: wait, as before the split.
        assert_eq!(state_verdict(&node, "", false), Ok(None));
    }

    #[test]
    fn a_node_is_named_by_name_address_or_id_prefix() {
        let node = spark1();
        for name in ["spark-1", "Spark-1.local", "192.168.50.105", "1111", "11111111-1111-4111"] {
            assert!(matches(&node, name), "{name}");
        }
        for name in ["spark", "111", "192.168.50.10", ""] {
            assert!(!matches(&node, name), "{name}");
        }
    }

    #[test]
    fn use_takes_a_name_or_an_address_that_no_browse_confirmed() {
        let adverts = [spark1(), spark2()];
        assert_eq!(pick(&adverts, "spark-2"), Ok(spark2().node));
        assert_eq!(
            pick(&[], "10.0.0.7"),
            Ok(Node { address: "10.0.0.7".into(), model_port: 8000, ..Node::default() })
        );
        assert_eq!(pick(&[], "http://spark.lan:9000/").map(|node| (node.address, node.model_port)), Ok(("spark.lan".to_string(), 9000)));
        assert_eq!(pick(&[], "fd00::7").map(|node| node.model_url()), Ok("http://[fd00::7]:8000".to_string()));
        let unknown = pick(&adverts, "spark-9").unwrap_err();
        assert!(unknown.starts_with("No node named spark-9") && unknown.contains("spark-1"), "{unknown}");
        assert!(pick(&[], "10.0.0.7:http").is_err());
    }

    #[test]
    fn use_takes_a_bracketed_address_with_a_port_and_any_scheme_case() {
        assert_eq!(pick(&[], "[fd00::2]:9000").map(|node| node.model_url()), Ok("http://[fd00::2]:9000".to_string()));
        assert_eq!(pick(&[], "http://[fd00::2]/").map(|node| node.model_url()), Ok("http://[fd00::2]:8000".to_string()));
        assert_eq!(pick(&[], "HTTP://spark.lan:9000").map(|node| (node.address, node.model_port)), Ok(("spark.lan".to_string(), 9000)));
        let https = pick(&[], "https://spark.lan:9000").unwrap_err();
        assert!(https.contains("speaks http"), "{https}");
        assert!(pick(&[], "[fd00::2]x").is_err());
    }

    #[test]
    fn a_name_two_nodes_answer_to_is_refused_rather_than_guessed() {
        let twin = advert("spark-1", "99999999-cccc", "192.168.50.199");
        let adverts = [spark1(), twin.clone(), spark2()];
        let refused = pick(&adverts, "spark-1").unwrap_err();
        assert!(refused.contains("11111111") && refused.contains("99999999"), "{refused}");
        assert_eq!(pick(&adverts, "1111"), Ok(spark1().node));
        let pinned = Inputs { pinned: Some("spark-1".into()), ..Inputs::default() };
        match resolve(&pinned, &Fixed::new(adverts.to_vec())) {
            Resolution::Refused(message) => assert!(message.contains("99999999"), "{message}"),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn the_command_line_is_parsed() {
        let args = |words: &[&str]| words.iter().map(|word| word.to_string()).collect::<Vec<_>>();
        assert_eq!(Request::from_args(&[]), Request::List);
        assert_eq!(Request::from_args(&args(&["list"])), Request::List);
        assert_eq!(Request::from_args(&args(&["list", "--json"])), Request::ListJson);
        assert_eq!(Request::from_args(&args(&["--json"])), Request::Usage);
        assert_eq!(Request::from_args(&args(&["use", "spark-2"])), Request::Use("spark-2".into()));
        assert_eq!(Request::from_args(&args(&["forget"])), Request::Forget);
        assert_eq!(Request::from_args(&args(&["use"])), Request::Usage);
        for words in [&["id"][..], &["authorize"], &["unauthorize", "0123456789abcdef"], &["pair", "u@h"], &["pair", "u@h", "22"], &["unpair", "spark"], &["unpair", "spark", "--local-only"], &["request"], &["request", "--installer"], &["serve-job", "--key", "0123456789abcdef"]] {
            assert!(is_pairing_words(words), "{words:?}");
            assert_eq!(Request::from_args_on(&args(words), true, false), Request::Pairing(args(words)), "{words:?}");
            assert_eq!(Request::from_args_on(&args(words), false, false), Request::Usage, "{words:?}");
            // A Linux client (no ragon-admin) pairs; the node's own words stay the Windows and Mac node's.
            let client = if words[0].ends_with("pair") { Request::Pairing(args(words)) } else { Request::Usage };
            assert_eq!(Request::from_args_on(&args(words), false, true), client, "{words:?}");
        }
        assert!(!is_pairing_words(&["pair"]) && !is_pairing_words(&["list"]) && !is_pairing_words(&["unpair", "spark", "--wipe"]));
        assert_eq!(Request::from_args(&args(&["enable"])), Request::Usage);
    }

    #[test]
    fn the_list_says_which_node_is_in_use_and_gives_the_url_to_paste() {
        let model = crate::ServedModel { id: "RadixArk/Qwen3.8-27B-NVFP4".into(), max_model_len: 262_144, owned_by: "sglang".into() };
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let lines = list_lines(&inputs, &[spark1(), Advert { state: "stopped".into(), main: false, ..spark2() }], &[Some(model), None]);
        assert_eq!(lines[0], "* spark-1  http://192.168.50.105:8000/v1  RadixArk/Qwen3.8-27B-NVFP4 (262144 tokens)  Ragon 0.9.0");
        assert_eq!(lines[1], "  spark-2  http://192.168.50.106:8000/v1  stopped  Ragon 0.9.0  (not a coding model)");
        assert_eq!(lines.len(), 2);
        // The remembered node did not answer: it is still shown as the one in use.
        let away = list_lines(&inputs, &[spark2()], &[None]);
        assert!(away.last().is_some_and(|line| line.starts_with("* spark-1") && line.ends_with("did not answer this browse")));
        // On a node the list says so, and marks none as in use.
        let on_node = list_lines(&Inputs { is_node: true, ..Inputs::default() }, &[spark1()], &[None]);
        assert!(on_node[0].starts_with("This machine is a node") && on_node[1].starts_with("  spark-1"));
        assert_eq!(list_lines(&Inputs::default(), &[], &[]), vec!["No Ragon node answered on this network.".to_string()]);
    }

    /// A primary (cluster `office`) with a paired node, a second cluster, a primary of 0.9.11 and a
    /// box that is not paired yet, each read from the TXT records it advertises.
    fn two_clusters() -> Vec<Advert> {
        let seen = |host: &str, id: &str, last: u8, more: &[(&str, &str)]| {
            let records: Vec<(String, String)> = [("proto", "1"), ("node", id), ("version", "0.9.12"), ("state", "ready"), ("main", "1")]
                .iter()
                .chain(more)
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            let address = IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 50, last));
            advert_from(&format!("{host}._ragon-node._tcp.local."), 8000, &[address], &records).unwrap()
        };
        vec![
            seen("spark-1", "11111111-1111-4111-8111-111111111111", 1, &[("auth", "primary"), ("cluster", "office")]),
            seen("spark-2", "22222222-2222-4222-8222-222222222222", 2, &[("role", "node"), ("primary", "11111111-1111-4111-8111-111111111111")]),
            seen("spark-3", "33333333-3333-4333-8333-333333333333", 3, &[("cluster", "lab")]),
            seen("spark-4", "44444444-4444-4444-8444-444444444444", 4, &[("role", "unpaired")]),
        ]
    }

    #[test]
    fn a_browse_lists_only_the_primaries_by_their_clusters_names() {
        let found = primaries(&two_clusters());
        let lines = list_lines(&Inputs::default(), &found, &[None, None]);
        assert_eq!(lines.iter().filter(|line| line.contains("http://")).count(), 2, "{lines:?}");
        assert!(lines[0].starts_with("  office (spark-1)  http://192.168.50.1:8000/v1"), "{lines:?}");
        assert!(lines[1].starts_with("  lab (spark-3)  http://192.168.50.3:8000/v1"), "{lines:?}");
        let list = list_json(&Inputs::default(), &found, &[None, None], None);
        let names: Vec<_> = list["nodes"].as_array().unwrap().iter().map(|node| (node["name"].clone(), node["choice"].clone())).collect();
        assert_eq!(names, [("office".into(), "office".into()), ("lab".into(), "lab".into())]);
        // The question a start asks, and what a wrong name is answered with, show the same two.
        let every = two_clusters();
        let stopped: Vec<Advert> = every.iter().cloned().map(|advert| Advert { state: "stopped".into(), ..advert }).collect();
        match resolve(&Inputs::default(), &Fixed::new(stopped)) {
            Resolution::Choose { adverts, .. } => assert_eq!(adverts.iter().map(title).collect::<Vec<_>>(), ["office (spark-1)", "lab (spark-3)"]),
            other => panic!("{other:?}"),
        }
        let refused = pick(&every, "nobody").unwrap_err();
        assert!(refused.contains("office (spark-1)") && refused.contains("lab (spark-3)"), "{refused}");
        assert!(!refused.contains("spark-2") && !refused.contains("spark-4"), "{refused}");
    }

    #[test]
    fn a_typed_name_or_address_works_for_every_machine() {
        let every = two_clusters();
        for (typed, id) in [
            ("office", "11111111-1111-4111-8111-111111111111"),
            ("Office.local", "11111111-1111-4111-8111-111111111111"),
            ("spark-1", "11111111-1111-4111-8111-111111111111"),
            ("192.168.50.3", "33333333-3333-4333-8333-333333333333"),
            ("lab", "33333333-3333-4333-8333-333333333333"),
            // A node stands for its cluster's primary, however it is named.
            ("spark-2", "11111111-1111-4111-8111-111111111111"),
            ("192.168.50.2", "11111111-1111-4111-8111-111111111111"),
            ("22222222-2222-4222-8222-222222222222", "11111111-1111-4111-8111-111111111111"),
            // An unpaired box is not listed, and still found by who types its name.
            ("192.168.50.4", "44444444-4444-4444-8444-444444444444"),
            ("44444444", "44444444-4444-4444-8444-444444444444"),
        ] {
            assert_eq!(pick(&every, typed).map(|node| node.node), Ok(id.to_string()), "{typed}");
        }
        assert_eq!(pick(&every, "192.0.2.9").unwrap().address, "192.0.2.9", "an address no advert has");
    }

    #[test]
    fn a_primary_that_says_nothing_of_a_cluster_is_listed_as_before() {
        // 0.9.11 advertises neither `cluster` nor `role`.
        let old = spark1();
        assert_eq!((old.cluster.as_str(), old.behind), ("", false));
        assert_eq!(primaries(&[old.clone()]), [old.clone()]);
        assert!(list_lines(&Inputs::default(), &[old.clone()], &[None])[0].starts_with("  spark-1  http"));
        assert_eq!(list_json(&Inputs::default(), &[old], &[None], None)["nodes"][0]["name"], "spark-1");
    }

    #[test]
    fn two_clusters_of_one_name_are_told_apart_by_their_hosts() {
        let mut every = two_clusters();
        every[2].cluster = "office".into();
        let found = primaries(&every);
        let list = list_json(&Inputs::default(), &found, &[None, None], None);
        assert_eq!((&list["nodes"][0]["name"], &list["nodes"][1]["name"]), (&"spark-1".into(), &"spark-3".into()));
        let refused = pick(&every, "office").unwrap_err();
        assert!(refused.contains("11111111-1111-4111-8111-111111111111") && refused.contains("33333333-3333-4333-8333-333333333333"), "{refused}");
        // A machine that is called like another's cluster keeps its name.
        every[2].cluster = "spark-1".into();
        assert_eq!(pick(&every, "spark-1").unwrap().node, "11111111-1111-4111-8111-111111111111");
        assert_eq!(list_json(&Inputs::default(), &primaries(&every), &[None, None], None)["nodes"][1]["choice"], "spark-3");
    }

    /// The id of the machine the tiers end at; fails on any other end.
    fn used(resolution: Resolution) -> String {
        match resolution {
            Resolution::Found { advert, .. } => advert.node.node,
            other => panic!("{other:?}"),
        }
    }

    fn refusal(resolution: Resolution) -> String {
        match resolution {
            Resolution::Refused(message) | Resolution::Down(Down { text: message, .. }) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_machine_that_is_a_node_uses_its_primary_and_never_its_own_model() {
        let every = two_clusters();
        let on_node = Inputs { is_node: true, primary: Some("11111111-1111-4111-8111-111111111111".into()), ..Inputs::default() };
        let browser = Fixed::new(every.clone());
        match resolve(&on_node, &browser) {
            Resolution::Found { advert, remember, note } => {
                assert_eq!((advert.node.node.as_str(), remember), ("11111111-1111-4111-8111-111111111111", true));
                assert!(note.unwrap().contains("office (spark-1)"));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(*browser.asked.borrow(), [Some("11111111-1111-4111-8111-111111111111".to_string())]);
        // Another cluster's node it once remembered does not count, nor does another primary.
        let elsewhere = Inputs { remembered: Some(every[2].node.clone()), ..on_node.clone() };
        assert_eq!(used(resolve(&elsewhere, &Fixed::new(every.clone()))), "11111111-1111-4111-8111-111111111111");
        let text = refusal(resolve(&elsewhere, &Fixed::new(every[1..].to_vec())));
        assert!(text.contains("(node-11111111)") && text.contains(ONLY_THE_PRIMARY), "{text}");
        // Remembered and silent: its last address, unless that is a node's now.
        let known = Inputs { remembered: Some(every[0].node.clone()), ..on_node.clone() };
        assert!(matches!(resolve(&known, &Fixed::new(every[1..].to_vec())), Resolution::LastAddress { ref node, .. } if node.address == "192.168.50.1"));
        let mut taken = every[1].clone();
        taken.addresses = vec!["192.168.50.1".into()];
        assert!(refusal(resolve(&known, &Fixed::new(vec![taken]))).contains(ONLY_THE_PRIMARY));
        // Two machines that claim the primary's id are a question, not a guess.
        let mut twin = every[0].clone();
        twin.addresses = vec!["192.168.50.9".into()];
        let text = refusal(resolve(&on_node, &Fixed::new(vec![every[0].clone(), twin])));
        assert!(text.contains("2 machines say"), "{text}");
        assert!(!on_own_port(&on_node) && !on_node.serves_itself());
        // A configured host still wins (unattended callers name it).
        let configured = Inputs { configured: Some("http://10.0.0.1:8000".into()), ..on_node };
        let silent = Fixed::new(Vec::new());
        assert_eq!(resolve(&configured, &silent), Resolution::Host("http://10.0.0.1:8000".into()));
        assert!(silent.asked.borrow().is_empty());
    }

    #[test]
    fn a_client_moves_to_the_primary_of_the_node_it_remembers() {
        let every = two_clusters();
        let inputs = Inputs { remembered: Some(every[1].node.clone()), ..Inputs::default() };
        match resolve(&inputs, &Fixed::new(every.clone())) {
            Resolution::Found { advert, remember, note } => {
                assert_eq!((advert.node.node.as_str(), remember), ("11111111-1111-4111-8111-111111111111", true));
                assert_eq!(note.unwrap(), "spark-2 is a node of a cluster: using the cluster's primary, office (spark-1).");
            }
            other => panic!("{other:?}"),
        }
        // `ragon node list` shows the primaries only, and the one that is used among them.
        let list = |every: &[Advert]| {
            let found = primaries(every);
            let models = vec![None; found.len()];
            let inputs = followed(inputs.clone(), every);
            (list_lines(&inputs, &found, &models).join("\n"), list_json(&inputs, &found, &models, None))
        };
        let (lines, json) = list(&every);
        assert!(lines.starts_with("* office (spark-1)") && !lines.contains("spark-2"), "{lines}");
        assert_eq!((&json["nodes"][0]["inUse"], &json["rememberedAway"]), (&true.into(), &serde_json::Value::Null));
        // Its primary is silent: said so, and nothing is sent to the node or to another primary.
        let text = refusal(resolve(&inputs, &Fixed::new(every[1..].to_vec())));
        assert!(text.contains("spark-2 is a node") && text.contains(ONLY_THE_PRIMARY), "{text}");
        let (lines, json) = list(&every[1..]);
        assert!(lines.contains("* primary node-11111111  did not answer") && !lines.contains("spark-2") && !lines.contains("192.168.50.2"), "{lines}");
        assert_eq!(json["rememberedAway"]["name"], "primary node-11111111");
        // The same for a name typed for one command, and for `ragon node use`.
        let pinned = Inputs { pinned: Some("spark-2".into()), ..Inputs::default() };
        assert_eq!(used(resolve(&pinned, &Fixed::new(every.clone()))), "11111111-1111-4111-8111-111111111111");
        assert!(refusal(resolve(&pinned, &Fixed::new(every[1..].to_vec()))).contains(ONLY_THE_PRIMARY));
        assert!(pick(&every[1..], "spark-2").unwrap_err().contains(ONLY_THE_PRIMARY));
        // A node that does not say whom it follows is not used either.
        let mut mute = every.clone();
        mute[1].follows = Some(String::new());
        assert!(refusal(resolve(&inputs, &Fixed::new(mute))).contains("does not say which primary"));
        // The remembered machine is away and a node has its address now.
        let gone = Inputs { remembered: Some(Node { address: "192.168.50.2".into(), ..spark1().node }), ..Inputs::default() };
        assert!(refusal(resolve(&gone, &Fixed::new(vec![Advert { follows: Some("99999999".into()), ..every[1].clone() }]))).contains("192.168.50.2"));
    }

    /// A machine that says who it is and serves a model; it records the path of every request.
    /// `info["gate"]` is what its gate says of itself; without it there is none.
    async fn machine(info: serde_json::Value) -> (Node, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        machine_at(0, info)
    }

    /// [`machine`] on this port, listening when this returns.
    fn machine_at(port: u16, info: serde_json::Value) -> (Node, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = asked.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                let mut request = vec![0u8; 8192];
                let read = stream.read(&mut request).await.unwrap_or(0);
                // The TLS attempt that comes first is no HTTP request: the connection just ends.
                let Some(path) = std::str::from_utf8(&request[..read]).ok().and_then(|text| text.split_whitespace().nth(1)) else { continue };
                log.lock().unwrap().push(path.to_string());
                let (status, body) = match path {
                    "/ragon/v1/info" if info == "refused" => ("403 Forbidden", "{}".to_string()),
                    "/ragon/v1/info" if !info.is_null() => ("200 OK", info.to_string()),
                    "/v1/models" => ("200 OK", r#"{"data":[{"id":"m","max_model_len":32768}]}"#.to_string()),
                    "/ragon-gate" if info["gate"].is_object() => ("200 OK", info["gate"].to_string()),
                    _ => ("404 Not Found", "{}".to_string()),
                };
                let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        (Node { address: "127.0.0.1".into(), model_port: port, ..Node::default() }, asked)
    }

    /// Tracker #1741: the pin of a paired Mac or Windows node is damaged. Its own model server is no way out.
    #[test]
    fn a_paired_machine_whose_primary_cannot_be_told_is_refused_and_told_what_helps() {
        let by_address = Node { address: "192.0.2.77".into(), ..Node::default() };
        for remembered in [None, Some(by_address)] {
            let inputs = Inputs { is_node: true, primary: Some(String::new()), remembered, ..Inputs::default() };
            let why = refusal(resolve(&inputs, &Fixed::new(Vec::new())));
            assert!(why.contains("damaged") && why.contains("pair this machine again") && why.contains(PIN_ENV), "{why}");
            assert!(!why.contains("node use"), "a remembered node does not count here: {why}");
            assert_eq!(followed(inputs, &[]).remembered, None);
        }
    }

    /// Tracker #1743: the refusal names `RAGON_NODE`, so it must help beside a saved address too.
    #[test]
    fn the_way_out_of_a_damaged_pin_works_beside_a_saved_address() {
        let saved = Inputs { configured: Some(crate::DEFAULT_VLLM_HOST.into()), saved: true, is_node: true, primary: Some(String::new()), ..Inputs::default() };
        assert!(refusal(resolve(&saved, &Fixed::new(vec![spark1()]))).contains(PIN_ENV));
        // Tracker #1749: with a final dot too, also when this machine's own addresses cannot be read.
        let dotted = Inputs { configured: Some("http://localhost.:8000".into()), ..saved.clone() };
        assert!(refusal(resolve(&dotted, &Fixed::new(Vec::new()))).contains("damaged"));
        let named = Inputs { pinned: Some(spark1().node.name), ..saved.clone() };
        assert_eq!(used(resolve(&named, &Fixed::new(vec![spark1()]))), spark1().node.node);
        // A saved address that leads somewhere else, and a primary that is known, stay as they were.
        let elsewhere = Inputs { configured: Some("http://192.0.2.50:8000".into()), ..named.clone() };
        assert!(matches!(resolve(&elsewhere, &Fixed::new(vec![spark1()])), Resolution::Host(host) if host == "http://192.0.2.50:8000"));
    }

    /// Tracker #1744: a shell of another account than the installed node's service, which keeps the pin.
    #[test]
    fn a_shell_of_another_account_does_not_take_this_machine_for_its_primary() {
        use ragon_remote_node::primary_only::{FACT_FILE, Places, publish};
        let (home, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let places = Places::only(state.path());
        let inputs = || {
            let service = || ragon_web_server::primary_only::service_primary_in(Ok(Some(places.clone())), &places);
            // This account does not have the machine's id either, and used another machine before (#2004).
            let locator::OwnRole { is_node, primary } = locator::own_role_beside(false, Some(home.path()), service);
            Inputs { is_node, primary, remembered: Some(two_clusters()[2].node.clone()), ..Inputs::default() }
        };
        let goes = || resolve(&inputs(), &Fixed::new(two_clusters()));
        let own = Resolution::Host(crate::DEFAULT_VLLM_HOST.into());
        let silent = refusal(goes());
        assert!(silent.contains(PIN_ENV) && silent.contains("restart the node's service"), "an older service may hold a pin: {silent}");
        publish(&places, Some(&Ok(OFFICE.into()))).unwrap();
        assert_eq!(used(goes()), OFFICE);
        // The pin names nobody, or the file itself is damaged.
        publish(&places, Some(&Ok(String::new()))).unwrap();
        assert!(refusal(goes()).contains(PIN_ENV));
        std::fs::write(state.path().join(FACT_FILE), "{").unwrap();
        assert!(refusal(goes()).contains(PIN_ENV));
        publish(&places, None).unwrap();
        assert_eq!(goes(), own, "not paired");
    }

    /// Tracker #1744: only a service that says so follows nobody.
    #[test]
    fn a_node_service_that_has_not_said_whom_it_follows_is_not_known_to_follow_nobody() {
        use ragon_remote_node::primary_only::{Places, publish};
        use ragon_remote_node::node_account::Unsure;
        use ragon_web_server::primary_only::service_primary_in;
        let dir = tempfile::tempdir().unwrap();
        let (state, common) = (dir.path().join("node"), dir.path().join("common"));
        let places = Places { state: state.clone(), common: Some(common.clone()), program: None };
        let (not_known, nobody, installed) = (Some(Some(String::new())), Some(None), || Ok(Some(places.clone())));
        let unsure = || service_primary_in(Err(Unsure::Unread("closed".into())), &places);
        assert_eq!(service_primary_in(installed(), &places), not_known, "installed a moment ago, without a folder yet");
        assert_eq!(service_primary_in(Ok(None), &places), None, "no service");
        assert_eq!(unsure(), None, "nothing says that there is one");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&common).unwrap();
        assert_eq!(service_primary_in(installed(), &places), not_known, "not started yet");
        assert_eq!(unsure(), not_known, "it left its folder");
        assert_eq!(service_primary_in(Ok(None), &places), None, "a folder is no service");
        publish(&places, None).unwrap();
        assert_eq!((service_primary_in(installed(), &places), unsure()), (nobody.clone(), nobody.clone()), "not paired");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let open = |mode| std::fs::set_permissions(&state, std::fs::Permissions::from_mode(mode)).unwrap();
            open(0o000);
            // An administrator may read everything.
            if std::fs::read_dir(&state).is_err() {
                assert_eq!(service_primary_in(installed(), &places), nobody, "the common folder says it");
                std::fs::remove_file(common.join(ragon_remote_node::primary_only::FACT_FILE)).unwrap();
                assert_eq!(service_primary_in(installed(), &places), not_known, "nothing that this account reaches says it");
            }
            open(0o700);
        }
    }

    #[test]
    fn a_node_that_now_has_the_primarys_last_address_is_not_called() {
        // The primary is off, and the one machine that answers is a node at the primary's old address.
        let every = two_clusters();
        let inputs = Inputs { remembered: Some(every[0].node.clone()), ..Inputs::default() };
        let mut heir = every[1].clone();
        heir.addresses = vec!["192.168.50.2".into(), "192.168.50.1".into()];
        let text = refusal(resolve(&inputs, &Fixed::new(vec![heir])));
        assert!(text.contains("spark-1 did not answer") && text.contains("now that of spark-2") && text.contains(ONLY_THE_PRIMARY), "{text}");
    }

    #[test]
    async fn who_holds_the_last_address_is_asked_before_it_is_used() {
        crate::destination::without_vpn();
        // No browse saw the machine that has the primary's old address: it says itself that it is a node.
        let (at, asked) = machine(serde_json::json!({"node_id": "22222222-2222-4222-8222-222222222222", "name": "spark-2", "follows": "11111111-1111-4111-8111-111111111111"})).await;
        let silent = Fixed::new(Vec::new());
        let remembered = |id: &str| Inputs { remembered: Some(Node { node: id.into(), name: "spark-1".into(), ..at.clone() }), ..Inputs::default() };
        let text = resolve_host_with(&remembered("11111111-1111-4111-8111-111111111111"), &silent, "http://127.0.0.1:9", false).await.unwrap_err().to_string();
        assert!(text.contains("spark-1 did not answer") && text.contains("now that of spark-2") && text.contains(ONLY_THE_PRIMARY), "{text}");
        // The same machine, remembered from before it joined, or by its address alone: its primary is meant.
        for id in ["22222222-2222-4222-8222-222222222222", ""] {
            let text = resolve_host_with(&remembered(id), &silent, "http://127.0.0.1:9", false).await.unwrap_err().to_string();
            assert!(text.contains("spark-2 is a node of a cluster") && text.contains("(node-11111111)"), "{id}: {text}");
        }
        assert!(asked.lock().unwrap().iter().all(|path| path == "/ragon/v1/info"), "{asked:?}");
        // The primary itself, and a server that does not say who it is, are used as before.
        for info in [serde_json::json!({"node_id": "11111111-1111-4111-8111-111111111111", "follows": null}), serde_json::Value::Null] {
            let (at, _) = machine(info).await;
            let inputs = Inputs { remembered: Some(Node { node: "11111111-1111-4111-8111-111111111111".into(), ..at.clone() }), ..Inputs::default() };
            assert_eq!(resolve_host_with(&inputs, &silent, "http://127.0.0.1:9", false).await.unwrap(), at.model_url());
        }
    }

    #[test]
    async fn with_only_a_node_in_sight_this_machines_own_model_does_not_stand_in() {
        let every = two_clusters();
        let (own, asked) = machine(serde_json::Value::Null).await;
        let found = Fixed::new(vec![every[1].clone()]);
        let refused = resolve_host_with(&Inputs::default(), &found, &own.model_url(), false).await.unwrap_err().to_string();
        assert!(refused.contains("spark-2 is a node") && refused.contains(ONLY_THE_PRIMARY), "{refused}");
        assert!(asked.lock().unwrap().is_empty(), "{asked:?}");
        // With no cluster in sight a machine from before the node id keeps working.
        let alone = resolve_host_with(&Inputs::default(), &Fixed::new(Vec::new()), &own.model_url(), false).await;
        assert_eq!(alone.unwrap(), own.model_url());
    }

    /// Each browse finds the next of these; the last one stays.
    struct Changing(Vec<Vec<Advert>>, std::cell::Cell<usize>);

    impl Browser for Changing {
        fn browse(&self, _: Option<&Node>) -> Vec<Advert> {
            let at = self.1.replace(self.1.get() + 1);
            self.0[at.min(self.0.len() - 1)].clone()
        }
    }

    /// Runs a session's search over these browses. `back` runs when the session first says that it
    /// waits. The host it ends at, and every line it said.
    async fn session(inputs: &Inputs, browses: Vec<Vec<Advert>>, own_server: &str, back: impl Fn() + Sync) -> (anyhow::Result<String>, Vec<String>) {
        session_between(inputs, inputs, browses, own_server, back).await
    }

    /// [`session`] on a machine that says `later` from the second look on.
    async fn session_between(first: &Inputs, later: &Inputs, browses: Vec<Vec<Advert>>, own_server: &str, back: impl Fn() + Sync) -> (anyhow::Result<String>, Vec<String>) {
        let said = std::sync::Mutex::new(Vec::new());
        let say = |line: &str| {
            let mut said = said.lock().unwrap();
            if said.is_empty() {
                back();
            }
            said.push(line.to_string());
        };
        let wait = Wait { every: Duration::from_millis(5), say: &say, over: &|| false };
        let browser = Changing(browses, std::cell::Cell::new(0));
        let looks = std::cell::Cell::new(0);
        let look = || if looks.replace(looks.get() + 1) == 0 { first.clone() } else { later.clone() };
        let search = session_host_with(look, &browser, own_server, false, &wait);
        let host = tokio::time::timeout(Duration::from_secs(20), search).await.expect("the wait ends");
        (host, said.into_inner().unwrap())
    }

    const OFFICE: &str = "11111111-1111-4111-8111-111111111111";
    const NOTHING: &str = "http://127.0.0.1:9";

    fn waits_for(primary: &str, why: &str) -> String {
        format!("⏳ Waiting for the primary ({primary}), {why}; Ragon goes on by itself when it is back.")
    }

    #[test]
    async fn a_session_waits_for_a_primary_that_is_off_and_goes_on_when_it_is_back() {
        crate::destination::without_vpn();
        // A client that remembers the primary, by its last address; a node of its cluster is in sight.
        let mut every = two_clusters();
        let (node, asked) = machine(serde_json::Value::Null).await;
        every[1].node = Node { address: node.address.clone(), model_port: node.model_port, ..every[1].node.clone() };
        let (gone, _) = machine_at(0, serde_json::Value::Null);
        let free = free_port();
        let primary = Node { model_port: free, address: gone.address, ..every[0].node.clone() };
        let client = Inputs { remembered: Some(primary.clone()), ..Inputs::default() };
        let back = || drop(machine_at(free, serde_json::json!({"node_id": OFFICE, "follows": null})));
        let (host, said) = session(&client, vec![vec![every[1].clone()]], &node.model_url(), back).await;
        assert_eq!(host.unwrap(), primary.model_url());
        assert_eq!(said[0], waits_for("spark-1", AWAY));
        assert_eq!(said.iter().filter(|line| line.contains("Waiting for the primary")).count(), 1, "{said:?}");
        assert!(asked.lock().unwrap().is_empty(), "the node was asked: {asked:?}");
    }

    #[test]
    async fn every_kind_of_client_waits_for_its_primary_and_nothing_stands_in() {
        let mut every = two_clusters();
        let (primary, _) = machine(serde_json::Value::Null).await;
        let (own, asked) = machine(serde_json::Value::Null).await;
        every[0].node = Node { address: primary.address.clone(), model_port: primary.model_port, ..every[0].node.clone() };
        let (office, member, lab) = (every[0].clone(), every[1].clone(), every[2].clone());
        let id = locator::short_node_id(OFFICE);
        let on_a_node = Inputs { is_node: true, primary: Some(OFFICE.into()), ..Inputs::default() };
        let clients = [
            ("a client that knows only a node", Inputs { remembered: Some(member.node.clone()), ..Inputs::default() }),
            ("a client that knows nothing", Inputs::default()),
            ("ragon on a node", on_a_node.clone()),
            ("a node with its own address saved", Inputs { configured: Some(own.model_url()), saved: true, ..on_a_node }),
        ];
        for (client, inputs) in clients {
            // The node, then the node beside another cluster, then the primary too.
            let browses = vec![vec![member.clone()], vec![member.clone(), lab.clone()], vec![member.clone(), lab.clone(), office.clone()]];
            let (host, said) = session(&inputs, browses, &own.model_url(), || {}).await;
            assert_eq!(host.expect(client), primary.model_url(), "{client}");
            assert_eq!(said[0], waits_for(&id, AWAY), "{client}");
        }
        // The last machine in sight goes off too: still no reason to use this machine's own model.
        let (host, _) = session(&Inputs::default(), vec![vec![member.clone()], vec![], vec![office.clone()]], &own.model_url(), || {}).await;
        assert_eq!(host.unwrap(), primary.model_url());
        // Another cluster's primary comes up meanwhile: nobody is asked to choose it.
        let away = Inputs { remembered: Some(Node { address: "192.168.50.2".into(), ..office.node.clone() }), ..Inputs::default() };
        let (host, said) = session(&away, vec![vec![member.clone()], vec![member, lab], vec![office]], &own.model_url(), || {}).await;
        assert_eq!(host.unwrap(), primary.model_url());
        assert_eq!(said[0], waits_for("spark-1", AWAY));
        assert!(asked.lock().unwrap().is_empty(), "{asked:?}");
    }

    #[test]
    async fn a_primary_whose_model_server_is_stopped_is_waited_for_with_what_starts_it() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let up = Advert { node: Node { address: at.address.clone(), model_port: at.model_port, ..spark1().node }, addresses: vec![at.address.clone()], ..spark1() };
        let mut off = up.clone();
        off.node.model_port = free_port();
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let browses = vec![vec![stopped(off.clone())], vec![stopped(off.clone())], vec![Advert { state: "loading".into(), ..off.clone() }], vec![up]];
        let (host, said) = session(&inputs, browses, NOTHING, || {}).await;
        assert_eq!(host.unwrap(), at.model_url());
        assert_eq!(said[..2], [waits_for("spark-1", STOPPED), waits_for("spark-1", NOT_READY)], "{said:?}");
        // A command that is no session says it and ends, as before.
        let ended = resolve_host_with(&inputs, &Fixed::new(vec![stopped(off)]), NOTHING, false).await.unwrap_err();
        assert!(ended.to_string().contains("its model server is not running") && ended.is::<Down>(), "{ended}");
    }

    #[test]
    async fn the_only_primary_in_sight_is_waited_for_and_another_cluster_does_not_take_its_place() {
        // Nothing is remembered, and nobody chose: a stopped primary is used, never remembered.
        let mut every = two_clusters();
        let (at, _) = machine(serde_json::Value::Null).await;
        let (other, asked) = machine(serde_json::Value::Null).await;
        every[0].node = Node { address: at.address.clone(), model_port: at.model_port, ..every[0].node.clone() };
        every[2].node = Node { address: other.address.clone(), model_port: other.model_port, ..every[2].node.clone() };
        let (office, lab) = (every[0].clone(), every[2].clone());
        let labs_node = Advert { follows: Some(lab.node.node.clone()), ..every[1].clone() };
        let mut off = office.clone();
        off.node.model_port = free_port();
        let browses = vec![vec![stopped(off.clone())], vec![lab.clone()], vec![labs_node], vec![stopped(off), lab.clone()], vec![lab, office]];
        let (host, said) = session(&Inputs::default(), browses, NOTHING, || {}).await;
        assert_eq!(host.unwrap(), at.model_url());
        assert_eq!(said[0], waits_for("spark-1", STOPPED));
        assert!(asked.lock().unwrap().is_empty(), "another cluster was asked: {asked:?}");
    }

    thread_local! {
        /// What [`hand_on`] was given in this test.
        pub(super) static HANDED_ON: RefCell<Vec<Option<Node>>> = const { RefCell::new(Vec::new()) };
    }

    /// `advert` at the address of `at`, and the same machine with its model server stopped.
    fn up_and_off(advert: &Advert, at: &Node) -> (Advert, Advert) {
        let node = Node { address: at.address.clone(), model_port: at.model_port, ..advert.node.clone() };
        let up = Advert { addresses: vec![at.address.clone()], node, ..advert.clone() };
        let mut off = stopped(up.clone());
        off.node.model_port = free_port();
        (up, off)
    }

    #[test]
    async fn a_pinned_primary_that_goes_out_of_sight_during_the_wait_is_waited_for() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let (up, off) = up_and_off(&spark1(), &at);
        let nameless = |advert: &Advert| Advert { node: Node { node: String::new(), ..advert.node.clone() }, ..advert.clone() };
        for (name, up, off) in [("spark-1", up.clone(), off.clone()), (OFFICE, up.clone(), off.clone()), ("spark-1", nameless(&up), nameless(&off))] {
            let inputs = Inputs { pinned: Some(name.into()), ..Inputs::default() };
            // Stopped, switched off, another machine alone in sight, back.
            let browses = vec![vec![off], vec![], vec![spark2()], vec![spark2(), up]];
            let (host, said) = session(&inputs, browses, NOTHING, || {}).await;
            assert_eq!(host.unwrap(), at.model_url(), "{name}");
            assert_eq!(said[0], waits_for("spark-1", STOPPED), "{name}");
            assert_eq!(said.iter().filter(|line| line.contains("Waiting for the primary")).count(), 1, "{said:?}");
        }
    }

    #[test]
    async fn the_machine_waited_for_is_seen_beside_the_only_one_with_a_main_model() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let (other, asked) = machine(serde_json::Value::Null).await;
        let (up, off) = up_and_off(&spark1(), &at);
        let (up, off) = (Advert { main: false, ..up }, Advert { main: false, ..off });
        let (lab, _) = up_and_off(&spark2(), &other);
        let (host, _) = session(&Inputs::default(), vec![vec![off], vec![lab.clone()], vec![lab, up]], NOTHING, || {}).await;
        assert_eq!(host.unwrap(), at.model_url());
        assert!(asked.lock().unwrap().is_empty(), "another primary was asked: {asked:?}");
    }

    #[test]
    async fn a_primary_that_a_node_named_is_waited_for_when_that_node_goes_too() {
        let every = two_clusters();
        let (at, _) = machine(serde_json::Value::Null).await;
        let (office, _) = up_and_off(&every[0], &at);
        let away = Node { address: "192.0.2.2".into(), ..every[1].node.clone() };
        let member = Advert { addresses: vec![away.address.clone()], node: away, ..every[1].clone() };
        let saved = Inputs { configured: Some(member.node.model_url()), saved: true, is_node: true, primary: Some(OFFICE.into()), ..Inputs::default() };
        for inputs in [Inputs { remembered: Some(member.node.clone()), ..Inputs::default() }, saved] {
            HANDED_ON.take();
            let (host, said) = session(&inputs, vec![vec![member.clone()], vec![], vec![office.clone()]], NOTHING, || {}).await;
            assert_eq!(host.unwrap(), at.model_url(), "{said:?}");
            assert_eq!(said.iter().filter(|line| line.contains("Waiting for the primary")).count(), 1, "{said:?}");
            // Whatever stays remembered, the session's own commands are told of this one.
            assert_eq!(handed_on(), [(OFFICE.to_string(), at.model_url())]);
        }
    }

    /// The id and the address of each node this session told its commands of.
    fn handed_on() -> Vec<(String, String)> {
        HANDED_ON.take().iter().flatten().map(|node| (node.node.clone(), node.model_url())).collect()
    }

    /// Where a command of the session goes that was told of `handed`, by its own lookup.
    fn command_goes_to(handed: Option<&Option<Node>>, inputs: &Inputs, record: Option<&Node>) -> Option<(String, Option<String>)> {
        command_with(handed, inputs, record, |_| true, || false).map(|node| (node.model_url(), node.search_url()))
    }

    /// [`command_goes_to`] with whether something listens at a node's LAN address, and whether the VPN is up.
    fn command_with(handed: Option<&Option<Node>>, inputs: &Inputs, record: Option<&Node>, lan: fn(&Node) -> bool, vpn: fn() -> bool) -> Option<Node> {
        let settings = handed.map(|node| node_settings(node.as_ref(), inputs.pinned.as_deref())).unwrap_or_default();
        let set = |name: &str| settings.iter().find(|(key, _)| *key == name).map(|(_, value)| value.as_str());
        let outer = inputs.session.as_ref().map(Node::render_line);
        let (is_node, record) = locator::as_client(inputs.is_node, inputs.primary.as_deref(), record.cloned());
        let (pin, session) = (set(PIN_ENV).or(inputs.pinned.as_deref()), set(locator::SESSION_ENV).or(outer.as_deref()));
        locator::remote_node_in_session(pin, is_node, session, record).map(|node| locator::reachable(node, lan, vpn))
    }

    #[test]
    async fn a_machine_that_serves_itself_sends_its_commands_where_it_was_pointed() {
        // tracker #1593
        let (at, _) = machine(serde_json::Value::Null).await;
        let (own, _) = machine(serde_json::Value::Null).await;
        let away = Node { address: at.address.clone(), model_port: at.model_port, search_port: Some(8899), ..spark1().node };
        let other = spark2().node;
        let pointed = |host: String| Inputs { is_node: true, configured: Some(host), ..Inputs::default() };
        let there = Some((away.model_url(), away.search_url()));
        for inputs in [
            Inputs { remembered: Some(away.clone()), ..pointed(away.model_url()) },
            Inputs { session: Some(away.clone()), remembered: Some(other.clone()), ..pointed(away.model_url()) },
            Inputs { remembered: Some(away.clone()), pinned: Some("spark-2".into()), ..pointed(away.model_url()) },
        ] {
            HANDED_ON.take();
            let (host, _) = session(&inputs, vec![vec![]], NOTHING, || {}).await;
            assert_eq!(host.unwrap(), away.model_url());
            let handed = HANDED_ON.take();
            for record in [Some(&away), Some(&other), None] {
                assert_eq!(command_goes_to(handed.last(), &inputs, record), there, "{inputs:?}");
            }
        }
        // On its own server its commands stay here, also when it was started from a session with another.
        for session_of in [None, Some(away.clone())] {
            let inputs = Inputs { session: session_of, remembered: Some(away.clone()), ..pointed(own.model_url()) };
            HANDED_ON.take();
            let (host, _) = session(&inputs, vec![vec![]], NOTHING, || {}).await;
            assert_eq!(host.unwrap(), own.model_url());
            assert_eq!(command_goes_to(HANDED_ON.take().last(), &inputs, Some(&away)), None, "{inputs:?}");
        }
    }

    /// Where the commands of a session with `inputs` go, which was pointed at `at`.
    async fn commands_of(inputs: &Inputs, at: &Node) -> Option<(String, Option<String>)> {
        HANDED_ON.take();
        let (host, _) = session(inputs, vec![vec![]], NOTHING, || {}).await;
        assert_eq!(host.unwrap(), at.model_url());
        command_goes_to(HANDED_ON.take().last(), inputs, inputs.remembered.as_ref())
    }

    #[test]
    async fn a_nested_session_on_this_machines_own_server_searches_here() {
        // tracker #1604: with a node id or without one, and as a node of a cluster.
        let outer = Node { search_port: Some(8899), ..spark1().node };
        let nested = |at: &Node| Inputs { session: Some(outer.clone()), remembered: Some(outer.clone()), configured: Some(at.model_url()), ..Inputs::default() };
        // A plain model server, and a gate that has no id to tell.
        for info in [serde_json::Value::Null, serde_json::json!({"node_id": null, "name": "laptop"})] {
            let (at, _) = machine(info.clone()).await;
            assert_eq!(commands_of(&nested(&at), &at).await, None, "{info}");
            assert_eq!(commands_of(&Inputs { is_node: true, ..nested(&at) }, &at).await, None, "{info}, on a node");
        }
        let (at, _) = machine(serde_json::json!({"node_id": OFFICE, "name": "own"})).await;
        for primary in [None, Some(outer.node.clone())] {
            let inputs = Inputs { is_node: true, own_id: Some(OFFICE.into()), primary, ..nested(&at) };
            assert_eq!(commands_of(&inputs, &at).await, None, "{inputs:?}");
        }
    }

    #[test]
    async fn a_forwarded_port_keeps_the_primary_that_answers_through_it() {
        // tracker #1604: such a port is on loopback too, and the machine behind it has another id.
        let id = "11111111-1111-4111-8111-111111111111";
        let far = Node { node: id.into(), search_port: Some(8899), ..spark1().node };
        let other = Node { node: "22222222-2222-4222-8222-222222222222".into(), search_port: Some(8877), ..spark2().node };
        let goes = |node: &Node| Some((node.model_url(), node.search_url()));
        let (at, _) = machine(serde_json::json!({"node_id": id, "name": "spark-1"})).await;
        for (is_node, own_id) in [(false, None), (true, Some("99999999-9999-4999-8999-999999999999".to_string()))] {
            let nested = |session: &Node, remembered: &Node| Inputs {
                is_node,
                own_id: own_id.clone(),
                session: Some(session.clone()),
                remembered: Some(remembered.clone()),
                configured: Some(at.model_url()),
                ..Inputs::default()
            };
            assert_eq!(commands_of(&nested(&far, &other), &at).await, goes(&far), "the outer session's");
            assert_eq!(commands_of(&nested(&other, &far), &at).await, goes(&far), "the remembered one");
            // The same port with a server that lists its models and says no id: it may be that primary.
            let (plain, _) = machine(serde_json::Value::Null).await;
            let typed = Node { node: String::new(), ..far.clone() };
            let inputs = Inputs { configured: Some(plain.model_url()), ..nested(&typed, &typed) };
            assert_eq!(commands_of(&inputs, &plain).await, goes(&typed), "no id on either side, on a node: {is_node}");
            // A primary known by its id that would not say it, and still lists its models.
            let (refuses, _) = machine(serde_json::json!("refused")).await;
            let inputs = Inputs { configured: Some(refuses.model_url()), ..nested(&far, &far) };
            assert_eq!(commands_of(&inputs, &refuses).await, goes(&far), "a refusal, on a node: {is_node}");
            // Known here by its address alone, so its id says nothing: the outer session's stays.
            assert_eq!(commands_of(&nested(&typed, &typed), &at).await, goes(&typed), "without an id");
        }
        // The tunnel stands and its far end is down: nobody says that this is another server.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = Node { address: "127.0.0.1".into(), model_port: listener.local_addr().unwrap().port(), ..Node::default() };
        tokio::spawn(async move { while listener.accept().await.is_ok() {} });
        let inputs = Inputs { session: Some(far.clone()), configured: Some(at.model_url()), ..Inputs::default() };
        assert_eq!(commands_of(&inputs, &at).await, goes(&far), "a dead tunnel");
    }

    #[test]
    fn a_configured_address_is_compared_as_an_address() {
        // tracker #1595
        let node = |address: &str, port: u16| Node { address: address.into(), model_port: port, ..spark1().node };
        for (host, at) in [
            ("http://a.example", node("a.example", 80)),
            ("http://a.example:80/", node("A.example", 80)),
            ("HTTP://A.Example:8000", node("a.example", 8000)),
            (" http://a.example:08000 ", node("a.example", 8000)),
            ("http://[0:0:0:0:0:0:0:7]:8000", node("::7", 8000)),
            ("http://[::ffff:127.0.0.1]:8000", node("::ffff:127.0.0.1", 8000)),
        ] {
            assert!(names_node(host, &at), "{host}");
        }
        // The gate that a session with accounts hands to the `ragon` it starts.
        assert!(names_node("https://spark-1.local:8000", &node("192.168.50.1", 8000)));
        for host in ["http://a.example", "https://b.example:8000", "http://b.example:8000", "http://u@a.example:8000", "http://a.example:8000/x", "a.example", ""] {
            assert!(!names_node(host, &node("a.example", 8000)), "{host}");
        }
    }

    #[test]
    async fn a_sessions_commands_go_where_the_session_went_however_it_got_there() {
        crate::destination::without_vpn();
        // tracker #1491: every way to a primary, by whatever node.json says when the command runs.
        let info = |advert: &Advert| serde_json::json!({"node_id": advert.node.node, "name": advert.node.name, "follows": null});
        let (at, _) = machine(info(&spark1())).await;
        let (other, _) = machine(info(&spark2())).await;
        let searches = |advert: Advert| Advert { cluster: "office".into(), node: Node { search_port: Some(8899), ..advert.node.clone() }, ..advert };
        let (up, _) = up_and_off(&searches(spark1()), &at);
        let (lab, _) = up_and_off(&spark2(), &other);
        // Its advert still says that it is stopped, and its new port already answers.
        let late = stopped(up.clone());
        let here = up.node.clone();
        let port = Node { model_port: free_port(), ..here.clone() };
        let address = Node { address: "127.0.0.2".into(), model_port: free_port(), ..here.clone() };
        let none = Inputs::default;
        let knows = |node: &Node| Inputs { remembered: Some(node.clone()), ..none() };
        let pinned = |name: &str| Inputs { pinned: Some(name.into()), ..none() };
        let on_a_node = |node: &Node| Inputs { is_node: true, primary: Some(OFFICE.into()), ..knows(node) };
        let typed = |inputs: Inputs| Inputs { configured: Some(here.model_url()), ..inputs };
        // tracker #1595: the same address, written otherwise.
        let spelled = |inputs: Inputs| Inputs { configured: Some(format!("http://127.1:{}", here.model_port)), ..inputs };
        let (seen, coming) = (vec![vec![up.clone()]], vec![vec![late.clone()]]);
        let after = |then: &Advert| vec![vec![], vec![then.clone()]];
        // The case, what the session starts with, what is so from its second look on, what it sees.
        let cases: Vec<(&str, Inputs, Inputs, Vec<Vec<Advert>>)> = vec![
            ("found at the saved port", knows(&here), knows(&here), seen.clone()),
            ("found at another port", knows(&port), knows(&port), seen.clone()),
            ("found at another address", knows(&address), knows(&address), seen.clone()),
            ("found at another port, said to be stopped", knows(&port), knows(&port), coming.clone()),
            ("back at another port, said to be stopped", knows(&port), knows(&port), after(&late)),
            ("back at another address, said to be stopped", knows(&address), knows(&address), after(&late)),
            ("back at another port", knows(&port), knows(&port), after(&up)),
            ("back while another machine was chosen", knows(&port), knows(&lab.node), after(&up)),
            ("back while the saved one was forgotten", knows(&port), none(), after(&late)),
            ("the only one", none(), none(), seen.clone()),
            ("the only one, said to be stopped", none(), none(), coming.clone()),
            ("the least loaded", none(), none(), vec![vec![up.clone(), lab.clone()]]),
            ("at its last address", knows(&here), knows(&here), vec![vec![]]),
            ("back at an address saved meanwhile", knows(&port), knows(&here), vec![vec![]]),
            ("pinned by its name", pinned("spark-1"), pinned("spark-1"), seen.clone()),
            ("pinned by its cluster's name", pinned("office"), pinned("office"), seen.clone()),
            ("this node's primary", on_a_node(&lab.node), on_a_node(&lab.node), seen.clone()),
            ("this node's primary, said to be stopped", on_a_node(&port), on_a_node(&port), after(&late)),
            ("typed, and remembered", typed(knows(&here)), typed(knows(&here)), vec![vec![]]),
            ("typed in another spelling", spelled(knows(&here)), spelled(knows(&here)), vec![vec![]]),
            (
                "typed, and the outer session's",
                typed(Inputs { session: Some(here.clone()), ..knows(&lab.node) }),
                typed(knows(&lab.node)),
                vec![vec![]],
            ),
        ];
        let mut astray = Vec::new();
        for (case, first, later, browses) in cases {
            HANDED_ON.take();
            let (host, said) = session_between(&first, &later, browses, NOTHING, || {}).await;
            let host = host.expect(case);
            assert_eq!(waits(&said), usize::from(case.starts_with("back") || case.ends_with("primary, said to be stopped")), "{case}: {said:?}");
            let went = [&here, &lab.node].into_iter().find(|node| names_node(&host, node)).expect(case);
            let handed = HANDED_ON.take();
            for (says, record) in [("the same", Some(&here)), ("another port", Some(&port)), ("another address", Some(&address)), ("another machine", Some(&lab.node)), ("nothing", None)] {
                if command_goes_to(handed.last(), &first, record) != Some((went.model_url(), went.search_url())) {
                    astray.push(format!("{case}; node.json says {says}"));
                }
            }
        }
        assert!(astray.is_empty(), "{} commands went elsewhere:\n{}", astray.len(), astray.join("\n"));
    }

    #[test]
    fn a_session_over_the_vpn_sends_its_commands_over_it_too() {
        // tracker #1594: whoever listens at the address the primary has at home is not asked.
        let remote = format!("{}{OFFICE}.vpn.example", locator::OVERLAY_PREFIX);
        let saved = Node { remote, remote_management: "vpn.example".into(), search_port: Some(8899), ..spark1().node };
        let inputs = |node: &Node| Inputs { remembered: Some(node.clone()), overlay: true, netbird_connected: true, ..Inputs::default() };
        let told = |saved: &Node| match resolve(&inputs(saved), &Fixed::new(Vec::new())) {
            Resolution::Overlay { node } => for_commands(&node, &inputs(saved)),
            other => panic!("{other:?}"),
        };
        assert_eq!(told(&saved).remote_management, "vpn.example");
        // By that name in a setting, or found at an address that turned out to be on the VPN, too.
        let host = format!("https://{}:8000", saved.remote);
        assert_eq!(reached_at(&saved, &host), saved.via_overlay());
        assert_eq!(reached_at(&saved, "https://spark-1.local:8000"), saved);
        let handed = Some(told(&saved));
        // The outer session's pin by name, too; and whatever node.json says by then.
        for pinned in [None, Some("spark-1".to_string()), Some("office".to_string())] {
            let inputs = Inputs { pinned, ..inputs(&saved) };
            for record in [Some(&saved), Some(&spark2().node), None] {
                let up = command_with(Some(&handed), &inputs, record, |_| true, || true).unwrap();
                assert_eq!(up.search_url().unwrap(), format!("http://{}:8899", saved.remote));
                let down = command_with(Some(&handed), &inputs, record, |_| true, || false).unwrap();
                assert!(down.leads_nowhere() && down.name.contains("spark-1") && down.name.contains("VPN"), "{down:?}");
                assert_eq!(down.search_port, Some(8899), "never this machine's own search");
            }
        }
        // Chosen again in another window during the wait: still the session's machine.
        let moved = Inputs { instead: Some(spark2().node), ..inputs(&saved) };
        assert_eq!(for_commands(&saved.via_overlay(), &moved), saved.via_overlay());
        // Known by that name alone, it has no other address.
        assert_eq!(told(&saved.via_overlay()), saved.via_overlay());
        // Found at home, it keeps what no advert says, and its address there.
        let home = for_commands(&spark1().node, &inputs(&saved));
        assert_eq!((home.remote_management.as_str(), &home.address), ("vpn.example", &saved.address));
    }

    /// A port that refuses connections until the test listens there, and that no test beside this
    /// one can get: it stays taken, until the test's thread ends, by one end of a connection whose
    /// listener is closed. (A port that is only bound answers nothing at all on macOS.)
    fn free_port() -> u16 {
        thread_local! {
            static HELD: RefCell<Vec<(std::net::TcpStream, std::net::TcpStream)>> = const { RefCell::new(Vec::new()) };
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // Windows lets nobody listen on a port that is still in use: there it is only given back.
        if cfg!(windows) {
            return address.port();
        }
        let near = std::net::TcpStream::connect(address).unwrap();
        let far = listener.accept().unwrap().0;
        HELD.with_borrow_mut(|held| held.push((near, far)));
        address.port()
    }

    /// `advert` without its id.
    fn nameless(advert: &Advert) -> Advert {
        Advert { node: Node { node: String::new(), ..advert.node.clone() }, ..advert.clone() }
    }

    fn waits(said: &[String]) -> usize {
        said.iter().filter(|line| line.contains("Waiting for the primary")).count()
    }

    #[test]
    async fn a_choice_made_in_another_window_does_not_redirect_a_session_that_waits() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let (other, asked) = machine(serde_json::Value::Null).await;
        let (up, off) = up_and_off(&spark1(), &at);
        let (lab, _) = up_and_off(&spark2(), &other);
        let remembers = |node: &Node| Inputs { remembered: Some(node.clone()), ..Inputs::default() };
        let by_address = |node: &Node| Node { address: node.address.clone(), model_port: node.model_port, ..Node::default() };
        // `ragon node use B` with B's advert, and by B's address alone.
        for later in [remembers(&lab.node), remembers(&by_address(&other))] {
            for (up, off) in [(up.clone(), off.clone()), (nameless(&up), nameless(&off))] {
                HANDED_ON.take();
                let browses = vec![vec![off], vec![lab.clone()], vec![lab.clone(), up]];
                let (host, said) = session_between(&Inputs::default(), &later, browses, NOTHING, || {}).await;
                assert_eq!(host.unwrap(), at.model_url(), "{later:?}");
                assert_eq!(waits(&said), 1, "{said:?}");
                assert_eq!(HANDED_ON.take().len(), 1, "the session's own commands are told of it");
            }
            // Only where its address was saved alone is it asked who it is, and nothing else.
            let alone = later.remembered.as_ref().is_some_and(|node| node.node.is_empty());
            let asked = std::mem::take(&mut *asked.lock().unwrap());
            assert!(asked.iter().all(|path| alone && path == "/ragon/v1/info"), "another primary was asked: {asked:?}");
        }
        // This machine leaves its cluster, or its saved address is edited.
        let on_a_node = Inputs { is_node: true, primary: Some(spark1().node.node), ..Inputs::default() };
        let alone = Inputs { is_node: true, ..Inputs::default() };
        let edited = Inputs { configured: Some(other.model_url()), saved: true, ..Inputs::default() };
        for later in [alone, edited] {
            let (host, _) = session_between(&on_a_node, &later, vec![vec![], vec![lab.clone()], vec![up.clone()]], &other.model_url(), || {}).await;
            assert_eq!(host.unwrap(), at.model_url(), "{later:?}");
        }
        assert!(asked.lock().unwrap().is_empty(), "another primary was asked: {asked:?}");
    }

    #[test]
    async fn a_primary_known_by_its_address_alone_is_waited_for_there() {
        let (other, asked) = machine(serde_json::Value::Null).await;
        let (lab, _) = up_and_off(&spark2(), &other);
        let changed = Inputs { remembered: Some(lab.node.clone()), ..Inputs::default() };
        for same in [true, false] {
            let away = Node { address: "127.0.0.1".into(), model_port: free_port(), ..Node::default() };
            let first = Inputs { remembered: Some(away.clone()), ..Inputs::default() };
            let later = if same { &first } else { &changed };
            let back = || drop(machine_at(away.model_port, serde_json::Value::Null));
            let (host, said) = session_between(&first, later, vec![vec![lab.clone()]], NOTHING, back).await;
            assert_eq!(host.unwrap(), away.model_url());
            assert_eq!(said[0], waits_for("127.0.0.1", AWAY));
        }
        assert!(asked.lock().unwrap().is_empty(), "another primary was asked: {asked:?}");
    }

    #[test]
    async fn a_primary_that_comes_back_without_an_advert_is_found_at_its_address() {
        crate::destination::without_vpn();
        let (other, asked) = machine(serde_json::Value::Null).await;
        let (lab, _) = up_and_off(&spark2(), &other);
        let uses_lab = Inputs { remembered: Some(lab.node.clone()), ..Inputs::default() };
        let seen = |advert: Advert| vec![vec![stopped(advert)], vec![lab.clone()]];
        for case in ["remembered", "another remembered since", "seen", "seen without an id", "pinned"] {
            let node = Node { address: "127.0.0.1".into(), model_port: free_port(), ..spark1().node };
            let advert = Advert { addresses: vec![node.address.clone()], node: node.clone(), ..spark1() };
            let remembers = Inputs { remembered: Some(node.clone()), ..Inputs::default() };
            let pinned = Inputs { pinned: Some("spark-1".into()), ..Inputs::default() };
            let (first, later, browses) = match case {
                "remembered" => (remembers.clone(), remembers, vec![vec![], vec![lab.clone()]]),
                "another remembered since" => (remembers, uses_lab.clone(), vec![vec![], vec![lab.clone()]]),
                "seen" => (Inputs::default(), Inputs::default(), seen(advert)),
                "seen without an id" => (Inputs::default(), Inputs::default(), seen(nameless(&advert))),
                _ => (pinned.clone(), pinned, seen(advert)),
            };
            let back = || drop(machine_at(node.model_port, serde_json::json!({"node_id": node.node, "name": "spark-1", "follows": null})));
            let (host, said) = session_between(&first, &later, browses, NOTHING, back).await;
            assert_eq!(host.unwrap(), node.model_url(), "{case}");
            assert_eq!(waits(&said), 1, "{case}: {said:?}");
        }
        assert!(asked.lock().unwrap().is_empty(), "another primary was asked: {asked:?}");
    }

    #[test]
    async fn another_machine_at_the_address_of_the_one_waited_for_is_not_used() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let (lab, _) = up_and_off(&spark2(), &at);
        let id = spark2().node.node;
        // A node, a primary without accounts, and each where only the name of the first is known.
        for info in [
            serde_json::json!({"node_id": id, "name": "spark-2", "primary_id": OFFICE}),
            serde_json::json!({"node_id": id, "name": "spark-2", "primary_id": id, "accounts": false}),
        ] {
            for named_only in [false, true] {
                let port = free_port();
                let node = Node { address: "127.0.0.1".into(), model_port: port, ..spark1().node };
                let gone = Advert { addresses: vec![node.address.clone()], node, ..spark1() };
                let (back, _) = up_and_off(&spark1(), &at);
                let (gone, back) = if named_only { (nameless(&gone), nameless(&back)) } else { (gone, back) };
                let inputs = if named_only { Inputs::default() } else { Inputs { remembered: Some(gone.node.clone()), ..Inputs::default() } };
                let heir = std::sync::Mutex::new(None);
                let takes_over = || *heir.lock().unwrap() = Some(machine_at(port, info.clone()).1);
                let browses = vec![vec![stopped(gone)], vec![], vec![lab.clone()], vec![back]];
                let (host, _) = session(&inputs, browses, NOTHING, takes_over).await;
                assert_eq!(host.unwrap(), at.model_url(), "{info} {named_only}");
                let asked = heir.lock().unwrap().take().unwrap();
                let asked = asked.lock().unwrap();
                assert!(!asked.is_empty() && asked.iter().all(|path| path == "/ragon/v1/info"), "{info} {named_only}: {asked:?}");
            }
        }
    }

    #[test]
    async fn a_primary_known_by_its_name_is_not_taken_for_a_cluster_of_that_name() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let (other, asked) = machine(serde_json::Value::Null).await;
        let (up, off) = up_and_off(&nameless(&spark1()), &at);
        let (lab, _) = up_and_off(&spark2(), &other);
        let lab = Advert { cluster: "spark-1".into(), ..lab };
        let (host, _) = session(&Inputs::default(), vec![vec![off], vec![lab.clone()], vec![lab, up]], NOTHING, || {}).await;
        assert_eq!(host.unwrap(), at.model_url());
        assert!(asked.lock().unwrap().is_empty(), "another primary was asked: {asked:?}");
    }

    #[test]
    async fn two_machines_that_claim_to_be_the_one_waited_for_end_the_wait_with_the_question() {
        crate::destination::without_vpn();
        let twin = |last: &str| Advert { addresses: vec![last.into()], node: Node { address: last.into(), ..spark1().node }, ..spark1() };
        let away = Node { address: "127.0.0.1".into(), model_port: free_port(), ..spark1().node };
        let remembers = Inputs { remembered: Some(away), ..Inputs::default() };
        let twins = vec![twin("192.168.50.8"), twin("192.168.50.9")];
        let (host, _) = session(&remembers, vec![vec![], twins], NOTHING, || {}).await;
        let error = host.unwrap_err().to_string();
        assert!(error.contains("say they are the primary") && error.contains("ragon node use <address>"), "{error}");
        // Without an id it is the name that two answer to.
        let off = Advert { addresses: vec!["127.0.0.1".into()], node: Node { address: "127.0.0.1".into(), model_port: free_port(), ..nameless(&spark1()).node }, ..spark1() };
        let namesakes = vec![nameless(&twin("192.168.50.8")), nameless(&twin("192.168.50.9"))];
        let (host, _) = session(&Inputs::default(), vec![vec![stopped(off)], namesakes], NOTHING, || {}).await;
        let error = host.unwrap_err().to_string();
        assert!(error.contains("2 nodes answer to this name"), "{error}");
    }

    #[test]
    async fn a_waiting_session_finds_its_primary_however_it_comes_back() {
        // With an id or by name; with an advert or none; where it was, or at a new address that nobody
        // saved, or that another window saved with all it knows or, as without an advert, alone.
        for (id, advertised, place) in [true, false].into_iter().flat_map(|id| {
            [true, false].into_iter().flat_map(move |advertised| ["same", "new", "saved", "saved alone"].map(|place| (id, advertised, place)))
        }) {
            if !advertised && place == "new" {
                continue; // a_primary_at_an_address_that_nothing_names_is_waited_for
            }
            let case = format!("id {id}, advert {advertised}, {place}");
            let (other, asked) = machine(serde_json::Value::Null).await;
            let (lab, _) = up_and_off(&spark2(), &other);
            let info = serde_json::json!({"node_id": spark1().node.node, "name": "spark-1", "follows": null});
            let old = Node { address: "127.0.0.1".into(), model_port: free_port(), ..spark1().node };
            let new = if place == "same" { old.clone() } else { Node { model_port: machine(info.clone()).await.0.model_port, ..old.clone() } };
            let at = |node: &Node| Advert { addresses: vec![node.address.clone()], node: node.clone(), ..spark1() };
            let shown = |advert: Advert| if id { advert } else { nameless(&advert) };
            let later = Inputs {
                remembered: match place {
                    "saved" => Some(shown(at(&new)).node),
                    "saved alone" => Some(Node { address: new.address.clone(), model_port: new.model_port, ..Node::default() }),
                    _ => None,
                },
                ..Inputs::default()
            };
            let mut browses = vec![vec![stopped(shown(at(&old)))], vec![lab.clone()]];
            if advertised {
                browses.push(vec![lab, shown(at(&new))]);
            }
            let back = || {
                if place == "same" {
                    drop(machine_at(old.model_port, info.clone()));
                }
            };
            let (host, said) = session_between(&Inputs::default(), &later, browses, NOTHING, back).await;
            assert_eq!(host.expect(&case), new.model_url(), "{case}");
            assert_eq!(waits(&said), 1, "{case}: {said:?}");
            assert!(asked.lock().unwrap().is_empty(), "{case}: another primary was asked: {asked:?}");
        }
    }

    #[test]
    async fn a_primary_at_an_address_that_nothing_names_is_waited_for() {
        // It is back at a new address, without an advert, and nobody saved that address.
        for id in [true, false] {
            let (_, asked) = machine(serde_json::json!({"node_id": spark1().node.node, "name": "spark-1", "follows": null})).await;
            let old = Node { address: "127.0.0.1".into(), model_port: free_port(), ..spark1().node };
            let off = stopped(Advert { addresses: vec![old.address.clone()], node: old, ..spark1() });
            let browser = Changing(vec![vec![if id { off } else { nameless(&off) }], vec![spark2()]], std::cell::Cell::new(0));
            let looks = std::sync::atomic::AtomicUsize::new(0);
            let said = std::sync::Mutex::new(Vec::new());
            let say = |line: &str| said.lock().unwrap().push(line.to_string());
            let over = || looks.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 4;
            let wait = Wait { every: Duration::from_millis(1), say: &say, over: &over };
            let ended = session_host_with(Inputs::default, &browser, NOTHING, false, &wait).await.unwrap_err();
            assert_eq!((ended.to_string().as_str(), browser.1.get()), (CLIENT_LEFT, 5), "{id}: it waits until its client leaves");
            assert_eq!(waits(&said.into_inner().unwrap()), 1, "{id}");
            assert!(asked.lock().unwrap().is_empty(), "{id}: {asked:?}");
        }
    }

    #[test]
    async fn an_address_saved_in_another_window_is_tried_beside_the_last_one() {
        crate::destination::without_vpn();
        // tracker #1465: remembered, off, and saved at a new address while the session waits.
        let id = spark1().node.node;
        let lab = spark2().node.node;
        let says = |id: &str, name: &str| serde_json::json!({"node_id": id, "name": name, "primary_id": id, "accounts": name == "spark-2"});
        let remembers = |node: &Node| Inputs { remembered: Some(node.clone()), ..Inputs::default() };
        let (new, _) = machine(says(&id, "spark-1")).await;
        let new = Node { address: new.address, model_port: new.model_port, ..spark1().node };
        let known = |node: &Node, id: bool| if id { node.clone() } else { Node { node: String::new(), ..node.clone() } };
        for with_id in [true, false] {
            // Nothing is at the old address, or another primary, which would be the user's question.
            for taken in [false, true] {
                let old = Node { model_port: free_port(), ..new.clone() };
                let heir = || {
                    if taken {
                        drop(machine_at(old.model_port, says(&lab, "spark-2")));
                    }
                };
                let (host, said) = session_between(&remembers(&known(&old, with_id)), &remembers(&known(&new, with_id)), vec![vec![]], NOTHING, heir).await;
                assert_eq!(host.unwrap(), new.model_url(), "{with_id} {taken}");
                assert_eq!(waits(&said), 1, "{said:?}");
            }
        }
        // It comes back where it was: the session's own commands are told, as the saved address is dead.
        // The saved one differs in its address, or in its port alone (tracker #1491).
        for address in ["127.0.0.2", "127.0.0.1"] {
            HANDED_ON.take();
            let old = Node { model_port: free_port(), ..new.clone() };
            let dead = Node { address: address.into(), model_port: free_port(), ..new.clone() };
            let back = || drop(machine_at(old.model_port, says(&id, "spark-1")));
            let (host, _) = session_between(&remembers(&old), &remembers(&dead), vec![vec![]], NOTHING, back).await;
            assert_eq!((host.unwrap(), handed_on()), (old.model_url(), vec![(id.clone(), old.model_url())]), "{address}");
        }
    }

    #[test]
    async fn an_address_saved_alone_is_used_only_where_the_primary_says_it_is_there() {
        let (at, _) = machine(serde_json::Value::Null).await;
        let (back, _) = up_and_off(&spark1(), &at);
        for info in [
            serde_json::json!({"node_id": spark2().node.node, "name": "spark-2", "accounts": true}),
            serde_json::json!({"node_id": spark2().node.node, "name": "spark-2", "primary_id": OFFICE}),
            serde_json::Value::Null,
        ] {
            for id in [true, false] {
                let (other, asked) = machine(info.clone()).await;
                let old = Node { address: "127.0.0.1".into(), model_port: free_port(), ..spark1().node };
                let shown = |advert: Advert| if id { advert } else { nameless(&advert) };
                let off = shown(Advert { addresses: vec![old.address.clone()], node: old, ..spark1() });
                let later = Inputs { remembered: Some(other), ..Inputs::default() };
                let browses = vec![vec![stopped(off)], vec![], vec![], vec![shown(back.clone())]];
                let (host, _) = session_between(&Inputs::default(), &later, browses, NOTHING, || {}).await;
                assert_eq!(host.unwrap(), at.model_url(), "{info} {id}");
                let asked = asked.lock().unwrap();
                assert!(asked.iter().all(|path| path == "/ragon/v1/info"), "{info} {id}: {asked:?}");
            }
        }
    }

    #[test]
    async fn clusters_named_like_a_primary_without_an_id_do_not_end_the_wait() {
        // tracker #1466: two unrelated clusters carry the machine's name.
        let (at, _) = machine(serde_json::Value::Null).await;
        let (other, asked) = machine(serde_json::Value::Null).await;
        let (up, off) = up_and_off(&nameless(&spark1()), &at);
        let (lab, _) = up_and_off(&spark2(), &other);
        let lab = Advert { cluster: "spark-1".into(), ..lab };
        let mut attic = lab.clone();
        attic.node = Node { node: "33333333-3333-4333-8333-333333333333".into(), name: "spark-3".into(), ..attic.node };
        let browses = vec![vec![off], vec![lab.clone(), attic.clone()], vec![lab, attic, up]];
        let (host, said) = session(&Inputs::default(), browses, NOTHING, || {}).await;
        assert_eq!(host.unwrap(), at.model_url());
        assert_eq!(waits(&said), 1, "{said:?}");
        assert!(asked.lock().unwrap().is_empty(), "another primary was asked: {asked:?}");
    }

    #[test]
    fn of_two_with_its_id_or_name_the_one_at_an_address_known_for_it_is_taken() {
        let twin = |last: &str| Advert { addresses: vec![last.into()], node: Node { address: last.into(), ..spark1().node }, ..spark1() };
        for id in [true, false] {
            let shown = |last: &str| if id { twin(last) } else { nameless(&twin(last)) };
            let twins = Fixed::new(vec![shown("192.168.50.8"), shown("192.168.50.9")]);
            let taken = |inputs: &Inputs, last: &str| match look_again(inputs, &twins, &Down::known(&shown(last).node, String::new())) {
                Resolution::Found { advert, .. } => advert.node.address,
                other => panic!("{id}: {other:?}"),
            };
            // Where it was last, where another window saved it, and the one that is pinned.
            assert_eq!(taken(&Inputs::default(), "192.168.50.9"), "192.168.50.9");
            let saved = Inputs { instead: Some(shown("192.168.50.9").node), ..Inputs::default() };
            assert_eq!(taken(&saved, "192.168.50.7"), "192.168.50.9");
            let pinned = Inputs { pinned: Some("192.168.50.9".into()), ..Inputs::default() };
            assert_eq!(taken(&pinned, "192.168.50.7"), "192.168.50.9");
        }
    }

    #[test]
    fn a_wait_keeps_the_choice_it_was_started_with() {
        let remembers = |node: Node| Inputs { remembered: Some(node), ..Inputs::default() };
        let waited = Down::known(&spark1().node, String::new());
        // Another one is remembered: kept aside, so that it is not overwritten.
        let kept = still(&remembers(spark1().node), remembers(spark2().node), &waited);
        assert_eq!((kept.remembered, kept.instead), (Some(spark1().node), Some(spark2().node)));
        // The same one is, at another address and over the VPN, or for the first time: that is news of it.
        let moved = Node { address: "192.168.50.77".into(), ..spark1().node };
        for started in [remembers(spark1().node), Inputs::default()] {
            let kept = still(&started, Inputs { overlay: true, ..remembers(moved.clone()) }, &waited);
            assert_eq!((kept.remembered, kept.instead, kept.overlay), (Some(moved.clone()), None, true));
        }
        // It was forgotten.
        assert_eq!(still(&remembers(spark1().node), Inputs::default(), &waited).remembered, Some(spark1().node));
        // A saved address that is edited, and one that is new.
        let saved = |host: &str| Inputs { configured: Some(host.into()), saved: true, ..Inputs::default() };
        let host = "http://192.0.2.7:9000";
        let silent = Down::away(host, String::new());
        let kept = still(&saved(host), saved("http://192.0.2.8:9000"), &silent);
        assert_eq!(look_again(&kept, &Fixed::new(vec![spark2()]), &silent), Resolution::Host(host.into()));
        assert_eq!(still(&remembers(spark1().node), saved(host), &waited).configured, None);
    }

    #[test]
    fn a_primary_reached_over_the_vpn_is_waited_for_there_and_on_this_network() {
        let node = enrolled();
        let over = Down::known(&node.via_overlay(), String::new());
        let up = Inputs { remembered: Some(node.clone()), overlay: true, netbird_connected: true, ..Inputs::default() };
        let lab = Fixed::new(vec![spark2()]);
        assert_eq!(look_again(&up, &lab, &over), Resolution::Overlay { node: node.via_overlay() });
        // The VPN client stops during the wait: this network is looked at, and its last address there.
        let off = Inputs { overlay: false, netbird_connected: false, ..up.clone() };
        assert_eq!(look_again(&off, &lab, &over), Resolution::Places(vec![Place { node: node.clone(), unnamed: false }]));
        // Known by its VPN name only, it has no address here, and that name is not looked up.
        let named_only = Inputs { remembered: Some(node.via_overlay()), ..off };
        assert_eq!(look_again(&named_only, &lab, &over), Resolution::Down(over.clone()));
        // Its VPN name as the saved address stays the way to it.
        let host = node.via_overlay().model_url();
        let saved = Inputs { configured: Some(host.clone()), saved: true, ..up };
        assert_eq!(look_again(&saved, &lab, &over), Resolution::Host(host));
    }

    #[test]
    fn a_primary_seen_at_a_new_address_during_the_wait_is_tried_there() {
        // It was seen there with its model server stopped, which is not remembered.
        let seen = Node { address: "192.168.50.77".into(), ..spark1().node };
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let waited = Down::known(&seen, String::new());
        let known = [seen.clone(), spark1().node].map(|node| Place { node, unnamed: false });
        assert_eq!(look_again(&inputs, &Fixed::new(vec![spark2()]), &waited), Resolution::Places(known.to_vec()));
        // That address is now a node's: nothing is asked of it.
        let only_there = Inputs { remembered: Some(seen.clone()), ..Inputs::default() };
        let heir = Advert { addresses: vec![seen.address.clone()], follows: Some(OFFICE.into()), behind: true, ..spark2() };
        assert_eq!(look_again(&only_there, &Fixed::new(vec![heir]), &waited), Resolution::Down(waited.clone()));
        // Back, it is remembered at its new address, in one line.
        let back = Advert { addresses: vec![seen.address.clone()], node: seen, ..spark1() };
        let note = Some("Node spark-1 is now at 192.168.50.77.".to_string());
        assert_eq!(look_again(&inputs, &Fixed::new(vec![back.clone()]), &waited), Resolution::Found { advert: back, remember: true, note });
    }

    #[test]
    async fn a_primary_with_accounts_at_the_address_of_the_one_waited_for_is_the_users_question() {
        // `auth::secure_gate` asks it, as at a first look; a primary that cannot be asked about is not used.
        let id = spark2().node.node;
        for accounts in [true, false] {
            let (at, _) = machine(serde_json::json!({"node_id": id, "name": "spark-2", "primary_id": id, "accounts": accounts})).await;
            let node = Node { address: at.address, model_port: at.model_port, ..spark1().node };
            let waited = Down::known(&node, String::new());
            let there = Resolution::LastAddress { node, note: None };
            let end = confirmed(there.clone(), &Inputs::default(), &Fixed::new(Vec::new()), Some(&waited)).await;
            assert_eq!(end, if accounts { there } else { Resolution::Down(waited) });
        }
    }

    #[test]
    fn of_several_that_claim_the_id_the_pinned_one_or_the_known_address_is_taken_and_a_node_leads_on() {
        let twin = |last: &str| Advert { addresses: vec![last.into()], node: Node { address: last.into(), ..spark1().node }, ..spark1() };
        let (eight, nine) = (twin("192.168.50.8"), twin("192.168.50.9"));
        let twins = Fixed::new(vec![eight.clone(), nine.clone()]);
        let pinned = Inputs { pinned: Some("192.168.50.9".into()), ..Inputs::default() };
        let back = |advert: &Advert| Resolution::Found { advert: advert.clone(), remember: false, note: None };
        assert_eq!(look_again(&pinned, &twins, &Down::known(&eight.node, String::new())), back(&nine));
        let by_name = Inputs { pinned: Some("spark-1".into()), ..Inputs::default() };
        assert_eq!(look_again(&by_name, &twins, &Down::known(&eight.node, String::new())), back(&eight));
        // The one waited for joined another cluster meanwhile: that cluster's primary is its primary now.
        let joined = Advert { follows: Some(spark2().node.node), behind: true, ..eight.clone() };
        let led_on = look_again(&by_name, &Fixed::new(vec![joined, spark2()]), &Down::known(&eight.node, String::new()));
        assert_eq!(led_on, Resolution::Found { advert: spark2(), remember: false, note: Some(moved_note("spark-1", &spark2())) });
    }

    #[test]
    fn a_machine_remembered_during_the_wait_does_not_take_its_place() {
        let waited = Down { node: Node { node: OFFICE.into(), ..Node::default() }, ..Down::away("spark-1", String::new()) };
        let inputs = Inputs { remembered: Some(spark2().node), ..Inputs::default() };
        assert_eq!(look_again(&inputs, &Fixed::new(vec![spark2()]), &waited), Resolution::Down(waited.clone()));
        // Back, it is used, and what was remembered meanwhile stays.
        let back = look_again(&inputs, &Fixed::new(vec![spark2(), spark1()]), &waited);
        assert_eq!(back, Resolution::Found { advert: spark1(), remember: false, note: None });
    }

    #[test]
    async fn a_primary_that_refuses_is_not_waited_for_as_one_that_is_away() {
        // The wait for the model, which comes next, ends with what the server says.
        let host = crate::tests::stand_in(&[("/v1/models", "403 Forbidden", "{}")]);
        let port = host.rsplit_once(':').unwrap().1.parse().unwrap();
        for state in ["ready", "stopped"] {
            let primary = Advert { node: Node { address: "127.0.0.1".into(), model_port: port, ..spark1().node }, state: state.into(), ..spark1() };
            let inputs = Inputs { remembered: Some(primary.node.clone()), ..Inputs::default() };
            let (found, said) = session(&inputs, vec![vec![primary]], NOTHING, || {}).await;
            assert_eq!(found.unwrap(), host, "{state}");
            assert!(said.iter().all(|line| !line.contains("Waiting")), "{said:?}");
        }
    }

    #[test]
    async fn what_waiting_does_not_mend_ends_a_session_at_once() {
        crate::destination::without_vpn();
        let every = two_clusters();
        let mut mute = every[1].clone();
        mute.follows = Some(String::new());
        let mut twin = every[0].clone();
        twin.node.address = "192.168.50.9".into();
        let on_a_node = Inputs { is_node: true, primary: Some(OFFICE.into()), ..Inputs::default() };
        let pinned = Inputs { pinned: Some("nowhere".into()), ..Inputs::default() };
        for (inputs, found, words) in [
            (Inputs::default(), vec![mute], "does not say which primary"),
            (on_a_node, vec![every[0].clone(), twin], "say they are the primary"),
            (pinned, every, "no such node"),
            (Inputs::default(), vec![], "ragon node use"),
        ] {
            let (host, said) = session(&inputs, vec![found], NOTHING, || {}).await;
            let error = host.unwrap_err().to_string();
            assert!(error.contains(words), "{error}");
            assert!(said.iter().all(|line| !line.contains("Waiting")), "{said:?}");
        }
    }

    #[test]
    async fn a_model_server_on_this_machine_is_not_waited_for_here() {
        // The wait for a cold load is the caller's, and a single machine keeps it as it was.
        let local = Inputs { configured: Some(NOTHING.into()), ..Inputs::default() };
        let (host, said) = session(&local, vec![vec![]], NOTHING, || {}).await;
        assert_eq!((host.unwrap().as_str(), said.len()), (NOTHING, 0));
    }

    #[test]
    async fn a_session_whose_client_left_stops_waiting() {
        let wait = Wait { every: Duration::from_millis(1), say: &|_| {}, over: &|| true };
        let found = Fixed::new(vec![two_clusters()[1].clone()]);
        let left = session_host_with(Inputs::default, &found, NOTHING, false, &wait).await.unwrap_err();
        assert!(left.to_string().contains("left while it waited"), "{left}");
    }

    /// What `poll` of macOS 27.2 answers for a pipe and for a socket: nothing to one who asks for nothing.
    #[cfg(unix)]
    fn macos_poll(closed: bool, unread: bool) -> impl Fn(&mut libc::pollfd) -> libc::c_int {
        move |input| {
            let data = if unread || closed { libc::POLLIN } else { 0 };
            let hangup = if closed && input.events != 0 { libc::POLLHUP } else { 0 };
            input.revents = (input.events & data) | hangup;
            libc::c_int::from(input.revents != 0)
        }
    }

    #[cfg(unix)]
    #[test]
    async fn a_client_that_left_is_noticed_with_the_poll_of_macos() {
        for unread in [false, true] {
            assert!(other_end_closed(0, macos_poll(true, unread)), "closed, unread data: {unread}");
            assert!(!other_end_closed(0, macos_poll(false, unread)), "open, unread data: {unread}");
        }
    }

    #[cfg(unix)]
    #[test]
    async fn only_a_closed_other_end_is_a_client_that_left_and_its_data_stays_unread() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        fn check(mut ours: impl Read + AsRawFd, mut theirs: impl Write, kind: &str) {
            let fd = ours.as_raw_fd();
            let left = || input_ended(fd);
            assert!(!left(), "{kind}: open");
            theirs.write_all(b"request").unwrap();
            assert!(!left(), "{kind}: open, unread data");
            drop(theirs);
            assert!(left(), "{kind}: closed, unread data");
            let mut data = String::new();
            ours.read_to_string(&mut data).unwrap();
            assert_eq!(data, "request", "{kind}");
            assert!(left(), "{kind}: closed");
        }
        let (ours, theirs) = std::io::pipe().unwrap();
        check(ours, theirs, "pipe");
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        check(ours, theirs, "socket");
    }

    #[cfg(unix)]
    #[test]
    async fn a_client_that_finished_sending_and_still_reads_has_not_left() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        for request in ["", "request"] {
            let (mut ours, mut theirs) = std::os::unix::net::UnixStream::pair().unwrap();
            theirs.write_all(request.as_bytes()).unwrap();
            theirs.shutdown(std::net::Shutdown::Write).unwrap();
            assert!(!input_ended(ours.as_raw_fd()), "it waits for its answer, sent: {request:?}");
            ours.write_all(b"answer").unwrap();
            let mut answer = [0; 6];
            theirs.read_exact(&mut answer).unwrap();
            assert_eq!(&answer, b"answer");
            drop(theirs);
            assert!(input_ended(ours.as_raw_fd()), "closed, sent: {request:?}");
            let mut data = String::new();
            ours.read_to_string(&mut data).unwrap();
            assert_eq!(data, request);
        }
    }

    #[cfg(unix)]
    #[test]
    async fn a_fifo_whose_last_writer_closed_is_a_client_that_left() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input");
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: a valid path that ends in a zero byte.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut ours = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&path).unwrap();
        let fd = ours.as_raw_fd();
        let writer = || std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        let (mut theirs, other) = (writer(), writer());
        assert!(!input_ended(fd), "open");
        drop(other);
        assert!(!input_ended(fd), "one writer is left");
        theirs.write_all(b"request").unwrap();
        assert!(!input_ended(fd), "open, unread data");
        drop(theirs);
        // macOS has no call that tells this one from an open FIFO.
        assert_eq!(input_ended(fd), !cfg!(target_os = "macos"), "closed, unread data");
        // The data alone: macOS forgets the end of a FIFO once a read has returned it.
        let mut data = [0; 7];
        ours.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"request");
        assert!(input_ended(fd) && input_ended(fd), "closed, and asked again");
        let _again = writer();
        assert!(!input_ended(fd), "a new writer");
    }

    #[test]
    async fn a_fifo_that_another_reader_empties_is_not_at_its_end() {
        use std::cell::Cell;
        // A FIFO of macOS: readable with data in it, or without a writer.
        let ended = |writer: bool, unread: usize, taken: bool| {
            let unread = Cell::new(unread);
            let readable = || {
                let answer = unread.get() > 0 || !writer;
                if taken {
                    unread.set(0);
                }
                answer
            };
            at_end(readable, || unread.get() == 0)
        };
        assert!(!ended(true, 7, true), "another reader took the data after select, and the writer is there");
        assert!(!ended(true, 7, false), "open, unread data");
        assert!(!ended(true, 0, false), "open");
        assert!(ended(false, 0, false), "closed");
    }

    #[cfg(target_os = "macos")]
    #[test]
    async fn an_anonymous_pipe_is_left_to_poll() {
        use std::os::fd::AsRawFd;
        let (ours, theirs) = std::io::pipe().unwrap();
        drop(theirs);
        assert!(!fifo_ended(ours.as_raw_fd()));
        assert!(input_ended(ours.as_raw_fd()));
    }

    #[test]
    async fn a_saved_address_of_a_node_leads_to_the_primary_and_a_typed_one_stays() {
        let every = two_clusters();
        let paired = |host: &str, saved: bool| Inputs {
            configured: Some(host.into()),
            saved,
            is_node: true,
            primary: Some("11111111-1111-4111-8111-111111111111".into()),
            ..Inputs::default()
        };
        for host in ["http://192.168.50.2:8000", "http://spark-2.local:8000", "http://localhost:8000", "http://127.0.0.1:8000"] {
            assert_eq!(used(resolve(&paired(host, true), &Fixed::new(every.clone()))), "11111111-1111-4111-8111-111111111111", "{host}");
            assert!(refusal(resolve(&paired(host, true), &Fixed::new(every[1..].to_vec()))).contains(ONLY_THE_PRIMARY), "{host}");
            let silent = Fixed::new(every.clone());
            assert_eq!(resolve(&paired(host, false), &silent), Resolution::Host(host.into()));
            assert!(silent.asked.borrow().is_empty(), "nothing is browsed for a typed address");
        }
        // Another cluster's node that claims the same address does not lead to that cluster.
        let mut stray = every[1].clone();
        stray.node.node = "44444444-4444-4444-8444-444444444444".into();
        stray.follows = Some("33333333-3333-4333-8333-333333333333".into());
        let shared: Vec<Advert> = std::iter::once(stray).chain(every.clone()).collect();
        assert_eq!(used(resolve(&paired("http://192.168.50.2:8000", true), &Fixed::new(shared))), "11111111-1111-4111-8111-111111111111");
        // The primary's own address, and a server that is no node, are used as they are saved.
        for host in ["http://192.168.50.1:8000", "http://192.0.2.7:9000"] {
            assert_eq!(resolve(&paired(host, true), &Fixed::new(every.clone())), Resolution::Host(host.into()));
        }
        // A machine that follows no primary itself does not browse for it.
        let client = Inputs { is_node: false, primary: None, ..paired("http://192.168.50.2:8000", true) };
        let silent = Fixed::new(every);
        assert!(matches!(resolve(&client, &silent), Resolution::Host(_)) && silent.asked.borrow().is_empty());
    }

    /// Tracker #1649: the node's own advert was not among those a browse returned, and its own saved
    /// address was then used as another machine's.
    #[test]
    async fn a_node_knows_its_own_saved_address_without_its_advert() {
        let every = two_clusters();
        let own: Vec<String> = ["192.168.50.2", "fd00::2", "spark-2.local"].map(String::from).into();
        let paired = |host: &str| Inputs { configured: Some(host.into()), saved: true, is_node: true, primary: Some(OFFICE.into()), own: own.clone(), ..Inputs::default() };
        for host in ["http://192.168.50.2:8000", "http://[fd00::2]:8000", "http://[::ffff:192.168.50.2]:8000", "http://[::ffff:127.0.0.2]:8000", "http://Spark-2.local:8000", "http://spark-2.local.:8000"] {
            assert_eq!(used(resolve(&paired(host), &Fixed::new(vec![every[0].clone()]))), OFFICE, "{host}");
            assert!(refusal(resolve(&paired(host), &Fixed::new(Vec::new()))).contains(ONLY_THE_PRIMARY), "{host}");
        }
        // The last one is another machine of the same first label (tracker #1704).
        for host in ["http://192.168.50.20:8000", "http://spark-20.local:8000", "http://spark-2.west.example:8000"] {
            assert_eq!(resolve(&paired(host), &Fixed::new(Vec::new())), Resolution::Host(host.into()));
        }
        // Another advert at the address ends the browse before the node's own is in.
        let first = Advert { addresses: vec!["192.168.50.2".into()], node: Node { address: "192.168.50.2".into(), ..every[3].node.clone() }, ..every[3].clone() };
        assert_eq!(after_answer(Some(&named("192.168.50.2")), std::slice::from_ref(&first)), Listen::Stop);
        assert!(refusal(resolve(&paired("http://192.168.50.2:8000"), &Fixed::new(vec![first]))).contains(ONLY_THE_PRIMARY));
    }

    #[test]
    fn a_saved_name_is_this_machines_only_when_it_leads_here() {
        let named = |saved: &str| own_names(Some(saved)).into_iter().any(|own| own == "localhost");
        assert!(named("http://localhost.:8000") && named("http://LocalHost:8000"));
        assert!(!own_names(Some("http://192.0.2.1:8000")).contains(&"192.0.2.1".to_string()), "an address is no name");
        // tracker #1704: another machine of the same first label. No name is looked up here but an address.
        assert!(leads_here("192.0.2.1", &["192.0.2.1".parse().unwrap()]));
        assert!(!leads_here("192.0.2.1", &["192.0.2.2".parse().unwrap()]));
    }

    #[test]
    async fn a_node_that_has_its_primarys_last_address_does_not_ask_itself() {
        let (primary, _) = machine(serde_json::Value::Null).await;
        let (own, asked) = machine(serde_json::Value::Null).await;
        let (office, _) = up_and_off(&two_clusters()[0], &primary);
        let last = Node { address: own.address.clone(), model_port: own.model_port, ..office.node.clone() };
        let inputs = Inputs { is_node: true, primary: Some(OFFICE.into()), remembered: Some(last), own: vec![own.address.clone()], ..Inputs::default() };
        let (host, said) = session(&inputs, vec![vec![], vec![], vec![office]], &own.model_url(), || {}).await;
        assert_eq!(host.unwrap(), primary.model_url());
        assert_eq!(said[0], waits_for("spark-1", AWAY));
        assert!(asked.lock().unwrap().is_empty(), "the node asked itself: {asked:?}");
    }

    #[test]
    fn a_child_is_told_that_its_host_was_saved() {
        let host = "http://192.168.50.2:8000";
        let inputs = |saved| Inputs { configured: Some(host.into()), saved, ..Inputs::default() };
        let names = |saved| configured_env(&inputs(saved)).into_iter().map(|(name, _)| name).collect::<Vec<_>>();
        assert_eq!(names(false), ["DREAMFERENCE_VLLM_HOST"]);
        assert_eq!(names(true), ["DREAMFERENCE_VLLM_HOST", SAVED_HOST_ENV]);
        assert!(configured_env(&Inputs::default()).is_empty());
        assert!(is_saved(None, None) && is_saved(Some(""), None) && is_saved(Some(host), Some(host)));
        assert!(!is_saved(Some(host), None) && !is_saved(Some("http://10.0.0.1:8000"), Some(host)), "typed later");
    }

    #[test]
    fn a_client_that_remembers_nothing_never_takes_a_node() {
        let every = two_clusters();
        let text = refusal(resolve(&Inputs::default(), &Fixed::new(vec![every[1].clone(), every[3].clone()])));
        assert!(text.contains("spark-2 is a node") && text.contains(ONLY_THE_PRIMARY), "{text}");
        assert_eq!(resolve(&Inputs::default(), &Fixed::new(vec![every[3].clone()])), Resolution::NoneFound);
        assert_eq!(used(resolve(&Inputs::default(), &Fixed::new(every[..2].to_vec()))), "11111111-1111-4111-8111-111111111111");
    }

    #[test]
    fn the_browse_for_a_node_goes_on_until_its_primary_answers() {
        let every = two_clusters();
        for wanted in [every[1].node.clone(), named("spark-2")] {
            assert_eq!(after_answer(Some(&wanted), &every[1..]), Listen::Deadline);
            assert_eq!(after_answer(Some(&wanted), &every), Listen::Settle);
        }
        assert_eq!(after_answer(Some(&every[0].node), &every[..1]), Listen::Stop);
    }

    #[test]
    fn a_clusters_name_does_not_end_the_browse_at_the_first_answer() {
        let every = two_clusters();
        assert_eq!(after_answer(Some(&named("office")), &every[..1]), Listen::Settle);
        assert_eq!(after_answer(Some(&named("spark-1")), &every[..1]), Listen::Stop);
        assert_eq!(after_answer(Some(&named("office")), &every[1..2]), Listen::Deadline);
        assert_eq!(after_answer(None, &every[1..2]), after_answer(None, &[Advert { main: false, ..spark1() }]), "a node serves no one");
    }

    #[test]
    fn a_clusters_name_that_is_no_host_name_is_not_shown() {
        for bad in ["", "-x", "x-", "a b", "a.b", "\u{1b}[31mred", "é", &"a".repeat(64)] {
            assert_eq!(clean_cluster(bad), None, "{bad:?}");
        }
        assert_eq!(clean_cluster("Office-2").as_deref(), Some("office-2"));
    }

    #[test]
    fn another_node_at_the_remembered_address_does_not_hide_that_the_remembered_one_is_away() {
        // The remembered node has an id, so it is found by its id; another node that now has its
        // old address is not it, in the list as in `resolve`.
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let other = advert("spark-2", "22222222-2222-4222-8222-222222222222", "192.168.50.105");
        let lines = list_lines(&inputs, std::slice::from_ref(&other), &[None]);
        assert!(lines[0].starts_with("  spark-2"), "{lines:?}");
        assert!(lines.last().is_some_and(|line| line.starts_with("* spark-1") && line.ends_with("did not answer this browse")), "{lines:?}");
        let list = list_json(&inputs, &[other], &[None], None);
        assert_eq!(list["nodes"][0]["inUse"], false);
        assert_eq!(list["rememberedAway"]["name"], "spark-1");
    }

    #[test]
    fn the_json_list_names_the_nodes_and_never_an_address() {
        let model = crate::ServedModel { id: "RadixArk/Qwen3.8-27B-NVFP4".into(), max_model_len: 262_144, owned_by: "sglang".into() };
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        let stopped = Advert { state: "stopped".into(), main: false, ..spark2() };
        let list = list_json(&inputs, &[spark1(), stopped], &[Some(model), None], None);
        assert_eq!(list["thisMachine"], "client");
        assert_eq!(list["nodes"][0]["name"], "spark-1");
        assert_eq!(list["nodes"][0]["choice"], "spark-1");
        assert_eq!(list["nodes"][0]["inUse"], true);
        assert_eq!(list["nodes"][0]["model"], "RadixArk/Qwen3.8-27B-NVFP4");
        assert_eq!(list["nodes"][0]["contextTokens"], 262_144);
        assert_eq!(list["nodes"][1]["inUse"], false);
        assert_eq!(list["nodes"][1]["model"], serde_json::Value::Null);
        assert_eq!(list["nodes"][1]["state"], "stopped");
        assert_eq!(list["nodes"][1]["coding"], false);
        assert_eq!(list["nodes"][0]["takesNodes"], false);
        let primary = Advert { auth_primary: true, ..spark1() };
        assert_eq!(list_json(&Inputs::default(), &[primary], &[None], None)["nodes"][0]["takesNodes"], true);
        assert_eq!(list["rememberedAway"], serde_json::Value::Null);
        let text = list.to_string();
        assert!(!text.contains("192.168.") && !text.contains("http"), "{text}");
        // The remembered node did not answer: named, still without its address.
        let away = list_json(&inputs, &[spark2()], &[None], Some("Wi-Fi power saving is on"));
        assert_eq!(away["rememberedAway"]["name"], "spark-1");
        assert_eq!(away["hint"], "Wi-Fi power saving is on");
        assert!(!away.to_string().contains("192.168.50.105"));
        // A node with no name is chosen by its id; one with neither cannot be chosen.
        let unnamed = Advert { node: Node { name: String::new(), ..spark2().node }, ..spark2() };
        let bare = Advert { node: Node { name: String::new(), node: String::new(), ..spark2().node }, ..spark2() };
        let list = list_json(&Inputs::default(), &[unnamed, bare], &[None, None], None);
        assert_eq!(list["nodes"][0]["choice"], "22222222-2222-4222-8222-222222222222");
        assert_eq!(list["nodes"][1]["choice"], serde_json::Value::Null);
        assert!(!list.to_string().contains("192.168."));
        // A node, or a configured host, uses no node from the list.
        let on_node = list_json(&Inputs { is_node: true, remembered: Some(spark1().node), ..Inputs::default() }, &[spark1()], &[None], None);
        assert_eq!(on_node["thisMachine"], "node");
        assert_eq!(on_node["nodes"][0]["inUse"], false);
        let configured = list_json(&Inputs { configured: Some("http://10.0.0.7:8000".into()), ..Inputs::default() }, &[], &[], None);
        assert_eq!(configured["thisMachine"], "configured");
        assert!(!configured.to_string().contains("10.0.0.7"));
    }

    #[test]
    fn an_advert_is_read_from_the_browse_answer() {
        let records: Vec<(String, String)> = [("proto", "1"), ("node", "7c1e"), ("version", "0.9.0"), ("web", "3000"), ("search", "8888"), ("state", "loading"), ("main", "1")]
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        let addresses: Vec<IpAddr> = ["fe80::1", "172.17.0.1", "192.168.50.105"].iter().filter_map(|a| a.parse().ok()).collect();
        let advert = advert_from("gx10-1a2b._ragon-node._tcp.local.", 8000, &addresses, &records);
        let advert = advert.unwrap_or_default();
        assert_eq!(advert.node.name, "gx10-1a2b");
        assert_eq!((advert.node.node.as_str(), advert.node.model_port, advert.node.web_port, advert.node.search_port), ("7c1e", 8000, Some(3000), Some(8888)));
        assert_eq!((advert.proto, advert.state.as_str(), advert.main), (1, "loading", true));
        // A node that shares nothing but the model, and says nothing else.
        let bare = advert_from("spark._ragon-node._tcp.local.", 8000, &addresses, &[]).unwrap_or_default();
        assert_eq!((bare.node.web_port, bare.node.search_port, bare.main, bare.proto), (None, None, false, 1));
        // Only a link-local IPv6 address: nothing to connect to.
        assert_eq!(advert_from("x._ragon-node._tcp.local.", 8000, &["fe80::1".parse::<IpAddr>().ok()].into_iter().flatten().collect::<Vec<_>>(), &[]), None);
    }

    #[test]
    fn ipv4_is_preferred_and_link_local_ipv6_is_dropped() {
        let parse = |addresses: &[&str]| addresses.iter().filter_map(|a| a.parse::<IpAddr>().ok()).collect::<Vec<_>>();
        assert_eq!(best_address(&parse(&["fe80::1", "fd00::2", "192.168.50.105"])), "192.168.50.105".parse().ok());
        assert_eq!(best_address(&parse(&["fe80::1", "fd00::2"])), "fd00::2".parse().ok());
        assert_eq!(best_address(&parse(&["127.0.0.1", "169.254.3.4"])), "169.254.3.4".parse().ok());
        assert_eq!(best_address(&parse(&["fe80::1"])), None);
        // Loopback is never the node a browsing machine wants: a node does not browse.
        assert_eq!(best_address(&parse(&["127.0.0.1", "::1"])), None);
    }

    #[test]
    fn one_node_seen_on_several_interfaces_is_one_row_with_its_best_address() {
        let mut found = Vec::new();
        merge(&mut found, advert("spark-1", "1111", "fd00::2"), false);
        merge(&mut found, advert("spark-1", "1111", "192.168.50.105"), false);
        merge(&mut found, advert("spark-1", "1111", "fd00::2"), false);
        merge(&mut found, advert("spark-2", "2222", "192.168.50.106"), false);
        assert_eq!(found.iter().map(|a| (a.node.name.as_str(), a.node.address.as_str())).collect::<Vec<_>>(),
                   vec![("spark-1", "192.168.50.105"), ("spark-2", "192.168.50.106")]);
        assert_eq!(found[0].addresses, vec!["192.168.50.105".to_string(), "fd00::2".to_string()]);
    }

    #[test]
    fn primary_web_candidates_keep_distinct_names_and_ports() {
        use std::net::Ipv4Addr;

        let address = Ipv4Addr::new(192, 0, 2, 1).to_string();
        let mut first = advert("fixture-primary", "fixture-id", &address);
        first.dns_host = "fixture-primary.local.".into();
        first.node.web_port = Some(3100);
        let mut other_name = first.clone();
        other_name.dns_host = "other-fixture.local.".into();
        let mut other_port = first.clone();
        other_port.node.web_port = Some(8000);
        let mut another_address = first.clone();
        another_address.addresses = vec![Ipv4Addr::new(192, 0, 2, 2).to_string()];

        let mut found = Vec::new();
        for candidate in [first, other_name, other_port, another_address] {
            merge(&mut found, candidate, true);
        }
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].addresses.len(), 2);
    }

    #[test]
    fn two_instances_claiming_one_id_stay_two_rows_so_the_claim_is_questioned() {
        // A node advertises one instance name, its host name, on every interface: another name with
        // the same id is another machine. Merged into one row, `resolve` never saw two claimants
        // and followed whichever address sorted first, here the impostor's.
        let mut found = Vec::new();
        merge(&mut found, advert("spark-1", "11111111-1111-4111-8111-111111111111", "192.168.50.200"), false);
        merge(&mut found, advert("impostor", "11111111-1111-4111-8111-111111111111", "192.168.50.66"), false);
        assert_eq!(found.len(), 2, "{found:?}");
        let inputs = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        assert!(matches!(resolve(&inputs, &Fixed::new(found)), Resolution::Choose { .. }));
    }

    #[test]
    fn the_node_file_is_written_whole_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("ragon-node-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("home").join(locator::NODE_FILE);
        let node = Node { last_seen: "2015-10-02T09:00:00+01:00".into(), ..spark1().node };
        assert!(write_node_file(&path, &node).is_ok());
        assert_eq!(locator::remembered_at(&path), Some(node));
        // No staging file is left beside it.
        let mut left: Vec<_> = std::fs::read_dir(dir.join("home")).unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, [".node.lock", locator::NODE_FILE]);
        assert_eq!(forget(&path), vec!["Forgotten. The next start looks for a node on the network again.".to_string()]);
        assert_eq!(forget(&path), vec!["No node was remembered.".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real browse, against a node advertised on this network. Not run by default: it needs
    /// an advert (`avahi-publish -s <name> _ragon-node._tcp 8000 proto=1 node=<id> …`, or a real
    /// node) and multicast. `scripts/qa/box_proofs.py lan` advertises one and runs it by name.
    #[test]
    #[ignore]
    fn live_browse_finds_an_advertised_node() {
        let wanted = std::env::var("RAGON_TEST_NODE_ID").unwrap_or_default();
        let started = Instant::now();
        let all = MdnsBrowser.browse(None);
        println!("browse(None): {:?} in {:?}", all, started.elapsed());
        let started = Instant::now();
        let one = MdnsBrowser.browse(Some(&Node { node: wanted.clone(), ..Node::default() }));
        println!("browse(Some({wanted})): {:?} in {:?}", one, started.elapsed());
        assert!(all.iter().any(|advert| advert.node.node == wanted), "the advertised node was not found");
        assert!(one.iter().any(|advert| advert.node.node == wanted));
        let remembered = Node { node: wanted.clone(), address: "192.0.2.1".into(), model_port: 8000, ..Node::default() };
        let resolution = resolve(&Inputs { remembered: Some(remembered), ..Inputs::default() }, &MdnsBrowser);
        println!("resolve(remembered at another address): {resolution:?}");
        assert!(matches!(resolution, Resolution::Found { remember: true, note: Some(_), .. }));
    }

    #[test]
    fn a_version_difference_is_said_once_a_day() {
        let node = spark1().node;
        assert_eq!(version_notice_line("0.9.0", &node, None, "2015-10-02"), None);
        let line = version_notice_line("0.9.1", &node, Some("2015-10-01\n"), "2015-10-02");
        assert_eq!(line.as_deref(), Some("Note: node spark-1 runs Ragon 0.9.0, this machine 0.9.1. `ragon update` here, or update the node."));
        assert_eq!(version_notice_line("0.9.1", &node, Some("2015-10-02"), "2015-10-02"), None);
        assert_eq!(version_notice_line("0.9.1", &Node { version: String::new(), ..node }, None, "2015-10-02"), None);
    }

    // -- remote access (REMOTE_ACCESS §5) ------------------------------------------------------------

    fn enrolled() -> Node {
        Node { remote: "ragon-11111111-1111-4111-8111-111111111111.netbird.selfhosted".to_string(), ..spark1().node }
    }

    #[test]
    fn another_management_network_is_refused_before_using_peers() {
        let mut node = enrolled();
        node.remote_management = "home.example".into();
        let status = |host: &str| serde_json::json!({"management": {"connected": true, "url": host}}).to_string();
        assert!(check_network(Some(&node), &status("https://HOME.example:443")).is_ok());
        let message = check_network(Some(&node), &status("https://other.example")).unwrap_err();
        assert!(message.contains("other.example") && message.contains("home.example"));
        assert!(peers_on_network(Some(&node), &status("https://other.example")).is_err());
        assert!(check_network(Some(&node), &status("")).is_err());
        assert!(check_network(Some(&node), "{}").is_err());
        assert!(check_network(Some(&enrolled()), "{}").is_ok());
    }

    #[test]
    fn another_network_skips_the_overlay_and_lan_refresh_keeps_the_management_name() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(locator::NODE_FILE);
        let mut node = enrolled().via_overlay();
        node.remote_management = "home.example".into();
        let inputs = Inputs { remembered: Some(node.clone()), overlay: true, network_error: Some("different network".into()), ..Inputs::default() };
        assert!(matches!(resolve(&inputs, &Fixed::new(vec![])), Resolution::Refused(line) if line.contains("different network")));
        write_node_file(&path, &node).unwrap();
        crate::destination::update_record(&path, |record| {
            record["netbird_network"] = "100.64.0.1/24".into();
            record["netbird_domain"] = "vpn.example".into();
            Ok(())
        }).unwrap();
        node.remote_management.clear();
        write_node_file(&path, &node).unwrap();
        assert_eq!(locator::remembered_at(&path).unwrap().remote_management, "home.example");
        node.node = "another".into();
        write_node_file(&path, &node).unwrap();
        assert!(locator::remembered_at(&path).unwrap().remote_management.is_empty());
        forget(&path);
        let record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(record, serde_json::json!({
            "netbird_network": "100.64.0.1/24",
            "netbird_domain": "vpn.example",
        }));
    }

    #[test]
    fn the_overlay_name_comes_before_any_browse() {
        let browser = Fixed::new(vec![spark1()]);
        let inputs = Inputs { remembered: Some(enrolled()), overlay: true, ..Inputs::default() };
        match resolve(&inputs, &browser) {
            Resolution::Overlay { node } => assert_eq!(node.model_url(), "http://ragon-11111111-1111-4111-8111-111111111111.netbird.selfhosted:8000"),
            other => panic!("{other:?}"),
        }
        assert!(browser.asked.borrow().is_empty(), "no browse");
    }

    #[test]
    fn with_the_overlay_down_the_lan_tiers_run_as_before() {
        let browser = Fixed::new(vec![spark1()]);
        let inputs = Inputs { remembered: Some(enrolled()), overlay: false, ..Inputs::default() };
        assert!(matches!(resolve(&inputs, &browser), Resolution::Found { .. }));
    }

    #[test]
    fn configuration_and_a_node_still_win_over_the_overlay() {
        let browser = Fixed::new(Vec::new());
        let configured = Inputs { configured: Some("http://10.0.0.1:8000".into()), remembered: Some(enrolled()), overlay: true, ..Inputs::default() };
        assert_eq!(resolve(&configured, &browser), Resolution::Host("http://10.0.0.1:8000".into()));
        let node = Inputs { is_node: true, remembered: Some(enrolled()), overlay: true, ..Inputs::default() };
        assert!(matches!(resolve(&node, &browser), Resolution::Host(_)));
    }

    #[test]
    fn an_overlay_name_that_is_not_the_nodes_own_is_never_used() {
        let browser = Fixed::new(Vec::new());
        let stranger = Node { remote: "laptop.netbird.selfhosted".to_string(), ..spark1().node };
        let inputs = Inputs { remembered: Some(stranger), overlay: true, ..Inputs::default() };
        assert!(matches!(resolve(&inputs, &browser), Resolution::LastAddress { .. }));
    }

    #[test]
    fn the_advert_carries_the_overlay_name_only_when_it_is_the_nodes_own() {
        let addresses = ["192.168.50.105".parse().unwrap()];
        let record = |remote: &str| {
            vec![("node".to_string(), "11111111-1111-4111-8111-111111111111".to_string()), ("remote".to_string(), remote.to_string())]
        };
        let own = advert_from("spark-1._ragon-node._tcp.local.", 8000, &addresses, &record("Ragon-11111111-1111-4111-8111-111111111111.NetBird.selfhosted")).unwrap();
        assert_eq!(own.node.remote, "ragon-11111111-1111-4111-8111-111111111111.netbird.selfhosted");
        let other = advert_from("spark-1._ragon-node._tcp.local.", 8000, &addresses, &record("ragon-2222.netbird.selfhosted")).unwrap();
        assert_eq!(other.node.remote, "");
    }

    #[test]
    fn a_node_enrolled_before_the_rename_is_reached_by_its_old_peer_name() {
        let browser = Fixed::new(vec![spark1()]);
        let old = Node { remote: "mightling-11111111-1111-4111-8111-111111111111.netbird.selfhosted".to_string(), ..spark1().node };
        let inputs = Inputs { remembered: Some(old), overlay: true, ..Inputs::default() };
        match resolve(&inputs, &browser) {
            Resolution::Overlay { node, .. } => assert_eq!(node.model_url(), "http://mightling-11111111-1111-4111-8111-111111111111.netbird.selfhosted:8000"),
            other => panic!("{other:?}"),
        }
        assert!(browser.asked.borrow().is_empty(), "no browse");
        let addresses = ["192.168.50.105".parse().unwrap()];
        let record = vec![
            ("node".to_string(), "11111111-1111-4111-8111-111111111111".to_string()),
            ("remote".to_string(), "mightling-11111111-1111-4111-8111-111111111111.netbird.selfhosted".to_string()),
        ];
        let advert = advert_from("spark-1._ragon-node._tcp.local.", 8000, &addresses, &record).unwrap();
        assert_eq!(advert.node.remote, "mightling-11111111-1111-4111-8111-111111111111.netbird.selfhosted", "the advert keeps it");
    }

    #[test]
    fn a_remembered_enrolled_node_off_the_overlay_says_so_while_its_last_address_is_tried() {
        let browser = Fixed::new(Vec::new());
        let inputs = Inputs { remembered: Some(enrolled()), overlay: false, netbird_connected: false, ..Inputs::default() };
        match resolve(&inputs, &browser) {
            Resolution::LastAddress { note: Some(note), .. } => {
                assert!(note.contains("enrolled for remote access to spark-1 (ragon-11111111-1111-4111-8111-111111111111.netbird.selfhosted), but the overlay did not answer"), "{note}")
            }
            other => panic!("{other:?}"),
        }
        let plain = Inputs { remembered: Some(spark1().node), ..Inputs::default() };
        match resolve(&plain, &browser) {
            Resolution::LastAddress { note: Some(note), .. } => assert!(!note.contains("remote access"), "{note}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn remote_subcommands_go_to_remote_join() {
        let args: Vec<String> = ["remote", "join", "--code", "12345678"].iter().map(|s| s.to_string()).collect();
        assert_eq!(Request::from_args(&args), Request::Remote(args[1..].to_vec()));
    }

    #[test]
    fn the_list_says_how_the_node_is_reached_off_the_lan() {
        let inputs = Inputs { remembered: Some(enrolled()), overlay: true, ..Inputs::default() };
        let lines = list_lines(&inputs, &[], &[]);
        assert!(lines.iter().any(|line| line.contains("over the overlay (remote access)")), "{lines:?}");
        let mut advert = spark1();
        advert.node.remote = enrolled().remote;
        let lines = list_lines(&Inputs::default(), &[advert], &[None]);
        assert!(lines.iter().any(|line| line.contains("off the LAN: ragon-11111111-1111-4111-8111-111111111111.netbird.selfhosted")), "{lines:?}");
    }

    // -- NetBird's peer list: named, adopted only by `ragon node use` (REMOTE_ACCESS §5, review F1/F2)

    fn peer(name: &str) -> Node {
        locator::node_peer(name).expect("a node peer name")
    }

    const OWN: &str = "ragon-11111111-1111-4111-8111-111111111111.netbird.selfhosted";
    const SQUAT: &str = "mightling-11111111-1111-4111-8111-111111111111.netbird.selfhosted";
    const OTHER: &str = "ragon-22222222-2222-4222-8222-222222222222.netbird.selfhosted";

    #[test]
    fn the_peer_commands_are_read_from_the_command_line() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Request::from_args(&args(&["use", OWN, "--yes"])), Request::UseConfirmed(OWN.into()));
        assert_eq!(Request::from_args(&args(&["use", "--yes", OWN])), Request::UseConfirmed(OWN.into()));
        assert_eq!(Request::from_args(&args(&["use", OWN])), Request::Use(OWN.into()));
        assert_eq!(Request::from_args(&args(&["peers"])), Request::Peers { json: false });
        assert_eq!(Request::from_args(&args(&["peers", "--json"])), Request::Peers { json: true });
        assert_eq!(Request::from_args(&args(&["peers", "--yes"])), Request::Usage);
    }

    #[test]
    fn the_peer_list_only_names_a_candidate_and_the_command_that_adopts_it() {
        assert_eq!(overlay_hint(None, &[]), None);
        let one = overlay_hint(None, &[peer(OWN)]).unwrap();
        assert!(one.contains("does not use it by itself") && one.contains(&format!("ragon node use {OWN}")), "{one}");
        let several = overlay_hint(None, &[peer(OWN), peer(OTHER)]).unwrap();
        assert!(several.contains("uses none by itself") && several.contains(OWN) && several.contains(OTHER), "{several}");
        // A remembered node: only peers with its id count, and two of them are named, never chosen.
        let remembered = spark1().node;
        let mine = overlay_hint(Some(&remembered), &[peer(OTHER), peer(OWN)]).unwrap();
        assert!(mine.contains(OWN) && !mine.contains(OTHER), "{mine}");
        let twins = overlay_hint(Some(&remembered), &[peer(OWN), peer(SQUAT)]).unwrap();
        assert!(twins.contains("uses none") && twins.contains(OWN) && twins.contains(SQUAT), "{twins}");
        assert_eq!(overlay_hint(Some(&remembered), &[peer(OTHER)]), None);
        // A node that already has its overlay name, or none known by id: nothing to say.
        assert_eq!(overlay_hint(Some(&enrolled()), &[peer(OWN)]), None);
        assert_eq!(overlay_hint(Some(&Node { node: String::new(), ..spark1().node }), &[peer(OWN)]), None);
    }

    #[test]
    fn a_peer_is_adopted_only_when_listed_alone_for_its_id_and_no_held_name_is_replaced() {
        let unlisted = adoption(&peer(OWN), &[peer(OTHER)], None).unwrap_err();
        assert!(unlisted.contains("not in NetBird's peer list"), "{unlisted}");
        let twins = adoption(&peer(OWN), &[peer(OWN), peer(SQUAT)], None).unwrap_err();
        assert!(twins.contains("2 peers for node 11111111-1111-4111-8111-111111111111") && twins.contains(SQUAT), "{twins}");
        // node.json holds the bundle's name: a squatter's is refused, the same one is kept.
        let held = adoption(&peer(SQUAT), &[peer(SQUAT)], Some(&enrolled())).unwrap_err();
        assert!(held.contains("does not replace"), "{held}");
        assert_eq!(adoption(&peer(OWN), &[peer(OWN)], Some(&enrolled())), Ok(enrolled()));
        // The remembered node gains the name and keeps its LAN address.
        let gained = adoption(&peer(OWN), &[peer(OWN), peer(OTHER)], Some(&spark1().node)).unwrap();
        assert_eq!(gained, Node { remote: OWN.to_string(), ..spark1().node });
        assert!(!gained.overlay_only());
        // Anything else is known by the overlay name only.
        let fresh = adoption(&peer(OTHER), &[peer(OWN), peer(OTHER)], Some(&spark1().node)).unwrap();
        assert!(fresh.overlay_only() && fresh.node == "22222222-2222-4222-8222-222222222222", "{fresh:?}");
    }

    #[test]
    fn a_peer_is_used_only_after_its_identity_is_proven() {
        use crate::auth::OverlayProof;
        let node = peer(OWN);
        assert!(matches!(consent(&node, &OverlayProof::Proven("spark-1".into()), None, false, false), Consent::Go(_)));
        for refused in [OverlayProof::Failed("x".into()), OverlayProof::Outdated, OverlayProof::Unresolved, OverlayProof::NoAnswer("did not answer".into()), OverlayProof::NoPin] {
            for yes in [false, true] {
                for interactive in [false, true] {
                    assert!(
                        matches!(consent(&node, &refused, None, yes, interactive), Consent::Refuse(_)),
                        "a name that was not proven always stops, --yes or not: {refused:?}"
                    );
                }
            }
        }
        let Consent::Refuse(text) = consent(&node, &OverlayProof::NoPin, None, true, true) else { panic!("not refused") };
        assert!(text.contains(OWN) && text.contains("cannot check it without"), "{text}");
    }

    #[test]
    fn a_refusal_at_an_overlay_name_never_advises_resetting_the_pin_and_a_proven_node_says_what_it_replaces() {
        use crate::auth::OverlayProof;
        let node = peer(OWN);
        for proof in [OverlayProof::Failed("x".into()), OverlayProof::Outdated, OverlayProof::Unresolved, OverlayProof::NoAnswer("did not answer".into()), OverlayProof::NoPin] {
            let text = overlay_refusal(&node, &proof);
            assert!(!text.contains("reset-pin") && !text.is_empty(), "{text}");
        }
        assert!(overlay_refusal(&node, &OverlayProof::Failed(String::new())).contains("may hold this name"));
        assert!(overlay_refusal(&node, &OverlayProof::Outdated).contains("must be updated"));
        assert!(overlay_refusal(&node, &OverlayProof::NoAnswer("did not answer".into())).contains("did not answer on port 8000"));
        let held = spark1().node;
        let proven = OverlayProof::Proven("spark-1".into());
        let Consent::Ask(question) = consent(&node, &proven, Some(&held), false, true) else { panic!("not asked") };
        assert!(question.contains("This replaces") && question.contains(&label(&held)), "{question}");
        let Consent::Refuse(refusal) = consent(&node, &proven, Some(&held), false, false) else { panic!("not refused") };
        assert!(refusal.contains("This replaces") && refusal.contains("--yes"), "{refusal}");
        assert!(matches!(consent(&node, &proven, Some(&held), true, false), Consent::Go(line) if line.contains("This replaces")));
    }

    #[test]
    fn a_node_known_by_its_overlay_name_only_is_never_tried_by_its_last_address() {
        let adopted = peer(OWN);
        for connected in [false, true] {
            let inputs = Inputs { remembered: Some(adopted.clone()), netbird_connected: connected, ..Inputs::default() };
            // With this machine's own VPN client up it is the primary that is away, and is waited for.
            match resolve(&inputs, &Fixed::new(Vec::new())) {
                Resolution::Refused(message) if !connected => assert!(message.contains("overlay name only"), "{message}"),
                Resolution::Down(down) if connected => assert!(down.text.contains("overlay name only"), "{down}"),
                other => panic!("{other:?}"),
            }
        }
        let up = Inputs { remembered: Some(adopted.clone()), overlay: true, ..Inputs::default() };
        assert_eq!(resolve(&up, &Fixed::new(Vec::new())), Resolution::Overlay { node: adopted.via_overlay() });
    }

    #[test]
    fn the_peers_command_marks_ids_claimed_twice() {
        let peers = [peer(OWN), peer(SQUAT), peer(OTHER)];
        let json = peers_json(&peers, Some(&enrolled()));
        assert_eq!(json[0]["name"], OWN);
        assert_eq!(json[0]["unique"], false);
        assert_eq!(json[0]["remembered"], true);
        assert_eq!(json[2]["unique"], true);
        assert!(json.as_array().unwrap().iter().all(|entry| entry["warning"] == OVERLAY_SQUAT_WARNING));
        assert_eq!(json[2]["remembered"], false);
        let lines = peers_lines(&peers, None);
        assert!(lines.iter().any(|line| line.contains(SQUAT) && line.contains("none can be used")), "{lines:?}");
        assert!(peers_lines(&[], None)[0].contains("no Ragon node peer"));
    }

    #[test]
    fn explicit_display_name_is_independent_of_discovered_host_and_instance() {
        let id = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001";
        let resolved = |name: Option<&str>| {
            let mut records = vec![("node", id)];
            records.extend(name.map(|name| (locator::DISPLAY_NAME_RECORD, name)));
            mdns_sd::ServiceInfo::new(
                locator::SERVICE_TYPE,
                "legacy-instance",
                "legacy-instance.local.",
                "192.0.2.10",
                8000,
                records.as_slice(),
            )
            .unwrap()
        };
        assert_eq!(advertised_display_name(resolved(None).get_properties(), id), None);
        assert_eq!(
            advertised_display_name(resolved(Some("Test Primary")).get_properties(), id).as_deref(),
            Some("Test Primary")
        );
        assert_eq!(advertised_display_name(resolved(Some("Test Primary")).get_properties(), "other"), None);
        assert_eq!(advertised_display_name(resolved(Some("192.0.2.10")).get_properties(), id), None);
    }

    /// Tracker #2047: with the model port closed to the network, the cluster's own address (port 443)
    /// still serves the models. Each case has a process, a home and a network of its own.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    async fn a_primary_is_reached_at_its_door_while_its_model_port_is_closed() {
        const CASES: [&str; 20] = ["remembered", "replaced", "reinstalled", "reinstalled-open", "unattended", "found", "found-forged", "found-other-id", "found-open", "benchmark", "address", "open-again", "door-off", "stopped", "another-server", "no-door", "impostor", "intercepted", "both-open", "both-impostor"];
        const DOOR: &str = "https://fixture.local";
        let Ok(case) = std::env::var("RAGON_TEST_DOOR_CASE") else {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let run = |case: &str| {
                let mut run = std::process::Command::new("python3");
                run.arg(&fixture).arg(case).arg(std::env::current_exe().unwrap());
                run.args(["--exact", "node::tests::a_primary_is_reached_at_its_door_while_its_model_port_is_closed", "--nocapture"]).output().unwrap()
            };
            let failed: Vec<String> = std::thread::scope(|scope| {
                let runs = CASES.map(|case| (case, scope.spawn(move || run(case))));
                let ends = runs.map(|(case, run)| (case, run.join().unwrap()));
                let text = |case: &str, end: std::process::Output| format!("{case}: {}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr));
                ends.into_iter().filter(|(_, end)| !end.status.success()).map(|(case, end)| text(case, end)).collect()
            });
            assert!(failed.is_empty(), "{} of {} cases failed\n{}", failed.len(), CASES.len(), failed.join("\n"));
            return;
        };
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let node = Node {
            node: "fixture-id".into(),
            name: "fixture".into(),
            address: "::ffff:127.0.0.1".into(),
            model_port: std::env::var("RAGON_TEST_MODEL_PORT").unwrap().parse().unwrap(),
            ..Node::default()
        };
        let pin = crate::auth::pin::path(&home, "fixture-id");
        // The cluster's authority is kept beside the model port's, never in its place.
        let at_door = pin.with_file_name("door-ca.pem");
        // The machine's own is kept there too when the pin is the cluster's (tracker #2321).
        let own = pin.with_file_name("machine-ca.pem");
        let over_vpn = async || {
            let here = |_: &str, port: u16| vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))];
            crate::auth::prove_overlay(&here, "ragon-fixture-id.netbird.selfhosted", node.model_port, &home, "fixture-id").await
        };
        let door_holds = |ca: &str| std::fs::read(&at_door).is_ok_and(|held| held == std::fs::read(home.join(ca)).unwrap());
        let hold = |ca: &str| {
            std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
            std::fs::copy(home.join(ca), &pin).unwrap();
        };
        let holds = |ca: &str| std::fs::read(&pin).unwrap() == std::fs::read(home.join(ca)).unwrap();
        let nobody = Fixed::new(Vec::new());
        let remembered = Inputs { remembered: Some(node.clone()), ..Inputs::default() };
        let advert = Advert { node: node.clone(), addresses: vec![node.address.clone()], state: "stopped".into(), auth_primary: true, ..spark1() };
        let search = async |inputs: &Inputs, browser: &Fixed, session: bool| {
            reach(inputs, browser, NOTHING, false, session.then_some(None), &mut Told::default()).await
        };
        // The three places where a typed or saved HTTPS address meets the remembered certificate.
        let met = async |entry: &str, gate: &str| match entry {
            "wait" => crate::auth::trust_pinned_ca(gate, &home).await.map(|_| ()),
            "start" => crate::auth::start(gate, &home, false).await.map(|_| ()),
            _ => crate::auth::commands::connect(gate, &home).await.map(|_| ()),
        };
        match case.as_str() {
            // It holds the certificate that the model port showed, and is asked nothing about the other.
            "remembered" => {
                hold("machine.pem");
                assert!(listed(&node).await.0.is_some(), "the machine proves itself to a list too");
                assert!(!at_door.exists(), "a list remembers no certificate");
                for session in [true, false] {
                    assert_eq!(search(&remembered, &nobody, session).await.unwrap(), DOOR);
                }
                assert!(holds("machine.pem") && door_holds("cluster.pem") && names_node(DOOR, &node));
                assert_eq!(model_listing(DOOR).await.unwrap().id, "stub");
                // The steps of a start after the search, and a sign-in, know the door by the same file.
                assert_eq!(crate::auth::trust_pinned_ca(DOOR, &home).await.unwrap(), Some(at_door.clone()));
                assert!(crate::auth::start(DOOR, &home, false).await.unwrap());
                assert_eq!(std::env::var_os(crate::auth::CA_ENV), Some(at_door.clone().into_os_string()));
                assert_eq!(crate::auth::commands::connect(DOOR, &home).await.unwrap().ca_file(), Some(at_door.clone()));
                let attach = |address: &str| crate::remote_attach::prepare(std::env::consts::OS, &home, "fixture-id", address, Some("-"), None).unwrap().pin.ca_path;
                assert_eq!(attach("wss://fixture.local:443/"), at_door);
                assert_eq!(attach("wss://fixture.local:8000/"), pin);
                assert!(holds("machine.pem") && door_holds("cluster.pem"));
            }
            "unattended" => {
                hold("machine.pem");
                write_node_file(&home.join(locator::NODE_FILE), &node).unwrap();
                assert_eq!(known_host().await.unwrap(), DOOR);
                assert!(holds("machine.pem") && door_holds("cluster.pem"));
            }
            // Its gate says at the door that a benchmark holds the model (tracker #1679).
            "benchmark" => {
                assert!(matches!(answer_times(&[advert]).await[..], [(Some(_), true)]), "it lists its model and refuses turns");
            }
            "found" => {
                assert!(matches!(answer_times(std::slice::from_ref(&advert)).await[..], [(Some(_), false)]), "it serves");
                let (model, door) = listed(&node).await;
                let line = list_lines_at(&Inputs::default(), std::slice::from_ref(&advert), &[model], &[door.map(|door| door.gate)]).remove(0);
                assert!(line.starts_with("  fixture  https://fixture.local/v1  stub (4096 tokens)  Ragon "), "{line}");
                assert!(!pin.exists(), "a list remembers no certificate");
                assert_eq!(search(&Inputs::default(), &Fixed::new(vec![advert]), true).await.unwrap(), DOOR);
                assert!(holds("cluster.pem"));
                // Tracker #2321: over the VPN the machine shows its own authority's certificate.
                let proven = over_vpn().await.unwrap_or_else(|refused| panic!("refused over the VPN: {refused:?}"));
                assert_eq!((proven.port, proven.binding.ca_path), (locator::DOOR_PORT, own.clone()));
                assert_eq!(std::fs::read(&own).unwrap(), std::fs::read(home.join("machine.pem")).unwrap());
                assert!(holds("cluster.pem"), "the pin stays the cluster's");
            }
            // The certificate is of another machine than the one it says it is (tracker #2475).
            "found-other-id" => {
                let refused = search(&Inputs::default(), &Fixed::new(vec![advert]), true).await;
                assert!(refused.as_ref().is_err_and(|error| !error.is::<crate::auth::pin::Replaced>()), "{refused:?}");
                assert!(!pin.exists() && !own.exists(), "it was kept");
            }
            // An authority that this machine cannot prove.
            "found-forged" => {
                assert_eq!(search(&Inputs::default(), &Fixed::new(vec![advert]), true).await.unwrap(), DOOR);
                assert!(holds("cluster.pem") && !own.exists(), "it was kept");
                assert!(matches!(over_vpn().await, Err(crate::auth::OverlayProof::NoAnswer(_))), "it was not refused");
            }
            // First met at the door, and later at its model port: one primary, no question.
            "found-open" => {
                let port = format!("{DOOR}:{}", node.model_port);
                for entry in ["wait", "start", "login"] {
                    let _ = std::fs::remove_dir_all(home.join("nodes"));
                    met(entry, DOOR).await.unwrap();
                    assert!(holds("cluster.pem"), "{entry}");
                    met(entry, &port).await.unwrap_or_else(|asked| panic!("{entry} at the model port: {asked}"));
                    assert!(holds("cluster.pem"), "{entry}: the pin stays the cluster's");
                }
                assert_eq!(crate::auth::trust_pinned_ca(&port, &home).await.unwrap(), Some(own.clone()));
                assert_eq!(model_listing(&port).await.unwrap().id, "stub");
                // Another machine there is still another one: what is kept is no word for it.
                let stranger = std::fs::read_to_string(home.join("stranger.pem")).unwrap();
                std::fs::write(&own, stranger).unwrap();
                assert!(met("wait", &port).await.unwrap_err().is::<crate::auth::pin::Replaced>());
            }
            "address" => {
                let saved = Inputs { configured: Some(node.model_url()), saved: true, ..Inputs::default() };
                for session in [true, false] {
                    assert_eq!(search(&saved, &nobody, session).await.unwrap(), DOOR);
                }
            }
            "open-again" => {
                hold("cluster.pem");
                // The door says once which machine this is; from then on its model port is known (tracker #2321).
                let port = crate::auth::https_gate_for(&node.model_url(), "fixture").unwrap();
                for (session, gate) in [(true, DOOR), (false, &port), (true, &port)] {
                    assert_eq!(search(&remembered, &nobody, session).await.unwrap(), gate);
                }
                assert!(holds("cluster.pem"));
            }
            // The model port is open to the network again and the door is off: the pin still fits.
            "door-off" => {
                hold("machine.pem");
                let url = node.model_url();
                let gate = crate::auth::https_gate_for(&url, "fixture").unwrap();
                assert_eq!(at_its_door(&url, &node).await.unwrap().as_deref(), Some(DOOR));
                std::fs::write(home.join("door-off"), "").unwrap();
                assert!(at_its_door(&url, &node).await.unwrap().is_none(), "the door is off");
                for session in [true, false] {
                    assert_eq!(search(&remembered, &nobody, session).await.unwrap(), gate);
                }
                assert_eq!(model_listing(&gate).await.unwrap().id, "stub");
                assert_eq!(crate::auth::trust_pinned_ca(&gate, &home).await.unwrap(), Some(pin.clone()));
                assert!(holds("machine.pem"));
            }
            // Somebody in between whom this computer's system store trusts, and who passes on what the
            // door says: it is never the primary, before its door was met or after.
            "intercepted" => {
                let intercept = home.join("intercepted");
                std::fs::write(&intercept, "").unwrap();
                assert_eq!(model_listing(DOOR).await.unwrap().id, "stub", "the system store trusts it");
                for ca in ["cluster.pem", "machine.pem"] {
                    hold(ca);
                    assert!(listed(&node).await.0.is_none(), "{ca}: listed");
                    assert!(search(&remembered, &nobody, true).await.is_err(), "{ca}: used");
                    assert!(holds(ca) && !at_door.exists());
                }
                std::fs::remove_file(&intercept).unwrap();
                assert_eq!(search(&remembered, &nobody, true).await.unwrap(), DOOR);
                assert_eq!(model_listing(DOOR).await.unwrap().id, "stub");
                std::fs::write(&intercept, "").unwrap();
                assert!(model_listing(DOOR).await.is_err(), "the session trusts the paired authority alone");
                assert!(search(&remembered, &nobody, true).await.is_err(), "a door met before proves itself again");
            }
            // Tracker #2059: a client that knows the model port's authority is given the door's own
            // address, and later the model port's again: one primary, no question at either.
            "both-open" => {
                let port = format!("{DOOR}:{}", node.model_port);
                let (mut asked, mut kept) = (Vec::new(), Vec::new());
                for entry in ["wait", "start", "login"] {
                    hold("machine.pem");
                    let _ = std::fs::remove_file(&at_door);
                    for gate in [DOOR, &port, DOOR] {
                        if let Err(error) = met(entry, gate).await {
                            asked.push(format!("{entry} at {gate}: {error}"));
                        }
                    }
                    assert!(holds("machine.pem"), "{entry}: the model port's authority stays remembered");
                    kept.push(door_holds("cluster.pem"));
                }
                assert!(asked.is_empty(), "{}", asked.join("\n"));
                assert_eq!(kept, [true; 3], "each of them keeps the cluster's authority");
                // Tracker #2417: a certificate names the primary and no address, so a door typed as a number
                // cannot be asked under it. Only the name is missing: nothing says the primary was replaced.
                for entry in ["wait", "start", "login"] {
                    hold("machine.pem");
                    let _ = std::fs::remove_file(&at_door);
                    let refused = met(entry, "https://127.0.0.1").await.unwrap_err();
                    let text = format!("{refused:#}");
                    assert!(!refused.is::<crate::auth::pin::Replaced>() && !text.contains("reset-pin") && !text.contains("replaced"), "{entry}: {text}");
                    assert!(text.contains("by its name, not by a number"), "{entry}: {text}");
                    assert!(holds("machine.pem") && !at_door.exists(), "{entry}");
                }
                met("wait", DOOR).await.unwrap();
                // Somebody in between who passes on what the door says is asked about, and so is another
                // primary at a name that this computer remembers: neither leaves a trace.
                let refuses = async |entry: &str| met(entry, DOOR).await.unwrap_err().is::<crate::auth::pin::Replaced>();
                std::fs::remove_file(&at_door).unwrap();
                std::fs::write(home.join("intercepted"), "").unwrap();
                for entry in ["wait", "start", "login"] {
                    assert!(refuses(entry).await && holds("machine.pem") && !at_door.exists(), "{entry}: intercepted");
                }
                std::fs::remove_file(home.join("intercepted")).unwrap();
                let former = crate::auth::pin::path(&home, "former-id");
                std::fs::create_dir_all(former.parent().unwrap()).unwrap();
                std::fs::rename(&pin, &former).unwrap();
                std::fs::write(home.join("nodes/.names/fixture.local.id"), "former-id").unwrap();
                for entry in ["wait", "start", "login"] {
                    assert!(refuses(entry).await && !pin.exists() && !at_door.exists(), "{entry}: another primary");
                }
            }
            "both-impostor" => {
                for entry in ["wait", "start", "login"] {
                    hold("machine.pem");
                    let refused = met(entry, DOOR).await.unwrap_err();
                    assert!(refused.is::<crate::auth::pin::Replaced>(), "{entry}: {refused}");
                    assert!(holds("machine.pem") && !at_door.exists(), "{entry}");
                }
            }
            "impostor" => {
                hold("machine.pem");
                let (model, door) = listed(&node).await;
                assert!(model.is_none() && door.is_none(), "a list shows no model of a machine that is not the paired one");
                assert!(answer_times(std::slice::from_ref(&advert)).await[0].0.is_none(), "nor does it count as answering");
                let refused = search(&remembered, &nobody, true).await.unwrap_err();
                assert!(refused.is::<crate::auth::pin::Replaced>(), "{refused}");
                assert!(holds("machine.pem") && !at_door.exists());
            }
            // Another primary, of another id and authority, at the name of the one this computer paired
            // with: a list neither shows it nor counts it before the person said yes to it.
            "replaced" => {
                let former = std::fs::read_to_string(home.join("machine.pem")).unwrap();
                crate::auth::pin::meet(&home, "fixture.local", "former-id", &former).unwrap();
                let (model, door) = listed(&node).await;
                assert!(model.is_none() && door.is_none(), "a list shows no model of it");
                assert!(answer_times(std::slice::from_ref(&advert)).await[0].0.is_none(), "nor does it count as answering");
                let refused = search(&remembered, &nobody, true).await.unwrap_err();
                let replaced = refused.downcast_ref::<crate::auth::pin::Replaced>().unwrap_or_else(|| panic!("{refused}"));
                assert_eq!(replaced.former.as_deref(), Some("former-id"));
                assert!(!pin.exists() && !at_door.exists(), "nothing is remembered of it");
                assert_eq!(crate::auth::pin::trusted_at(&home, "fixture.local").unwrap().as_deref(), Some("former-id"));
            }
            // Tracker #2424: found by a browse once, and set up again since, with an id and a certificate of its own.
            "reinstalled" | "reinstalled-open" => {
                let former = Node { node: "former-id".into(), ..node.clone() };
                let found = Fixed::new(vec![Advert { state: spark1().state, ..advert }]);
                let look = async |node: &Node| search(&Inputs { remembered: Some(node.clone()), ..Inputs::default() }, &found, true).await;
                let listed = |refused: &anyhow::Error| refused.to_string().contains("is not on this network, and another is:");
                let never_paired = look(&former).await.unwrap_err();
                assert!(listed(&never_paired) && !pin.exists(), "{never_paired}");
                let theirs = std::fs::read_to_string(home.join("stranger.pem")).unwrap();
                crate::auth::pin::meet(&home, "fixture.local", "former-id", &theirs).unwrap();
                let elsewhere = look(&Node { name: "other".into(), address: "192.0.2.9".into(), ..former.clone() }).await.unwrap_err();
                assert!(listed(&elsewhere), "{elsewhere}");
                // It has its address still, or its name.
                for known in [Node { name: "other".into(), ..former.clone() }, Node { address: "192.0.2.9".into(), ..former.clone() }] {
                    let refused = look(&known).await.unwrap_err();
                    let replaced = refused.downcast_ref::<crate::auth::pin::Replaced>().unwrap_or_else(|| panic!("{refused}"));
                    assert_eq!((replaced.former.as_deref(), replaced.node_id.as_str()), (Some("former-id"), "fixture-id"));
                    assert!(!pin.exists() && !at_door.exists(), "nothing is remembered of it before a yes");
                    write_node_file(&home.join(locator::NODE_FILE), &known).unwrap();
                }
                // `ragon login --reset-pin` is the yes.
                let refused = look(&former).await.unwrap_err();
                let mut said = Vec::new();
                let mut io = crate::auth::commands::Io { input: &mut std::io::empty(), out: &mut said, tty: false };
                let met = crate::auth::commands::met_replaced("login", &["--reset-pin".to_string()], refused, &home, &mut io).unwrap();
                assert_eq!(met, crate::auth::commands::Met::Done(0));
                assert!(String::from_utf8(said).unwrap().contains("is remembered"));
                let now = locator::remembered_at(&home.join(locator::NODE_FILE)).unwrap();
                assert!(look(&now).await.unwrap().starts_with(DOOR), "a yes is asked for once");
            }
            _ => {
                hold("machine.pem");
                let refused = search(&remembered, &nobody, true).await.unwrap_err();
                assert!(refused.is::<Down>(), "{refused}");
                assert!(answer_times(&[advert]).await[0].0.is_none() && holds("machine.pem"));
            }
        }
    }

    /// Tracker #2475: a former primary keeps the certificate that its cluster's authority gave it, with the
    /// cluster's names. Who holds that authority's certificate takes it for the primary by none of them,
    /// neither at the door nor at another port, and sends it nothing.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    async fn a_former_primary_does_not_pass_at_the_clusters_name() {
        if std::env::var_os("RAGON_TEST_DOOR_CASE").is_none() {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let mut run = std::process::Command::new("python3");
            run.arg(&fixture).arg("former").arg(std::env::current_exe().unwrap());
            let end = run.args(["--exact", "node::tests::a_former_primary_does_not_pass_at_the_clusters_name", "--nocapture"]).output().unwrap();
            assert!(end.status.success(), "{}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr));
            return;
        }
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let port: u16 = std::env::var("RAGON_TEST_MODEL_PORT").unwrap().parse().unwrap();
        let node = Node { node: "fixture-id".into(), name: "fixture".into(), address: "::ffff:127.0.0.1".into(), model_port: port, ..Node::default() };
        let remembered = Inputs { remembered: Some(node.clone()), ..Inputs::default() };
        let pin = crate::auth::pin::path(&home, "fixture-id");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::copy(home.join("cluster.pem"), &pin).unwrap();
        // Its own name, the cluster's, and the model port.
        let gates = ["https://fixture.local".to_string(), "https://ragon.local".to_string(), format!("https://fixture.local:{port}"), format!("https://ragon.local:{port}")];
        let met = async |entry: &str, gate: &str| match entry {
            "wait" => crate::auth::trust_pinned_ca(gate, &home).await.map(|_| ()),
            "start" => crate::auth::start(gate, &home, false).await.map(|_| ()),
            _ => crate::auth::commands::connect(gate, &home).await.map(|_| ()),
        };
        // What a sign-in and a slash command do with a password and a key; whether each got an answer.
        let sent = async |gate: &str| {
            // SAFETY: this process runs this one test, on one thread.
            unsafe {
                std::env::set_var(crate::auth::CA_ENV, &pin);
                std::env::set_var(crate::auth::ISSUER_ENV, gate);
                std::env::set_var(crate::auth::API_KEY_ENV, "a-key");
            }
            let to = crate::auth::screen::Node { gate: gate.to_string(), ca: Some(pin.clone()), codex_home: home.clone(), ..Default::default() };
            let grant = crate::auth::screen::Grant { username: "someone".into(), password: "a-password".into(), ..Default::default() };
            let password = tokio::task::spawn_blocking(move || crate::auth::screen::sign_in(&to, &grant)).await.unwrap();
            let answered = || crate::auth::slash::command("users", "") != ["/users: the node did not answer"];
            let key = answered();
            // With a remote session at another primary, Codex is given both authorities in one file.
            let bundle = home.join(crate::remote_default::BUNDLE_FILE);
            std::fs::copy(&pin, &bundle).unwrap();
            // SAFETY: as above.
            unsafe { std::env::set_var(crate::auth::CA_ENV, &bundle) };
            (password != crate::auth::screen::Outcome::Unreachable, key, answered())
        };
        let kept = || {
            let mut files: Vec<(PathBuf, Vec<u8>)> = std::fs::read_dir(pin.parent().unwrap()).unwrap().map(|file| file.unwrap().path()).map(|file| (file.clone(), std::fs::read(file).unwrap())).collect();
            files.sort();
            files
        };
        // The primary itself, with its role and its id in its certificate, passes everywhere.
        assert!(reach(&remembered, &Fixed::new(Vec::new()), NOTHING, false, Some(None), &mut Told::default()).await.is_ok(), "the primary is found");
        for gate in &gates {
            for entry in ["wait", "start", "login"] {
                met(entry, gate).await.unwrap_or_else(|refused| panic!("{entry} at {gate}: {refused}"));
            }
            assert_eq!(model_listing(gate).await.unwrap().id, "stub", "{gate}");
            assert_eq!(sent(gate).await, (true, true, true), "{gate}");
        }
        let before = kept();
        // The process trusts the primary's authority from here on, as a session does: the last to be
        // met decides at which port, so each gate is met again first.
        let mut passed = Vec::new();
        for gate in &gates {
            crate::auth::trust_pinned_ca(gate, &home).await.unwrap();
            std::fs::write(home.join("former"), "").unwrap();
            if model_listing(gate).await.is_ok() {
                passed.push(format!("a session's request at {gate}"));
            }
            let (password, key, bundled) = sent(gate).await;
            passed.extend(password.then(|| format!("a password at {gate}")));
            passed.extend(key.then(|| format!("a key at {gate}")));
            passed.extend(bundled.then(|| format!("a key beside a remote session at {gate}")));
            for entry in ["wait", "start", "login"] {
                match met(entry, gate).await {
                    Ok(()) => passed.push(format!("{entry} at {gate}")),
                    // Its authority is the one that is held: there is no other primary to say yes to.
                    Err(refused) => assert!(!refused.is::<crate::auth::pin::Replaced>(), "{entry} at {gate}: {refused}"),
                }
            }
            std::fs::remove_file(home.join("former")).unwrap();
        }
        std::fs::write(home.join("former"), "").unwrap();
        if let Ok(gate) = reach(&remembered, &Fixed::new(Vec::new()), NOTHING, false, Some(None), &mut Told::default()).await {
            passed.push(format!("the search, at {gate}"));
        }
        if listed(&node).await.0.is_some() {
            passed.push("a list".to_string());
        }
        assert!(kept() == before, "nothing is remembered of it");
        // Nor at first contact, where it is not remembered under the id that it claims.
        std::fs::remove_dir_all(home.join("nodes")).unwrap();
        for entry in ["wait", "start", "login"] {
            if met(entry, &gates[0]).await.is_ok() || pin.exists() {
                passed.push(format!("{entry} at first contact"));
                let _ = std::fs::remove_dir_all(home.join("nodes"));
            }
        }
        assert!(passed.is_empty(), "a former primary passed for:\n{}", passed.join("\n"));
    }

    /// Tracker #2508: a primary answers under its own id at the name of another one of the same cluster, a
    /// restored one or a former one that is switched on again. It proves all that it says, and it is one
    /// question nevertheless, before anything is sent.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    async fn another_primary_of_the_same_cluster_at_a_known_name_is_one_question() {
        use crate::auth::pin;
        if std::env::var_os("RAGON_TEST_DOOR_CASE").is_none() {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let mut run = std::process::Command::new("python3");
            run.arg(&fixture).arg("another").arg(std::env::current_exe().unwrap());
            let end = run.args(["--exact", "node::tests::another_primary_of_the_same_cluster_at_a_known_name_is_one_question", "--nocapture"]).output().unwrap();
            assert!(end.status.success(), "{}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr));
            return;
        }
        const DOOR: &str = "https://fixture.local";
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let model_port: u16 = std::env::var("RAGON_TEST_MODEL_PORT").unwrap().parse().unwrap();
        let port = format!("{DOOR}:{model_port}");
        let nodes = home.join("nodes");
        let mark = |name: &str, text: &str| std::fs::write(home.join(name), text).unwrap();
        let unmark = |name: &str| drop(std::fs::remove_file(home.join(name)));
        let record = || pin::trusted_at(&home, "fixture.local").unwrap();
        // What is held of the primary trusted at the name, and of the one that answers there now.
        let trusted: [&[(&str, &str)]; 2] = [&[("ca.pem", "cluster.pem")], &[("ca.pem", "machine.pem"), ("door-ca.pem", "cluster.pem")]];
        let met_before: [&[(&str, &str)]; 5] = [
            &[],
            &[("ca.pem", "cluster.pem")],
            &[("ca.pem", "another-machine.pem")],
            &[("ca.pem", "another-machine.pem"), ("door-ca.pem", "cluster.pem")],
            &[("ca.pem", "cluster.pem"), ("machine-ca.pem", "another-machine.pem")],
        ];
        let hold = |first: &[(&str, &str)], other: &[(&str, &str)]| {
            let _ = std::fs::remove_dir_all(&nodes);
            for (id, files) in [("fixture-id", first), ("another-id", other)] {
                for (file, authority) in files {
                    std::fs::create_dir_all(nodes.join(id)).unwrap();
                    std::fs::copy(home.join(authority), nodes.join(id).join(file)).unwrap();
                }
            }
            std::fs::create_dir_all(nodes.join(".names")).unwrap();
            std::fs::write(nodes.join(".names/fixture.local.id"), "fixture-id").unwrap();
        };
        let kept = |folder: &str| {
            let mut files = Vec::new();
            for dir in std::fs::read_dir(&nodes).unwrap().map(|dir| dir.unwrap().path()).filter(|dir| folder.is_empty() || dir.ends_with(folder)) {
                let inside = std::fs::read_dir(dir).unwrap().map(|file| file.unwrap().path()).filter(|file| !file.ends_with(".pins.lock"));
                files.extend(inside.map(|file| (file.clone(), std::fs::read(file).unwrap())));
            }
            files.sort();
            files
        };
        let met = async |entry: &str, gate: &str| match entry {
            "wait" => crate::auth::trust_pinned_ca(gate, &home).await.map(|_| ()),
            "start" => crate::auth::start(gate, &home, false).await.map(|_| ()),
            _ => crate::auth::commands::connect(gate, &home).await.map(|_| ()),
        };
        let node = Node { node: "another-id".into(), name: "fixture".into(), address: "::ffff:127.0.0.1".into(), model_port, ..Node::default() };
        let advert = || Advert { node: node.clone(), addresses: vec![node.address.clone()], state: "ready".into(), auth_primary: true, ..spark1() };
        let search = async || reach(&Inputs::default(), &Fixed::new(vec![advert()]), NOTHING, false, Some(None), &mut Told::default()).await;
        let mut passed = Vec::new();
        for (a, first) in trusted.into_iter().enumerate() {
            for (b, other) in met_before.into_iter().enumerate() {
                for gate in [DOOR, &port] {
                    let case = format!("trusted {a}, met before {b}, at {gate}");
                    hold(first, other);
                    let before = kept("");
                    mark("another", "another-id");
                    let mut question = None;
                    for entry in ["wait", "start", "login"] {
                        match met(entry, gate).await.map_err(|refused| refused.downcast::<pin::Replaced>()) {
                            Err(Ok(asked)) => {
                                assert_eq!((asked.node_id.as_str(), asked.former.as_deref()), ("another-id", Some("fixture-id")), "{case}: {entry}");
                                assert!(asked.to_string().contains("ragon login --reset-pin"), "{asked}");
                                question = Some(asked);
                            }
                            Err(Err(refused)) => passed.push(format!("{case}: {entry}: no question: {refused}")),
                            Ok(()) => passed.push(format!("{case}: {entry}")),
                        }
                    }
                    match search().await {
                        Ok(gate) => passed.push(format!("{case}: the search, at {gate}")),
                        Err(refused) => assert!(refused.is::<pin::Replaced>(), "{case}: the search: {refused}"),
                    }
                    if listed(&node).await.0.is_some() {
                        passed.push(format!("{case}: a list"));
                    }
                    if kept("") != before {
                        passed.push(format!("{case}: something was remembered"));
                    }
                    // After a yes nobody asks again, at the door or at the model port.
                    if let Some(question) = question.filter(|_| kept("") == before) {
                        write_node_file(&home.join(locator::NODE_FILE), &Node { node: "fixture-id".into(), ..node.clone() }).unwrap();
                        let own = kept("another-id");
                        crate::auth::trust_replaced(&home, &question).unwrap();
                        mark("trusted", "");
                        let followed = std::fs::read_to_string(home.join(locator::NODE_FILE)).unwrap();
                        assert!(followed.contains("another-id") && !followed.contains("fixture-id"), "{case}: {followed}");
                        unmark(locator::NODE_FILE);
                        assert_eq!(record().as_deref(), Some("another-id"), "{case}");
                        if other.len() == 2 {
                            assert!(kept("another-id") == own, "{case}: what was known of it stays");
                        }
                        for gate in [gate, DOOR, &port] {
                            for entry in ["wait", "start", "login"] {
                                met(entry, gate).await.unwrap_or_else(|asked| panic!("{case}: {entry} at {gate} after a yes: {asked}"));
                            }
                        }
                        search().await.unwrap_or_else(|asked| panic!("{case}: the search after a yes: {asked}"));
                        assert_eq!(record().as_deref(), Some("another-id"), "{case}");
                    }
                    unmark("trusted");
                }
            }
            // One that does not prove to be the machine it says it is: no question, whose yes would trust it.
            hold(first, &[]);
            let before = kept("");
            mark("another", "third-id");
            for entry in ["wait", "start", "login"] {
                let refused = met(entry, DOOR).await.unwrap_err();
                if refused.is::<pin::Replaced>() {
                    passed.push(format!("trusted {a}, unproven: {entry} asks"));
                }
                assert!(kept("") == before, "{entry}: {refused}");
            }
        }
        // Tracker #2559: the new one was met at its model port alone, and then the former one is on again.
        for gate in [DOOR, &port] {
            hold(&[("ca.pem", "machine.pem")], &[]);
            mark("another", "another-id");
            let asked = met("wait", &port).await.unwrap_err().downcast::<pin::Replaced>().unwrap();
            assert!(!nodes.join("another-id").exists(), "nothing is written before the answer");
            crate::auth::trust_replaced(&home, &asked).unwrap();
            unmark("another");
            let before = kept("");
            for entry in ["wait", "start", "login"] {
                match met(entry, gate).await {
                    Ok(()) => passed.push(format!("the former one is on again: {entry} at {gate}")),
                    Err(refused) => assert!(refused.is::<pin::Replaced>(), "{entry} at {gate}: {refused}"),
                }
            }
            if kept("") != before {
                passed.push(format!("the former one is on again, at {gate}: something was remembered"));
            }
        }
        // With its door closed nothing says that the two are of one cluster, and it is no refusal.
        mark("door-off", "");
        met("wait", &port).await.unwrap();
        unmark("door-off");
        // Nor are two clusters of one name, both trusted, a question.
        mark("another", "another-id");
        mark("trusted", "");
        for entry in ["wait", "start", "login"] {
            hold(&[("ca.pem", "stranger.pem")], &[("ca.pem", "another-machine.pem")]);
            met(entry, &port).await.unwrap_or_else(|asked| panic!("two clusters: {entry}: {asked}"));
            assert_eq!(record().as_deref(), Some("another-id"));
        }
        unmark("trusted");
        // One that does not show its authority is not taken by the pin it was once given.
        hold(trusted[0], met_before[1]);
        let before = kept("");
        mark("another", "another-id");
        mark("no-ca", "");
        for entry in ["wait", "start", "login"] {
            if met(entry, DOOR).await.is_ok() {
                passed.push(format!("{entry}, without its authority"));
            }
        }
        unmark("no-ca");
        assert!(kept("") == before);
        // A name without a record is a first contact, also for a primary known by another name.
        mark("trusted", "");
        hold(trusted[0], met_before[3]);
        std::fs::remove_file(nodes.join(".names/fixture.local.id")).unwrap();
        met("wait", DOOR).await.unwrap();
        if record().as_deref() != Some("another-id") {
            passed.push("a name at which nobody is remembered".to_string());
        }
        assert!(passed.is_empty(), "another primary passed for:\n{}", passed.join("\n"));
    }

    /// Tracker #2507: nor do the clients that a session, the relay and the desktop installer make for
    /// themselves take a former primary for the one whose authority they hold.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    async fn no_client_of_its_own_takes_a_former_primary_at_the_clusters_name() {
        if std::env::var_os("RAGON_TEST_DOOR_CASE").is_none() {
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/closed_model_port.py");
            let mut run = std::process::Command::new("python3");
            run.arg(&fixture).arg("former").arg(std::env::current_exe().unwrap());
            let end = run.args(["--exact", "node::tests::no_client_of_its_own_takes_a_former_primary_at_the_clusters_name", "--nocapture"]).output().unwrap();
            assert!(end.status.success(), "{}{}", String::from_utf8_lossy(&end.stdout), String::from_utf8_lossy(&end.stderr));
            return;
        }
        crate::destination::without_vpn();
        let home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let port: u16 = std::env::var("RAGON_TEST_MODEL_PORT").unwrap().parse().unwrap();
        crate::auth::switcher::save_entry(&home, "fixture-id", serde_json::json!({})).unwrap();
        let pin = crate::auth::pin::path(&home, "fixture-id");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::copy(home.join("cluster.pem"), &pin).unwrap();
        let info = async |client: reqwest::Client, gate: &str| crate::auth::fetch_info(&client, gate).await.is_some();
        // Whether the client of that name reaches whoever answers at `host` and `port`.
        let reached = async |client: &str, host: &str, port: u16| {
            let gate = format!("https://{host}:{port}");
            let url = reqwest::Url::parse(&gate).unwrap();
            match client {
                "a remote session" => {
                    let plan = crate::remote_attach::prepare(std::env::consts::OS, &home, "fixture-id", &format!("wss://{host}:{port}/"), Some("a-key"), None).unwrap();
                    let client = crate::remote_attach::pinned_client(&plan).unwrap();
                    // What a session's start asks first: a refusal ends the start, before Codex gets the key.
                    let started = crate::remote_default::say_place(&client, &plan.target.http_url(), "a-key").await;
                    let there = info(client, &gate).await;
                    assert!(there == started.is_ok(), "{gate}: {started:?}");
                    there
                }
                "a relay command" => {
                    let account = crate::relay_cmd::Account { home: home.clone(), bearer: "a-key".into(), primary: "fixture-id".into() };
                    let nobody: crate::auth::Resolver<'_> = &|_, _| panic!("no VPN name is asked for");
                    info(crate::relay_cmd::relay_client(url, &account, nobody).await.unwrap().1, &gate).await
                }
                // The connection that carries the session (tracker #2548), as `connect_websocket_endpoint` in Codex's
                // app-server-client makes it: here with the authority that a session's start hands to Codex.
                "Codex's own connection" | "Codex's own connection to a typed address" => {
                    let address = format!("wss://{host}:{port}/");
                    let plan = crate::remote_attach::prepare(std::env::consts::OS, &home, "fixture-id", &address, Some("a-key"), None).unwrap();
                    if client == "Codex's own connection" {
                        crate::remote_default::hand_over(Some(&plan), Some(&plan.pin.ca_path), None);
                    } else {
                        // SAFETY: this process runs this one test, on one thread.
                        unsafe { std::env::set_var(crate::auth::CA_ENV, &pin) };
                    }
                    // Codex takes the address as a URL writes it, without the default port.
                    let address = reqwest::Url::parse(&address).unwrap().to_string();
                    let tls = crate::remote_default::dial_tls(&address).unwrap();
                    match tokio_tungstenite::connect_async_tls_with_config(&address, None, false, tls).await {
                        // The fixture answers in HTTP/1.0 and speaks no WebSocket: whoever passed was asked, and answers that.
                        Ok(_) | Err(tokio_tungstenite::tungstenite::Error::Protocol(tokio_tungstenite::tungstenite::error::ProtocolError::WrongHttpVersion)) => true,
                        Err(tokio_tungstenite::tungstenite::Error::Io(_) | tokio_tungstenite::tungstenite::Error::Tls(_)) => false,
                        Err(other) => panic!("{address}: {other}"),
                    }
                }
                "the relay's forwarder" => {
                    let (id, tls) = crate::relay_forward::primary_tls(url.as_str()).unwrap();
                    assert_eq!(id, "fixture-id");
                    let tcp = tokio::net::TcpStream::connect((host, port)).await.unwrap();
                    let name = rustls::pki_types::ServerName::try_from(host.to_string()).unwrap();
                    tokio_rustls::TlsConnector::from(tls).connect(name, tcp).await.is_ok()
                }
                _ => info(crate::app::installer_client(&url, &home, Some(&pin), Duration::from_secs(5)).unwrap(), &gate).await,
            }
        };
        let mut passed = Vec::new();
        for client in ["Codex's own connection to a typed address", "Codex's own connection", "a remote session", "a relay command", "the relay's forwarder", "the desktop installer"] {
            for (host, port) in [("fixture.local", 443), ("ragon.local", 443), ("fixture.local", port), ("ragon.local", port)] {
                assert!(reached(client, host, port).await, "{client} reaches the primary itself at {host}:{port}");
                std::fs::write(home.join("former"), "").unwrap();
                if reached(client, host, port).await {
                    passed.push(format!("{client} at {host}:{port}"));
                }
                std::fs::remove_file(home.join("former")).unwrap();
            }
        }
        assert!(passed.is_empty(), "a former primary passed for:\n{}", passed.join("\n"));
    }
}
