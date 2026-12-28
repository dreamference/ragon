//! Which advisor a session uses, and what `ragon advise --status` says about it
//! (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md sections 2, 3.6 and 5.4).
//!
//! The advisor is resolved apart from the coder, first match wins: `advisor.node` in the user's
//! config, the node remembered from the last session, the paired nodes that advertise `advisor=1`;
//! a browse only suggests an unpaired one (AD1 F1). No match means no advisor and the session runs as before (ADV-N2): nothing is
//! registered, nothing is printed, and the only cost is the resolution itself. A session registers
//! its hooks only for the advisor that the setup of this box recorded; a node that resolves without
//! that setup is shown by `--status` and not asked.
use crate::hook::Level;
use serde_json::{Value, json};
use std::path::Path;

/// A node as the client sees it: its name, where its model server answers, and whether it
/// advertises `advisor=1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub name: String,
    pub url: String,
    pub advisor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Config,
    Remembered,
    Paired,
    Setup,
    Cluster,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Config => "advisor.node in the config",
            Source::Remembered => "remembered from the last session",
            Source::Paired => "a paired node that advertises advisor=1",
            Source::Setup => "set up by ragon-admin advisor setup",
            Source::Cluster => "asked through the cluster's primary",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub peer: Peer,
    pub source: Source,
}

/// What the client knows when it resolves. `paired` is the nodes whose identity is pinned. `browse`
/// is read only by [`suggest`]; the caller bounds it (2 seconds, ADV-N2).
pub struct Inputs<'a> {
    pub config_node: Option<&'a str>,
    pub remembered: Option<&'a str>,
    pub paired: &'a [Peer],
    pub browse: &'a dyn Fn() -> Vec<Peer>,
}

/// The one paired node of this name. A name two of them share leads to neither: which is listed first
/// changes from one browse to the next.
pub fn named(peers: &[Peer], name: &str) -> Option<usize> {
    match sharing(peers, name)[..] {
        [index] => Some(index),
        _ => None,
    }
}

/// The positions of the paired nodes of this name.
pub fn sharing(peers: &[Peer], name: &str) -> Vec<usize> {
    let name = name.trim();
    (0..peers.len()).filter(|index| !name.is_empty() && peers[*index].name.eq_ignore_ascii_case(name)).collect()
}

/// First match wins, among the PAIRED nodes only (the node channel's pinned identities). A
/// configured or remembered name is looked for in the paired list alone, and a name that is not
/// paired falls through. A name several paired nodes share means the one of them that advertises the
/// advisor, and no node at all when that is not exactly one. The browse never selects a node: an advertisement is unauthenticated, so
/// any host on the LAN could claim `advisor=1` and receive every packet (AD1 F1). See [`suggest`].
pub fn resolve(inputs: &Inputs) -> Option<Resolved> {
    let (index, source) = select_paired(inputs.paired, inputs.config_node, inputs.remembered)?;
    Some(Resolved { peer: inputs.paired[index].clone(), source })
}

/// Return the position of the selected peer, so a caller projecting its own paired records into
/// this list can keep the selected record even when display names coincide.
pub fn select_paired(paired: &[Peer], config_node: Option<&str>, remembered: Option<&str>) -> Option<(usize, Source)> {
    let by_name = [(config_node, Source::Config), (remembered, Source::Remembered)];
    for (name, source) in by_name {
        let Some(name) = name else { continue };
        if let Some(index) = named(paired, name) {
            return Some((index, source));
        }
        let same = sharing(paired, name);
        if !same.is_empty() {
            let mut advisors = same.into_iter().filter(|index| paired[*index].advisor);
            let only = advisors.next().filter(|_| advisors.next().is_none())?;
            return Some((only, Source::Paired));
        }
    }
    paired.iter().position(|p| p.advisor).map(|index| (index, Source::Paired))
}

/// The one browse, bounded by the caller: an unpaired node that advertises `advisor=1`. It is only a
/// suggestion to pair that node first; nothing is sent to it.
pub fn suggest(inputs: &Inputs) -> Option<Peer> {
    (inputs.browse)().into_iter().find(|p| p.advisor)
}

/// The file in the advisor's folder that remembers the node of the last session.
const REMEMBERED: &str = "node";

pub fn recall(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join(REMEMBERED)).ok()?;
    let name = text.trim();
    (!name.is_empty()).then(|| name.to_string())
}

pub fn remember(home: &Path, name: &str) {
    if std::fs::create_dir_all(home).is_ok() {
        let _ = std::fs::write(home.join(REMEMBERED), format!("{name}\n"));
    }
}

pub fn level_name(level: Level) -> &'static str {
    match level {
        Level::Off => "off",
        Level::Verdict => "verdict",
        Level::Auto => "auto",
    }
}

/// `advisor.level`: `off`, `verdict` or `auto`; anything else is `auto`, the default.
pub fn parse_level(text: Option<&str>) -> Level {
    match text.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("off") => Level::Off,
        Some("verdict") => Level::Verdict,
        _ => Level::Auto,
    }
}

/// What `ragon advise --status` prints: the resolved node and the level, and what a session would do.
pub fn status(resolved: Option<&Resolved>, level: Level) -> String {
    status_with(resolved, level, None)
}

/// [`status`] with the unpaired advisor the browse found, if any (a suggestion to pair, never used).
pub fn status_with(resolved: Option<&Resolved>, level: Level, suggestion: Option<&Peer>) -> String {
    let mut lines = Vec::new();
    match resolved {
        Some(r) => {
            lines.push(format!("advisor node: {} ({})", r.peer.name, r.source.label()));
            lines.push(format!("level: {}", level_name(level)));
            lines.push(
                match level {
                    Level::Auto => "a session consults it when stuck and before it stops (verdict)",
                    Level::Verdict => "a session consults it before it stops only; no stuck consults",
                    Level::Off => "a session does not consult it (advisor.level is off)",
                }
                .to_string(),
            );
        }
        None => {
            lines.push("advisor node: none".to_string());
            lines.push(format!("level: {} (moot: no advisor node resolves)", level_name(level)));
            lines.push("a session runs without advice; assign the advisor model to a paired node, or set advisor.node to a paired node".to_string());
            if let Some(peer) = suggestion {
                lines.push(format!("{} advertises an advisor but is not paired; pair it first, nothing is sent to an unpaired node", peer.name));
            }
        }
    }
    lines.join("\n")
}

/// A status text with the line that says the network was not searched (air-gap `on`).
pub fn unsearched(known: &str) -> String {
    format!("{known}\nairgapped is on: the local network was not searched for nodes")
}

/// The status without a look at the network, which air-gap `on` asks for, when the setup of this box
/// gives its sessions nobody to ask: the node remembered from the last session, which was paired when
/// it was remembered. `set_up` is as in [`status_not_asked`].
pub fn status_unsearched(remembered: Option<&str>, level: Level, set_up: bool) -> String {
    let resolved = remembered.map(|name| Resolved {
        peer: Peer { name: name.to_string(), url: String::new(), advisor: true },
        source: Source::Remembered,
    });
    unsearched(&status_not_asked(resolved.as_ref(), level, None, set_up))
}

/// [`status_with`] for a node that resolves and that no session of this box asks: nothing is set up
/// here, or (`set_up`) the setup recorded here does not name that node with its address and pin.
pub fn status_not_asked(resolved: Option<&Resolved>, level: Level, suggestion: Option<&Peer>, set_up: bool) -> String {
    let Some(found) = resolved else { return status_with(None, level, suggestion) };
    let (moot, why) = if set_up {
        (
            "the setup recorded on this box does not name this node",
            "a session does not consult it; sessions ask only the advisor that ragon-admin advisor setup recorded on this box",
        )
    } else {
        ("the advisor is not set up on this box", "a session does not consult it; set it up with ragon-admin advisor setup")
    };
    [
        format!("advisor node: {} ({})", found.peer.name, found.source.label()),
        format!("level: {} (moot: {moot})", level_name(level)),
        why.to_string(),
    ]
    .join("\n")
}

/// The one-line status message of a consult (section 3.1).
pub fn status_message(node: &str, limit_minutes: u64) -> String {
    format!("Advisor on {node} is reviewing (up to {limit_minutes} min)")
}

/// Whether a running hook's message is [`status_message`]'s.
pub fn is_consult(message: &str) -> bool {
    message.contains("Advisor on ") && message.contains(" is reviewing (up to ")
}

/// One word of a command line, quoted for the shell Codex runs hook commands through (a path with a
/// space or a metacharacter stays one word and runs nothing else; AD1 F7).
pub fn shell_word(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_-./:+@\\".contains(c));
    if plain {
        word.to_string()
    } else if cfg!(windows) {
        format!("\"{}\"", word.replace('"', ""))
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// When Codex runs the `SessionStart` hook: a session that begins, not one that is resumed, forked or compacted.
pub const START_MATCHER: &str = "startup|clear";
/// How long Codex waits for that hook, in seconds. The hook gives git two.
const START_TIMEOUT_SECS: u64 = 10;

/// The hook entries the launcher registers for the main session, each running the installed binary
/// as `ragon advise --hook <event>` with an explicit `timeout_sec`. With no advisor resolved there
/// are none, so a session without an advisor sees no hook at all (ADV-N2); `off` registers none either.
pub fn hook_registration(resolved: Option<&Resolved>, level: Level, binary: &str, timeout_secs: u64) -> Vec<Value> {
    let Some(resolved) = resolved.filter(|_| level != Level::Off) else { return Vec::new() };
    let minutes = timeout_secs.saturating_sub(30).div_ceil(60).max(1);
    let entry = |event: &str| {
        json!({
            "event": event,
            "command": format!("{} advise --hook {event}", shell_word(binary)),
            "timeout_sec": timeout_secs,
            "statusMessage": status_message(&resolved.peer.name, minutes),
        })
    };
    // It asks nobody, so no line says that a review runs.
    let start = json!({
        "event": "SessionStart",
        "command": format!("{} advise --hook SessionStart", shell_word(binary)),
        "timeout_sec": START_TIMEOUT_SECS,
    });
    vec![entry("PostToolUse"), entry("Stop"), start]
}

/// ADV-N4: printed by `ragon node use` before a coding session starts on a node that advertises `advisor=1`.
pub fn forced_use_warning(node: &str) -> String {
    format!(
        "Warning: {node} is the advisor node. A coding session there fights the advisor's page cache and slows every consult; \
         the session will run, and the advisor's queue rule still applies. Use another node for coding."
    )
}
