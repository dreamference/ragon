# MCP servers, plugins and hooks

Connect the agent to your own tools: an issue tracker, a database, a build system, or a script that
runs at the right moment.

!!! warning
    MCP servers, plugin servers and hooks run as you, outside the command sandbox, and
    `/airgapped on` does not stop an MCP server you added. Add only what you trust.

## Add an MCP server

A server that runs as a command on this computer:

```bash
ragon mcp add my-server --env API_URL=https://tracker.example.com -- my-server-command --stdio
```

A server reached by URL, with its token read from an environment variable:

```bash
ragon mcp add my-service --url https://mcp.example.com/mcp --bearer-token-env-var MY_SERVICE_TOKEN
ragon mcp login my-service      # if the server signs you in with OAuth instead
```

Check and remove:

```bash
ragon mcp list
ragon mcp remove my-server
```

In the [desktop app](../apps/desktop/use.md), use **Skills and tools › MCP servers**. It shows whether
each server started, and **Install from a file…** installs an MCP bundle (`.mcpb`) after showing you
what it runs.

## Install a plugin

A plugin can bring skills, MCP servers, hooks and apps together. Add a marketplace (a git repository
or a folder), then install from it:

```bash
ragon plugin marketplace add owner/repo
ragon plugin add my-plugin@my-marketplace
```

Inside `ragon`, `/plugins` browses what is available. The desktop app has the same under
**Skills and tools › Plugins**.

At `/airgapped on`, installing is refused and new sessions start without plugins.

## Run your own command with hooks

A hook is a command `ragon` runs on an event, such as after an edit. Hooks go in `~/.ragon/config.toml`
or `~/.ragon/hooks.json`; type `/hooks` inside `ragon` to see them and approve new ones.
