# Choosing a session's system prompt

Developer notes behind the system-prompt line in `AGENTS.md`. Spec: `specs/DREAMFERENCE_RAGON_PROMPT.md`, whose §13 records what was built.

A new session's system prompt is chosen by name (`ragon-rs/src/prompt.rs`):

- `default` is Codex's template plus the web, email and code blocks, byte for byte what the launcher sent before (a test composes both);
- `offline` is the same template with the code block only, for a machine or a container with no network, where the web and email blocks would name commands that cannot work; SWE-bench's `run --prompt offline` arm (failures spec §9.3, rank 5);
- `high-swe` (`ragon-rs/prompts/high-swe.md`) is a 4.4 KB method for repository tasks with the code block only;
- `ask` (`ragon-rs/prompts/ask.md`) is for questions and research in a scratch folder, with sources and all launcher blocks (`specs/DREAMFERENCE_RAGON_ASK.md` §3.2);
- `chat` (`ragon-rs/prompts/chat.md`) is `ask` plus the phone chat rules for the messenger bridges (`specs/DREAMFERENCE_RAGON_CHAT.md` §16.3);
- `chat-work` (`ragon-rs/prompts/chat-work.md`) is `default` plus the phone preamble for repository Work threads started from a phone (`specs/DREAMFERENCE_RAGON_CHAT_REPOS.md` §5.1);
- a file `$CODEX_HOME/system-prompts/<name>.md` is a custom one.

The choice is `DREAMFERENCE_RAGON_PROMPT`, then `ragon_prompt`, then `default` (`ragon prompt list|show|use`, `[night] prompt`, `swe-bench run --prompt`).

Codex fixes the prompt when a session starts and a resumed session keeps the one it recorded, so the launcher never overrides it: `model_catalog.json` always carries `default`, and another prompt gets `model_catalog.<name>.json`, named with `-c model_catalog_json=` for that process only (`model_instructions_file` would also replace the prompt of every session the launch resumes). `model_catalog.json` is named the same way for `default` too: a `.codex/config.toml` in a trusted folder (plain Codex's own home, when Ragon runs from a trusted home) is a project layer whose `model_catalog_json` would otherwise replace the launcher's, and the agent would offer a model the server does not serve.

Switching the prompt of a running session (`/prompt` in the TUI) is Phase 2 and needs a patch; it is not built.
