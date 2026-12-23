//! `ragon-rescue`: goes back to the previous version, or finishes what was interrupted, when `ragon`
//! itself no longer starts (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §1 and §7). Every Mac and
//! Windows release brings it; the set-up of update rollback puts it at its fixed path.

use ragon_update_rollback::{cli, rescue};
use std::io;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut io = cli::Io {
        input: &mut io::stdin().lock(),
        out: &mut io::stdout(),
        terminal: io::IsTerminal::is_terminal(&io::stdin()),
    };
    std::process::exit(rescue::run(&args, &mut io));
}
