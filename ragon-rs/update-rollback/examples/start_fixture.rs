//! `ragon-rescue` on test folders: `start_fixture <root> <arguments>`. Never part of a release.

use ragon_update_rollback::{Folders, cli, rescue};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = std::path::Path::new(&args[0]);
    let folders = Folders {
        generations: root.join("generations"),
        state: root.join("state"),
    };
    let rest: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let mut io = cli::Io {
        input: &mut std::io::empty(),
        out: &mut std::io::stdout(),
        terminal: false,
    };
    std::process::exit(rescue::run_in(&folders, |_| Ok(()), &rest, &mut io));
}
