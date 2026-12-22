# Troubleshooting the terminal

Use Ragon's built-in checks when the terminal cannot connect to a node or start a session.

```bash
ragon doctor
```

## Ragon cannot find a node

Check that the node is on and its model server is running. On a client, check that you are on the same network or that your remote connection is active. See [Connect from another computer](../nodes/connect.md) and [Away from home](../nodes/remote.md).

On a Linux node, check server health with `ragon-admin status`. On a Windows or Mac node, run `ragon server status`. If the server is loading, give it time to finish and try again. For model errors, see [Node troubleshooting](../nodes/troubleshooting.md).

## Read session logs

The terminal writes logs to `logs_2.sqlite` in `~/.ragon`, or in the folder you set with `CODEX_HOME`. On a machine with `ragon-admin` installed, use this command when an MCP server fails to start or respond:

```bash
ragon-admin logs mcp
```

For more detail, start a new session with MCP tracing enabled:

```bash
RUST_LOG=codex_mcp=trace ragon
```
