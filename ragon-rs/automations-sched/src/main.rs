//! `ragon-automations-serve`: the scheduler as a user service on a client (§4.2). The launcher's
//! `ragon automations serve` runs it; on a node the same loop lives inside `ragon web`.

use std::path::PathBuf;

use ragon_automations_sched::host::{HostMachine, local_timezone, machine_name};
use ragon_automations_sched::{Settings, serve};

#[tokio::main]
async fn main() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("ragon automations serve: HOME is not set");
        std::process::exit(2);
    };
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".ragon"));
    let settings = Settings::new(machine_name(&home), local_timezone());
    let machine = HostMachine::new(&home, &codex_home);
    let handle = serve::spawn(codex_home, settings, machine);
    let _ = tokio::signal::ctrl_c().await;
    handle.stop();
}
