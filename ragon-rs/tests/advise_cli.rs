//! `ragon advise` argument handling (src/advise.rs `run_cli`): a hook needs a known event, and anything
//! that is neither a hook, `--status` nor a question is a usage error (exit 2), never a consult.

#[cfg(test)]
#[macro_use]
extern crate ragon_test_home_macros;
#[cfg(test)]
#[path = "../test_home.rs"]
mod launcher_test_home;

use ragon_launcher::advise::run_cli;

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn no_arguments_is_a_usage_error() {
    assert_eq!(run_cli(&[]), 2);
}

#[test]
fn a_hook_without_an_event_is_a_usage_error() {
    assert_eq!(run_cli(&args(&["--hook"])), 2);
}

#[test]
fn a_hook_with_an_unknown_event_is_a_usage_error() {
    assert_eq!(run_cli(&args(&["--hook", "PreToolUse"])), 2);
    assert_eq!(run_cli(&args(&["--hook", ""])), 2);
}

#[test]
fn an_unknown_flag_is_a_usage_error_not_a_question() {
    assert_eq!(run_cli(&args(&["--bogus"])), 2);
    assert_eq!(run_cli(&args(&["--bogus", "is this a question?"])), 2);
}
