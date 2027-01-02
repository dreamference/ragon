//! A run that leaves a program with root's rights. A program of its own: such a one says of itself
//! that nothing shows whose it is, to every run beside it.
#![cfg(target_os = "macos")]

use ragon_delegate::exec::{RunSpec, Runner, SystemRunner};

/// `top` goes to the background; the two processes between have ended before anybody looks. It takes
/// other rights when it starts, and with that drops what tells a run's own programs from others.
const LEAVES: &str = r#"
    my ($to) = @ARGV;
    if (!fork) {
        POSIX::setsid();
        if (!fork) {
            if (!fork) {
                open(STDOUT, ">", "/dev/null"); open(STDERR, ">", "/dev/null");
                open(my $f, ">", "$to.new"); print $f $$; close $f; rename "$to.new", $to;
                exec "/usr/bin/top", "-l", "30", "-s", "2";
            }
            POSIX::_exit(0);
        }
        POSIX::_exit(0);
    }
    select(undef, undef, undef, 0.05) until -e $to;
    sleep 1;
"#;

#[test]
fn a_program_with_other_rights_that_a_run_left_is_ended_or_named() {
    let dir = std::env::temp_dir().join(format!("ragon-other-rights-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let to = dir.join("pid").display().to_string();
    let ran = SystemRunner.run(&RunSpec::new(
        &["perl", "-MPOSIX", "-e", LEAVES, &to],
        &dir,
        20,
    ));
    let pid = std::fs::read_to_string(&to).unwrap();
    // SAFETY: a signal to the program this test started.
    let there = unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) } == 0;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(there, "it was to run on, so this shows nothing");
    let why = ran.map(|ran| ran.exit).unwrap_err();
    assert!(why.contains(&format!("process {pid}")), "{pid}: {why}");
}
