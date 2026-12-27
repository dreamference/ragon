//! `ragon-monitor …`: the same commands as `ragon monitor …`, for a machine whose installed `ragon`
//! predates the monitor. The timer's units name whichever of the two installed them.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match std::env::current_exe() {
        Ok(exe) => ragon_monitor::cli::run(&args, &[exe.to_string_lossy().into_owned()]),
        Err(error) => {
            eprintln!("ragon-monitor: this program's own path is unknown: {error}");
            1
        }
    };
    std::process::exit(code);
}
