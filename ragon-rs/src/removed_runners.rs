//! The agent runners Ragon no longer has (tracker #5069), and what a start says when a saved
//! setting or a variable still names one. `ragon-admin` says the same: the names and the words are
//! those of `dreamference/config/removed_runners.py`, which tests/test_removed_runners.py compares
//! with these. It starts `ragon` with `DREAMFERENCE_AGENT=codex`, so one start says it once.

const REMOVED_RUNNERS: [(&str, &str); 3] = [("cline", "Cline"), ("continue", "Continue"), ("openhands", "OpenHands")];

#[rustfmt::skip]
const SAVED_MESSAGE: &str = "The {label} runner was removed in Ragon 0.9.13. Ragon's own agent runs instead. Ragon leaves {label} and its settings alone; to keep using it, point it at the model server by hand. To stop this message, remove agent_runner from Ragon's config file (dreamference.toml or ~/.config/dreamference/config.toml), or unset DREAMFERENCE_AGENT and DREAMFERENCE_RUNNER.";

/// The notice, when the choice in effect names a removed runner. The setting stays as it is.
pub(crate) fn notice() -> Option<String> {
    // A variable that is set decides, blank or not, as in `DreamferenceConfig`.
    let chosen = ["DREAMFERENCE_AGENT", "DREAMFERENCE_RUNNER"].iter().find_map(|name| std::env::var(name).ok()).or_else(saved)?;
    let chosen = chosen.to_lowercase();
    let (_, label) = REMOVED_RUNNERS.iter().find(|(name, _)| *name == chosen)?;
    Some(SAVED_MESSAGE.replace("{label}", label))
}

fn saved() -> Option<String> {
    let text = std::fs::read_to_string(crate::config_file()?).ok()?;
    let parsed: toml::Table = toml::from_str(&text).ok()?;
    parsed.get("agent_runner")?.as_str().map(str::to_string)
}

/// Says it on stderr for the `ragon server` and `ragon node` commands a person types. The others
/// are run by a service manager, another node or a program that reads what they print.
pub(crate) fn say_to_a_person(words: &[String]) {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let typed = match words[..] {
        ["server", "start" | "stop" | "status" | "run" | "install" | "uninstall", ..] => !words.contains(&"--service"),
        ["node"] | ["node", "list" | "use" | "peers" | "forget" | "remote" | "pair" | "unpair", ..] => !words.contains(&"--json"),
        _ => false,
    };
    if typed && let Some(line) = notice() {
        eprintln!("{line}");
    }
}
