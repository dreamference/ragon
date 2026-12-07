# Commands and flags

The everyday commands and flags:

| Command or flag | What it does |
|---|---|
| `ragon exec`, `ragon review` | Run non-interactively, or review changes. `ragon exec` reads more input from standard input when it is not a terminal, so a script, a cron job or another program that starts it must close stdin (`< /dev/null`) or the run waits for input that never comes |
| `ragon resume`, `ragon fork` | Continue or branch a saved session |
| `ragon apply` | Apply the agent's last diff with `git apply` |
| `-c key=value`, `-p profile` | Override configuration, pick a profile |
| `-a on-request`, `-s workspace-write` | Approval policy and sandbox policy |
| `ragon login`, `ragon logout` | Sign in to or out of your local Ragon primary node ([Accounts](../nodes/accounts.md)) |
| `ragon threads list`, `ragon threads show <id>` | Search and read your own account's earlier Ask and messenger threads (read-only, in 0.9.9.2) |
| `ragon mcp`, `ragon sandbox`, `ragon completion` | MCP servers, sandbox, shell completion |
| `ragon automations` | <strong class="new-0910">New in 0.9.10</strong> (0.9.10 is coming on 20 December 2026) — manage and serve scheduled `RRULE` automations (`Night Shift` runs as the `night` kind) |
| `ragon desk check`, `ragon desk undo` | <strong class="new-0910">New in 0.9.10</strong> — visual page check and workspace snapshot undo for offline `.docx`/`.xlsx`/`.pptx`/PDF work ([Your documents](../extend/documents.md)) |
| `ragon ide install` | <strong class="new-0910">New in 0.9.10</strong> — install the `dreamference.ragon` VS Code extension ([Ragon in VS Code](../ide.md)) |
| `ragon browser serve` | <strong class="new-0910">New in 0.9.10</strong> — controlled headless browser MCP server started by `ragon` (disabled at `/airgapped on`) |
| `ragon browser status [--json]` | <strong class="new-0910">New in 0.9.10</strong> — which browser the next session uses, whether your own browser can be attached (and if not, why), the inspect page that switches the consent on, and whether the clean browser is installed. It never connects to the browser; `--test-attach` makes a real attach, and the browser then asks you |
| `ragon server start|stop|status`, `ragon audit egress` | <strong class="new-0910">New in 0.9.10</strong> — Windows node model-server supervisor controls and Winsock loopback egress audit ([Nodes](../nodes/overview.md)) |

Configuration and saved sessions live in `~/.ragon` (or `$CODEX_HOME`). If another tool left
sessions in `~/.codex`, the first run copies them and your settings across, never a cloud sign-in.
