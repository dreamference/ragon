# Using a DGX Spark from another computer {#using-a-gb10-from-another-computer}

Use the model on your node from your laptop: your code and commands stay on the laptop, and only the prompts and answers cross your network.

The node can be a DGX Spark, a Linux or Windows 11 PC on AMD Ryzen AI Max, or an Apple silicon Mac ([Nodes](overview.md)). A [Mac node](mac.md#on-your-local-network) differs: it has no sign-in. The commands below set up a DGX Spark.

On the DGX Spark, once:

```bash
ragon-admin node enable        # asks for your password once; `--no-web` closes port 3100 to the network
```

Then, on the other computer, install Ragon ([Installation](../get-started/installation.md)) and run `ragon`.

## What `node enable` opens up

That announces the node on the local network and lets other computers reach its web search and
its web UI. Use it only on a network you trust: **anyone on your network can then use web search through the node**,
with no sign-in. By default they can also send prompts to its model, even without this command and
also when the node has accounts; a DGX Spark or Linux node can require a sign-in for that. The installer's firewall
rules let them reach a Windows node only on networks set to Private or Domain in Windows, not on Public ones.
Not everything on the local network is encrypted. [Privacy and security](../reference/privacy.md#network-exposure) has the setting and
the list.

The web UI (`ragon web`, port 3100) opens only for the one account that this `ragon web` serves, with
its username and password or, where the administrator has set it up, with [company sign-in](enterprise-sign-in.md); another account is refused.
On a DGX Spark or Linux node the installer also opens it at `https://ragon.local` (port 443):
`--no-web` and `ragon-admin node disable` close port 3100 and not port 443.
`ragon-admin node status` shows what is announced.

A DGX Spark or Linux node that still waits for its first primary shares nothing, also after this command:
its web search answers only the node itself, and it serves no model and no web UI.

A node that belongs to a cluster is different: its model answers only the node itself and the
cluster's primary, and the web search of a DGX Spark or Linux node only the node itself. Use the primary from your
other computers; a program that still has the node's address gets an error that names the primary.
You keep using the node itself as before: a DGX Spark or Linux PC that already worked by itself when you ran
`ragon-admin node add` still serves its own model and web page to you at that machine.
If this machine already has accounts but you have never chosen an accounts role, adding it makes it
a member even after an update. To keep it as the accounts primary, run `ragon-admin node primary --self`
on it before adding nodes to its cluster. If you already added it to another cluster, remove it from
that cluster first, then run the same command on the machine.

A node that joined its cluster with an earlier version stays open until you take it in again. On the
primary, run `ragon-admin node upgrade <name>` for a DGX Spark or Linux node, or
`ragon-admin node add` for a Windows node. One that already has the cluster's certificate closes when
you update it.

`ragon` on that computer finds the node and remembers it:

| Command | What it does |
|---|---|
| `ragon node list` | Every primary on the network by its cluster's name, another cluster than yours marked, the model each serves, and the address to paste into other tools. The other nodes of a cluster are not listed: `ragon` uses only the primary |
| `ragon login --primary <name or address>` | Sign in at that cluster. An address works on networks that block discovery. If you are signed in at another one, this replaces that sign-in, after a question |
| `ragon logout` | Sign out and forget the cluster; the next start looks again |

Of a cluster, `ragon` uses only the primary, and the primary shares the work among the nodes; see
[One address for all your machines](one-address.md). If the network has several primaries and
you have not signed in yet, `ragon` lists them and you pick one, once. It uses that one from then on
and sends nothing to another cluster until you sign in there instead; see
[One primary per computer account](accounts.md#one-primary-per-computer-account).

When a node advertises both Ethernet and Wi-Fi, discovery prefers a reachable Ethernet address
even if only Wi-Fi has an IPv4 address. A search for a remembered or named node gives the
advertised Ethernet address a short time to appear, then uses Wi-Fi if that address is unavailable.

If the model server of the one you use is stopped or still loading, `ragon`
says so instead of waiting.

When the node you use joins a cluster, `ragon` moves to that cluster's primary by itself. The same
goes for `ragon` started on a node of a cluster. If the primary is stopped, `ragon`, the desktop
app and the IDE extension say that they wait for it and why, use no other node, and go on by
themselves when it is back, also in the middle of an answer; stop them if you do not want to wait.
An address saved as `vllm_host` that is a node's leads to the primary too; one
given in `DREAMFERENCE_VLLM_HOST` is used as it is.

Over remote access the same holds: if the machine you joined is now a node of a cluster, `ragon`
uses the primary when that has remote access as well. If not, start `ragon` once on the cluster's
network, and ask the primary's owner for remote access to it.

Gmail in `ragon`, Night Shift (tasks run on the node, so `/night add` is refused on a client) and
`ragon-admin` work only on the node. The desktop app, `ragon-app`, uses the node's model.

## A second DGX Spark

Every DGX Spark is installed the same way, and works by itself until you pair it. In a cluster one of
them is the **primary**: it keeps the accounts, all clients connect to it, and it gives the other nodes
their work. It also manages them, with these commands on the primary:

| Command | What it does |
|---|---|
| `ragon-admin node list` | Every node on the network, the model each serves and its load |
| `ragon-admin node add <node>` | Pair with a node, once. It asks for that node's password one time and sets up a key that can only ask it for Ragon operations |
| `ragon-admin node status <node>` | That node's `ragon-admin status` |
| `ragon-admin node set <node> --model <key>` | Give that node a model and start it there; the node runs its own safety checks |
| `ragon-admin node start <node>` / `stop <node>` | Start or stop its model server |
| `ragon-admin node run <node> -- <command>` | Run a command there, in the current repository at its last commit. Its changes come back as a branch, `job/<id>` |
| `ragon-admin node jobs`, `logs <job>`, `cancel <job>`, `fetch <job>` | Follow, stop and collect jobs |
| `ragon-admin node upgrade <node>` | Take a node that was paired before 0.9.12 into the cluster. Until then it works as before; from then on it accepts only this primary |
| `ragon-admin node remove <node>` | Remove the node: its certificate stops working at once, its running answers move to other nodes, and the cluster's keys and certificates on it are deleted. Its projects, sessions and models stay. It asks first; `--yes` skips the question. A node that is off is removed too, and deletes them when it is back |
| `ragon-admin node remove <node> --local-only` | Undo the pairing with a node that is gone or was reinstalled, on this primary only |

A computer that only uses the cluster needs no pairing: it connects to the primary. Every node of the
cluster does. A job runs with a memory cap and a time limit (8 GB and 90 minutes unless you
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

## Pairing a node: the two new ways {#pairing-by-request}

There are two ways to pair a node: from the primary, or by a request from the new node. Both are
on by default. The first is for Linux nodes; a [Mac or Windows node](#pairing-request-mac-windows) can
use the second. To turn them off, set `node_pairing_v2 = false`
under `[features]` in `~/.config/dreamference/config.toml`:

```toml
[features]
node_pairing_v2 = false
```

With the switch off, `ragon-admin node push`, `node request` and `node approve` do not exist: pair
with `ragon-admin node add` or `node provision` as described above. Nodes that are already paired
stay paired whichever way it is set.

### From the installer on the new machine {#install-one-more}

On a new Linux machine the [installer](../get-started/installation.md#install-node) asks one question. **First machine** is
the normal install. **Add to my cluster** downloads no model and serves nothing on its own: the machine works for one you
already have, the **primary**.

1. The primary needs its first account. Neither machine may have the switch above turned off.
2. The installer lists the primaries on your network. Choose one, or type its address. If it finds none, it offers to
   make this the first machine instead.
3. An admin compares the code and approves it, as in [By a request from the new node](#by-a-request-from-the-new-node).
4. The primary then sends its model to the new machine.

If the pairing was not finished, run `ragon-admin node request` on the new machine. If the installer itself was stopped, run
it again: it goes on with your answer. The question needs a terminal: without
one (for example `curl … | bash` over a plain `ssh`) the machine becomes a first machine, so add machines from a script
with `ragon-admin node push`. A machine that Ragon has already set up is not asked again.

### From the primary, over SSH

For a new Linux node with SSH switched on. Run this on the primary, the node that keeps the accounts:

1. Connect once with `ssh <account>@<address>` and check the host key it shows. `node push` never
   accepts an unknown host key.
2. Install and pair the node:

```bash
ragon-admin node push <address> --user <account>
```

SSH asks for that account's password once, without showing it, and Ragon does not keep it. The
installer may ask for the `sudo` password separately. From then on the primary uses its own key,
which can only ask for Ragon operations. If the command is interrupted, run it again.

For several machines or a script, use an SSH key that the new machine already accepts, once per machine:

```bash
ragon-admin node push <address> --user <account> --identity ~/.ssh/<key>
```

A script also needs `sudo` without a password on the new machine. The node is installed without a
model; give it one with `ragon-admin node set <node> --model <key>`.

### By a request from the new node

The new node needs an SSH server on port 22: the primary logs in to it once to finish the pairing.

The installer does step 1 for you when you answer [**Add to my cluster**](#install-one-more).

1. On the new Linux node, run `ragon-admin node request`. Choose the primary from the list, or type its
   domain, address or [overlay](remote.md) name. The node shows a comparison code and waits for ten
   minutes at most; Ctrl-C cancels.
2. An admin compares the code with the one shown on the primary. **Approve only if they are the same.**
   No code is ever typed in.
3. The admin approves in one of these places:

| Where | How |
|---|---|
| Terminal | On the primary, signed in with `ragon login`, `ragon-admin node approve` lists each request: its ID, the node and the code. Then run `ragon-admin node approve <request ID>` |
| Admin | **Node pairing requests** on the Admin dashboard, then **Approve** |
| Telegram, Discord or Matrix | A paired admin gets a private message with the node and the code, and a button to approve |
| Signal | The same message; react to it with ✅ to approve |

After the approval the new node finishes the pairing by itself, and its command ends with "This machine
is now a member." `ragon-admin node list` on the primary now shows it.

If the command was stopped, or says that the primary could not log in or does not find the machine on
its network, run `ragon-admin node request` again on the new node. For ten minutes after the approval it continues the same request without asking
again; after that it offers a new one. A request that nobody approves changes nothing on either node.

At most five requests wait at once; the primary refuses more until one is approved, cancelled or
expires. KakaoTalk and WeChat cannot approve requests.

`node approve` renews an expired sign-in by itself. If it says that another `ragon` holds
`auth.json.lock`, run it again in a moment; a lock left by a crash is cleared after 30 seconds.

### A Mac or Windows node {#pairing-request-mac-windows}

The request works the same on these nodes, but the command is `ragon node request`. With the switch on,
the node installer offers it at the end, or makes it after the answer **Add to my cluster**. To run it yourself:

- **Mac:** in Terminal, as the user who installed the node: `ragon node request`.
- **Windows:** the primary logs in as the account `RagonJob`, so that account makes the request. The
  command asks for its password: `runas /user:RagonJob "cmd /k ragon node request --switched-on"`.

When the node runs as an installed service, the command can end with "The pairing is not complete": the
service takes its certificate only from the primary, which sends it within a day. To send it at once, run
`ragon-admin node certificates --renew` on the primary, then `ragon node request` again on the node.

If the Mac was already paired when you updated from an installer without a job queue,
remove it from the primary and pair it again from the intended Mac account. The new
pairing records which local account may submit jobs.

The installer can also switch SSH on for you, which the pairing needs. It asks first, and the answer is no
unless you agree; saying no leaves your SSH settings as they are.

| Node | To agree | To undo it later, at the machine itself |
|---|---|---|
| [Mac](mac.md#what-the-installer-does) | Answer `y` | `bash install.sh --role node --undo-remote-login` |
| [Windows](windows.md#ssh-for-pairing) | Type `yes` | `powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node -UndoSsh` in an elevated PowerShell, in the folder that holds `install.ps1` ([how to get it again](windows.md#ssh-for-pairing)) |

### A computer that only uses the node

A client needs no pairing. With the switch on, its first `ragon` opens the username and password form.
Press Esc at **Esc: other ways to sign in** to see the primary’s other choices.
See [First sign-in](accounts.md#first-sign-in).

### Undoing a pairing

Run `ragon-admin node remove <node>` on the primary. If the node does not confirm that it dropped the
key, the pairing is kept: run the command again when the node answers. Use `--local-only` only when the
node is gone, or was reinstalled without the key. If the node lost its record of the primary’s
signing key, it cannot verify the removal. The primary reports that the node did not leave and
keeps its pairing key. To make the node a primary of its own, run `ragon-admin node primary --self`
on that machine.

To move a paired node to another primary, run `ragon-admin node primary <new-primary>` on the node,
then pair it from the new primary. The change removes the old pairing and registers a service key
with the new primary. Choosing the same primary again keeps the existing pairing.

### What goes away in 0.9.13

`ragon-admin node add`, `ragon-admin node provision` and pairing a node through `ragon-admin remote
code` go away in 0.9.13. With the switch on, each still works and prints one line that names its
replacement. Nodes that are already paired stay paired, and joining the overlay with `ragon-admin remote
code` stays.

## Restarting a hung node

If a node stops answering, `ragon-admin node power-cycle <node>` switches its smart plug off and on
again. See [Away from home](remote.md#how-do-i-restart-a-hung-gb10-from-a-distance) for the setup.
