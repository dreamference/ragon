# Commands and flags

The everyday commands and flags:

| Command or flag | What it does |
|---|---|
| `ragon exec`, `ragon review` | Run non-interactively, or review changes. `ragon exec` reads more input from standard input when it is not a terminal, so a script, a cron job or another program that starts it must close stdin (`< /dev/null`) or the run waits for input that never comes |
| `ragon resume`, `ragon fork` | Continue or branch a saved session |
| `ragon apply` | Apply the agent's last diff with `git apply` |
| `-c key=value`, `-p profile` | Override configuration, pick a profile |
| `-a on-request`, `-s workspace-write` | Approval policy and sandbox policy |
| `-m model`, `-C dir`, `-i file`, `--search`, `--worktree` | Pick a model, set the working folder, attach an image, allow web search, work in a worktree |
| `ragon login`, `ragon logout` | Sign in to or out of your local Ragon primary node ([Accounts](../nodes/accounts.md)) |
| `ragon threads list`, `ragon threads show <id>` | Search and read your own account's earlier Ask and messenger threads (read-only) |
| `ragon mcp`, `ragon plugin`, `ragon sandbox`, `ragon completion` | MCP servers, plugins, sandbox, shell completion |
| `ragon agents`, `ragon queue`, `ragon archive`, `ragon unarchive`, `ragon delete` | Browse sessions, queue a message for one, archive or delete one |
| `ragon app`, `ragon update`, `ragon uninstall`, `ragon doctor` | Open the desktop app, update, remove the install, diagnose it |
| `ragon skill`, `ragon prompt`, `ragon worktree` | Skills (`list`, `show`, `add`, `remove`, `search`, `enable`, `disable`, `source`, `adopt`), named system prompts (`list`, `show`, `use`), worktree mode (`status`, `on`, `off`, `list`, `apply`, `discard`) |
| `ragon automations` | Manage and serve scheduled `RRULE` automations (`Night Shift` runs as the `night` kind) |
| `ragon desk check`, `ragon desk undo` | Visual page check and workspace snapshot undo for offline `.docx`/`.xlsx`/`.pptx`/PDF work ([Your documents](../extend/documents.md)); `ragon desk undo` does not work on Windows yet |
| `ragon ide install` | Install the `dreamference.ragon` VS Code extension ([Ragon in VS Code](../ide.md)) |
| `ragon browser serve`, `ragon browser clear` | Controlled headless browser MCP server started by `ragon` (disabled at `/airgapped on`), and clearing its browser profile |
| `ragon server start|stop|status`, `ragon audit egress` | Windows and Mac node model-server supervisor controls (on Linux use `ragon-admin server start`), and the loopback egress audit, which `ragon audit egress` runs on Windows only (elsewhere use `ragon-admin audit egress`) ([Nodes](../nodes/overview.md)) |

### `ragon server` on a Windows or Mac node

`ragon server <start|stop|status|run|install|uninstall>` takes these options (the same text `ragon server` prints when a command is wrong):

| Option | What it does |
|---|---|
| `--name N` | The service name (letters, digits, `_` and `-`) |
| `--state-dir D` | The folder with `status.txt`, `engine.log` and the `stop` file |
| `--host H`, `--port P` | Where the model server listens |
| `--wait S`, `--start-timeout S` | Waits in seconds (a number) |
| `--account A` | The account name to use for the service |
| `--service` | `run` as the Windows service starts it |
| `--jobs-dir D` | Also run the node's jobs from this folder (not on macOS) |
| `--advertise NODE_ID` | Advertise this node on the local network while `run` supervises |
| `--launchd daemon\|agent` | macOS: install as a LaunchDaemon or a LaunchAgent |
| `--sidecars-dir D` | The folder of installed sidecar descriptors, which `run` starts and watches |

`ragon server job <submit|list|status|logs|fetched|cancel|exec|runner|prune>` manages the node's jobs (`--jobs-dir D` picks the folder; `ragon server job --help` lists the rest). `ragon server sidecar <start|stop> <id> [--state-dir D]` starts or stops one installed sidecar. `ragon server sidecar firewall [--name N] [--state-dir D] [--sidecars-dir D]` (administrator) makes the firewall rules for the sidecars' `lan` ports afresh after a port changed in the settings. `ragon server sidecar prepare [--name N] [--state-dir D] [--sidecars-dir D]` (administrator, installed service) is the step `ragon update` runs before a new tree's sidecars start.

Example: `ragon server status --state-dir D` prints `key: value` lines and exits 0 when the server is healthy, 3 when not.

Configuration and saved sessions live in `~/.ragon` (or `$CODEX_HOME`). If another tool left
sessions in `~/.codex`, the first run copies them and your settings across, never a cloud sign-in.
