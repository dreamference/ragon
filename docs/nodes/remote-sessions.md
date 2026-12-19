# Sessions on other nodes

With more than one node, your **primary** (the node you sign in to) decides where each session runs, lets one client see every node's sessions, and lets you drive a session on one machine from another. Cloud tasks, which run in the background on your nodes, are in [Away from home](remote.md#cloud-tasks-on-your-nodes).

Start a session on the primary with `ragon --remote`; sign in first with `ragon login` ([Accounts](accounts.md)).

## Where does my session run?

The primary places every session. It picks, in this order:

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

If the primary is down, a bare `ragon --remote` waits for it and says so. A node you name by its address still takes you in with the sign-in it has cached; with nothing cached it answers "authentication server unreachable".

## One list for all nodes

The primary shows your sessions from every node in one list, so `ragon agents` (and any app that lists sessions) is complete wherever each session runs. Opening a session sends you to the node that holds it; new sessions are placed as above. Approval prompts from several clients keep the usual rule: the first answer wins.

## Driving a session from another machine

Remote control links a machine to the primary so that another device can work in its sessions. On the machine that hosts the session run `ragon remote-control`. A machine on which `ragon` is not installed runs Codex's `codex remote-control` through `ragon relay-forward`, which carries it to the primary (`--port` and `--to https://<primary>:8000` change the defaults). Everything goes through your nodes; nothing goes to a vendor.

Only the **account that owns the host** can drive it: the terminal client, the [web UI](../apps/web.md) and the phone page all drive a linked host the same way, and a paired host becomes your first placement choice while it is linked.

An **administrator** may *watch* another account's linked host, read-only, to help:

```bash
ragon --remote <primary address> --watch <host id>
```

A watcher reads stored threads and live progress. It cannot send input, answer an approval, write a file or run a command, and cannot resume a thread. The primary writes an audit line when the watch starts and one when it ends (reason, and the threads read); both appear in the Admin audit ([Admin](../apps/admin.md)). A watch ends by itself, with the reason `revoked`, within about a minute of the account losing its administrator role. An API key or service account cannot watch.
