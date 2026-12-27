//! How a question to a person writes out text that comes from somewhere else (the agent, a file's
//! name, a messenger): the one way for every bridge, so that what is approved is what is read.
//! A field of a card is one line (`field`), text of several lines says on each that it belongs
//! together (`marked`), and what can not be seen is written out in both. The writing can be read
//! back: two texts that differ in a character do not get the same card.

use serde_json::Value;

/// Whether `c` can not be seen, or looks like a space and is none: it could move the cursor, turn the
/// reading direction, hide text or make two different texts look the same.
pub fn unseen(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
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
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{2800}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// Which characters of one line are written out besides those that can not be seen.
#[derive(Clone, Copy, PartialEq)]
enum Writes {
    /// Nothing more: markup of the text keeps its meaning.
    Unseen,
    /// Every mark that could open or close a code block.
    Fences,
    /// Fences, and the spaces that a messenger may leave out: the first, and one after another.
    FencesAndSpaces,
}

/// An accent that stands as a character of its own: it makes two texts look the same.
fn combining(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

/// Whether `c` is a letter that can pass for a Latin one: Cyrillic or Greek.
fn lookalike_script(c: char) -> bool {
    matches!(c, '\u{370}'..='\u{3ff}' | '\u{400}'..='\u{52f}' | '\u{1f00}'..='\u{1fff}') && c.is_alphabetic()
}

/// Whether a Cyrillic or Greek letter is drawn like a Latin one.
fn passes_for_latin(c: char) -> bool {
    "АВЕЁКМНОРСТУХЅІЇЈҮӀԀҺԚԜѴаекорсухёѕіїјүӏԁһԛԝѵΑΒΕΖΗΙΚΜΝΟΡΤΥΧαγικνορυχϲϳ".contains(c)
}

/// Where in `text` the Cyrillic and Greek letters stand that can be read as letters of another
/// alphabet. In a word (letters and their accents) these are all of them when the word also has
/// letters of a second alphabet, and when the word is made only of letters that pass for Latin ones
/// and stands in a piece (no space in it: a name, a path) that has Latin letters. A word with a letter
/// of its own is read as it is, and so is a piece in one alphabet.
fn mixed_script_letters(text: &str) -> Vec<usize> {
    let cyrillic = |c: char| lookalike_script(c) && matches!(c, '\u{400}'..='\u{52f}');
    let other = |c: char| c.is_alphabetic() && !lookalike_script(c) && !combining(c);
    let mut found = Vec::new();
    for piece in text.split(char::is_whitespace) {
        let start = piece.as_ptr() as usize - text.as_ptr() as usize;
        let latin = piece.chars().any(other);
        for word in piece.split(|c: char| !c.is_alphabetic() && !combining(c)) {
            let lookalikes = || word.chars().filter(|&c| lookalike_script(c));
            let two_scripts = word.chars().any(other) || (lookalikes().any(cyrillic) && lookalikes().any(|c| !cyrillic(c)));
            if two_scripts || (latin && lookalikes().all(passes_for_latin)) {
                let at = start + (word.as_ptr() as usize - piece.as_ptr() as usize);
                found.extend(word.char_indices().filter(|&(_, c)| lookalike_script(c)).map(|(i, _)| at + i));
            }
        }
    }
    found
}

/// One line, written out so that it can be read back: a backslash is two, so that an escape written
/// here never looks like the same characters in the text. A space at the end can not be seen.
/// An accent that stands as a character of its own is written out, and so is a letter of another
/// alphabet where it can be read as a Latin one (`mixed_script_letters`).
fn line(text: &str, writes: Writes) -> String {
    let seen = text.trim_end_matches(' ').len();
    let mixed = mixed_script_letters(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut after_space = true;
    while let Some(c) = rest.chars().next() {
        let at = text.len() - rest.len();
        let run = if matches!(c, '`' | '~') { rest.len() - rest.trim_start_matches(c).len() } else { 1 };
        let mut taken = c.len_utf8();
        match c {
            '\\' => out.push_str("\\\\"),
            '`' | '~' if run >= 3 && writes != Writes::Unseen => {
                (0..run).for_each(|_| out.extend(c.escape_unicode()));
                taken = run;
            }
            '`' | '~' => {
                out.push_str(&rest[..run]);
                taken = run;
            }
            ' ' if at >= seen || (after_space && writes == Writes::FencesAndSpaces) => out.extend(c.escape_unicode()),
            c if unseen(c) => out.extend(c.escape_default()),
            c if combining(c) || mixed.binary_search(&at).is_ok() => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
        after_space = c == ' ';
        rest = &rest[taken..];
    }
    out
}

/// Lines of text, each written out. A line break at the start or the end is written out too: there
/// it can not be seen.
fn lines(text: &str, writes: Writes) -> String {
    let inner = text.trim_matches('\n');
    let before = text.len() - text.trim_start_matches('\n').len();
    let after = if inner.is_empty() { 0 } else { text.len() - before - inner.len() };
    let lines: Vec<String> = inner.split('\n').map(|text| line(text, writes)).collect();
    format!("{}{}{}", "\\n".repeat(before), lines.join("\n"), "\\n".repeat(after))
}

/// `text` with every character written out that can not be seen; its lines and its markup stay.
pub fn visible(text: &str) -> String {
    let spaces = text.len() - text.trim_start_matches(' ').len();
    format!("{}{}", "\\u{20}".repeat(spaces), lines(&text[spaces..], Writes::Unseen))
}

/// The same, and every mark written out that could open or close a code block.
pub fn literal(text: &str) -> String {
    lines(text, Writes::Fences)
}

/// One field of a card: the same on one line, and every space of it can be counted.
pub fn field(text: &str) -> String {
    text.split('\n').map(|text| line(text, Writes::FencesAndSpaces)).collect::<Vec<_>>().join("\\n")
}

/// Text of several lines, each written out as in `literal`, with a mark that no field of a card
/// begins with.
pub fn marked(text: &str) -> String {
    quoted(&text.split('\n').map(|text| line(text, Writes::Fences)).collect::<Vec<_>>().join("\n"))
}

/// The same mark on lines that are written out already.
pub fn quoted(lines: &str) -> String {
    lines.split('\n').map(|line| format!("│ {line}")).collect::<Vec<_>>().join("\n")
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
        for plain in ["", "a b\nc\n\n  d  e", "naïve 日本語 ❤ 👍🏽 🇩🇪", "`a` ``b`` ~~c~~ **d** __e__"] {
            assert_eq!(literal(plain), plain);
        }
        for c in ['\t', '\r', '\u{1b}', '\u{7f}', '\u{85}', '\u{ad}', '\u{61c}', '\u{180e}', '\u{200b}', '\u{200d}', '\u{202e}', '\u{2028}', '\u{2066}', '\u{206f}', '\u{a0}', '\u{2003}', '\u{3000}', '\u{3164}', '\u{fe0f}', '\u{feff}', '\u{e0041}'] {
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

    /// Bug #4286: a name that mixes scripts, or has an accent as a character of its own, is not shown
    /// the same as the plain one.
    #[test]
    fn bug_4286_look_alike_letters_of_two_scripts_and_combining_accents_are_written_out() {
        for write in [visible, literal, field, marked] {
            assert_ne!(write("pay\u{430}ble.txt"), write("payable.txt"));
            assert!(write("pay\u{430}ble.txt").contains("\\u{430}"));
            assert_ne!(write("caf\u{65}\u{301}"), write("caf\u{e9}"));
            assert!(write("caf\u{65}\u{301}").contains("\\u{301}"));
            assert_ne!(write("\u{3b1}b"), write("ab"));
        }
        // A name is one piece between spaces: digits, `_` and `.` do not part a Cyrillic letter from the
        // Latin ones beside it, a word made only of letters that pass for Latin ones is such a letter,
        // Latin goes beyond U+024F, and Cyrillic and Greek pass for one another.
        for (made, plain) in [
            ("\u{430}.txt", "a.txt"),
            ("user_\u{430}.txt", "user_a.txt"),
            ("v2\u{430}.txt", "v2a.txt"),
            ("\u{440}\u{430}\u{443}.txt", "pay.txt"),
            ("\u{1e05}\u{430}d", "\u{1e05}ad"),
            ("\u{441}\u{3bf}\u{43c}", "\u{441}\u{43e}\u{43c}"),
        ] {
            for write in [visible, literal, field, marked] {
                assert_ne!(write(made), write(plain));
                assert!(write(made).contains("\\u{4") || write(made).contains("\\u{3"), "{}", write(made));
            }
        }
        // A word of one script, and plain accented letters, stay as they are.
        for plain in ["\u{43f}\u{440}\u{438}\u{43c}\u{435}\u{440}.txt", "\u{3b1}\u{3b2}\u{3b3}", "caf\u{e9} na\u{ef}ve", "a \u{430} b"] {
            assert_eq!(literal(plain), plain);
        }
    }
}
