//! Unattended browsing (spec DREAMFERENCE_RAGON_BROWSER_USE.md §15.2 BR-2, row BX3).
//!
//! An automation (or any run with nobody to answer) may read pages in the clean browser and
//! nothing more. The server enforces it, not the model's prompt:
//!
//! - the mode is on only when the runner sets a nonempty mode marker in [`LOG_ENV`]; it then wins over
//!   every other signal (a turn channel, a screen, `policy.toml`);
//! - the browser is the clean one, headless, never the user's (see `choice.rs`);
//! - only reading and navigation tools run ([`check_tool`]); click, type, fill, select, press,
//!   hand-off and opening a new tab are denied before they reach a page;
//! - every approval the gate would ask for (origin access, carry-over, downloads, submit,
//!   purchase, send, delete, grants) is denied without asking ([`crate::elicit::Elicitor`]);
//! - each call returns its denials as MCP result metadata for the run report.
//!
//! A GET navigation can still change state on a careless site; that residual risk is the same
//! as in an attended session (§7.1) and is stated in the docs.

use serde_json::{Value, json};
use std::sync::Mutex;

/// A nonempty value enables read-only mode. Legacy path values are never opened.
pub const LOG_ENV: &str = "RAGON_BROWSER_UNATTENDED_LOG";

/// The tool result for a tool the mode refuses.
pub const READ_ONLY_MESSAGE: &str =
    "not available in an unattended run: browsing here is read-only; nothing was sent";

/// Entries kept in the log; further denials are counted in one closing line.
pub const MAX_ENTRIES: usize = 100;
const MAX_LINE_CHARS: usize = 300;

/// Whether a variable lookup says this process is an unattended read-only browser server.
pub fn is_on(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    var(LOG_ENV).is_some_and(|value| !value.is_empty())
}

/// Why a tool call is refused, as the log's category.
pub fn check_tool(name: &str, arguments: &Value) -> Result<(), &'static str> {
    match name {
        // Opening in a new tab is refused (the same rule as `browser_tabs` "new").
        "browser_open"
            if arguments
                .get("new_tab")
                .is_some_and(|value| value.as_bool() != Some(false)) =>
        {
            Err("tab")
        }
        "browser_open" | "browser_back" | "browser_snapshot" | "browser_find" | "browser_read"
        | "browser_wait_for" | "browser_screenshot" | "browser_console" | "browser_close" => Ok(()),
        // Listing, selecting and closing the agent's own tabs read or tidy; a new tab is refused.
        "browser_tabs" => match arguments.get("action").and_then(Value::as_str) {
            Some("list" | "select" | "close") => Ok(()),
            _ => Err("tab"),
        },
        "browser_click" => Err("click"),
        "browser_type" => Err("type"),
        "browser_fill_form" => Err("fill form"),
        "browser_select" => Err("select"),
        "browser_press" => Err("key press"),
        "browser_handoff" => Err("hand-off"),
        // A tool this list does not know is an action until proven otherwise.
        _ => Err("unknown tool"),
    }
}

/// Strips control characters (including line breaks and bidi marks) and caps the length, so a
/// denial copied into a report is one plain line.
pub fn clean_line(text: &str) -> String {
    let mut chars = text.chars();
    let mut line: String = chars.by_ref().take(MAX_LINE_CHARS).map(|c| {
        if c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { c }
    }).collect();
    if chars.next().is_some() {
        line.push_str("...");
    }
    line
}

/// Owned by a single MCP call, including approvals encountered inside a read tool.
#[derive(Default)]
pub(crate) struct Denials(Mutex<Vec<String>>);

impl Denials {
    pub(crate) fn tool(&self, tool: &str, category: &str) {
        self.push(format!(
            "{tool} ({category}) denied: read-only unattended run, nothing was sent"
        ));
    }

    pub(crate) fn approval(&self, category: &str, origin: &str) {
        let mut action = clean_line(category);
        if !origin.is_empty() {
            action.push_str(" on ");
            action.push_str(&clean_line(origin));
        }
        self.push(format!(
            "{action} denied without asking: unattended run, nothing was sent"
        ));
    }

    fn push(&self, text: String) {
        let mut lines = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if lines.len() < MAX_ENTRIES {
            lines.push(clean_line(&text));
        } else if lines.len() == MAX_ENTRIES {
            lines.push("further denied actions are not listed".into());
        }
    }

    pub(crate) fn finish(&self, mut result: Value) -> Value {
        let mut lines = self.0.lock().unwrap_or_else(|e| e.into_inner());
        result["_meta"] = json!({"ragon/browserDenials": std::mem::take(&mut *lines)});
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reading_and_navigation_tools_pass() {
        for ok in [
            "browser_open",
            "browser_back",
            "browser_snapshot",
            "browser_find",
            "browser_read",
            "browser_wait_for",
            "browser_screenshot",
            "browser_console",
            "browser_close",
        ] {
            assert_eq!(check_tool(ok, &json!({})), Ok(()), "{ok}");
        }
        for denied in [
            "browser_click",
            "browser_type",
            "browser_fill_form",
            "browser_select",
            "browser_press",
            "browser_handoff",
            "browser_download",
            "anything_else",
        ] {
            assert!(check_tool(denied, &json!({})).is_err(), "{denied}");
        }
        assert_eq!(
            check_tool(
                "browser_open",
                &json!({"url": "https://a.example", "new_tab": false})
            ),
            Ok(())
        );
        for new_tab in [json!(true), json!("true"), json!(1), json!(null)] {
            assert_eq!(
                check_tool(
                    "browser_open",
                    &json!({"url": "https://a.example", "new_tab": new_tab})
                ),
                Err("tab"),
                "{new_tab}"
            );
        }
        assert_eq!(
            check_tool("browser_tabs", &json!({"action": "list"})),
            Ok(())
        );
        assert_eq!(
            check_tool("browser_tabs", &json!({"action": "close"})),
            Ok(())
        );
        assert!(check_tool("browser_tabs", &json!({"action": "new"})).is_err());
        assert!(check_tool("browser_tabs", &json!({})).is_err());
        assert!(check_tool("browser_tabs", &json!({"action": 3})).is_err());
    }

    #[test]
    fn every_tool_of_the_spec_is_classified_read_or_denied() {
        // A tool added later without a decision here is denied, never allowed by default.
        for tool in crate::tools::all() {
            let verdict = check_tool(tool.name, &json!({"action": "new"}));
            let reads = matches!(
                tool.name,
                "browser_open"
                    | "browser_back"
                    | "browser_snapshot"
                    | "browser_find"
                    | "browser_read"
                    | "browser_wait_for"
                    | "browser_screenshot"
                    | "browser_console"
                    | "browser_close"
            );
            assert_eq!(verdict.is_ok(), reads, "{}", tool.name);
        }
    }

    #[test]
    fn the_variable_name_is_the_one_the_runner_sets() {
        // `ragon-automations-runner`'s `env::BROWSER_LOG` is this literal; its test pins it too.
        assert_eq!(LOG_ENV, "RAGON_BROWSER_UNATTENDED_LOG");
    }

    #[test]
    fn mode_is_on_only_with_a_nonempty_marker() {
        assert!(!is_on(|_| None));
        assert!(!is_on(|_| Some(std::ffi::OsString::new())));
        assert!(is_on(|name| (name == LOG_ENV).then(|| "/x/log".into())));
    }

    #[test]
    fn denial_metadata_is_bounded_and_plain_text() {
        let denials = Denials::default();
        for _ in 0..MAX_ENTRIES + 20 {
            denials.approval(
                "download",
                &format!("site\n\u{202e}\u{2028}\u{2029}\u{061c}{}", "x".repeat(9000)),
            );
        }
        let result = denials.finish(json!({}));
        let lines = result["_meta"]["ragon/browserDenials"].as_array().unwrap();
        assert_eq!(lines.len(), MAX_ENTRIES + 1);
        assert!(
            lines[0]
                .as_str()
                .unwrap()
                .starts_with("download on site     ")
        );
        assert_eq!(
            lines[0].as_str().unwrap().chars().count(),
            MAX_LINE_CHARS + 3
        );
        assert_eq!(lines[MAX_ENTRIES], "further denied actions are not listed");
    }

    #[cfg(unix)]
    mod loop_tests {
        use super::*;
        use crate::elicit::{ApprovalKey, ApprovalPrompt, ChoiceSet};
        use crate::mcp::{ToolOutput, run_unattended};
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn call(id: u64, name: &str, arguments: Value) -> String {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}}).to_string()
        }

        fn replies(output: Vec<u8>) -> Vec<Value> {
            String::from_utf8(output)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        #[test]
        fn first_denial_matches_the_runner_contract_even_with_a_replaced_legacy_path() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("run.jsonl");
            std::fs::File::create(&path).unwrap();
            let enabled = is_on(|name| (name == LOG_ENV).then(|| path.clone().into_os_string()));
            std::fs::rename(&path, dir.path().join("original")).unwrap();
            std::fs::File::create(&path).unwrap();
            assert!(enabled);
            let input = call(1, "browser_click", json!({})) + "\n";
            let mut out = Vec::new();
            run_unattended(input.as_bytes(), &mut out, |_, _, _| {
                panic!("click reached page")
            })
            .unwrap();
            let expected: Value = serde_json::from_str(include_str!(
                "../../../contracts/ragon-rs-automations/v1/browser-denial-result.json"
            ))
            .unwrap();
            assert_eq!(replies(out)[0]["result"], expected);
            assert!(std::fs::read(path).unwrap().is_empty());
            assert!(
                std::fs::read(dir.path().join("original"))
                    .unwrap()
                    .is_empty()
            );
        }

        #[test]
        fn large_unattended_screenshot_preserves_denial_metadata_and_saved_path() {
            for image in ["QUJD".to_owned(), "AAAA".repeat(256 * 1024)] {
                let output = ToolOutput::image_png(image.clone(), "browser/shots/thread/shot-1.png");
                let large = image.len() >= 1024 * 1024;
                assert_eq!(output.to_json().to_string().len() > 1024 * 1024, large);
                let input = call(1, "browser_screenshot", json!({})) + "\n";
                let mut out = Vec::new();
                run_unattended(input.as_bytes(), &mut out, |_, _, call| {
                    assert!(call.deny_if_unattended("download", "https://example.test"));
                    output.clone()
                })
                .unwrap();
                let replies = replies(out);
                let result = &replies[0]["result"];
                assert!(result.to_string().len() < 1024 * 1024);
                assert_eq!(result["isError"], false);
                assert_eq!(
                    result["_meta"]["ragon/browserDenials"],
                    json!(["download on https://example.test denied without asking: unattended run, nothing was sent"])
                );
                let content = result["content"].as_array().unwrap();
                assert_eq!(content.last().unwrap()["type"], "text");
                let text = content.last().unwrap()["text"].as_str().unwrap();
                assert!(text.contains("browser/shots/thread/shot-1.png"));
                if large {
                    assert_eq!(content.len(), 1);
                    assert!(text.contains("inline image exceeded"));
                } else {
                    assert_eq!(content[0]["data"], image);
                }
            }
        }

        #[test]
        fn concurrent_read_calls_return_only_their_own_denials() {
            let origins = ["https://one.example", "https://two.example"];
            let input: String = origins
                .iter()
                .enumerate()
                .map(|(i, origin)| call(i as u64, "browser_open", json!({"url": origin})) + "\n")
                .collect();
            let entered = Mutex::new(0);
            let both = std::sync::Condvar::new();
            let mut out = Vec::new();
            run_unattended(input.as_bytes(), &mut out, |_, args, call| {
                assert!(call.deny_if_unattended("download", args["url"].as_str().unwrap()));
                let mut n = entered.lock().unwrap();
                *n += 1;
                both.notify_all();
                let (n, _) = both
                    .wait_timeout_while(n, std::time::Duration::from_secs(5), |n| *n < 2)
                    .unwrap();
                assert_eq!(*n, 2, "both read calls must reach their denial");
                ToolOutput::error(READ_ONLY_MESSAGE)
            })
            .unwrap();
            let replies = replies(out);
            assert_eq!(replies.len(), 2);
            for reply in replies {
                let origin = origins[reply["id"].as_u64().unwrap() as usize];
                assert_eq!(
                    reply["result"]["_meta"]["ragon/browserDenials"],
                    json!([format!(
                        "download on {origin} denied without asking: unattended run, nothing was sent"
                    )])
                );
            }
        }

        #[test]
        fn an_automation_that_tries_each_gated_action_gets_a_denial_for_each_and_nothing_reaches_a_page()
         {
            let reached = AtomicUsize::new(0);
            let attempts = [
                ("browser_click", json!({"ref": "e1", "element": "Buy"})),
                ("browser_type", json!({"ref": "e2", "text": "x"})),
                ("browser_fill_form", json!({"fields": []})),
                ("browser_select", json!({"ref": "e3", "values": ["a"]})),
                ("browser_press", json!({"key": "Enter"})),
                ("browser_handoff", json!({"reason": "sign in"})),
                ("browser_tabs", json!({"action": "new"})),
            ];
            let mut input = String::new();
            for (i, (name, args)) in attempts.iter().enumerate() {
                input.push_str(&call(i as u64 + 1, name, args.clone()));
                input.push('\n');
            }
            // A reading tool whose handler asks for a gated approval (an origin, a download, a
            // submit): the elicitor denies each without a message to the client.
            for i in 0..3u64 {
                input.push_str(&call(
                    100 + i,
                    "browser_open",
                    json!({"url": format!("https://x{i}.example")}),
                ));
                input.push('\n');
            }
            let keys = [
                ApprovalKey::origin_access("https://new.example").unwrap(),
                ApprovalKey::download("https://new.example").unwrap(),
                ApprovalKey::mutation("https://shop.example", "submit").unwrap(),
            ];
            let asked = AtomicUsize::new(0);
            let mut output = Vec::new();
            run_unattended(input.as_bytes(), &mut output, |name, _args, call| {
                reached.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    name, "browser_open",
                    "an action tool reached the dispatcher"
                );
                let key = keys[asked.fetch_add(1, Ordering::SeqCst)].clone();
                let outcome = call.authorize(&ApprovalPrompt::custom(
                    "go",
                    ChoiceSet::once_only(),
                    Some(key),
                ));
                assert!(!outcome.is_approved());
                ToolOutput::denied(outcome)
            })
            .unwrap();
            let replies = replies(output);
            // No elicitation/create was written: only the ten tool results.
            assert_eq!(replies.len(), 10);
            for reply in &replies {
                assert!(reply.get("method").is_none(), "{reply}");
                assert_eq!(reply["result"]["isError"], true, "{reply}");
                assert_eq!(
                    reply["result"]["_meta"]["ragon/browserDenials"]
                        .as_array()
                        .unwrap()
                        .len(),
                    1
                );
            }
            assert_eq!(reached.load(Ordering::SeqCst), 3);
            let lines: Vec<_> = replies
                .iter()
                .map(|r| {
                    r["result"]["_meta"]["ragon/browserDenials"][0]
                        .as_str()
                        .unwrap()
                })
                .collect();
            assert_eq!(lines.len(), 10, "{lines:?}");
            for (needle, n) in [
                ("click", 1),
                ("type", 1),
                ("fill form", 1),
                ("select", 1),
                ("key press", 1),
                ("hand-off", 1),
                ("(tab)", 1),
                ("open origin on https://new.example", 1),
                ("download on https://new.example", 1),
                ("submit on https://shop.example", 1),
            ] {
                assert_eq!(
                    lines.iter().filter(|l| l.contains(needle)).count(),
                    n,
                    "{needle}: {lines:?}"
                );
            }
        }
    }
}
