//! `ragon-automation-run-one`: the runner as a process (the launcher's `ragon automations
//! run-one` calls the same code).

fn main() {
    let args = std::env::args_os()
        .skip(1)
        .map(std::ffi::OsString::into_string)
        .collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        eprintln!("run-one: arguments must be valid UTF-8");
        std::process::exit(2);
    };
    std::process::exit(ragon_automations_runner::cli::main_with(&args));
}
