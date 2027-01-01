# Away from home

Use your node from anywhere: laptop, phone or another site, without opening a port on your router.

```bash
ragon-admin remote setup <the relay box's DNS name>     # on the DGX Spark, once
ragon-admin remote code                                 # on the DGX Spark: prints a code
ragon node remote join --code <the full code>           # on the laptop, same network
```

By default your DGX Spark is reachable only on your own network. Remote access lets your laptop, your
phone and machines at another site reach it from anywhere, without opening a port on your router.
It builds a private network (an *overlay*, run with [NetBird](https://netbird.io)) that the
DGX Spark itself controls. One small rented server, the *relay box*, helps devices find each other and
carries traffic only when two devices cannot connect directly. The relay box never holds a key of
the overlay and cannot read what passes through it: traffic between your devices is encrypted
end to end.

!!! note "What you need"
    - A DGX Spark already set up as a [node](connect.md#using-a-gb10-from-another-computer).
    - A small rented Linux server with a fixed public address, and a DNS name pointing at it
      (an "A" record, with any proxy of the DNS provider switched **off**). You must be able to
      log in to it with SSH by a key.
    - For the public certificates below: the domain's DNS at Cloudflare, and an API token that
      may edit that zone's DNS.

## How do I set it up?

If you have a [cluster](one-address.md), do this on its primary only. Away from home you use the primary as
you do at home, and the primary reaches the other nodes itself.

On the DGX Spark, once:

```bash
ragon-admin remote setup <the relay box's DNS name>
```

If `ssh <the DNS name>` does not log in by itself, add `--ssh <your SSH Host alias for the box>`.
The command sets up the control plane on the DGX Spark, installs and configures the relay on the box
over SSH, opens a tunnel from the DGX Spark to the box and joins the DGX Spark to the overlay. It needs
`sudo` once on the DGX Spark (for the trust store and NetBird's client), so run it at a terminal where
it can ask for your password; with `--yes` it never waits for one and stops at that step, saying
so. Run it again at any time to update. It never touches anything on the box that is not the
relay's.

Three options change what `setup` does: `--ca-scope <domain>` names the domain the node's new certificate
authority may sign under (by default the parent of the box's name); `--narrow-ca` remakes a wide authority
from an earlier release, limited to the box's and the relay's names, and reissues the certificates, so every
enrolled client must join again; `--box-only` deploys the box and stops, running nothing on this node (no
container, tunnel or `sudo`).

Check it:

```bash
ragon-admin remote status     # the box's services, the certificates, the tunnel and the peers
ragon-admin remote peers      # the devices that have joined
```

`ragon-admin remote revoke <peer>` removes a device: its key is forgotten at once and it can no
longer reach the DGX Spark. `ragon-admin remote remove` takes the relay and the tunnel down but keeps your
enrolments; add `--purge` to delete everything.

On a Mac or Windows primary, where `ragon-admin` is not installed, the same three steps are
`ragon node remote setup <the relay box's DNS name> [--ssh <alias>] [--ca-scope <domain>] [--narrow-ca] [--yes]`, `ragon node remote status`
and `ragon node remote remove [--purge] [--yes]`. They do what the `ragon-admin remote` commands do and
can be run again at any time. The box's name must be a DNS name: an IP address is refused. `remove` without
`--purge` keeps the control plane, the certificate authority and every enrolment; with `--purge` they go too,
and the authority is taken out of the machine's trust store.

Nothing in remote access stores an address for a device: `ragon` and `ragon-admin` find the DGX Spark by
its name in the overlay every time.

## How do I get certificates my phone trusts?

Devices must trust the DGX Spark's control plane. By default it uses a certificate from its own
authority, which `ragon` installs on your computers for you. An Android phone cannot use such
an authority (the NetBird app reads only the phone's system store), so give the box's name a public certificate
from Let's Encrypt instead:

1. Create an API token at Cloudflare that can edit DNS for your domain and save it, on the DGX Spark,
   in the file `~/.config/dreamference/cloudflare-token`, readable by you alone
   (`chmod 600`; a file others may read is refused). It is read from that file and never printed.
2. Try it against Let's Encrypt's test service first, then for real:

    ```bash
    ragon-admin remote certificate issue --staging     # a trial; nothing is served
    ragon-admin remote certificate issue
    ```

A daily timer renews it; nothing has to be restarted by hand.
The command also writes a DNS rule that lets only this DGX Spark obtain certificates for that name.
The name of the box then appears in public certificate logs, as every public certificate's name does.

Phones also need the *relay* to be trusted, because a phone behind a mobile network often can
only reach the DGX Spark through it. Give the relay its own name and certificate:

```bash
ragon-admin remote certificate relay --staging     # a trial; nothing changes on the box
ragon-admin remote certificate relay
```

The relay's name is `relay.` plus your domain's parent; `--name <name>` chooses another. To go
back to the DGX Spark's own certificates, run `ragon-admin remote certificate relay-off` and
`ragon-admin remote certificate off`. `ragon-admin remote status` shows each certificate's issuer
and the days it has left. If a renewal fails, the DGX Spark sends the owner a notice instead of failing
silently.

## How do I join a laptop on the same network?

Join is for computers that run `ragon`. On the DGX Spark, on your home network:

```bash
ragon-admin remote code          # prints a pairing code and waits for one computer
```

On the computer, on the same network:

```bash
ragon node remote join --code <the full code>
```

Copy the whole code, with the part after the dot. Both computers need the same Ragon version or a newer
one; if one is older, the join stops and says which to update.

It finds the DGX Spark, checks that it is the one that made the code, installs NetBird and the
certificate it needs, and joins. The code works for ten minutes and for one computer. From then
on `ragon` reaches the DGX Spark by its overlay name from anywhere. If several nodes answer, add
`--node <name>`.

## How do I add a phone?

Install NetBird's app on the phone and add a self-hosted server in it. It asks for the server's address and a
one-use setup key. On the DGX Spark, make them:

```bash
ragon-admin remote code --bundle-file ~/phone-join.json --ttl 2h
```

The file holds the server address (`management_url`) and the key (`setup_key`). Copy those two
values into the app, then **delete the file**: the key works once and expires after the time you
gave (at most 24 hours). On Android the public certificates above are all that is needed, and
nothing of ours has to be installed on the phone. An iPhone would need the node's own authority
installed as a profile and fully trusted; that has not been confirmed on a real iPhone yet.

Once the phone is in the overlay, the [web UI](../apps/web.md) can be opened at the DGX Spark's overlay name,
paired as usual.

## How do I join a machine at another site with one line?

For a computer or a second DGX Spark that is not on your network and has no `ragon` yet (a Linux machine
with `apt`), the DGX Spark writes a single command to a new file:

```bash
ragon-admin remote code --bundle-file ~/join-new-gx10.txt --join --ttl 12h \
    --name new-gx10 --ssh-user <the account on that machine>
```

`--name` is the machine's name in the overlay (one lowercase word), and `--ssh-user` is the
account to put in its `ssh` shortcut. Without `--ttl`, the line works for two hours; at most 24.
The line works **once** and then stops, spent or not, when the time is up. Send it to
yourself over an encrypted channel, such as Signal's Note to Self, and delete the file. On the new
machine, open a terminal, paste the line and give `sudo` its password. It installs NetBird
(after checking its checksum), joins the overlay and adds an `ssh` shortcut named `gx10-remote` to
reach your DGX Spark.

Anyone who reads the line before it is used can join, so treat it like a password and paste it
only into your own terminals.

A new DGX Spark joined this way can then be set up from your DGX Spark over the overlay, as in
[Setting up a node from far away](connect.md#setting-up-a-node-from-far-away).
Ragon 0.9.12 also has [two new ways to pair a node](connect.md#pairing-by-request), off by default. A node
that asks for the pairing itself can name the primary by its overlay name.

## Checking that a device reaches the DGX Spark {#how-do-i-check-that-a-device-reaches-the-gb10}

On the device you joined, away from your network:

```bash
netbird status                 # "Connected", and the DGX Spark listed as a peer
ssh gx10-remote                # a machine joined with the one-line command has this shortcut
ragon exec "say hello"         # on a computer that runs ragon: it finds the DGX Spark by its overlay name
```

On the DGX Spark, `ragon-admin remote peers` lists the device, and `ragon-admin remote status` shows
whether it is connected directly or through the relay box (a relayed connection works but is slower).
A phone is checked by opening the [web UI](../apps/web.md) at the DGX Spark's overlay name.

Once remote access is set up, `ragon-admin status` also shows a **Remote Access** row: the box's DNS
name, the overlay name and the tunnel's state. When only the box is set up it reads "box only" and
points at `ragon-admin remote status`. A node that never ran `ragon-admin remote setup` shows no row.

## Running sessions from another computer

Running and steering sessions on your primary from another computer is coming; see
[Sessions on the primary](remote-sessions.md).

**Voice in shared remote sessions** uses the Linux primary's model gate and is off until you
name a realtime provider that runs on that primary. It needs two settings on the primary. Turn on
[the `remote_sessions` switch](remote-sessions.md#what-the-remote_sessions-switch-covers), and name the
provider's port in your own configuration file, `~/.config/dreamference/config.toml`:

```toml
[remote_sessions]
realtime_port = 8166
```

`realtime_port` is the port on which the provider listens on `127.0.0.1` (8166 is only an example;
Ragon does not start a provider). The same setting in a project's `dreamference.toml` or on a secondary
node has no effect. The switch and the port are read when the server starts, so after a change run
`ragon-admin server stop` and then `ragon-admin server start` on the primary. This also restarts the shared session
server, which ends the sessions it holds. A value that is not a port number (1 to 65535, without
quotes) leaves voice off; `ragon-admin server start` then prints a line with the wrong value, and the client
shows "Remote realtime is disabled".

## What if it does not work?

- **`ragon node remote join` finds no DGX Spark:** the code is for a computer on
  the *same network* as the DGX Spark and lasts ten minutes. Off the network, use the one-line join above.
- **The one-line join says the line is spent or expired:** it works once and for at most 24 hours.
  Make a new one with `ragon-admin remote code --bundle-file … --join`.
- **The device joined but the node stays Connecting:** TCP 443 reaches NetBird management.
  When the devices cannot connect directly, ask the network administrator to allow outbound
  TCP 33080 to the relay box so it can carry data.
- **The device joined but cannot reach the DGX Spark:** run `ragon-admin remote status` on the DGX Spark; the
  tunnel, the box's services and the certificates must all show healthy. Run
  `ragon-admin remote setup <the box's DNS name>` again to repair them.
- **A phone refuses the server's certificate:** it needs the public certificates above, for both the
  box's name and the relay.
- **A device you no longer want:** `ragon-admin remote revoke <peer>`.

## Restarting a hung DGX Spark from a distance {#how-do-i-restart-a-hung-gb10-from-a-distance}

A smart plug that your DGX Spark's neighbour can reach on its network lets you cut power and restore
it remotely. This needs a plug with a local interface and no cloud (Shelly Plug S Gen3 or Plus Plug S have one) on the
DGX Spark's mains lead. Set it up first:

- Switch off the plug's cloud and outside access, keep it on your home network behind its router,
  and set its "power on default" to **on**.
- Check once, in person, that the DGX Spark starts by itself when power returns (its firmware's
  power-restore setting). If it does not, the plug alone cannot revive it.

On the computer that can reach the plug (on a machine at another site this is the *other* DGX Spark there; it
acts for it), name the plug and say which node it powers:

```bash
ragon-admin node power-config plug new-gx10-plug --host <the plug's host name>
ragon-admin node power-config node new-gx10 --plug new-gx10-plug
ragon-admin node power-config show
```

On a computer that cannot reach the plug itself, add `--via <the node that can>` to the second
command. Then:

```bash
ragon-admin node power-cycle new-gx10       # off for 20 seconds, on, then waits up to 10 minutes
```

`--off-seconds` and `--wait-minutes` change the times. It refuses to cut the power while the node
still answers; `--force` overrides that. It checks the plug's state after each step and, if it
cannot switch the plug back on, says so loudly so that you can do it by hand. Cut one node at a time:
a second `power-cycle` is refused until the first node's plug is back on. The plug and node names
are kept in `~/.config/dreamference/node-power.json`.

## Cloud tasks on your primary

`ragon cloud` runs background coding tasks as isolated jobs on your own primary rather than on
a vendor's servers. The other nodes only compute the model and refuse a task. Tasks need a Linux
primary: one on macOS or Windows refuses a task when you submit it, because the sandbox there is not proven yet. See [what the primary needs](#what-the-primary-needs-for-cloud-tasks) first. Then build
the image tasks run in, turn cloud tasks on and register an environment on the primary:

```bash
ragon-admin cloud image
ragon-admin cloud on
ragon-admin cloud environments add my-app https://forge.local/team/my-app.git
ragon-admin cloud status
```

`cloud on` also starts a small timer that picks up waiting jobs and hands over finished
results every 15 seconds: a user timer (`ragon-cloud-consumer.timer`) on Linux, a launchd agent
(`ai.ragon.cloud-consumer`) on a Mac. `ragon-admin cloud tick` does one round by hand. From any signed-in client, submit a task, close the client, and inspect or apply
the diff when you return:

```bash
ragon cloud exec "fix the flaky parser test"
ragon cloud list
ragon apply <task_id>
```

To run several attempts of a cloud task or to include uncommitted changes, turn on
[the `remote_sessions` switch](remote-sessions.md#what-the-remote_sessions-switch-covers) on the
primary. While it is off, a task with uncommitted changes is refused with a message that says so; it
never starts without them.

`ragon cloud exec --attempts 2` runs the task twice, up to four times. `ragon cloud` opens the task
list; in a task with several attempts, Tab and Shift+Tab move between them. While the switch is off,
only the first attempt is shown.

Set `CODEX_STARTING_DIFF` to a Git patch against the target branch when running
`ragon cloud exec`. The patch can be up to 128 KiB within the request size limit. The primary applies
it in the isolated checkout before setup and execution. The returned diff contains the changes made
after that starting patch. If the task also edits a file you changed locally, stage your local
version before using `ragon apply` so Git's three-way apply can use it.

When a messenger bridge is enabled (`sync_notices_to`), a short notice arrives when the task
finishes.

Each member's stored tasks, prompts and results together, are limited to 16 MB. The member's oldest
finished tasks are dropped to make room; a result too large to fit ends the task as failed.

No task starts while the primary is under maintenance. A task that a node still held when the primary
was upgraded finishes there and is reported as before.

### What the primary needs for cloud tasks

A task runs in a container, started by the account Ragon runs under: no root, no system service and
no sudo rule. The primary needs:

- a container runtime that account can use. Ragon takes `podman` when it answers, and otherwise the
  Docker that Ragon's own containers use, so a DGX Spark needs nothing more. Where neither is usable,
  an administrator installs podman once with `sudo apt install podman`; it runs without root.
  Ubuntu 24.04 lets a program make user namespaces only with an AppArmor profile for it
  (`kernel.apparmor_restrict_unprivileged_userns` is `1`). Podman's profile comes with Ubuntu, and
  Docker needs none: leave that setting on;
- the task image. `ragon-admin cloud image` builds it from the installed `ragon`, and downloads
  Ubuntu 24.04 and a few packages for it. This is the only step that uses the internet; `--base`
  names another base image, for example one from your own registry. Build it again after an update of
  Ragon, so that tasks run the new version.

`ragon-admin cloud on` tries all of this with a trial container. If something is missing, it says what
and leaves cloud tasks off. While they are on, `ragon-admin cloud status` does the same check and
lists what is missing under `missing`; while they are off it starts nothing, and `missing` is `null`.
If the runtime or the image is gone when a task arrives, the task ends at once and says what to do.

Each task gets a container of its own, with no network at all: it cannot reach the internet, your
network or the primary's other services, so a setup script cannot download packages. Its only way
out is a relay to the primary's gate, and there only the model calls. The relay signs them in with a
token made for that one task: the token stops working when the task ends or reaches its time limit,
and works for nothing but model calls. The task itself gets neither that token nor the primary's own
credentials. Where its container cannot be started, the task fails: it never runs on the primary
itself.

A step of a task may take 30 minutes and print 16 MB. If the primary restarts during a task, the timer
ends what is left of it, removes its files and marks the task as failed. Each running task keeps 16 MB
of disk space free for its result, so that a full disk does not lose a finished diff. If there is no
room for that, the task does not start and says that the disk is full. A task's files stay until its
container is gone and its result is stored; the timer tries again until then. A diff of up to 8 MB can
still be too large for the task's report: the task then ends as failed, and the primary keeps the diff
as a file for at least 7 days from the moment the task shows as failed. If a result cannot even be
written to the disk, the task ends as failed too, and its checkout stays for 7 days. The task's error
message names the file or the checkout.

### From a phone

The primary's web server has a small page for a phone: it lists your sessions, attaches to one,
answers its approvals and starts a cloud task. It is off until you switch it on, on the primary:

```bash
ragon web phone on      # switch the page on and show where to open it; `off` switches it off
```

Open `/phone` at the address of your [Web UI](../apps/web.md) and sign in with your Ragon account. To
start a cloud task, enter the environment's id from `ragon-admin cloud environments list` and run `ragon login`
on the primary once with the same account: the page sends the task with the primary's own sign-in, not
with the phone's, and the primary renews that sign-in when it has expired.

Over the internet the page stays closed unless you also create `~/.ragon/web/phone-internet`. Anyone
who can sign in to your account can then do from there what they can do at home, approvals included.

If the primary's gate does not listen on port 8000, name its address on that machine:

```bash
ragon web phone on --primary 127.0.0.1:8100     # `--primary default` goes back to port 8000
```

## What does this change about privacy?

The relay box sees that devices connect and, when it carries traffic, how much, but not the
contents. The control plane's public certificate puts the box's name in public certificate logs.
The control plane runs on your DGX Spark, not on NetBird's servers. See
[Privacy & security](../reference/privacy.md).
