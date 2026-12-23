//! Ragon's own desk skills (`doc`, `spreadsheet`, `slides`, `pdf`; specs/DREAMFERENCE_RAGON_DESK_WORK.md §3).
//!
//! They are compiled in and written to `$CODEX_HOME/builtin-skills/<name>` at every start; the
//! launcher then links them as `$CODEX_HOME/skills/from-ragon/<name>`, after every other linked
//! source and before Codex's bundled skills, so a skill of the same name that the user installed
//! (or that another agent's folder holds) shadows Ragon's.

use std::io;
use std::path::Path;
use std::path::PathBuf;

/// The folder under `$CODEX_HOME` the skills are written to. Codex does not scan it.
pub const FOLDER: &str = "builtin-skills";

/// Every file, as `(skill, path inside it, contents)`.
const FILES: &[(&str, &str, &str)] = &[
    ("doc", "SKILL.md", include_str!("../builtin/doc/SKILL.md")),
    ("doc", "agents/openai.yaml", include_str!("../builtin/doc/agents/openai.yaml")),
    ("spreadsheet", "SKILL.md", include_str!("../builtin/spreadsheet/SKILL.md")),
    ("spreadsheet", "agents/openai.yaml", include_str!("../builtin/spreadsheet/agents/openai.yaml")),
    ("slides", "SKILL.md", include_str!("../builtin/slides/SKILL.md")),
    ("slides", "agents/openai.yaml", include_str!("../builtin/slides/agents/openai.yaml")),
    ("pdf", "SKILL.md", include_str!("../builtin/pdf/SKILL.md")),
    ("pdf", "agents/openai.yaml", include_str!("../builtin/pdf/agents/openai.yaml")),
];

/// Where the built-in skills are written.
pub fn folder(codex_home: &Path) -> PathBuf {
    codex_home.join(FOLDER)
}

/// The names of the built-in skills.
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = FILES.iter().map(|(name, _, _)| *name).collect();
    names.dedup();
    names
}

/// Writes the skills where they are not already exactly right. A file somebody changed is put back.
pub fn materialise(codex_home: &Path) -> io::Result<()> {
    let root = folder(codex_home);
    for (name, relative, contents) in FILES {
        let path = root.join(name).join(relative);
        if std::fs::read_to_string(&path).is_ok_and(|existing| existing == *contents) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::write_atomically(&path, contents.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::MAX_DESCRIPTION_CHARS;
    use crate::frontmatter;
    use crate::testing::scratch;

    #[test]
    fn the_four_skills_are_written_and_readable() {
        let home = scratch("builtin-write");
        materialise(&home).unwrap();
        assert_eq!(names(), vec!["doc", "spreadsheet", "slides", "pdf"]);
        for name in names() {
            let text = std::fs::read_to_string(folder(&home).join(name).join("SKILL.md")).unwrap();
            let parsed = frontmatter::parse(&text).unwrap();
            assert_eq!(parsed.name.as_deref(), Some(name));
            assert!(parsed.description.starts_with("Use when"), "{name}");
            assert!(parsed.description.chars().count() <= MAX_DESCRIPTION_CHARS, "{name}");
            assert!(text.contains("ragon desk check") && text.contains("view_image"), "{name}");
            let yaml = std::fs::read_to_string(folder(&home).join(name).join("agents/openai.yaml")).unwrap();
            for key in ["display_name:", "short_description:", "default_prompt:"] {
                assert!(yaml.contains(key), "{name}: {key}");
            }
        }
    }

    #[test]
    fn a_changed_file_is_put_back() {
        let home = scratch("builtin-restore");
        materialise(&home).unwrap();
        let file = folder(&home).join("doc/SKILL.md");
        std::fs::write(&file, "tampered").unwrap();
        materialise(&home).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().starts_with("---\nname: doc"));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_already_right_is_not_rewritten_and_a_missing_one_is_restored() {
        use std::os::unix::fs::MetadataExt;
        let home = scratch("builtin-idempotent");
        materialise(&home).unwrap();
        let kept = folder(&home).join("pdf/SKILL.md");
        let inode = std::fs::metadata(&kept).unwrap().ino();
        let yaml = folder(&home).join("slides/agents/openai.yaml");
        std::fs::remove_file(&yaml).unwrap();
        std::fs::write(folder(&home).join("slides/notes.txt"), "mine").unwrap();
        materialise(&home).unwrap();
        assert_eq!(std::fs::metadata(&kept).unwrap().ino(), inode);
        assert!(yaml.is_file());
        // A file ragon did not write is left where it is.
        assert_eq!(std::fs::read_to_string(folder(&home).join("slides/notes.txt")).unwrap(), "mine");
    }

    #[test]
    fn materialise_reports_an_error_when_the_folder_cannot_be_made() {
        let home = scratch("builtin-blocked");
        std::fs::write(folder(&home), "a file where the folder should be").unwrap();
        assert!(materialise(&home).is_err());
    }

    #[test]
    fn names_lists_each_skill_once() {
        let names = names();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "{names:?}");
    }
}
