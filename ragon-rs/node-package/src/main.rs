//! `ragon-node-package`: the sidecar archive's commands (crate docs in lib.rs; verbs in cli.rs).

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match ragon_node_package::cli::main("ragon-node-package", &args) {
        0 => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
