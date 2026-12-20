# Skills

A skill is a folder with a `SKILL.md`: instructions the model reads when a task matches the skill's
description, sometimes with scripts beside them. Ragon, Claude Code, Gemini CLI, OpenClaw and Hermes
all use the same file, so Ragon offers the model the skills it finds in any of their folders:

| Where | What |
|---|---|
| `~/.ragon/skills/<name>` | Skills installed for Ragon |
| `~/.agents/skills` | The folder several agents, Gemini CLI and OpenClaw among them, share |
| `~/.claude/skills`, `~/.gemini/skills`, `~/.openclaw/skills`, `~/.hermes/skills` | Other agents' own folders. Ragon links to each skill there at every start; nothing is copied, and a session cannot change them through the link |
| `.agents/skills` and `.codex/skills` in the repository | Skills that travel with the project |
| A trusted project's `.codex/config.toml` | Once you trust a folder, Codex reads its `.codex/config.toml` above your own settings. Five keys in it can replace the system prompt the model is given: `model_catalog_json`, `model_instructions_file`, `instructions`, `developer_instructions` and `experimental_compact_prompt_file`. That changes what the model is told, not what is enforced: the air gap, the sandbox and the guards still apply. Only a folder you trusted can do this; trust only repositories whose authors you trust. |
| `.claude/skills`, `.gemini/skills` in the repository | Linked like the other agents' folders, but only once you have trusted the repository in Ragon (its trust prompt), since whoever wrote the repository wrote them |

| Command | What it does |
|---|---|
| `ragon skill list` | What the model is offered, by source, and what it is not offered and why. `--all` adds skills another one shadows |
| `ragon skill show <name>` | One skill: its description, origin, licence, files and scripts |
| `ragon skill search <words>` | Search the public skill catalogues, Hermes's and ClawHub |
| `ragon skill add <source>` | Install into `~/.ragon/skills`. `<source>` is `openai/<name>`, `anthropic/<name>`, `hermes/<category>/<name>`, `clawhub/<owner>/<slug>`, `<owner>/<repo>/<path>`, a github.com URL or a folder. It shows the description, licence and scripts first and asks; `--yes` skips the question |
| `ragon skill remove <name>` | Delete a skill Ragon installed |
| `ragon skill enable <name>` / `disable <name>` | Offer a skill anyway, or never offer it |
| `ragon skill source <agent> on\|off` | Link, or stop linking, the skills of `claude`, `gemini`, `openclaw` or `hermes`, or with `repo` a trusted repository's `.claude/skills` and `.gemini/skills` |
| `ragon skill adopt <name>` | Record a skill you wrote by hand as known, so later changes to it are reported |

Things to know:

- **Not every skill is offered.** One that names another operating system or a program that is not
  installed is left out, as is one its author marked as not to be started by a model. When two
  skills have the same name, one is offered: the repository's first, then Ragon's own, then
  `~/.agents/skills`, then the repository's `.claude` and `.gemini` skills, then Claude's,
  Gemini's, OpenClaw's and Hermes's, then the bundled ones.
- **Skills cost context.** The model is shown each skill's name and description in every session,
  within a budget of 2% of the context window. Ragon tells you at start when that is nearly full,
  and leaves linked skills out before the budget would drop every description.
- **Nothing in a skill runs by being installed or loaded.** Hooks, pre-approvals and
  run-before-reading lines some agents support are never acted on. A skill's scripts run only as
  commands the model issues, under the session's sandbox and approvals.
- **Ragon tells you about skills it did not install.** A skill that appears or changes in
  `~/.ragon/skills` outside `ragon skill add` is reported once at the next start, and anything
  found in the `from-*` link folders that Ragon did not put there is moved to
  `~/.ragon/skills/.quarantine/`.
- **ClawHub checks every skill it lists, and Ragon shows what it found.** A skill its scan calls
  clean installs like any other; one it calls suspicious, or has no result for, is installed only
  when you confirm it at a terminal (`--yes` is refused); one it marks malicious is never installed.
- **`/airgapped on`** refuses `add` and `search` before any request is made; installing from a
  folder still works.
- Skills written for another agent name its tools ("use the Read tool"). The local model followed
  such skills correctly in testing without help; `glossary = true` in `~/.ragon/ragon-skills.toml`
  adds a short translation table to the prompt if one of yours does not.
