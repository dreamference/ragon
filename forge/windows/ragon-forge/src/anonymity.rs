//! The forge's anonymity check on a native node: the pattern files and the `pre-receive.d` hook in
//! every repository, written as the Linux nodes write them (dreamference/forge/forge_anonymity.py,
//! forge_repositories.py `install_hooks`). The hook text is the Linux one but for the folder it
//! reads; tests/fixtures/hook-*.sh are Python's renders and tests/test_forge_native.py keeps them
//! equal to it. On Windows git runs the hook through MinGit's busybox (`env.exe bash`, `awk.exe`).
//! Not ported: the GitHub mirror's trigger hook (no GitHub mirror on a native node yet).

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::settings::{Paths, ini_path, write_private};

pub const SCOPE_FULL: &str = "full";
pub const SCOPE_DENYLIST: &str = "denylist";
pub const SCOPE_OFF: &str = "off";
pub const HOOK_NAME: &str = "ragon-anonymity";
/// The node's denylist, a secret beside the forge's others (carried by backup sets).
pub const DENYLIST_SECRET: &str = "anonymity-denylist";
/// Per-repository scope, exempt paths and GitHub destination, as on Linux.
pub const CONFIG_NAME: &str = "repositories.json";
/// Repositories that are never mirrored out (forge_repositories.py NEVER_MIRRORED).
pub const NEVER_MIRRORED: [&str; 2] = ["archive-pre-rewrite", "memos"];
const ZERO: &str = "0000000000000000000000000000000000000000";
/// The checks that need no list (forge_anonymity.py `generic_patterns`), one per line.
const GENERIC: &str = include_str!("anonymity-generic.pcre");

/// The awk program that turns `git log -p` into one line per added line and per touched path.
pub const AWK_PROGRAM: &str = concat!(
    "BEGIN { n = split(exempt, names, \" \"); for (i = 1; i <= n; i++) skip_name[names[i]] = 1 }\n",
    "/^diff (--git|--cc) / { file = \"\"; skipping = 0; header = 1; next }\n",
    "header && /^@@/ { header = 0; next }\n",
    "header && /^\\+\\+\\+ / { path = substr($0, 5); if (path == \"/dev/null\") { file = \"\"; next }\n",
    "  sub(/^b\\//, \"\", path); file = path; skipping = (file in skip_name); if (!skipping) print file; next }\n",
    "!header && /^\\+/ { if (!skipping && file != \"\") print file \": \" substr($0, 2) }\n",
);

/// The exempt paths the hook can hand to awk unquoted; any other is scanned.
pub fn plain_paths(exempt: &[String]) -> Vec<String> {
    exempt
        .iter()
        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "_./-".contains(c)))
        .cloned()
        .collect()
}

/// The folder of the pattern files and the freeze flag, as the hook sees it.
pub fn hook_dir(paths: &Paths) -> PathBuf {
    paths.data().join("ragon")
}

/// The `pre-receive.d` script (forge_anonymity.py `hook_script`).
pub fn hook_script(scope: &str, exempt: &[String], check_roots: bool, directory: &str) -> String {
    let safe = plain_paths(exempt).join(" ");
    let mut lines: Vec<String> = [
        "#!/usr/bin/env bash",
        "# Written by `ragon-admin forge`; rewritten at every start, edits are lost.",
        "# The forge's anonymity check (specs/DREAMFERENCE_RAGON_FORGEJO.md §3.2).",
        "set -u",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    lines.push(format!("dir={directory}"));
    lines.extend(
        [
            "if [ -e \"$dir/frozen\" ]; then",
            "  echo \"The forge is frozen while its role moves to another node: push again in a few minutes.\"",
            "  exit 1",
            "fi",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    let done = |mut lines: Vec<String>| {
        lines.push("exit 0".into());
        lines.push(String::new());
        lines.join("\n")
    };
    if scope == SCOPE_OFF && !check_roots {
        return done(lines);
    }
    lines.push(format!("zero={ZERO}"));
    lines.extend(
        [
            "work=$(mktemp -d) || exit 1",
            "trap 'rm -rf \"$work\"' EXIT",
            ": > \"$work/added\"; : > \"$work/meta\"",
            "has_refs=$(git for-each-ref --count=1 --format=x refs/heads refs/tags)",
            "while read -r old new ref; do",
            "  [ \"$new\" = \"$zero\" ] && continue",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    if check_roots {
        lines.extend(
            [
                "  if [ -n \"$has_refs\" ] && [ -n \"$(git rev-list --max-parents=0 \"$new\" --not --all | head -n 1)\" ]; then",
                "    echo \"Refused by the forge: $ref brings a root commit this repository does not have,\"",
                "    echo \"an unrelated or pre-rewrite history. Rebase the work onto the forge's branches.\"",
                "    exit 1",
                "  fi",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }
    if scope != SCOPE_OFF {
        lines.extend(
            [
                "  if [ \"$(git cat-file -t \"$new\")\" = tag ]; then git cat-file -p \"$new\" >> \"$work/meta\"; fi",
                "  git log --format=\"commit %H%n%an <%ae>%n%cn <%ce>%n%B\" \"$new\" --not --all >> \"$work/meta\" || exit 1",
                "  git log -p --cc --no-color --no-ext-diff --no-renames --format= \"$new\" --not --all \\",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        lines.push(format!("    | awk -v exempt='{safe}' '{AWK_PROGRAM}' >> \"$work/added\" || exit 1"));
    }
    lines.push("done".into());
    if scope != SCOPE_OFF {
        let file = format!("\"$dir/anonymity-{scope}.pcre\"");
        lines.push("cd \"$work\" || exit 1".into());
        lines.push(format!("git grep --no-index -q -P -f {file} -- added meta"));
        lines.extend(
            [
                "status=$?",
                "if [ \"$status\" -eq 0 ]; then",
                "  echo \"Refused by the forge's anonymity check: the push adds an identifier (a denylist entry,\"",
                "  echo \"a real-looking address or a home path). Replace it with a placeholder and push again:\"",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        lines.push(format!("  git grep --no-index -n -P -f {file} -- added meta | cut -c1-160 | head -n 20"));
        lines.extend(
            [
                "  exit 1",
                "fi",
                "if [ \"$status\" -ne 1 ]; then echo \"The forge's anonymity check could not run; push refused.\"; exit 1; fi",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
    }
    done(lines)
}

/// The generic checks, as both PCRE and Python read them.
pub fn generic_patterns() -> Vec<String> {
    GENERIC.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// One case-insensitive whole-word pattern per denylist entry; an entry that does not compile is
/// taken literally (forge_anonymity.py `denylist_patterns`).
pub fn denylist_patterns(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut entry = line.trim().to_string();
        if entry.is_empty() || entry.starts_with('#') {
            continue;
        }
        if let Some(rest) = entry.strip_prefix("(?") {
            let flags: String = rest.chars().take_while(|c| "imsx".contains(*c)).collect();
            if !flags.is_empty() && rest[flags.len()..].starts_with(')') {
                entry = format!("(?{flags}:{})", &rest[flags.len() + 1..]);
            }
        }
        let body = if fancy_regex::Regex::new(&entry).is_ok() { entry } else { escape(&entry) };
        found.push(format!("(?i)(?<![A-Za-z0-9])(?:{body})(?![A-Za-z0-9])"));
    }
    found
}

/// Python's `re.escape`: every character but ASCII letters, digits and `_` that has a meaning.
fn escape(text: &str) -> String {
    const SPECIAL: &str = "()[]{}?*+-|^$\\.&~# \t\n\r\x0b\x0c";
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if SPECIAL.contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The patterns a scope checks.
pub fn patterns(scope: &str, denylist: Option<&str>) -> Vec<String> {
    if scope == SCOPE_OFF {
        return Vec::new();
    }
    let mut found = denylist_patterns(denylist.unwrap_or_default());
    if scope == SCOPE_FULL {
        found.extend(generic_patterns());
    }
    found
}

/// Writes each scope's pattern file; an empty list gets a pattern that never matches.
pub fn write_patterns(paths: &Paths) -> std::io::Result<()> {
    // An absent denylist is no denylist; one that is there but does not read is an error, never an
    // empty list (the hook would then let every push through).
    let denylist = match std::fs::read_to_string(paths.secrets().join(DENYLIST_SECRET)) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(std::io::Error::new(e.kind(), format!("the anonymity denylist does not read: {e}"))),
    };
    for scope in [SCOPE_FULL, SCOPE_DENYLIST] {
        let mut lines = patterns(scope, denylist.as_deref());
        if lines.is_empty() {
            lines.push("(?!)".into());
        }
        write_private(&hook_dir(paths).join(format!("anonymity-{scope}.pcre")), &(lines.join("\n") + "\n"))?;
    }
    Ok(())
}

/// One repository's hook settings (forge_repositories.py `settings` and `never_mirrored`).
#[derive(Clone, Debug, PartialEq)]
pub struct HookSettings {
    pub scope: String,
    pub exempt: Vec<String>,
    pub check_roots: bool,
}

/// The settings for a repository from the API's object and `repositories.json`.
pub fn settings_for(repository: &Value, config: &Value) -> HookSettings {
    let full_name = repository.get("full_name").and_then(Value::as_str).unwrap_or_default();
    let name = repository.get("name").and_then(Value::as_str).unwrap_or_default();
    let entry = config.get("repositories").and_then(|r| r.get(full_name));
    let default_scope = config.get("default_scope").and_then(Value::as_str).unwrap_or(SCOPE_OFF);
    let scope = entry.and_then(|e| e.get("scope")).and_then(Value::as_str).unwrap_or(default_scope);
    let scope = if [SCOPE_FULL, SCOPE_DENYLIST, SCOPE_OFF].contains(&scope) { scope } else { SCOPE_FULL };
    let exempt = entry
        .and_then(|e| e.get("exempt"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    // A missing visibility counts as private (fail closed).
    let private = repository.get("private").and_then(Value::as_bool) != Some(false) || NEVER_MIRRORED.contains(&name);
    if private {
        HookSettings { scope: SCOPE_OFF.into(), exempt, check_roots: false }
    } else {
        HookSettings { scope: scope.into(), exempt, check_roots: scope != SCOPE_OFF }
    }
}

/// Writes the hook into one bare repository.
pub fn install(repository: &Path, settings: &HookSettings, directory: &str) -> std::io::Result<()> {
    let hook = repository.join("hooks").join("pre-receive.d").join(HOOK_NAME);
    write_private(&hook, &hook_script(&settings.scope, &settings.exempt, settings.check_roots, directory))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes the pattern files and the hook into every listed repository; returns how many.
pub fn install_all(paths: &Paths, repositories: &[Value]) -> std::io::Result<usize> {
    write_patterns(paths)?;
    // As the denylist: absent is the defaults, present but unreadable or not JSON is an error.
    let config: Value = match std::fs::read_to_string(paths.secrets().join(CONFIG_NAME)) {
        Ok(text) => {
            serde_json::from_str(&text).map_err(|e| std::io::Error::other(format!("{CONFIG_NAME} is not JSON: {e}")))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(std::io::Error::new(e.kind(), format!("{CONFIG_NAME} does not read: {e}"))),
    };
    let directory = ini_path(&hook_dir(paths));
    let mut count = 0;
    for repository in repositories {
        let Some((owner, name)) = repository.get("full_name").and_then(Value::as_str).and_then(|f| f.split_once('/'))
        else {
            continue;
        };
        let folder = paths.repositories().join(owner.to_lowercase()).join(format!("{}.git", name.to_lowercase()));
        if !folder.is_dir() {
            continue;
        }
        install(&folder, &settings_for(repository, &config), &directory)?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_denylist_or_config_that_does_not_read_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::settings::Paths::at(dir.path());
        std::fs::create_dir_all(paths.secrets()).unwrap();
        super::write_patterns(&paths).unwrap();
        std::fs::write(paths.secrets().join(super::DENYLIST_SECRET), b"alice\n\xff\n").unwrap();
        assert!(super::write_patterns(&paths).is_err(), "a denylist that is not text is not an empty one");
        std::fs::write(paths.secrets().join(super::DENYLIST_SECRET), b"alice\n").unwrap();
        std::fs::write(paths.secrets().join(super::CONFIG_NAME), b"{not json").unwrap();
        assert!(super::install_all(&paths, &[]).is_err());
    }

    use super::*;
    use serde_json::json;

    const DIR: &str = "C:/ProgramData/Ragon/forge/data/ragon";

    fn exempt() -> Vec<String> {
        vec!["tests/test_anonymity.py".into(), "with space.txt".into()]
    }

    #[test]
    fn the_hooks_are_pythons_renders() {
        assert_eq!(hook_script(SCOPE_FULL, &exempt(), true, DIR), include_str!("../tests/fixtures/hook-full.sh"));
        assert_eq!(
            hook_script(SCOPE_DENYLIST, &exempt(), false, DIR),
            include_str!("../tests/fixtures/hook-denylist.sh")
        );
        assert_eq!(hook_script(SCOPE_OFF, &[], false, DIR), include_str!("../tests/fixtures/hook-off.sh"));
        assert_eq!(hook_script(SCOPE_OFF, &[], true, DIR), include_str!("../tests/fixtures/hook-off-roots.sh"));
    }

    #[test]
    fn denylist_entries_are_whole_words_and_bad_regexes_are_literal() {
        let found = denylist_patterns("# comment\n\nalice\n(?i)Bob\nfoo(bar\n");
        assert_eq!(
            found,
            [
                "(?i)(?<![A-Za-z0-9])(?:alice)(?![A-Za-z0-9])",
                "(?i)(?<![A-Za-z0-9])(?:(?i:Bob))(?![A-Za-z0-9])",
                "(?i)(?<![A-Za-z0-9])(?:foo\\(bar)(?![A-Za-z0-9])",
            ]
        );
        assert!(patterns(SCOPE_OFF, Some("alice")).is_empty());
        assert_eq!(patterns(SCOPE_DENYLIST, Some("alice")).len(), 1);
        assert_eq!(patterns(SCOPE_FULL, Some("alice")).len(), 1 + generic_patterns().len());
    }

    #[test]
    fn private_and_never_mirrored_repositories_get_no_check() {
        let config = json!({"default_scope": "full", "repositories": {"o/pub": {"exempt": ["a.txt"]}}});
        let public = settings_for(&json!({"full_name": "o/pub", "name": "pub", "private": false}), &config);
        assert_eq!(public, HookSettings { scope: "full".into(), exempt: vec!["a.txt".into()], check_roots: true });
        let private = settings_for(&json!({"full_name": "o/p", "name": "p"}), &config);
        assert_eq!((private.scope.as_str(), private.check_roots), (SCOPE_OFF, false));
        let memos = settings_for(&json!({"full_name": "o/memos", "name": "memos", "private": false}), &config);
        assert_eq!(memos.scope, SCOPE_OFF);
        let default_off = settings_for(&json!({"full_name": "o/x", "name": "x", "private": false}), &Value::Null);
        assert_eq!((default_off.scope.as_str(), default_off.check_roots), (SCOPE_OFF, false));
    }

    #[test]
    fn install_all_writes_patterns_and_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        std::fs::create_dir_all(paths.repositories().join("o").join("pub.git")).unwrap();
        std::fs::create_dir_all(paths.secrets()).unwrap();
        std::fs::write(paths.secrets().join(DENYLIST_SECRET), "alice\n").unwrap();
        let repos = vec![
            json!({"full_name": "O/Pub", "name": "Pub", "private": false}),
            json!({"full_name": "o/gone", "name": "gone", "private": false}),
        ];
        assert_eq!(install_all(&paths, &repos).unwrap(), 1);
        let hook = paths.repositories().join("o/pub.git/hooks/pre-receive.d").join(HOOK_NAME);
        assert!(std::fs::read_to_string(hook).unwrap().starts_with("#!/usr/bin/env bash\n"));
        let denylist = std::fs::read_to_string(hook_dir(&paths).join("anonymity-denylist.pcre")).unwrap();
        assert!(denylist.contains("(?:alice)"));
    }
}
