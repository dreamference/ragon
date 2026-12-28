//! For the tests that need an administrator on Windows (tracker #2695). Only an administrator can give a
//! file to the administrators, change who may write a folder of theirs, or ask Windows for the processes
//! and the firewall rules of the machine. On the other systems the same tests need no such right.

use std::io::Write;

/// Whether the test that asks can run here. If not, it says so and the test returns.
#[track_caller]
pub fn can_run(administrator: bool) -> bool {
    let can = administrator || !cfg!(windows);
    if !can {
        // Not `eprintln!`: the test runner shows its text only for a test that failed.
        let _ = writeln!(
            std::io::stderr(),
            "skipped: the test at {} needs an administrator",
            std::panic::Location::caller()
        );
    }
    can
}
