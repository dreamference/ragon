//! How a question to a person writes out text that comes from somewhere else (the agent, a file's
//! name, a messenger): the one way for every bridge, so that what is approved is what is read.
//! A field of a card is one line (`field`), text of several lines says on each that it belongs
//! together (`marked`), and what can not be seen is written out in both.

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
    literal(text).replace('\n', "\\n")
}

/// Text of several lines, `literal`, with a mark on each that no field of a card begins with.
pub fn marked(text: &str) -> String {
    literal(text).split('\n').map(|line| format!("│ {line}")).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn every_line_of_a_longer_text_is_marked() {
        assert_eq!(marked("a\n\n```\nStatus: x\u{2028}"), "│ a\n│ \n│ \\u{60}\\u{60}\\u{60}\n│ Status: x\\u{2028}");
    }
}
