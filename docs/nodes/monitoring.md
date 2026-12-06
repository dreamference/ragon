# Node monitoring

A Ragon node watches itself. The node monitor, `ragon-node-monitor`, checks the model server, the gate in front of it, memory, disk, the GPU, the services Ragon runs and the node's own certificates and keys. It reports what it finds; it does not change anything on the machine. Everything stays on the node.

## What you can look at today

**From a terminal**, on the node:

```bash
ragon-admin monitor status          # the node's state and its checks
ragon-admin monitor status --json   # the monitor's JSON, unchanged
```

`status` prints the node's state (`ok`, `degraded` or `down`) and each check with its state and a short reason. It takes one sample when it runs; it shows no history.

**In a browser**, on a paired device: `ragon web` serves a status page at `/status`. It shows the node's state and its checks, one per line, with the same state and reason as the terminal. The page reads `/api/monitor/status`, which returns the JSON of `monitor status --json`. The monitor's answer is reused for 10 seconds, however many pages ask. A device that is not paired sees nothing at these addresses, as with the rest of `ragon web`.

**In the desktop app**, a status chip beside the model chip shows the node's state, coloured by it. Clicking it opens the status page. The chip reads the node the app is using, so a client shows its own node's health.

## How it runs

`ragon-node-monitor` runs as the user service `ragon-node-monitor.service`. `ragon-admin node enable` installs and enables the unit, with a small memory cap and a watchdog. The service samples the node's checks at fixed intervals and writes the samples to a local database:

```text
~/.local/share/dreamference/monitor/node/monitor.sqlite
```

The monitor reads the node's state from the machine and from the model server's own counters. It has no network access of its own, no message channel and no way to restart a unit or power-cycle the machine.

## History, fleet monitoring and messenger alerts

<strong class="new-0910">New in 0.9.10</strong> 0.9.10 is coming on 20 December 2026; until it is tagged, the release installer installs 0.9.9.2.

- **Stored history and Dashboard charts**: read stored check series from a terminal with `ragon-admin monitor history` (`--window 30m`, `6h`, `2d`, or `--item <name>`), or view live CPU, memory, GPU, power and model-server history charts in [Admin mode](../apps/admin.md) (**Admin › Dashboard**).
- **Power, reboot and model-port checks**: the monitor records unexpected reboots and power events and verifies model-port reachability alongside local unit health.
- **Fleet monitoring (`fleet.toml`)**: inspect and validate paired nodes and clients with `ragon-admin monitor fleet show` and `ragon-admin monitor fleet check`, surfaced across nodes on **Admin › Dashboard**.
- **Admin messenger notices**: when a paired admin bridge (Signal, Matrix, Telegram or Discord) is enabled, state transitions on the node or fleet send concise notices automatically.

## Where to look when a check is not `ok`

1. Run `ragon-admin monitor status`; the line for the check gives the reason.
2. Check the service with `systemctl --user status ragon-node-monitor.service`.
3. For the model server, see [Models](../models/overview.md); for the admin commands, see [ragon-admin](../reference/admin.md).
