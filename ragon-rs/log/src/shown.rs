//! How a question to a person writes out text that comes from somewhere else (the agent, a file's
//! name, a messenger): the one way for every bridge, so that what is approved is what is read.
//! A field of a card is one line (`field`), text of several lines says on each that it belongs
//! together (`marked`), and what can not be seen is written out in both.

use serde_json::Value;

/// Whether `c` can not be seen and could move the cursor, turn the reading direction or hide text.
/// The selectors U+FE00 to U+FE0F are left out: they only choose how the emoji before them looks.
pub fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// `text` with every character written out that can not be seen; its lines and tabs stay.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c != '\n' && c != '\t' && unseen(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// The same, and every mark written out that could open or close a code block.
pub fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let run = if matches!(c, '`' | '~') { rest.len() - rest.trim_start_matches(c).len() } else { c.len_utf8() };
        if matches!(c, '`' | '~') && run >= 3 {
            (0..run).for_each(|_| out.extend(c.escape_unicode()));
        } else {
            out.push_str(&visible(&rest[..run]));
        }
        rest = &rest[run..];
    }
    out
}

/// One field of a card: `literal`, on one line.
pub fn field(text: &str) -> String {
    literal(text).replace('\n', "\\n").replace('\t', "\\t")
}

/// Text of several lines, `literal`, with a mark on each that no field of a card begins with.
pub fn marked(text: &str) -> String {
    literal(text).split('\n').map(|line| format!("│ {line}")).collect::<Vec<_>>().join("\n")
}

/// One file of a change that waits for approval, as the app-server names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    word: &'static str,
    pub path: String,
    pub moved_to: Option<String>,
}

impl FileChange {
    /// The files of a `changes` list (`FileUpdateChange`). None when one of them can not be read, or
    /// there is none: a part of a list is not what would be approved.
    pub fn list(changes: &Value) -> Option<Vec<FileChange>> {
        let named = |value: &Value| value.as_str().filter(|path| !path.is_empty()).map(str::to_string);
        let read = |change: &Value| {
            let kind = &change["kind"];
            let moved = kind.get("move_path").or_else(|| kind.get("movePath")).filter(|to| !to.is_null());
            let word = match (kind["type"].as_str()?, moved) {
                ("add", None) => "add",
                ("delete", None) => "delete",
                ("update", None) => "change",
                ("update", Some(_)) => "move",
                _ => return None,
            };
            let moved_to = match moved {
                Some(to) => Some(named(to)?),
                None => None,
            };
            Some(FileChange { word, path: named(&change["path"])?, moved_to })
        };
        changes.as_array()?.iter().map(read).collect::<Option<Vec<_>>>().filter(|files| !files.is_empty())
    }

    /// Every path it touches.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.path.as_str()).chain(self.moved_to.as_deref())
    }

    /// The lines of a card: what happens to the file, its path as `place` names it, and where it goes.
    pub fn lines(&self, place: impl Fn(&str) -> String) -> String {
        let mut lines = format!("{}: {}", self.word, field(&place(&self.path)));
        if let Some(to) = &self.moved_to {
            lines.push_str(&format!("\n  to: {}", field(&place(to))));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_list_of_files_is_read_whole_or_not_at_all() {
        let change = |kind: Value| json!({ "path": "/w/a", "kind": kind, "diff": "" });
        let read = |kind: Value| FileChange::list(&json!([change(json!({ "type": "add" })), change(kind)]));
        let shown = |kind: Value| read(kind).unwrap()[1].lines(str::to_uppercase);
        assert_eq!(shown(json!({ "type": "add" })), "add: /W/A");
        assert_eq!(shown(json!({ "type": "delete" })), "delete: /W/A");
        assert_eq!(shown(json!({ "type": "update", "move_path": null })), "change: /W/A");
        assert_eq!(shown(json!({ "type": "update", "move_path": "/w/b\n" })), "move: /W/A\n  to: /W/B\\n");
        for bad in [json!(null), json!("add"), json!({ "type": "link" }), json!({ "type": "update", "move_path": 7 }), json!({ "type": "update", "move_path": "" }), json!({ "type": "add", "move_path": "/w/b" })] {
            assert_eq!(read(bad.clone()), None, "{bad}");
        }
        for bad in [json!(null), json!([]), json!([{ "kind": { "type": "add" } }]), json!([{ "path": "", "kind": { "type": "add" } }])] {
            assert_eq!(FileChange::list(&bad), None, "{bad}");
        }
    }

    #[test]
    fn what_can_not_be_seen_is_written_out_and_the_rest_stays() {
        for plain in ["", "a b\tc\nd", "naïve 日本語 ❤️ 👍🏽 🇩🇪", "`a` ``b`` ~~c~~ **d** __e__"] {
            assert_eq!(literal(plain), plain);
        }
        for c in ['\r', '\u{1b}', '\u{7f}', '\u{85}', '\u{ad}', '\u{61c}', '\u{180e}', '\u{200b}', '\u{200d}', '\u{202e}', '\u{2028}', '\u{2066}', '\u{206f}', '\u{3164}', '\u{feff}', '\u{e0041}'] {
            let shown = field(&format!("a{c}b"));
            assert!(shown.starts_with("a\\") && shown.ends_with('b') && !shown.contains(c), "{shown:?}");
            assert_eq!(visible(&format!("a{c}b")), shown);
        }
    }

    #[test]
    fn a_field_is_one_line_and_opens_no_block() {
        assert_eq!(field("a\r\nStatus: x\n```\n~~~~"), "a\\r\\nStatus: x\\n\\u{60}\\u{60}\\u{60}\\n\\u{7e}\\u{7e}\\u{7e}\\u{7e}");
        assert_eq!(field("a\tb"), "a\\tb");
    }

    /// The names that were shown alike: the escape of a character, and the same letters as text.
    #[test]
    fn bug_3729_two_different_texts_are_never_written_the_same() {
        let texts = [
            "a\tb", "a\\tb", "a\\\\tb", "a\nb", "a\\nb", "a\\\nb", "a\u{202e}b", "a\\u{202e}b", "a```b", "a\\u{60}\\u{60}\\u{60}b", "a``b",
            "ab", "ab ", "ab  ", "ab\\u{20}", " ab", "ab\n", "ab\n\n", "ab\\n", "\nab", "\\nab", "a b", "a  b", "a\u{a0}b", "a\u{3000}b", "a\\b", "a\\\\b",
            "❤", "❤\u{fe0f}", "", " ", "\n", "\n\n", "\\n", "\\", "\\\\", "C:\\new\\table",
        ];
        type Writer = fn(&str) -> String;
        let writers: [(&str, Writer); 4] = [("visible", visible), ("literal", literal), ("field", field), ("marked", marked)];
        for (name, write) in writers {
            for (n, one) in texts.iter().enumerate() {
                for other in &texts[n + 1..] {
                    // What a person can tell apart: not a space or a line break at the end.
                    let seen = |text: &str| write(text).trim_end().to_string();
                    assert_ne!(seen(one), seen(other), "{name}: {one:?} and {other:?}");
                }
            }
        }
        assert_eq!(field("C:\\new\\table"), "C:\\\\new\\\\table");
    }

    #[test]
    fn every_line_of_a_longer_text_is_marked() {
        assert_eq!(marked("a\n\n```\nStatus: x\u{2028}"), "│ a\n│ \n│ \\u{60}\\u{60}\\u{60}\n│ Status: x\\u{2028}");
    }
}
