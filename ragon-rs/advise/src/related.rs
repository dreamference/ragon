//! Whether a finding is about a file of the consult. A finding on any other file asks for unrelated work and is
//! dropped. Whole paths are compared, never a part of one: `src/a.rs` is not `src/a.rs.bak`.
use crate::schema::Answer;
use std::collections::HashSet;
use std::path::Path;

/// What the advisor was given.
pub(crate) struct Shown<'a> {
    /// Content excerpts remaining after rendering and clipping.
    pub excerpts: &'a [String],
    /// The packet's ledger; empty when it has none.
    pub ledger: &'a str,
    /// Paths selected by the full packet's diff reader before clipping.
    pub diff_files: Option<&'a HashSet<String>>,
    pub cwd: &'a Path,
}

/// Drops the findings on files that the advisor was not shown.
pub(crate) fn related(answer: &mut Answer, shown: &Shown) {
    if answer.findings.is_empty() {
        return;
    }
    let mut files = shown.diff_files.cloned().unwrap_or_default();
    let mut ledger_text = String::new();
    for line in shown.ledger.lines() {
        if let Some(entry) = line.strip_prefix("- ") {
            ledger_names(entry, &mut files);
        } else {
            push_line(&mut ledger_text, line, shown.cwd);
        }
    }
    let mut text = String::new();
    for line in shown.excerpts.iter().flat_map(|excerpt| excerpt.lines()) {
        // A displayed patch directive has one path field, which may contain spaces.
        let directive = ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "]
            .iter().find_map(|prefix| line.strip_prefix(*prefix));
        // A diff that a command printed names its files in its header lines.
        if line.starts_with("diff --git ") {
            diff_names(line, &mut files);
        } else if let Some(path) = line.strip_prefix("--- a/").or_else(|| line.strip_prefix("+++ b/")) {
            files.insert(path.trim_end_matches('\t').to_owned());
        }
        if let Some(path) = directive {
            files.insert(path.to_owned());
        } else if !line.strip_prefix("[... ").and_then(|rest| rest.strip_suffix(" characters cut ...]"))
            .is_some_and(|count| count.parse::<usize>().is_ok()) {
            push_line(&mut text, line, shown.cwd);
        }
    }
    let files: HashSet<_> = files.iter().map(|file| normalised(file, shown.cwd)).collect();
    answer.findings.retain(|finding| {
        let name = normalised(&finding.file, shown.cwd);
        finding.file.is_empty() || (!name.is_empty() && (files.contains(&name)
            || mentions(&text, &name, &files, shown.cwd)
            || (name.trim_end_matches('.').contains(['/', '.']) && mentions(&ledger_text, &name, &files, shown.cwd))))
    });
    if answer.findings.is_empty() {
        // The next step answered the dropped findings.
        answer.next_step.clear();
    }
}

/// Preserve prose boundaries while canonicalising path components in an excerpt.
fn push_line(text: &mut String, line: &str, cwd: &Path) {
    for chunk in line.split_inclusive(|ch| !in_a_path(ch)) {
        let token = chunk.trim_end_matches(|ch| !in_a_path(ch));
        if token.contains("/./") || token.contains("//") || token.contains("/../") {
            text.push_str(&normalised(token, cwd));
            text.push_str(&chunk[token.len()..]);
        } else {
            text.push_str(chunk);
        }
    }
    text.push('\n');
}

/// A path as git names it: from `cwd` when it is in there, without `.`, `..` and empty steps.
fn normalised(file: &str, cwd: &Path) -> String {
    let inside = Path::new(file).strip_prefix(cwd).ok().and_then(Path::to_str).unwrap_or(file);
    let mut steps: Vec<&str> = Vec::new();
    for step in inside.split('/') {
        match step {
            "" | "." => {}
            ".." if steps.last().is_some_and(|last| *last != "..") => {
                steps.pop();
            }
            step => steps.push(step),
        }
    }
    let root = if inside.starts_with('/') { "/" } else { "" };
    format!("{root}{}", steps.join("/"))
}

/// Whether `text` names the path itself: nothing before or after it makes it a part of a longer one.
fn mentions(text: &str, name: &str, files: &HashSet<String>, cwd: &Path) -> bool {
    let slash = std::path::MAIN_SEPARATOR;
    let before = ["./".to_string(), format!(".{slash}"), format!("{}{slash}", cwd.display())];
    // Names with a space in them: `file.txt` is not the end of `my file.txt`.
    let longer: Vec<&String> = files.iter().filter(|file| file.len() > name.len() && file.contains(name)).collect();
    text.match_indices(name).any(|(at, _)| {
        let (head, tail) = (&text[..at], &text[at + name.len()..]);
        let begins = starts_a_path(head) || before.iter().any(|prefix| head.strip_suffix(prefix.as_str()).is_some_and(starts_a_path));
        begins && ends_a_path(tail) && !longer.iter().any(|file| {
            file.match_indices(name).any(|(into, _)| at >= into && text.as_bytes()[at - into..].starts_with(file.as_bytes()))
        })
    })
}

fn in_a_path(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\' | '+' | '~')
}

/// Whether a path can begin after `head`. An output recorded as JSON has `\n` for the end of a line.
fn starts_a_path(head: &str) -> bool {
    let mut back = head.chars().rev();
    let (last, one_before) = (back.next(), back.next());
    match last {
        Some('+' | '-') => matches!(one_before, None | Some('\n')),
        Some('n' | 'r' | 't') => one_before == Some('\\'),
        last => !last.is_some_and(in_a_path),
    }
}

/// Whether a path can end before `tail`; a dot may end the sentence.
fn ends_a_path(tail: &str) -> bool {
    let rest = tail.trim_start_matches('.');
    let mut next = rest.chars();
    match next.next() {
        Some('\\') => matches!(next.next(), Some('n' | 'r' | 't' | '"')),
        next => !next.is_some_and(in_a_path),
    }
}

/// The release reader disables renames, so each tracked section names the same path twice.
pub(crate) fn section_names(header: &str, files: &mut HashSet<String>) {
    if let Some(label) = header.strip_prefix("New file ") {
        // Untracked and reverted entries use Rust's quoted display of the relative path.
        if let Some(name) = debug_path(label) {
            files.insert(name);
        }
    } else if let Some(pair) = header.strip_prefix("diff --git ") {
        let middle = pair.len() / 2;
        if let Some((old, new)) = pair.split_at_checked(middle)
            .and_then(|(old, rest)| rest.strip_prefix(' ').map(|new| (old, new))) {
            // Preserve the line's diff.noprefix and mnemonic-prefix settings, including in its hashes.
            let name = if old == new {
                Some(old)
            } else {
                old.trim_start_matches('"').split_once('/').and_then(|(_, path)| {
                    new.trim_start_matches('"').split_once('/').filter(|(_, other)| *other == path).map(|_| path)
                })
            };
            if let Some(name) = name {
                if old.starts_with('"') {
                    if let Some((decoded, len)) = unescaped(name.strip_prefix('"').unwrap_or(name)) {
                        files.insert(decoded);
                        files.insert(name.strip_prefix('"').unwrap_or(name)[..len].to_owned());
                    }
                } else {
                    files.insert(name.to_owned());
                }
            }
        }
    }
}

/// Decode the form emitted by Debug for a string, including escaped Unicode control characters.
fn debug_path(label: &str) -> Option<String> {
    let mut chars = label.strip_prefix('"')?.strip_suffix('"')?.chars();
    let mut path = String::new();
    while let Some(ch) = chars.next() {
        path.push(if ch == '\\' {
            match chars.next()? {
                'n' => '\n', 'r' => '\r', 't' => '\t', '0' => '\0',
                'u' => {
                    if chars.next()? != '{' { return None; }
                    let mut code = 0u32;
                    loop {
                        let digit = chars.next()?;
                        if digit == '}' { break; }
                        code = code.checked_mul(16)?.checked_add(digit.to_digit(16)?)?;
                    }
                    char::from_u32(code)?
                }
                escaped => escaped,
            }
        } else { ch });
    }
    Some(path)
}

/// The names in the line that begins a file's diff (`diff --git a/OLD b/NEW`, `diff --cc NAME`).
fn diff_names(line: &str, files: &mut HashSet<String>) {
    let Some(pair) = line.strip_prefix("diff --git ") else {
        files.extend(line.strip_prefix("diff --cc ").map(str::to_string));
        return;
    };
    let splits = || pair.match_indices(" b/").map(|(at, _)| (&pair[..at], &pair[at + 1..]));
    let bare = |path: &str| path.get(2..).unwrap_or_default().to_string();
    if pair.contains('"') {
        return files.extend(quoted_names(pair, " ").iter().map(|name| bare(name)));
    }
    // The two are the same but for a renamed file. Only then can a name that holds ` b/` be read in two ways.
    match splits().find(|(old, new)| old.get(1..) == new.get(1..)) {
        Some((_, new)) => files.extend([bare(new)]),
        None => {
            let mut candidates = splits();
            if let Some((old, new)) = candidates.next() {
                if candidates.next().is_none() { files.extend([bare(old), bare(new)]); }
            }
        }
    }
}

/// The names in an entry of the ledger: a path, or a line of `git status --porcelain` (`XY PATH`, `XY OLD -> NEW`).
fn ledger_names(entry: &str, files: &mut HashSet<String>) {
    files.insert(entry.to_string());
    let Some((state, path)) = entry.split_at_checked(3) else { return };
    if state.ends_with(' ') && state.chars().all(|c| " MADRCTU?!".contains(c)) {
        if path.contains('"') {
            return files.extend(quoted_names(path, " -> "));
        }
        let (old, new) = path.split_once(" -> ").unwrap_or((path, path));
        files.extend([old, new].map(str::to_string));
    }
}

/// The names in a line of git's in which one at least stands in quotes, as it does with a quote, a backslash or a
/// control character in it: each as it is, and as git spells it, for an advisor that copies it from the packet.
fn quoted_names(mut line: &str, between: &str) -> Vec<String> {
    let mut names = Vec::new();
    while !line.is_empty() {
        let rest = if let Some(quoted) = line.strip_prefix('"') {
            // The ledger is cut at its limit, also inside a name.
            let Some((name, length)) = unescaped(quoted) else { break };
            names.extend([name, quoted[..length].to_string()]);
            quoted.get(length + 1..).unwrap_or_default()
        } else {
            // A name without quotes holds none.
            let (name, rest) = line.split_at(line.find(&format!("{between}\"")).unwrap_or(line.len()));
            names.push(name.to_string());
            rest
        };
        line = rest.strip_prefix(between).unwrap_or_default();
    }
    names
}

/// The name that git wrote with C's escapes, up to the closing quote, and how long its spelling is. `None` without
/// that quote.
fn unescaped(text: &str) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let (mut name, mut at) = (Vec::new(), 0);
    while *bytes.get(at)? != b'"' {
        if bytes[at] != b'\\' {
            name.push(bytes[at]);
            at += 1;
            continue;
        }
        let octal = text.get(at + 1..at + 4).and_then(|digits| u8::from_str_radix(digits, 8).ok());
        name.push(octal.unwrap_or(match *bytes.get(at + 1)? {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            other => other,
        }));
        at += if octal.is_some() { 4 } else { 2 };
    }
    Some((String::from_utf8_lossy(&name).into_owned(), at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(from: fn(&str, &mut HashSet<String>), line: &str) -> Vec<String> {
        let mut files = HashSet::new();
        from(line, &mut files);
        let mut files: Vec<_> = files.into_iter().collect();
        files.sort();
        files
    }

    #[test]
    fn a_diff_line_names_its_files_whole() {
        assert_eq!(read(diff_names, "diff --git a/my file.rs b/my file.rs"), ["my file.rs"]);
        assert_eq!(read(diff_names, "diff --git a/x b/y b/x b/y"), ["x b/y"]);
        assert_eq!(read(diff_names, "diff --git a/old name.rs b/src/new.rs"), ["old name.rs", "src/new.rs"]);
        assert_eq!(read(diff_names, "diff --cc src/both.rs"), ["src/both.rs"]);
    }

    #[test]
    fn a_ledger_entry_names_its_files_whole() {
        assert_eq!(read(ledger_names, "src/a.rs"), ["src/a.rs"]);
        assert_eq!(read(ledger_names, " M src/a.rs"), [" M src/a.rs", "src/a.rs"]);
        assert_eq!(read(ledger_names, "R  old.rs -> src/new.rs"), ["R  old.rs -> src/new.rs", "old.rs", "src/new.rs"]);
    }

    #[test]
    fn a_name_that_git_escapes_is_read_as_it_is_and_as_it_is_spelled() {
        assert_eq!(read(diff_names, r#"diff --git "a/ta\tb.rs" "b/ta\tb.rs""#), ["ta\tb.rs", r"ta\tb.rs"]);
        assert_eq!(read(diff_names, r#"diff --git a/old one.rs "b/qu\"ote.rs""#), ["old one.rs", "qu\"ote.rs", r#"qu\"ote.rs"#]);
        assert_eq!(read(diff_names, r#"diff --git "a/back\\slash.rs" b/new.rs"#), [r"back\\slash.rs", r"back\slash.rs", "new.rs"]);
        let ledger = read(ledger_names, r#"R  "my old.rs" -> "src/new\nline\303\251\001.rs""#);
        for name in ["my old.rs", "src/new\nlineé\u{1}.rs"] {
            assert!(ledger.contains(&name.to_string()), "{ledger:?}");
        }
        assert_eq!(read(ledger_names, r#"?? "src/cut"#), [r#"?? "src/cut"#]);
        assert_eq!(read(ledger_names, r#"?? "src/cut\"#), [r#"?? "src/cut\"#]);
    }

    #[test]
    fn a_text_names_a_path_only_as_a_whole() {
        let files = HashSet::from(["my notes.txt".to_string()]);
        let named = |text: &str, name: &str| mentions(text, name, &files, Path::new("/repo"));
        for text in [
            "src/a.rs", "see src/a.rs.", "src/a.rs:12: error", "(`src/a.rs`)", "./src/a.rs", "at /repo/src/a.rs,",
            "@src/a.rs", "+src/a.rs", r#"ok\nsrc/a.rs\n"#, "修复src/a.rs的错误", "src/a.rs.bak and src/a.rs",
        ] {
            assert!(named(text, "src/a.rs"), "{text}");
        }
        for text in ["--- a/src/a.rs", "+++ b/src/a.rs\t", "src/a.rs.bak", "lib/src/a.rs", "/other/src/a.rs", "xsrc/a.rs", "src/a.rs/b", "src/a.rs-old", "../src/a.rs"] {
            assert!(!named(text, "src/a.rs"), "{text}");
        }
        assert!(!named("*** Update File: my notes.txt", "notes.txt"));
        assert!(named("my notes.txt and notes.txt", "notes.txt"));
    }

    #[test]
    fn a_path_is_compared_as_git_names_it() {
        for file in ["src/a.rs", "./src/a.rs", "/repo/src/a.rs", "src//b/../a.rs", "src/./a.rs"] {
            assert_eq!(normalised(file, Path::new("/repo")), "src/a.rs", "{file}");
        }
        assert_eq!(normalised("/other/src/a.rs", Path::new("/repo")), "/other/src/a.rs");
        assert_eq!(normalised("../a.rs", Path::new("/repo")), "../a.rs");
    }
}
