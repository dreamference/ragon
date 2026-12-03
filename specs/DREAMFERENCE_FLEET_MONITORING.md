# Fleet monitoring: Ragon watches the user's own nodes and says when something critical is red

**Status:** Proposed, 2026-11-30, spec only. Nothing in this document is built. The node monitor it extends is partly built (§3). The owner made two rulings on 2026-11-30. Fleet monitoring is a product feature "starting in 0.9.11". Its first slice ships in **the first release after 2026-12-18**. On 2026-12-03 the owner moved every item that needs no GPU into **0.9.10, on 2026-12-27**, so both slices target it (§16.4). The open questions are in §17.

**Spec owner:** nodes (as MONITORING). Rows go to the nodes, web, messengers, agent, desktop, quality and docs teams; the security team reviews three of them (§16).

**Names:** written after the rename: `ragon`, `ragon-admin`, `ragon web` on port 3100. Nodes are `node-a` (the primary), `node-b` and `node-c`. Real names and addresses never appear here. Paths are relative to the repository or start with `~`.

**Builds on:**
- [MONITORING](./DREAMFERENCE_MONITORING.md): the per-node watcher `ragon-node-monitor`, its items, states, hysteresis, page-or-digest rules, silences, the notice outbox and the fleet phase (§7). Its answers O1–O16 bind everything here, except the six amendments in §0.2.
- [RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md) and `docs/dev/node.md`: pairing, the forced command `ragon-admin node serve-job` and its fixed operations, and `NodePairing.resolve`.
- [RAGON_FLEET](./DREAMFERENCE_RAGON_FLEET.md): the fleet is the set of paired nodes, and there is no inventory file of nodes (its decision 5).
- The Admin mode spec, `DREAMFERENCE_RAGON_ADMIN_UI.md` on branch `spec/admin-ui`, target 0.9.10. This spec uses its Monitor area (§7.11), dashboard (§2.2), alerts RQ-20.1/RQ-20.2 (rows A36, A37), metrics history (A7), backups (§7.17, `backup.status`) and the twenty languages (RQ-31.1–RQ-35.2).
- `DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md` on branch `spec/bridges-on-primary`: the phone bridges run on the primary only.
- [AUTH](./DREAMFERENCE_AUTH.md) §7 and §14.1, and `docs/dev/accounts.md`: the primary, the accounts service, and chat bindings of an account to a phone.
- `docs/dev/messengers.md`: the bridges and their polls of `ragon web` (`/api/night/reports?after=` is the shape copied in §8.6).
- [LOGGING](./DREAMFERENCE_LOGGING.md) §12: what an alert may carry. [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md) and [RAGON_AIRGAPPED](./DREAMFERENCE_RAGON_AIRGAPPED.md). `docs/dev/host-safety.md`.
- [RBRB](./DREAMFERENCE_RBRB.md) §5: which rows go to Ragon first.

**What prompted it.** On the team's own fleet of seven nodes, a nightly backup failed for eleven nights in a row and nobody saw it. Its unit raised one alert on the first night, and every alert after that was dropped as "already flagged". The backup destination had come back as an empty mount point. Each night the backup failed with "repository does not exist", and nothing said so again. The audit that found it also found other units that had been red for 19 and 22 days, each after a single alert. A private watcher written the same day checked 121 components across the fleet and found 14 of them red on its first pass. This spec makes that lesson part of the product for every Ragon user who runs more than one machine, and for those who run one.

---

## 0. Decisions, stated first

### 0.1 This spec's decisions

1. **One monitor, not two.** Fleet monitoring adds components and a fleet view to the existing node monitor. Every node still runs `ragon-node-monitor` (MONITORING O1, O2, O11). The primary's node monitor also watches the others and sends the messages. No new resident process runs anywhere (§12).
2. **Components, each green, amber, red or grey** (§5). Red means "something you rely on is broken now". Amber means "worth knowing today". Grey means off, unknown, or a machine that is allowed to be off. These colours are what the user sees. Underneath, they map onto MONITORING's states (§8.1).
3. **One health view, three places.** The Health area of Admin mode (§4.1), `ragon-admin monitor status --fleet` (§4.2), and the Fleet section of `ragon web`'s `/status` page. One read action feeds all three. Admin mode's dashboard warnings tile and its alert list (RQ-20.1) read from the same source, so there is no second list.
4. **Alert at once, repeat every day while red, one line when green** (§8.2). A red component is sent to the phone when it turns red. After that it is listed in every morning message with its day count ("still red, day 4, backup"), and the message's first line names the worst red, until it is green again or the user silences it for a stated reason and time. Green sends one line. This is the lesson of the eleven nights, and it amends MONITORING O14 (§0.2).
5. **The phone bridge the admin already paired.** Messages go to each admin account that has a phone bridge bound (AUTH §14.1), through the bridge on the primary. Nothing new is turned on, and no new channel is added (§8.6).
6. **Probes only read** (§6). They need no root, open no port, send nothing off the user's network, and behave under `/airgapped`. No telemetry, ever: this is a standing product rule.
7. **The primary watches, and a peer watches the primary** (§7). A second node, when there is one, checks that the primary's monitor is alive. The primary checks the peer's monitor in turn. Both checks run over the forced command channel that already exists. A single-node install watches itself and lists what it cannot see (§7.4).
8. **It works with no configuration** (§9). Nodes, backups, certificates, sidecars and admins come from what the product already knows. A small optional file, which the Health area can also edit, adds what the product cannot guess: an extra mount, an outside backup folder, a UPS, a node that may sleep.
9. **Twenty languages.** Every page string and every message comes from one table, in Admin mode's twenty languages. The messages follow the recipient account's language (§10).
10. **Bounded beside the model** (§11). The fleet layer lives inside the primary's monitor, under MONITORING §8.3's 64 MiB bound. Each node's share is one short forced-command call every five minutes. Probes that can hang (network mounts) run in a child process that is killed on a deadline.
11. **Security basics only.** Anything beyond them is listed for release 3.0 and is not designed here (§13).

### 0.2 Amendments to decided text

Each item below changes a decided line in another spec. Each has a question in §17 with the default this spec assumes.

| Decided text | Change | Why | Question |
|---|---|---|---|
| MONITORING O14: one reminder 4 h after a page, at most one per episode | Keep the 4-hour reminder for `down`. List every red component, with its day count, in every morning message (§4.4) until it is green or silenced. An `ack` stops the ringing but not the listing. | One alert followed by silence is the failure this feature exists to prevent | FQ2, FQ6 |
| MONITORING O11 and §1: notifications off until `monitor notify` names a channel | Messages are on by default for every admin account that has a phone bridge bound. The first message says how to stop them. `monitor notify off` still turns them off. | The brief asks for zero configuration. The bridge is already the user's own and already on. Nothing new is turned on. | FQ3 |
| MONITORING O12: a standby pager sends one line only | The peer check runs both ways (§7.2). The peer cannot reach the phone itself while bridges run only on the primary (§7.3). | A monitor must not be able to die unnoticed | FQ5 |
| MONITORING O6 / §4.4: quiet hours fixed at 23:00–07:00 | The admin sets them in the Health area (Admin RQ-20.2). 23:00–07:00 stays the default. | Admin mode already promises the setting | FQ7 |
| MONITORING §1: client machines out of scope | Clients are shown by when they were last seen (§5.10). They are never probed, and are red only when the user marks a client as always on. | The brief asks for client reachability. Probing clients would need a port on them. | FQ8 |
| MONITORING §7: watched nodes found "by their recorded addresses, never by an mDNS browse in the loop" | Pairing records no longer hold an address (`docs/dev/node.md`: `NodePairing.resolve` browses and caches for 30 s). The monitor keeps each node's last good address in its own state. It calls `NodePairing.resolve`, a multicast lookup that stays on the LAN, only when that address stops answering, and at most once per node per hour. It never browses in the regular round. | The recorded addresses MONITORING relies on no longer exist, and an mDNS query is what the egress audit counts as a failure (AGENTS.md) | FQ12 |

---

## 1. Terms

- **Component.** One thing the user relies on, on one node: "backup", "disk /", "model server", "certificate of remote access". A component has a colour, a reason in fixed words, a red-since time and a class.
- **Class.** `critical` components page, repeat daily and send a green line. `notice` components appear on the page and in the digest only. Each component's default class is in §5, and the user may change it (§9).
- **Episode.** The time from a component turning red to its turning green again. One episode produces one first message, one line per day while it lasts, and one green line.
- **Primary.** The node whose role is primary or single (AUTH §7, bridges-on-primary §0). It runs the fleet round and the bridges.
- **Peer.** One other paired node, chosen by the user or else the lowest node id, which watches the primary's monitor (§7.2).
- **Fleet round.** The primary's pass over the other nodes: the model port every 60 s, the forced command's `monitor-status` every 5 minutes (MONITORING §7).
- **Additions file.** `~/.config/dreamference/monitor/fleet.toml` on the primary (§9). It is optional and lists no nodes.

## 2. Scope and the rules that bind it

**In scope.**
- Every paired node's components (§5) and the primary's view of the fleet.
- The fleet's backups, mounts, versions, certificates, clocks and power.
- When clients were last seen.
- The monitor's own liveness, checked from a second node.
- The phone path itself: is anyone reachable at all?
- Alerts with the rules of §8, the Health area, the CLI and `/status`.

**Out of scope** (§15 has the full list): fixing anything (MONITORING §6's restart-once stays the only action), application logs, profiling, the session monitor, machines that are not the user's, and any cloud service.

**Rules that bind every section.**
- **No telemetry, ever.** Nothing leaves the machine, the LAN or the user's overlay unless the user sends it. A message goes only to the user's own paired bridge. The egress audit passes unchanged with fleet monitoring on.
- **`/airgapped` is respected** (§6.3).
- **Host safety on unified memory** (§11): nothing new runs beside a resident model unless it is bounded, and no probe starts a load.
- **Tests never touch the real machine** (§14).
- **No new open port** on any node or client (§12.3).
- **No product names** in messages or pages other than Ragon's own.

## 3. What is there today

| Piece | State on main, 2026-11-30 | Source |
|---|---|---|
| `ragon-node-monitor` crate: probes for the server, gate, liveness, memory, disk, GPU errors, NVMe, model files, units | built (MONITORING Phase 1, most of Phase 2) | `ragon-rs/node-monitor/src/` |
| Store, hysteresis tracker, `history`, charts on `/status` | built | `store.rs`, `tracker.rs`; `ragon-admin monitor status|history` (`dreamference/cli/monitor_command.py`) |
| The monitor's user unit | built | `dreamference/node/node_monitor_service.py` |
| `monitor notify`, the outbox, `/api/monitor/notices`, the bridges' poll, the digest, quiet hours, silences | specified, not built (MONITORING Phase 3) | MONITORING §4.4–§5.3 |
| Fleet round, `monitor-status` in the forced command, standby pager | specified, not built (MONITORING Phase 4) | MONITORING §7 |
| A poll-and-push from `ragon web` to the bridges, sent once per item | built, for Night Shift reports | `ragon-rs/web/src/night_phone.rs` (`reports_after`) |
| Read-only host probes (served model, metrics, MemAvailable, scope memory, heavy jobs) | built | `dreamference/night_shift/night_shift_host.py` (`NightShiftHost`) |
| Forced command with fixed operations (info, status, jobs, `night-*`, `forge-*`, `power-*`) | built | `docs/dev/node.md`, `ragon-admin node serve-job` |
| Admin mode: dashboard, Monitor area, alerts A36, backups `backup.status` | specified, target 0.9.10, not built | `spec/admin-ui` |
| Chat bindings of an account to a phone | built | `dreamference/accounts/accounts_bindings.py`, `ragon-rs/chat/src/bindings.rs` |

So the first slice (§16.3) must build the parts of MONITORING Phases 3 and 4 that it needs: the outbox, the notices route, the bridges' poll and the fleet round. It cannot assume them.

---

## 4. What the user sees

### 4.1 The Health area in Admin mode

Admin mode's left-menu entry "Monitor" (ADMIN_UI §7.11) is named **Health**. Its actions keep the `monitor.*` names.

- **The fleet list.** One row per node, red nodes first. Each row shows the node's name, its colour, its red components in plain words with their day counts ("backup: red 4 days, the backup folder is empty"), and when it was last heard from. From nine nodes the list becomes Admin mode's table with search and filters (RQ-38.1).
- **The top line.** It is always present and is one of three:
  - "All green", with the time of the last round.
  - "3 red on 2 nodes".
  - **"Nobody can be told"**, when no admin account has a phone bridge bound. That condition is itself a red component of the primary (§5.12). The prototype's first pass found exactly this.
- **A node's page.** Every component grouped as in §5, its colour, its reason, the time it turned red, the last time it was green, and its history (MONITORING §5.2's store, Admin A7's charts). Each red component has the button Admin mode promises (RQ-11.2): it opens the page that fixes it, or runs the one fixing action through the confirm dialog. The monitor itself never fixes anything (§15).
- **What this node cannot see** (§7.4). This short block is always shown on a single-node install, and on any node whose peer is missing.
- **Settings.** Quiet hours, who gets messages, the additions file as a form, and silences with their reasons and end times. Each is a typed action in `policy.json` (§12.2).

Admin mode's dashboard keeps its Warnings tile, and RQ-20.1's five alert kinds become views of the same components: node down, disk nearly full, memory pressure, failed backup, failed update. Each dashboard card's "last backup" (RQ-11.1) is the backup component's age.

### 4.2 The command line

- `ragon-admin monitor status --fleet [--json] [--red]` prints one line per node and one per red component. Its exit code is 0 for all green, 1 for any amber and 2 for any red, so scripts can use it. These codes are new; MONITORING §8.2 already has the CLI pass the binary's exit code through.
- `ragon-admin monitor health` is short for `status --fleet --red`.
- `ragon-admin monitor fleet show|check` prints the additions file merged with the defaults, and refuses unknown keys.
- `ragon-admin monitor silence <node|component> --for <duration> --reason "<words>"` works as MONITORING §4.5 describes.

### 4.3 `ragon web`

The `/status` page (built) gains the Fleet section that MONITORING §5.1 names. It is the same list as §4.1, read-only, behind the device credential. This is the first slice's page (§16.3), because Admin mode is not built yet. The desktop app's status chip takes the fleet colour when the app's node is the primary.

### 4.4 The phone

Each message is built from fixed words (LOGGING §12). Its first line is the only one a lock screen shows.

| When | First line | Following lines |
|---|---|---|
| A critical component turns red | `node-b: red, backup` | the reason ("the backup folder is empty since 03:10"), one hint ("open Health on node-a"), the link to the page |
| It turns green | `node-b: green again, backup (red 4 days)` | none |
| Several in the same 30 s | `3 red on 2 nodes` | one line each, worst first |
| **The morning message**, at the daily hour, every day | while anything is red: `Ragon fleet: still red, backup on node-b, day 4` (the worst red, then "+2 more"); otherwise `Ragon fleet: all green` or `Ragon fleet: 1 amber` | one line per red component, worst first, each with its day count and reason (`node-b: still red, day 4, backup`); then the amber lines; then every silence with its reason |

**There is one message a morning, and its first line names what is red.** It arrives every day, so it is also the dead-man signal (MONITORING §4.4): a morning without it means the path itself is broken. It rings when it carries a red that is not acknowledged, and arrives quietly otherwise. A red that is only listed further down the message, behind a green first line, would be the "one alert, then silence" the incident was made of, so the first line always carries the worst red.

---

## 5. Components

Every component below is on by default where its source exists, and grey where it does not. "Built" names the probe in `ragon-node-monitor` that it reads. "New" marks the probes this spec adds.

| § | Component | Where | Red when (default) | Amber when | Class | Source |
|---|---|---|---|---|---|---|
| 5.1 | backup | each node with a backup | newest backup older than 1.1 × its period + 2 h; destination missing, not mounted, empty or unreadable; last run failed twice | free space at the destination under 2 × the last backup's size | critical | new |
| 5.2 | disk, mount | each node | MONITORING §3.6 `down`; an expected mount not mounted, or mounted read-only | MONITORING §3.6 `degraded` | critical | built (disk), new (mount) |
| 5.3 | model server, gate | each serving node | MONITORING §3.1–§3.3 `down`, or `degraded` for 30 min | other `degraded` | critical | built |
| 5.4 | sidecars and units | each node | a product unit failed after its restarts (MONITORING §3.8) | a unit restarting | critical: accounts service, `ragon web`, bridges, remote access. notice: the rest | built |
| 5.5 | version | each node, the primary as reference | a node more than one minor version behind the primary | a node on a different patch release; an interrupted update | notice | new |
| 5.6 | certificates | each node | within 7 days of expiry, or expired | within 14 days | critical | built (§3.10) |
| 5.7 | power | nodes with a UPS or a battery; every node for restarts | on battery under 20 %, or the UPS reports a fault | on battery; a restart that Ragon did not ask for | notice (critical if the user says so) | new |
| 5.8 | clock | each node | more than 5 min off the primary | more than 60 s off; not synchronised while a time source is configured | notice; critical over 5 min | built (skew, MONITORING §7), new (sync status) |
| 5.9 | reach (node) | each paired node | 3 failed rounds (MONITORING §7), unless marked may-be-off | 1–2 failed rounds | critical | new (Phase 4 of MONITORING) |
| 5.10 | client last seen | each client account device | marked always-on and not seen for its window | none | notice | new |
| 5.11 | monitor, peer | the primary and the peer | the other side's monitor heartbeat older than 15 min | between 10 and 15 min | critical | built (§3.11), new (peer) |
| 5.12 | phone path | the primary | no admin has a bridge bound; the bound bridge failed to deliver for 1 h | a page waited over 15 min | critical (shown on the page; it cannot page itself) | new |

### 5.1 Backups

The incident's lesson is to **probe the backup's actual state, not the unit's exit code.** A unit can be green while its destination is an empty folder on the wrong disk, and red for a reason that does not matter.

Sources, all found without configuration:
1. **Admin mode's backups** (ADMIN_UI §7.17, `backup.status`): each node's schedule, destination and last result.
2. **The forge's backups** (`ragon-forge-backup.timer`, its folder and its monthly check), which MONITORING §2.8 already names.
3. **Folders in the additions file** (§9): `[[backup]] path = "...", every = "1h"|"1d"|"1w"`. This covers a backup tool the user runs themselves. The probe only asks "is the newest file in this folder young enough?".

For each source, in this order, stopping at the first red:
1. The destination exists.
2. If it should be a mount, it is one. An unmounted mount point is an empty folder on the root disk, which is the incident's own failure, so this check comes first.
3. It is readable and not empty.
4. The newest backup file or snapshot entry is young enough.
5. It is larger than zero.
6. There is room for two more backups.

The probe reads names, sizes and times only. It never opens a backup, never reads a passphrase or a key, and never runs the backup tool. A destination on a network mount is read in a child process with a 20 s deadline (§11.2).

### 5.2 Disks and mounts

MONITORING §3.6 covers the model cache and `~`. Fleet monitoring adds the mounts the product depends on: the backup destinations from §5.1, the forge's data folder, the model cache when it lives on another disk, and the mounts listed in the additions file. A mount is red when `/proc/self/mountinfo` does not show it, when it is read-only and should not be, or when its free space is under its floor. The default floor is the larger of 5 % and 20 GiB, and the additions file can change it. Mounts are read with `statvfs`, which needs no root.

### 5.3 and 5.4 The model server, the gate, sidecars and units

These are as MONITORING §3.1–§3.4 and §3.8 specify, unchanged. The fleet view shows each node's items under one heading. An item whose parent is not ok is shown and never paged on its own (MONITORING §4.4, dependencies). A node whose model server was stopped on purpose is `idle`, which is grey.

### 5.5 Versions

Each node's installed Ragon version, from `monitor-status`, is compared with the primary's. A node that is behind is amber. A node more than one minor version behind is red-class but `notice`: it shows red on the page and in the summary and does not page, because nothing is broken yet. An update that started and did not finish is amber, with the update job's last line.

**"A newer release exists" is shown only when the user has update checks on.** That check is network traffic, governed by `/airgapped` and the egress rules, and fleet monitoring adds no request of its own. It is never red.

### 5.6 Certificates

The certificates are each node's remote-access certificate, the node's CA and the public certificate, as MONITORING §3.10 specifies. They are paged at 7 days (MONITORING §4.4) and amber at 14 days, the threshold of Admin mode's Warnings tile.

### 5.7 Power and restarts

- **UPS or battery:** the kernel's power-supply class, which any user may read, and nothing else. A UPS behind a service that needs root is grey: "a UPS may be attached, but this node cannot read it without root".
- **Unexpected restart:** a node's boot id changed, and Ragon recorded no `node reboot`, `node shutdown` or update restart. The page says "node-b restarted at 03:12 without being asked (power or a crash?)". This is amber by default, because a restart the user made by hand looks the same.
- Off-grid power, energy and watts are Admin mode's RQ-62.1 and are not part of this component.

### 5.8 Clocks

The skew is measured on the primary's clock, from when it received an answer (MONITORING §7). The sync status comes from the operating system's time-sync status, read without root.
- At `/airgapped on` with no time source, "not synchronised" is grey. What matters there is agreement with the primary.
- Over 5 minutes off is red. Sign-ins and certificate checks between nodes start to fail at that point, because the accounts service's tokens are checked against the clock.

### 5.9 Reaching nodes

As MONITORING §7 specifies: the model port every 60 s and `monitor-status` every 5 minutes, with each node's address found as §0.2 describes (FQ12).
- A node is red after 3 failed rounds. It is paged once, with the hint that a hung node can be power-cycled by hand, never automatically.
- Its own components are not paged one by one while it is unreachable.
- A node marked `may_be_off = true` in the additions file, such as a laptop node or a node on a schedule, is grey when it is off. It is red only if it was seen today and then stopped answering during its stated on-hours.

### 5.10 Clients

Clients are the desktop app, `ragon` on a laptop and the phone. The primary never connects to them, so nothing is opened on them. Each client device is shown with its last sign-in or token refresh from the accounts service (`accounts_usage.py`, `accounts_bindings.py`), and its last use of `ragon web`'s device credential. The page shows "last seen 2 days ago".
- A client is red only when the additions file names it with `always_on = true` and a window, for example a desk machine that should check in hourly.
- A client's version is shown when it has reported one at sign-in. A client on an unsupported version is amber.

### 5.11 The monitor itself and its peer

Each node's monitor has its service-manager watchdog and heartbeat (MONITORING §3.11). The peer check is new and described in §7.2.

### 5.12 The phone path

This component exists because the prototype found that alerts could not reach anyone. It is red on the primary when:
- no admin account has a bridge bound; or
- the bridge has failed to deliver a page for one hour; or
- the morning message was not delivered.

It cannot page itself. It is the first line of the Health area, of `monitor health` and of the desktop app's chip ("Ragon cannot reach your phone"). The bridges' own lines of MONITORING §5.3 (`ragon web` not answering, the monitor not running) stay as they are.

---

## 6. Probes

### 6.1 The rules each probe follows

- **Read-only.** A probe reads a file, a directory listing, `statvfs`, a loopback HTTP answer, a unit's properties, or the forced command's `monitor-status`. It writes nothing outside the monitor's own state folder. It never runs a container, a backup tool, a package manager, `sudo`, a reboot or the power-cycle code. MONITORING acceptance item 9's command-table test is extended to the new probes.
- **No root.** A source that needs root is grey, with the reason ("needs root"). Disk health from the drive itself (SMART) is the example. MONITORING §3.6 already reads the unprivileged NVMe warning flags, and nothing more is added.
- **Bounded.** Every probe has its own timeout. A round has an overall deadline of the longest timeout plus 15 s. A probe that times out is `unknown`, and unknown never turns a component red on its own (§8.1).
- **Testable.** Every probe reaches the host through MONITORING §8.4's `Host` trait, under a configurable root (§14).

### 6.2 What crosses the network

- Only the fleet round's ssh calls to paired nodes (an existing channel and an existing key), and the model port reads that `node list` already makes.
- The bridges' existing connections, for the messages.
- A multicast name lookup on the LAN (`NodePairing.resolve`), only when a node's last good address stops answering, at most once per node per hour (§0.2, FQ12).
- Nothing else. There is no outside time server query, no release check of its own, and no upload. Acceptance item 1 is a system-call trace of the monitor over an hour.

### 6.3 Under `/airgapped`

| Level | Probes | Messages |
|---|---|---|
| `off` | all | all bridges |
| `on` | all; fleet rounds stay on the LAN and the overlay as before | as MONITORING §5.3: the bridges that leave the machine hold messages in the outbox and deliver them, with their age, when the level returns. The private bridge on the user's own server delivers at once. The page and the CLI are unaffected. |

---

## 7. Which node watches

### 7.1 The primary

The primary's monitor runs the fleet round, keeps the fleet table in its store and sends every message (MONITORING O9, bridges-on-primary). Every other node's monitor keeps watching itself and keeps its own history. It sends nothing to the phone, because it has no bridge.

### 7.2 The peer, both ways

The peer is chosen in the Health area (`monitor.peer.set`), or else it is the lowest node id among the other paired nodes. Both directions use the forced command that already exists, with no new key, no new port and no new privilege.
- **The primary watches the peer.** Every 5 minutes the primary already calls the peer's `monitor-status` (MONITORING §7). The answer includes the age of the peer's own monitor heartbeat. Over 15 minutes, the primary reports "node-b's monitor is not running", red.
- **The peer watches the primary.** The forced command's `monitor-status` operation also writes the time it was called, on the peer's own clock, to `~/.local/share/dreamference/monitor/node/watched-by`. The peer's monitor reads that file every cycle. If no call has come for 15 minutes (three rounds), the primary's monitor, or the primary itself, is not doing its job. The peer then turns its component `monitor, peer` red: "node-a has not checked on this node for 15 minutes".

The pairing key goes one way, from the primary to the node (RAGON_FLEET decision 5). This design therefore needs no key that lets the peer log in to the primary.

### 7.3 When the primary is down, said plainly

The bridges run only on the primary (bridges-on-primary §0). So when the primary is off, hung, or its monitor and `ragon web` are both gone, **the peer can see it but cannot tell the phone.** What remains:
1. **The peer's own page.** `/status` and `monitor status` on the peer show the red line, and so does the desktop app pointed at the peer.
2. **The user's own command.** If the user set `[monitor.node] notify_command` on the peer (MONITORING §5.3, a local command the user writes and owns), the peer runs it.
3. **The missing morning message.** The phone does not get its morning message. That is the signal, as MONITORING says.

A send-only link of one bridge on the peer would close this gap. It is an exception to the owner's rule that bridges run only on the primary, so it is question FQ5 and not part of this design.

### 7.4 A single node

A single node watches itself with every component that applies. The Health area always shows a short block, **"What this node cannot see"**:
- that it has lost power or hung: nothing on it can say so, and the missing morning message is the only signal;
- that its own network is down: messages wait in the outbox;
- that its own disk failed suddenly;
- that its backup destination is reachable from anywhere else.

It also suggests the one remedy: pair a second node, which then becomes the peer. With two or more nodes, the block appears on a node only while that node has no peer.

---

## 8. Alert rules

### 8.1 Colours and states

| Colour | MONITORING state | What happens |
|---|---|---|
| green | `ok` | nothing |
| amber | `degraded` | shown on the page and in the morning message |
| red, `critical` class | `down`, or `degraded` past its page rule (MONITORING §4.4) | the rules of §8.2 |
| red, `notice` class | the component's red rule in §5 is met | shown red on the page and listed in the morning message; never sent on its own, and never makes the morning message ring |
| grey | `off`, `idle`, `unknown`, may-be-off and off | shown with its reason |

MONITORING §4.2's hysteresis applies unchanged: N bad samples to enter, M good samples to leave, and the flapping hold.

**Unknown never changes a colour by itself.** When a node cannot be reached, its reach component carries the alert and its other components stay as they were, shown with "last known". If a node is reachable but one of its probes has been unknown for over an hour, that component is amber with "this check could not run", never red. This follows MONITORING §4.1, which counts unknown as `degraded` after an hour; `degraded` is amber.

### 8.2 At once, then daily, then one line

1. **At once.** A critical component turning red is sent as soon as its hysteresis confirms it. In quiet hours it waits for their end (§8.3), unless it is one of MONITORING's urgent items: node down, memory down, disk down.
2. **Every morning.** At the daily hour (default 08:00 local on the primary, the digest's hour), the morning message of §4.4 lists every red component, each with its day count, and its first line names the worst. Day 1 is the calendar day the component turned red, and day N is the N-th calendar day. A red component is in every morning message until it is green or silenced. Nothing else repeats it, apart from the 4-hour reminder below.
3. **Green.** One line when a component that was sent turns green, naming how long it was red. A component that recovered within the 30 s grouping window sends nothing.
4. **The 4-hour reminder** (MONITORING O14) stays, for `down` items only.

### 8.3 Quiet hours

The admin sets quiet hours in the Health area (RQ-20.2), with a default of 23:00–07:00 in the primary's local time. Only MONITORING's urgent items break through them. A backup failure, a version gap or a certificate warning waits until the end of quiet hours. If the end of quiet hours falls within an hour of the daily hour, the waiting item goes into the morning message as its first message ("red", not "still red").

### 8.4 No alert storms

The session monitor's rules are reused (`ragon-rs/monitor` `alerts.rs`, MONITORING §4.4):
- One episode is one first message.
- At most one message per component per hour, and at most 6 per hour in all.
- Messages due within 30 s are grouped into one, worst first.
- A parent's message names its children ("node-b unreachable; 9 components below it") instead of sending them.
- An unreachable node, a stopped container runtime or a primary that has restarted is each one message, not one per component.
- **The first round after the primary's monitor starts, after an install or an update, sends nothing for components that were already red before the restart.** They keep their day count from the store, so a restart neither resets nor repeats an episode.

### 8.5 Who receives

- By default, every admin account that has a bridge bound (AUTH §14.1) receives every message (FQ3, FQ4). A non-admin account never does.
- Each admin can choose, for themselves, "at once" or "only after 24 h red", which carries the team's own rule (operator at once, owner after a day) into the product. They can also choose which components to receive (RQ-20.2), and can stop all messages by replying `stop alerts` or from the Health area.
- A message is sent in the recipient's language (§10).

### 8.6 Delivery

This is MONITORING §5.3's path, built in the first slice:
- The monitor appends each message to the outbox in its store, with a stable id per episode and day.
- `ragon web` serves the outbox at `/api/monitor/notices?after=`, in the shape of `/api/night/reports?after=` (`night_phone.rs`).
- Each bridge on the primary polls it with the code that already polls Night Shift reports, and delivers to the bound admins. Green lines, and morning messages that do not ring (§4.4), are sent quietly where the bridge allows it.
- A bridge that delivers the same id twice after a restart sends it once.

### 8.7 Acknowledge and silence

- **`ack`** (a reply in the same chat, or the Health area) holds the 4-hour reminder. The component stays in every morning message, marked "acknowledged". A morning message whose only reds are acknowledged arrives without ringing (FQ6). An acknowledged red is still red.
- **Silence** (MONITORING §4.5) holds every message for a component or a node, for at most 24 h per component or 7 days per node, and always needs a reason. The morning message lists every silence with its reason, so a silence is never invisible. A silence can be set from the phone with `silence <component> <duration> <reason>`, and it is journalled with the account that set it.

---

## 9. Configuration: none needed, a little allowed

**With no configuration.** The primary watches every paired node (from the pairing records) and every component in §5 whose source exists. That includes the backups Admin mode or the forge set up, the certificates remote access made, the product's own units and sidecars, the clients the accounts service has seen, the admins with bound bridges, and a peer chosen by the lowest node id.

**The additions file**, `~/.config/dreamference/monitor/fleet.toml` on the primary, is optional. It lists **no nodes**: the fleet stays the set of paired nodes (RAGON_FLEET decision 5). It holds only what the product cannot guess:

```toml
[defaults]
daily_hour = "08:00"
quiet_hours = "23:00-07:00"

[[backup]]                  # a backup the user runs with their own tool
node = "node-a"
path = "/mnt/backup/node-a" # absolute; must be a mount when mount = true
mount = true
every = "1h"

[[mount]]
node = "node-b"
path = "/mnt/models"
min_free = "50G"

[node.node-c]
may_be_off = true           # a laptop node; grey when off
on_hours = "08:00-20:00"

[client.desk-1]
always_on = true
window = "2h"

[component."node-b/power"]
class = "critical"          # promote a notice component
```

- **Checked strictly.** Unknown keys are refused, with the line number. Paths must be absolute and contain no `..`. Node names must be paired nodes, and a client name must be one the accounts service knows. Durations and sizes have fixed forms.
- **Values never reach a shell.** Probes take paths as arguments to `statvfs` and directory reads, never as command text.
- **The Health area edits the same file** through typed actions (`monitor.fleet.get`, `monitor.fleet.set`; §12.2) with the same checks. A hand-edited file that fails the check keeps the last good copy in force and turns the primary's "configuration" component amber.
- **Secondaries need no file.** What a secondary should watch on itself (an extra mount, a backup folder) is listed on the primary under that node's name. The primary sends the list with the next `monitor-status` call, as its argument, checked again by the forced command.

---

## 10. Languages

- Every string of the Health area and every message comes from the one translation table of Admin mode (ADMIN_UI RQ-31.2, `desktop/ui/i18n/`). The monitor's messages have their own keys in that table. The Rust side (`ragon-node-monitor`) reads a generated copy of only those keys, so it does not load the UI's whole table.
- **The recipient's language.** An admin's Admin mode language is kept on their account. A message is built in that language at send time, and English is used if no language is set.
- **What is not translated:** node names, client names and file paths. Paths never appear in messages anyway (LOGGING §12). Numbers and times use the language's format.
- **Length.** The first line of every message stays within 60 characters in every language (a lock screen shows about that much), with the node name counted at 16 characters. This is a check in the translation row (RQ-35.2), together with placeholders kept and no keys left untranslated.
- **Right-to-left** languages follow Admin mode (RQ-31.4) on the page. In messages the bridge passes the text as it is.
- Translation rows are Ragon rows first, one per language (RQ-35.1).

---

## 11. Host safety and bounds

### 11.1 No new resident process

The fleet layer, the outbox and the alert rules live inside `ragon-node-monitor` on the primary. They stay under MONITORING §8.3's unit settings (`MemoryMax=64M`, `CPUQuota=5%`, `Nice=10`, idle disk priority) and its entry in `side_service_allowance()`. For 50 nodes the fleet table adds under 4 MiB, and a test fills it to that size (§14). No other node runs anything new apart from one forced-command call every 5 minutes.

### 11.2 Calls that can hang

- **ssh to a node:** at most 2 at a time, each with a 20 s timeout and a whole-round deadline. A node that times out is one failed round for reach.
- **A network mount:** `statvfs` or a directory read on a dead network share can block in the kernel and never return. Such reads therefore run in a short-lived child process, which the monitor abandons and reaps after 20 s. At most one child per mount is ever outstanding. A mount whose child did not return is unknown for that round, and red after 3 rounds ("the share does not answer").
- **The forced command's cost on the watched node.** `monitor-status` reads a file and prints it, and writes one timestamp (`watched-by`, §7.2). Row FM-06a (§16) measures what the forced command's Python entry costs in time and memory on a node serving a model. If it costs more than 1 s or 100 MiB, the forced command hands `monitor-status` to `ragon-node-monitor status --cached` before any heavy import.

### 11.3 Never beside a load

No fleet probe runs a model request. MONITORING O3's liveness completion is the only one, and it is unchanged. While a node's gate holds for a model load, the round reads only its `status.json` and nothing else. No probe touches the GPU or starts a container.

---

## 12. Reuse, and what is new

### 12.1 Map

| Part | Carried by (existing) | New | Language |
|---|---|---|---|
| Probes on each node | `ragon-node-monitor` probes and `Host` trait; `NightShiftHost`'s read-only probes as the reference for model-port and memory reads | backup, mount, version, power and restart, clock sync, peer probes | Rust (MONITORING §8.2) |
| Fleet round | the forced command `ragon-admin node serve-job` and `NodePairing.resolve` | `monitor-status` operation (with `watched-by`); the round in the primary's monitor | Python (forced command), Rust (round) |
| Alert rules | `ragon-rs/monitor` `alerts.rs` (episode, rate, quiet hours) | daily day-N line, green line, restart carry-over, per-admin routing | Rust |
| Outbox and route | MONITORING §5.3 design; `night_phone.rs` poll shape | outbox table, `/api/monitor/notices`, `policy.json` entries | Rust |
| Bridges | the bridges' Night Shift report poll | the monitor notices poll; `ack`, `silence`, `stop alerts` replies | Rust (the two bridge crates) |
| Who receives | accounts service bindings and roles (`accounts_bindings.py`, `accounts_admin.py`) | a read of admins with a binding and their language and choice | Python (accounts service) |
| Clients last seen | `accounts_usage.py` | a per-device last-seen read | Python |
| Backups | Admin mode `backup.status`; the forge's backup timer and folder | the actual-state probe of §5.1 | Rust |
| Pages | `/status` (built), Admin mode's Monitor area (spec) | Fleet section; Health area pages and forms | Rust (web), UI |
| CLI | `ragon-admin monitor status|history` | `--fleet`, `health`, `fleet show|check`, `silence` | Python front over the Rust binary |
| Configuration | `[monitor.node]` in `config.toml` | `monitor/fleet.toml` additions file | Rust reader; Python check for the CLI |

### 12.2 Typed actions (Admin mode catalogue)

These are added to `adminActions` in `ragon-rs/web/policy.json`, with test vectors for the three checkers (ADMIN_UI §4.2):

| Action | Risk |
|---|---|
| `monitor.fleet` (the fleet list) | read |
| `monitor.node` (one node's components) | read |
| `monitor.fleet.get` | read |
| `monitor.fleet.set` | change |
| `monitor.peer.set` | change |
| `monitor.quiet.set` | change |
| `monitor.recipients.set` (the caller's own choice only) | change |
| `monitor.silence` | change; needs a reason |
| `monitor.silence.clear` | change |
| `monitor.ack` | change |

None of them is `danger`. None runs a root step.

### 12.3 Ports

There is no new port. The fleet round uses ssh to paired nodes. The page and the notices are on `ragon web`'s existing port behind its existing credential. The bridges poll over loopback.

---

## 13. Security notes

**The basics, in this spec:**
- The Health area and its actions are for admins only (ADMIN_UI §3). `/status`'s Fleet section is behind the device credential.
- `monitor-status` is a forced-command operation that reads only, apart from one write: the `watched-by` time, inside the monitor's own state folder. It adds no privilege, and its one argument (§9's per-node list) is checked again on the watched node.
- Messages carry fixed words only: no paths, addresses, host names, log lines, prompts or model output (LOGGING §12). A test checks the message table for this (§14).
- The additions file is checked strictly. Its values never reach a shell (§9).
- `ack`, `silence` and `stop alerts` from the phone are accepted only from a bound admin's chat, and are journalled with the account.
- Monitoring history stays on the nodes (MONITORING §5.2, RQ-39.2).

**Beyond the basics: for release 3.0, listed and not designed here:**
- signed heartbeats and signed `monitor-status` answers, so a compromised node cannot pose as healthy or forge the peer's view;
- a tamper-evident history of alerts, acknowledgements and silences;
- security events as components: bursts of failed sign-ins, a new key in a node's authorized keys, a forced command changed, a new admin;
- checking installed binaries against the signed release on every node;
- step-up for `silence` of a critical component from the phone;
- encrypted monitoring history at rest;
- alert routing by role beyond admin and non-admin, with separation between the person who receives and the person who can silence.

## 14. Tests

Every test follows the repository's hard rule: **nothing touches the real machine.**
- **Probes:** each probe against fixture trees under a configurable root, green and red, and one test per red reason in §5. The fixtures cover:
  - `/proc/self/mountinfo` with the destination mounted, unmounted (the empty mount point) and read-only;
  - `statvfs` results from a fake host;
  - backup folders with fresh, stale, empty and zero-size newest files;
  - power-supply class files on battery, with a fault, and absent;
  - boot-id changes with and without a recorded reboot;
  - the time-sync status synchronised, not synchronised, and with no source at `/airgapped on`.
- **A hung mount:** a fake child that never returns. The component is unknown within 20 s, a second child is never started for the same mount, the round meets its deadline, and the component is red after 3 rounds.
- **Fleet round:** a fake forced command (a stub on `PATH` running the real `serve-job` code over temporary homes), a fake resolver and a paused clock. The tests cover reach failing for 1, 2 and 3 rounds; a node that answers in 30 s against the 20 s timeout; ages measured on the primary's clock against a peer 5 minutes off; and concurrency never above 2.
- **Peer, both ways:** `watched-by` older than 15 minutes on the peer gives red there; the peer's stale heartbeat in `monitor-status` gives red on the primary; the recovery line follows; and the primary-down case produces the peer's page line and a `notify_command` call with no bridge.
- **Alert rules on a fake clock:**
  - at once, then day 2 in the morning message, nothing in the next 23 hours, day 3, and one green line;
  - the morning message's first line naming the worst red, and ringing only for a red that is not acknowledged;
  - a red found in quiet hours going into the next morning message as its first message;
  - quiet hours holding a backup failure and letting node down through;
  - grouping within 30 s, the rate caps and the dependency rule;
  - a monitor restart keeping day counts and sending nothing again;
  - `ack` keeping the component in the morning message without ringing, and a silence removing it, with its reason in the message;
  - "only after 24 h" per admin.
- **The incident replay:** the destination becomes an empty mount point at 03:10 on day 1, inside quiet hours, followed by hourly rounds for 11 days. Each bound admin must get exactly 11 morning messages whose first line names the backup: "red" on day 1, then "still red, day 2" to "day 11". There is no other message about it, and one green line follows after the folder returns. The same replay with no bound admin gives a red phone path on the page and no message.
- **Delivery:** `/api/monitor/notices` with a fixture store; each bridge's poll against a stand-in `ragon web`, with stable ids delivered once across a bridge restart; `/airgapped on` holding messages and delivering them with their age. The bridge tests run with the release workflow's exact bridge test command, copied from the workflow file.
- **Configuration:** the additions file with unknown keys, relative paths, `..`, unpaired nodes and bad durations each refused with a line number; the last good copy kept in force; a value with shell characters never reaching a command (a test over the command table).
- **Languages:** every message key present in all 20 languages, placeholders kept, the first line within 60 characters with a 16-character node name, and no key untranslated.
- **Privacy:** the message table carries no path, address, host name or user name. The monitor's binary names no non-loopback host (MONITORING §8.5). Under a fake fleet, a system-call trace of the round sees only ssh to the paired nodes' resolved addresses.
- **Bounds:** the fleet table for 50 fake nodes stays under 4 MiB, and the full round over 50 fake nodes finishes within its deadline.
- **Admin mode:** the actions of §12.2 in the shared test vectors (all three checkers); a non-admin sees no Health area and its routes answer as absent; the "show command" link for each action.

## 15. Out of scope

- **Fixing anything.** The monitor reports. MONITORING §6.1's restart-once is the only action, and fleet monitoring adds none. It never re-runs a backup, mounts a share, updates a node or power-cycles one.
- Machines that are not paired with the user's primary. Other people's networks. Any outside service, status page or cloud. No telemetry, by rule.
- Probing client machines, or installing anything on them (§5.10).
- Application logs, traces and profiles (LOGGING, PROFILING).
- Root-only health sources: drive self-tests, a UPS service that only root can read, firmware.
- Moving the bridges or the primary when the primary is down (bridges-on-primary §5.4, SINGLE_ENDPOINT §6).
- The private coordinator watcher that prompted this spec. It stays in the team's own tooling.
- Anything listed for release 3.0 in §13.

---

## 16. Row plan

### 16.1 Rows and routing

**Routing (RBRB §5).** Every row is cut to fit one Ragon `task` (RBRB §5.2): at most 20 files, one acceptance test, and the class's line limit (150 lines, or 400 for `T1`/`T3`). Every row goes to **Ragon first**, as C10 requires once its kind is open:
- `docs`, `tests` and translation rows are open now (RBRB Phase 1);
- `code` rows are open from RBRB Phase 2.

The **fallback** is the cheapest model that passes the row's test, after one retry with the failure's tail (RBRB §5.3). A `code` row whose kind is not yet open goes straight to the fallback and is recorded as such.

For a `code` row, the job writes the acceptance test named in the row and lands it first, outside the task's file list (RBRB §5.2). Rows marked "sec" are reviewed by the security team before they land. None of them is a security fix, a key or a gate, so none is excluded from Ragon first. Tasks run only from 08:00 to 20:30 UTC. Every commit carries `Ragon-Tokens`.

| Row | What, and its acceptance test | Files | After | Team | Kind | Days |
|---|---|---|---|---|---|---|
| **Slice 1** | | | | | | |
| FM-01 | The message table in English (first lines, the morning message, the green line) and its section in `docs/dev/`. Test: the table's schema and the 60-character first line. | `ragon-rs/node-monitor/messages/en.json` (new), `docs/dev/` | — | nodes, docs | docs | 0.5 |
| FM-02a | Episode rules: the message at once, the morning message with day counts, the green line. Test: the fake-clock sequence of §14. | `ragon-rs/node-monitor/src/alerts.rs` (new) | FM-01 | nodes | code | 0.75 |
| FM-02b | Restart carry-over, per-admin "after 24 h", and the grouping and rate rules reused from the session monitor's `alerts.rs`. Test: the restart and storm cases. | `alerts.rs`, `ragon-rs/monitor/src/alerts.rs` (made shared) | FM-02a | nodes, agent | code | 0.75 |
| FM-03 | Outbox table in the store; `ragon-node-monitor notices --after`. Test: ids are stable across a restart. | `store.rs`, `main.rs` | FM-02b | nodes | code | 0.75 |
| FM-04 | `/api/monitor/notices?after=` in `ragon web`, and `policy.json` with its conformance cases. Test: the route against a fixture store. | `ragon-rs/web/src/` | FM-03 | web | code | 0.75 |
| FM-05a | The first bridge polls monitor notices the way it polls Night Shift reports, and delivers each id once. Test: a stand-in `ragon web` and a restart. | the first bridge crate | FM-04 | messengers | code | 0.5 |
| FM-05b | The same for the second bridge. | the second bridge crate | FM-04 | messengers | code | 0.5 |
| FM-05c | The `ack`, `silence` and `stop alerts` replies, accepted only from a bound admin and journalled. Test: a reply from a non-admin is refused. | both bridge crates | FM-05a, FM-05b | messengers, sec | code | 0.5 |
| FM-06a | Measure the forced command's time and memory for a read-only operation on a node that is serving a model (§11.2). | — | — | nodes | measurement (`ragon exec`) | 0.25 |
| FM-06 | `monitor-status` in the forced command: print `status.json`, write `watched-by`, check its per-node argument. Test: in the forced-command style over a temporary home. | `dreamference/node/` | FM-06a | nodes, sec | code | 0.75 |
| FM-07a | The fleet round's addresses (FQ12) and the model-port reach rule over 3 rounds. Test: a fake resolver and a paused clock. | `ragon-rs/node-monitor/src/fleet.rs` (new) | FM-06 | nodes | code | 0.75 |
| FM-07b | The `monitor-status` round: ages on the own clock, 2 calls at a time, deadlines. Test: a 30 s answer against the 20 s timeout. | `fleet.rs` | FM-07a | nodes | code | 0.75 |
| FM-08a | The backup component of §5.1: the sources, the mount-first order of checks, and the additions-file folders. Test: the fixture trees. | `ragon-rs/node-monitor/src/backup.rs` (new) | FM-09 | nodes | code | 0.75 |
| FM-08b | Network-mount reads in a child process with a deadline, one child per mount. Test: the hung-mount fake. | `ragon-rs/node-monitor/src/child_probe.rs` (new) | FM-08a | nodes | code | 0.75 |
| FM-09 | The additions file: reader, strict check, defaults, the last good copy; `monitor fleet show|check`. Test: the refusal cases of §14. | `ragon-rs/node-monitor/src/fleet_config.rs` (new), `dreamference/cli/monitor_command.py` | — | nodes, agent | code | 0.75 |
| FM-10 | `monitor status --fleet`, `monitor health`, and the Fleet section of `/status` with its top line. Test: the exit codes and the page against a fixture store. | `monitor_command.py`, `ragon-rs/web/src/` | FM-07b | agent, web | code | 1 |
| FM-11 | Recipients from the accounts service (admins with a bound bridge, their language and choice), the phone-path component, and the first "alerts will come here" message. Test: the no-recipient case. | `dreamference/accounts/`, `ragon-rs/node-monitor` | FM-05c | nodes, sec | code | 1 |
| FM-12 | The incident replay and the no-recipient replay, end to end over fakes | `tests/`, `ragon-rs/node-monitor/tests/` | FM-08b, FM-10, FM-11 | quality | tests | 0.5 |
| FM-13 | Messages in 19 more languages, one Ragon row per language. Test: RQ-35.2's check and the 60-character first line. | `ragon-rs/node-monitor/messages/*.json` | FM-01 | nodes | translation | 1 |
| FM-14 | User page and release notes | `docs/`, `CHANGELOG.md` | FM-12 | docs | docs | 0.5 |
| **Slice 2** | | | | | | |
| FM-20 | Version component: behind the primary, an interrupted update, and "newer release" only with update checks on | `ragon-rs/node-monitor` | FM-07b | nodes | code | 0.5 |
| FM-21 | Mount component and its floors | `ragon-rs/node-monitor/src/disk.rs` | FM-09 | nodes | code | 0.5 |
| FM-22 | Clock sync status beside the skew | `ragon-rs/node-monitor` | FM-07b | nodes | code | 0.5 |
| FM-23 | Power: UPS or battery from the power-supply class; unexpected restarts from the boot id and the recorded reboots | `ragon-rs/node-monitor`, `dreamference/node/` | — | nodes | code | 1 |
| FM-24 | Clients last seen, and always-on clients | `dreamference/accounts/accounts_usage.py`, `ragon-rs/node-monitor` | FM-11 | nodes, sec | code | 1 |
| FM-25 | The peer both ways, the peer's page line and `notify_command`, and "what this node cannot see" | `ragon-rs/node-monitor` | FM-06, FM-07b | nodes | code | 1.25 |
| FM-26a | Admin mode's Health area: the fleet list and its top line | `desktop/ui/src/admin/pages/health/` (new) | Admin rows A2, A18; FM-10 | desktop | code | 0.75 |
| FM-26b | Health area: a node's page, its history and its fix buttons | `health/` | FM-26a | desktop | code | 0.75 |
| FM-26c | Health area: settings forms and the actions of §12.2, with vectors for the three checkers | `health/`, `ragon-rs/web/policy.json` | FM-26b, Admin row A36 | desktop, web | code | 1 |
| FM-27 | The dashboard's Warnings tile and RQ-20.1's five kinds, read from the components (a change to Admin rows A26 and A36) | `desktop/ui/src/admin/pages/dashboard/` | FM-26a | desktop | code | 0.5 |
| FM-28 | Quiet hours and recipients set from the Health area (RQ-20.2) | `ragon-rs/web/src/admin/alerts.rs` | FM-26c | web | code | 0.5 |
| FM-29 | Translation delta for the Health area's strings | `desktop/ui/i18n/*.json` | FM-26c | desktop | translation | 0.5 |
| FM-30 | Docs for slice 2 | `docs/` | FM-26c | docs | docs | 0.25 |

**Sums.** Slice 1, FM-01 to FM-14 with FM-06a, is **13.75 agent-days**. Slice 2, FM-20 to FM-30, is **9.0**. Together they come to 22.75, or **about 27 agent-days** with 18 % for review and rework.

### 16.2 Order and parallel lanes

| Lane | Rows | Days |
|---|---|---|
| A, the path to the phone | FM-01 → FM-02a → FM-02b → FM-03 → FM-04 → FM-05a ∥ FM-05b → FM-05c → FM-11 | 5.5 with FM-05a and FM-05b side by side, 6.0 in one lane |
| B, the fleet's data | FM-06a → FM-06 → FM-07a → FM-07b → FM-10 | 3.5 |
| C, the components | FM-09 → FM-08a → FM-08b, then FM-13 (after FM-01) | 3.25 |

The lanes join at FM-12, followed by FM-14 (one day together). In slice 2, FM-20 to FM-25 do not depend on each other once FM-07b has landed. FM-26a to FM-29 wait for Admin mode's own rows.

### 16.3 The first shippable slice

**What a user would thank us for:** *"Your backup on node-b has not run for 4 days"*, said on their phone the first morning it happens and every morning after, with one line when it is fixed, plus one list of every node's red components. The slice gives exactly that:
- the backup and reach components;
- the components that are already built: model server, gate, disk, certificates and units;
- the rule of at once, every morning, and green;
- delivery to the bridge the admin already paired;
- the phone-path red line;
- `monitor health` and the Fleet section of `/status`;
- twenty languages.

The slice is FM-01 to FM-14: **13.75 agent-days**. Slice 2 (**9.0 agent-days**) adds Admin mode's Health area, versions, clocks, power, clients and the peer.

### 16.4 Dates

- **The owner's rulings:** on 2026-11-30, the first slice ships in the first release after 12-18; on 2026-12-03, every item that needs no GPU moves into 0.9.10, on 12-27, and that date cannot slip. Both slices therefore target 0.9.10, with code complete by 12-20 so that the release branch and its candidate nights have a week.
- **Rows land on main** behind `[monitor.fleet] enabled = false`, which is the default, until the incident replay (FM-12) is green on main; the default then turns on for 0.9.10.
- **The path bound.** Lane A (6.0 days) plus FM-12 and FM-14 (one day together) is 7.0 agent-days, or about 8.5 days with review. Add about 3 days of landing latency (review, the land queue, CI).
  - Lanes that run every day, starting 12-01: code-complete about 12-09, and the incident replay green on main about 12-12.
  - Lanes that run on weekdays only: about 12-11 and 12-15.
  - Either way, there are at least 12 days before 0.9.10 to run it on the team's own fleet beside the private watcher and compare the two red lists.
- **With one lane,** 13.75 days (about 16.5 with review) end around 12-17. With latency that is about 12-20. It still makes 0.9.10, with no slack; the plan runs five lanes at once.
- **Slice 2** targets 0.9.10 as well. FM-20 to FM-25 need no Admin mode rows; FM-26a to FM-29 wait for Admin mode's own rows, which are built for 0.9.10 at the same time.
- **Risks:**
  - FM-05c and FM-06 need a security review.
  - The bridge rows need the release workflow's full bridge test.
  - FM-06a may move `monitor-status` into the Rust binary (about +0.5 day).
  - Code rows that start before RBRB Phase 2 opens go to the fallback. That changes their route, not their days.

## 17. Open questions

The full text, with a recommended default first and what each option leads to, is in the coordinator's questions file for this job. The defaults are assumed in this spec.

- **FQ1.** Release: answered by the owner on 12-03: 0.9.10 on 12-27, with rows behind a default-off switch until the incident replay is green.
- **FQ2.** Every red component in every morning message with its day count, beside O14's 4-hour reminder (default), or instead of it.
- **FQ3.** Messages on by default for admins with a bound bridge (default), or off until `monitor notify`.
- **FQ4.** Every admin at once with a personal "after 24 h" choice (default), or the first admin at once and the others after 24 h.
- **FQ5.** When the primary is down: keep bridges on the primary only (default), or allow a send-only standby link on the peer.
- **FQ6.** `ack` keeps the component in the morning message without ringing (default), or drops it from the message.
- **FQ7.** Quiet hours set by the admin, with only node down, memory and disk breaking through (default), or backups too.
- **FQ8.** Clients by last seen only (default), or a small check-in from the desktop app.
- **FQ9.** The area name "Health" (default), or keep "Monitor".
- **FQ10.** Version gap: a notice, red at more than one minor behind (default), or critical.
- **FQ11.** Unexpected restarts: amber (default), or critical when a UPS is configured.
- **FQ12.** Node addresses: keep each node's last good address and look it up on the LAN only when it fails, at most once an hour (default), or record an address in the pairing records again so the monitor never browses.

## 18. Acceptance

1. With fleet monitoring on, `ragon-admin audit egress` passes unchanged. A system-call trace of the primary's monitor over an hour shows loopback, ssh to the paired nodes' addresses, a LAN multicast lookup only after a node's last good address failed (FQ12), and nothing else.
2. On a two-node test fleet with no configuration, the primary lists both nodes' components, chooses the other node as the peer, and sends the morning message at 08:00 to the bound admin.
3. The incident replay of §14 gives exactly 11 morning messages naming the backup and one green line, on the fake clock and on a two-node test fleet with an unmounted destination.
4. With no admin bound to a bridge, the Health area's, `monitor health`'s and `/status`'s first line is "Nobody can be told".
5. Killing the primary's monitor turns the peer's component red within 20 minutes. Stopping the peer's monitor turns the primary's red within 20 minutes, and the primary sends one message.
6. A dead network share never stalls a round past its deadline, and the monitor stays under 64 MiB with 50 fake nodes.
7. Every message's first line is at most 60 characters in each of the 20 languages, and the message table carries no path, address or host name.
8. Under `/airgapped on`, messages for the outward bridges wait and arrive with their age, and the private bridge delivers at once.
9. A restart of the primary's monitor neither repeats nor resets any episode.
10. An additions file with an unknown key is refused with its line number, and the last good copy stays in force.
