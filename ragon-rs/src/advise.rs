//! `ragon advise`: the advisor hooks and the by-hand question (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md
//! section 3). The logic is the `ragon-advise` crate; this file reads stdin and the environment and adds
//! the compaction ledger to the packet.
//!
//! `ragon advise --hook <PostToolUse|Stop>` is a hook command: JSON on stdin, JSON on stdout, exit 0
//! always, so a failing advisor never shows up in a session. `ragon advise "<question>"` asks once.

use std::io::{Read, Write};
use std::path::Path;

const USAGE: &str = "Usage: ragon advise --hook <PostToolUse|Stop> (a Codex hook: JSON on stdin) | ragon advise --status | ragon advise \"<question>\"";

pub fn run_cli(args: &[String]) -> i32 {
    use ragon_advise::setup;
    let started = std::time::Instant::now();
    let first = args.first().map(String::as_str);
    let hook = first == Some("--hook");
    let is_manual = first.is_some_and(|arg| !arg.starts_with("--"));
    let recorded = setup::state_dir().map(|dir| setup::read(&dir)).unwrap_or_default();
    // A hook compares the setup with what its session was handed at start, so a setup changed since
    // then is not consulted. A by-hand question and `--status` have no session: they take the
    // current setup.
    let current = setup::exports(&recorded);
    let mut env = ragon_advise::Env::from_vars(Some(recorded.clone()), &|name| {
        if !hook && setup::ALL.contains(&name) {
            current.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone())
        } else {
            std::env::var(name).ok()
        }
    });
    // Air-gap `on` limits a consult to the paired local node. The level is read by the canonical
    // command reader (the thread's own policy, then the root session's, and the seal), exactly as
    // for a command the agent runs, so a child without a policy of its own inherits its parent's
    // restriction. Both entry points, the hook and `ragon advise "<q>"`, take it here (AD1 F3).
    env.airgap = air_gap_on();
    if is_manual || hook {
        let settings = crate::compaction::dreamference_settings();
        env.stream = stream_enabled_in(&settings);
        env.set_time_limit(&settings, started);
        bind_record(&mut env, &recorded, discover);
    }
    match first {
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
            println!("{}", status(&env, &recorded, discover));
            0
        }
        Some(question) if !question.starts_with("--") => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
            match manual(&env, &args.join(" "), &cwd, &mut std::io::stdout()) {
                Ok(()) => 0,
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

fn manual(env: &ragon_advise::Env, question: &str, cwd: &Path, out: &mut (impl Write + Send)) -> Result<(), String> {
    let mut shown = false;
    let answer = ragon_advise::hook::ask_answer(env, question, cwd, |text| {
        out.write_all(text.as_bytes())?;
        out.flush()?;
        shown = true;
        Ok(())
    });
    if shown { writeln!(out).map_err(|e| e.to_string())?; }
    let mut answer = answer?;
    if shown { answer.next_step.clear(); }
    let remaining = answer.render();
    if !shown || !remaining.is_empty() { writeln!(out, "{remaining}").map_err(|e| e.to_string())?; }
    Ok(())
}

pub fn session_stream_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(stream_enabled)
}

fn stream_enabled() -> bool {
    stream_enabled_in(&crate::compaction::dreamference_settings())
}

fn stream_enabled_in(settings: &toml::Table) -> bool {
    settings.get("features")
        .and_then(|features| features.get("advisor_stream")).and_then(toml::Value::as_bool) == Some(true)
}

/// The hook protocol reserves stdout for its final JSON. While the hook runs, the
/// terminal reads the in-progress advice belonging to its own session.
pub fn hook_preview<T: std::fmt::Display>(thread: Option<T>) -> Option<String> {
    let session = thread?.to_string();
    let home = ragon_advise::hook::advisor_home(&|key| std::env::var(key).ok().filter(|v| !v.is_empty()));
    ragon_advise::store::Store::new(&home).current_preview(&session)
}

/// Whether air-gap is on for this process, from the canonical reader of a command's level.
pub fn air_gap_on() -> bool {
    ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On
}

/// What one browse found, split by identity: a node whose identity is pinned is paired; the rest
/// are advertisements anyone on the network could make (AD1 F1).
pub struct Discovery {
    pub paired: Vec<(crate::node::Advert, std::path::PathBuf)>,
    pub unpaired: Vec<crate::node::Advert>,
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

/// True for the address `ragon-admin advisor setup` records: plain http on this machine, no CA.
fn on_this_box(setup: &ragon_advise::setup::Setup) -> bool {
    setup.ca_file.is_empty()
        && ragon_advise::client::parse_url(&setup.url, None)
            .is_some_and(|endpoint| !endpoint.https && ragon_advise::client::is_loopback(&endpoint.host))
}

/// The address, the CA and the paired flag a consult uses all come from ONE record, never from the
/// environment (AD1 F3). The verified setup is that record when it serves on this box: `link.bind`
/// ties its loopback address to the peer the owner paired, and it advertises nothing, so there is
/// nothing to browse for. Any other setup must also be the paired node that resolves now, with the
/// same address and the pin of its own identity; otherwise no address is left to call.
pub fn bind_record(env: &mut ragon_advise::Env, setup: &ragon_advise::setup::Setup, discover: impl FnOnce() -> Discovery) {
    env.paired = false;
    env.ca_file = None;
    env.url = None;
    env.set_up = env.set_up && setup.installed && setup.pair.is_some();
    if !env.set_up {
        return;
    }
    if on_this_box(setup) {
        env.url = Some(setup.url.clone());
        env.paired = true;
        return;
    }
    let found = discover();
    let Some(resolved) = resolve_among(&found, env, &Vec::new) else { return };
    let Some((advert, pin)) = found.paired.iter().find(|(advert, _)| advert.node.name == resolved.peer.name) else { return };
    let url = advert.node.model_url().replacen("http://", "https://", 1);
    if setup.url == url && Path::new(&setup.ca_file) == pin.as_path() {
        env.url = Some(url);
        env.ca_file = Some(pin.clone());
        env.paired = true;
    }
}

/// `ragon advise --status`: the resolved advisor node, the level and whether a session here asks it.
/// `RAGON_ADVISOR_NODE` is the user's `advisor.node`, which the launcher exports; the level is the
/// one `Env` carries.
pub fn status(env: &ragon_advise::Env, setup: &ragon_advise::setup::Setup, discover: impl FnOnce() -> Discovery) -> String {
    use ragon_advise::resolve;
    if env.set_up && on_this_box(setup) {
        let peer = resolve::Peer { name: "this box".to_string(), url: setup.url.clone(), advisor: true };
        return resolve::status(Some(&resolve::Resolved { peer, source: resolve::Source::Setup }), env.level);
    }
    let found = discover();
    let unpaired: Vec<resolve::Peer> = found.unpaired.iter().map(peer).collect();
    let browse = || unpaired.clone();
    let resolved = resolve_among(&found, env, &browse);
    if let Some(found) = &resolved {
        resolve::remember(&env.home, &found.peer.name);
    }
    let suggestion = if resolved.is_none() { unpaired.iter().find(|p| p.advisor).cloned() } else { None };
    // A node that resolves is only available: a hook asks the one this box's own setup recorded.
    if !env.set_up {
        return resolve::status_not_set_up(resolved.as_ref(), env.level, suggestion.as_ref());
    }
    resolve::status_with(resolved.as_ref(), env.level, suggestion.as_ref())
}

/// Hands the session's hooks the advisor's address, CA and paired flag from the setup state alone,
/// and removes inherited ones when the advisor is not set up. An `advise` command starts no session:
/// a hook must see what its own session was handed, to notice a setup changed since (`run_cli`).
pub fn export_setup_env_for(subcommand: Option<&str>) {
    use ragon_advise::setup;
    if subcommand == Some("advise") {
        return;
    }
    let recorded = setup::state_dir().map(|dir| setup::read(&dir)).unwrap_or_default();
    // SAFETY: called once at launcher start, before the session's child processes exist; the
    // variables are read only by `ragon advise` hooks that Codex starts afterwards.
    for name in setup::ALL {
        unsafe { std::env::remove_var(name) };
    }
    for (name, value) in setup::exports(&recorded) {
        unsafe { std::env::set_var(name, value) };
    }
}

#[cfg(test)]
mod stream_tests;
