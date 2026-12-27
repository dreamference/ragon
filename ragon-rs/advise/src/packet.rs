//! What the advisor is sent (ruling 62: the summary, the patch and the test output), in the spec's
//! fixed order so a second consult can reuse the first one's prefix: system prompt; every user
//! message verbatim; the session's items in order, long outputs clipped to start and end; the ledger;
//! the diff, capped; the question.
use crate::rollout::Item;

pub const SYSTEM_PROMPT: &str = "You advise a coding model that is working on a user's task. You see what the user asked, what the coder did, its test output and its diff. Reply with ONE JSON object and nothing else: {\"verdict\": \"accept\" | \"revise\" | \"unsure\", \"findings\": [{\"file\": \"path\", \"line\": 1, \"text\": \"...\"}], \"next_step\": \"one concrete step\"}. At most 700 tokens. Speak only about the user's task and the files in the diff; never ask for unrelated work. Your findings are checked by the coder, who may reject them.";

pub const SHORT_SYSTEM_PROMPT: &str = "Advise a coding model on the current task using the recent steps and question below. Reply with one JSON object: {\"verdict\": \"accept\" | \"revise\" | \"unsure\", \"findings\": [{\"file\": \"path\", \"line\": 1, \"text\": \"...\"}], \"next_step\": \"one concrete step\"}. At most 700 tokens.";
pub const SHORT_RETRY: &str = "\n\nReply with the JSON object only.";
/// UTF-8 bytes conservatively bound content tokens for the advisor's byte-level tokenizer.
/// Both messages and the possible retry instruction share this budget.
pub const SHORT_CAP_BYTES: usize = 4096;

pub const QUESTION_STUCK: &str = "What is blocking progress? Name the most likely cause and one next step.";
pub const QUESTION_VERDICT: &str = "Is this turn's work done correctly? Answer accept, revise (with findings, file and line) or unsure.";

/// 48,000 tokens at four characters each (a starting value, row AD0 sets it).
pub const DEFAULT_CAP_CHARS: usize = 192_000;
pub const DIFF_CAP_CHARS: usize = 40_000;

pub struct Inputs<'a> {
    pub items: &'a [Item],
    pub ledger: &'a str,
    /// Diff already clipped to the collection budget.
    pub diff: &'a str,
    pub question: &'a str,
    pub cap_chars: usize,
}

pub(crate) fn cut_marker(chars: usize) -> String {
    format!("\n[... {chars} characters cut ...]\n")
}

pub fn clip(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head = text.char_indices().nth(half).map_or(text.len(), |(i, _)| i);
    let tail = if half == 0 { text.len() } else { text.char_indices().nth_back(half - 1).unwrap().0 };
    format!("{}{}{}", &text[..head], cut_marker(count - 2 * half), &text[tail..])
}

fn render(item: &Item, clip_to: usize) -> String {
    match item {
        Item::User(_) => String::new(),
        Item::Assistant(text) => format!("assistant: {}", clip(text, clip_to.max(400))),
        Item::Patch { text, .. } => format!("patch:\n{}", clip(text, clip_to)),
        Item::Command { command, output, .. } => {
            let out = output.as_deref().map(|o| clip(o, clip_to)).unwrap_or_default();
            format!("$ {}\n{out}", clip(command, 600))
        }
    }
}

fn assemble(users: &str, items: &[String], ledger: &str, diff: &str, question: &str) -> String {
    format!(
        "## User messages\n{users}\n\n## Session\n{}\n\n## Ledger\n{ledger}\n\n## Diff (cap {DIFF_CAP_CHARS} characters)\n{diff}\n\n## Question\n{question}\n",
        items.join("\n\n")
    )
}

/// The packet: over the cap, the oldest tool outputs are cut from the middle first, then the oldest
/// items dropped. Skip the consult if the mandatory sections alone exceed the packet budget.
pub fn build(input: &Inputs) -> Option<String> {
    use std::fmt::Write as _;

    let mut users = String::new();
    let mut number = 0;
    for item in input.items {
        if let Item::User(text) = item {
            if number != 0 {
                users.push('\n');
            }
            number += 1;
            write!(users, "[{number}] {text}").unwrap();
            if users.len() > input.cap_chars.saturating_mul(4) {
                return None;
            }
        }
    }
    let fixed = assemble(&users, &[], input.ledger, input.diff, input.question);
    let budget = input.cap_chars.checked_sub(fixed.chars().count())?;
    let rest = || input.items.iter().filter(|i| !matches!(i, Item::User(_)));
    for clip_to in [2_000usize, 800, 300, 100, 0] {
        if let Some(rendered) = render_within(rest().map(|item| render(item, clip_to)), budget, false) {
            return Some(assemble(&users, &rendered, input.ledger, input.diff, input.question));
        }
    }
    // Drop the oldest items in one pass by taking the longest suffix that fits.
    let mut rendered = render_within(rest().rev().map(|item| render(item, 0)), budget, true).unwrap();
    rendered.reverse();
    Some(assemble(&users, &rendered, input.ledger, input.diff, input.question))
}

fn render_within(items: impl Iterator<Item = String>, mut budget: usize, allow_partial: bool) -> Option<Vec<String>> {
    let mut rendered = Vec::new();
    for text in items {
        let size = text.chars().count() + if rendered.is_empty() { 0 } else { 2 };
        if size > budget {
            return allow_partial.then_some(rendered);
        }
        budget -= size;
        rendered.push(text);
    }
    Some(rendered)
}

/// Keep both ends without splitting UTF-8 or allocating in proportion to an oversized output.
fn excerpt(text: &str, budget: usize) -> String {
    if text.len() <= budget {
        return text.to_owned();
    }
    let Some(available) = budget.checked_sub(3) else {
        return text[..text.floor_char_boundary(budget)].to_owned();
    };
    let head = text.floor_char_boundary(available.div_ceil(2));
    let tail = text.ceil_char_boundary(text.len() - available / 2);
    format!("{}...{}", &text[..head], &text[tail..])
}

fn short_step(item: &Item, budget: usize) -> String {
    let line = match item {
        Item::Assistant(text) => format!("assistant: {}", excerpt(text, budget)),
        Item::Command { command, output, .. } => {
            let cmd = excerpt(command, budget / 2);
            format!("$ {cmd}\n{}", excerpt(output.as_deref().unwrap_or_default(), budget))
        }
        Item::Patch { text, .. } => format!("patch:\n{}", excerpt(text, budget)),
        Item::User(_) => unreachable!("a step follows the current task"),
    };
    excerpt(&line, budget)
}

/// Keep the generated stuck question bounded as well. Only its quoted evidence is clipped.
pub fn stuck_question(key: &str, prior: Option<&str>, short: bool) -> String {
    use std::borrow::Cow;
    let quoted = |text, cap| {
        if short {
            Cow::Owned(excerpt(text, cap))
        } else {
            Cow::Borrowed(text)
        }
    };
    let key = quoted(key, 320);
    let prior = prior.map(|text| quoted(text, 640));
    match prior {
        Some(advice) => format!(
            "{QUESTION_STUCK} Your earlier advice was followed and the command `{key}` still fails. Your earlier advice was:\n{advice}\nWhat did it miss?"
        ),
        None => format!("{QUESTION_STUCK} The command `{key}` has failed three times."),
    }
}

/// The rollout records these system-supplied fragments with the user role. Match whole
/// wrapped fragments, including multipart context, so prose mentioning a tag remains a task.
fn runtime_context(mut text: &str) -> bool {
    const WRAPPERS: &[(&str, &str)] = &[
        ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
        ("<user_instructions>", "</user_instructions>"),
        ("<environment_context>", "</environment_context>"),
        ("<skill>", "</skill>"),
        ("<codex_hook_prompt ", "</codex_hook_prompt>"),
        ("<codex_hook_prompt>", "</codex_hook_prompt>"),
        ("<subagent_notification>", "</subagent_notification>"),
        ("<turn_aborted>", "</turn_aborted>"),
        ("<user_shell_command>", "</user_shell_command>"),
        ("<codex_internal_context ", "</codex_internal_context>"),
        ("<goal_context>", "</goal_context>"),
    ];
    loop {
        text = text.trim();
        let Some(rest) = WRAPPERS
            .iter()
            .find_map(|&(open, close)| text.strip_prefix(open)?.split_once(close).map(|(_, rest)| rest))
        else {
            return false;
        };
        if rest.trim().is_empty() {
            return true;
        }
        text = rest;
    }
}

/// Keep the last actual task and its last four steps. Reserve the question verbatim and a
/// useful excerpt of every nonempty field before sharing the remaining bytes.
pub fn short(system: &str, items: &[Item], question: &str) -> Result<String, &'static str> {
    const TASK: &str = "## Task\n";
    const STEPS: &str = "\n\n## Last steps\n";
    const QUESTION: &str = "## Question\n";
    const MIN_EXCERPT: usize = 64;
    let available = SHORT_CAP_BYTES - system.len() - SHORT_RETRY.len() - QUESTION.len() - 1;
    let room = available
        .checked_sub(question.len())
        .ok_or("question exceeds short advisor packet budget")?;
    let question_block = format!("{QUESTION}{question}\n");
    if items.is_empty() {
        return Ok(question_block);
    }

    let mut task = "";
    let mut steps = Vec::new();
    for item in items.iter().rev() {
        match item {
            Item::User(text) if runtime_context(text) => continue,
            Item::User(text) => {
                task = text;
                break;
            }
            step if steps.len() < 4 => steps.push(short_step(step, SHORT_CAP_BYTES)),
            _ => {}
        }
    }
    steps.reverse();
    let task_min = task.len().min(MIN_EXCERPT);
    let reserved = TASK.len()
        + STEPS.len()
        + 2
        + task_min
        + steps.iter().map(|step| step.len().min(MIN_EXCERPT) + 1).sum::<usize>();
    let mut spare = room
        .checked_sub(reserved)
        .ok_or("question leaves too little room for the task and last steps")?;
    let task = excerpt(task, task_min + if steps.is_empty() { spare } else { spare / 2 });
    spare -= task.len().saturating_sub(task_min);
    let mut packet = format!("{TASK}{task}{STEPS}");
    for (i, step) in steps.iter().enumerate() {
        let minimum = step.len().min(MIN_EXCERPT);
        let line = excerpt(step, minimum + spare / (steps.len() - i));
        packet.push_str(&line);
        packet.push('\n');
        spare -= line.len().saturating_sub(minimum);
    }
    packet.push_str("\n\n");
    packet.push_str(&question_block);
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_the_cap_the_old_outputs_are_cut_and_the_users_and_diff_stay() {
        let big = "x".repeat(50_000);
        let items = vec![
            Item::User("fix the parser".into()),
            Item::Command { id: "1".into(), command: "pytest".into(), output: Some(big.clone()) },
            Item::Command { id: "2".into(), command: "pytest".into(), output: Some("short tail".into()) },
        ];
        let packet = build(&Inputs { items: &items, ledger: "L", diff: "DIFF", question: "Q", cap_chars: 3_000 }).unwrap();
        assert!(packet.chars().count() <= 3_000);
        assert!(packet.contains("[1] fix the parser") && packet.contains("DIFF") && packet.contains("short tail"));
        assert!(packet.find("User messages") < packet.find("Session"));
        assert!(packet.find("Ledger") < packet.find("Diff") && packet.find("Diff") < packet.find("Question"));
    }
}
