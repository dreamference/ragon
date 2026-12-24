//! `<program> <root> [args]`: a command beside `ragon` that starts the installed version first, on the
//! test machine below `root`. Prints its own path and its arguments, and ends with 7.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let root = PathBuf::from(&args[0]);
    let folders = ragon_update_rollback::Folders {
        generations: root.join("generations"),
        state: root.join("state"),
    };
    let own = std::env::current_exe().unwrap();
    let anybody = |_: &Path| Ok(());
    if let Err(why) = ragon_update_rollback::hand_over_in(&folders, anybody, &own, &args) {
        eprintln!("{why}");
        std::process::exit(1);
    }
    println!("{}\n{:?}", own.display(), &args[1..]);
    std::process::exit(7);
}
