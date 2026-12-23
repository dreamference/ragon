//! Exercise Codex tool dispatch and command hooks against a live browser MCP subprocess.

#[allow(unused_extern_crates)]
extern crate ragon_test_home_macros;
#[cfg(unix)]
#[path = "../test_home.rs"]
mod launcher_test_home;

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() -> anyhow::Result<()> {
    unix::run()
}

#[cfg(unix)]
mod unix {
    use anyhow::{Context, Result, ensure};
    use codex_extension_api::ExtensionRegistryBuilder;
    use codex_protocol::approvals::{ElicitationAction, ElicitationRequest};
    use codex_protocol::protocol::{
        EventMsg, HookEventName, HookRunStatus, Op, SessionSource, SubAgentSource,
    };
    use codex_protocol::user_input::UserInput;
    use core_test_support::responses::{
        ResponseMock, ev_assistant_message, ev_completed, ev_function_call_with_namespace,
        ev_response_created, mount_response_sequence, sse, sse_response, start_mock_server,
    };
    use core_test_support::test_codex::{TestCodex, test_codex};
    use core_test_support::{wait_for_event_with_timeout, wait_for_mcp_server};
    use ragon_launcher::compat_hooks::{Group, Handler, Plan, shell_word, with_hooks};
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::net::UnixDatagram as BlockingDatagram;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::UnixDatagram;
    use tokio::time::timeout;

    const EVENTS_ENV: &str = "RAGON_BROWSER_TEST_EVENTS";
    const DEADLINE: Duration = Duration::from_secs(30);

    pub fn run() -> Result<()> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        match args
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["browser", "serve"] => serve(),
            ["browser", "turn-ended", _] => {
                std::process::exit(ragon_browser::mcp::run_cli(&args[1..]));
            }
            ["block-stop"] => {
                let input: Value = serde_json::from_reader(io::stdin().lock())?;
                if input["stop_hook_active"] == true {
                    println!("{{}}");
                } else {
                    println!(
                        "{}",
                        json!({"decision": "block", "reason": "Continue with the browser."})
                    );
                }
                Ok(())
            }
            _ if args.iter().any(|arg| arg == "--list") => {
                // A test listed under `--ignored` too counts as ignored, and nextest never runs it.
                if !args.iter().any(|arg| arg == "--ignored") {
                    println!("browser_lifecycle: test");
                }
                Ok(())
            }
            _ if args.iter().all(|arg| {
                "browser_lifecycle".contains(arg)
                    || matches!(
                        arg.as_str(),
                        "--exact" | "--include-ignored" | "--nocapture" | "--quiet" | "-q"
                    )
            }) =>
            {
                if !super::launcher_test_home::in_child("browser_lifecycle") {
                    println!("browser lifecycle scenarios passed");
                    return Ok(());
                }
                listing_excludes_ignored_tests()?;
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_stack_size(16 * 1024 * 1024)
                    .enable_all()
                    .build()?
                    .block_on(async {
                        timeout(DEADLINE * 5, async {
                            stop_and_interrupt().await?;
                            hooks_disabled().await?;
                            elicitations_and_approvals().await?;
                            println!("browser lifecycle scenarios passed");
                            Ok(())
                        })
                        .await?
                    })
            }
            _ => Ok(()),
        }
    }

    fn listing_excludes_ignored_tests() -> Result<()> {
        let output = Command::new(std::env::current_exe()?)
            .args(["--list", "--ignored"])
            .output()?;
        ensure!(
            output.status.success(),
            "ignored test listing failed: {output:?}"
        );
        ensure!(
            output.stdout.is_empty(),
            "ignored test listing should be empty, got: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        Ok(())
    }

    fn serve() -> Result<()> {
        let path = std::env::var(EVENTS_ENV)?;
        let policy = ragon_browser::config::OriginPolicy {
            access: None,
            downloads: None,
            access_approval_lifetime: ragon_browser::config::ApprovalLifetime::Turn,
            persistent_approval_permitted: false,
        };
        ragon_browser::mcp::run_with_elicitor(
            io::BufReader::new(io::stdin()),
            io::stdout(),
            std::env::var(ragon_browser::CHANNEL_ENV).ok(),
            DEADLINE,
            move |_, args, call| {
                let label = args["url"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("https://example.test/");
                let datagram = BlockingDatagram::unbound().unwrap();
                if let Some(rest) = label.strip_prefix("ask/") {
                    let subject = rest.split('/').next().unwrap();
                    let prompt = ragon_browser::elicit::ApprovalPrompt::origin_access(
                        &format!("https://{subject}.example"),
                        &policy,
                    )
                    .unwrap();
                    let outcome = call.authorize(&prompt);
                    let _ = datagram.send_to(
                        format!("outcome {subject} {outcome:?}").as_bytes(),
                        &path,
                    );
                    return if outcome.is_approved() {
                        ragon_browser::mcp::ToolOutput::ok(format!(
                            "approved {:?}",
                            outcome.decision()
                        ))
                    } else {
                        ragon_browser::mcp::ToolOutput::denied(outcome)
                    };
                }
                let turn = call.turn().unwrap();
                let end = format!("end {label} {}", turn.id());
                let end_path = path.clone();
                let end_datagram = datagram.try_clone().unwrap();
                turn.on_end(move || {
                    end_datagram.send_to(end.as_bytes(), end_path).unwrap();
                });
                datagram
                    .send_to(format!("start {label} {}", turn.id()).as_bytes(), &path)
                    .unwrap();
                if label == "pending" {
                    assert!(
                        turn.wait_for_end(DEADLINE),
                        "browser call was not cancelled"
                    );
                }
                ragon_browser::mcp::ToolOutput::error(format!("{label} ran"))
            },
        )?;
        Ok(())
    }

    fn stop(id: &str) -> String {
        sse(vec![
            ev_response_created(id),
            ev_assistant_message(id, "Done"),
            ev_completed(id),
        ])
    }

    fn call(label: &str) -> String {
        sse(vec![
            ev_response_created(label),
            ev_function_call_with_namespace(
                label,
                "mcp__ragon_browser",
                "browser_open",
                &json!({"url": format!("https://example.test/{label}")}).to_string(),
            ),
            ev_completed(label),
        ])
    }

    async fn fixture(
        enabled: bool,
        response_sequence: Vec<String>,
    ) -> Result<(TestCodex, UnixDatagram, wiremock::MockServer, ResponseMock)> {
        fixture_with_mode(enabled, false, response_sequence).await
    }

    async fn fixture_with_mode(
        enabled: bool,
        prompt_user: bool,
        response_sequence: Vec<String>,
    ) -> Result<(TestCodex, UnixDatagram, wiremock::MockServer, ResponseMock)> {
        // The home holds Unix sockets (the hook's events and the browser's turn channel), whose
        // paths are limited to SUN_LEN bytes: 104 on macOS, which the isolated test home under
        // macOS's long TMPDIR exceeds. A short root keeps them under it on every Unix.
        let home = Arc::new(tempfile::Builder::new().prefix("rbl").tempdir_in("/tmp")?);
        let events_path = home.path().join("events");
        let events = UnixDatagram::bind(&events_path)?;
        let executable = std::env::current_exe()?;
        let command = format!("{} block-stop", shell_word(&executable.to_string_lossy()));
        let plan = Plan {
            groups: vec![Group {
                event: "Stop".into(),
                matcher: None,
                handlers: vec![Handler {
                    command,
                    timeout: 2,
                    status_message: None,
                }],
                trusted: true,
                context_limit: None,
            }],
            ..Plan::default()
        };
        let mut settings = vec![
            format!("features.hooks={enabled}"),
            format!(
                "mcp_servers.ragon_browser.command={}",
                toml::Value::String(executable.to_string_lossy().into_owned())
            ),
            r#"mcp_servers.ragon_browser.args=["browser", "serve"]"#.into(),
            format!(
                "mcp_servers.ragon_browser.env.{EVENTS_ENV}={}",
                toml::Value::String(events_path.to_string_lossy().into_owned())
            ),
        ];
        if prompt_user {
            settings.push(r#"approval_policy="on-request""#.into());
            settings.push(r#"sandbox_mode="workspace-write""#.into());
        }
        let base_args = std::iter::once(executable.into_os_string())
            .chain(
                settings
                    .into_iter()
                    .flat_map(|setting| ["-c".into(), setting.into()]),
            )
            .collect();
        let config_path = home.path().join("config.toml");
        let args = with_hooks(base_args, plan, home.path());
        let config = args[1..]
            .chunks_exact(2)
            .map(|pair| pair[1].to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n")
            .replace(
                "/<session-flags>/config.toml",
                &config_path.to_string_lossy(),
            );
        fs::write(config_path, config)?;

        let model = start_mock_server().await;
        let responses = mount_response_sequence(
            &model,
            response_sequence.into_iter().map(sse_response).collect(),
        )
        .await;
        let mut registry = ExtensionRegistryBuilder::new();
        ragon_launcher::airgapped::install(&mut registry);
        // Keep the mock provider alive until all fixture requests have completed.
        let test = test_codex()
            .with_model_info_override("gpt-5.5", |model| model.supports_search_tool = false)
            .with_home(home)
            .with_extensions(Arc::new(registry.build()))
            .build(&model)
            .await?;
        timeout(DEADLINE, wait_for_mcp_server(&test.codex, "ragon_browser")).await??;
        Ok((test, events, model, responses))
    }

    async fn start(test: &TestCodex) -> Result<()> {
        test.codex
            .start_or_steer_turn(codex_core::TurnInputRequest::user_input(vec![
                UserInput::Text {
                    text: "Use the browser.".into(),
                    text_elements: Vec::new(),
                },
            ]))
            .await?;
        Ok(())
    }

    async fn event(events: &UnixDatagram, prefix: &str) -> Result<String> {
        let mut buf = [0; 128];
        let count = timeout(DEADLINE, events.recv(&mut buf)).await??;
        let data = std::str::from_utf8(&buf[..count])?;
        Ok(data
            .strip_prefix(prefix)
            .with_context(|| format!("expected {prefix}, got {data}"))?
            .into())
    }

    async fn stop_and_interrupt() -> Result<()> {
        let (test, events, model, _responses) = fixture(
            true,
            vec![
                call("first"),
                stop("attempt"),
                call("continued"),
                stop("complete"),
                call("pending"),
            ],
        )
        .await?;
        let result = async {
            start(&test).await?;
            let first = event(&events, "start first ").await?;
            assert_eq!(event(&events, "start continued ").await?, first);
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnComplete(_)),
                DEADLINE,
            )
            .await;
            assert_eq!(event(&events, "end first ").await?, first);
            assert_eq!(event(&events, "end continued ").await?, first);

            start(&test).await?;
            let pending = event(&events, "start pending ").await?;
            assert_ne!(pending, first);
            let forged = json!({"x-codex-turn-metadata": {"turn_id": pending}});
            assert!(
                test.codex
                    .call_mcp_tool(
                        "ragon_browser",
                        "browser_open",
                        Some(json!({})),
                        Some(forged)
                    )
                    .await
                    .is_err()
            );
            test.codex.submit(Op::Interrupt).await?;
            wait_for_event_with_timeout(&test.codex, |event| matches!(event, EventMsg::HookCompleted(hook)
                if hook.run.event_name == HookEventName::Interrupt && hook.run.status == HookRunStatus::Completed), DEADLINE).await;
            assert_eq!(event(&events, "end pending ").await?, pending);
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnAborted(_)),
                DEADLINE,
            )
            .await;
            reject_late_call(test.home.path(), &first)?;
            reject_late_call(test.home.path(), &pending)?;

            let mut options = codex_core::StartThreadOptions::new(test.config.clone());
            options.session_source = Some(SessionSource::SubAgent(SubAgentSource::ThreadSpawn {
                parent_thread_id: test.session_configured.thread_id,
                depth: 1,
                agent_path: None,
                agent_nickname: None,
                agent_role: None,
            }));
            let child = test.thread_manager.start_thread(options).await.context("start browser-ineligible child")?.thread;
            let (child_config, _) = child.current_mcp_config_and_runtime_context().await;
            assert!(child_config.mcp_server_catalog.server("ragon_browser").is_none());
            Ok(())
        }.await;
        if result.is_err() {
            model.reset().await;
        }
        result
    }

    async fn hooks_disabled() -> Result<()> {
        let (test, events, model, responses) = fixture(
            false,
            vec![
                stop("unused"),
                call("pending"),
                call("recovered"),
                stop("recovery-complete"),
            ],
        )
        .await?;
        let result = async {
            start(&test).await?;
            let completed = wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnComplete(_)),
                DEADLINE,
            )
            .await;
            let EventMsg::TurnComplete(completed) = completed else {
                unreachable!()
            };
            reject_late_call(test.home.path(), &completed.turn_id)?;
            start(&test).await?;
            let pending = event(&events, "start pending ").await?;
            test.codex.submit(Op::Interrupt).await?;
            assert_eq!(event(&events, "end pending ").await?, pending);
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnAborted(_)),
                DEADLINE,
            )
            .await;
            reject_late_call(test.home.path(), &pending)?;

            let recovery = test
                .codex
                .recover_turn_if_idle(codex_core::RecoverTurnRequest {
                    turn_id: pending.clone(),
                    thread_settings: Default::default(),
                    trace: None,
                    cyber_access_program: None,
                })
                .await?;
            assert!(
                matches!(recovery, codex_core::StartIfIdleSubmission::Started { turn_id } if turn_id == pending)
            );
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnComplete(_)),
                DEADLINE,
            )
            .await;
            let output = responses.requests().last().unwrap().function_call_output("recovered");
            assert!(
                output.to_string().contains("browser tools require a live Codex turn"),
                "unexpected recovered tool result: {output}",
            );
            assert_eq!(events.try_recv(&mut [0; 128]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            Ok(())
        }.await;
        if result.is_err() {
            model.reset().await;
        }
        result
    }

    async fn elicitations_and_approvals() -> Result<()> {
        let (test, events, model, responses) = fixture_with_mode(
            false,
            true,
            vec![
                call("ask/shop/1"),
                call("ask/shop/2"),
                stop("turn1-done"),
                call("ask/shop/3"),
                stop("turn2-done"),
                call("ask/shop/4"),
                stop("turn3-done"),
                call("ask/shop/5"),
            ],
        )
        .await?;
        let result = async {
            // Turn 1: elicit approval, verify schema puts deny first and default with no _meta,
            // grant "turn", and confirm the second call in Turn 1 reuses without re-asking.
            start(&test).await?;
            let first_prompt = wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::ElicitationRequest(_)),
                DEADLINE,
            )
            .await;
            let EventMsg::ElicitationRequest(first_prompt) = first_prompt else {
                unreachable!()
            };
            assert_eq!(first_prompt.server_name, "ragon_browser");
            let ElicitationRequest::Form {
                meta,
                requested_schema,
                ..
            } = first_prompt.request
            else {
                anyhow::bail!("expected form elicitation");
            };
            assert!(meta.is_none());
            assert_eq!(requested_schema["required"], json!(["decision"]));
            assert_eq!(
                requested_schema["properties"]["decision"]["enum"][0],
                "deny"
            );
            assert_eq!(
                requested_schema["properties"]["decision"]["default"],
                "deny"
            );
            test.codex
                .submit(Op::ResolveElicitation {
                    server_name: first_prompt.server_name,
                    request_id: first_prompt.id,
                    decision: ElicitationAction::Accept,
                    content: Some(json!({"decision": "turn"})),
                    meta: None,
                })
                .await?;
            assert_eq!(event(&events, "outcome shop ").await?, "Approved(Turn)");
            assert_eq!(event(&events, "outcome shop ").await?, "Approved(Turn)");
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnComplete(_)),
                DEADLINE,
            )
            .await;

            // Turn 2 (hooks disabled): new turn_id on the thread must not reuse Turn 1's approval;
            // declining fails closed.
            start(&test).await?;
            let second_prompt = wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::ElicitationRequest(_)),
                DEADLINE,
            )
            .await;
            let EventMsg::ElicitationRequest(second_prompt) = second_prompt else {
                unreachable!()
            };
            test.codex
                .submit(Op::ResolveElicitation {
                    server_name: second_prompt.server_name,
                    request_id: second_prompt.id,
                    decision: ElicitationAction::Decline,
                    content: None,
                    meta: None,
                })
                .await?;
            assert_eq!(event(&events, "outcome shop ").await?, "Denied(Declined)");
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnComplete(_)),
                DEADLINE,
            )
            .await;
            let turn2_out = responses.requests()[4].function_call_output("ask/shop/3");
            assert!(
                turn2_out
                    .to_string()
                    .contains("needs approval; nothing was sent"),
                "unexpected decline output: {turn2_out}"
            );

            // Turn 3: unoffered choice ("always" when persistent_approval_permitted = false) denies.
            start(&test).await?;
            let third_prompt = wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::ElicitationRequest(_)),
                DEADLINE,
            )
            .await;
            let EventMsg::ElicitationRequest(third_prompt) = third_prompt else {
                unreachable!()
            };
            test.codex
                .submit(Op::ResolveElicitation {
                    server_name: third_prompt.server_name,
                    request_id: third_prompt.id,
                    decision: ElicitationAction::Accept,
                    content: Some(json!({"decision": "always"})),
                    meta: None,
                })
                .await?;
            assert_eq!(
                event(&events, "outcome shop ").await?,
                "Denied(Unparseable)"
            );
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnComplete(_)),
                DEADLINE,
            )
            .await;

            // Turn 4: interrupt while an elicitation is open denies fail-closed when the turn ends.
            start(&test).await?;
            let fourth_prompt = wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::ElicitationRequest(_)),
                DEADLINE,
            )
            .await;
            let EventMsg::ElicitationRequest(fourth_prompt) = fourth_prompt else {
                unreachable!()
            };
            test.codex.submit(Op::Interrupt).await?;
            let interrupted_outcome = event(&events, "outcome shop ").await?;
            assert!(
                matches!(
                    interrupted_outcome.as_str(),
                    "Denied(TurnEnded)" | "Denied(Cancelled)"
                ),
                "unexpected interrupted outcome: {interrupted_outcome}"
            );
            let _ = test
                .codex
                .submit(Op::ResolveElicitation {
                    server_name: fourth_prompt.server_name,
                    request_id: fourth_prompt.id,
                    decision: ElicitationAction::Accept,
                    content: Some(json!({"decision": "turn"})),
                    meta: None,
                })
                .await;
            wait_for_event_with_timeout(
                &test.codex,
                |event| matches!(event, EventMsg::TurnAborted(_)),
                DEADLINE,
            )
            .await;
            Ok(())
        }
        .await;
        if result.is_err() {
            model.reset().await;
        }
        result
    }

    fn reject_late_call(home: &Path, id: &str) -> Result<()> {
        // Use the managed channel from the launcher config, but start a fresh MCP process so
        // rejection depends on the host's lifecycle rather than the previous server's cache.
        let config: toml::Value = toml::from_str(&fs::read_to_string(home.join("config.toml"))?)?;
        let env = &config["mcp_servers"]["ragon_browser"]["env"];
        let mut child = Command::new(std::env::current_exe()?)
            .args(["browser", "serve"])
            .env("CODEX_HOME", home)
            .env(
                ragon_browser::CHANNEL_ENV,
                env[ragon_browser::CHANNEL_ENV].as_str().unwrap(),
            )
            .env(EVENTS_ENV, env[EVENTS_ENV].as_str().unwrap())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        writeln!(
            child.stdin.take().unwrap(),
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "browser_open", "_meta": {"x-codex-turn-metadata": {"turn_id": id}}},
            })
        )?;
        let output = child.wait_with_output()?;
        ensure!(output.status.success());
        let reply: Value = serde_json::from_slice(&output.stdout)?;
        ensure!(reply["result"]["content"][0]["text"] == "browser tools require a live Codex turn");
        Ok(())
    }
}
