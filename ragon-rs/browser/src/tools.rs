//! The model-facing tools of spec §4.2, with their schemas and annotations.

use serde_json::{Value, json};

/// Whether a tool only reads the page (`readOnlyHint`) or acts on it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    ReadOnly,
    Action,
}

fn text(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn flag(description: &str) -> Value {
    json!({"type": "boolean", "description": description})
}

fn number(description: &str) -> Value {
    json!({"type": "number", "description": description})
}

/// One tool: name, kind, description, properties and required names.
pub struct Tool {
    pub name: &'static str,
    pub kind: Kind,
    pub description: &'static str,
    pub properties: Value,
    pub required: &'static [&'static str],
}

impl Tool {
    /// The MCP `tools/list` entry. Read-only tools carry `readOnlyHint: true`; action tools carry
    /// `destructiveHint: false` and `openWorldHint: false`, because the approval gate (§7) is the
    /// approval for them and the pinned core asks before every call of an unannotated tool.
    pub fn to_json(&self) -> Value {
        let annotations = match self.kind {
            Kind::ReadOnly => json!({"readOnlyHint": true}),
            Kind::Action => json!({"destructiveHint": false, "openWorldHint": false}),
        };
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": {"type": "object", "properties": self.properties, "required": self.required},
            "annotations": annotations,
        })
    }
}

fn tool(name: &'static str, kind: Kind, description: &'static str, properties: Value, required: &'static [&'static str]) -> Tool {
    Tool { name, kind, description, properties, required }
}

/// The sixteen tools, in the order of §4.2.
pub fn all() -> Vec<Tool> {
    use Kind::{Action, ReadOnly};
    let r = text("An element ref from the last snapshot, such as e12.");
    vec![
        tool("browser_open", Action, "Open a URL; returns the title, final URL and a snapshot.", json!({"url": text("The address to open."), "new_tab": flag("Open in a new tab.")}), &["url"]),
        tool("browser_back", Action, "Go back one page; returns a snapshot.", json!({}), &[]),
        tool("browser_snapshot", ReadOnly, "The page's accessibility tree, pruned to headings, landmarks, text and interactive elements, each with a ref.", json!({"max_tokens": number("Token cap; default 4000.")}), &[]),
        tool("browser_find", ReadOnly, "Find elements by text; returns refs with their surroundings.", json!({"text": text("Text to look for.")}), &["text"]),
        tool("browser_read", ReadOnly, "The page's main text as Markdown, capped at 8,000 tokens with a continued marker.", json!({}), &[]),
        tool("browser_click", Action, "Click an element; returns a snapshot of the change, or needs_approval when gated.", json!({"ref": r.clone(), "element": text("The label of the element the model saw.")}), &["ref", "element"]),
        tool("browser_type", Action, "Type text into an element; refused for password, code and card fields.", json!({"ref": r.clone(), "text": text("The text to type."), "submit": flag("Press Enter afterwards.")}), &["ref", "text"]),
        tool("browser_fill_form", Action, "Fill several fields; never submits.", json!({"fields": {"type": "array", "items": {"type": "object", "properties": {"ref": text("Element ref."), "value": text("Value to set.")}, "required": ["ref", "value"]}}}), &["fields"]),
        tool("browser_select", Action, "Choose options in a select element.", json!({"ref": r.clone(), "values": {"type": "array", "items": {"type": "string"}}}), &["ref", "values"]),
        tool("browser_press", Action, "Press a key; refused on a secret field and for keys that accept an autofill suggestion.", json!({"key": text("The key, such as Enter or ArrowDown.")}), &["key"]),
        tool("browser_wait_for", ReadOnly, "Wait for text to appear or disappear, or for some seconds (at most 30).", json!({"text": text("Text to wait for."), "gone": text("Text to wait to disappear."), "seconds": number("Seconds to wait, at most 30.")}), &[]),
        tool("browser_tabs", Action, "List, open, select or close the agent's own tabs (at most 3).", json!({"action": {"type": "string", "enum": ["list", "new", "select", "close"]}, "index": number("Tab index for select and close.")}), &["action"]),
        tool("browser_screenshot", ReadOnly, "A PNG screenshot as image content, plus its path.", json!({"ref": r, "full_page": flag("Capture the whole page.")}), &[]),
        tool("browser_console", ReadOnly, "Console messages and failed requests since the last call.", json!({"level": text("Minimum level, such as error or warning.")}), &[]),
        tool("browser_handoff", Action, "Wait until the user returns control, for example after signing in.", json!({"reason": text("Why the user is needed.")}), &["reason"]),
        tool("browser_close", Action, "Close the agent's window, or end the clean browser.", json!({}), &[]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_sixteen_tools_with_the_spec_names() {
        let names: Vec<_> = all().iter().map(|t| t.name).collect();
        assert_eq!(names.len(), 16);
        for n in ["browser_open", "browser_back", "browser_snapshot", "browser_find", "browser_read", "browser_click", "browser_type", "browser_fill_form", "browser_select", "browser_press", "browser_wait_for", "browser_tabs", "browser_screenshot", "browser_console", "browser_handoff", "browser_close"] {
            assert!(names.contains(&n), "{n}");
        }
    }

    #[test]
    fn annotations_follow_the_kind() {
        let read_only = ["browser_snapshot", "browser_find", "browser_read", "browser_wait_for", "browser_screenshot", "browser_console"];
        for t in all() {
            let a = t.to_json()["annotations"].clone();
            if read_only.contains(&t.name) {
                assert_eq!(a, json!({"readOnlyHint": true}), "{}", t.name);
            } else {
                assert_eq!(a, json!({"destructiveHint": false, "openWorldHint": false}), "{}", t.name);
            }
        }
    }

    #[test]
    fn required_names_are_properties() {
        for t in all() {
            for r in t.required {
                assert!(t.properties.get(*r).is_some(), "{} {r}", t.name);
            }
        }
    }
}
