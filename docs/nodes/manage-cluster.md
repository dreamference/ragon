# Manage a cluster

This page is for the admin of a cluster. It explains the state of each node, what to do when a node gets
no requests, how to take a node out for a while and how to limit sessions. For what a cluster does for the
people who use it, see [One address for all your machines](one-address.md).

The controls are in the [Web UI](../apps/admin.md) of the primary: sign in as an admin and open
**Admin → Nodes**. The table has one row for each machine, the primary included:

| Column | What it shows |
|---|---|
| **State** | Whether the node gets requests, and why not. See [the states](#states) |
| **Version** | The version of Ragon on it |
| **Sessions** | The sessions that run there now, and how many requests it can run at once |
| **Session cap** | A lower limit that you set. See [Limit sessions](#limit-sessions) |
| **Last error** | The last failure and its time. A failed request or check stays here after the node has recovered; a failed self-test goes when the node passes |

## What the states mean {#states}

Only a node that is **Ready** gets new requests.

| State | What it means | What to do |
|---|---|---|
| **Ready** | It takes requests | Nothing |
| **Self-test running** | It has not passed its [self-test](#self-test) yet. It may also be off, still loading its model, or used by a job | Wait; the row says what it waits for |
| **Held out** | It failed its self-test, or its version or model does not match the primary's | See [A node is held out](#held-out) |
| **Draining** | You drained it, or a job such as a benchmark or Night Shift holds it. Its running answers finish | Select **Undrain** if you drained it. After a job it comes back by itself |
| **Down** | It does not answer, or its model server does not | Check that it is on and connected, then run `ragon-admin status` on it |
| **Certificate not accepted** | The node or the primary refuses the other's certificate | See [A certificate is not accepted](#certificate) |
| **Not paired** | You removed it, but it has not confirmed that it deleted the cluster's keys | Switch it on and connect it, so that the primary can ask it again. If the row names files instead, delete those on the node yourself |
| **Not paired yet** | An older release paired it. It works as it did before the update | Update Ragon on it, then select **Pair**. A Mac or Windows node may show **Add again** instead: its old pairing does not name this primary. Select it, and run the command that it shows on the primary |
| **Unknown** | The primary's model server does not report the nodes | Run `ragon-admin status` on the primary |

The primary checks each node every 3 seconds. A node that stops answering is **Down** after two failed
checks, and **Ready** again after three good ones. You do not have to bring it back yourself.

## The self-test {#self-test}

A node gets its first request only after it has passed a test. The test runs by itself: after pairing, and
again when the version or the model changes, on the node or on the primary. It checks that:

1. the node runs the same version of Ragon as the primary;
2. it serves the same model as the primary, in a build that Ragon ships;
3. it can write a short answer;
4. it writes at least half as fast as the primary's own model. If the primary's speed has not been measured
   yet, for example because it was busy, this point is left out.

A node that others are using, or that a job holds, is tested later. A new node on which nothing runs gets
the primary's model by itself; copying it takes a while.

To see the results in a terminal, on the primary:

```bash
ragon-admin node check
```

The command also tests the nodes that are due. Without it, the primary does that about every minute. If the
command only says "The nodes are being looked at already.", that check is still running: try again a little
later.

## A node is held out {#held-out}

The Nodes page and `ragon-admin node check` both give the reason. The command shows it as one word:

| Reason | What to do |
|---|---|
| `version` | [Update the machine](../get-started/updating.md#update-a-node) that has the older version |
| `model` or `build` | Give the node the model of the primary: `ragon-admin node set <node> --model <key>` |
| `generation` | The test answer was wrong or did not arrive. Run `ragon-admin status` on the node |
| `speed` | The node is less than half as fast as the primary. Look for other programs that use it |

After a change of the version or the model, the next check tests the node again. That is usually within a few
minutes; it takes longer while another check is running or the node is in use. After a wrong answer or a slow
one, the next test is 10 minutes later at the earliest. There is no button that lets in a node that has not
passed.

**When you update a cluster**, update the primary and all nodes on the same day. After the primary has the
new version, each node is held out until it has that version too. Until then the primary answers with its
own model, and answers may have to wait.

## A certificate is not accepted {#certificate}

On the primary, look at how long the certificates last, then renew what is due:

```bash
ragon-admin node certificates
ragon-admin node certificates --renew
```

## Drain a node

Drain a node before you update it, restart it or use it for something else.

1. On **Admin → Nodes**, select **Drain** in its row and confirm.
2. Wait until **Sessions** shows 0. Answers that are running finish; the next request of each session goes
   to another node.
3. Do your work.
4. Select **Undrain**. The node takes requests again when it is ready.

A drained node stays drained after a restart, until you select **Undrain**. The primary cannot be drained.

To take a node out for good, use [`ragon-admin node remove`](connect.md#undoing-a-pairing).

## Move the primary

With every node online, open **Admin → Nodes → Move the primary** and choose the replacement.
The move carries the accounts and company sign-in setup together. When it finishes, Admin confirms
that the setup was carried over. Open Admin on the new primary to continue.

## Limit sessions

Both limits are on **Admin → Nodes**. They count from the next request on and stop no running answer. A
request over a limit waits for two minutes at most.

- **Session cap**, in the row of a node or of the primary: how many requests that machine runs at once. A
  session with sub-agents can run several, so 2 does not always mean two sessions. You can only go lower
  than what its hardware carries. Leave the field empty to go back to that number.
- **Sessions per user**: how many sessions one user can run at the same time, on all machines together. A
  session and its sub-agents count as one. Leave the field empty for the default: 4 in a cluster. A
  single machine has no limit by default, but once you set its **Session cap**, the default is 4 there too.

### Agent runs

**Admin → Settings → Server** has the field `maxAgentRuns`: how many runs that start without a person at
the keyboard may run on the primary at the same time. These are cloud tasks and automations. Runs over
the limit wait and start in the order in which they came. A cloud task that finds no place within a day
ends as an error. 0 leaves the number to the free memory, which can also hold runs back below your limit.
A lower limit stops no run; it counts from the next start.

Night Shift has [its own settings](../night-shift/overview.md), but its running tasks count here too.
