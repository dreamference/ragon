# Hooks

A hook is a command of your own that Ragon runs at a fixed moment in a session, for example before it runs a shell command or when it finishes a task. Use a hook to check, record or block what happens, without having to ask the model to remember a rule.

## Where hooks are written

Write them in `~/.ragon/hooks.json`, or in a `[hooks]` table in `~/.ragon/config.toml`. A [plugin](overview.md#what-ragon-adds) can also bring hooks. This example runs a script before every shell command:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          { "type": "command", "command": "/home/you/bin/check-command", "timeout": 30 }
        ]
      }
    ]
  }
}
```

`matcher` picks the tools the hook applies to; `Bash` means shell commands. `timeout` is in seconds. On Windows, `commandWindows` gives a different command.

## Trust a hook before it runs

A new or changed hook is not trusted. Type `/hooks` in a session to see your hooks, read what each one runs and trust the ones you want. Hooks run as you, outside the sandbox, so add only commands you have read.

## The moments you can use

| Event | When it runs |
| --- | --- |
| `SessionStart`, `SessionEnd` | A session starts or ends |
| `UserPromptSubmit` | You send a message |
| `PreToolUse`, `PostToolUse` | Before or after a tool runs |
| `PermissionRequest` | Ragon is about to ask you for approval |
| `PreCompact`, `PostCompact` | Before or after the conversation is summarized |
| `SubagentStart`, `SubagentStop` | A subagent starts or stops |
| `Stop` | Ragon finishes a turn |
| `Interrupt` | You interrupt a turn |

The command receives a JSON description of the event on its standard input. For a `PreToolUse` hook on a shell command, the input names the tool and carries the command. To block that command, the script writes the reason to standard error and exits with code 2.

```bash
#!/bin/sh
input=$(cat)
case "$input" in
  *"git push"*) echo "Pushing is not allowed from a session." >&2; exit 2 ;;
esac
```

A simple text match like this one can be bypassed, so use the [sandbox and permissions](permissions.md) for real limits.
