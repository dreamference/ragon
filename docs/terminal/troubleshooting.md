# Troubleshooting the terminal

Use Ragon's built-in checks when the terminal cannot connect to a node or start a session.

```bash
ragon doctor
```

## Ragon cannot find a node

Check that the node is on and its model server is running. On a client, check that you are on the same network or that your remote connection is active. See [Connect from another computer](../nodes/connect.md) and [Away from home](../nodes/remote.md).

On a Linux node, check server health with `ragon-admin status`. On a Windows or Mac node, run `ragon server status`. If the server is loading, give it time to finish and try again. For model errors, see [Node troubleshooting](../nodes/troubleshooting.md).

## Read session logs

The terminal writes logs to `logs_2.sqlite` in `~/.ragon`, or in the folder you set with `CODEX_HOME`. They say what happened and how large each text was, but not the text. On a machine with `ragon-admin` installed, use this command when an MCP server fails to start or respond:

```bash
ragon-admin logs mcp
```

For more detail, start a new session with MCP tracing enabled:

```bash
RUST_LOG=codex_mcp=trace ragon
```

## Keep the text of your turns

The logs hold no text of yours. To see exactly what you asked and what the model answered, turn on the debug records:

```bash
ragon content-debug on
```

From your next turn on, each turn makes one record: your input and the parts of the answer, with the commands and file contents the model wrote. What a tool returned is not in it. This covers turns run by this machine, in the terminal, the desktop app and `ragon web`.

```bash
ragon content-debug              # is it on, and each record with its size
ragon content-debug off          # stop; the records stay
ragon content-debug delete <id>  # or: delete --all
```

- Records stay in `~/.ragon/content-debug` until you delete them. Only your account can read them, and Ragon never sends them.
- Together they take up to 256 MiB. After that Ragon keeps the records it has, stores no new text and says so when a session starts and in the list. Delete records to make room.
- A support bundle has none of them. To add one, name it: `ragon-admin diag --content-record <id>`. Secrets that Ragon recognizes are removed from it, but it is still your text, so look through it before you share it.
