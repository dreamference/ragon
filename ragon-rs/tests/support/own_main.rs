//! The test loop of a test file with a `main` of its own (`harness = false`), which `#[path]`
//! includes. `cargo test` runs every test in one process. cargo-nextest first lists the tests with
//! `--list --format terse`, once more with `--ignored`, and then starts one process per test with
//! `--exact NAME`; one program that does not answer the listing ends the run for the whole workspace.

use std::io::Write;
use std::process::Command;

const LISTED: &str = "every test is listed for cargo-nextest";

/// Runs the tests, or the one `--exact` names, or lists them.
pub fn run(tests: &[(&str, fn())]) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let mut names: Vec<&str> = tests.iter().map(|(name, _)| *name).collect();
    names.push(LISTED);
    if has("--list") {
        // None of these tests is ignored.
        if !has("--ignored") {
            names.iter().for_each(|name| println!("{name}: test"));
        }
        return;
    }
    let wanted = |name: &str| !has("--exact") || has(name);
    assert!(names.iter().any(|name| wanted(name)), "no such test: {args:?}");
    for (name, test) in tests.iter().filter(|(name, _)| wanted(name)) {
        one(name, test);
    }
    if wanted(LISTED) {
        one(LISTED, || listed(&names));
    }
}

fn one(name: &str, test: impl Fn()) {
    print!("test {name} ... ");
    std::io::stdout().flush().ok();
    test();
    println!("ok");
}

/// Asks this program for its tests as cargo-nextest does.
fn listed(names: &[&str]) {
    let ask = |more: &[&str]| {
        let mut command = Command::new(std::env::current_exe().unwrap());
        let output = command.args(["--list", "--format", "terse"]).args(more).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let expected: String = names.iter().map(|name| format!("{name}: test\n")).collect();
    assert_eq!(ask(&[]), expected);
    assert_eq!(ask(&["--ignored"]), "");
}
