//! The command line of a Windows service, and the paths in it. Only text is read here, so the rules are
//! tested on every system.

/// The words of a command line as a Rust or C program receives them, or `None` when a quote stays open.
pub(crate) fn words(line: &str) -> Option<Vec<String>> {
    let mut rest = line.trim_start_matches([' ', '\t']).chars().peekable();
    let mut words = Vec::new();
    let mut first = true;
    while rest.peek().is_some() {
        let (mut word, mut quoted, mut slashes) = (String::new(), false, 0);
        while let Some(found) = rest.next() {
            match found {
                ' ' | '\t' if !quoted => break,
                // In the name of the program a backslash is only a backslash.
                '\\' if !first => slashes += 1,
                '"' => {
                    word.extend(std::iter::repeat_n('\\', slashes / 2));
                    if slashes % 2 == 1 || (!first && quoted && rest.peek() == Some(&'"')) {
                        if slashes % 2 == 0 {
                            rest.next();
                        }
                        word.push('"');
                    } else {
                        quoted = !quoted;
                    }
                    slashes = 0;
                }
                other => {
                    word.extend(std::iter::repeat_n('\\', slashes));
                    slashes = 0;
                    word.push(other);
                }
            }
        }
        if quoted {
            return None;
        }
        word.extend(std::iter::repeat_n('\\', slashes));
        words.push(word);
        first = false;
        while rest.next_if(|next| matches!(next, ' ' | '\t')).is_some() {}
    }
    Some(words)
}

/// What follows `old` in `path`, for a path in `old` or `old` itself. Case, the kind of slash and the
/// prefix `\\?\` make no difference to Windows.
pub(crate) fn below<'a>(old: &str, path: &'a str) -> Option<&'a str> {
    let rest = after(plain(old), plain(path))?;
    let inside = rest.trim_start_matches(SLASHES);
    let whole = rest.is_empty() || inside.len() < rest.len();
    let up = inside.split(SLASHES).any(|part| part == "..");
    (whole && !up).then_some(inside)
}

/// Whether a text names the path `old`, or one in it.
pub(crate) fn names(old: &str, text: &str) -> bool {
    let old = plain(old);
    text.char_indices().any(|(start, _)| {
        after(old, &text[start..]).is_some_and(|rest| {
            let next = rest.chars().next();
            next.is_none_or(|next| !next.is_alphanumeric() && !matches!(next, '-' | '_' | '.'))
        })
    })
}

const SLASHES: [char; 2] = ['\\', '/'];

fn plain(path: &str) -> &str {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    path.trim_end_matches(SLASHES)
}

fn after<'a>(old: &str, text: &'a str) -> Option<&'a str> {
    let slash = |letter| if letter == '/' { '\\' } else { letter };
    let mut rest = text.chars();
    for wanted in old.chars() {
        let (wanted, found) = (slash(wanted), slash(rest.next()?));
        if wanted != found && !wanted.to_uppercase().eq(found.to_uppercase()) {
            return None;
        }
    }
    Some(rest.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CURRENT: &str = r"C:\Program Files\Ragon\current";

    #[test]
    fn a_command_line_is_split_as_the_program_splits_it() {
        let split = |line: &str| words(line).unwrap();
        assert_eq!(
            split(
                r#""C:\Program Files\Ragon\current\bin\ragon.exe" server  run --state-dir "C:\a b\\" "" -- x\y"#
            ),
            [
                r"C:\Program Files\Ragon\current\bin\ragon.exe",
                "server",
                "run",
                "--state-dir",
                r"C:\a b\",
                "",
                "--",
                r"x\y"
            ]
        );
        assert_eq!(
            split(r#"C:\a\b.exe a\"b "a""b" c\\\"d "#),
            [r"C:\a\b.exe", "a\"b", "a\"b", "c\\\"d"]
        );
        // Without quotes the name ends at its first space.
        assert_eq!(
            split(r"C:\Program Files\x.exe run"),
            [r"C:\Program", r"Files\x.exe", "run"]
        );
        assert_eq!(words(r#""C:\open"#), None);
        assert_eq!(split("  "), [""; 0]);
    }

    #[test]
    fn a_path_is_found_in_every_spelling_that_windows_accepts() {
        for (path, rest) in [
            (CURRENT, Some("")),
            (
                r"C:\Program Files\Ragon\current\bin\ragon.exe",
                Some(r"bin\ragon.exe"),
            ),
            (
                r"c:\PROGRAM FILES\ragon\Current\bin\Ragon.exe",
                Some(r"bin\Ragon.exe"),
            ),
            (
                "C:/Program Files/Ragon/current/bin/ragon.exe",
                Some("bin/ragon.exe"),
            ),
            (r"\\?\C:\Program Files\Ragon\current\bin", Some("bin")),
            (r"C:\Program Files\Ragon\current-2\bin", None),
            (r"C:\Program Files\Ragon\current\..\previous", None),
            (r"C:\Program Files\Ragon", None),
        ] {
            assert_eq!(below(CURRENT, path), rest, "{path}");
        }
        assert_eq!(below(r"\\?\C:\Büro\", r"C:\BÜRO\x"), Some("x"));
    }

    #[test]
    fn a_path_inside_a_text_is_found() {
        assert!(names(
            CURRENT,
            r#"cmd /c ""c:\program files\ragon\CURRENT\bin\ragon.exe" run""#
        ));
        assert!(names(CURRENT, r"--bin=C:/Program Files/Ragon/current"));
        assert!(!names(
            CURRENT,
            r"C:\Program Files\Ragon\current.old\x C:\Program Files\Ragon"
        ));
    }
}
