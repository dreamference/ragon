//! The advisor's answer: one JSON object, at most 700 tokens, validated before anything is used.
use serde_json::Value;

/// 700 tokens at a generous five characters each.
pub const MAX_ANSWER_CHARS: usize = 3_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accept,
    Revise,
    Unsure,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub file: String,
    pub line: Option<i64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub verdict: Verdict,
    pub findings: Vec<Finding>,
    pub next_step: String,
}

impl Answer {
    /// The advice as the coder reads it: findings first, then the one next step.
    pub fn render(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        for finding in &self.findings {
            let place = match (finding.file.as_str(), finding.line) {
                ("", _) => String::new(),
                (file, Some(line)) => format!("{file}:{line}: "),
                (file, None) => format!("{file}: "),
            };
            lines.push(format!("- {place}{}", finding.text));
        }
        if !self.next_step.trim().is_empty() {
            lines.push(format!("Next step: {}", self.next_step.trim()));
        }
        lines.join("\n")
    }
}

/// Parses and validates the model's text. Code fences and prose around the object are tolerated.
pub fn parse(content: &str) -> Result<Answer, String> {
    if content.chars().count() > MAX_ANSWER_CHARS {
        return Err("answer longer than 700 tokens".into());
    }
    let (start, end) = (content.find('{'), content.rfind('}'));
    let (Some(start), Some(end)) = (start, end) else { return Err("no JSON object".into()) };
    if end < start {
        return Err("no JSON object".into());
    }
    let value: Value = serde_json::from_str(&content[start..=end]).map_err(|e| format!("not JSON: {e}"))?;
    let verdict = match value["verdict"].as_str() {
        Some("accept") => Verdict::Accept,
        Some("revise") => Verdict::Revise,
        Some("unsure") => Verdict::Unsure,
        _ => return Err("verdict must be accept, revise or unsure".into()),
    };
    let Some(list) = value["findings"].as_array() else { return Err("findings must be a list".into()) };
    let mut findings = Vec::new();
    for entry in list {
        let Some(text) = entry["text"].as_str() else { return Err("a finding needs text".into()) };
        findings.push(Finding {
            file: entry["file"].as_str().unwrap_or_default().to_string(),
            line: entry["line"].as_i64(),
            text: text.to_string(),
        });
    }
    let Some(next_step) = value["next_step"].as_str() else { return Err("next_step must be a string".into()) };
    Ok(Answer { verdict, findings, next_step: next_step.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fenced_answer_is_read_and_a_bad_one_is_refused() {
        let ok = "```json\n{\"verdict\":\"revise\",\"findings\":[{\"file\":\"a.rs\",\"line\":3,\"text\":\"x\"}],\"next_step\":\"y\"}\n```";
        let answer = parse(ok).unwrap();
        assert_eq!(answer.verdict, Verdict::Revise);
        assert_eq!(answer.render(), "- a.rs:3: x\nNext step: y");
        assert!(parse("{\"verdict\":\"maybe\",\"findings\":[],\"next_step\":\"\"}").is_err());
        assert!(parse("no json here").is_err());
        assert!(parse(&format!("{{\"verdict\":\"accept\",\"findings\":[],\"next_step\":\"{}\"}}", "x".repeat(4000))).is_err());
    }
}
