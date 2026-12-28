# One address for all your machines

Put your machines in a cluster and use them as one. You connect to one of them, the **primary**, and it
shares the work among the others.

On another computer in the same network:

```bash
ragon
```

`ragon` finds the primary by itself. In a browser, open `https://ragon.local`.

This part of Ragon 0.9.12 is called FrontDoor. There is nothing to switch on. A single machine is a
primary without nodes: it has the same address and works as before.

## Which address do I use?

| You use | What to do |
|---|---|
| The terminal, the desktop app or an editor | Nothing: they find the primary |
| A browser on the same network | Open `https://ragon.local` and sign in |
| Another tool with an API key | Use `https://ragon.local/v1` (see [below](#the-api-address-has-changed)) |
| Any of them, away from home | Set up [remote access](remote.md) on the primary |

- **Another name:** `ragon.local` is the name unless the admin chose another. `ragon-admin node door` on
  the primary shows it.
- **A certificate warning in the browser:** the primary signs its own certificate.
  [Trusting the node's certificate](accounts.md#trusting-the-nodes-certificate) shows how to make your
  computer accept it.
- **A Mac or Windows PC that runs the model by itself** does not have this address. Use its own; see
  [Apple silicon Mac](mac.md#on-your-local-network) and [Windows](windows.md).
- **Several clusters on one network:** `ragon node list` shows the primary of each. You use the one you
  are signed in at; `ragon login --primary <name>` signs in at another one instead.

## Where does my request go?

In a cluster, the primary chooses a machine for each request:

1. A conversation goes back to the machine that worked on it last, so the next answer starts sooner.
2. A new conversation goes to the machine with the least work. The primary's own model comes last.
3. If every machine is full, the request waits at the primary, for two minutes at most.

One person can have 4 sessions running at a time; an admin can change that number. If the wait was too
long, you see one of these messages:

| Message | What to do |
|---|---|
| "All nodes are busy." | Try again later |
| "You already have 4 sessions running" | Wait until one of your sessions has finished |

## What stays on which machine?

- **Your files and commands** stay on your computer. When you work in the primary's web page or with
  `ragon --remote`, the session edits files and runs commands on the primary.
- **Accounts, API keys and settings** are on the primary only.
- **The other nodes** only run the model. The primary sends them your prompt over an encrypted
  connection, without your name, your sign-in or your API key.

## What happens when a machine stops?

- **A node:** the primary gives the request to another machine. If the answer had already begun, the
  terminal asks again by itself; another tool gets an error and has to send the request again.
- **The primary:** `ragon` tells you that the primary does not answer. It does not use another node instead.

## The API address has changed

| | Address |
|---|---|
| Before 0.9.12 | The machine's own name or address with port 8000 |
| From 0.9.12 | `https://ragon.local/v1` |

The same API keys work at the new address. A tool also has to trust the primary's certificate:
[API keys](accounts.md#api-keys) has the lines for that.

Port 8000 of the primary keeps answering, so you can move your tools one by one. When all of them use the
new address, an admin can close the old port to other computers. Closing it restarts the primary's gate and
cuts off the answers that are still running, so wait until nobody is working. On the primary:

```bash
ragon-admin node door --close-model-port
```

## Add a machine

An admin adds a machine from the primary, or the new machine asks to join; see
[Pairing a node](connect.md#pairing-by-request). A machine that already has accounts joins with
[`ragon-admin node join`](clusters.md#make-this-machine-a-node-of-another-cluster). Both work with the old
port closed too: the new machine asks at the new address first.

The admin's page is [Manage a cluster](manage-cluster.md): the state of each node, drain and limits.
