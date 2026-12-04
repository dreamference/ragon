//! `ragon-automation-run-one`: the runner as a process (the launcher's `ragon automations
//! run-one` calls the same code).

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(ragon_automations_runner::cli::main_with(&args));
}
