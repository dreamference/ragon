# Commands and flags

Find the command to start, resume or review a Ragon session and check which options your installation supports.

```bash
ragon --help
ragon exec --help
```

## Work in a repository

| Command | Use it to |
|---|---|
| `ragon` | Start an interactive session in the current folder. |
| `ragon resume`, `ragon fork` | Continue a saved session or start a separate conversation from it. |
| `ragon exec`, `ragon review` | Run a task or review changes without opening the interactive interface. See [Run from a script or CI](scripts.md). |
| `ragon apply` | Apply the agent's last diff with Git. |
| `ragon agents`, `ragon queue`, `ragon archive`, `ragon unarchive`, `ragon delete` | Browse sessions, queue a message, or manage saved sessions. |
| `ragon worktree` | Use `status`, `on`, `off`, `list`, `apply` or `discard` to manage separate worktrees. |

Use `ragon worktree on` before starting a new interactive session in a Git repository. The worktree starts from the latest commit. Commit any changes the agent needs before you start. In the session, `/worktree status` shows pending changes and `/worktree apply` brings them back into your original checkout for review.

On Windows, Ragon guesses the encoding of piped command output. Text can appear garbled when a command switches to a legacy code page other than the PC’s console (OEM) or Windows (ANSI) code page.

## Choose where and how a task runs

| Option | What it sets |
|---|---|
| `-C <directory>` | Working directory. |
| `-i <file>` | An image to attach. |
| `-c <key=value>`, `-p <profile>` | A setting for one run or a saved configuration profile. |
| `-a on-request`, `-s workspace-write` | Approval policy and filesystem sandbox. |
| `--worktree` | Start an interactive session in a detached Git worktree. Find it with `git worktree list`. `ragon worktree list`, `ragon worktree apply` and `ragon worktree discard` manage sessions started through `ragon worktree on`. |

## Commands inside an interactive session

| Command | What it shows or changes |
|---|---|
| `/permissions` | The session's permission mode. |
| `/airgapped` | The network setting and what it covers. |
| `/usage` | Session token use and context use. |
| `/memories` | Memory controls. |

## Accounts, tools and installation

| Command | Use it to |
|---|---|
| `ragon login`, `ragon logout` | Sign in to or out of your primary node. See [Accounts](../nodes/accounts.md). |
| `ragon threads list`, `ragon threads show <id>` | Find and read your account's past Ask and messenger threads. |
| `ragon mcp`, `ragon plugin`, `ragon sandbox`, `ragon completion` | Manage MCP servers or plugins, use the sandbox, or print shell completions. |
| `ragon skill`, `ragon prompt` | Manage [skills](../extend/skills.md) or choose a saved system prompt. |
| `ragon automations` | Manage scheduled tasks. |
| `ragon claude` | Off by default. Start your own Claude Code against your node, for one session; what follows goes to Claude Code. A session rejects `--settings` with a value, so Ragon can apply the node's settings. The answers come from the node's model, not from Claude. Set `claude_api = true` under `[features]` in `~/.config/dreamference/config.toml` on the node and on your computer. `ragon claude --env` prints shell exports; if your Claude Code user settings set another provider or token, they would override the exports, so it prints a failing shell command instead of exports and ends with an error: start with `ragon claude`, or take the setting out. `ragon claude --settings` writes them into Claude Code's own settings file after asking. |
| `ragon ide install` | Install the editor extension from a package you pass with `--vsix`; no package comes with Ragon yet. See [Ragon in VS Code](../ide.md). |
| `ragon app`, `ragon update`, `ragon uninstall`, `ragon doctor` | Open the desktop app, update, remove a supported client install, or check your setup. |
| `ragon server start`, `ragon server stop`, `ragon server status` | Manage the model server on a Windows or Mac node. For Linux, use [`ragon-admin server`](../reference/admin.md#ragon-admin-server). |
| `ragon content-debug` | Keep the text of your turns on this machine to look into a problem, list the records with their sizes, and delete them. Off until you turn it on. See [Troubleshooting](troubleshooting.md#keep-the-text-of-your-turns). |
| `ragon audit egress` | Check network activity for a local Windows session. On Linux, see [`ragon-admin audit egress`](../reference/admin.md#ragon-admin-audit-egress). |

On Linux and macOS, `ragon browser clear` clears the local profile for the terminal browser tool. See [Web and browser tools](web-search.md).

On Linux and macOS, `ragon browser status [--json]` shows which browser the next session uses, whether your own browser can be attached and, if not, why, and whether the clean browser is installed and can start. If other accounts can write to its folder, it cannot, and the command names the folder and the way to fix it. If the clean browser is missing, status gives installation guidance for your machine. In JSON, `clean_browser.hint` gives the guidance and `clean_browser.install` names the install command on a Linux node. It does not connect to your browser. `--test-attach` makes a real connection, and the browser then asks you to allow it.
