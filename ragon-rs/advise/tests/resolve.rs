//! ADV-N2 and ADV-N4 of specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md, and the resolution order of section 2.
use ragon_advise::Level;
use ragon_advise::resolve::*;
use std::cell::Cell;
use std::time::Instant;

fn peer(name: &str, advisor: bool) -> Peer {
    Peer { name: name.into(), url: format!("http://{name}:8000"), advisor }
}

fn run(config: Option<&str>, remembered: Option<&str>, paired: &[Peer], browsed: &[Peer]) -> (Option<Resolved>, usize) {
    let calls = Cell::new(0);
    let browse = || {
        calls.set(calls.get() + 1);
        browsed.to_vec()
    };
    let inputs = Inputs { config_node: config, remembered, paired, browse: &browse };
    (resolve(&inputs), calls.get())
}

#[test]
fn config_wins_then_remembered_then_paired_then_browse() {
    let paired = [peer("coder", false), peer("adv-a", true), peer("adv-b", true), peer("named", false)];
    let (r, browses) = run(Some("named"), Some("adv-b"), &paired, &[]);
    assert_eq!((r.unwrap().source, browses), (Source::Config, 0));
    let (r, _) = run(None, Some("adv-b"), &paired, &[]);
    let r = r.unwrap();
    assert_eq!((r.peer.name.as_str(), r.source), ("adv-b", Source::Remembered));
    let (r, _) = run(None, None, &paired, &[]);
    let r = r.unwrap();
    assert_eq!((r.peer.name.as_str(), r.source), ("adv-a", Source::Paired), "more than one match: the first paired one");
    let (r, browses) = run(None, None, &[peer("coder", false)], &[peer("far", true)]);
    assert_eq!((r.unwrap().source, browses), (Source::Browse, 1));
}

#[test]
fn a_name_that_is_nowhere_falls_through_and_the_browse_runs_once() {
    let (r, browses) = run(Some("ghost"), Some("ghost2"), &[], &[peer("far", true)]);
    assert_eq!(r.unwrap().peer.name, "far");
    assert_eq!(browses, 1);
}

#[test]
fn adv_n2_no_advisor_resolvable_means_none_no_hooks_and_no_delay() {
    let started = Instant::now();
    let (r, browses) = run(None, None, &[peer("coder", false)], &[peer("other", false)]);
    assert!(r.is_none());
    assert_eq!(browses, 1);
    assert!(started.elapsed().as_secs() < 2);
    assert!(hook_registration(r.as_ref(), Level::Auto, "ragon", 210).is_empty());
    let text = status(r.as_ref(), Level::Auto);
    assert!(text.contains("advisor node: none") && text.contains("moot"), "{text}");
}

#[test]
fn hooks_are_registered_only_for_a_resolved_advisor_and_a_level_that_is_not_off() {
    let r = run(Some("adv"), None, &[peer("adv", true)], &[]).0;
    let hooks = hook_registration(r.as_ref(), Level::Auto, "ragon", 1230);
    assert_eq!(hooks.len(), 2);
    assert_eq!(hooks[0]["command"], "ragon advise --hook PostToolUse");
    assert_eq!(hooks[1]["command"], "ragon advise --hook Stop");
    assert_eq!(hooks[1]["timeout_sec"], 1230);
    assert!(hooks[1]["statusMessage"].as_str().unwrap().contains("Advisor on adv is reviewing (up to 20 min)"));
    assert!(hook_registration(r.as_ref(), Level::Off, "ragon", 1230).is_empty());
}

#[test]
fn status_prints_the_node_and_the_level() {
    let r = run(Some("adv"), None, &[peer("adv", true)], &[]).0;
    for (level, word) in [(Level::Auto, "auto"), (Level::Verdict, "verdict"), (Level::Off, "off")] {
        let text = status(r.as_ref(), level);
        assert!(text.contains("advisor node: adv (advisor.node in the config)"), "{text}");
        assert!(text.contains(&format!("level: {word}")), "{text}");
    }
    assert_eq!(parse_level(Some("VERDICT")), Level::Verdict);
    assert_eq!(parse_level(Some("nonsense")), Level::Auto);
    assert_eq!(parse_level(None), Level::Auto);
}

#[test]
fn the_remembered_node_survives_the_session() {
    let dir = std::env::temp_dir().join(format!("ragon-advise-resolve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(recall(&dir), None);
    remember(&dir, "adv-b");
    assert_eq!(recall(&dir).as_deref(), Some("adv-b"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn adv_n4_the_forced_use_warning_names_the_node_and_the_reason() {
    let text = forced_use_warning("adv-a");
    assert!(text.starts_with("Warning: adv-a is the advisor node"), "{text}");
    assert!(text.contains("page cache") && text.contains("queue rule"), "{text}");
}
