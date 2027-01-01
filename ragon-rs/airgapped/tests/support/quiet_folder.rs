//! For tests that ask `Open::now`: no look settles while something comes and goes in a folder above the
//! ones it watches. Shared by this crate, the launcher and the web server, whose tests include it by path.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// A folder for a test's own one, where no other program disturbs a look. On Linux that is the root of a
/// disk, which cannot move, so what comes and goes in it does not count. Elsewhere, and on a Linux without
/// such a disk, it is a folder that programs use less than the temporary one.
#[allow(dead_code)]
pub(crate) fn quiet_base() -> PathBuf {
    if cfg!(windows) {
        return std::env::temp_dir();
    }
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let usable = |line: &str| {
        let fields: Vec<&str> = line.split(' ').collect();
        fields.get(1) == Some(&"/dev/shm") && !fields[3].split(',').any(|option| ["noexec", "ro"].contains(&option))
    };
    PathBuf::from(if mounts.lines().any(usable) { "/dev/shm" } else { "/var/tmp" })
}

/// Runs `during` while another program's folder comes and goes in `folder`, as in the temporary folder of a
/// busy machine. Ends when either of the two fails.
pub(crate) fn beside_a_busy_program<T>(folder: &Path, during: impl FnOnce() -> T) -> T {
    struct Raised<'a>(&'a AtomicBool);
    impl Drop for Raised<'_> {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }
    let other = folder.join("of-another-program");
    let [started, ended, stop] = [const { AtomicBool::new(false) }; 3];
    std::thread::scope(|scope| {
        let _stop = Raised(&stop);
        scope.spawn(|| {
            let _ended = Raised(&ended);
            while !stop.load(SeqCst) {
                std::fs::create_dir(&other).unwrap();
                std::fs::remove_dir(&other).unwrap();
                started.store(true, SeqCst);
            }
        });
        while !started.load(SeqCst) {
            assert!(!ended.load(SeqCst), "nothing can be made in {}", folder.display());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        during()
    })
}
