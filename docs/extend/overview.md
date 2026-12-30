# Extend Ragon

Teach the agent your own procedures, give it your documents and connect it to your tools.

| You want | Use |
|---|---|
| The agent to follow your way of doing a task | [Skills](skills.md) |
| Answers from your own files, with citations | [Your documents](documents.md) |
| The agent to use another tool or service | [MCP servers, plugins and hooks](mcp-and-plugins.md) |
| A side task done in its own conversation | [Subagents](subagents.md) |

## Which one to start with

Start with a skill when you keep typing the same instructions. A skill is a text file, so it needs no
server and no code, and the model reads it only when your request matches its description.

On Linux, add a folder of documents when the answer is already written down: contracts, manuals, meeting notes.
Ragon indexes the folder on the machine that holds it, and answers name the file they came from.

Connect an MCP server when the agent has to act in another program, such as an issue tracker or a
database. A plugin installs several of these pieces together. A hook runs a command of yours at a fixed
moment, for example after each edit, whether or not the model thinks of it.

Ask for subagents when a task has parts that do not depend on each other.

## See what is already there

These commands only read:

```bash
ragon skill list      # skills the model is offered, and why others are not
ragon docs list       # your indexed folders (Linux only)
ragon mcp list        # connected MCP servers
```

Inside `ragon`, `/plugins` and `/hooks` show the plugins and hooks. The desktop app lists skills, MCP
servers and plugins under **Skills and tools**.

## What each one can reach

Skills are instructions: what the agent does with them stays inside the sandbox and permission settings
of the session. The local document index searches your files on Linux, also at `/airgapped on`. MCP servers and
hooks are programs that run as you, outside the command sandbox, so add only those you trust.

To change the model the agent talks to, see [Model server](../models/overview.md).
