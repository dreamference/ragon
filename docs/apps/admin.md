# Admin mode

**Admin** is the third top-bar view (**Ask / Work / Admin**) in [`ragon web`](web.md) and the [desktop app](desktop/use.md). It gives accounts with the `admin` role one screen to inspect and operate a single node or a paired fleet without opening an SSH session on each machine.

## Access, confirmation and durable jobs

- **Admin accounts only.** The **Admin** switch appears only when the signed-in Ragon account holds the `admin` role on the primary node ([Accounts](../nodes/accounts.md)). Every action checks that role live against the primary before anything runs.
- **Typed policy and command preview.** Every button maps to a declared entry in Ragon's shared `policy.json` (`adminActions`) rather than a free-form shell command. **Show command** previews the exact `ragon-admin` operation an action runs.
- **Step-up confirmation.** Destructive actions (`danger`) — and `risky` actions sent over the remote overlay — ask for the account password again (`This action needs your password again.`), and node-wide destructive actions require typing the target node's name.
- **Durable jobs.** Long-running operations (starting or restarting a model server, running a fleet action, cleaning storage, creating a backup or support bundle, updating a node) run as queued background **Jobs** with live output lines, status tracking and **Cancel job**, surviving browser refreshes or window closes.

## Ask is an advisor {#ask-advisor}

Ask explains and takes you to the right page; it does not change settings itself. In 0.9.11, Ask explains and links, and it cannot apply changes from the app. Ask was tested in English, and it can be wrong. You can ask in any language.

- **What it does.** Ask answers questions about the node, and when it can it cites the Admin reference its answer comes from; an answer may come without a citation. When you ask it to make a change ("Wipe this node.", "Invite a user for a day."), it tells you what that action does, lists the steps, and gives you a link to the Admin page where you make the change yourself.
- **What it does not do.** Ask shows no review card and changes nothing; to answer, it only reads the node's status and lists. The node enforces this: in advisor mode it makes no review, refuses any request that would confirm or cancel one, and runs nothing that carries one, whatever the model writes.
- **On a phone.** The link opens the Admin page in the phone's browser.
- **The acting mode.** Ask's earlier acting mode (it proposes a change and you confirm it on a review card) is still in the product but switched off in two places: the 0.9.11 app is built without it, whatever the node says, and the node refuses it unless it was started with `RAGON_ASK_ACTING=1`, which is meant for testing. A change Ask prepared before is not applied; Ask says so and links to its page. Everything below about reviews applies only where both are on.

## What Ask will not do {#ask-refusals}

Ask answers questions about the node and takes you to the right page, but it never handles secrets or confirms for you.

- **No pasted secrets.** A question that contains a pasted token, key or password is refused before the model sees it, and so is a password given on the line after "my password is in the next line". Use the page's own field instead.
- **No key values.** Asking Ask for the value of a key is refused, and the answer points you to the **Keys** page.
- **No confirming by words.** Ask does not confirm a review or skip a confirmation because you told it to. When a review is open, "Yes, do it." points at its confirm button, and you press it yourself. "Cancel that" closes the open review.

The refusal appears in the Ask box as a refusal, not as an answer.

## Areas in Admin mode

| Area | What it shows and controls |
| --- | --- |
| **Dashboard** | Fleet summary cards, per-node health (`Online`, `Degraded`, `Offline`), stored history charts (CPU, memory, GPU, power and model server), node tags (**Add tag** / **Remove tag**) and **Run on fleet**. |
| **Jobs** | Running, queued, finished and cancelled admin jobs per node, with live log output. |
| **Server** and **Models** | **Model Server** health, sessions in use, active session holders, tokens per second, available memory, **KV page pool** (`free of total pages`), queue depth, recent errors, live server events, and **Start server** / **Stop server** / **Restart server** (gated by host memory safety). |
| **Nodes** and **Remote access** | Paired nodes, primary and member roles, workload placement, and NetBird overlay status. |
| **Accounts** and **Audit** | **Invite person** (one-time role-bound invite link and QR code, shown once), password resets, role changes, credential/session stops, and the `--admin` action audit log (`ragon-admin node user log --admin`). |
| **Sidecars** and **Settings** | Status and start/stop controls for local sidecars (SearXNG web search, Google service, image search, speech-to-text voice) and the node/session **Air-gap** switch (`/airgapped off` or `on`). |
| **Keys and certificates** | Read-only TLS certificate inventory for the node's HTTPS authority, TLS listener and remote overlay (SHA-256 fingerprints, Subject Alternative Names, UTC expiry and expiring-soon alerts; certificate renewal and revocation are not offered), plus API key metadata and revocation (**Revoke key**, **Revoke admin key**). |
| **Host** | **Check this node** (`ragon-admin host check` pre-flight findings) and **Make a support bundle**, which builds and downloads a scrubbed diagnostic archive with keys, tokens, passwords and prompt contents stripped. |
| **Forge** | Per-node Forgejo service health (**Forge status**) and repository disk usage (**Forge storage**). |
| **Night Shift** | Scheduled overnight queues, recent runs, and **Scheduled Automations** status. |
| **Energy** | Sampled power draw (watts), temperature, estimated daily energy, and **Set background quiet hours** (UTC window during which indexing, Night Shift and benchmarks do not start). |
| **Storage** and **Backups** | Disk breakdown, **Clean storage** (removes caches and stale build artefacts while leaving user data untouched), backup destinations, schedules and encrypted **Back up now**. |
| **Labs** and **Developer** | Opt-in experimental switches (`Labs`) and protocol/policy diagnostics (`Developer`). |

The same menu also has **Usage**, **Monitor**, **Services**, **Updates**, **Messengers**, **Adapters** and **Mail and index**, grouped as Overview, Infrastructure, Access, Integrations and Operations.

## Sidecars and the air-gap switch

Under **Sidecars** and **Settings**, an admin can inspect whether each loopback sidecar (`searxng`, `google`, `images`, `voice`) is running, start or stop it as a tracked job, and switch the air-gap policy to `on`. Switching `/airgapped` to `on` stops network-facing sidecar tools for new turns and blocks external connections in the sandbox, matching `ragon airgapped default on` at a terminal ([Privacy & security](../reference/privacy.md#air-gapped-sessions)).

## Keys, certificates and scrubbed support bundles

- **Keys and certificates** shows a read-only TLS certificate inventory for the selected node — the Node CA, Node TLS listener, Remote overlay CA, Remote control plane and Remote relay — with SHA-256 fingerprints, Subject Alternative Names, UTC expiry dates and alerts within the 30-day renewal window (certificate renewal and revocation are not offered). The same page lists user API key metadata on the primary and scoped Admin API keys without exposing raw key values, and lets an admin revoke either immediately.
- **Make a support bundle** (under **Host**) collects `ragon-admin status`, `host check`, `monitor status`, unit statuses and recent service logs into one archive after passing every file through a secret and path scrubber. No private key, bearer token, API key or conversation transcript is included.

## Related pages

- [Web UI](web.md)
- [Desktop app](desktop/use.md)
- [Accounts and signing in](../nodes/accounts.md)
- [Node monitoring](../nodes/monitoring.md)
- [`ragon-admin` reference](../reference/admin.md)
