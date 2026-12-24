# Join or start a cluster

A cluster is one primary, which keeps the accounts, and the nodes that follow it. This page is about a
machine that changes sides: a primary that becomes a node of another cluster, or a node whose primary
is gone and that becomes a primary itself. Joining this way is for Linux nodes. A Mac or Windows node can
become a primary, but only one that works alone.

Nothing is deleted in either case. What the machine kept as a primary is moved into an archive on the
same machine, and you can export it.

## Make this machine a node of another cluster

1. If this machine is a primary with nodes of its own, remove them first with
   `ragon-admin node remove <name>`: a node follows one primary.
2. On the primary you want to join, the switch from
   [Pairing by request](connect.md#pairing-by-request) has to be on. This machine does not need it.
3. On this machine, in a terminal:

```bash
ragon-admin node join
```

Choose the primary from the list, or give its name, its cluster's name or its address:
`ragon-admin node join ragon.local`. It is asked at port 443, then at port 8000 if it has no
[door](one-address.md) yet; with a port, as in `<address>:<port>`, only there. If
this machine has accounts, the command names them and asks before it goes on; `--yes` skips that
question. It then shows a code, and an admin of the other cluster approves the request as in
[By a request from the new node](connect.md#by-a-request-from-the-new-node).

Until the approval nothing changes here. After it, the accounts, groups, users' folders and the
service key of this machine are moved into the archive, and the machine follows its new primary. If
the last step fails, or the machine is switched off in the middle of it, everything is put back: at
once, or when the machine starts again. If the command alone was stopped, run it again: until then
nobody can sign in.

People who had an account on this machine need one on the new primary; accounts are not moved over.
Your own sessions and projects stay where they are, and so do the home folders of further accounts in
`/var/lib/ragon-accounts`; an export of the archive has a copy of those homes.

## Make a node a primary

When the primary of a node is gone for good:

```bash
ragon-admin node become-primary
```

The node becomes a primary with no accounts and no nodes, under the name its cluster had. The old
primary can no longer run anything on it. Create the first account next, as the command tells you;
that account is the admin.

- The cluster's name is refused while another machine on the network still answers to it. Choose
  another with `--name <name>`.
- A node paired with `node add` or `node push` does not know its cluster's name and takes its own; give the
  old one with `--name`.
- `--yes` skips the question, and is needed in a script.
- If the command was stopped in the middle, run it again: it does what is left.

If the old primary has a backup, restore that instead: this command does not bring its accounts back.

## Archives

```bash
ragon-admin node archive list
ragon-admin node archive export <archive> --out <file>
```

The export is one `.tar.gz` file with the users, the groups, the users' folders and, below `homes/`,
the home folders of further accounts with their sessions. Those homes can only be read by root, so the
command may ask for your password; `--without-homes` leaves them out and says whose they are. If
anything else is missing from the archive, nothing is exported and the command names it. The file gets
its name when it is whole, so an export that was stopped can be run again. Its `users.json`
holds password and key hashes, so keep the file private; `ragon-admin node user import users.json` adds
those users on another primary. The archives are in `~/.local/share/dreamference/cluster-archives`; only your
own user can read them, and Ragon never removes one.
