//! Gaps left by the other advise tests: the second and exhausted stuck rounds, the packet's last
//! resort, apply_patch and non-string outputs in the rollout, name matching, hook timeouts, and a
//! state file written by an older build or torn.
use ragon_advise::Level;
use ragon_advise::gate::{self, Consult};
use ragon_advise::packet::{Inputs, build};
use ragon_advise::resolve::{Inputs as ResolveInputs, Peer, Source, hook_registration, recall, resolve};
use ragon_advise::rollout::{Item, Rollout, parse};
use ragon_advise::store::{CommandState, State, Store};

/// The gate for commands that ended in the order they were called.
fn stuck(items: &[Item], state: &State) -> Option<Consult> {
    let rollout = Rollout { items: items.to_vec(), ended: (0..items.len()).collect(), ..Rollout::default() };
    gate::stuck(&rollout, items.len().checked_sub(1)?, state)
}

fn failing(n: usize) -> Vec<Item> {
    (0..n)
        .map(|i| Item::Command { id: i.to_string(), command: "make  t".into(), output: Some("Process exited with code 2".into()) })
        .collect()
}

fn with_round(rounds: u32, at: usize, told: bool) -> State {
    let mut state = State::default();
    state.commands.insert(ragon_advise::store::slot("make t"), CommandState { rounds, at, advice: "use -j1".into(), told, ..CommandState::default() });
    state
}

#[test]
fn the_second_round_carries_the_first_advice_and_exhaustion_is_announced_once() {
    assert_eq!(stuck(&failing(2), &State::default()), None, "two failures are not yet stuck");
    // After round 1 one more failure asks for round 2 with the earlier advice.
    let second = stuck(&failing(4), &with_round(1, 3, false));
    assert_eq!(second, Some(Consult::Stuck { key: "make t".into(), round: 2, prior: Some("use -j1".into()) }));
    // No new failure since the consult: nothing.
    assert_eq!(stuck(&failing(3), &with_round(1, 3, false)), None);
    // Two rounds spent: the user is told, once.
    assert_eq!(stuck(&failing(6), &with_round(2, 5, false)), Some(Consult::Exhausted { key: "make t".into() }));
    assert_eq!(stuck(&failing(6), &with_round(2, 5, true)), None);
}

#[test]
fn the_last_resort_drops_the_oldest_items_but_keeps_users_diff_and_question() {
    let mut items = vec![Item::User("keep me".into())];
    for n in 0..200 {
        items.push(Item::Assistant(format!("step-{n:03} {}", "y".repeat(500))));
    }
    // Even with every output cut to nothing the session does not fit: the oldest go.
    let packet = build(&Inputs { items: &items, ledger: "L", diff: "THE-DIFF", question: "THE-Q", cap_chars: 6_000 }).unwrap();
    assert!(packet.chars().count() <= 6_000);
    assert!(packet.contains("[1] keep me") && packet.contains("THE-DIFF") && packet.contains("THE-Q"));
    assert!(!packet.contains("step-000"), "the oldest item is dropped first");
    assert!(packet.contains("step-199"), "the newest survives");
}

#[test]
fn a_cap_smaller_than_the_fixed_parts_skips_the_packet() {
    let items = vec![Item::User("u".into()), Item::Assistant("a".into())];
    let packet = build(&Inputs { items: &items, ledger: "L", diff: "D", question: "Q", cap_chars: 1 });
    assert!(packet.is_none());
}

#[test]
fn apply_patch_and_other_custom_tools_and_non_string_outputs_are_read() {
    let lines = [
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"p","input":"*** Begin Patch"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"shell_x","call_id":"c","input":"ls -l"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c","output":{"exit":0}}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","call_id":"n","arguments":"{\"other\":1}"}}"#,
        r#"{"type":"event_msg","payload":{"type":"message","role":"user","content":"ignored"}}"#,
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"   "}}"#,
        "not json at all",
    ];
    let items = parse(&lines.join("\n")).items;
    assert_eq!(items.len(), 2, "a call with no command, a non-response record and a blank message add nothing: {items:?}");
    assert_eq!(items[0], Item::Patch { id: "p".into(), text: "*** Begin Patch".into(), refused: false });
    assert_eq!(items[1], Item::Command { id: "c".into(), command: "ls -l".into(), output: Some(r#"{"exit":0}"#.into()) });
}

fn peer(name: &str, advisor: bool) -> Peer {
    Peer { name: name.into(), url: format!("http://{name}:1"), advisor }
}

#[test]
fn a_configured_name_matches_without_case_or_edge_whitespace_and_a_blank_one_is_skipped() {
    let paired = [peer("Coder", false), peer("Adv", true)];
    let none = || Vec::new();
    let found = resolve(&ResolveInputs { config_node: Some("  coder\n"), remembered: None, paired: &paired, browse: &none });
    assert_eq!(found.map(|r| (r.peer.name, r.source)), Some(("Coder".to_string(), Source::Config)));
    let blank = resolve(&ResolveInputs { config_node: Some("   "), remembered: Some(""), paired: &paired, browse: &none });
    assert_eq!(blank.map(|r| r.source), Some(Source::Paired), "a blank name falls through to the advertised one");
    assert!(resolve(&ResolveInputs { config_node: None, remembered: None, paired: &[], browse: &none }).is_none());
}

#[test]
fn a_blank_remembered_file_is_none_and_the_hook_timeout_rounds_up_to_whole_minutes() {
    let dir = std::env::temp_dir().join(format!("advise-gaps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("node"), " \n").unwrap();
    assert_eq!(recall(&dir), None);
    let _ = std::fs::remove_dir_all(&dir);

    let paired = [peer("adv", true)];
    let none = || Vec::new();
    let resolved = resolve(&ResolveInputs { config_node: None, remembered: None, paired: &paired, browse: &none });
    let minutes = |secs| hook_registration(resolved.as_ref(), Level::Auto, "ragon", secs)[0]["statusMessage"].as_str().unwrap().to_string();
    assert!(minutes(210).contains("up to 3 min"), "180 s of wait is 3 minutes");
    assert!(minutes(211).contains("up to 4 min"), "any started minute counts");
    assert!(minutes(10).contains("up to 1 min"), "never less than a minute (and no underflow below 30 s)");
    let entries = hook_registration(resolved.as_ref(), Level::Verdict, "/opt/ragon", 210);
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[1]["command"], "/opt/ragon advise --hook Stop");
}

#[test]
fn a_state_file_from_an_older_build_loads_with_defaults_and_a_torn_one_is_none() {
    let dir = std::env::temp_dir().join(format!("advise-gaps-state-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::new(&dir);
    std::fs::write(dir.join("old.state.json"), r#"{"head":"h","commands":{"make t":{"rounds":1}},"blocked_turns":[3,"x"]}"#).unwrap();
    let state = store.load("old").expect("missing fields take their defaults");
    assert_eq!((state.head.as_str(), state.consult_at, state.blocked_turns.clone()), ("h", 0, vec![3]));
    assert_eq!(state.commands["make t"], CommandState { rounds: 1, at: 0, advice: String::new(), told: false, ..CommandState::default() });
    assert!(state.pending.is_none());
    std::fs::write(dir.join("torn.state.json"), r#"{"head":"h","comm"#).unwrap();
    assert_eq!(store.load("torn").unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    let _ = std::fs::remove_dir_all(&dir);
}
