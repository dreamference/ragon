# Advisor (preview)

!!! warning "This release cannot set the advisor up yet"
    Setup needs the advisor's engine program, `ragon-glm53-pair`, and releases do not include it yet. Without it, `ragon-admin advisor setup` says that the Advisor is not available on this box and changes nothing. There are no setup steps to follow until a release includes the program.

The advisor is a second, larger model that you can ask for advice when a task is stuck. It is planned to run on two nodes of your own, with one half of the model on each. It is a preview, and nothing about your sessions changes while no advisor exists.

## What it will need

- Two DGX Spark-class nodes on the same network, [paired with each other](../nodes/connect.md).
- About 204 GB of free disk space on each node. Each node keeps all of the model's files, because every file holds parts of both halves.
- A fast network link between the two nodes.

While an advisor is set up, it may use nearly all of each node's memory, and those two nodes serve the advisor only.

## Ask for advice

Without an advisor set up, `ragon advise` has nobody to ask. When there is one, you ask one question about the project in the current folder:

```bash
ragon advise "Why does this test still fail?"
```

To see which advisor node is found and at what level, run `ragon advise --status`.

Once an advisor is set up on a node, new sessions on that node also ask it on their own: when the same command still fails after two fix attempts, and before a session that changed files stops. Without that setup, a consultation happens only when you ask for it.

## What a consultation sends

A consultation you ask for sends your question and the folder's uncommitted changes (`git diff HEAD`, cut short when it is very long) to the advisor node. A consultation that a session starts also sends your messages in that session and its steps, with command output, shortened to fit. The changes are the file contents as they stand in your diff, so anything secret in them is sent too. Commit, stash or remove what the advisor should not see before you ask.

The advisor node is one of your own machines. Air gap limits a consultation to the paired node on your network. If the advisor cannot be reached, you get the reason and no advice.

## Limits

The advisor reads text only; it does not read images. It answers one request at a time, so a request can wait behind another. It does not replace your own review: read the changes and run the tests before you keep them.

The administrator commands are listed in the [administration reference](../reference/admin.md#ragon-admin-advisor).
