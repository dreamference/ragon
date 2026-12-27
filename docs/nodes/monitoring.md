# Node monitoring

Your node checks its own health, so you see a problem (model server, memory, disk, GPU, services, certificates) before it stops your work. It only reports; it changes nothing, and the results stay on the node.

```bash
ragon-admin monitor status
```

## Where to see it

**From a terminal**, on the node:

```bash
ragon-admin monitor status          # the node's state and its checks
ragon-admin monitor status --json   # the monitor's JSON, unchanged
```

`status` prints the node's state (`ok`, `degraded` or `down`) and each check with its state and a short reason. It takes one sample when it runs; it shows no history.

**In a browser**, signed in with the account that `ragon web` serves: it has a status page at `/status`. It shows the node's state and its checks, one per line, with the same state and reason as the terminal. The page reads `/api/monitor/status`, which returns the JSON of `monitor status --json`. The monitor's answer is reused for 10 seconds, however many pages ask. A browser that is not signed in sees nothing at these addresses, as with the rest of `ragon web`.

**In the desktop app**, a status chip beside the model chip shows the node's state, coloured by it. Clicking it opens the status page. The chip reads the node the app is using, so a client shows its own node's health.

## How it runs

`ragon-admin node enable` installs the monitor as the user service `ragon-node-monitor.service`, with a
small memory limit. It samples the checks at fixed intervals and writes them to a local database:

```text
~/.local/share/dreamference/monitor/node/monitor.sqlite
```

It has no network access of its own and cannot restart or power off anything.

## History, several nodes and alerts

- **Stored history and Dashboard charts**: read stored check series from a terminal with `ragon-admin monitor history` (`--window 30m`, `6h`, `2d`, or `--item <name>`), or see CPU, memory, GPU, power and model-server charts in [Admin mode](../apps/admin.md) (**Admin › Dashboard**).
- **Power, reboot and model-port checks**: the monitor records unexpected reboots and power events and verifies model-port reachability alongside local unit health.
- **Fleet monitoring (`fleet.toml`)**: inspect and validate paired nodes and clients with `ragon-admin monitor fleet show` and `ragon-admin monitor fleet check`, surfaced across nodes on **Admin › Dashboard**.
- **Health pull (on by default)**: a node writes a versioned health snapshot and the primary asks each paired node for it every 20–30 seconds, over the pairing it already has; no port is opened. `node_health = false` under `[features]` in `~/.config/dreamference/config.toml` switches it off on that machine. A node on an older version keeps working and shows no measurements.
  - **State**: the primary keeps one state per node, *healthy*, *degraded*, *down* or *unknown*, with one reason and a next step. A dead model server or service is *down*. Memory pressure, a full disk, an older Ragon than the primary's, or three slow answers in a row make a node *degraded*. After two missed reports a node is *unknown*. It is *healthy* again after two good reports.
  - **Nodes page**: Admin's Nodes page shows the state, the reason and the next step of each paired node.
  - **Messengers**: the Signal, Telegram, Discord and Matrix bridges send these notices to each bound admin's own chat.
  - **Speed**: slow means less than half of what this release measured on the same kind of machine, for one conversation at a time. A kind that was not measured is not judged, and neither is a node whose model server does not report its decode time.
  - **Notices**: one when a problem starts and one when it has been gone for ten minutes. In the quiet hours only a dead model server, a failed repair or a node that cannot be reached is sent. The rest waits for one message afterwards, without what has mended itself.
  - **History**: seven days on the primary, in at most 400 MB. When space is short the oldest part goes first.
- **Service repair (on by default)**: the same switch on the primary (or on a single Linux node) lets the monitor start its own web server and chat bridge (`ragon-web.service`, `ragon-chat.service`) again when systemd has given up on one of them.
  - **Tries**: it waits 15, 30 and 60 seconds before the first, second and third try and then stops with one "repair failed" notice; ten minutes without a failure close the incident. While an incident is open, `ragon-admin monitor status` and Admin show it.
  - **What it leaves alone**: a service that you stop (`ragon web stop`, `ragon chat stop`) or disable, a paired node's services (they are reported only), and a failed Signal bridge (reported only). It starts a service only from the unit that Ragon wrote, without drop-in files, and the chat bridge only while the web server runs, because the bridge would start the web server itself. The reason for anything it does not start is in the status line. It never starts a model, removes a cache or stops running work.
  - **Notices**: they go out like the other admin alerts, and not at all when the alert settings send no kind of alert to the phone. In the quiet hours only "repair failed" is sent; the rest waits until they end, and a service that is mended by then is not mentioned.
  - **Audit**: each try is one `service.restart` line in Admin's audit.
  - **Damaged record**: the tries are kept in `repair.json` and `repair.lock` in `~/.local/share/dreamference/monitor/node`, one record for every monitor of the account. If one of the files is damaged, missing or an older copy, repair stands still and the status says so. Keep both files; `ragon-node-monitor repair-reset` starts a new record.
- **Admin messenger notices**: when a paired admin bridge (Signal, Matrix, Telegram or Discord) is enabled, state transitions on the node or fleet send concise notices automatically.

## Where to look when a check is not `ok`

1. Run `ragon-admin monitor status`; the line for the check gives the reason.
2. Check the service with `systemctl --user status ragon-node-monitor.service`.
3. For the model server, see [Models](../models/overview.md); for the admin commands, see [ragon-admin](../reference/admin.md).
