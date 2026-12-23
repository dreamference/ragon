# Using a DGX Spark from another computer {#using-a-gb10-from-another-computer}

Use the model on your node from your laptop: your code and commands stay on the laptop, and only the prompts and answers cross your network.

The node can be a DGX Spark, a Linux or Windows 11 PC on AMD Ryzen AI Max, or an Apple silicon Mac ([Nodes](overview.md)). A [Mac node](mac.md#on-your-local-network) differs: it has no sign-in. The commands below set up a DGX Spark.

On the DGX Spark, once:

```bash
ragon-admin node enable        # asks for your password once; `--no-web` keeps the web UI private
```

Then, on the other computer, install Ragon ([Installation](../get-started/installation.md)) and run `ragon`.

## What `node enable` opens up

That announces the node on the local network and lets other computers reach its web search and
its web UI. Use it only on a network you trust: everyone on the network can search through the
node, that traffic is not encrypted, and until the node has a [Ragon account](accounts.md) they can
use its model too. The web UI
(`ragon web`, port 3100) serves another computer or phone only after it signs in with a Ragon
account's username and password. `ragon-admin node disable` undoes it, and `ragon-admin node status` shows what is
announced.

`ragon` on that computer finds the node and remembers it:

| Command | What it does |
|---|---|
| `ragon node list` | Every node on the network, the model each serves, and the address to paste into other tools |
| `ragon node use <name or address>` | Use that node from now on. An address works on networks that block discovery |
| `ragon node forget` | Forget the node; the next start looks again |
| `RAGON_NODE=<name> ragon …` | Another node, for one command |

If there are several nodes and none is remembered, each `ragon` session uses the least loaded one
(the quickest to answer) and keeps it until the session ends; `ragon node use <name>` makes one
node the one every session uses. If the node's model server is stopped or still loading, it says so
instead of waiting.

Gmail in `ragon`, Night Shift (tasks run on the node, so `/night add` is refused on a client) and
`ragon-admin` work only on the node. The desktop app, `ragon-app`, uses the node's model.

## A second DGX Spark

Every DGX Spark is installed the same way and announces itself the same way; none is "primary". The one
you are sitting at manages the others, with `ragon-admin`:

| Command | What it does |
|---|---|
| `ragon-admin node list` | Every node on the network, the model each serves and its load |
| `ragon-admin node add <node>` | Pair with a node, once. It asks for that node's password one time and sets up a key that can only ask it for Ragon operations |
| `ragon-admin node status <node>` | That node's `ragon-admin status` |
| `ragon-admin node set <node> --model <key>` | Give that node a model and start it there; the node runs its own safety checks |
| `ragon-admin node start <node>` / `stop <node>` | Start or stop its model server |
| `ragon-admin node run <node> -- <command>` | Run a command there, in the current repository at its last commit. Its changes come back as a branch, `job/<id>` |
| `ragon-admin node jobs`, `logs <job>`, `cancel <job>`, `fetch <job>` | Follow, stop and collect jobs |
| `ragon-admin node remove <node>` | Remove the node: its certificate stops working at once, its running answers move to other nodes, and the cluster's keys and certificates on it are deleted. Its projects, sessions and models stay. It asks first; `--yes` skips the question. A node that is off is removed too, and deletes them when it is back |
| `ragon-admin node remove <node> --local-only` | Undo the pairing with a node that is gone or was reinstalled, on this primary only |

Using a node (asking its model, searching) needs no pairing. Changing one, or running something
on it, always does. A job runs with a memory cap and a time limit (8 GB and 90 minutes unless you
say otherwise), cannot use the GPU, and sees nothing of the other node's home folder. Uncommitted
changes are not sent.

## Setting up a node from far away

A new DGX Spark can be set up from the one you sit at, over the network or over the
[overlay](remote.md) when it is at another site:

```bash
ragon-admin node provision <name> --user <the account on that machine>
```

It installs Ragon there, gives the node its model, pairs it and starts it; run on nodes that are
already paired, `ragon-admin node provision --all` updates them all. With no name it lists the
unprovisioned DGX Spark machines it finds on the network. `--dry-run` connects and reads only, then says what
would change. It asks for the new machine's password once (`--per-host-password` asks for each).

By default the model's files (about 22 GiB for the default model) are copied from the DGX Spark you run
it on. For a node on a slow connection to you, let the node download them itself:

```bash
ragon-admin node provision <name> --user <account> --model-source hf
```

The node fetches the public weights from Hugging Face, at the exact revision your own DGX Spark holds,
and resumes a download that is cut off. Every file is then checked against your copy by its
SHA-256 checksum; only a file that Hugging Face does not carry, or whose checksum differs, is sent
from your DGX Spark. If two machines are provisioned in one command and the download keeps failing on
the second, it takes the files from the first over their own network. The default is `--model-source copy`.

## Pairing by request

A second node can also ask for the pairing itself, so nobody types its password on the first one.
This is off by default: set `node_pairing_v2 = true` under `[features]` in
`~/.config/dreamference/config.toml` on both nodes.

1. On the new node, run `ragon-admin node request` and choose the primary. It shows a code and waits
   for ten minutes at most.
2. On the primary, signed in with `ragon login` as an admin, run `ragon-admin node approve`. It lists
   each waiting request: its ID, the node and the code.
3. Compare the code on both nodes. If they are the same, run `ragon-admin node approve <request ID>`.

`node approve` renews an expired sign-in by itself. If it says that another `ragon` holds
`auth.json.lock`, run it again in a moment; a lock left by a crash is cleared after 30 seconds.

## Restarting a hung node

If a node stops answering, `ragon-admin node power-cycle <node>` switches its smart plug off and on
again. See [Away from home](remote.md#how-do-i-restart-a-hung-gb10-from-a-distance) for the setup.
