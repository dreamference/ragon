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

mod bound_record {
    use ragon_advise::setup::Setup;
    use ragon_launcher::advise::{bind_record, export_setup_env_for, Discovery};
    use ragon_launcher::node::{Advert, Node};
    use std::path::PathBuf;

    fn advert(name: &str, address: &str) -> Advert {
        Advert {
            node: Node { node: name.into(), name: name.into(), address: address.into(), model_port: 8000, ..Node::default() },
            advisor: true,
            ..Advert::default()
        }
    }

    fn setup(url: &str, ca: &str) -> Setup {
        Setup { installed: true, url: url.into(), ca_file: ca.into(), paired: true }
    }

    fn env() -> ragon_advise::Env {
        let home = std::env::temp_dir().join("ragon-advise-bound-record-test");
        ragon_advise::Env::new(&home)
    }

    #[test]
    fn the_resolved_record_must_be_the_recorded_setup() {
        let pin = PathBuf::from("/pins/box-a/ca.pem");
        let found = Discovery { paired: vec![(advert("box-a", "10.0.0.5"), pin.clone())], unpaired: Vec::new() };
        let mut same = env();
        bind_record(&mut same, &found, &setup("https://10.0.0.5:8000", "/pins/box-a/ca.pem"));
        assert!(same.set_up && same.paired && same.url.as_deref() == Some("https://10.0.0.5:8000"));
        assert_eq!(same.ca_file, Some(pin.clone()));
        // A legitimately paired discovery result for another address or CA is not what the setup recorded.
        let mut other_address = env();
        bind_record(&mut other_address, &found, &setup("https://10.0.0.9:8000", "/pins/box-a/ca.pem"));
        assert!(!other_address.set_up);
        let mut other_ca = env();
        bind_record(&mut other_ca, &found, &setup("https://10.0.0.5:8000", "/pins/box-b/ca.pem"));
        assert!(!other_ca.set_up);
        // Nothing resolves: the handed address stays unverified.
        let mut none = env();
        bind_record(&mut none, &Discovery { paired: Vec::new(), unpaired: Vec::new() }, &setup("https://10.0.0.5:8000", "/pins/box-a/ca.pem"));
        assert!(!none.set_up && !none.paired);
    }

    #[test]
    fn the_advise_child_keeps_what_its_parent_exported() {
        let dir = std::env::temp_dir().join("ragon-advise-export-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: this test is the only one in this file that reads or writes these variables.
        unsafe {
            std::env::set_var("RAGON_ADVISOR_STATE_DIR", &dir);
            std::env::set_var("RAGON_ADVISOR_URL", "https://parent-handed");
        }
        export_setup_env_for(Some("advise"));
        assert_eq!(std::env::var("RAGON_ADVISOR_URL").as_deref(), Ok("https://parent-handed"));
        // Any other command starts a session: the setup state (none here) replaces the inherited value.
        export_setup_env_for(Some("exec"));
        assert!(std::env::var("RAGON_ADVISOR_URL").is_err());
    }
}
