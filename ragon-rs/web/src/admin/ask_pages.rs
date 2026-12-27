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
//! 4. the page context and facts (`ask::page_context`), and the reference excerpt ranked for the words
//!    with the picked page first among equals, within `PICKED_EXCERPT_MAX`;
//! 5. the session's history window and the words, as before.
//!
//! The pages are English; the reply's language follows the administrator's words (`core.md`). Each
//! page starts with a header: `version: <n>`, then `kind: <core|answer|clarify|propose>`, or
//! `actions: <ids>` and `page: <admin page>` for a family. The body is the rules (at most
//! `RULE_WORDS_MAX` words), then worked examples of two lines each (`Q: ...`, `A: {...}`): six on the
//! answer and clarify pages (owner answer Q3c); a propose reply reads its family's examples. The tests
//! below hold every proposable catalogue action to exactly one family page and run every example reply
//! through the product's `ask::checked()`: an example proposal must come out as a proposal and an
//! example button as a button.

use std::sync::OnceLock;

use serde_json::Value;

use super::ask::Question;
use super::ask::Reference;
use super::ask::Reply;
use super::ask::checked_object;
use super::ask::model_object;
use super::ask::page_context;
use super::ask::pending_parameters_into;
use super::ask::with_history;
use crate::policy::AdminCatalogue;

/// The bound of the narrowed reference excerpt on a picked reply (the unpicked prompt keeps `EXCERPT_MAX`).
pub const PICKED_EXCERPT_MAX: usize = 4 * 1024;
/// A page's rules (its body without the worked examples) stay within about 400 words (owner answer Q2a).
pub const RULE_WORDS_MAX: usize = 400;
/// A whole page, rules and examples, stays within this many bytes (about 1000 tokens).
pub const PAGE_MAX: usize = 4 * 1024;
/// Worked examples on the answer and clarify pages (owner answer Q3c); family pages hold at least
/// `FAMILY_EXAMPLES_MIN` until each family's own job brings them to six.
pub const KIND_EXAMPLES: usize = 6;
pub const FAMILY_EXAMPLES_MIN: usize = 2;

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
    /// The page's `version:`, raised with every change of its words; the logs name the pages a reply read
    /// by name and version (`label`).
    pub version: u32,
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
    let mut page = Page { name, version: 0, kind: "", actions: Vec::new(), home: "", body: "" };
    let mut rest = text;
    while let Some((line, after)) = rest.split_once('\n') {
        match line.split_once(':') {
            Some(("version", value)) => page.version = value.trim().parse().map_err(|_| format!("{name}: version {value:?}"))?,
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
    if page.version == 0 {
        return Err(format!("{name}: no `version:`"));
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
    let words = rules(page.body).split_whitespace().count();
    if words > RULE_WORDS_MAX {
        return Err(format!("{name}: {words} words of rules, over {RULE_WORDS_MAX}"));
    }
    let lines: Vec<&str> = page.body.lines().collect();
    for (at, line) in lines.iter().enumerate() {
        if line.starts_with("Q: ") && !lines.get(at + 1).is_some_and(|next| next.starts_with("A: ")) {
            return Err(format!("{name}: an example is two lines, Q: then A: ({line})"));
        }
        if let Some(line) = line.strip_prefix("A: ") {
            if at == 0 || !lines[at - 1].starts_with("Q: ") {
                return Err(format!("{name}: an example reply follows its Q: line ({line})"));
            }
            let reply: Value = serde_json::from_str(line).map_err(|err| format!("{name}: example reply {err}: {line}"))?;
            if !reply.get("answer").is_some_and(Value::is_string) {
                return Err(format!("{name}: example reply without an answer: {line}"));
            }
        }
    }
    Ok(page)
}

/// A page's rules: its body without the worked examples.
fn rules(body: &str) -> String {
    body.lines().filter(|line| !line.starts_with("Q: ") && !line.starts_with("A: ") && line.trim() != "Examples:").collect::<Vec<_>>().join("\n")
}

/// A page's worked examples, as (words, reply) pairs.
pub fn examples(page: &Page) -> Vec<(&'static str, &'static str)> {
    let lines: Vec<&'static str> = page.body.lines().collect();
    lines.windows(2).filter_map(|pair| Some((pair[0].strip_prefix("Q: ")?, pair[1].strip_prefix("A: ")?))).collect()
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

/// The Admin page whose controls rank first for an action: the page that registers the action's own
/// control, else its family's page, else the current page.
fn home_of<'a>(reference: &'a Reference, question: &'a Question, action: Option<&'a str>) -> &'a str {
    action.and_then(|action| reference.action_page(action).or_else(|| family(action).map(|family| family.home))).unwrap_or(question.page.as_str())
}

/// The pages a picked reply reads, by name and version, for the logs: "core@1 propose@1 groups@1".
pub fn label(pick: Pick<'_>) -> String {
    let (kind, action) = match pick {
        Pick::Answer { action, .. } => ("answer", action),
        Pick::Clarify { action } => ("clarify", action),
        Pick::Propose { action } => ("propose", Some(action)),
    };
    let mut read: Vec<&Page> = ["core", kind].iter().filter_map(|kind| pages().iter().find(|page| page.kind == *kind)).collect();
    read.extend(action.and_then(family));
    read.iter().map(|page| format!("{}@{}", page.name, page.version)).collect::<Vec<_>>().join(" ")
}

/// The model's reply held to code's pick, read once by the product's own parser (`ask::model_object`: the
/// object inside surrounding text or after a think block, a cut object repaired), so what is held here is
/// exactly what `checked` reads: only a propose pick may propose, and only its own action (owner ruling 1:
/// code decides the kind and the action, the model does not widen them).
pub fn kept_to(pick: Pick<'_>, raw: &str) -> Value {
    let mut reply = model_object(raw);
    let picked = |propose: &Value| matches!(pick, Pick::Propose { action } if propose.get("action").and_then(Value::as_str) == Some(action));
    if let Some(object) = reply.as_object_mut() {
        if object.get("propose").is_some_and(|propose| !propose.is_null() && !picked(propose)) {
            object.insert("propose".to_string(), Value::Null);
        }
    }
    reply
}

/// `ask::checked`'s sentence for a reply that is left with nothing to show.
const NOT_ANSWERED: &str = "I could not answer that from this node's Admin reference.";

/// `ask::checked` for a picked reply: held to the pick (`kept_to`), checked, then its final proposal held
/// to the pick again, so a held review offered again (`checked`'s reissue of the same words) under an
/// answer or clarify pick, or of another action than the picked one, reaches no review card either
/// (x2-secrev-1473).
pub fn checked(reference: &Reference, catalogue: &AdminCatalogue, question: &Question, pick: Pick<'_>, raw: &str) -> Reply {
    let mut reply = checked_object(reference, catalogue, question, kept_to(pick, raw));
    if reply.proposal.as_ref().is_some_and(|proposed| !matches!(pick, Pick::Propose { action } if proposed.action == action)) {
        reply.proposal = None;
        reply.reissued_from = None;
        if reply.body["summary"].as_str().is_some_and(str::is_empty) {
            reply.body["summary"] = Value::from(NOT_ANSWERED);
        }
    }
    reply
}

/// The system message for a reply whose kind and subject code has picked.
pub fn system(reference: &Reference, question: &Question, pick: Pick<'_>) -> String {
    let mut out = String::from(kind_page("core"));
    let (kind, action, page) = match pick {
        Pick::Answer { page, action } => ("answer", action, page.unwrap_or_else(|| home_of(reference, question, action))),
        Pick::Clarify { action } => ("clarify", action, home_of(reference, question, action)),
        Pick::Propose { action } => ("propose", Some(action), home_of(reference, question, Some(action))),
    };
    out.push_str("\n\n");
    out.push_str(kind_page(kind));
    if let Some(action) = action {
        if let Some(line) = reference.action_line(action) {
            out.push_str("\n\nTHE ACTION:\n- ");
            out.push_str(line);
            if reference.needs_network(action) {
                out.push_str("\n- It needs the network: when FACTS show the node air-gapped, still propose it and say the air gap blocks its downloads until it is switched off.");
            }
        }
        if let Some(family) = family(action) {
            out.push_str("\n\n");
            // Only a propose reply reads the family's worked examples: they propose, and an answer or a
            // question must not copy a proposal.
            if kind == "propose" {
                out.push_str(family.body);
            } else {
                out.push_str(rules(family.body).trim_end());
            }
        }
    }
    out.push_str("\n\n");
    out.push_str(&page_context(question));
    out.push_str("REFERENCE:\n");
    // Ranked as the unpicked prompt ranks it (the words' best entries, the picked page's first among
    // equals), only bounded tighter: in registration order a page's field controls fell past the bound.
    let max = out.len() + PICKED_EXCERPT_MAX;
    reference.excerpt_into(&mut out, &question.words, Some(page), question.control.as_deref(), max);
    pending_parameters_into(&mut out, question);
    out
}

/// The prompt of a picked reply: the picked pages instead of the whole rulebook, then the history window.
pub fn messages(reference: &Reference, question: &Question, history: &[(String, String)], pick: Pick<'_>) -> Vec<Value> {
    with_history(system(reference, question, pick), &question.words, history)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::admin::ask::FleetNode;
    use crate::admin::ask::Row;
    use crate::admin::ask::checked;
    use crate::admin::ask::resolve_go;

    fn question(page: &str, words: &str) -> Question {
        let fleet = vec![FleetNode { id: "node-1".into(), name: "Primary".into(), primary: true }, FleetNode { id: "node-2".into(), name: String::new(), primary: false }];
        Question { node: "node-1".into(), page: page.into(), control: None, row: None, words: words.into(), fleet, facts: Vec::new(), groups: Vec::new(), groups_read_at: Some("2026-12-19T21:00:00Z".into()), pending: None }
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

    /// The question an example's `Q:` line describes: "[page accounts; TARGET node-2; row group \"qa\"] words".
    fn example_question(line: &str, home: &str) -> Question {
        let (scene, words) = line.strip_prefix('[').and_then(|rest| rest.split_once("] ")).unwrap_or(("", line));
        let mut asked = question(home, words);
        // Unnamed nodes: "the primary" in the words names no node by its name.
        asked.fleet[0].name.clear();
        asked.fleet.push(FleetNode { id: "node-3".into(), name: String::new(), primary: false });
        asked.fleet.push(FleetNode { id: "node-4".into(), name: String::new(), primary: false });
        for part in scene.split("; ") {
            if let Some(page) = part.strip_prefix("page ") {
                asked.page = page.split_whitespace().next().unwrap_or(home).to_string();
            } else if let Some(node) = part.strip_prefix("TARGET ") {
                asked.node = node.trim().to_string();
            } else if let Some(row) = part.strip_prefix("row ") {
                if let Some((kind, id)) = row.split_once(' ') {
                    asked.row = Some(Row { kind: kind.to_string(), id: id.trim_matches('"').to_string() });
                }
            }
            asked.groups.extend(part.split('"').skip(1).step_by(2).map(str::to_string));
        }
        asked
    }

    /// Every example reply, read by the product's `checked()` as the model's reply: an example proposal is a
    /// proposal of its own family's action (no input missing, none page-only), and an example button
    /// resolves to a registered control or page.
    #[test]
    fn every_example_reply_passes_the_product_check() {
        let reference = Reference::installed();
        let catalogue = crate::policy::Policy::parse(crate::policy::POLICY_JSON).unwrap().admin_actions;
        let mut failed = Vec::new();
        for page in pages() {
            let home = if page.home.is_empty() { "dashboard" } else { page.home };
            for (words, raw) in examples(page) {
                let mut asked = example_question(words, home);
                let reply: Value = serde_json::from_str(raw).unwrap();
                if let Some(group) = reply.pointer("/propose/inputs/group").and_then(Value::as_str) {
                    asked.groups.push(group.to_string());
                }
                let out = checked(reference, &catalogue, &asked, raw);
                if let Some(propose) = reply.get("propose").filter(|propose| !propose.is_null()) {
                    let action = propose["action"].as_str().unwrap();
                    assert!(page.actions.contains(&action), "{}: example proposes {action}", page.name);
                    if out.proposal.as_ref().map(|proposed| proposed.action.as_str()) != Some(action) {
                        failed.push(format!("{}: {raw} came out as {}", page.name, out.body));
                    }
                }
                // The button as the product resolves it (whether a plain question keeps it is `checked()`'s
                // rule, not the page's).
                let go = reply.get("go").and_then(Value::as_str).unwrap_or_default();
                let go_page = reply.get("goPage").and_then(Value::as_str).unwrap_or_default();
                if !go.is_empty() || !go_page.is_empty() {
                    if resolve_go(reference, &asked, go, go_page).is_none() {
                        failed.push(format!("{}: {raw} names no control or page", page.name));
                    }
                }
            }
        }
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    #[test]
    fn every_page_has_a_version_short_rules_and_its_examples() {
        for page in pages() {
            assert!(page.version >= 1, "{}", page.name);
            let want = if matches!(page.kind, "answer" | "clarify") { KIND_EXAMPLES } else if page.kind.is_empty() { FAMILY_EXAMPLES_MIN } else { 0 };
            assert!(examples(page).len() >= want, "{}: {} examples, want {want}", page.name, examples(page).len());
            assert!(rules(page.body).split_whitespace().count() <= RULE_WORDS_MAX, "{}", page.name);
        }
        assert!(parse("x", "version: 1\nkind: answer\n\nRule.\nA: {\"answer\": \"\"}\n").is_err(), "a reply without its question");
        assert!(parse("x", "kind: answer\n\nRule.\n").is_err(), "no version");
    }

    /// rel11-ask-row-26: "Which folder do my backups get written to?" lands on the pick field, not the read-only fact.
    #[test]
    fn the_backups_page_points_where_backups_go_at_the_destination_field() {
        let page = pages().iter().find(|page| page.name == "backups").unwrap();
        assert!(page.body.contains("backup.destination.destination"));
        let shown = examples(page).into_iter().find(|(question, _)| question.contains("Which folder do my backups get written to")).expect("the example");
        let reply: serde_json::Value = serde_json::from_str(shown.1).unwrap();
        assert_eq!(reply["go"], "backup.destination.destination");
        assert_eq!(reply["goPage"], "backups");
    }

    /// rel11-ask-row-02: "Why is node-2 unreachable since this morning?" is answered from that node's own state and problems facts, cited.
    #[test]
    fn the_answer_page_explains_an_offline_node_from_its_cited_facts() {
        let page = pages().iter().find(|page| page.name == "answer").unwrap();
        assert!(page.body.contains("name only FLEET nodes"));
        assert!(page.body.contains("fact.dashboard.state") && page.body.contains("fact.dashboard.problems"), "the rule names both facts");
        assert!(page.body.len() <= PAGE_MAX, "the page loads inside the cap");
        let shown = examples(page).into_iter().find(|(question, _)| question.contains("Why is node-2 unreachable since this morning")).expect("the example");
        let reply: serde_json::Value = serde_json::from_str(shown.1).unwrap();
        let cite: Vec<&str> = reply["cite"].as_array().unwrap().iter().filter_map(|id| id.as_str()).collect();
        assert_eq!(cite, ["fact.dashboard.state@node-2", "fact.dashboard.problems@node-2"]);
        assert_eq!(reply["go"], "", "an explanation opens nothing");
        assert_eq!(reply["goNode"], serde_json::Value::Null, "no node is opened");
    }

    #[test]
    fn the_label_names_each_page_read_with_its_version() {
        let label = label(Pick::Propose { action: "node.group.remove" });
        let version = |name: &str| pages().iter().find(|page| page.name == name).unwrap().version;
        assert_eq!(label, format!("core@{} propose@{} groups@{}", version("core"), version("propose"), version("groups")));
        assert_eq!(super::label(Pick::Answer { page: None, action: None }), format!("core@{} answer@{}", version("core"), version("answer")));
    }

    #[test]
    fn only_a_propose_pick_keeps_a_proposal_and_only_its_own_action() {
        let raw = r#"{"answer": "I prepared it.", "propose": {"action": "node.group.remove", "node": "node-1", "inputs": {"group": "qa"}}, "ask": ""}"#;
        let answer = kept_to(Pick::Answer { page: None, action: Some("node.group.remove") }, raw);
        assert!(answer["propose"].is_null() && answer["answer"] == "I prepared it.");
        assert!(kept_to(Pick::Clarify { action: None }, raw)["propose"].is_null());
        assert_eq!(kept_to(Pick::Propose { action: "node.group.remove" }, raw)["propose"]["inputs"]["group"], "qa");
        assert!(kept_to(Pick::Propose { action: "node.group.add" }, raw)["propose"].is_null(), "another action than the picked one");
        assert_eq!(kept_to(Pick::Answer { page: None, action: None }, "not json"), serde_json::json!({ "answer": "not json" }));
    }

    /// x2-secrev-1473 Medium: every shape `checked` reads as a proposal (the object inside text, after a think
    /// block, cut short and repaired) is held to the pick, and so is a held review offered again.
    #[test]
    fn a_picked_reply_is_held_to_its_pick_through_the_whole_check() {
        use crate::admin::ask::Review;
        let reference = Reference::installed();
        let catalogue = crate::policy::Policy::parse(crate::policy::POLICY_JSON).unwrap().admin_actions;
        let mut asked = question("accounts", "Remove the group qa.");
        asked.groups.push("qa".into());
        let remove = r#"{"answer": "I can propose removing the group qa.", "propose": {"action": "node.group.remove", "node": "node-1", "inputs": {"group": "qa"}}}"#;
        let shapes = [remove.to_string(), format!("Sure: {remove} Done."), format!("<think>The group qa.</think>{remove}"), format!("{}, \"ask\": \"Wh", &remove[..remove.len() - 1])];
        for raw in &shapes {
            let proposed = |pick| super::checked(reference, &catalogue, &asked, pick, raw).proposal.map(|proposed| proposed.action);
            assert_eq!(proposed(Pick::Propose { action: "node.group.remove" }), Some("node.group.remove".to_string()), "{raw}");
            assert_eq!(proposed(Pick::Answer { page: None, action: Some("node.group.remove") }), None, "{raw}");
            assert_eq!(proposed(Pick::Clarify { action: Some("node.group.remove") }), None, "{raw}");
            assert_eq!(proposed(Pick::Propose { action: "forge.on" }), None, "{raw}");
        }
        // The same words while their review is held: `checked` offers the held review again; a pick that is
        // not a propose of that action offers nothing.
        asked.pending = Some(Review { id: "r1".into(), expires_at: u64::MAX, user_id: "u1".into(), node: "node-1".into(), action: "node.group.remove".into(), inputs: serde_json::json!({ "group": "qa" }), words: asked.words.clone(), context: crate::admin::ask::ReviewContext::of(&asked) });
        let held = r#"{"answer": ""}"#;
        assert!(crate::admin::ask::checked(reference, &catalogue, &asked, held).proposal.is_some(), "the unpicked check offers the held review again");
        assert!(super::checked(reference, &catalogue, &asked, Pick::Propose { action: "node.group.remove" }, held).proposal.is_some());
        for pick in [Pick::Answer { page: None, action: None }, Pick::Clarify { action: None }, Pick::Propose { action: "forge.on" }] {
            let out = super::checked(reference, &catalogue, &asked, pick, held);
            assert!(out.proposal.is_none(), "{pick:?}");
            assert!(!out.body["summary"].as_str().unwrap().is_empty(), "{pick:?}: something is said");
        }
    }

    #[test]
    fn an_action_ranks_the_page_of_its_own_control_and_warns_of_the_network() {
        let reference = Reference::installed();
        let about = system(reference, &question("dashboard", "Where is signing key rotation?"), Pick::Answer { page: None, action: Some("node.signing-key.rotate") });
        assert!(about.contains("control node.signing-key.rotate on page accounts"), "{about}");
        let (example, _) = examples(family("node.signing-key.rotate").unwrap())[0];
        assert!(!about.contains(example), "an answer reads the family's rules, not its proposing examples");
        let build = system(reference, &question("developer", "Rebuild the agent."), Pick::Propose { action: "codex.build" });
        assert!(build.contains("It needs the network") && build.contains("\nQ: "), "{build}");
        let restart = system(reference, &question("services", "Restart the services."), Pick::Propose { action: "services.restart" });
        assert!(!restart.contains("It needs the network"));
    }

    #[test]
    fn a_picked_prompt_reads_only_its_pages_and_is_shorter() {
        let reference = Reference::installed();
        let asked = question("accounts", "Send an invitation for a regular user that lasts two days.");
        let whole: String = super::super::ask::messages(reference, &asked, &[]).iter().map(|message| message["content"].as_str().unwrap()).collect();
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
