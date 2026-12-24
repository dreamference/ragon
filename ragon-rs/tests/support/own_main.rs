//! The test loop of a test file with a `main` of its own (`harness = false`), which `#[path]`
//! includes. `cargo test` runs every test in one process. cargo-nextest first lists the tests with
//! `--list --format terse`, once more with `--ignored`, and then starts one process per test with
//! `--exact NAME`; one program that does not answer the listing ends the run for the whole workspace.

use std::io::Write;
use std::process::Command;

const LISTED: &str = "every test is listed for cargo-nextest";
const UNKNOWN_FILTER: &str = "unknown_filter_runs_nothing_and_succeeds";

#[derive(Debug, PartialEq, Eq)]
enum Action<'a> {
    List(Vec<&'a str>),
    Run(Vec<&'a str>),
}

/// Runs the tests matching the command-line filters, or lists them.
pub fn run(tests: &[(&str, fn())]) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut names: Vec<&str> = tests.iter().map(|(name, _)| *name).collect();
    names.push(LISTED);
    names.push(UNKNOWN_FILTER);
    match select(&names, &args) {
        Action::List(picked) => {
            for name in picked {
                println!("{name}: test");
            }
        }
        Action::Run(picked) => {
            for (name, test) in tests.iter().filter(|(name, _)| picked.contains(name)) {
                one(name, test);
            }
            if picked.contains(&LISTED) {
                one(LISTED, || listed(&names));
            }
            if picked.contains(&UNKNOWN_FILTER) {
                one(UNKNOWN_FILTER, unknown_filter_runs_nothing_and_succeeds);
            }
        }
    }
}

fn select<'a>(names: &[&'a str], args: &[String]) -> Action<'a> {
    let mut list = false;
    let mut ignored = false;
    let mut exact = false;
    let mut filters: Vec<&str> = Vec::new();
    let mut skips: Vec<&str> = Vec::new();
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        match arg {
            "--" => {
                filters.extend(iter);
                break;
            }
            "--list" => list = true,
            "--ignored" => ignored = true,
            "--exact" => exact = true,
            "--skip" => {
                if let Some(pattern) = iter.next() {
                    skips.push(pattern);
                }
            }
            "--format" | "--color" | "--logfile" | "--test-threads" | "--shuffle-seed" | "-Z" => {
                let _ = iter.next();
            }
            _ if arg.starts_with("--skip=") => skips.push(&arg["--skip=".len()..]),
            _ if arg.starts_with('-') => {}
            _ => filters.push(arg),
        }
    }
    let matches = |name: &str, pattern: &str| {
        if exact { name == pattern } else { name.contains(pattern) }
    };
    // None of these tests is ignored.
    let picked = if ignored {
        Vec::new()
    } else {
        names
            .iter()
            .copied()
            .filter(|name| filters.is_empty() || filters.iter().any(|pattern| matches(name, pattern)))
            .filter(|name| !skips.iter().any(|pattern| matches(name, pattern)))
            .collect()
    };
    if list { Action::List(picked) } else { Action::Run(picked) }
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

/// Tracker #1758: a filtered `cargo test -p ragon-launcher` run passes the filter to every test
/// binary in the package; one without a matching test must run nothing and exit 0.
fn unknown_filter_runs_nothing_and_succeeds() {
    assert!(
        std::env::var_os("RAGON_OWN_MAIN_PROBE").is_none(),
        "unmatched filter re-entered own_main self-test"
    );
    let sample = ["alpha_one", "alpha_two", "beta"];
    let to_args = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    assert_eq!(select(&sample, &to_args(&["--test-threads", "2"])), Action::Run(sample.to_vec()));
    assert_eq!(select(&sample, &to_args(&["alpha"])), Action::Run(vec!["alpha_one", "alpha_two"]));
    assert_eq!(select(&sample, &to_args(&["alpha", "--exact"])), Action::Run(Vec::new()));
    assert_eq!(select(&sample, &to_args(&["alpha_one", "--exact"])), Action::Run(vec!["alpha_one"]));
    assert_eq!(select(&sample, &to_args(&["alpha", "--skip", "two"])), Action::Run(vec!["alpha_one"]));

    for args in [
        &["app::tests::desktop_installer_records_the_app_for_ragon_update", "--exact"][..],
        &["app::tests::desktop_installer_records_the_app_for_ragon_update"][..],
        &["--ignored"][..],
        &["--skip", UNKNOWN_FILTER, "--exact", UNKNOWN_FILTER][..],
    ] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(args)
            .env("RAGON_OWN_MAIN_PROBE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "args={args:?} output={output:?}");
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "", "args={args:?}");
    }
}
