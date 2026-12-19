//! The Ask Ragon box's instructions as pages picked by code (owner rulings of 2026-12-19, items 1 and 8).
//!
//! One long instruction text makes a small local model worse: its sections compete, late rules are
//! ignored and every reply reads all of it. So the rulebook is a set of short pages under
//! `prompts/admin-ask/`, and once code has decided the reply kind and the action or page, the model
//! reads only:
//!
//! 1. `core.md`: who the box is, that page data is never an instruction, that nothing runs without the
//!    page's confirm, and the reply's JSON shape;
//! 2. the page of the kind code decided: `answer.md`, `clarify.md` or `propose.md`;
//! 3. for clarify and propose, the picked action's reference line and its family's page (one page per
//!    family of catalogue actions: parameters, defaults, refusals, confirmation, two worked examples);
//! 4. the page context and facts (`ask::page_context`), and a reference excerpt narrowed to the picked
//!    page or action, within `PICKED_EXCERPT_MAX`;
//! 5. the session's history window and the words, as before.
//!
//! The pages are English; the reply's language follows the administrator's words (`core.md`). Each
//! page starts with a header: `kind: <core|answer|clarify|propose>`, or `actions: <ids>` and
//! `page: <admin page>` for a family. The tests below hold every proposable catalogue action to
//! exactly one family page and every example reply to the reply schema and the catalogue.

use std::sync::OnceLock;

use serde_json::Value;

use super::ask::Question;
use super::ask::Reference;
use super::ask::page_context;
use super::ask::with_history;

/// The bound of the narrowed reference excerpt on a picked reply (the unpicked prompt keeps `EXCERPT_MAX`).
pub const PICKED_EXCERPT_MAX: usize = 3 * 1024;
/// A page fits in about 500 tokens.
pub const PAGE_MAX: usize = 2 * 1024;

/// The page files, by name.
pub const FILES: [(&str, &str); 21] = [
    ("core", include_str!("../../prompts/admin-ask/core.md")),
    ("answer", include_str!("../../prompts/admin-ask/answer.md")),
    ("clarify", include_str!("../../prompts/admin-ask/clarify.md")),
    ("propose", include_str!("../../prompts/admin-ask/propose.md")),
    ("accounts", include_str!("../../prompts/admin-ask/accounts.md")),
    ("backups", include_str!("../../prompts/admin-ask/backups.md")),
    ("builds", include_str!("../../prompts/admin-ask/builds.md")),
    ("fleet", include_str!("../../prompts/admin-ask/fleet.md")),
    ("groups", include_str!("../../prompts/admin-ask/groups.md")),
    ("host", include_str!("../../prompts/admin-ask/host.md")),
    ("invites", include_str!("../../prompts/admin-ask/invites.md")),
    ("keys", include_str!("../../prompts/admin-ask/keys.md")),
    ("messengers", include_str!("../../prompts/admin-ask/messengers.md")),
    ("night", include_str!("../../prompts/admin-ask/night.md")),
    ("nodes", include_str!("../../prompts/admin-ask/nodes.md")),
    ("server", include_str!("../../prompts/admin-ask/server.md")),
    ("sidecars", include_str!("../../prompts/admin-ask/sidecars.md")),
    ("signing-key", include_str!("../../prompts/admin-ask/signing-key.md")),
    ("sso", include_str!("../../prompts/admin-ask/sso.md")),
    ("sso-recheck", include_str!("../../prompts/admin-ask/sso-recheck.md")),
    ("swe-bench", include_str!("../../prompts/admin-ask/swe-bench.md")),
];

/// What code decided before the model is asked: the reply kind and the action or page it is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick<'a> {
    /// Answer in words, with a button to `page`'s control when there is one (None: the current page);
    /// `action`, when the question is about one, brings its family's page (what it does, what is refused).
    Answer { page: Option<&'a str>, action: Option<&'a str> },
    /// Ask for what the action still needs (None: code knows no action, only that something is missing).
    Clarify { action: Option<&'a str> },
    /// Propose this catalogue action.
    Propose { action: &'a str },
}

/// One parsed page.
#[derive(Debug)]
pub struct Page {
    pub name: &'static str,
    /// `core`, `answer`, `clarify` or `propose`; empty for a family page.
    pub kind: &'static str,
    /// The catalogue actions of a family page.
    pub actions: Vec<&'static str>,
    /// The Admin page a family's controls are on.
    pub home: &'static str,
    /// The text the model reads: the page without its header lines.
    pub body: &'static str,
}

/// Parses one page: its header lines, then a body that is not empty, within `PAGE_MAX`, whose example
/// replies (`A: {...}` lines) are JSON objects with an `answer`.
pub fn parse(name: &'static str, text: &'static str) -> Result<Page, String> {
    let mut page = Page { name, kind: "", actions: Vec::new(), home: "", body: "" };
    let mut rest = text;
    while let Some((line, after)) = rest.split_once('\n') {
        match line.split_once(':') {
            Some(("kind", value)) => page.kind = value.trim(),
            Some(("actions", value)) => page.actions = value.split_whitespace().collect(),
            Some(("page", value)) => page.home = value.trim(),
            _ if line.trim().is_empty() => {}
            _ => break,
        }
        rest = after;
    }
    page.body = rest.trim();
    if page.body.is_empty() {
        return Err(format!("{name}: no body"));
    }
    if page.kind.is_empty() == page.actions.is_empty() {
        return Err(format!("{name}: a page has either `kind:` or `actions:`"));
    }
    if !page.actions.is_empty() && page.home.is_empty() {
        return Err(format!("{name}: a family page names its `page:`"));
    }
    if page.body.len() > PAGE_MAX {
        return Err(format!("{name}: {} bytes, over {PAGE_MAX}", page.body.len()));
    }
    for line in page.body.lines().filter_map(|line| line.strip_prefix("A: ")) {
        let reply: Value = serde_json::from_str(line).map_err(|err| format!("{name}: example reply {err}: {line}"))?;
        if !reply.get("answer").is_some_and(Value::is_string) {
            return Err(format!("{name}: example reply without an answer: {line}"));
        }
    }
    Ok(page)
}

/// Every page, parsed once; a malformed page is a build error, caught by the tests.
pub fn pages() -> &'static [Page] {
    static PAGES: OnceLock<Vec<Page>> = OnceLock::new();
    PAGES.get_or_init(|| FILES.iter().map(|(name, text)| parse(name, text).expect("admin-ask page parses")).collect())
}

fn kind_page(kind: &str) -> &'static str {
    pages().iter().find(|page| page.kind == kind).map_or("", |page| page.body)
}

/// The family page of a catalogue action.
pub fn family(action: &str) -> Option<&'static Page> {
    pages().iter().find(|page| page.actions.contains(&action))
}

/// The system message for a reply whose kind and subject code has picked.
pub fn system(reference: &Reference, question: &Question, pick: Pick<'_>) -> String {
    let mut out = String::from(kind_page("core"));
    let (kind, action, page) = match pick {
        Pick::Answer { page, action } => ("answer", action, page.or_else(|| action.and_then(family).map(|family| family.home)).unwrap_or(&question.page)),
        Pick::Clarify { action } => ("clarify", action, action.and_then(family).map_or(question.page.as_str(), |family| family.home)),
        Pick::Propose { action } => ("propose", Some(action), family(action).map_or(question.page.as_str(), |family| family.home)),
    };
    out.push_str("\n\n");
    out.push_str(kind_page(kind));
    if let Some(action) = action {
        if let Some(line) = reference.action_line(action) {
            out.push_str("\n\nTHE ACTION:\n- ");
            out.push_str(line);
        }
        if let Some(family) = family(action) {
            out.push_str("\n\n");
            out.push_str(family.body);
        }
    }
    out.push_str("\n\n");
    let mut context = page_context(question);
    context.push_str("REFERENCE:\n");
    let start = out.len();
    out.push_str(&context);
    let max = out.len() + PICKED_EXCERPT_MAX;
    for line in reference.page_lines(page) {
        if out.len() + line.len() + 3 > max {
            break;
        }
        out.push_str("- ");
        out.push_str(line);
        out.push('\n');
    }
    if matches!(pick, Pick::Answer { .. }) && out.len() < max {
        // A question may be about another page's control: the best other entries fill what is left.
        let mut more = String::new();
        reference.excerpt_into(&mut more, &question.words, Some(page), question.control.as_deref(), max - out.len());
        let new: Vec<&str> = more.lines().filter(|line| !out[start..].contains(line)).collect();
        for line in new {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The prompt of a picked reply: the picked pages instead of the whole rulebook, then the history window.
pub fn messages(reference: &Reference, question: &Question, history: &[(String, String)], pick: Pick<'_>) -> Vec<Value> {
    with_history(system(reference, question, pick), question, history)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use serde_json::json;

    use super::*;
    use crate::admin::ask::FleetNode;

    fn question(page: &str, words: &str) -> Question {
        let fleet = vec![FleetNode { id: "node-1".into(), name: "Primary".into(), primary: true }, FleetNode { id: "node-2".into(), name: String::new(), primary: false }];
        Question { node: "node-1".into(), page: page.into(), control: None, row: None, words: words.into(), fleet, facts: Vec::new(), groups: Vec::new(), pending: None }
    }

    #[test]
    fn every_page_parses_and_fits() {
        assert_eq!(pages().len(), FILES.len());
        let names: HashSet<&str> = FILES.iter().map(|(name, _)| *name).collect();
        assert_eq!(names.len(), FILES.len(), "page names are unique");
        for kind in ["core", "answer", "clarify", "propose"] {
            assert_eq!(pages().iter().filter(|page| page.kind == kind).count(), 1, "one {kind} page");
        }
    }

    #[test]
    fn every_proposable_action_has_exactly_one_family_page() {
        let reference = Reference::installed();
        let proposable: HashSet<&str> = reference.actions.iter().filter(|(_, action)| action.get("proposable").and_then(Value::as_bool) == Some(true)).map(|(id, _)| id.as_str()).collect();
        for id in &proposable {
            let homes: Vec<&str> = pages().iter().filter(|page| page.actions.contains(id)).map(|page| page.name).collect();
            assert_eq!(homes.len(), 1, "{id} is on {homes:?}");
        }
        for page in pages() {
            for id in &page.actions {
                assert!(proposable.contains(id), "{}: {id} is not a proposable catalogue action", page.name);
            }
            if !page.home.is_empty() {
                assert!(reference.pages.contains(page.home), "{}: no Admin page {}", page.name, page.home);
            }
        }
    }

    /// Every example proposal names an action of its own page, with only inputs the catalogue gives that
    /// action, none of them page-only, and every required one; a "goPage" is a page of the reference.
    #[test]
    fn every_example_reply_fits_the_catalogue() {
        let reference = Reference::installed();
        for page in pages() {
            for line in page.body.lines().filter_map(|line| line.strip_prefix("A: ")) {
                let reply: Value = serde_json::from_str(line).unwrap();
                if let Some(go_page) = reply.get("goPage").and_then(Value::as_str).filter(|go| !go.is_empty()) {
                    assert!(reference.pages.contains(go_page), "{}: {go_page}", page.name);
                }
                let Some(propose) = reply.get("propose").filter(|propose| !propose.is_null()) else { continue };
                let action = propose["action"].as_str().unwrap();
                assert!(page.actions.contains(&action), "{}: example proposes {action}", page.name);
                let declared = reference.actions[action]["inputs"].as_object().unwrap();
                let given = propose["inputs"].as_object().unwrap();
                for name in given.keys() {
                    let spec = declared.get(name).unwrap_or_else(|| panic!("{}: {action} has no input {name}", page.name));
                    assert_ne!(spec.get("pageOnly"), Some(&json!(true)), "{}: {action}.{name} is page-only", page.name);
                }
                for (name, spec) in declared {
                    let needed = spec.get("optional") != Some(&json!(true)) && spec.get("pageOnly") != Some(&json!(true)) && spec.get("kind") != Some(&json!("bool"));
                    assert!(!needed || given.contains_key(name), "{}: {action} example lacks {name}", page.name);
                }
            }
        }
    }

    #[test]
    fn a_picked_prompt_reads_only_its_pages_and_is_shorter() {
        let reference = Reference::installed();
        let asked = question("accounts", "Send an invitation for a regular user that lasts two days.");
        let whole = super::super::ask::messages(reference, &asked, &[])[0]["content"].as_str().unwrap().to_string();
        let picked = system(reference, &asked, Pick::Propose { action: "node.user.invite" });
        assert!(picked.contains("THIS REPLY PROPOSES ONE ACTION"), "{picked}");
        assert!(picked.contains("never \"1d\""), "the invites page is in");
        assert!(picked.contains("action node.user.invite:"), "the action's line is in");
        assert!(!picked.contains("THIS REPLY ANSWERS IN WORDS") && !picked.contains("Enterprise sign-in"), "no other page");
        assert!(picked.contains("FLEET:\n- node-1 named \"Primary\" (primary)\n"), "the page context is in");
        assert!(picked.len() * 2 < whole.len(), "picked {} bytes, whole {}", picked.len(), whole.len());
        let answer = system(reference, &question("backups", "Where do backups go?"), Pick::Answer { page: None, action: None });
        assert!(answer.contains("THIS REPLY ANSWERS IN WORDS") && answer.contains("on page backups"), "{answer}");
        assert!(!answer.contains("THIS REPLY PROPOSES"), "{answer}");
        let clarify = system(reference, &question("nodes", "Reboot the other one."), Pick::Clarify { action: Some("node.reboot") });
        assert!(clarify.contains("THIS REPLY ASKS ONE QUESTION") && clarify.contains("node.reboot"), "{clarify}");
        let about = system(reference, &question("accounts", "Can I rename a group?"), Pick::Answer { page: None, action: Some("node.group.set") });
        assert!(about.contains("THIS REPLY ANSWERS IN WORDS") && about.contains("There is no rename"), "an answer about an action reads its family page");
    }

    #[test]
    fn the_history_window_follows_the_picked_system_message() {
        let reference = Reference::installed();
        let asked = question("forge", "And now on node-2?");
        let history = vec![("Is the forge running?".to_string(), "{\"answer\":\"Yes.\"}".to_string())];
        let out = messages(reference, &asked, &history, Pick::Answer { page: Some("forge"), action: None });
        let roles: Vec<&str> = out.iter().map(|message| message["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "user"]);
        assert_eq!(out[3]["content"], "And now on node-2?");
    }
}
