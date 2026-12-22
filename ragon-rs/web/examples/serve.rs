//! Serve the real `ragon web serve` (the same `run_cli` the launcher calls) for end-to-end tests.
//! The launcher itself needs the whole Codex build; this runs the web crate's own entry point with
//! the node's folders taken from CODEX_HOME, HOME and RAGON_BIN, and the port from the arguments.
use ragon_web_server::cli::{run_cli, Environment};

#[tokio::main]
async fn main() {
    let var = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("{name} is not set"));
    let environment = Environment {
        codex_home: var("CODEX_HOME").into(),
        home: var("HOME").into(),
        ragon: var("RAGON_BIN").into(),
        child_env: Vec::new(),
    };
    let mut args = vec!["serve".to_string()];
    args.extend(std::env::args().skip(1));
    std::process::exit(run_cli(&args, environment).await);
}
