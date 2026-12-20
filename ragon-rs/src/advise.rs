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
    let mut env = ragon_advise::Env::from_process();
    // Air-gap `on` (any tier, the thread's seal included) limits a consult to the paired local node.
    // Read fresh in this process: a failure to read is not "off" (AD1 F3).
    // The canonical command reader: the thread's own policy, then the root session's, so a
    // subagent without a file of its own takes its parent's (AD1 F3, second round).
    env.airgap = ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On;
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

/// `ragon advise --status`: the resolved advisor node and the level. `RAGON_ADVISOR_NODE` is the
/// user's `advisor.node`, which the launcher exports; the level is the one `Env` carries.
/// Launcher glue: the browse is the real mDNS one, so only the pure parts are tested (tests/resolve.rs).
fn status(env: &ragon_advise::Env) -> String {
    use ragon_advise::resolve;
    use crate::node::Browser;
    let config = std::env::var("RAGON_ADVISOR_NODE").ok().filter(|v| !v.trim().is_empty());
    let remembered = resolve::recall(&env.home);
    // One bounded browse. An advertisement is unauthenticated (AD1 F1): only a node whose identity
    // is pinned (it is paired) can be the advisor; any other advertiser is a suggestion to pair.
    let adverts = crate::node::MdnsBrowser.browse(None);
    let codex_home = ragon_airgapped::codex_home();
    let is_paired = |id: &str| codex_home.as_deref().is_some_and(|home| !id.trim().is_empty() && crate::auth::pin::path(home, id).is_file());
    let peer = |advert: &crate::node::Advert| resolve::Peer { name: advert.node.name.clone(), url: advert.node.model_url(), advisor: advert.advisor };
    let paired: Vec<resolve::Peer> = adverts.iter().filter(|advert| is_paired(&advert.node.node)).map(peer).collect();
    let unpaired: Vec<resolve::Peer> = adverts.iter().filter(|advert| !is_paired(&advert.node.node)).map(peer).collect();
    let browse = || unpaired.clone();
    let inputs = resolve::Inputs { config_node: config.as_deref(), remembered: remembered.as_deref(), paired: &paired, browse: &browse };
    let resolved = resolve::resolve(&inputs);
    if let Some(found) = &resolved {
        resolve::remember(&env.home, &found.peer.name);
    }
    let suggestion = if resolved.is_none() { resolve::suggest(&inputs) } else { None };
    resolve::status_with(resolved.as_ref(), env.level, suggestion.as_ref())
}

/// The launcher's export (rows 6 and 7 of the 0.9.11 advisor plan): from the setup state alone it sets
/// `RAGON_ADVISOR_URL`, `RAGON_ADVISOR_CA` and `RAGON_ADVISOR_PAIRED` for the session's hooks, and it
/// removes any it inherited when the advisor is not set up (removed, or never set up).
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
