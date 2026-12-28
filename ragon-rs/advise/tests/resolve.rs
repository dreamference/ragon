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
fn config_wins_then_remembered_then_paired() {
    let paired = [peer("coder", false), peer("adv-a", true), peer("adv-b", true), peer("named", false)];
    let (r, browses) = run(Some("named"), Some("adv-b"), &paired, &[]);
    assert_eq!((r.unwrap().source, browses), (Source::Config, 0));
    let (r, _) = run(None, Some("adv-b"), &paired, &[]);
    let r = r.unwrap();
    assert_eq!((r.peer.name.as_str(), r.source), ("adv-b", Source::Remembered));
    let (r, _) = run(None, None, &paired, &[]);
    let r = r.unwrap();
    assert_eq!((r.peer.name.as_str(), r.source), ("adv-a", Source::Paired), "more than one match: the first paired one");
}

/// AD1 F1: an advertisement is unauthenticated, so a browsed node is never chosen, whether it is
/// found by `advisor=1` or by the configured or remembered name; it is only suggested.
#[test]
fn ad1_f1_a_browsed_node_is_never_the_advisor() {
    let far = [peer("far", true)];
    let (r, _) = run(None, None, &[peer("coder", false)], &far);
    assert!(r.is_none(), "an unpaired advertiser must not resolve");
    let (r, _) = run(Some("far"), Some("far"), &[], &far);
    assert!(r.is_none(), "a configured or remembered name that is not paired must not resolve through the browse");
    let browse = || far.to_vec();
    let inputs = Inputs { config_node: None, remembered: None, paired: &[], browse: &browse };
    assert_eq!(suggest(&inputs).map(|p| p.name), Some("far".to_string()));
    let text = status_with(None, Level::Auto, suggest(&inputs).as_ref());
    assert!(text.contains("advisor node: none") && text.contains("not paired"), "{text}");
}

#[test]
fn a_name_two_paired_nodes_share_selects_neither_in_either_order() {
    let paired = [peer("shared", false), peer("Shared", true)];
    for order in [[&paired[0], &paired[1]], [&paired[1], &paired[0]]] {
        let order = order.map(Clone::clone);
        let (r, _) = run(Some("shared"), Some("shared"), &order, &[]);
        let r = r.unwrap();
        assert_eq!((r.peer.name.as_str(), r.source), ("Shared", Source::Paired));
    }
}

#[test]
fn a_name_two_advisors_share_selects_none_in_either_order() {
    let paired = |first: &str, second: &str| {
        [first, second].map(|url| Peer { name: "shared".into(), url: url.into(), advisor: true })
    };
    let mut other = peer("other", true);
    other.name = "other".into();
    for order in [paired("a", "b"), paired("b", "a")] {
        assert_eq!(select_paired(&order, Some("shared"), None), None);
        assert_eq!(select_paired(&order, None, Some("shared")), None);
        // Nor a third node the user did not name.
        let mut three = vec![other.clone()];
        three.extend(order);
        assert_eq!(select_paired(&three, Some(" Shared "), Some("other")), None);
    }
    // Nor when none of the nodes of that name is an advisor.
    let coders = [peer("shared", false), peer("shared", false), peer("other", true)];
    assert_eq!(select_paired(&coders, Some("shared"), None), None);
}

#[test]
fn a_name_that_is_nowhere_falls_through_to_the_next_source() {
    let (r, browses) = run(Some("ghost"), Some("ghost2"), &[peer("adv", true)], &[]);
    assert_eq!(r.unwrap().peer.name, "adv");
    assert_eq!(browses, 0, "resolve never browses");
}

#[test]
fn adv_n2_no_advisor_resolvable_means_none_no_hooks_and_no_delay() {
    let started = Instant::now();
    let (r, browses) = run(None, None, &[peer("coder", false)], &[peer("other", false)]);
    assert!(r.is_none());
    assert_eq!(browses, 0);
    assert!(started.elapsed().as_secs() < 2);
    assert!(hook_registration(r.as_ref(), Level::Auto, "ragon", 210).is_empty());
    let text = status(r.as_ref(), Level::Auto);
    assert!(text.contains("advisor node: none") && text.contains("moot"), "{text}");
}

#[test]
fn hooks_are_registered_only_for_a_resolved_advisor_and_a_level_that_is_not_off() {
    let r = run(Some("adv"), None, &[peer("adv", true)], &[]).0;
    let hooks = hook_registration(r.as_ref(), Level::Auto, "ragon", 1230);
    assert_eq!(hooks.len(), 3);
    assert_eq!(hooks[0]["command"], "ragon advise --hook PostToolUse");
    // The start of a session asks nobody, so it has a short limit and no line that says a review runs.
    assert_eq!(hooks[2]["event"], "SessionStart");
    assert_eq!(hooks[2]["command"], "ragon advise --hook SessionStart");
    assert_eq!(hooks[2]["timeout_sec"], 10);
    assert!(hooks[2]["statusMessage"].is_null());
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

#[test]
fn ad1_f7_the_registered_binary_is_one_quoted_word() {
    let r = run(Some("adv"), None, &[peer("adv", true)], &[]).0;
    let hooks = hook_registration(r.as_ref(), Level::Auto, "/opt/my tools/ragon; touch /tmp/x", 210);
    let command = hooks[0]["command"].as_str().unwrap();
    // Codex hands the line to `$SHELL -lc` on Unix and to `cmd.exe /C` on Windows, where only double
    // quotes group a word and a single quote is an ordinary character.
    let (word, apostrophe) = if cfg!(windows) {
        (r#""/opt/my tools/ragon; touch /tmp/x""#, r#""a'b""#)
    } else {
        ("'/opt/my tools/ragon; touch /tmp/x'", r"'a'\''b'")
    };
    assert!(command.starts_with(&format!("{word} advise --hook ")), "{command}");
    assert_eq!(shell_word("a'b"), apostrophe);
    assert_eq!(shell_word("/usr/bin/ragon"), "/usr/bin/ragon");
}

#[test]
fn the_level_setting_ignores_case_and_edge_space_and_anything_else_is_auto() {
    use ragon_advise::Level;
    assert_eq!(parse_level(Some("  OFF ")), Level::Off);
    assert_eq!(parse_level(Some("Verdict")), Level::Verdict);
    for other in [Some("auto"), Some(""), Some("always"), Some("of f"), None] {
        assert_eq!(parse_level(other), Level::Auto, "{other:?}");
    }
    for level in [Level::Off, Level::Verdict, Level::Auto] {
        assert_eq!(parse_level(Some(level_name(level))), level);
    }
}

#[test]
fn status_names_each_level_and_an_unpaired_suggestion_only_without_a_node() {
    use ragon_advise::Level;
    let (resolved, _) = run(Some("adv-a"), None, &[peer("adv-a", true)], &[]);
    let resolved = resolved.unwrap();
    let verdict = status(Some(&resolved), Level::Verdict);
    assert!(verdict.contains("no stuck consults"), "{verdict}");
    let off = status(Some(&resolved), Level::Off);
    assert!(off.contains("advisor.level is off") && off.contains("level: off"), "{off}");
    // A suggestion is shown only when nothing resolved; with a node it is not mentioned.
    let browsed = peer("lan-box", true);
    let with_node = status_with(Some(&resolved), Level::Auto, Some(&browsed));
    assert!(!with_node.contains("lan-box"), "{with_node}");
    let none = status_with(None, Level::Auto, Some(&browsed));
    assert!(none.contains("advisor node: none") && none.contains("moot"), "{none}");
    assert!(none.contains("lan-box advertises an advisor but is not paired"), "{none}");
    assert!(!status_with(None, Level::Off, None).contains("lan-box"));
}

#[test]
fn the_hook_timeout_becomes_whole_minutes_in_the_status_message_with_a_floor_of_one() {
    use ragon_advise::Level;
    let (resolved, _) = run(Some("adv-a"), None, &[peer("adv-a", true)], &[]);
    let resolved = resolved.unwrap();
    for (secs, minutes) in [(0u64, 1u64), (30, 1), (31, 1), (90, 1), (91, 2), (1230, 20)] {
        let entries = hook_registration(Some(&resolved), Level::Auto, "/bin/ragon", secs);
        assert_eq!(entries.len(), 3, "{secs}");
        assert_eq!(entries[0]["event"], "PostToolUse");
        assert_eq!(entries[1]["event"], "Stop");
        assert_eq!(entries[1]["command"], "/bin/ragon advise --hook Stop");
        assert_eq!(entries[0]["timeout_sec"], secs);
        assert_eq!(entries[0]["statusMessage"], status_message("adv-a", minutes), "{secs}");
    }
    assert_eq!(status_message("adv-a", 3), "Advisor on adv-a is reviewing (up to 3 min)");
}

#[test]
fn a_session_name_cannot_leave_the_folder_and_the_log_keeps_one_clipped_line() {
    use ragon_advise::store::{Store, iso};
    let dir = std::env::temp_dir().join(format!("ragon-advise-store-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Store::new(&dir);
    // Path characters are dropped; a name with nothing usable falls back to "session".
    store.log("../../etc/passwd", "stuck", "skipped", &format!("a\nb{}", "x".repeat(900)));
    store.log("///", "verdict", "ok", "r");
    let named = std::fs::read_to_string(dir.join("etcpasswd.log")).unwrap();
    assert_eq!(named.lines().count(), 1, "{named}");
    assert!(named.contains(" stuck skipped a bxx"), "{named}");
    let reason = named.trim_end().splitn(4, ' ').nth(3).unwrap();
    assert_eq!(reason.chars().count(), 500);
    assert!(std::fs::read_to_string(dir.join("session.log")).unwrap().trim_end().ends_with(" verdict ok r"));
    assert!(!dir.parent().unwrap().join("etc").exists());
    // The call record is one JSON line each, with no content, and the retry has its own event.
    store.record_call("s-1", "stuck", 2, "advice", 1234);
    store.record_retry("s-1", "stuck", true);
    let calls: Vec<serde_json::Value> =
        std::fs::read_to_string(dir.join("calls.jsonl")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!((calls[0]["round"].as_u64(), calls[0]["ms"].as_u64(), calls[0]["session"].as_str()), (Some(2), Some(1234), Some("s-1")));
    assert!(calls[0]["retry_passed"].is_null());
    assert_eq!((calls[1]["event"].as_str(), calls[1]["retry_passed"].as_bool()), (Some("retry"), Some(true)));
    // A session name is cut at 80 characters.
    let long = "a".repeat(120);
    store.update(&long, "", |saved| *saved = Default::default());
    assert!(dir.join(format!("{}.state.json", "a".repeat(80))).exists());
    assert!(store.load(&long).is_ok());
    assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(iso(4_107_542_399), "2100-02-28T23:59:59Z");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_status_without_a_search_names_the_remembered_node_and_says_so() {
    let known = status_unsearched(Some("box"), Level::Auto, true);
    assert!(known.starts_with("advisor node: box (remembered from the last session)\nlevel: auto (moot: "), "{known}");
    assert!(known.contains("a session does not consult it; sessions ask only the advisor"), "{known}");
    let none = status_unsearched(None, Level::Verdict, true);
    assert!(none.starts_with("advisor node: none\nlevel: verdict "), "{none}");
    let off = status_unsearched(Some("box"), Level::Auto, false);
    assert!(off.starts_with("advisor node: box (remembered from the last session)\n"), "{off}");
    assert!(off.contains("a session does not consult it; set it up with ragon-admin advisor setup"), "{off}");
    for text in [known, none, off] {
        assert!(text.ends_with("\nairgapped is on: the local network was not searched for nodes"), "{text}");
    }
}

/// The desktop app reads these texts (desktop/electron/src/advisor.test.ts, #4742): a change here is one there.
#[test]
fn the_status_of_a_node_nobody_asks_is_what_the_desktop_app_reads() {
    let shared: serde_json::Value = serde_json::from_str(include_str!("../../vectors/advisor/status-not-asked.json")).unwrap();
    let (resolved, _) = run(None, None, &[peer("box-b", true)], &[]);
    for case in shared["cases"].as_array().unwrap() {
        let text = status_not_asked(resolved.as_ref(), Level::Auto, None, case["set_up"].as_bool().unwrap());
        assert_eq!(text, case["text"].as_str().unwrap());
    }
}
