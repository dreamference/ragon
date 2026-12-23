# Advisor (preview)

!!! warning "This release cannot set the advisor up yet"
    `ragon-admin advisor setup` stops with "The Advisor engine is not part of this build yet." and changes nothing. There are no setup steps to follow until a later release includes the engine.

The advisor is a second, larger model that you can ask for advice when a task is stuck. It is planned to run on two nodes of your own, with one half of the model on each. It is a preview, and nothing about your sessions changes while no advisor exists.

## What it will need

- Two DGX Spark-class nodes on the same network, [paired with each other](../nodes/connect.md).
- Disk space on each node for its half of the model.
- A fast network link between the two nodes.

While an advisor is loaded, it may use nearly all of each node's memory, and those two nodes serve the advisor only.

## Ask for advice

With no advisor node, `ragon advise` has nobody to ask. When there is one, you ask one question about the project in the current folder:

```bash
ragon advise "Why does this test still fail?"
```

To see which advisor node is found and at what level, run `ragon advise --status`.

## When a session asks on its own

When one of your [paired nodes](../nodes/connect.md) serves the advisor, a session asks it without being told to, and a line at the start names the node. Ragon looks for the node in the background, so a session never waits for the search, and an advisor you have just paired is asked from the next session on. When a search finds no advisor, Ragon looks again at the next start after 15 minutes, or sooner once you pair another node. To look at once, run `ragon advise --status`. A session asks at two moments:

- The same command has failed three times. If it still fails after the advice, the session asks once more and then tells you what was tried.
- The session is about to stop, files have changed, and a test ran or the last message reads as finished. The advisor can send the session back to work once.

To change this for every session, set the level in `~/.config/dreamference/config.toml`. With several advisor nodes, `node` names the one to ask. Give each its own name: when two of them share the name you set, neither is asked.

```toml
[advisor]
level = "verdict"
node = "spark-2"
```

A `dreamference.toml` in a project can lower the level for that project, but cannot raise it above yours.

For one session, set the environment variable `RAGON_ADVISOR_LEVEL` before you start `ragon`; it wins over the files, and an empty value counts as not set. The levels are:

| Value | What the session does |
| --- | --- |
| `auto` | Asks at both moments. This is the default. |
| `verdict` | Asks only before it stops. |
| `off` | Never asks on its own. `ragon advise` still works. |

With no advisor node, nothing is asked and nothing is sent. A session also does not ask on its own when you keep [hooks](hooks.md) in `~/.ragon/hooks.json`.

## What a consultation sends

A consultation you ask for sends your question and the folder's uncommitted changes (`git diff HEAD`, cut short when it is very long) to the advisor node.

A consultation the session starts sends more: your messages in the session, its steps with the output of its commands, a summary of the session, and the changes in the folder since the session's first steps, commits included. Long parts are cut short.

The changes are the file contents as they stand in the diff, so anything secret in them is sent too, and so is anything secret in a message or a command's output. Commit, stash or remove what the advisor should not see before you ask, and set the level to `off`, or `RAGON_ADVISOR_LEVEL` to `off` for one session, when nothing should be sent on its own.

The advisor node is one of your own machines. Air gap limits a consultation to the paired node on your network. If the advisor cannot be reached, you get the reason and no advice.

## Limits

The advisor reads text only; it does not read images. It answers one request at a time, so a request can wait behind another. It does not replace your own review: read the changes and run the tests before you keep them.

The administrator commands are listed in the [administration reference](../reference/admin.md#ragon-admin-advisor).
