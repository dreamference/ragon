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
    let env = ragon_advise::Env::from_process();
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
    let config = std::env::var("RAGON_ADVISOR_NODE").ok().filter(|v| !v.trim().is_empty());
    let remembered = resolve::recall(&env.home);
    let browse = || -> Vec<resolve::Peer> {
        use crate::node::Browser;
        crate::node::MdnsBrowser
            .browse(None)
            .into_iter()
            .map(|advert| resolve::Peer { name: advert.node.name.clone(), url: advert.node.model_url(), advisor: advert.advisor })
            .collect()
    };
    let inputs = resolve::Inputs { config_node: config.as_deref(), remembered: remembered.as_deref(), paired: &[], browse: &browse };
    let resolved = resolve::resolve(&inputs);
    if let Some(found) = &resolved {
        resolve::remember(&env.home, &found.peer.name);
    }
    resolve::status(resolved.as_ref(), env.level)
}
