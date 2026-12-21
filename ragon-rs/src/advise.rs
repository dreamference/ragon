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
        env.stream = stream_enabled();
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
            println!("{}", status(&env));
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
    stream_enabled_at(Path::new(""))
}

fn stream_enabled_at(cwd: &Path) -> bool {
    crate::config_file_at(cwd)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|settings| settings.get("features")?.get("advisor_stream")?.as_bool())
        .unwrap_or(false)
}

/// The hook protocol reserves stdout for its final JSON. While the hook runs, the
/// terminal reads the in-progress advice belonging to its own session.
pub fn hook_preview<T: std::fmt::Display>(thread: Option<T>) -> Option<String> {
    let session = thread?.to_string();
    advisor_store().current_preview(&session)
}

fn advisor_store() -> ragon_advise::store::Store {
    let home = ragon_advise::hook::advisor_home(&|key| std::env::var(key).ok().filter(|v| !v.is_empty()));
    ragon_advise::store::Store::new(&home)
}

/// The app-server listener owns one preview for its subscribed thread. A terminal
/// turn event clears it even when the interrupted hook never sends a completion.
pub struct HookPreview {
    turn: String,
    run: String,
    previous: String,
}

impl HookPreview {
    pub fn next(&mut self, thread: impl std::fmt::Display) -> Option<(String, String, String)> {
        self.next_from(&advisor_store(), &thread.to_string())
    }

    fn next_from(
        &mut self,
        store: &ragon_advise::store::Store,
        thread: &str,
    ) -> Option<(String, String, String)> {
        let text = store.current_preview(thread)?;
        if text.trim().is_empty() || self.previous == text {
            return None;
        }
        self.previous.clone_from(&text);
        Some((self.turn.clone(), self.run.clone(), text))
    }
}

pub fn track_hook_preview(
    preview: &mut Option<HookPreview>,
    event: &codex_protocol::protocol::EventMsg,
    cwd: &Path,
) {
    use codex_protocol::protocol::EventMsg;

    match event {
        EventMsg::HookStarted(event)
            if event.run.status_message.as_deref().is_some_and(|text| text.starts_with("Advisor on ")) =>
        {
            *preview = event.turn_id.as_ref()
                .filter(|_| stream_enabled_at(cwd))
                .map(|turn| HookPreview {
                    turn: turn.clone(),
                    run: event.run.id.clone(),
                    previous: String::new(),
                });
        }
        EventMsg::HookCompleted(event) if preview.as_ref().is_some_and(|active| active.run == event.run.id) => {
            *preview = None;
        }
        EventMsg::TurnComplete(_) | EventMsg::TurnAborted(_) => *preview = None,
        _ => {}
    }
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

/// The address, the pinned CA and the paired flag all come from ONE record: the paired node that
/// resolves, with the pin of its own identity. Nothing of them is read from the environment, so a
/// caller cannot pair an address with another node's CA or mark an address paired. With no paired
/// advisor the flag is false and no CA is set: only a loopback address can then be called, and not
/// under air-gap (AD1 F3).
fn bind_trusted_record(env: &mut ragon_advise::Env) {
    let setup = ragon_advise::setup::state_dir().map(|dir| ragon_advise::setup::read(&dir)).unwrap_or_default();
    bind_record(env, &discover(), &setup);
}

/// The binding itself, on a given discovery and setup state. The hook was handed the address and CA
/// the setup recorded and `Env::from_vars` checked them; the record resolved here replaces both, so
/// it must be that same record. A discovery that resolves to another (even legitimately paired)
/// node, address or CA, or to none, leaves the advisor not set up for this call.
pub fn bind_record(env: &mut ragon_advise::Env, found: &Discovery, setup: &ragon_advise::setup::Setup) {
    env.paired = false;
    env.ca_file = None;
    let none = || Vec::new();
    let resolved = resolve_among(found, env, &none);
    let record = resolved.and_then(|resolved| found.paired.iter().find(|(advert, _)| advert.node.name == resolved.peer.name));
    let Some((advert, pin)) = record else {
        env.set_up = false;
        return;
    };
    let url = advert.node.model_url().replacen("http://", "https://", 1);
    if env.set_up && !(setup.installed && setup.paired && setup.url == url && std::path::Path::new(&setup.ca_file) == pin.as_path()) {
        env.set_up = false;
        return;
    }
    env.url = Some(url);
    env.ca_file = Some(pin.clone());
    env.paired = true;
}

/// `ragon advise --status`: the resolved advisor node and the level. `RAGON_ADVISOR_NODE` is the
/// user's `advisor.node`, which the launcher exports; the level is the one `Env` carries.
/// Launcher glue: the browse is the real mDNS one, so only the pure parts are tested (tests/resolve.rs).
fn status(env: &ragon_advise::Env) -> String {
    use ragon_advise::resolve;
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

/// The launcher's export (rows 6 and 7 of the 0.9.11 advisor plan): from the setup state alone it sets
/// `RAGON_ADVISOR_URL`, `RAGON_ADVISOR_CA` and `RAGON_ADVISOR_PAIRED` for the session's hooks, and it
/// removes any it inherited when the advisor is not set up (removed, or never set up).
/// A command that is the advisor's own (`ragon advise ...`, the hook a session starts) keeps what its
/// parent session exported, so it can tell a setup change since the session began; every other
/// command starts a session and takes the current state.
pub fn export_setup_env_for(subcommand: Option<&str>) {
    if subcommand != Some("advise") {
        export_setup_env();
    }
}

pub fn export_setup_env() {
    use ragon_advise::setup;
    let setup_state = setup::state_dir().map(|dir| setup::read(&dir)).unwrap_or_default();
    // SAFETY: called once at launcher start, before the session's child processes exist; the
    // variables are read only by `ragon advise` hooks that Codex starts afterwards.
    for name in setup::ALL {
        unsafe { std::env::remove_var(name) };
    }
    for (name, value) in setup::exports(&setup_state) {
        unsafe { std::env::set_var(name, value) };
    }
}

#[cfg(test)]
mod stream_tests;
