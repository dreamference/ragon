//! `ragon advise`: the advisor hooks and the by-hand question (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md
//! section 3). The logic is the `ragon-advise` crate; this file reads stdin and the environment and adds
//! the compaction ledger to the packet.
//!
//! `ragon advise --hook <PostToolUse|Stop>` is a hook command: JSON on stdin, JSON on stdout, exit 0
//! always, so a failing advisor never shows up in a session. `ragon advise "<question>"` asks once.

use std::io::Read;
use std::path::Path;

const USAGE: &str = "Usage: ragon advise --hook <PostToolUse|Stop> (a Codex hook: JSON on stdin) | ragon advise --status | ragon advise \"<question>\"";

pub fn run_cli(args: &[String]) -> i32 {
    let started = std::time::Instant::now();
    let mut env = ragon_advise::Env::from_process();
    // Air-gap `on` limits a consult to the paired local node. The level is read by the canonical
    // command reader (the thread's own policy, then the root session's, and the seal), exactly as
    // for a command the agent runs, so a child without a policy of its own inherits its parent's
    // restriction. Both entry points, the hook and `ragon advise "<q>"`, take it here (AD1 F3).
    env.airgap = air_gap_on();
    let consults = match args.first().map(String::as_str) {
        Some("--hook") => true,
        Some(question) => !question.starts_with("--"),
        None => false,
    };
    if consults {
        env.set_time_limit(&crate::compaction::dreamference_settings(), started);
        bind_trusted_record(&mut env);
    }
    match args.first().map(String::as_str) {
        Some("--hook") => {
            let Some(event) = args.get(1).and_then(|name| ragon_advise::Event::parse(name)) else {
                eprintln!("{USAGE}");
                return 2;
            };
            let mut input = String::new();
            if std::io::stdin().read_to_string(&mut input).is_err() {
                return 0;
            }
            let ledger = |rollout: &str, cwd: &Path| {
                let status = crate::ledger::git_status(cwd);
                crate::ledger::Ledger::from_rollout(rollout, cwd, status.as_deref()).render()
            };
            if let Some(answer) = ragon_advise::run_hook(event, &input, &env, &ledger) {
                println!("{answer}");
            }
            0
        }
        Some("--status") => {
            println!("{}", status(&env, &discover));
            0
        }
        Some(question) if !question.starts_with("--") => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
            match ragon_advise::ask(&env, &args.join(" "), &cwd) {
                Ok(advice) => {
                    println!("{advice}");
                    0
                }
                Err(reason) => {
                    eprintln!("ragon advise: no advice: {reason}");
                    1
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// Whether air-gap is on for this process, from the canonical reader of a command's level.
pub fn air_gap_on() -> bool {
    ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On
}

/// What one browse found, split by identity: a node whose identity is pinned is paired; the rest
/// are advertisements anyone on the network could make (AD1 F1).
struct Discovery {
    paired: Vec<(crate::node::Advert, std::path::PathBuf)>,
    unpaired: Vec<crate::node::Advert>,
}

fn discover() -> Discovery {
    use crate::node::Browser;
    let codex_home = ragon_airgapped::codex_home();
    let pin_of = |id: &str| {
        let home = codex_home.as_deref()?;
        Some(crate::auth::pin::path(home, id)).filter(|path| !id.trim().is_empty() && path.is_file())
    };
    let (mut paired, mut unpaired) = (Vec::new(), Vec::new());
    for advert in crate::node::MdnsBrowser.browse(None) {
        match pin_of(&advert.node.node) {
            Some(pin) => paired.push((advert, pin)),
            None => unpaired.push(advert),
        }
    }
    Discovery { paired, unpaired }
}

fn peer(advert: &crate::node::Advert) -> ragon_advise::resolve::Peer {
    ragon_advise::resolve::Peer { name: advert.node.name.clone(), url: advert.node.model_url(), advisor: advert.advisor }
}

fn resolve_among(found: &Discovery, env: &ragon_advise::Env, browse: &dyn Fn() -> Vec<ragon_advise::resolve::Peer>) -> Option<ragon_advise::resolve::Resolved> {
    use ragon_advise::resolve;
    let config = std::env::var("RAGON_ADVISOR_NODE").ok().filter(|v| !v.trim().is_empty());
    let remembered = resolve::recall(&env.home);
    let paired: Vec<resolve::Peer> = found.paired.iter().map(|(advert, _)| peer(advert)).collect();
    resolve::resolve(&resolve::Inputs { config_node: config.as_deref(), remembered: remembered.as_deref(), paired: &paired, browse })
}

/// The address, the pinned CA and the paired flag all come from ONE record: the paired node that
/// resolves, with the pin of its own identity. Nothing of them is read from the environment, so a
/// caller cannot pair an address with another node's CA or mark an address paired. With no paired
/// advisor the flag is false and no CA is set: only a loopback address can then be called, and not
/// under air-gap (AD1 F3).
fn bind_trusted_record(env: &mut ragon_advise::Env) {
    env.paired = false;
    env.ca_file = None;
    let found = discover();
    let none = || Vec::new();
    let Some(resolved) = resolve_among(&found, env, &none) else { return };
    let Some((advert, pin)) = found.paired.iter().find(|(advert, _)| advert.node.name == resolved.peer.name) else { return };
    env.url = Some(advert.node.model_url().replacen("http://", "https://", 1));
    env.ca_file = Some(pin.clone());
    env.paired = true;
}

/// `ragon advise --status`: the resolved advisor node and the level. `RAGON_ADVISOR_NODE` is the
/// user's `advisor.node`, which the launcher exports; the level is the one `Env` carries.
///
/// At air-gap `on` it never browses: a browse is multicast DNS, and the desktop app runs this
/// command by itself for its "Advisor" line, so nobody asked for those packets (#864). It then says
/// what this machine remembers. A consult still looks for its paired node.
fn status(env: &ragon_advise::Env, discover: &dyn Fn() -> Discovery) -> String {
    use ragon_advise::resolve;
    if env.airgap {
        return resolve::status_unsearched(resolve::recall(&env.home).as_deref(), env.level);
    }
    let found = discover();
    let unpaired: Vec<resolve::Peer> = found.unpaired.iter().map(peer).collect();
    let browse = || unpaired.clone();
    let resolved = resolve_among(&found, env, &browse);
    if let Some(found) = &resolved {
        resolve::remember(&env.home, &found.peer.name);
    }
    let suggestion = if resolved.is_none() { unpaired.iter().find(|p| p.advisor).cloned() } else { None };
    resolve::status_with(resolved.as_ref(), env.level, suggestion.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_browses_the_network_at_off_and_never_at_on() {
        let home = std::env::temp_dir().join(format!("ragon-advise-status-{}", std::process::id()));
        ragon_advise::resolve::remember(&home, "advisor-box");
        let browses = std::cell::Cell::new(0);
        let discover = || {
            browses.set(browses.get() + 1);
            Discovery { paired: Vec::new(), unpaired: Vec::new() }
        };
        let mut env = ragon_advise::Env::from_process();
        env.home = home.clone();

        env.airgap = true;
        let on = status(&env, &discover);
        assert_eq!(browses.get(), 0);
        assert!(on.starts_with("advisor node: advisor-box (remembered from the last session)\n"), "{on}");

        env.airgap = false;
        let off = status(&env, &discover);
        assert_eq!(browses.get(), 1);
        assert!(off.starts_with("advisor node: none\n"), "{off}");
        let _ = std::fs::remove_dir_all(home);
    }
}
