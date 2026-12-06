# Admin mode

<p><strong class="new-0910">New in 0.9.10</strong> 0.9.10 is coming on 20 December 2026; until it is tagged, the release installer installs 0.9.9.2, where node administration runs from the terminal with <code>ragon-admin</code>.</p>

**Admin** is the third top-bar view (**Ask / Work / Admin**) in [`ragon web`](web.md) and the [desktop app](desktop/use.md). It gives accounts with the `admin` role one screen to inspect and operate a single node or a paired fleet without opening an SSH session on each machine.

## Access, confirmation and durable jobs

- **Admin accounts only.** The **Admin** switch appears only when the signed-in Ragon account holds the `admin` role on the primary node ([Accounts](../nodes/accounts.md)). Every action checks that role live against the primary before anything runs.
- **Typed policy and command preview.** Every button maps to a declared entry in Ragon's shared `policy.json` (`adminActions`) rather than a free-form shell command. **Show command** previews the exact `ragon-admin` operation an action runs.
- **Step-up confirmation.** Destructive actions (`danger`) — and `risky` actions sent over the remote overlay — ask for the account password again (`This action needs your password again.`), and node-wide destructive actions require typing the target node's name.
- **Durable jobs.** Long-running operations (starting or restarting a model server, running a fleet action, cleaning storage, creating a backup or support bundle, updating a node) run as queued background **Jobs** with live output lines, status tracking and **Cancel job**, surviving browser refreshes or window closes.

## Areas in Admin mode

| Area | What it shows and controls |
| --- | --- |
| **Dashboard** | Fleet summary cards, per-node health (`Online`, `Degraded`, `Offline`), stored history charts (CPU, memory, GPU, power and model server), node tags (**Add tag** / **Remove tag**) and **Run on fleet**. |
| **Jobs** | Running, queued, finished and cancelled admin jobs per node, with live log output. |
| **Server & Models** | **Model Server** health, sessions in use, active session holders, tokens per second, available memory, **KV page pool** (`free of total pages`), queue depth, recent errors, live server events, and **Start server** / **Stop server** / **Restart server** (gated by host memory safety). |
| **Nodes & Remote access** | Paired nodes, primary and member roles, workload placement, and NetBird overlay status. |
| **Accounts & Audit** | **Invite person** (one-time role-bound invite link, shown once), password reset links delivered over a paired chat channel, role changes, and the `--admin` action audit log (`ragon-admin node user log --admin`). |
| **Sidecars & Settings** | Status and start/stop controls for local sidecars (SearXNG web search, Google service, image search, speech-to-text voice) and the node/session **Air-gap** switch (`/airgapped off` or `on`). |
| **Keys and certificates** | Inventory of the node's certificate authority, TLS leaf certificates and signing keys: expiry dates, Subject Alternative Names, CA trust bundle download and certificate rotation. |
| **Host** | **Check this node** (`ragon-admin host check` pre-flight findings) and **Make a support bundle**, which builds and downloads a scrubbed diagnostic archive with keys, tokens, passwords and prompt contents stripped. |
| **Forge** | Per-node Forgejo service health (**Forge status**) and repository disk usage (**Forge storage**). |
| **Night Shift** | Scheduled overnight queues, recent runs, and **Scheduled Automations** status. |
| **Energy** | Sampled power draw (watts), temperature, estimated daily energy, and **Set background quiet hours** (UTC window during which indexing, Night Shift and benchmarks do not start). |
| **Storage & Backups** | Disk breakdown, **Clean storage** (removes caches and stale build artefacts while leaving user data untouched), backup destinations, schedules and encrypted **Back up now**. |
| **Labs & Developer** | Opt-in experimental switches (`Labs`) and protocol/policy diagnostics (`Developer`). |

## Sidecars and the air-gap switch

Under **Sidecars** and **Settings**, an admin can inspect whether each loopback sidecar (`searxng`, `google`, `images`, `voice`) is running, start or stop it as a tracked job, and switch the air-gap policy to `on`. Switching `/airgapped` to `on` stops network-facing sidecar tools for new turns and blocks external connections in the sandbox, matching `ragon airgapped default on` at a terminal ([Privacy & security](../reference/privacy.md#air-gapped-sessions)).

## Keys, certificates and scrubbed support bundles

- **Keys and certificates** lists every Ragon-managed certificate and key on the selected node — the local HTTPS authority, node-to-node pairing keys, overlay certificates and release-verification keys — flagging any certificate approaching expiry and offering rotation and CA bundle export.
- **Make a support bundle** (under **Host**) collects `ragon-admin status`, `host check`, `monitor status`, unit statuses and recent service logs into one archive after passing every file through a secret and path scrubber. No private key, bearer token, API key or conversation transcript is included.

## Related pages

- [Web UI](web.md)
- [Desktop app](desktop/use.md)
- [Accounts and signing in](../nodes/accounts.md)
- [Node monitoring](../nodes/monitoring.md)
- [`ragon-admin` reference](../reference/admin.md)
