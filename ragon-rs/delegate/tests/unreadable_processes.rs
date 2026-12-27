//! Runs beside processes that cannot be read. macOS lets a program read every process unless a
//! profile says no, so each case runs in such a profile. A program of its own: what other tests start
//! beside it would be new processes that cannot be read.
#![cfg(target_os = "macos")]

use ragon_delegate::exec::{RunSpec, Runner, SystemRunner};

const CASE: &str = "RAGON_TEST_CASE";

/// Ends and leaves a process of its own session, which runs for longer than one is waited for.
const LEAVES_LONG: &str = r#"
    my ($r, $w) = POSIX::pipe();
    if (!fork) {
        POSIX::setsid();
        for (0..63) { POSIX::close($_) if $_ != $w }
        POSIX::write($w, "x", 1); POSIX::close($w);
        sleep 14;
        POSIX::_exit(0);
    }
    POSIX::close($w); my $b; POSIX::read($r, $b, 1);
    exit 0;
"#;

#[test]
fn a_process_that_cannot_be_read_counts_only_when_it_is_new() {
    if let Ok(case) = std::env::var(CASE) {
        return in_the_profile(&case);
    }
    for (case, readable) in [("others", "same-sandbox"), ("family", "children")] {
        let profile = format!(
            "(version 1)(allow default)(deny process-info-pidinfo)\
             (allow process-info-pidinfo (target {readable}))\
             (allow process-info-pidinfo (target self))"
        );
        let out = std::process::Command::new("sandbox-exec")
            .args(["-p", &profile])
            .arg(std::env::current_exe().unwrap())
            .arg("--nocapture")
            .env(CASE, case)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        let shown = said.contains(&format!("shown: {case}"));
        assert!(out.status.success() && shown, "{case}: {said}");
    }
}

fn in_the_profile(case: &str) {
    // The first process of the system is another account's and older than any command.
    let mut buffer = [0u8; 56];
    // SAFETY: the buffer is as long as said.
    let got = unsafe { libc::proc_pidinfo(1, 17, 1, buffer.as_mut_ptr().cast(), 56) };
    assert!(got <= 0, "it can be read");
    let dir = std::env::temp_dir().join(format!("ragon-unread-{case}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    if case == "others" {
        // Another program of the machine may start one at the same moment.
        let run = || SystemRunner.run(&RunSpec::new(&["/usr/bin/true"], &dir, 20));
        let runs = [run(), run(), run()].map(|out| out.map(|out| out.exit));
        assert!(runs.contains(&Ok(Some(0))), "{runs:?}");
    } else {
        // What it leaves in a session of its own cannot be read.
        let mut spec = RunSpec::new(&["perl", "-MPOSIX", "-e", LEAVES_LONG], &dir, 20);
        spec.disposable = true;
        let e = SystemRunner.run(&spec).map(|out| out.exit).unwrap_err();
        assert!(e.contains("cannot be known"), "{e}");
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("shown: {case}");
}
