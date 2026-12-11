//! `ragon-automations-serve`: the scheduler as a user service on a client (§4.2). The launcher's
//! `ragon automations serve` runs it; on a node the same loop lives inside `ragon web`.

use std::path::PathBuf;

use ragon_automations_sched::serve;

#[tokio::main]
async fn main() {
    let Some(home) = ragon_automations_sched::host::home_dir() else {
        eprintln!("ragon automations serve: neither HOME nor USERPROFILE is set");
        std::process::exit(2);
    };
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".ragon"));
    if let Err(err) = serve::run_until_shutdown(codex_home, &home, None).await {
        eprintln!("ragon automations serve: {err}");
        std::process::exit(1);
    }
}
