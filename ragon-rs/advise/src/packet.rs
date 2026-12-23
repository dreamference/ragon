//! What the advisor is sent (ruling 62: the summary, the patch and the test output), in the spec's
//! fixed order so a second consult can reuse the first one's prefix: system prompt; every user
//! message verbatim; the session's items in order, long outputs clipped to start and end; the ledger;
//! the diff, capped; the question.
use crate::rollout::Item;

pub const SYSTEM_PROMPT: &str = "You advise a coding model that is working on a user's task. You see what the user asked, what the coder did, its test output and its diff. Reply with ONE JSON object and nothing else: {\"verdict\": \"accept\" | \"revise\" | \"unsure\", \"findings\": [{\"file\": \"path\", \"line\": 1, \"text\": \"...\"}], \"next_step\": \"one concrete step\"}. At most 700 tokens. Speak only about the user's task and the files in the diff; never ask for unrelated work. Your findings are checked by the coder, who may reject them.";

pub const QUESTION_STUCK: &str = "What is blocking progress? Name the most likely cause and one next step.";
pub const QUESTION_VERDICT: &str = "Is this turn's work done correctly? Answer accept, revise (with findings, file and line) or unsure.";

/// 48,000 tokens at four characters each (a starting value, row AD0 sets it).
pub const DEFAULT_CAP_CHARS: usize = 192_000;
pub const DIFF_CAP_CHARS: usize = 40_000;

pub struct Inputs<'a> {
    pub items: &'a [Item],
    pub ledger: &'a str,
    pub diff: &'a str,
    pub question: &'a str,
    pub cap_chars: usize,
}

pub fn clip(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    let half = max / 2;
    let head: String = chars[..half].iter().collect();
    let tail: String = chars[chars.len() - half..].iter().collect();
    format!("{head}\n[... {} characters cut ...]\n{tail}", chars.len() - 2 * half)
}

fn render(item: &Item, clip_to: usize) -> String {
    match item {
        Item::User(_) => String::new(),
        Item::Assistant(text) => format!("assistant: {}", clip(text, clip_to.max(400))),
        Item::Patch { text } => format!("patch:\n{}", clip(text, clip_to)),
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
/// items dropped; the user messages and the diff stay.
pub fn build(input: &Inputs) -> String {
    let users: Vec<&str> = input.items.iter().filter_map(|i| if let Item::User(t) = i { Some(t.as_str()) } else { None }).collect();
    let users = users.iter().enumerate().map(|(n, t)| format!("[{}] {t}", n + 1)).collect::<Vec<_>>().join("\n");
    let diff = clip(input.diff, DIFF_CAP_CHARS);
    let rest: Vec<&Item> = input.items.iter().filter(|i| !matches!(i, Item::User(_))).collect();
    for clip_to in [2_000usize, 800, 300, 100, 0] {
        let rendered: Vec<String> = rest.iter().map(|i| render(i, clip_to)).collect();
        let text = assemble(&users, &rendered, input.ledger, &diff, input.question);
        if text.chars().count() <= input.cap_chars {
            return text;
        }
    }
    let mut rendered: Vec<String> = rest.iter().map(|i| render(i, 0)).collect();
    loop {
        let text = assemble(&users, &rendered, input.ledger, &diff, input.question);
        if text.chars().count() <= input.cap_chars || rendered.is_empty() {
            return text;
        }
        rendered.remove(0);
    }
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
        let packet = build(&Inputs { items: &items, ledger: "L", diff: "DIFF", question: "Q", cap_chars: 3_000 });
        assert!(packet.chars().count() <= 3_000);
        assert!(packet.contains("[1] fix the parser") && packet.contains("DIFF") && packet.contains("short tail"));
        assert!(packet.find("User messages") < packet.find("Session"));
        assert!(packet.find("Ledger") < packet.find("Diff") && packet.find("Diff") < packet.find("Question"));
    }
}
