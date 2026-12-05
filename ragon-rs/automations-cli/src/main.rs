//! `ragon-automations`: standalone binary backing `ragon automations …`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(ragon_automations_cli::run(&args));
}
