//! Unit-level gaps of the advisor crate: rollout parsing, the state file, the packet clip and the
//! verdict gate's branches that the hook tests only reach through a whole session.
use ragon_advise::gate::{self, Consult, verdict};
use ragon_advise::packet::{Inputs, build, clip, short};
use ragon_advise::rollout::{Item, Rollout, parse, turn_start};
use ragon_advise::store::{CommandState, State, Store};
use serde_json::json;

/// The gate for commands that ended in the order they were called.
fn stuck(items: &[Item], state: &State) -> Option<Consult> {
    let rollout = Rollout { items: items.to_vec(), ended: (0..items.len()).collect(), ..Rollout::default() };
    gate::stuck(&rollout, items.len().checked_sub(1)?, state)
}

fn cmd(command: &str, output: Option<&str>) -> Item {
    Item::Command { id: "c".into(), command: command.into(), output: output.map(Into::into) }
}

#[test]
fn exit_code_reads_the_marker_and_negative_codes_and_ignores_the_rest() {
    assert_eq!(cmd("x", Some("out\nProcess exited with code 2\n")).exit_code(), Some(2));
    assert_eq!(cmd("x", Some("Process exited with code -1")).exit_code(), Some(-1));
    assert_eq!(cmd("x", Some("no marker here")).exit_code(), None);
    assert_eq!(cmd("x", None).exit_code(), None);
    assert_eq!(Item::User("Process exited with code 3".into()).exit_code(), None);
    assert!(cmd("x", Some("Process exited with code 1")).failed());
    assert!(!cmd("x", Some("Process exited with code 0")).failed());
    assert!(!cmd("x", None).failed());
}

#[test]
fn key_folds_whitespace_and_test_commands_are_recognised() {
    assert_eq!(cmd("cargo   test\t-p  a", None).key().as_deref(), Some("cargo test -p a"));
    assert_eq!(Item::Assistant("a".into()).key(), None);
    assert!(cmd("cd x && cargo test -p a", None).is_test_command());
    assert!(cmd("python -m pytest -q", None).is_test_command());
    assert!(!cmd("ls -la", None).is_test_command());
    assert!(!Item::Patch { id: "p".into(), text: "pytest".into(), refused: false }.is_test_command());
}

fn rec(payload: &str) -> String {
    format!(r#"{{"type":"response_item","payload":{payload}}}"#)
}

#[test]
fn parse_reads_every_command_shape_and_pairs_outputs_by_call_id() {
    let lines = [
        "not json".to_string(),
        r#"{"type":"event_msg","payload":{}}"#.to_string(),
        rec(r#"{"type":"message","role":"user","content":[{"text":"a"},{"text":"b"}]}"#),
        rec(r#"{"type":"message","role":"assistant","content":"   "}"#),
        rec(r#"{"type":"message","role":"assistant","content":"hi"}"#),
        rec(r#"{"type":"function_call","call_id":"1","arguments":"{\"cmd\":\"ls\"}"}"#),
        rec(r#"{"type":"function_call","call_id":"2","arguments":"{\"command\":[\"git\",\"status\"]}"}"#),
        rec(r#"{"type":"function_call","call_id":"3","arguments":"{\"other\":1}"}"#),
        rec(r#"{"type":"custom_tool_call","call_id":"4","name":"apply_patch","input":"*** Begin Patch"}"#),
        rec(r#"{"type":"custom_tool_call","call_id":"5","name":"shell","input":"make"}"#),
        rec(r#"{"type":"function_call_output","call_id":"2","output":"Process exited with code 1"}"#),
        rec(r#"{"type":"function_call_output","call_id":"9","output":"orphan"}"#),
        rec(r#"{"type":"custom_tool_call_output","call_id":"5","output":{"k":1}}"#),
    ];
    let items = parse(&lines.join("\n")).items;
    assert_eq!(items.len(), 6, "{items:?}");
    assert_eq!(items[0], Item::User("a\nb".into()));
    assert_eq!(items[1], Item::Assistant("hi".into()));
    assert_eq!(items[2], Item::Command { id: "1".into(), command: "ls".into(), output: None });
    assert_eq!(
        items[3],
        Item::Command { id: "2".into(), command: "git status".into(), output: Some("Process exited with code 1".into()) }
    );
    assert_eq!(items[4], Item::Patch { id: "4".into(), text: "*** Begin Patch".into(), refused: false });
    assert_eq!(items[5], Item::Command { id: "5".into(), command: "make".into(), output: Some(r#"{"k":1}"#.into()) });
}

#[test]
fn turn_start_is_the_last_user_message_or_zero() {
    let items = vec![Item::User("1".into()), Item::Assistant("a".into()), Item::User("2".into()), cmd("x", None)];
    assert_eq!(turn_start(&items), 2);
    assert_eq!(turn_start(&[cmd("x", None)]), 0);
    assert_eq!(turn_start(&[]), 0);
}

#[test]
fn turn_start_skips_runtime_context() {
    let task = "Make the parser accept empty input.";
    let mut items = vec![
        Item::User(task.into()),
        cmd("pytest", Some("Process exited with code 0")),
    ];
    items.extend((0..8).map(|_| {
        Item::User(format!("<subagent_notification>{}</subagent_notification>", "x".repeat(512)))
    }));
    items.push(Item::Assistant("Parser output: empty list.".into()));

    let start = turn_start(&items);
    let review = verdict(&items, &State::default(), false, true);
    let packet = build(&Inputs {
        items: &items, ledger: "", diff: "", question: "Review this change.", cap_chars: 2_000,
    });
    let keeps_user_task = packet.as_deref().is_some_and(|text| {
        text.starts_with(&format!("## User messages\n[1] {task}\n\n## Session\n"))
    });
    assert_eq!(
        (start, review, keeps_user_task),
        (0, Ok(Consult::Verdict), true),
        "runtime context moved the turn past its test or crowded the real task out of the packet",
    );
}

/// The packet over its cap: Codex's own messages are clipped as outputs are, the task is not.
#[test]
fn runtime_context_stays_in_the_packet_as_clipped_context() {
    let goal = format!("<codex_internal_context source=\"user_goal\">keep the old error text {}</codex_internal_context>", "x".repeat(5_000));
    let items = [Item::User("Fix the parser.".into()), Item::User(goal), Item::Assistant("Done.".into())];
    let packet = build(&Inputs { items: &items, ledger: "", diff: "", question: "Q", cap_chars: 2_000 }).expect("the task fits");
    assert!(packet.starts_with("## User messages\n[1] Fix the parser.\n\n## Session\ncontext: <codex_internal_context"), "{packet}");
    assert!(packet.contains("keep the old error text") && packet.contains("characters cut"), "{packet}");
}

/// Codex goes on with a goal by itself: that turn begins with its own message, not with a task.
#[test]
fn a_turn_that_codex_began_itself_is_reviewed_after_the_one_before_was_sent_back() {
    let own = |text: &str| Item::User(format!("<{text}>go on</{text}>"));
    let mut items = edited_turn("All done.");
    let state = State { blocked_turns: vec![0], consult_at: 3, ..State::default() };
    assert!(verdict(&items, &state, false, true).is_err(), "sent back once already");
    items.extend([own("codex_hook_prompt"), Item::Assistant("Fixed.".into()), own("goal_context")]);
    items.extend(edited_turn("The next part is done.").split_off(1));
    assert_eq!(verdict(&items, &state, false, true), Ok(Consult::Verdict));
}

#[test]
fn a_new_user_task_can_quote_a_complete_runtime_fragment() {
    let task = "Explain why <subagent_notification>done</subagent_notification> appears in the log.";
    let items = [Item::User("Previous task".into()), Item::User(task.into())];
    assert_eq!(turn_start(&items), 1);
    let packet = build(&Inputs {
        items: &items, ledger: "", diff: "", question: "Review this change.", cap_chars: 2_000,
    }).expect("the quoted task fits");
    assert!(packet.contains(&format!("[2] {task}\n\n## Session")));
}

/// A message with the user role as Codex records it: each part's kind and text, `None` for an image.
fn message(parts: &[(&str, Option<&str>)]) -> String {
    let content: Vec<_> = parts
        .iter()
        .map(|(_, text)| match text {
            Some(text) => json!({"type": "input_text", "text": text}),
            None => json!({"type": "input_image", "image_url": "data:image/png;base64,AA=="}),
        })
        .collect();
    let kinds: Vec<_> = parts.iter().map(|(kind, _)| kind).collect();
    rec(&json!({"type": "message", "role": "user", "content": content,
        "internal_chat_message_metadata_passthrough": {"turn_id": "t", "content_item_kinds": kinds}}).to_string())
}

/// The same without kinds, as older builds record it and as this one records a hook's prompt.
fn unmarked(text: &str) -> String {
    rec(&json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": text}]}).to_string())
}

fn full_packet(items: &[Item]) -> String {
    build(&Inputs { items, ledger: "", diff: "", question: "Q", cap_chars: 4_000 }).expect("the tasks fit")
}

#[test]
fn the_recorded_origin_decides_when_a_user_sends_the_text_of_a_fragment() {
    let text = "<skill>\n<name>parser</name>\n</skill>";
    let first = message(&[("user.text", Some("Fix the parser."))]);
    let by_user = parse(&[first.clone(), message(&[("user.text", Some(text))])].join("\n")).items;
    let by_codex = parse(&[first, message(&[("skills.selected_skill_instructions", Some(text))])].join("\n")).items;
    assert_eq!((turn_start(&by_user), turn_start(&by_codex)), (1, 0));
    assert!(full_packet(&by_user).starts_with(&format!("## User messages\n[1] Fix the parser.\n[2] {text}\n\n## Session\n\n")));
    assert!(full_packet(&by_codex).contains(&format!("[1] Fix the parser.\n\n## Session\ncontext: {text}\n")));
    let short = short("", &by_user, "Q").unwrap();
    assert!(short.starts_with(&format!("## Task\n{text}\n")), "{short}");
}

#[test]
fn only_the_users_part_of_a_mixed_message_is_task_text() {
    // Each runtime part reads like prose, so only its kind tells it from the user's.
    let long = "Keep to the house style. ".repeat(400);
    let items = parse(&message(&[
        ("agents_md.instructions", Some(&long)),
        ("user.text", Some("Rename the flag.")),
        ("additional_content.open_page", Some("The page is help.html.")),
    ])).items;
    assert_eq!((items.len(), turn_start(&items)), (1, 0));
    let packet = full_packet(&items);
    assert!(packet.starts_with("## User messages\n[1] Rename the flag.\n\n## Session\ncontext: Keep to the house style."), "{packet}");
    assert!(packet.contains("characters cut") && packet.contains("The page is help.html."), "{packet}");
    assert!(short("", &items, "Q").unwrap().starts_with("## Task\nRename the flag.\n"));
}

#[test]
fn a_part_without_a_text_keeps_the_kinds_of_the_others_in_place() {
    let wrapper = "<turn_aborted>stopped</turn_aborted>";
    let items = parse(&message(&[
        ("user.image", None),
        ("user.text", Some(wrapper)),
        ("additional_content.open_page", Some("The page is help.html.")),
    ])).items;
    let packet = full_packet(&items);
    assert!(
        packet.starts_with(&format!("## User messages\n[1] [image]\n{wrapper}\n\n## Session\ncontext: The page is help.html.\n")),
        "{packet}"
    );
    // A user who sends nothing but an image has begun a turn.
    let items = parse(&[unmarked("Fix the parser."), message(&[("user.image", None)])].join("\n")).items;
    assert_eq!(turn_start(&items), 1);
}

/// What a turn can be asked by, and what Codex adds to one, whatever the text looks like.
#[test]
fn each_recorded_kind_is_the_users_or_codexs_own() {
    let fragment = "<codex_internal_context source=\"user_goal\">\nUser set the goal: \"ship it\"\n</codex_internal_context>";
    let starts = |kind: &str, text: &str| {
        turn_start(&parse(&[unmarked("Fix the parser."), message(&[(kind, Some(text))])].join("\n")).items) == 1
    };
    for kind in ["user.text", "user.goal", "user.goal.omitted", "user.heartbeat", "user.answered_question", "images.unsupported"] {
        assert!(starts(kind, fragment), "{kind}");
    }
    for kind in ["goal.internal_context", "additional_content.user.text", "compaction.summary", "a_later.kind"] {
        assert!(!starts(kind, "Go on with the next part."), "{kind}");
    }
    assert!(starts("unknown", "Go on with the next part.") && !starts("unknown", fragment), "the text decides");
}

/// Codex refreshes the context it adds with a message of the user role, also between the test run and the last words.
#[test]
fn a_context_refresh_after_a_test_run_starts_no_task_and_leaves_the_review_due() {
    let task = "Make the parser accept empty input.";
    let refresh = "<external_open_page>help.html</external_open_page>";
    for refresh in [message(&[("additional_content.open_page", Some(refresh))]), unmarked(refresh)] {
        let mut items = parse(&unmarked(task)).items;
        items.push(cmd("pytest", Some("Process exited with code 0")));
        items.extend(parse(&refresh).items);
        items.push(Item::Assistant("Parser output: empty list.".into()));
        assert_eq!(turn_start(&items), 0, "{refresh}");
        assert_eq!(verdict(&items, &State::default(), false, true), Ok(Consult::Verdict));
        assert!(full_packet(&items).starts_with(&format!("## User messages\n[1] {task}\n\n## Session\n")));
    }
}

/// A record without kinds: the forms that Codex writes and that its own matcher still knows, some of them holding
/// their end mark as text too.
#[test]
fn every_known_fragment_without_a_kind_is_context() {
    let fragments = [
        "# AGENTS.md instructions for docs\n\n<INSTRUCTIONS>\nEnd with </INSTRUCTIONS>.\n</INSTRUCTIONS>",
        "<environment_context>\n  <cwd>docs</cwd>\n</environment_context>",
        "<ENVIRONMENT_CONTEXT>docs</ENVIRONMENT_CONTEXT>",
        "<external_open_page>see </external_other> and </external_open_page>.</external_open_page>",
        "<agent_message_board_notification>post</agent_message_board_notification>",
        "<skill>\n<name>parser</name>\n</skill>",
        "<hook_prompt hook_run_id=\"stop:1\">Check it against the code.</hook_prompt>",
        "<user_shell_command>\necho '</user_shell_command>'\nOutput:\n</user_shell_command>\n</user_shell_command>",
        "<turn_aborted>\nstopped\n</turn_aborted>",
        "<subagent_notification>{}</subagent_notification>",
        "<codex_internal_context source=\"goal\">\ngo on\n</codex_internal_context>",
        "<goal_context>go on</goal_context>",
        "<recommended_plugins>\n- one\n</recommended_plugins>\n<environment_context></environment_context>",
        "Warning: The maximum number of unified exec processes you can keep open is 60 and you have 61.",
        "Warning: apply_patch was requested via exec_command. Use the apply_patch tool instead of exec_command.",
        "Warning: Your account was flagged for potentially high-risk cyber activity and moved.",
    ];
    let started = |text: &str| turn_start(&parse(&[unmarked("Fix the parser."), unmarked(text)].join("\n")).items) == 1;
    let tasks: Vec<_> = fragments.into_iter().filter(|text| started(text)).collect();
    assert!(tasks.is_empty(), "taken for the user's: {tasks:#?}");
    for text in [
        "<external_open_page>see</external_other>",
        "<skill>\n</skill> Why is this in the log?",
        "Warning: the parser drops empty input.",
        "# AGENTS.md instructions are too long, shorten them.",
        "<external_",
    ] {
        assert!(started(text), "a user's words: {text}");
    }
}

fn short_kinds(first: &str, kind: &str) -> Vec<Item> {
    let tail = "<environment_context>docs</environment_context>";
    let mut record: serde_json::Value = serde_json::from_str(&message(&[(kind, Some(first)), ("unknown", Some(tail))])).unwrap();
    record["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"] = json!([kind]);
    parse(&record.to_string()).items
}

#[test]
fn a_short_kind_list_keeps_a_users_quoted_skill() {
    let skill = "<skill>\n<name>parser</name>\n</skill>";
    assert_eq!(short_kinds(skill, "user.text"), [Item::Parts {
        task: skill.into(), context: "<environment_context>docs</environment_context>".into(),
    }]);
}

#[test]
fn a_short_kind_list_keeps_runtime_prose_out_of_the_task() {
    assert_eq!(short_kinds("The page is open.", "additional_content.open_page"), [Item::Parts {
        task: String::new(), context: "The page is open.\n<environment_context>docs</environment_context>".into(),
    }]);
}

/// Kinds that do not match the parts one to one say nothing: the text decides, and prose is the user's.
#[test]
fn kinds_that_do_not_fit_the_parts_are_not_used() {
    let mut record: serde_json::Value = serde_json::from_str(&message(&[("user.text", Some("Rename the flag."))])).unwrap();
    let kinds = &mut record["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"];
    *kinds = json!(["agents_md.instructions", "user.text"]);
    assert_eq!(parse(&record.to_string()).items, [Item::User("Rename the flag.".into())]);
}

#[test]
fn clip_keeps_both_ends_and_counts_the_cut_in_characters() {
    assert_eq!(clip("short", 10), "short");
    assert_eq!(clip("exactly10!", 10), "exactly10!");
    let long: String = "é".repeat(30) + &"z".repeat(30);
    let cut = clip(&long, 20);
    assert!(cut.starts_with(&"é".repeat(10)), "{cut}");
    assert!(cut.ends_with(&"z".repeat(10)), "{cut}");
    assert!(cut.contains("[... 40 characters cut ...]"), "{cut}");
}

#[test]
fn the_state_file_round_trips_and_a_session_id_cannot_leave_the_directory() {
    let dir = std::env::temp_dir().join(format!("advise-units-{}", std::process::id()));
    let store = Store::new(&dir);
    let mut state = State { head: "h".into(), consult_at: 7, diff_hash: "d".into(), ..State::default() };
    state.commands.insert(ragon_advise::store::slot("cargo test"), CommandState { rounds: 2, at: 5, advice: "try".into(), told: true, ..CommandState::default() });
    state.blocked_turns = vec![1, 4];
    state.pending = Some(("call".into(), "cargo test".into(), 9));
    state.passed = vec![("earlier".into(), "make".into(), 3), ("call-2".into(), "make".into(), 6)];
    store.update("../../evil/id", "", |saved| *saved = state.clone());
    assert_eq!(store.load("../../evil/id").unwrap(), state);
    assert_eq!(store.load("evilid").unwrap(), state, "the separators are dropped, the rest names the file");
    assert!(dir.join("evilid.state.json").exists());
    assert_eq!(store.load("never-saved").unwrap_err().kind(), std::io::ErrorKind::NotFound);
    store.update("", "", |saved| *saved = State::default());
    assert!(dir.join("session.state.json").exists(), "an empty id falls back to a fixed name");
    std::fs::write(dir.join("bad.state.json"), "{not json").unwrap();
    assert_eq!(store.load("bad").unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    let _ = std::fs::remove_dir_all(&dir);
}

fn failing(n: usize) -> Vec<Item> {
    (0..n).map(|_| cmd("make", Some("Process exited with code 1"))).collect()
}

#[test]
fn stuck_counts_only_after_the_consult_point_and_a_pass_in_between_resets_it() {
    assert_eq!(stuck(&[], &State::default()), None);
    let mut items = failing(2);
    items.push(cmd("make", Some("Process exited with code 0")));
    items.extend(failing(2));
    assert_eq!(stuck(&items, &State::default()), None, "2 + pass + 2 is not three in a row");
    let mut state = State::default();
    state.commands.insert(ragon_advise::store::slot("make"), CommandState { rounds: 0, at: 4, ..CommandState::default() });
    assert_eq!(stuck(&failing(6), &state), None, "only the two failures after `at` count");
    assert!(matches!(stuck(&failing(3), &State::default()), Some(Consult::Stuck { round: 1, prior: None, .. })));
}

#[test]
fn a_command_started_before_the_consult_asks_for_no_second_round_when_it_ends_after_it() {
    let mut state = State::default();
    state.commands.insert(ragon_advise::store::slot("make"), CommandState { rounds: 1, at: 3, ..CommandState::default() });
    let items = failing(4);
    let mut rollout = Rollout { items, ended: vec![0, 1, 2, 3], ..Rollout::default() };
    assert!(matches!(gate::stuck(&rollout, 3, &state), Some(Consult::Stuck { round: 2, .. })));
    rollout.ended = vec![0, 1, 3, 2];
    assert_eq!(gate::stuck(&rollout, 2, &state), None);
}

fn edited_turn(last: &str) -> Vec<Item> {
    vec![Item::User("do it".into()), Item::Patch { id: "p".into(), text: "p".into(), refused: false }, Item::Assistant(last.into())]
}

#[test]
fn verdict_reads_a_question_as_not_complete_and_skips_a_blocked_or_unchanged_turn() {
    let state = State::default();
    assert!(verdict(&edited_turn("All done."), &state, false, false).is_ok());
    assert!(verdict(&edited_turn("Is it done?"), &state, false, false).is_err(), "a question is not completion");
    assert!(verdict(&edited_turn("working on it"), &state, false, false).is_err());
    assert!(verdict(&edited_turn("All done."), &state, true, false).is_err(), "stop_hook_active");
    let blocked = State { blocked_turns: vec![0], ..State::default() };
    assert!(verdict(&edited_turn("All done."), &blocked, false, false).is_err());
    let past = State { consult_at: 3, ..State::default() };
    assert!(verdict(&edited_turn("All done."), &past, false, false).is_err(), "no change since the last consult");
    assert!(verdict(&edited_turn("All done."), &past, false, true).is_ok(), "a changed diff counts");
}
