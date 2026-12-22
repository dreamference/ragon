# Advisor (preview)

The advisor is a second, larger model that you can ask for advice when a task is stuck. Two nodes hold one copy of that model between them, one half on each. It is a preview: it needs a second supported node, you set it up yourself, and nothing changes until you do.

## What you need

- Two DGX Spark-class nodes on the same network, [paired with each other](../nodes/connect.md).
- Disk space on each node for its half of the model.
- A network link between the two that passes the measurement in setup. Setup refuses a link that is too slow.

While the advisor is loaded, it may use nearly all of each node's memory, and the two nodes serve the advisor only. Setup switches each node to text only, without a desktop, to free memory. The change can be reversed.

## Set it up

Run setup on each node, one with each half, and give the name of the other node:

```bash
ragon-admin advisor setup --half 0 --peer <other-node>
```

On the second node, use `--half 1`. Setup measures the link, downloads that node's half of the model, checks its hash and converts it. Add `--keep-desktop` to leave the desktop on. Then check the pair:

```bash
ragon-admin advisor status
```

It exits with code 3 when the advisor is not set up.

## Ask for advice

In a terminal, ask one question about the project in the current folder:

```bash
ragon advise "Why does this test still fail?"
```

In the [desktop app](../apps/desktop/use.md), type `/advisor` followed by your question. To see which advisor node is found and at what level it is consulted, run `ragon advise --status`.

A consultation sends the question and a summary of the task to the advisor node. It stays on your own machines. Air gap limits a consultation to the paired node on your network. If the advisor cannot be reached, the session goes on without its advice.

## Limits

The advisor reads text only; it does not read images. It answers one request at a time, so a request can wait behind another. It does not replace your own review: read the changes and run the tests before you keep them.

## Switch back or remove it

To turn the desktop back on, or to switch it off again:

```bash
ragon-admin advisor text-only off
```

To remove the advisor, run `ragon-admin advisor remove`. The downloaded model stays on disk unless you add `--purge`. The full option list is in the [administration reference](../reference/admin.md#ragon-admin-advisor).
