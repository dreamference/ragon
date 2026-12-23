# Sessions on other nodes

!!! warning "Coming: choosing between several nodes"
    In 0.9.11 a normal installation does not spread sessions over your nodes. `ragon --remote` runs the
    session on the primary you are signed in to, and `ragon agents --remote` lists the sessions of that
    node; without `--remote`, `ragon agents` lists the sessions of the computer you are on. The
    sections on choosing a node and on one list for all nodes describe how it is meant to work; no command
    sets it up yet. Model requests are not shared out either: each goes to the model of the
    node that receives it. To have `ragon` on a client use the model of another node, run
    `ragon node use <name>`; that does not change where `ragon --remote` goes
    ([Using a node from another computer](connect.md)).

`ragon --remote` runs a session on your **primary** (the node you sign in to), and you can drive a session on one machine from another. Cloud tasks, which run in the background on your nodes, are in [Away from home](remote.md#cloud-tasks-on-your-nodes).

Start a session on the primary with `ragon --remote`; sign in first with `ragon login` ([Accounts](accounts.md)).

## Where does my session run?

Once several nodes are set up for it, the primary is meant to place every session. It picks, in this order:

1. the node you chose for this one session;
2. otherwise the node you used last, if it is up;
3. otherwise the least loaded node that serves your model.

Show where your next session goes, and why:

```bash
ragon node remote place
```

It lists the nodes you may use, each as ready, busy, full or model not up, with its load and free memory. To change it:

```bash
ragon node remote place <node>     # your next session goes to that node
ragon node remote place --auto     # the primary takes the least loaded node instead of the last one
ragon node remote place --clear    # drop a pending choice
```

A choice lasts two minutes; the node you then get stays your last node, so later sessions stay there. `ragon --remote --node <node>` names a node for one session directly (`--node auto` takes the least loaded). You see only the primary's certificate whichever node runs the session.

If the primary does not answer within 20 seconds, a bare `ragon --remote` stops with a message that names the node and suggests checking that the primary is up, or naming another with `--node <node>`; it does not wait for it. While the node answers but its model server is still loading, it waits and shows the progress. A node you name by its address still takes you in with the sign-in it has cached; with nothing cached it answers "authentication server unreachable".

## One list for all nodes

Not in a normal 0.9.11 installation yet (see the note at the top). The primary is meant to show your sessions from every node in one list, so `ragon agents --remote` (and any app that lists sessions) is complete wherever each session runs. Opening a session sends you to the node that holds it; new sessions are placed as above. Approval prompts from several clients keep the usual rule: the first answer wins.

## Driving a session from another machine

Remote control links a machine to the primary so that another device can work in its sessions. On the machine that hosts the session run `ragon remote-control`. A machine on which `ragon` is not installed runs Codex's `codex remote-control` through `ragon relay-forward`, which carries it to the primary (`--port` and `--to https://<primary>:8000` change the defaults). Everything goes through your nodes; nothing goes to a vendor.

Only the **account that owns the host** can drive it: the terminal client, the [web UI](../apps/web.md) and the phone page all drive a linked host the same way, and a paired host becomes your first placement choice while it is linked.

An **administrator** may *watch* another account's linked host, read-only, to help:

```bash
ragon --remote <primary address> --watch <host id>
```

A watch is read-only: the administrator sees the account's threads and progress but cannot change anything. Each watch writes an audit line on the primary.
