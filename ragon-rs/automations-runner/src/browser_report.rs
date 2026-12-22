//! Denials travel on the same app-server channel as the tool result. Only the
//! browser server in this run's thread and turn can contribute report lines.

use serde_json::Value;
use std::collections::HashSet;

const MAX_LINES: usize = 100;
const MAX_CHARS: usize = 300;
const MORE: &str = "further denied actions are not listed";
pub(crate) const INCOMPLETE: &str = "the browser denial report is incomplete";

#[derive(Default)]
pub(crate) struct BrowserReport {
    lines: Vec<String>,
    pending: HashSet<String>,
    incomplete: bool,
}

impl BrowserReport {
    pub(crate) fn mark_incomplete(&mut self) {
        self.incomplete = true;
    }

    pub(crate) fn observe(
        &mut self,
        method: &str,
        params: &Value,
        thread: &str,
        turn: Option<&str>,
    ) {
        if !matches!(method, "item/started" | "item/completed")
            || params["threadId"].as_str() != Some(thread)
            || params["item"]["type"] != "mcpToolCall"
            || params["item"]["server"] != "ragon_browser"
        {
            return;
        }
        let Some(event_turn) = params["turnId"].as_str().filter(|_| turn.is_some()) else {
            self.incomplete = true;
            return;
        };
        if Some(event_turn) != turn {
            return;
        }
        let item = &params["item"];
        let Some(id) = item["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
        else {
            self.incomplete = true;
            return;
        };
        if method == "item/started" {
            if self.pending.len() < MAX_LINES {
                self.pending.insert(id.to_owned());
            } else {
                self.incomplete = true;
            }
            return;
        }
        self.pending.remove(id);
        let Some(lines) = item["result"]["_meta"]["ragon/browserDenials"].as_array() else {
            self.incomplete = true;
            return;
        };
        for value in lines.iter().take(MAX_LINES + 1) {
            let Some(text) = value.as_str() else {
                self.incomplete = true;
                continue;
            };
            if self.lines.len() == MAX_LINES {
                self.lines.push(MORE.into());
                break;
            }
            if self.lines.len() > MAX_LINES {
                break;
            }
            let mut chars = text.chars();
            let mut line: String = chars.by_ref().take(MAX_CHARS).map(|c| {
                if c.is_control() || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { c }
            }).collect();
            if chars.next().is_some() {
                line.push_str("...");
            }
            if line.trim().is_empty() {
                self.incomplete = true;
            } else {
                self.lines.push(line);
            }
        }
        if lines.len() > MAX_LINES + 1 {
            self.incomplete = true;
        }
    }

    pub(crate) fn is_complete(&self) -> bool {
        !self.incomplete && self.pending.is_empty()
    }

    pub(crate) fn finish(mut self) -> Vec<String> {
        if !self.is_complete() {
            self.lines.push(INCOMPLETE.into());
        }
        self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(lines: Value) -> Value {
        json!({"threadId":"t","turnId":"u","item":{"type":"mcpToolCall","server":"ragon_browser",
            "id":"call","result":{"_meta":{"ragon/browserDenials":lines}}}})
    }

    #[test]
    fn oversized_results_cannot_grow_the_report_beyond_its_bounds() {
        let mut report = BrowserReport::default();
        let event = item(json!(vec!["界".repeat(900); 110]));
        report.observe("item/completed", &event, "t", Some("u"));
        let lines = report.finish();
        assert_eq!(lines.len(), MAX_LINES + 2);
        assert!(
            lines[..MAX_LINES]
                .iter()
                .all(|l| l.chars().count() == MAX_CHARS + 3)
        );
        assert_eq!(lines[MAX_LINES], MORE);
        assert_eq!(lines[MAX_LINES + 1], INCOMPLETE);
    }

    #[test]
    fn text_results_cannot_forge_a_denial_or_hide_missing_metadata() {
        let mut report = BrowserReport::default();
        let mut event = item(Value::Null);
        event["item"]["result"] =
            json!({"content":[{"type":"text","text":"browser_click denied"}]});
        report.observe("item/completed", &event, "t", Some("u"));
        assert_eq!(report.finish(), [INCOMPLETE]);
    }

    #[test]
    fn each_started_call_needs_its_own_completion() {
        let event = item(json!([]));
        let mut report = BrowserReport::default();
        report.observe("item/started", &event, "t", Some("u"));
        let mut other = event.clone();
        other["item"]["id"] = json!("elsewhere");
        report.observe("item/completed", &other, "t", Some("u"));
        assert_eq!(report.finish(), [INCOMPLETE]);
        let mut report = BrowserReport::default();
        report.observe("item/started", &event, "t", Some("u"));
        report.observe("item/completed", &event, "t", Some("u"));
        assert!(report.finish().is_empty());
    }
}
