//! `ragon-rescue` on a test install: `rescue_fixture <root> <arguments>`. Never part of a release.

#[path = "../tests/support/mod.rs"]
mod support;

use ragon_update_rollback::{Engine, cli};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut machine = support::Machine::open_at(args[0].as_ref());
    machine.boot();
    let layout = machine.layout.clone();
    let mut engine = Engine {
        layout: &layout,
        host: &mut machine,
        enabled: true,
    };
    let mut io = cli::Io {
        input: &mut std::io::stdin().lock(),
        out: &mut std::io::stdout(),
        terminal: std::io::IsTerminal::is_terminal(&std::io::stdin()),
    };
    let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    std::process::exit(cli::run(&rest, &mut engine, "test", &mut io));
}
