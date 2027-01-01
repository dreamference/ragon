//! What the advisor is sent (ruling 62: the summary, the patch and the test output), in the spec's
//! fixed order so a second consult can reuse the first one's prefix: system prompt; every user
//! message verbatim; the session's items in order (Codex's own messages among them), long texts
//! clipped to start and end; the ledger; the diff, capped; the question.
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
        // Codex's own: a task has its place in the section above.
        Item::User(_) | Item::Parts { .. } => format!("context: {}", clip(item.context().unwrap_or_default(), clip_to)),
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

/// Keep the content excerpts chosen by the packet budget alongside the wire text. The labels,
/// question template and discarded items supply no evidence for a finding.
pub(crate) struct Packet {
    pub text: String,
    pub excerpts: Vec<String>,
}

fn step_content(step: &str) -> &str {
    ["assistant: ", "context: ", "patch:\n", "$ "].iter()
        .find_map(|prefix| step.strip_prefix(*prefix)).unwrap_or(step)
}

/// The packet: over the cap, the oldest tool outputs are cut from the middle first, then the oldest
/// items dropped. Skip the consult if the mandatory sections alone exceed the packet budget.
pub fn build(input: &Inputs) -> Option<String> {
    full_packet(input).map(|packet| packet.text)
}

pub(crate) fn full_packet(input: &Inputs) -> Option<Packet> {
    use std::fmt::Write as _;

    let mut users = String::new();
    let mut number = 0;
    for item in input.items {
        if let Some(text) = item.task() {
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
    let finish = |rendered: &[String]| {
        let text = assemble(&users, rendered, input.ledger, input.diff, input.question);
        let excerpts = input.items.iter().filter_map(Item::task)
            .chain(rendered.iter().map(|step| step_content(step))).map(str::to_owned).collect();
        Packet { text, excerpts }
    };
    let rest = || input.items.iter().filter(|item| !item.is_task() || item.context().is_some());
    for clip_to in [2_000usize, 800, 300, 100, 0] {
        if let Some(rendered) = render_within(rest().map(|item| render(item, clip_to)), budget, false) {
            return Some(finish(&rendered));
        }
    }
    // Drop the oldest items in one pass by taking the longest suffix that fits.
    let mut rendered = render_within(rest().rev().map(|item| render(item, 0)), budget, true).unwrap();
    rendered.reverse();
    Some(finish(&rendered))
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
        Item::User(_) | Item::Parts { .. } => unreachable!("a step follows the current task"),
    };
    excerpt(&line, budget)
}

pub(crate) fn question_quotes<'a>(key: &'a str, prior: Option<&'a str>, short: bool) -> (std::borrow::Cow<'a, str>, Option<std::borrow::Cow<'a, str>>) {
    let quote = |text, cap| if short { std::borrow::Cow::Owned(excerpt(text, cap)) } else { std::borrow::Cow::Borrowed(text) };
    (quote(key, 320), prior.map(|text| quote(text, 640)))
}

/// Keep the generated stuck question bounded as well. Only its quoted evidence is clipped.
pub fn stuck_question(key: &str, prior: Option<&str>, short: bool) -> String {
    let (key, prior) = question_quotes(key, prior, short);
    match prior {
        Some(advice) => format!(
            "{QUESTION_STUCK} Your earlier advice was followed and the command `{key}` still fails. Your earlier advice was:\n{advice}\nWhat did it miss?"
        ),
        None => format!("{QUESTION_STUCK} The command `{key}` has failed three times."),
    }
}

/// Keep the last actual task and its last four steps. Reserve the question verbatim and a
/// useful excerpt of every nonempty field before sharing the remaining bytes.
pub fn short(system: &str, items: &[Item], question: &str) -> Result<String, &'static str> {
    short_packet(system, items, question).map(|packet| packet.text)
}

pub(crate) fn short_packet(system: &str, items: &[Item], question: &str) -> Result<Packet, &'static str> {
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
        return Ok(Packet { text: question_block, excerpts: Vec::new() });
    }

    let mut task = "";
    let mut steps = Vec::new();
    for item in items.iter().rev() {
        if let Some(text) = item.task() {
            task = text;
            break;
        }
        match item {
            Item::User(_) | Item::Parts { .. } => {}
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
    let mut excerpts = vec![task];
    for (i, step) in steps.iter().enumerate() {
        let minimum = step.len().min(MIN_EXCERPT);
        let line = excerpt(step, minimum + spare / (steps.len() - i));
        excerpts.push(step_content(&line).to_owned());
        packet.push_str(&line);
        packet.push('\n');
        spare -= line.len().saturating_sub(minimum);
    }
    packet.push_str("\n\n");
    packet.push_str(&question_block);
    Ok(Packet { text: packet, excerpts })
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
